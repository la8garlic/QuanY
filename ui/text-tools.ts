
import type { EditorView } from "@codemirror/view";

const cjk = "\\u2e80-\\u2fdf\\u3040-\\u30ff\\u3100-\\u312f\\u3200-\\u4dbf\\u4e00-\\u9fff\\uac00-\\ud7af\\uf900-\\ufaff\\ufe30-\\ufe4f";
const halfWidth = "A-Za-z0-9";
const cjkBeforeLatin = new RegExp("([" + cjk + "])([" + halfWidth + "])", "g");
const latinBeforeCjk = new RegExp("([" + halfWidth + "])([" + cjk + "])", "g");
/** Capturing group keeps URLs at odd indices, so `https://` never grows a space. */
const urlSplit = /(https?:\/\/\S+)/;

function spaceCjkLatin(line: string) {
  return line.split(urlSplit)
    .map((part, index) => index % 2 ? part : part.replace(cjkBeforeLatin, "$1 $2").replace(latinBeforeCjk, "$1 $2"))
    .join("");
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
  const flush = () => {
    // Three or more consecutive blank lines are treated as a single paragraph break.
    result.push(...(run.length >= 3 ? run.slice(0, 1) : run));
    run = [];
  };
  for (const raw of text.split("\n")) {
    const line = raw.replace(/[ \t]+$/, "");
    if (line.trim() === "") { run.push(line); continue; }
    flush();
    result.push(options.spaceCjkLatin ? spaceCjkLatin(line) : line);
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
  const lines = raw.replace(/\r\n?/g, "\n").replace(invisible, "")
    .split("\n").map(line => line.replace(/[ \t]+$/, ""));
  const result: string[] = [];
  let blanks = 0;
  let fence: string | null = null;
  for (const line of lines) {
    const fenceMarker = /^\s*(`{3,}|~{3,})/.exec(line)?.[1] ?? null;
    if (fence !== null || fenceMarker !== null) {
      // Inside a fence every break is the author's; only the fence state changes.
      if (fence !== null && fenceMarker !== null && fenceMarker[0] === fence[0] && fenceMarker.length >= fence.length) fence = null;
      else if (fence === null) fence = fenceMarker;
      result.push(line);
      blanks = 0;
      continue;
    }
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

/** URLs and inline code are left exactly as they are; everything else is normalised. */
const protectedSpans = /(https?:\/\/\S+|`[^`\n]+`)/;
/** Half-width punctuation that reads as a full-width mark when it sits next to Chinese text. */
const punctuationPairs: readonly (readonly [RegExp, string])[] = [
  [/(?<=[\u3400-\u9fff\uff00-\uffef]),\s*/g, "，"],
  [/(?<=[\u3400-\u9fff\uff00-\uffef])\.\s*/g, "。"],
  [/(?<=[\u3400-\u9fff\uff00-\uffef])!\s*/g, "！"],
  [/(?<=[\u3400-\u9fff\uff00-\uffef])\?\s*/g, "？"],
  [/(?<=[\u3400-\u9fff\uff00-\uffef]):\s*/g, "："],
  [/(?<=[\u3400-\u9fff\uff00-\uffef]);\s*/g, "；"],
  [/(?<=[\u3400-\u9fff\uff00-\uffef])\(/g, "（"],
  [/(?<=[\u3400-\u9fff\uff00-\uffef])\)/g, "）"],
];
/** Blanks that never belong between Chinese text and its own punctuation. */
const spaceBeforeCjkPunctuation = /([\u3400-\u9fff])[ \t]+(?=[，。、；：？！）》」』】])/g;
const spaceAfterCjkPunctuation = /(?<=[（《「『【])[ \t]+(?=[\u3400-\u9fff])/g;

/**
 * The typographic pass a Chinese manuscript needs and an English one does not: a space between
 * CJK and Latin text, full-width punctuation where Chinese is what surrounds it, and no stray
 * blanks around CJK punctuation. URLs and inline code are protected, so a link never grows a
 * space and a command never loses one.
 */
export function normalizeTypographyAndPunctuation(text: string) {
  return text.split(protectedSpans).map((part, index) => {
    // Odd indices are the captured URLs and code spans.
    if (index % 2) return part;
    let line = part.replace(/[ \t]{2,}/g, " ");
    for (const [pattern, replacement] of punctuationPairs) line = line.replace(pattern, replacement);
    line = line.replace(spaceBeforeCjkPunctuation, "$1").replace(spaceAfterCjkPunctuation, "");
    return spaceCjkLatin(line);
  }).join("");
}

/** `**text**` when it is not bold yet, plain text when the selection already carries the marks. */
export function toggleBold(text: string) {
  return /^\*\*[\s\S]+\*\*$/.test(text) ? text.slice(2, -2) : "**" + text + "**";
}

/** `*text*` — or plain text again when the selection is already wrapped in single asterisks. */
export function toggleItalic(text: string) {
  const italic = text.length > 2 && text.startsWith("*") && text.endsWith("*")
    && !text.startsWith("**") && !text.endsWith("**");
  return italic ? text.slice(1, -1) : "*" + text + "*";
}

/** `~~text~~`, or the bare text again when the strike marks are already there. */
export function toggleStrikethrough(text: string) {
  const struck = text.length > 4 && text.startsWith("~~") && text.endsWith("~~");
  return struck ? text.slice(2, -2) : "~~" + text + "~~";
}

/** `` `text` ``, or the bare text again when the backticks are already there. */
export function toggleInlineCode(text: string) {
  const coded = text.length > 2 && text.startsWith("`") && text.endsWith("`");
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
  const listed = lines.every(line => line.trim() === "" || /^[-*+]\s/.test(line));
  return lines.map(line => listed ? line.replace(/^([-*+])\s/, "") : (line.trim() === "" ? line : "- " + line)).join("\n");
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
