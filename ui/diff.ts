import { ChangeSet, Text } from "@codemirror/state";

/**
 * Line-level diff for remote synchronisation.
 *
 * A two-window session and an agent edit can both touch the same document. The old
 * implementation trimmed only a common prefix and suffix, so two edits far apart (line 5 and
 * line 2900) collapsed into one enormous replacement block: the caret was thrown away and the
 * visual locator pointed at the wrong place. This module runs a real shortest-edit-path diff
 * over lines instead, so every untouched line in between stays untouched.
 */

/** Above this edit distance the document counts as a rewrite; a coarse trim is cheaper and safer. */
const MAX_D = 256;

/** One contiguous region of the new document that a remote edit produced. */
export interface RemoteHunk {
  pos: number;
  endPos: number;
  /** 1-based first line of the hunk in the new document. */
  line: number;
  /** 1-based last line of the hunk in the new document. */
  endLine: number;
}

type Edit = { from: number; to: number; insert: string };
/** `-1` drops a line from the old text, `1` takes a line from the new one, `0` keeps both. */
type Op = -1 | 0 | 1;

const isLowSurrogate = (code: number) => code >= 0xdc00 && code <= 0xdfff;

/**
 * Myers' greedy shortest-edit-path, `O((N + M) · D)`. Returns `null` as soon as the edit
 * distance would exceed `limit`, which is the caller's signal to fall back.
 */
function shortestEdit(a: readonly string[], b: readonly string[], limit: number): Op[] | null {
  const n = a.length, m = b.length;
  const span = 2 * limit + 3, offset = limit + 1;
  const trace: Int32Array[] = [];
  const v = new Int32Array(span).fill(-1);
  v[offset + 1] = 0;
  let final = -1;
  for (let d = 0; d <= limit; d++) {
    // Snapshot before this round: the backtracking pass reads `trace[d]` as "state before d".
    trace.push(v.slice());
    for (let k = -d; k <= d; k += 2) {
      const down = v[offset + k - 1]!, up = v[offset + k + 1]!;
      let x = k === -d || (k !== d && down < up) ? up : down + 1;
      let y = x - k;
      while (x < n && y < m && a[x] === b[y]) { x++; y++; }
      v[offset + k] = x;
      if (x >= n && y >= m) { final = d; break; }
    }
    if (final >= 0) break;
  }
  if (final < 0) return null;
  const ops: Op[] = [];
  let x = n, y = m;
  for (let d = final; d >= 0; d--) {
    const snapshot = trace[d]!;
    const k = x - y;
    const down = snapshot[offset + k - 1]!, up = snapshot[offset + k + 1]!;
    const previous = k === -d || (k !== d && down < up) ? k + 1 : k - 1;
    const previousX = snapshot[offset + previous]!;
    const previousY = previousX - previous;
    while (x > previousX && y > previousY) { ops.push(0); x--; y--; }
    if (d > 0) {
      if (x === previousX) { ops.push(1); y--; }
      else { ops.push(-1); x--; }
    }
    x = previousX;
    y = previousY;
  }
  ops.reverse();
  return ops;
}

/** Document offset where `index`-th (0-based) line begins; the line count itself means "the end". */
function lineStart(doc: Text, lines: readonly string[], index: number) {
  return index >= lines.length ? doc.length : doc.line(index + 1).from;
}

/**
 * Trims the shared head and tail of a one-line-for-one-line replacement so an edit in the
 * middle of a line leaves the caret on either side of it alone. Never splits a surrogate pair.
 */
function trimLine(oldLine: string, newLine: string) {
  const limit = Math.min(oldLine.length, newLine.length);
  let start = 0;
  while (start < limit && oldLine.charCodeAt(start) === newLine.charCodeAt(start)) start++;
  if (start > 0 && (isLowSurrogate(oldLine.charCodeAt(start)) || isLowSurrogate(newLine.charCodeAt(start)))) start--;
  let tail = 0;
  while (tail < limit - start
    && oldLine.charCodeAt(oldLine.length - 1 - tail) === newLine.charCodeAt(newLine.length - 1 - tail)) tail++;
  if (tail > 0 && (isLowSurrogate(oldLine.charCodeAt(oldLine.length - tail))
    || isLowSurrogate(newLine.charCodeAt(newLine.length - tail)))) tail--;
  return { start, end: oldLine.length - tail, text: newLine.slice(start, newLine.length - tail) };
}

/**
 * One hunk of the edit script, expressed as a single `{ from, to, insert }` over the old text.
 * The final line of a document carries no trailing newline, which makes the two hunk shapes
 * that touch the very end of the document need their separators moved explicitly.
 */
function hunkEdit(before: Text, oldLines: readonly string[], newLines: readonly string[],
  fromLine: number, toLine: number, insertFrom: number, insertTo: number): Edit {
  const block = newLines.slice(insertFrom, insertTo);
  const atEnd = toLine >= oldLines.length;
  if (atEnd && !block.length) {
    // Dropping trailing lines also drops the newline that separated them from the line above,
    // otherwise the document would be left with one extra empty line at the bottom.
    const from = fromLine > 0 ? lineStart(before, oldLines, fromLine) - 1 : 0;
    return { from, to: before.length, insert: "" };
  }
  const from = lineStart(before, oldLines, fromLine);
  const to = lineStart(before, oldLines, toLine);
  if (toLine - fromLine === 1 && block.length === 1) {
    const trimmed = trimLine(oldLines[fromLine]!, block[0]!);
    return { from: from + trimmed.start, to: from + trimmed.end, insert: trimmed.text };
  }
  if (atEnd) {
    // Appending after the unterminated final line still needs a separating newline first.
    const lead = fromLine >= oldLines.length && fromLine > 0 ? "\n" : "";
    return { from, to, insert: lead + block.join("\n") };
  }
  return { from, to, insert: block.map(line => line + "\n").join("") };
}

/** Character-level head/tail trim: the safety net for a full rewrite, and exact by construction. */
function coarseDiff(before: Text, after: Text): ChangeSet {
  const oldBody = before.toString(), body = after.toString();
  let from = 0, to = oldBody.length, end = body.length;
  while (from < to && from < end && oldBody.charCodeAt(from) === body.charCodeAt(from)) from++;
  while (from < to && from < end && oldBody.charCodeAt(to - 1) === body.charCodeAt(end - 1)) { to--; end--; }
  if (from > 0 && (isLowSurrogate(oldBody.charCodeAt(from)) || isLowSurrogate(body.charCodeAt(from)))) from--;
  if (isLowSurrogate(oldBody.charCodeAt(to)) || isLowSurrogate(body.charCodeAt(end))) { to++; end++; }
  return ChangeSet.of({ from, to, insert: body.slice(from, end) }, before.length);
}

/**
 * The smallest `ChangeSet` that turns `before` into `after`, computed line by line.
 * Identical texts produce an empty set without touching the body at all.
 */
export function snapshotDiff(before: Text, after: Text): ChangeSet {
  if (before.eq(after)) return ChangeSet.empty(before.length);
  const oldLines = before.toString().split("\n");
  const newLines = after.toString().split("\n");
  const shared = Math.min(oldLines.length, newLines.length);
  let head = 0;
  while (head < shared && oldLines[head] === newLines[head]) head++;
  let tail = 0;
  while (tail < shared - head && oldLines[oldLines.length - 1 - tail] === newLines[newLines.length - 1 - tail]) tail++;
  const oldEnd = oldLines.length - tail, newEnd = newLines.length - tail;
  const ops = shortestEdit(oldLines.slice(head, oldEnd), newLines.slice(head, newEnd), MAX_D);
  if (!ops) return coarseDiff(before, after);
  const edits: Edit[] = [];
  let i = head, j = head, index = 0;
  while (index < ops.length) {
    if (ops[index] === 0) { i++; j++; index++; continue; }
    const fromLine = i, insertFrom = j;
    while (index < ops.length && ops[index] !== 0) {
      if (ops[index] === -1) i++;
      else j++;
      index++;
    }
    edits.push(hunkEdit(before, oldLines, newLines, fromLine, i, insertFrom, j));
  }
  return edits.length ? ChangeSet.of(edits, before.length) : ChangeSet.empty(before.length);
}

/**
 * Maps a change set onto the line ranges it touched in the resulting `doc`, merging ranges
 * that sit within one line of each other so a multi-line edit reads as a single hunk.
 */
export function collectChangedHunks(changes: ChangeSet, doc: Text): RemoteHunk[] {
  if (changes.empty) return [];
  const hunks: RemoteHunk[] = [];
  changes.iterChanges((_fromA, _toA, fromB, toB) => {
    const pos = Math.max(0, Math.min(fromB, doc.length));
    const endPos = Math.max(pos, Math.min(toB, doc.length));
    const line = doc.lineAt(pos).number;
    const endLine = doc.lineAt(endPos > pos ? endPos - 1 : pos).number;
    const previous = hunks[hunks.length - 1];
    if (previous && line <= previous.endLine + 2) {
      previous.endPos = Math.max(previous.endPos, endPos);
      previous.endLine = Math.max(previous.endLine, endLine);
      return;
    }
    hunks.push({ pos, endPos, line, endLine });
  });
  return hunks;
}

/* ------------------------------------------------------------ snapshot review diff */

export type DiffLineKind = "add" | "remove" | "same";

/** One rendered row of a snapshot comparison. `line` is 1-based in the text it belongs to. */
export interface DiffRow {
  kind: DiffLineKind;
  text: string;
  line: number;
}

export interface LineDiff {
  rows: DiffRow[];
  /** True when the change is larger than the preview window and rows were cut. */
  truncated: boolean;
}

/** Rows a snapshot preview renders at most; the panel scrolls, the diff itself stays light. */
const SNAPSHOT_ROWS = 500;
/** Hard ceiling on the Myers edit distance for a preview, so a rewrite falls back cheaply. */
const SNAPSHOT_MAX_D = 512;

/**
 * Line-level diff between two snapshot bodies, for the read-only comparison panel.
 *
 * It shares the Myers implementation above with remote synchronisation instead of keeping a
 * second O(N·M) LCS table: the panel only ever renders the first `maxRows` rows, so the shared
 * head and tail are trimmed and each side is clipped before the edit script is computed.
 */
export function lineDiff(before: string, after: string, maxRows = SNAPSHOT_ROWS): LineDiff {
  const oldLines = before.split("\n"), newLines = after.split("\n");
  let start = 0, oldEnd = oldLines.length, newEnd = newLines.length;
  while (start < oldEnd && start < newEnd && oldLines[start] === newLines[start]) start++;
  while (oldEnd > start && newEnd > start && oldLines[oldEnd - 1] === newLines[newEnd - 1]) { oldEnd--; newEnd--; }
  if (start === oldEnd && start === newEnd) return { rows: [], truncated: false };
  const half = Math.max(1, Math.floor(maxRows / 2));
  const old = oldLines.slice(start, Math.min(oldEnd, start + half));
  const next = newLines.slice(start, Math.min(newEnd, start + half));
  const truncated = start + old.length < oldEnd || start + next.length < newEnd;
  const rows: DiffRow[] = [];
  const ops = shortestEdit(old, next, Math.min(SNAPSHOT_MAX_D, old.length + next.length));
  if (!ops) {
    // Too many edits to describe precisely: show the clipped block as one removal then one add.
    for (let i = 0; i < old.length; i++) rows.push({ kind: "remove", text: old[i]!, line: start + i + 1 });
    for (let j = 0; j < next.length; j++) rows.push({ kind: "add", text: next[j]!, line: start + j + 1 });
    return { rows, truncated };
  }
  let i = 0, j = 0;
  for (const op of ops) {
    if (op === 0) {
      rows.push({ kind: "same", text: next[j]!, line: start + j + 1 });
      i++; j++;
    } else if (op === -1) {
      rows.push({ kind: "remove", text: old[i]!, line: start + i + 1 });
      i++;
    } else {
      rows.push({ kind: "add", text: next[j]!, line: start + j + 1 });
      j++;
    }
  }
  return { rows, truncated };
}
