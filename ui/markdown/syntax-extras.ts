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
  const lines = normalize(source).split("\n");
  if (!FRONTMATTER_OPEN.test(lines[0] ?? "")) return null;
  for (let index = 1; index < lines.length; index++) {
    if (!FRONTMATTER_CLOSE.test(lines[index] ?? "")) continue;
    const entries: FrontmatterEntry[] = [];
    for (const line of lines.slice(1, index)) {
      const match = FRONTMATTER_ENTRY.exec(line);
      if (!match) continue;
      const key = match[1]!.trim();
      const value = unquote(match[2]!.trim());
      if (key) entries.push({ key, value });
    }
    return { entries, endLine: index + 1 };
  }
  return null;
}

/**
 * The document with its frontmatter removed.
 *
 * `startLine` is the 1-based source line of the first body line, so headings keep the numbers
 * the caret and the outline count.
 */
export function splitFrontmatter(source: string): { frontmatter: Frontmatter | null; body: string; startLine: number } {
  const frontmatter = parseFrontmatter(source);
  if (!frontmatter) return { frontmatter: null, body: source, startLine: 1 };
  const lines = normalize(source).split("\n");
  return { frontmatter, body: lines.slice(frontmatter.endLine).join("\n"), startLine: frontmatter.endLine + 1 };
}

/* ------------------------------------------------------------------ callouts */

export type CalloutKind = "note" | "tip" | "important" | "warning" | "caution";

const CALLOUT = /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\][ \t]*(.*)$/i;

export interface CalloutMatch {
  readonly kind: CalloutKind;
  /** Whatever the author wrote after the marker on the same line, possibly empty. */
  readonly title: string;
}

/** `[!NOTE]` (any case) at the start of a paragraph, or `null` for ordinary quoted text. */
export function calloutMatch(text: string): CalloutMatch | null {
  const match = CALLOUT.exec(text.trim());
  if (!match) return null;
  return { kind: match[1]!.toLowerCase() as CalloutKind, title: (match[2] ?? "").trim() };
}

/* ------------------------------------------------------------------ inline code / math protection */

/**
 * Spans of one line that no inline rewrite may touch: inline code runs and `$…$` math.
 *
 * Fenced blocks are handled a level up by the line scanner, so this only has to be line-local.
 */
export function protectedRanges(line: string): TextRange[] {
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
  for (const span of mathSpans(line)) ranges.push({ from: span.from, to: span.to });
  ranges.sort((left, right) => left.from - right.from);
  return ranges;
}

function insideAny(ranges: readonly TextRange[], from: number, to: number) {
  return ranges.some(range => from < range.to && to > range.from);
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
function highlightMatches(line: string): HighlightMatch[] {
  const guarded = protectedRanges(line);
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

/** Inner text ranges of every `==highlight==` on one line, skipping code and math. */
export function highlightRanges(line: string): TextRange[] {
  return highlightMatches(line).map(match => ({ from: match.innerFrom, to: match.innerTo }));
}

const escapeHtmlText = (text: string) => text.replace(/[&<>]/g, ch => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" }[ch]!));

function highlightLine(line: string): string {
  let out = "";
  let cursor = 0;
  for (const match of highlightMatches(line)) {
    out += line.slice(cursor, match.from);
    out += '<mark class="md-highlight">' + escapeHtmlText(line.slice(match.innerFrom, match.innerTo)) + "</mark>";
    cursor = match.to;
  }
  return out + line.slice(cursor);
}

/**
 * Rewrite `==text==` into `<mark class="md-highlight">text</mark>` before `marked` sees it.
 *
 * Fenced code blocks are copied verbatim, and inline code / math on a line is protected, so a
 * `==` that means something else never becomes a highlight. The mark element is later washed by
 * the same DOMPurify pass as the rest of the page.
 */
export function applyHighlights(source: string): string {
  const lines = normalize(source).split("\n");
  const out: string[] = [];
  let fence: Fence | null = null;
  for (const line of lines) {
    if (fence) {
      if (closesFence(line, fence)) fence = null;
      out.push(line);
      continue;
    }
    const opened = openFence(line);
    if (opened) {
      fence = opened;
      out.push(line);
      continue;
    }
    out.push(highlightLine(line));
  }
  return out.join("\n");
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
  definitions: ReadonlyMap<string, string>,
  numbers: Map<string, number>,
  footnotes: Footnote[],
): string {
  const protected_ = protectedRanges(line);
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
 * and code fences / inline code / math keep their brackets untouched.
 */
export function extractFootnotes(source: string): FootnoteScan {
  const lines = normalize(source).split("\n");
  const definitions = new Map<string, string>();
  const kept: { line: string; code: boolean }[] = [];
  let fence: Fence | null = null;
  for (const line of lines) {
    if (fence) {
      if (closesFence(line, fence)) fence = null;
      kept.push({ line, code: true });
      continue;
    }
    const opened = openFence(line);
    if (opened) {
      fence = opened;
      kept.push({ line, code: true });
      continue;
    }
    const definition = FOOTNOTE_DEFINITION.exec(line);
    if (definition) {
      const id = definition[1]!;
      if (!definitions.has(id)) definitions.set(id, (definition[2] ?? "").trim());
      continue;
    }
    kept.push({ line, code: false });
  }
  const numbers = new Map<string, number>();
  const footnotes: Footnote[] = [];
  const body = kept
    .map(entry => entry.code ? entry.line : replaceReferences(entry.line, definitions, numbers, footnotes))
    .join("\n");
  return { body, footnotes };
}
