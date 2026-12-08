
import type { EditorView } from "@codemirror/view";
import { closesFence, openFence, type Fence } from "./markdown-syntax";

const cjk = "\\u2e80-\\u2fdf\\u3040-\\u30ff\\u3100-\\u312f\\u3200-\\u4dbf\\u4e00-\\u9fff\\uac00-\\ud7af\\uf900-\\ufaff\\ufe30-\\ufe4f";
const halfWidth = "A-Za-z0-9";
const cjkBeforeLatin = new RegExp("([" + cjk + "])([" + halfWidth + "])", "g");
const latinBeforeCjk = new RegExp("([" + halfWidth + "])([" + cjk + "])", "g");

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

function mapOutsideProtectedSpans(line: string, transform: (plain: string) => string): string {
  let out = "";
  let plainStart = 0;
  let i = 0;
  while (i < line.length) {
    if (line[i] === "`") {
      let ticks = 1;
      while (i + ticks < line.length && line[i + ticks] === "`") ticks++;
      const closeEnd = findClosingBackticks(line, i + ticks, ticks);
      if (closeEnd !== -1) {
        if (i > plainStart) out += transform(line.slice(plainStart, i));
        out += line.slice(i, closeEnd);
        i = closeEnd;
        plainStart = i;
        continue;
      }
      i += ticks;
      continue;
    }
    if ((line[i] === "h" || line[i] === "H") && /^https?:\/\/\S+/i.test(line.slice(i))) {
      const match = /^https?:\/\/\S+/i.exec(line.slice(i))!;
      if (i > plainStart) out += transform(line.slice(plainStart, i));
      out += match[0];
      i += match[0].length;
      plainStart = i;
      continue;
    }
    i++;
  }
  if (plainStart < line.length) out += transform(line.slice(plainStart));
  return out;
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
  const flush = () => {
    // Three or more consecutive blank lines are treated as a single paragraph break.
    result.push(...(run.length >= 3 ? run.slice(0, 1) : run));
    run = [];
  };
  for (const raw of text.split("\n")) {
    if (fence !== null) {
      if (closesFence(raw, fence)) fence = null;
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
    const line = raw.replace(/[ \t]+$/, "");
    if (line.trim() === "") { run.push(line); continue; }
    flush();
    result.push(options.spaceCjkLatin ? mapOutsideProtectedSpans(line, spaceCjkLatin) : line);
  }
  flush();
  return result.join("\n");
}

/* --------------------------------------------------------------- pasted text */

/** Zero-width spaces, joiners and the BOM: invisible, and never what the author meant to paste. */
const invisible = /[\u200B-\u200D\u2060\uFEFF]/g;
/** A CJK ideograph, kana or Hangul syllable — the characters a hard wrap cuts in the middle of. */
const cjkIdeograph = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uac00-\ud7af]/;
/** CJK punctuation that may legitimately start a continuation line. */
const cjkPunctuation = /[\u3000-\u303f\uff00-\uffef]/;
/** Lines that must never be swallowed into the one above: structure, not a broken sentence. */
const structural = /^\s*(?:[-*+>]\s|\d+[.)]\s|#{1,6}\s|\||```|~~~|(?:[-*_]\s*){3,}$)/;
/** Ending a line with one of these means the break was deliberate. */
const sentenceEnd = /[。！？；：、…—.!?:;)\]）】」』》"”']$/;

/**
 * Turns whatever the clipboard held into text that belongs in a manuscript.
 *
 * It removes what a rich-text source leaves behind (CRLF, zero-width characters, trailing
 * blanks), collapses runs of blank lines, and rejoins the one kind of line break that is never
 * intentional: a hard wrap in the middle of a Chinese sentence. Blank lines between paragraphs
 * survive, and so does every line that carries structure — lists, headings, quotes, tables and
 * fenced code.
 */
export function cleanPastedText(raw: string): string {
  const lines = raw.replace(/\r\n?/g, "\n").replace(invisible, "").split("\n");
  const result: string[] = [];
  let blanks = 0;
  let fence: Fence | null = null;
  for (const rawLine of lines) {
    if (fence !== null) {
      // Inside a fence every break and trailing space is the author's; only a matching closing fence ends it.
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
    const previous = result[result.length - 1];
    if (previous !== undefined && previous.trim() !== "" && !structural.test(previous) && !structural.test(line)
      && cjkIdeograph.test(previous.at(-1) ?? "") && !sentenceEnd.test(previous)
      && (cjkIdeograph.test(line[0] ?? "") || cjkPunctuation.test(line[0] ?? ""))) {
      result[result.length - 1] = previous + line;
      continue;
    }
    result.push(line);
  }
  // A trailing blank line only ever adds an empty row the author did not ask for.
  while (result.length > 1 && result[result.length - 1]!.trim() === "" && result[result.length - 2]!.trim() === "") result.pop();
  return result.join("\n");
}

/* ------------------------------------------------------------ selection tools */

/** Collapses runs of blank lines down to one and drops the blanks a paste leaves at the edges. */
export function collapseExtraNewlines(text: string) {
  const lines = text.replace(/\r\n?/g, "\n").split("\n").map(line => line.replace(/[ \t]+$/, ""));
  const result: string[] = [];
  let blanks = 0;
  for (const line of lines) {
    if (line.trim() === "") { blanks++; if (blanks <= 1) result.push(""); continue; }
    blanks = 0;
    result.push(line);
  }
  while (result.length && result[0]!.trim() === "") result.shift();
  while (result.length && result[result.length - 1]!.trim() === "") result.pop();
  return result.join("\n");
}

/** Half-width punctuation that reads as a full-width mark when it sits next to Chinese text. */
const punctuationPairs: readonly (readonly [RegExp, string])[] = [
  [/(?<=[\u3400-\u9fff\uff00-\uffef]),[ \t]*/g, "，"],
  [/(?<=[\u3400-\u9fff\uff00-\uffef])\.[ \t]*/g, "。"],
  [/(?<=[\u3400-\u9fff\uff00-\uffef])![ \t]*/g, "！"],
  [/(?<=[\u3400-\u9fff\uff00-\uffef])\?[ \t]*/g, "？"],
  [/(?<=[\u3400-\u9fff\uff00-\uffef]):[ \t]*/g, "："],
  [/(?<=[\u3400-\u9fff\uff00-\uffef]);[ \t]*/g, "；"],
];
/** Balanced parentheses whose interior carries CJK text become full-width as a matched pair. */
const cjkBalancedParens = /\(([^()\n]*[\u3400-\u9fff][^()\n]*)\)/g;
/** Blanks that never belong between Chinese text and its own punctuation. */
const spaceBeforeCjkPunctuation = /([\u3400-\u9fff])[ \t]+(?=[，。、；：？！）》」』】])/g;
const spaceAfterCjkPunctuation = /(?<=[（《「『【])[ \t]+(?=[\u3400-\u9fff])/g;

function normalizeCjkParens(line: string): string {
  const placeholders: string[] = [];
  const masked = (() => {
    let out = "";
    let i = 0;
    while (i < line.length) {
      if (line[i] === "`") {
        let ticks = 1;
        while (i + ticks < line.length && line[i + ticks] === "`") ticks++;
        const closeEnd = findClosingBackticks(line, i + ticks, ticks);
        if (closeEnd !== -1) {
          placeholders.push(line.slice(i, closeEnd));
          out += "\u0001";
          i = closeEnd;
          continue;
        }
        out += line.slice(i, i + ticks);
        i += ticks;
        continue;
      }
      if ((line[i] === "h" || line[i] === "H") && /^https?:\/\/\S+/i.test(line.slice(i))) {
        const match = /^https?:\/\/\S+/i.exec(line.slice(i))!;
        placeholders.push(match[0]);
        out += "\u0001";
        i += match[0].length;
        continue;
      }
      out += line[i];
      i++;
    }
    return out;
  })();

  let current = masked;
  for (;;) {
    const next = current.replace(cjkBalancedParens, "（$1）");
    if (next === current) break;
    current = next;
  }
  if (!placeholders.length) return current;
  let restored = "";
  let idx = 0;
  for (let i = 0; i < current.length; i++) {
    if (current[i] === "\u0001" && idx < placeholders.length) restored += placeholders[idx++]!;
    else restored += current[i];
  }
  return restored;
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
 * blanks around CJK punctuation. URLs, inline code and fenced code blocks are protected, and
 * leading indentation and line breaks are preserved.
 */
export function normalizeTypographyAndPunctuation(text: string) {
  let fence: Fence | null = null;
  return text.split("\n").map(rawLine => {
    if (fence !== null) {
      if (closesFence(rawLine, fence)) fence = null;
      return rawLine;
    }
    const opened = openFence(rawLine);
    if (opened) {
      fence = opened;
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
