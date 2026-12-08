
import type { EditorView } from "@codemirror/view";
import { mathSpans } from "./markdown/math";
import { closesFence, openFence, type Fence } from "./markdown-syntax";

const cjkScript = "\\p{Script=Han}\\p{Script=Hiragana}\\p{Script=Katakana}\\p{Script=Hangul}";
const cjk = cjkScript + "\\u2e80-\\u2fdf\\u3040-\\u30ff\\u3100-\\u312f\\u3200-\\u32ff\\uf900-\\ufaff\\ufe30-\\ufe4f";
const halfWidth = "A-Za-z0-9";
const cjkBeforeLatin = new RegExp(`([${cjk}])([${halfWidth}])`, "gu");
const latinBeforeCjk = new RegExp(`([${halfWidth}])([${cjk}])`, "gu");

function findClosingBackticks(line: string, from: number, count: number): number {
  let pos = from;
  while (pos < line.length) {
    const idx = line.indexOf("`", pos);
    if (idx === -1) return -1;
    let end = idx;
    while (end < line.length && line[end] === "`") end++;
    if (end - idx === count) return end;
    pos = end;
  }
  return -1;
}

function findMarkdownLinkTargetEnd(line: string, start: number): number {
  let j = start + 2;
  let depth = 1;
  while (j < line.length) {
    const ch = line[j]!;
    if (ch === "\\" && j + 1 < line.length) { j += 2; continue; }
    if (ch === "(") depth++;
    else if (ch === ")" && --depth === 0) return j + 1;
    j++;
  }
  return -1;
}

const URL_STOP_NON_ASCII = /[\u3000-\u303f\uff00-\uffef\u2018-\u201f]/;

function findProtectedUrlEnd(line: string, start: number): number {
  const scheme = /^https?:\/\//i.exec(line.slice(start));
  if (!scheme) return -1;
  let i = start + scheme[0].length;
  let parenDepth = 0;
  let inPath = false;
  while (i < line.length) {
    const ch = line[i]!;
    const code = line.charCodeAt(i);
    if (code <= 0x20 || ch === "<" || ch === ">" || ch === "\"" || ch === "'" || ch === "`" || ch === "[" || ch === "]") break;
    if (code > 0x7e && (!inPath || URL_STOP_NON_ASCII.test(ch))) break;
    if (ch === "/" || ch === "?" || ch === "#") inPath = true;
    if (ch === "(") parenDepth++;
    else if (ch === ")") {
      if (parenDepth === 0) break;
      parenDepth--;
    }
    i++;
  }
  while (i > start + scheme[0].length && /[.,;:!?]/.test(line[i - 1]!)) i--;
  return i > start + scheme[0].length ? i : -1;
}

function opensMathBlock(line: string): boolean {
  const trimmed = line.trim();
  return trimmed.startsWith("$$") && !trimmed.slice(2).includes("$$");
}

function closesMathBlock(line: string): boolean {
  return line.includes("$$");
}

function isEscapedAt(line: string, pos: number): boolean {
  let slashes = 0;
  for (let i = pos - 1; i >= 0 && line[i] === "\\"; i--) slashes++;
  return (slashes & 1) === 1;
}

function mapProtectedSegments(
  line: string,
  onPlain: (plain: string) => string,
  onProtected: (span: string) => string,
): string {
  let out = "";
  let plainStart = 0;
  let i = 0;
  while (i < line.length) {
    if (line[i] === "`" && !isEscapedAt(line, i)) {
      let ticks = 1;
      while (i + ticks < line.length && line[i + ticks] === "`") ticks++;
      const closeEnd = findClosingBackticks(line, i + ticks, ticks);
      if (closeEnd !== -1) {
        if (i > plainStart) out += onPlain(line.slice(plainStart, i));
        out += onProtected(line.slice(i, closeEnd));
        i = closeEnd;
        plainStart = i;
        continue;
      }
      i += ticks;
      continue;
    }
    if (line[i] === "]" && line[i + 1] === "(") {
      const targetEnd = findMarkdownLinkTargetEnd(line, i);
      if (targetEnd !== -1) {
        if (i > plainStart) out += onPlain(line.slice(plainStart, i));
        out += onProtected(line.slice(i, targetEnd));
        i = targetEnd;
        plainStart = i;
        continue;
      }
    }
    if (line[i] === "$" && !isEscapedAt(line, i)) {
      let matchedEnd = -1;
      for (const span of mathSpans(line.slice(i))) {
        if (span.from === 0) matchedEnd = i + span.to;
        break;
      }
      if (matchedEnd !== -1) {
        if (i > plainStart) out += onPlain(line.slice(plainStart, i));
        out += onProtected(line.slice(i, matchedEnd));
        i = matchedEnd;
        plainStart = i;
        continue;
      }
    }
    if (line[i] === "h" || line[i] === "H") {
      const urlEnd = findProtectedUrlEnd(line, i);
      if (urlEnd !== -1) {
        if (i > plainStart) out += onPlain(line.slice(plainStart, i));
        out += onProtected(line.slice(i, urlEnd));
        i = urlEnd;
        plainStart = i;
        continue;
      }
    }
    i++;
  }
  if (plainStart < line.length) out += onPlain(line.slice(plainStart));
  return out;
}

function mapOutsideProtectedSpans(line: string, transform: (plain: string) => string): string {
  return mapProtectedSegments(line, transform, span => span);
}

function spaceCjkLatin(line: string) {
  return line.replace(cjkBeforeLatin, "$1 $2").replace(latinBeforeCjk, "$1 $2");
}

export interface ChineseProseOptions {
  /** Insert a single space between CJK characters and half-width letters or digits. */
  spaceCjkLatin?: boolean;
}

/**
 * Tidies a Chinese manuscript without touching its wording: strips trailing blanks,
 * collapses runs of three or more empty lines down to one, and optionally adds the
 * customary space between CJK text and half-width Latin letters or digits.
 */
export function formatChineseProse(text: string, options: ChineseProseOptions = {}): string {
  const result: string[] = [];
  let run: string[] = [];
  let fence: Fence | null = null;
  let inMathBlock = false;
  const flush = () => {
    // Three or more consecutive blank lines are treated as a single paragraph break.
    result.push(...(run.length >= 3 ? run.slice(0, 1) : run));
    run = [];
  };
  for (const raw of text.replace(/\r\n?/g, "\n").split("\n")) {
    if (fence !== null) {
      if (closesFence(raw, fence)) fence = null;
      result.push(raw);
      continue;
    }
    if (inMathBlock) {
      if (closesMathBlock(raw)) inMathBlock = false;
      result.push(raw);
      continue;
    }
    const opened = openFence(raw);
    if (opened) {
      flush();
      fence = opened;
      result.push(raw);
      continue;
    }
    if (opensMathBlock(raw)) {
      flush();
      inMathBlock = true;
      result.push(raw);
      continue;
    }
    const line = raw.replace(/[ \t]+$/, "");
    if (line.trim() === "") { run.push(line); continue; }
    flush();
    result.push(options.spaceCjkLatin ? mapOutsideProtectedSpans(line, spaceCjkLatin) : line);
  }
  flush();
  return result.join("\n");
}

/* --------------------------------------------------------------- pasted text */

/** Zero-width spaces and the BOM: invisible clipboard noise, while preserving ZWJ/ZWNJ joiners. */
const invisible = /[\u200B\u2060\uFEFF]/g;
/** A CJK ideograph, kana or Hangul syllable — the characters a hard wrap cuts in the middle of. */
const cjkIdeographEnd = new RegExp(`[${cjkScript}\\u3040-\\u30ff]$`, "u");
/** CJK characters or punctuation that may legitimately continue a wrapped sentence on the next line. */
const cjkContinuationStart = new RegExp(`^[${cjkScript}\\u3000-\\u303f\\u3040-\\u30ff\\uff00-\\uffef]`, "u");
/** Lines that must never be swallowed into the one above: structure, not a broken sentence. */
const structural = /^\s*(?:[-*+>]\s|\d+[.)]\s|#{1,6}\s|\||```|~~~|(?:[-*_]\s*){3,}$)/;
/** Ending a line with one of these means the break was deliberate. */
const sentenceEnd = /[。！？；：、…—.!?:;)\]）】」』》"”']$/;

function hasClosingBackticksInParagraph(
  lines: readonly string[],
  startLine: number,
  fromCol: number,
  count: number,
): boolean {
  if (findClosingBackticks(lines[startLine]!, fromCol, count) !== -1) return true;
  for (let l = startLine + 1; l < lines.length; l++) {
    const raw = lines[l]!;
    if (raw.trim() === "" || openFence(raw) !== null) return false;
    if (findClosingBackticks(raw, 0, count) !== -1) return true;
  }
  return false;
}

/** Clean invisible noise outside inline code spans on one non-fence line, tracking multi-line backticks. */
function cleanInlineCodeLine(
  lines: readonly string[],
  lineIdx: number,
  openTicks: number | null,
): { line: string; openTicks: number | null } {
  const rawLine = lines[lineIdx]!;
  let out = "";
  let i = 0;
  let ticks = openTicks;
  while (i < rawLine.length) {
    if (ticks !== null) {
      const closeEnd = findClosingBackticks(rawLine, i, ticks);
      if (closeEnd === -1) {
        out += rawLine.slice(i);
        return { line: out, openTicks: ticks };
      }
      out += rawLine.slice(i, closeEnd);
      i = closeEnd;
      ticks = null;
      continue;
    }
    const nextTick = rawLine.indexOf("`", i);
    if (nextTick === -1) {
      out += rawLine.slice(i).replace(invisible, "");
      break;
    }
    if (nextTick > i) out += rawLine.slice(i, nextTick).replace(invisible, "");
    if (isEscapedAt(rawLine, nextTick)) {
      out += "`";
      i = nextTick + 1;
      continue;
    }
    let count = 1;
    while (nextTick + count < rawLine.length && rawLine[nextTick + count] === "`") count++;
    const closeEnd = findClosingBackticks(rawLine, nextTick + count, count);
    if (closeEnd !== -1) {
      out += rawLine.slice(nextTick, closeEnd);
      i = closeEnd;
    } else if (hasClosingBackticksInParagraph(lines, lineIdx, nextTick + count, count)) {
      out += rawLine.slice(nextTick);
      return { line: out, openTicks: count };
    } else {
      out += rawLine.slice(nextTick, nextTick + count);
      i = nextTick + count;
    }
  }
  return { line: out.replace(/[ \t]+$/, ""), openTicks: null };
}

/**
 * Turns whatever the clipboard held into text that belongs in a manuscript.
 *
 * It removes what a rich-text source leaves behind (CRLF, zero-width spaces/BOM, trailing
 * blanks), collapses runs of blank lines, and rejoins the one kind of line break that is never
 * intentional: a hard wrap in the middle of a Chinese sentence. Blank lines between paragraphs
 * survive, and so does every line that carries structure — lists, headings, quotes, tables,
 * inline code and fenced code.
 */
export function cleanPastedText(raw: string): string {
  const lines = raw.replace(/\r\n?/g, "\n").split("\n");
  const result: string[] = [];
  let blanks = 0;
  let fence: Fence | null = null;
  let inlineTicks: number | null = null;
  for (let lineIdx = 0; lineIdx < lines.length; lineIdx++) {
    const rawLine = lines[lineIdx]!;
    if (fence !== null) {
      // Inside a fence every break and trailing space is the author's; only a matching closing fence ends it.
      if (closesFence(rawLine, fence)) fence = null;
      result.push(rawLine);
      blanks = 0;
      continue;
    }
    const opened = inlineTicks === null ? openFence(rawLine) : null;
    if (opened) {
      fence = opened;
      result.push(rawLine.replace(/[ \t]+$/, ""));
      blanks = 0;
      continue;
    }
    const startedInInlineCode = inlineTicks !== null;
    if (rawLine.trim() === "") {
      inlineTicks = null;
      blanks++;
      if (blanks <= 1) result.push("");
      continue;
    }
    const cleaned = cleanInlineCodeLine(lines, lineIdx, inlineTicks);
    inlineTicks = cleaned.openTicks;
    const line = cleaned.line;
    if (line.trim() === "") { blanks++; if (blanks <= 1) result.push(""); continue; }
    blanks = 0;
    const previous = result[result.length - 1];
    if (!startedInInlineCode && inlineTicks === null && previous !== undefined && previous.trim() !== ""
      && !structural.test(previous) && !structural.test(line)
      && cjkIdeographEnd.test(previous) && !sentenceEnd.test(previous)
      && cjkContinuationStart.test(line)) {
      result[result.length - 1] = previous + line;
      continue;
    }
    result.push(line);
  }
  // A trailing blank line outside an unclosed fence only adds an empty row the author did not ask for.
  if (fence === null) {
    while (result.length && result[result.length - 1]!.trim() === "") result.pop();
  }
  return result.join("\n");
}

/* ------------------------------------------------------------ selection tools */

/** Collapses runs of blank lines down to one and drops the blanks a paste leaves at the edges. */
export function collapseExtraNewlines(text: string) {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  const result: string[] = [];
  let blanks = 0;
  let fence: Fence | null = null;
  for (const rawLine of lines) {
    if (fence !== null) {
      if (closesFence(rawLine, fence)) fence = null;
      result.push(rawLine);
      blanks = 0;
      continue;
    }
    const opened = openFence(rawLine);
    if (opened) {
      fence = opened;
      result.push(rawLine.replace(/[ \t]+$/, ""));
      blanks = 0;
      continue;
    }
    const line = rawLine.replace(/[ \t]+$/, "");
    if (line.trim() === "") { blanks++; if (blanks <= 1) result.push(""); continue; }
    blanks = 0;
    result.push(line);
  }
  while (result.length && result[0]!.trim() === "") result.shift();
  if (fence === null) {
    while (result.length && result[result.length - 1]!.trim() === "") result.pop();
  }
  return result.join("\n");
}

/** Half-width punctuation that reads as a full-width mark when it sits next to Chinese text. */
const punctuationPairs: readonly (readonly [RegExp, string])[] = [
  [new RegExp(`(?<=[${cjk}\\uff00-\\uffef]),[ \\t]*`, "gu"), "，"],
  [new RegExp(`(?<=[${cjk}\\uff00-\\uffef])\\.(?![.\\w])[ \\t]*`, "gu"), "。"],
  [new RegExp(`(?<=[${cjk}\\uff00-\\uffef])![ \\t]*`, "gu"), "！"],
  [new RegExp(`(?<=[${cjk}\\uff00-\\uffef])\\?[ \\t]*`, "gu"), "？"],
  [new RegExp(`(?<=[${cjk}\\uff00-\\uffef]):[ \\t]*`, "gu"), "："],
  [new RegExp(`(?<=[${cjk}\\uff00-\\uffef]);[ \\t]*`, "gu"), "；"],
];
/** Balanced parentheses whose interior carries CJK text become full-width as a matched pair. */
const cjkBalancedParens = new RegExp(`\\(([^()\\n]*[${cjk}][^()\\n]*)\\)`, "gu");
/** Blanks that never belong between Chinese text and its own punctuation. */
const spaceBeforeCjkPunctuation = new RegExp(`([${cjk}])[ \\t]+(?=[，。、；：？！）》」』】])`, "gu");
const spaceAfterCjkPunctuation = new RegExp(`(?<=[（《「『【])[ \\t]+(?=[${cjk}])`, "gu");

function uniqueSentinel(line: string): string {
  let token = "\uE000";
  while (line.includes(token)) token += "\uE000";
  return token;
}

function normalizeCjkParens(line: string): string {
  const placeholders: string[] = [];
  const sentinel = uniqueSentinel(line);
  const masked = mapProtectedSegments(
    line,
    plain => plain,
    span => {
      const idx = placeholders.length;
      placeholders.push(span);
      return `${sentinel}${idx}${sentinel}`;
    },
  );

  let current = masked;
  for (;;) {
    const next = current.replace(cjkBalancedParens, "（$1）");
    if (next === current) break;
    current = next;
  }
  if (!placeholders.length) return current;
  return current.replace(
    new RegExp(`${sentinel}(\\d+)${sentinel}`, "g"),
    (_m, idx: string) => placeholders[Number(idx)] ?? "",
  );
}

function normalizePlainChunk(chunk: string): string {
  let line = chunk.replace(/[ \t]{2,}/g, " ");
  for (const [pattern, replacement] of punctuationPairs) line = line.replace(pattern, replacement);
  line = line.replace(spaceBeforeCjkPunctuation, "$1").replace(spaceAfterCjkPunctuation, "");
  return spaceCjkLatin(line);
}

/**
 * The typographic pass a Chinese manuscript needs and an English one does not: a space between
 * CJK and Latin text, full-width punctuation where Chinese is what surrounds it, and no stray
 * blanks around CJK punctuation. URLs, math, link targets, inline code and fenced code blocks are
 * protected, and leading indentation and line breaks are preserved.
 */
export function normalizeTypographyAndPunctuation(text: string) {
  let fence: Fence | null = null;
  let inMathBlock = false;
  return text.replace(/\r\n?/g, "\n").split("\n").map(rawLine => {
    if (fence !== null) {
      if (closesFence(rawLine, fence)) fence = null;
      return rawLine;
    }
    if (inMathBlock) {
      if (closesMathBlock(rawLine)) inMathBlock = false;
      return rawLine;
    }
    const opened = openFence(rawLine);
    if (opened) {
      fence = opened;
      return rawLine;
    }
    if (opensMathBlock(rawLine)) {
      inMathBlock = true;
      return rawLine;
    }
    const indentMatch = /^([ \t]*)(.*)$/.exec(rawLine)!;
    const indent = indentMatch[1]!;
    const rest = indentMatch[2]!;
    if (!rest) return rawLine;
    const normalized = mapOutsideProtectedSpans(normalizeCjkParens(rest), normalizePlainChunk);
    return indent + normalized;
  }).join("\n");
}

/** `**text**` when it is not bold yet, plain text when the selection already carries the marks. */
export function toggleBold(text: string) {
  const bold = text.length > 4 && text.startsWith("**") && text.endsWith("**")
    && !text.slice(2, -2).includes("**");
  return bold ? text.slice(2, -2) : "**" + text + "**";
}

/** `*text*` — or plain text again when the selection is already wrapped in single asterisks. */
export function toggleItalic(text: string) {
  const italic = text.length > 2 && text.startsWith("*") && text.endsWith("*")
    && !text.startsWith("**") && (!text.endsWith("**") || text.endsWith("***"))
    && !/(?<!\*)\*(?!\*)/.test(text.slice(1, -1));
  return italic ? text.slice(1, -1) : "*" + text + "*";
}

/** `~~text~~`, or the bare text again when the strike marks are already there. */
export function toggleStrikethrough(text: string) {
  const struck = text.length > 4 && text.startsWith("~~") && text.endsWith("~~")
    && !text.slice(2, -2).includes("~~");
  return struck ? text.slice(2, -2) : "~~" + text + "~~";
}

/** `` `text` ``, or the bare text again when the backticks are already there. */
export function toggleInlineCode(text: string) {
  const coded = text.length > 2 && text.startsWith("`") && text.endsWith("`")
    && !text.startsWith("``") && !text.endsWith("``")
    && !text.slice(1, -1).includes("`");
  return coded ? text.slice(1, -1) : "`" + text + "`";
}

/**
 * Turns the selection into a Markdown link.
 *
 * A selection that already is a link goes back to its label, a bare URL becomes its own link, and
 * anything else gets the `(url)` placeholder the author fills in.
 */
export function wrapLink(text: string) {
  const linked = /^\[([^\]]*)\]\(([^)\s]+)\)$/.exec(text);
  if (linked) return linked[1]!;
  return /^https?:\/\/\S+$/.test(text.trim()) ? "[" + text + "](" + text + ")" : "[" + text + "](url)";
}

/** Prefixes every non-empty line with `- [ ] `, or strips the task marker when they all have one. */
export function toggleTaskList(text: string) {
  const lines = text.split("\n");
  const task = /^(\s*)[-*+]\s+\[[ xX]\]\s?/;
  const allTasks = lines.every(line => line.trim() === "" || task.test(line));
  return lines.map(line => {
    if (line.trim() === "") return line;
    return allTasks ? line.replace(task, "$1") : "- [ ] " + line;
  }).join("\n");
}

/** Prefixes every line with `> `, or strips the prefix when the whole selection already has it. */
export function toggleQuote(text: string) {
  const lines = text.split("\n");
  const quoted = lines.every(line => line.trim() === "" || /^>\s?/.test(line));
  return lines.map(line => quoted ? line.replace(/^>\s?/, "") : (line.trim() === "" ? line : "> " + line)).join("\n");
}

/** Wraps the selection in a fenced block, or unwraps it when the fences are already inside. */
export function wrapCodeBlock(text: string) {
  const fenced = /^```[^\n]*\n([\s\S]*?)\n?```$/.exec(text);
  return fenced ? fenced[1]! : "```\n" + text + "\n```";
}

/** Turns every line into a `- ` item, or back into plain lines when they all already are. */
export function toggleBulletList(text: string) {
  const lines = text.split("\n");
  const bullet = /^(\s*)[-*+]\s/;
  const listed = lines.every(line => line.trim() === "" || bullet.test(line));
  return lines.map(line => listed ? line.replace(bullet, "$1") : (line.trim() === "" ? line : "- " + line)).join("\n");
}

/**
 * Rewrites the current selection with one transformed string, as a single undoable step.
 *
 * Returns `false` — and dispatches nothing — when there is no selection, the viewport is
 * read-only, or the transform turned out to be a no-op, so a menu row never costs the reader an
 * undo they have to walk back through.
 */
export function formatSelection(view: EditorView, transform: (text: string) => string): boolean {
  const { from, to } = view.state.selection.main;
  if (from === to || view.state.readOnly) return false;
  const before = view.state.doc.sliceString(from, to);
  const after = transform(before);
  if (after === before) return false;
  view.dispatch({
    changes: { from, to, insert: after },
    selection: { anchor: from, head: from + after.length },
    userEvent: "input.format",
  });
  return true;
}
