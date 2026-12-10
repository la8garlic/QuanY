//! UTF-16 edit coordinates and incremental patch planning.
//!
//! The WebView speaks UTF-16 code units, Rust strings are UTF-8, and the recovery store keeps a
//! base body plus byte-addressed slices — so every edit that crosses that boundary has to convert
//! one offset space into another. This module is the single place that knows how.
//!
//! [`byte_offset`] used to exist twice, once in `chunks` (failing with a message) and once in the
//! agent bridge (failing with `None`). [`Edit`] used to live in `chunks` while the planner that
//! produced it lived in the bridge. Both now live here, so a change to the UTF-16 rules cannot
//! drift between the two callers.
use quany_protocol::{Failure, PatchEdit, BODY_LIMIT};
use serde::{Deserialize, Serialize};

/// One UTF-16 ranged replacement against a base body, as stored by the recovery chunks.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Edit {
    pub from: usize,
    pub to: usize,
    pub insert: String,
}

/// One patch may carry at most this many discrete edits.
pub const MAX_PATCH_EDITS: usize = 256;

/// Byte offset of a UTF-16 position, or `None` when it would split a surrogate pair or fall
/// outside the text. `units == text.encode_utf16().count()` maps to the end of the string.
pub fn byte_offset(text: &str, units: usize) -> Option<usize> {
    let mut at = 0;
    for (byte, ch) in text.char_indices() {
        if at == units {
            return Some(byte);
        }
        at += ch.len_utf16();
        if at > units {
            return None;
        }
    }
    (at == units).then_some(text.len())
}

fn invalid_request(message: impl Into<String>) -> Failure {
    Failure::new("invalid_request", message)
}

/// UTF-16 offsets of every line start, so 1-based line numbers can be converted without touching
/// the body more than once.
struct LineIndex {
    /// `starts[n - 1]` is where 1-based line `n` begins.
    starts: Vec<usize>,
    /// Length of the whole document in UTF-16 code units.
    total: usize,
}

impl LineIndex {
    fn new(text: &str) -> Self {
        let mut starts = vec![0];
        let mut units = 0;
        for ch in text.chars() {
            units += ch.len_utf16();
            if ch == '\n' {
                starts.push(units);
            }
        }
        Self {
            starts,
            total: units,
        }
    }

    /// Number of lines, counting the empty line after a trailing `\n`.
    fn count(&self) -> usize {
        self.starts.len()
    }

    /// First offset of a line; `count() + 1` addresses EOF, where a new line may be appended.
    fn start(&self, line: usize) -> usize {
        if line > self.starts.len() {
            self.total
        } else {
            self.starts[line - 1]
        }
    }

    /// Offset just past the last character of a line, never including its `\n`.
    fn end(&self, line: usize) -> usize {
        if line < self.starts.len() {
            self.starts[line] - 1
        } else {
            self.total
        }
    }
}

/// Reject NUL and fold every line ending into `\n`, exactly like a full-body write does.
fn patch_text(text: &str) -> std::result::Result<String, Failure> {
    if text.contains('\0') {
        return Err(invalid_request(
            "Patch text must not contain NUL characters",
        ));
    }
    if !text.contains('\r') {
        return Ok(text.to_owned());
    }
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn normalize_edit(edit: PatchEdit) -> std::result::Result<PatchEdit, Failure> {
    Ok(match edit {
        PatchEdit::Lines {
            start_line,
            end_line,
            insert,
        } => PatchEdit::Lines {
            start_line,
            end_line,
            insert: match insert {
                Some(text) => Some(patch_text(&text)?),
                None => None,
            },
        },
        PatchEdit::Range { from, to, insert } => PatchEdit::Range {
            from,
            to,
            insert: patch_text(&insert)?,
        },
    })
}

/// Fold every payload before planning, so offsets are computed against the text that is stored.
pub fn normalize_edits(edits: &[PatchEdit]) -> std::result::Result<Vec<PatchEdit>, Failure> {
    edits.iter().cloned().map(normalize_edit).collect()
}

fn plan_lines(
    text: &str,
    index: &LineIndex,
    start_line: usize,
    end_line: usize,
    insert: Option<&str>,
) -> std::result::Result<Edit, Failure> {
    let count = index.count();
    if start_line == 0 || start_line > count + 1 || end_line < start_line - 1 || end_line > count {
        return Err(invalid_request(format!(
            "Line range {start_line}..={end_line} is outside 1..={count}"
        )));
    }
    if end_line == start_line - 1 {
        let insert = insert
            .ok_or_else(|| invalid_request("Inserting before a line requires an insert string"))?;
        if text.is_empty() {
            // Nothing to separate from: an insert into an empty document is simply its body.
            return Ok(Edit {
                from: 0,
                to: 0,
                insert: insert.to_owned(),
            });
        }
        if start_line == count + 1 {
            // Appending adds a new line after the current last one.
            return Ok(Edit {
                from: index.total,
                to: index.total,
                insert: format!("\n{insert}"),
            });
        }
        // Inserting before an existing line keeps that line's text and shifts it down.
        let at = index.start(start_line);
        return Ok(Edit {
            from: at,
            to: at,
            insert: format!("{insert}\n"),
        });
    }
    match insert {
        Some(insert) => Ok(Edit {
            from: index.start(start_line),
            to: index.end(end_line),
            insert: insert.to_owned(),
        }),
        // Deleting every line takes the whole body, including any separator left at the end.
        None if start_line == 1 && end_line == count => Ok(Edit {
            from: 0,
            to: index.total,
            insert: String::new(),
        }),
        // Deleting the tail swallows the separator that used to open the first deleted line.
        None if end_line == count => Ok(Edit {
            from: index.start(start_line) - 1,
            to: index.total,
            insert: String::new(),
        }),
        // Deleting lines in the middle or at the head swallows the separator after them.
        None => Ok(Edit {
            from: index.start(start_line),
            to: index.start(end_line + 1),
            insert: String::new(),
        }),
    }
}

fn plan_range(
    total: usize,
    from: usize,
    to: usize,
    insert: &str,
) -> std::result::Result<Edit, Failure> {
    if from > to || to > total {
        return Err(invalid_request(format!(
            "Range {from}..{to} is outside 0..{total}"
        )));
    }
    // Whether an endpoint lands inside a surrogate pair is decided once, by the forward walk in
    // `plan_patch` that measures the whole sorted batch. Re-checking it here would mean scanning
    // the body from the start for every endpoint of every edit.
    Ok(Edit {
        from,
        to,
        insert: insert.to_owned(),
    })
}

/// A planned patch: the sorted, disjoint edits plus the UTF-16 length of the base they were
/// planned against, so a caller never walks the body a second time just to learn that length.
pub struct Planned {
    pub edits: Vec<Edit>,
    /// `text.encode_utf16().count()`, already computed while indexing the lines.
    pub length: usize,
}

impl std::fmt::Debug for Planned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Planned")
            .field("edits", &self.edits)
            .field("length", &self.length)
            .finish()
    }
}

/// Move one forward-only cursor to `target` and return the byte offset it lands on.
///
/// The cursor is never rewound, so a sorted batch of disjoint edits costs a single pass over the
/// body no matter how many edits it carries — 256 edits on a 4 MiB document measure 4 MiB, not
/// 256 separate scans from the start.
fn advance_to(
    text: &str,
    total: usize,
    cursor_u16: &mut usize,
    cursor_byte: &mut usize,
    target: usize,
) -> std::result::Result<usize, Failure> {
    if target < *cursor_u16 {
        return Err(invalid_request(format!(
            "Range endpoint {target} is outside 0..{total}"
        )));
    }
    let mut remaining = target - *cursor_u16;
    let mut byte = *cursor_byte;
    for ch in text[*cursor_byte..].chars() {
        if remaining == 0 {
            break;
        }
        let units = ch.len_utf16();
        if units > remaining {
            // Landing after the high half of a surrogate pair but before its low half.
            return Err(invalid_request(
                "Range endpoints must not split a surrogate pair",
            ));
        }
        remaining -= units;
        byte += ch.len_utf8();
    }
    if remaining != 0 {
        return Err(invalid_request(format!(
            "Range endpoint {target} is outside 0..{total}"
        )));
    }
    *cursor_u16 = target;
    *cursor_byte = byte;
    Ok(byte)
}

enum LineOp<'a> {
    Insert {
        before: usize,
        text: &'a str,
    },
    Replace {
        start: usize,
        end: usize,
        text: &'a str,
    },
    Delete {
        start: usize,
        end: usize,
    },
}

impl LineOp<'_> {
    fn sort_key(&self) -> (usize, u8) {
        match self {
            Self::Insert { before, .. } => (*before, 0),
            Self::Replace { start, .. } | Self::Delete { start, .. } => (*start, 1),
        }
    }

    fn range(&self) -> Option<(usize, usize)> {
        match self {
            Self::Insert { .. } => None,
            Self::Replace { start, end, .. } | Self::Delete { start, end } => Some((*start, *end)),
        }
    }
}

fn plan_line_batch(
    text: &str,
    index: &LineIndex,
    raw_lines: &[(usize, usize, Option<&str>)],
) -> std::result::Result<Vec<Edit>, Failure> {
    if raw_lines.is_empty() {
        return Ok(Vec::new());
    }
    let count = index.count();
    let mut ops = Vec::with_capacity(raw_lines.len());
    for &(start_line, end_line, insert) in raw_lines {
        if start_line == 0
            || start_line > count + 1
            || end_line < start_line - 1
            || end_line > count
        {
            return Err(invalid_request(format!(
                "Line range {start_line}..={end_line} is outside 1..={count}"
            )));
        }
        if end_line == start_line - 1 {
            let insert = insert.ok_or_else(|| {
                invalid_request("Inserting before a line requires an insert string")
            })?;
            ops.push(LineOp::Insert {
                before: start_line,
                text: insert,
            });
        } else if let Some(insert) = insert {
            ops.push(LineOp::Replace {
                start: start_line,
                end: end_line,
                text: insert,
            });
        } else {
            ops.push(LineOp::Delete {
                start: start_line,
                end: end_line,
            });
        }
    }

    ops.sort_by_key(LineOp::sort_key);
    for pair in ops.windows(2) {
        let (prev, next) = (&pair[0], &pair[1]);
        match (prev, next) {
            (LineOp::Insert { before: p1, .. }, LineOp::Insert { before: p2, .. }) if p1 == p2 => {
                return Err(invalid_request(
                    "Patch edits overlap or insert twice at the same offset",
                ));
            }
            (prev_op, LineOp::Insert { before: p, .. }) => {
                if let Some((_, end)) = prev_op.range() {
                    if *p <= end {
                        return Err(invalid_request(
                            "Patch edits overlap or insert twice at the same offset",
                        ));
                    }
                }
            }
            (prev_op, next_op) => {
                if let (Some((_, e1)), Some((s2, _))) = (prev_op.range(), next_op.range()) {
                    if e1 >= s2 {
                        return Err(invalid_request(
                            "Patch edits overlap or insert twice at the same offset",
                        ));
                    }
                }
            }
        }
    }

    // Merge adjacent line deletions at the line level before mapping to UTF-16 so deleting
    // contiguous lines including the last line never overlaps on the preceding `\n`.
    let mut merged: Vec<LineOp<'_>> = Vec::with_capacity(ops.len());
    for op in ops {
        match (merged.last_mut(), &op) {
            (Some(LineOp::Delete { end: prev_end, .. }), LineOp::Delete { start, end })
                if *prev_end + 1 == *start =>
            {
                *prev_end = *end;
            }
            _ => merged.push(op),
        }
    }

    let multiple_ops = merged.len() > 1;
    let mut edits = Vec::with_capacity(merged.len());
    let mut i = 0;
    while i < merged.len() {
        if let (
            LineOp::Insert {
                before: k,
                text: ins,
            },
            Some(LineOp::Delete { start, end }),
        ) = (&merged[i], merged.get(i + 1))
        {
            if *start == *k && *end == count {
                let from = if *k == 1 { 0 } else { index.start(*k) };
                edits.push(Edit {
                    from,
                    to: index.total,
                    insert: (*ins).to_owned(),
                });
                i += 2;
                continue;
            }
        }
        let edit = match &merged[i] {
            LineOp::Insert {
                before: 1,
                text: ins,
            } if text.is_empty() && multiple_ops => Edit {
                from: 0,
                to: 0,
                insert: format!("{ins}\n"),
            },
            LineOp::Insert { before, text: ins } => {
                plan_lines(text, index, *before, *before - 1, Some(ins))?
            }
            LineOp::Replace {
                start,
                end,
                text: ins,
            } => plan_lines(text, index, *start, *end, Some(ins))?,
            LineOp::Delete { start, end } => plan_lines(text, index, *start, *end, None)?,
        };
        edits.push(edit);
        i += 1;
    }

    // Coalesce zero-width line edits that share the same UTF-16 offset (e.g. insert-before an
    // empty line + replace that empty line, or replace empty final line + append at EOF).
    let mut coalesced: Vec<Edit> = Vec::with_capacity(edits.len());
    for edit in edits {
        if let Some(prev) = coalesced.last_mut() {
            if prev.from == prev.to && edit.from == edit.to && prev.from == edit.from {
                prev.insert.push_str(&edit.insert);
                continue;
            }
        }
        coalesced.push(edit);
    }
    Ok(coalesced)
}

/// Convert a batch of line/offset edits into sorted, disjoint UTF-16 edits against `text`.
///
/// The body is walked twice at most — once to index its lines, once to measure every endpoint —
/// so planning stays linear in the document size rather than quadratic in the edit count.
pub fn plan_patch(text: &str, edits: &[PatchEdit]) -> std::result::Result<Planned, Failure> {
    if edits.is_empty() || edits.len() > MAX_PATCH_EDITS {
        return Err(invalid_request(format!(
            "A patch carries between 1 and {MAX_PATCH_EDITS} edits"
        )));
    }
    let has_lines = edits
        .iter()
        .any(|edit| matches!(edit, PatchEdit::Lines { .. }));
    let index = has_lines.then(|| LineIndex::new(text));
    let total = index
        .as_ref()
        .map_or_else(|| text.encode_utf16().count(), |index| index.total);
    let mut raw_lines = Vec::new();
    let mut planned = Vec::with_capacity(edits.len());
    for edit in edits {
        match edit {
            PatchEdit::Lines {
                start_line,
                end_line,
                insert,
            } => raw_lines.push((*start_line, *end_line, insert.as_deref())),
            PatchEdit::Range { from, to, insert } => {
                planned.push(plan_range(total, *from, *to, insert)?);
            }
        }
    }
    if let Some(index) = &index {
        planned.extend(plan_line_batch(text, index, &raw_lines)?);
    }
    planned.sort_by(|a, b| a.from.cmp(&b.from).then(a.to.cmp(&b.to)));
    for pair in planned.windows(2) {
        let (previous, next) = (&pair[0], &pair[1]);
        if previous.to > next.from || (previous.from == next.from && previous.to == next.to) {
            return Err(invalid_request(
                "Patch edits overlap or insert twice at the same offset",
            ));
        }
    }
    // Sorting and the overlap check above guarantee `previous.to <= next.from`, so every
    // endpoint arrives in non-decreasing order and one cursor can measure them all.
    let mut cursor_u16 = 0;
    let mut cursor_byte = 0;
    let mut bytes = text.len();
    for edit in &planned {
        let from = advance_to(text, total, &mut cursor_u16, &mut cursor_byte, edit.from)?;
        let to = advance_to(text, total, &mut cursor_u16, &mut cursor_byte, edit.to)?;
        bytes = bytes.saturating_sub(to - from) + edit.insert.len();
    }
    if bytes > BODY_LIMIT {
        return Err(invalid_request(
            "The patched document would exceed the 4 MiB agent body limit",
        ));
    }
    Ok(Planned {
        edits: planned,
        length: total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_utf16_offset_lands_between_characters_and_never_inside_a_surrogate_pair() {
        let text = "甲😀乙";
        // 甲 is one unit, 😀 is two units, 乙 is one.
        assert_eq!(byte_offset(text, 0), Some(0));
        assert_eq!(byte_offset(text, 1), Some(3));
        assert_eq!(byte_offset(text, 3), Some(7));
        assert_eq!(byte_offset(text, 4), Some(text.len()));
        // Splitting the surrogate pair is refused, as is running past the end.
        assert_eq!(byte_offset(text, 2), None);
        assert_eq!(byte_offset(text, 5), None);
        assert_eq!(byte_offset("", 0), Some(0));
    }

    #[test]
    fn line_numbers_and_utf16_offsets_plan_the_same_text() {
        // Line 1 holds a surrogate pair, so a raw offset edit has to agree with the line index.
        let text = "😀甲\n乙\n丙";
        let planned = plan_patch(
            text,
            &[
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 2,
                    insert: Some("二".into()),
                },
                PatchEdit::Range {
                    from: 0,
                    to: 2,
                    insert: "壹".into(),
                },
            ],
        )
        .expect("a valid patch");
        assert_eq!(planned.edits.len(), 2);
        assert_eq!(
            (
                planned.edits[0].from,
                planned.edits[0].to,
                planned.edits[0].insert.as_str()
            ),
            (0, 2, "壹")
        );
        assert_eq!(
            (
                planned.edits[1].from,
                planned.edits[1].to,
                planned.edits[1].insert.as_str()
            ),
            (4, 5, "二")
        );
        // The UTF-16 length comes back with the plan, so the caller never re-counts the body.
        assert_eq!(planned.length, text.encode_utf16().count());
    }

    #[test]
    fn line_inserts_appends_and_deletes_keep_their_original_semantics() {
        let text = "一\n二\n三";
        let before_first = plan_patch(
            text,
            &[PatchEdit::Lines {
                start_line: 1,
                end_line: 0,
                insert: Some("序".into()),
            }],
        )
        .expect("insert before line 1");
        assert_eq!(before_first.edits[0].insert, "序\n");

        let append = plan_patch(
            text,
            &[PatchEdit::Lines {
                start_line: 4,
                end_line: 3,
                insert: Some("末".into()),
            }],
        )
        .expect("append after the last line");
        assert_eq!(append.edits[0].insert, "\n末");
        assert_eq!(append.edits[0].from, text.encode_utf16().count());

        let drop_tail = plan_patch(
            text,
            &[PatchEdit::Lines {
                start_line: 3,
                end_line: 3,
                insert: None,
            }],
        )
        .expect("delete the tail line");
        // The separator that opened the deleted line is swallowed with it.
        assert_eq!((drop_tail.edits[0].from, drop_tail.edits[0].to), (3, 5));

        let everything = plan_patch(
            text,
            &[PatchEdit::Lines {
                start_line: 1,
                end_line: 3,
                insert: None,
            }],
        )
        .expect("delete the whole body");
        assert_eq!((everything.edits[0].from, everything.edits[0].to), (0, 5));
    }

    #[test]
    fn an_empty_document_takes_an_insert_as_its_body() {
        let planned = plan_patch(
            "",
            &[PatchEdit::Lines {
                start_line: 1,
                end_line: 0,
                insert: Some("白纸".into()),
            }],
        )
        .expect("insert into an empty document");
        assert_eq!((planned.edits[0].from, planned.edits[0].to), (0, 0));
        assert_eq!(planned.edits[0].insert, "白纸");
    }

    #[test]
    fn invalid_patches_are_refused_before_any_text_is_produced() {
        let text = "😀甲\n乙\n丙";
        let cases: [(&str, Vec<PatchEdit>); 6] = [
            ("empty edits", Vec::new()),
            (
                "overlapping lines",
                vec![
                    PatchEdit::Lines {
                        start_line: 2,
                        end_line: 2,
                        insert: Some("x".into()),
                    },
                    PatchEdit::Lines {
                        start_line: 2,
                        end_line: 3,
                        insert: Some("y".into()),
                    },
                ],
            ),
            (
                "two inserts at one offset",
                vec![
                    PatchEdit::Lines {
                        start_line: 2,
                        end_line: 1,
                        insert: Some("a".into()),
                    },
                    PatchEdit::Lines {
                        start_line: 2,
                        end_line: 1,
                        insert: Some("b".into()),
                    },
                ],
            ),
            (
                "line zero",
                vec![PatchEdit::Lines {
                    start_line: 0,
                    end_line: 0,
                    insert: Some("x".into()),
                }],
            ),
            (
                "surrogate split",
                vec![PatchEdit::Range {
                    from: 1,
                    to: 1,
                    insert: "x".into(),
                }],
            ),
            (
                "range past the end",
                vec![PatchEdit::Range {
                    from: 0,
                    to: 999,
                    insert: "x".into(),
                }],
            ),
        ];
        for (name, edits) in cases {
            let failure = plan_patch(text, &edits).expect_err(name);
            assert_eq!(failure.error, "invalid_request", "{name}");
        }
    }

    #[test]
    fn carriage_returns_and_nul_characters_are_folded_like_a_body_write() {
        let normalized = normalize_edits(&[PatchEdit::Range {
            from: 0,
            to: 0,
            insert: "甲\r\n乙\r丙".into(),
        }])
        .expect("a normalisable payload");
        assert!(matches!(
            &normalized[0],
            PatchEdit::Range { insert, .. } if insert == "甲\n乙\n丙"
        ));
        let failure = normalize_edits(&[PatchEdit::Range {
            from: 0,
            to: 0,
            insert: "甲\0乙".into(),
        }])
        .expect_err("a NUL character is refused");
        assert_eq!(failure.error, "invalid_request");
    }

    /// Apply planned edits the slow, obviously-correct way: one full `byte_offset` scan per
    /// endpoint. The linear planner must agree with it byte for byte.
    fn replay(text: &str, edits: &[Edit]) -> String {
        let mut out = String::new();
        let mut consumed = 0;
        for edit in edits {
            let from = byte_offset(text, edit.from).expect("a valid start offset");
            let to = byte_offset(text, edit.to).expect("a valid end offset");
            out.push_str(&text[consumed..from]);
            out.push_str(&edit.insert);
            consumed = to;
        }
        out.push_str(&text[consumed..]);
        out
    }

    #[test]
    fn a_batch_of_two_hundred_edits_is_measured_in_one_pass_and_stays_correct() {
        // Every line mixes CJK with surrogate pairs, so each endpoint has to survive both a
        // two-unit character and a multi-byte one — and 220 edits is nearly the whole ceiling.
        const REPLACED: usize = 220;
        let lines: Vec<String> = (0..240)
            .map(|n| match n % 3 {
                0 => format!("第{n}行 😀 汉字"),
                1 => format!("第{n}行 汉字"),
                _ => format!("第{n}行 🎉🚀 结尾"),
            })
            .collect();
        let text = lines.join("\n");
        let edits: Vec<PatchEdit> = (0..REPLACED)
            .map(|n| PatchEdit::Lines {
                start_line: n + 1,
                end_line: n + 1,
                insert: Some(format!("改写{n} ✨")),
            })
            .collect();
        assert!(edits.len() >= 200);

        let planned = plan_patch(&text, &edits).expect("a large valid batch");
        assert_eq!(planned.edits.len(), REPLACED);
        assert_eq!(planned.length, text.encode_utf16().count());
        // Sorted, disjoint, and inside the document.
        for pair in planned.edits.windows(2) {
            assert!(pair[0].to <= pair[1].from, "edits must stay disjoint");
        }
        assert!(planned
            .edits
            .last()
            .is_some_and(|edit| edit.to <= planned.length));

        let expected: Vec<String> = (0..240)
            .map(|n| {
                if n < REPLACED {
                    format!("改写{n} ✨")
                } else {
                    lines[n].clone()
                }
            })
            .collect();
        let expected = expected.join("\n");
        // The fast planner agrees with the naive per-endpoint replay, and with the answer.
        assert_eq!(replay(&text, &planned.edits), expected);
    }

    #[test]
    fn a_surrogate_split_anywhere_in_a_large_batch_is_still_refused() {
        let text = "😀甲\n".repeat(120);
        // Offset 1 falls inside the very first surrogate pair, far from the batch that follows.
        let mut edits = vec![PatchEdit::Range {
            from: 1,
            to: 1,
            insert: "x".into(),
        }];
        edits.extend((2..=60).map(|n| PatchEdit::Lines {
            start_line: n,
            end_line: n,
            insert: Some("改".into()),
        }));
        let failure = plan_patch(&text, &edits).expect_err("a split surrogate pair");
        assert_eq!(failure.error, "invalid_request");
        assert_eq!(
            failure.message,
            "Range endpoints must not split a surrogate pair"
        );
    }

    #[test]
    fn adjacent_line_deletions_including_last_line_succeed() {
        let text = "a\nb\nc";
        let planned = plan_patch(
            text,
            &[
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 2,
                    insert: None,
                },
                PatchEdit::Lines {
                    start_line: 3,
                    end_line: 3,
                    insert: None,
                },
            ],
        )
        .expect("adjacent deletions including last line");
        assert_eq!(replay(text, &planned.edits), "a");

        let two = "a\nb";
        let planned_all = plan_patch(
            two,
            &[
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 2,
                    insert: None,
                },
                PatchEdit::Lines {
                    start_line: 1,
                    end_line: 1,
                    insert: None,
                },
            ],
        )
        .expect("deleting lines 1 and 2 on a 2-line doc");
        assert_eq!(replay(two, &planned_all.edits), "");
    }

    #[test]
    fn insert_before_and_replace_empty_line_and_append_after_empty_final_line_succeed() {
        let text = "a\n\nc";
        let planned = plan_patch(
            text,
            &[
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 1,
                    insert: Some("X".into()),
                },
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 2,
                    insert: Some("B".into()),
                },
            ],
        )
        .expect("insert-before empty line + replace empty line");
        assert_eq!(planned.edits.len(), 1);
        assert_eq!(replay(text, &planned.edits), "a\nX\nB\nc");

        // Reversed input order produces the exact same result.
        let reversed = plan_patch(
            text,
            &[
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 2,
                    insert: Some("B".into()),
                },
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 1,
                    insert: Some("X".into()),
                },
            ],
        )
        .expect("reversed order");
        assert_eq!(replay(text, &reversed.edits), "a\nX\nB\nc");

        let trailing = "a\n";
        let eof = plan_patch(
            trailing,
            &[
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 2,
                    insert: Some("B".into()),
                },
                PatchEdit::Lines {
                    start_line: 3,
                    end_line: 2,
                    insert: Some("EOF".into()),
                },
            ],
        )
        .expect("replace empty final line + append at EOF");
        assert_eq!(eof.edits.len(), 1);
        assert_eq!(replay(trailing, &eof.edits), "a\nB\nEOF");
    }

    #[test]
    fn insert_before_last_line_plus_delete_last_line_succeeds() {
        let text = "a\nb\nc";
        let planned = plan_patch(
            text,
            &[
                PatchEdit::Lines {
                    start_line: 3,
                    end_line: 2,
                    insert: Some("X".into()),
                },
                PatchEdit::Lines {
                    start_line: 3,
                    end_line: 3,
                    insert: None,
                },
            ],
        )
        .expect("insert-before last line + delete last line");
        assert_eq!(replay(text, &planned.edits), "a\nb\nX");

        // Deleting two lines with an insert in between does not merge across the insert.
        let split = plan_patch(
            text,
            &[
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 2,
                    insert: None,
                },
                PatchEdit::Lines {
                    start_line: 3,
                    end_line: 2,
                    insert: Some("X".into()),
                },
                PatchEdit::Lines {
                    start_line: 3,
                    end_line: 3,
                    insert: None,
                },
            ],
        )
        .expect("delete 2 + insert before 3 + delete 3");
        assert_eq!(replay(text, &split.edits), "a\nX");
    }
}
