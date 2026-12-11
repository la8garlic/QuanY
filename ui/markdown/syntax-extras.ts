/**
 * Modern Markdown extras: YAML Frontmatter, `==highlight==`, `[^footnote]` and the
 * Obsidian-style callout marker.
 *
 * Everything here is a pure string-in / data-out function — no DOM, no CodeMirror, no editor
 * state — so `syntax-extras.check.ts` exercises exactly the rules the preview and the Live
 * Preview run. Turning these results into elements is the callers' job (`preview.tsx` for the
 * page, `live-preview.ts` for the decorations).
 */
import { closesFence, openFence, type Fence } from "../markdown-syntax";
import { mathSpans } from "./math";

/** Newlines are normalised once, so every line number below counts the same way. */
const normalize = (source: string) => source.replace(/\r\n?/g, "\n");

export interface TextRange {
  readonly from: number;
  readonly to: number;
}

/* ------------------------------------------------------------------ frontmatter */

export interface FrontmatterEntry {
  readonly key: string;
  readonly value: string;
}

export interface Frontmatter {
  readonly entries: FrontmatterEntry[];
  /** 1-based number of the closing `---` / `...` line. */
  readonly endLine: number;
}

const FRONTMATTER_OPEN = /^---[ \t]*$/;
const FRONTMATTER_CLOSE = /^(?:---|\.\.\.)[ \t]*$/;
/** One scalar `key: value` row. Nested maps, lists and comments are deliberately skipped. */
const FRONTMATTER_ENTRY = /^([^\s:#][^:]*?)[ \t]*:[ \t]*(.*)$/;

function parseFrontmatterLines(lines: readonly string[]): Frontmatter | null {
  if (!FRONTMATTER_OPEN.test(lines[0] ?? "")) return null;
  for (let index = 1; index < lines.length; index++) {
    if (!FRONTMATTER_CLOSE.test(lines[index] ?? "")) continue;
    const entries: FrontmatterEntry[] = [];
    for (let row = 1; row < index; row++) {
      const match = FRONTMATTER_ENTRY.exec(lines[row]!);
      if (!match) continue;
      const key = match[1]!.trim();
      const value = unquote(match[2]!.trim());
      if (key) entries.push({ key, value });
    }
    return { entries, endLine: index + 1 };
  }
  return null;
}

function unquote(value: string) {
  if (value.length >= 2 && (value[0] === '"' || value[0] === "'") && value.endsWith(value[0]!)) {
    return value.slice(1, -1);
  }
  return value;
}

/**
 * A YAML frontmatter block, or `null`.
 *
 * It only counts when the very first line is exactly `---` (trailing blanks allowed) AND a
 * later line closes it with `---` or `...`. A `---` in the middle of a document is a horizontal
 * rule, never an opening fence, and an unclosed `---` stays ordinary text.
 */
export function parseFrontmatter(source: string): Frontmatter | null {
  return parseFrontmatterLines(normalize(source).split("\n"));
}

/**
 * The document with its frontmatter removed.
 *
 * `startLine` is the 1-based source line of the first body line, so headings keep the numbers
 * the caret and the outline count.
 */
export function splitFrontmatter(source: string): { frontmatter: Frontmatter | null; body: string; startLine: number } {
  const lines = normalize(source).split("\n");
  const frontmatter = parseFrontmatterLines(lines);
  if (!frontmatter) return { frontmatter: null, body: source, startLine: 1 };
  return { frontmatter, body: lines.slice(frontmatter.endLine).join("\n"), startLine: frontmatter.endLine + 1 };
}

/* ------------------------------------------------------------------ callouts */

export type CalloutKind = "note" | "tip" | "important" | "warning" | "caution";

const CALLOUT = /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\](?:[ \t]+([^\r\n]*))?$/i;

export interface CalloutMatch {
  readonly kind: CalloutKind;
  /** Whatever the author wrote after the marker on the same line, possibly empty. */
  readonly title: string;
}

/** `[!NOTE]` (any case) on the first line of a paragraph, or `null` for ordinary quoted text. */
export function calloutMatch(text: string): CalloutMatch | null {
  const firstLine = text.replace(/^\s+/, "").split(/\r?\n/, 1)[0] ?? "";
  const match = CALLOUT.exec(firstLine);
  if (!match) return null;
  return { kind: match[1]!.toLowerCase() as CalloutKind, title: (match[2] ?? "").trim() };
}

/* ------------------------------------------------------------------ inline code / math / URL protection */

function inlineCodeRanges(line: string): TextRange[] {
  const ranges: TextRange[] = [];
  let index = 0;
  while (index < line.length) {
    const at = line.indexOf("`", index);
    if (at < 0) break;
    let ticks = 1;
    while (line[at + ticks] === "`") ticks++;
    let close = at + ticks;
    let end = -1;
    while (close < line.length) {
      const next = line.indexOf("`", close);
      if (next < 0) break;
      let run = 1;
      while (line[next + run] === "`") run++;
      if (run === ticks) { end = next + run; break; }
      close = next + run;
    }
    if (end < 0) { index = at + ticks; continue; }
    ranges.push({ from: at, to: end });
    index = end;
  }
  return ranges;
}

function maskRangesWithSpaces(line: string, ranges: readonly TextRange[]): string {
  if (!ranges.length) return line;
  let out = "";
  let cursor = 0;
  for (const range of ranges) {
    if (range.from > cursor) out += line.slice(cursor, range.from);
    out += " ".repeat(range.to - range.from);
    cursor = range.to;
  }
  return out + line.slice(cursor);
}

function isEscaped(line: string, index: number): boolean {
  let slashes = 0;
  for (let i = index - 1; i >= 0 && line[i] === "\\"; i--) slashes++;
  return (slashes & 1) === 1;
}

function linkDestinationRanges(line: string, codeRanges: readonly TextRange[]): TextRange[] {
  const ranges: TextRange[] = [];
  let i = 0;
  while (i < line.length) {
    const idx = line.indexOf("](", i);
    if (idx < 0) break;
    if (isEscaped(line, idx) || insideAny(codeRanges, idx, idx + 2)) {
      i = idx + 2;
      continue;
    }
    const openParen = idx + 1;
    let depth = 1;
    let k = openParen + 1;
    while (k < line.length && depth > 0) {
      const ch = line[k]!;
      if (ch === "\\") {
        k += 2;
        continue;
      }
      if (ch === "(") depth++;
      else if (ch === ")") depth--;
      k++;
    }
    if (depth === 0) {
      ranges.push({ from: openParen, to: k });
      i = k;
    } else {
      i = idx + 2;
    }
  }
  return ranges;
}

const BARE_URL = /https?:\/\/[^\s<>\]"')\u3000）】」]+/gi;

/**
 * Spans of one line that no inline rewrite may touch: inline code runs, `$…$` math,
 * Markdown `](...)` link destinations, and bare `http(s)://...` URLs.
 *
 * Multi-line fenced blocks and `$$...$$` display math blocks are handled at document level by
 * `scanProtectedBlocks`.
 */
export function protectedRanges(line: string): TextRange[] {
  const codeRanges = inlineCodeRanges(line);
  const ranges: TextRange[] = [...codeRanges];
  const maskedForMath = maskRangesWithSpaces(line, codeRanges);
  for (const span of mathSpans(maskedForMath)) ranges.push({ from: span.from, to: span.to });
  for (const dest of linkDestinationRanges(line, codeRanges)) ranges.push(dest);
  for (const match of line.matchAll(BARE_URL)) {
    ranges.push({ from: match.index, to: match.index + match[0].length });
  }
  ranges.sort((left, right) => left.from - right.from);
  return ranges;
}

function insideAny(ranges: readonly TextRange[], from: number, to: number) {
  return ranges.some(range => from < range.to && to > range.from);
}

interface LineBlockScan {
  readonly fenced: boolean[];
  readonly mathProtected: TextRange[][];
  readonly insideMultiLineMath: boolean[];
}

/** Scan fences and multi-line `$$...$$` math blocks across all lines of a document. */
function scanLineBlocks(lines: readonly string[]): LineBlockScan {
  const n = lines.length;
  const fenced = new Array<boolean>(n).fill(false);
  const mathProtected: TextRange[][] = Array.from({ length: n }, () => []);
  const insideMultiLineMath = new Array<boolean>(n).fill(false);

  let fence: Fence | null = null;
  for (let i = 0; i < n; i++) {
    const line = lines[i]!;
    if (fence) {
      fenced[i] = true;
      if (closesFence(line, fence)) fence = null;
      continue;
    }
    const opened = openFence(line);
    if (opened) {
      fence = opened;
      fenced[i] = true;
    }
  }

  let i = 0;
  while (i < n) {
    if (fenced[i]) { i++; continue; }
    const start = i;
    while (i < n && !fenced[i]) i++;
    const end = i;

    const lineStarts: number[] = [];
    const maskedLines: string[] = [];
    let offset = 0;
    for (let k = start; k < end; k++) {
      lineStarts.push(offset);
      const raw = lines[k]!;
      maskedLines.push(maskRangesWithSpaces(raw, inlineCodeRanges(raw)));
      offset += raw.length + 1;
    }
    const chunk = maskedLines.join("\n");
    for (const span of mathSpans(chunk)) {
      // Find overlapping lines in [start, end)
      let lo = 0;
      let hi = end - start - 1;
      while (lo < hi) {
        const mid = (lo + hi + 1) >> 1;
        if (lineStarts[mid]! <= span.from) lo = mid;
        else hi = mid - 1;
      }
      const firstRel = lo;
      for (let rel = firstRel; rel < end - start; rel++) {
        const lStart = lineStarts[rel]!;
        if (lStart >= span.to) break;
        const lineIdx = start + rel;
        const lLen = lines[lineIdx]!.length;
        const localFrom = Math.max(0, span.from - lStart);
        const localTo = Math.min(lLen, span.to - lStart);
        if (localFrom < localTo) mathProtected[lineIdx]!.push({ from: localFrom, to: localTo });
        if (span.to > lStart + lLen || span.from < lStart) {
          insideMultiLineMath[lineIdx] = true;
        }
      }
    }
  }

  return { fenced, mathProtected, insideMultiLineMath };
}

/* ------------------------------------------------------------------ ==highlight== */

interface HighlightMatch {
  readonly from: number;
  readonly to: number;
  readonly innerFrom: number;
  readonly innerTo: number;
}

/**
 * Every `==pair==` on one line.
 *
 * A hand-written scan rather than one greedy regex, so `$a==b$ 和 ==c==` keeps the second pair:
 * a rejected candidate only advances past its opening run, never past the next pair's opener.
 */
function highlightMatches(line: string, extraProtected: readonly TextRange[] = []): HighlightMatch[] {
  const guarded = extraProtected.length ? [...protectedRanges(line), ...extraProtected] : protectedRanges(line);
  const matches: HighlightMatch[] = [];
  let index = 0;
  while (index < line.length) {
    const open = line.indexOf("==", index);
    if (open < 0) break;
    const close = line.indexOf("==", open + 2);
    if (close < 0) break;
    const inner = line.slice(open + 2, close);
    if (!inner.trim() || inner.includes("=") || inner.includes("\n") || insideAny(guarded, open, close + 2)) {
      index = open + 2;
      continue;
    }
    matches.push({ from: open, to: close + 2, innerFrom: open + 2, innerTo: close });
    index = close + 2;
  }
  return matches;
}

/** Inner text ranges of every `==highlight==` on one line, skipping code, math, and URLs. */
export function highlightRanges(line: string): TextRange[] {
  return highlightMatches(line).map(match => ({ from: match.innerFrom, to: match.innerTo }));
}

const escapeHtmlText = (text: string) => text.replace(/[&<>]/g, ch => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" }[ch]!));

function highlightLine(line: string, extraProtected: readonly TextRange[] = []): string {
  let out = "";
  let cursor = 0;
  for (const match of highlightMatches(line, extraProtected)) {
    out += line.slice(cursor, match.from);
    out += '<mark class="md-highlight">' + escapeHtmlText(line.slice(match.innerFrom, match.innerTo)) + "</mark>";
    cursor = match.to;
  }
  return out + line.slice(cursor);
}

/**
 * Rewrite `==text==` into `<mark class="md-highlight">text</mark>` before `marked` sees it.
 *
 * Fenced code blocks and multi-line `$$...$$` blocks are copied verbatim, and inline code,
 * `$…$` math, link destinations, and bare URLs are protected, so a `==` that means something
 * else never becomes a highlight. The mark element is later washed by the same DOMPurify pass
 * as the rest of the page.
 */
export function applyHighlights(source: string): string {
  const lines = normalize(source).split("\n");
  const scan = scanLineBlocks(lines);
  return lines
    .map((line, i) => scan.fenced[i] ? line : highlightLine(line, scan.mathProtected[i]))
    .join("\n");
}

/* ------------------------------------------------------------------ footnotes */

export interface Footnote {
  readonly id: string;
  readonly text: string;
  /** 1-based number in order of first reference. */
  readonly number: number;
}

export interface FootnoteScan {
  /** The body with every definition line removed and every reference replaced by a token. */
  readonly body: string;
  /** Only the definitions that are actually referenced, numbered by first use. */
  readonly footnotes: Footnote[];
}

const FOOTNOTE_DEFINITION = /^\[\^([^\]\s]+)\]:[ \t]*(.*)$/;
const FOOTNOTE_REFERENCE = /\[\^([^\]\s]+)\]/g;

/** The private-use token that survives `marked` and DOMPurify as plain text. */
export function footnoteToken(number: number) {
  return "\u0001md-fn-" + number + "\u0001";
}

export const FOOTNOTE_TOKEN = /\u0001md-fn-(\d+)\u0001/g;

function replaceReferences(
  line: string,
  extraProtected: readonly TextRange[],
  definitions: ReadonlyMap<string, string>,
  numbers: Map<string, number>,
  footnotes: Footnote[],
): string {
  const protected_ = extraProtected.length ? [...protectedRanges(line), ...extraProtected] : protectedRanges(line);
  let out = "";
  let cursor = 0;
  for (const match of line.matchAll(FOOTNOTE_REFERENCE)) {
    const start = match.index;
    const end = start + match[0].length;
    if (start < cursor) continue;
    if (insideAny(protected_, start, end)) continue;
    const id = match[1]!;
    const text = definitions.get(id);
    if (text === undefined) continue;
    let number = numbers.get(id);
    if (number === undefined) {
      number = numbers.size + 1;
      numbers.set(id, number);
      footnotes.push({ id, text, number });
    }
    out += line.slice(cursor, start) + footnoteToken(number);
    cursor = end;
  }
  return out + line.slice(cursor);
}

/**
 * Collect `[^id]: 定义` lines and number the `[^id]` references that pair with them.
 *
 * A reference without a definition stays literal, a definition nobody references is dropped,
 * and code fences / inline code / math / URLs keep their brackets untouched.
 */
export function extractFootnotes(source: string): FootnoteScan {
  const lines = normalize(source).split("\n");
  const scan = scanLineBlocks(lines);
  const definitions = new Map<string, string>();
  const kept: { line: string; code: boolean; mathProtected: readonly TextRange[] }[] = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!;
    if (scan.fenced[i]) {
      kept.push({ line, code: true, mathProtected: [] });
      continue;
    }
    if (!scan.insideMultiLineMath[i]) {
      const definition = FOOTNOTE_DEFINITION.exec(line);
      if (definition) {
        const id = definition[1]!;
        if (!definitions.has(id)) definitions.set(id, (definition[2] ?? "").trim());
        continue;
      }
    }
    kept.push({ line, code: false, mathProtected: scan.mathProtected[i]! });
  }
  const numbers = new Map<string, number>();
  const footnotes: Footnote[] = [];
  const body = kept
    .map(entry => entry.code ? entry.line : replaceReferences(entry.line, entry.mathProtected, definitions, numbers, footnotes))
    .join("\n");
  return { body, footnotes };
}
