//! Heading extraction for the agent bridge's `outline` command.
//!
//! A writer asks for a chapter list, not for a Markdown parser: the answer only has to name the
//! heading, its depth and the 1-based line a reader can jump to. Two very different documents
//! feed this module — a Markdown file whose headings are ATX lines, and a plain-text manuscript
//! whose chapters are written by hand (`第一章 …`, `一、…`) — so each format gets its own small
//! scanner rather than a shared half-grammar that would misread both.
//!
//! Every pattern is compiled once into a [`OnceLock`]: an outline is requested for a whole
//! manuscript, so recompiling the same regex for every line would dominate the cost.
use crate::format::DocumentFormat;
use regex::Regex;
use std::sync::OnceLock;

/// One heading, positioned by the 1-based line it sits on.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct OutlineItem {
    pub level: u8,
    pub title: String,
    pub line: usize,
}

pub fn parse_outline(body: &str, format: DocumentFormat) -> Vec<OutlineItem> {
    match format {
        DocumentFormat::Markdown => parse_markdown(body),
        DocumentFormat::PlainText => parse_plain_text(body),
    }
}

/// `^(#{1,2})[ \t\u{00A0}\u{3000}]+(.+)$` — a hand-written `#`/`##` heading in a plain-text manuscript.
///
/// The whitespace is spelled explicitly rather than `\s` on purpose: this build of `regex` is
/// compiled without the Perl classes, so `\s` and `\d` would fail to compile the pattern at all.
fn hash_heading() -> &'static Regex {
    static HASH: OnceLock<Regex> = OnceLock::new();
    HASH.get_or_init(|| Regex::new(r"^(#{1,2})[ \t\u{00A0}\u{3000}]+(.+)$").expect("valid regex"))
}

/// `第一章`, `第 12 回`, `第三卷` … — the chapter/volume wording a Chinese manuscript uses.
fn chapter_heading() -> &'static Regex {
    static CHAPTER: OnceLock<Regex> = OnceLock::new();
    CHAPTER.get_or_init(|| {
        Regex::new(
            r"^第[ \t\u{00A0}\u{3000}]*[0-9０-９〇零一二两三四五六七八九十百千万壹贰叁肆伍陆柒捌玖拾佰仟]+[ \t\u{00A0}\u{3000}]*[章节回卷幕]",
        )
        .expect("valid regex")
    })
}

/// `一、缘起`, `3、小节` … — a numbered subheading under a chapter.
fn section_heading() -> &'static Regex {
    static SECTION: OnceLock<Regex> = OnceLock::new();
    SECTION.get_or_init(|| {
        Regex::new(r"^[0-9０-９〇零一二两三四五六七八九十百千万壹贰叁肆伍陆柒捌玖拾佰仟]+、")
            .expect("valid regex")
    })
}

/// The part of `line` after its indentation, or `None` when it is indented four spaces or more
/// and therefore cannot open (or close) a fenced block.
fn fence_body(line: &str) -> Option<&str> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    Some(&line[indent..])
}

/// A fence opening line: three or more backticks or tildes, with no backtick in the info string.
fn fence_open(line: &str) -> Option<(char, usize)> {
    let rest = fence_body(line)?;
    let marker = rest.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let run = rest.chars().take_while(|&ch| ch == marker).count();
    if run < 3 {
        return None;
    }
    if marker == '`' && rest[run..].contains('`') {
        return None;
    }
    Some((marker, run))
}

/// A fence closing line: the same marker, at least as long as the opener, then only blanks.
fn fence_closes(line: &str, marker: char, open: usize) -> bool {
    let Some(rest) = fence_body(line) else {
        return false;
    };
    let run = rest.chars().take_while(|&ch| ch == marker).count();
    run >= open && rest[run..].chars().all(|ch| ch == ' ' || ch == '\t')
}

/// Parse the ATX subset used by outline extraction without invoking the regex engine.
fn markdown_heading(line: &str) -> Option<(u8, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let marks = rest.chars().take_while(|&ch| ch == '#').count();
    if !(1..=6).contains(&marks) {
        return None;
    }
    let title = &rest[marks..];
    if !title.starts_with([' ', '\t']) {
        return None;
    }
    let title = title.trim_start_matches([' ', '\t']);
    if title.is_empty() {
        return None;
    }
    let trailing = title.trim_end_matches([' ', '\t']);
    let hash_start = trailing.trim_end_matches('#');
    let hashes = trailing.len() - hash_start.len();
    let title = if hashes > 0 && hash_start.ends_with([' ', '\t']) {
        hash_start.trim_end_matches([' ', '\t'])
    } else {
        title
    };
    Some((marks as u8, title.trim()))
}

fn parse_markdown(body: &str) -> Vec<OutlineItem> {
    let mut items = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for (index, raw_line) in body.split('\n').enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if let Some((marker, open)) = fence {
            if fence_closes(line, marker, open) {
                fence = None;
            }
            continue;
        }
        if let Some(opened) = fence_open(line) {
            fence = Some(opened);
            continue;
        }
        let Some((level, title)) = markdown_heading(line) else {
            continue;
        };
        if title.is_empty() {
            continue;
        }
        items.push(OutlineItem {
            level,
            title: title.to_owned(),
            line: index + 1,
        });
    }
    items
}

fn parse_plain_text(body: &str) -> Vec<OutlineItem> {
    let mut items = Vec::new();
    for (index, raw_line) in body.split('\n').enumerate() {
        let raw = raw_line.trim_end_matches('\r');
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(first) = trimmed.chars().next() else {
            continue;
        };
        if first != '#' && first != '第' && !"0123456789０１２３４５６７８９〇零一二两三四五六七八九十百千万壹贰叁肆伍陆柒捌玖拾佰仟".contains(first) {
            continue;
        }
        if let Some(captures) = hash_heading().captures(trimmed) {
            let marks = captures.get(1).map_or("", |marks| marks.as_str());
            let title = captures.get(2).map_or("", |title| title.as_str()).trim();
            if !title.is_empty() {
                items.push(OutlineItem {
                    level: marks.len() as u8,
                    title: title.to_owned(),
                    line: index + 1,
                });
            }
            continue;
        }
        if chapter_heading().is_match(trimmed) {
            items.push(OutlineItem {
                level: 1,
                title: trimmed.to_owned(),
                line: index + 1,
            });
            continue;
        }
        if section_heading().is_match(trimmed) {
            items.push(OutlineItem {
                level: 2,
                title: trimmed.to_owned(),
                line: index + 1,
            });
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Flatten an outline into the tuples an assertion can read at a glance.
    fn outline(body: &str, format: DocumentFormat) -> Vec<(u8, String, usize)> {
        parse_outline(body, format)
            .into_iter()
            .map(|item| (item.level, item.title, item.line))
            .collect()
    }

    fn markdown(body: &str) -> Vec<(u8, String, usize)> {
        outline(body, DocumentFormat::Markdown)
    }

    fn plain(body: &str) -> Vec<(u8, String, usize)> {
        outline(body, DocumentFormat::PlainText)
    }

    #[test]
    fn markdown_headings_cover_all_six_levels() {
        let body = "# 一\n## 二\n### 三\n#### 四\n##### 五\n###### 六\n####### 七";
        assert_eq!(
            markdown(body),
            vec![
                (1, "一".to_owned(), 1),
                (2, "二".to_owned(), 2),
                (3, "三".to_owned(), 3),
                (4, "四".to_owned(), 4),
                (5, "五".to_owned(), 5),
                (6, "六".to_owned(), 6),
            ],
            "seven hashes is not a heading"
        );
    }

    #[test]
    fn markdown_headings_require_a_space_and_strip_the_closing_sequence() {
        let body = "## 标题 ##\n# 甲 ###   \n#没有空格\n   ### 缩进三格";
        assert_eq!(
            markdown(body),
            vec![
                (2, "标题".to_owned(), 1),
                (1, "甲".to_owned(), 2),
                (3, "缩进三格".to_owned(), 4),
            ]
        );
    }

    #[test]
    fn markdown_skips_backtick_and_tilde_fenced_blocks() {
        let body =
            "# 真标题\n```md\n# 代码里的\n```\n## 又一个\n~~~\n# 也不要\n~~~~\n# 行内 `# 不是标题`";
        assert_eq!(
            markdown(body),
            vec![
                (1, "真标题".to_owned(), 1),
                (2, "又一个".to_owned(), 5),
                (1, "行内 `# 不是标题`".to_owned(), 9),
            ],
            "fenced lines are never headings, but an inline backtick is"
        );
    }

    #[test]
    fn markdown_fences_need_three_marks_and_at_most_three_spaces() {
        // A fence indented four spaces is a code block, not an opener, so line 2 stays a heading.
        let body = "    ```\n# 缩进代码\n`~`\n# 普通段落没被打开";
        assert_eq!(
            markdown(body),
            vec![
                (1, "缩进代码".to_owned(), 2),
                (1, "普通段落没被打开".to_owned(), 4),
            ]
        );
        // A backtick info string may not contain another backtick, so this is no opener.
        let body = "``` a`b\n# 仍是标题";
        assert_eq!(markdown(body), vec![(1, "仍是标题".to_owned(), 2)]);
    }

    #[test]
    fn plain_text_recognises_chapters_sections_and_hash_headings() {
        let body = "前言\n第一章 夜渡\n正文正文\n一、缘起\n3、小节\n## 二级\n# 一级\n第十二回 归来";
        assert_eq!(
            plain(body),
            vec![
                (1, "第一章 夜渡".to_owned(), 2),
                (2, "一、缘起".to_owned(), 4),
                (2, "3、小节".to_owned(), 5),
                (2, "二级".to_owned(), 6),
                (1, "一级".to_owned(), 7),
                (1, "第十二回 归来".to_owned(), 8),
            ]
        );
    }

    #[test]
    fn plain_text_without_headings_yields_nothing() {
        assert!(plain("").is_empty());
        assert!(plain("只是一段正文\n没有任何章节标记").is_empty());
        assert!(markdown("").is_empty());
        // A bare `#` has no title, so it is not a heading either.
        assert!(plain("#\n##").is_empty());
    }

    #[test]
    fn plain_text_recognises_fullwidth_and_nbsp_spaces_in_headings() {
        let body = "第\u{3000}一\u{3000}章 雾夜\n第\u{00A0}2\u{00A0}节 巷口\n#\u{3000}总纲\n##\u{00A0}分卷";
        assert_eq!(
            plain(body),
            vec![
                (1, "第\u{3000}一\u{3000}章 雾夜".to_owned(), 1),
                (1, "第\u{00A0}2\u{00A0}节 巷口".to_owned(), 2),
                (1, "总纲".to_owned(), 3),
                (2, "分卷".to_owned(), 4),
            ]
        );
    }
}
