/**
 * The pure rules behind the Markdown muscle-memory shortcuts.
 *
 * Everything here is a plain string-in / edit-out function: no CodeMirror import, no DOM, no
 * editor state. `muscle-memory.ts` turns these edits into transactions and
 * `muscle-rules.check.ts` exercises them directly, so the behaviour that writers feel is the
 * same object the checks run against.
 */
import {
  toggleBold, toggleInlineCode, toggleItalic, toggleStrikethrough, wrapLink,
} from "../text-tools";

export type TextFormat = "txt" | "md";

/** An opening/closing pair typed around a selection. */
export interface Pair {
  readonly open: string;
  readonly close: string;
}

/** One indent level. Two spaces, never a tab, so list nesting stays portable. */
export const LIST_INDENT = "  ";

/** An edit expressed in offsets relative to the start of its line. */
export interface LineChange {
  readonly from: number;
  readonly to: number;
  readonly insert: string;
}

const COMMON_PAIRS = new Map<string, Pair>([
  ["(", { open: "(", close: ")" }],
  ["[", { open: "[", close: "]" }],
  ["（", { open: "（", close: "）" }],
  ["「", { open: "「", close: "」" }],
  ["『", { open: "『", close: "』" }],
  ["“", { open: "“", close: "”" }],
  ["《", { open: "《", close: "》" }],
]);

/** Markdown-only symbols. Typing the same symbol twice doubles the wrap, exactly like Typora. */
const MARKDOWN_PAIRS = new Map<string, Pair>([
  ["*", { open: "*", close: "*" }],
  ["_", { open: "_", close: "_" }],
  ["`", { open: "`", close: "`" }],
  ["~", { open: "~", close: "~" }],
]);

/** The pair `input` should insert around a selection, or `null` when it is not a pair key. */
export function pairFor(input: string, format: TextFormat): Pair | null {
  if (input.length !== 1) return null;
  const common = COMMON_PAIRS.get(input);
  if (common) return common;
  return format === "md" ? MARKDOWN_PAIRS.get(input) ?? null : null;
}

/* ------------------------------------------------------------------ inline formats */

export type InlineFormat = "italic" | "strike" | "code" | "bold" | "link";

/**
 * The `.md`-only inline formats and the chord each one owns.
 *
 * Ctrl+B is deliberately absent: it already belongs to the global standalone outline window, so
 * bold lives on Alt+Ctrl+B instead.
 */
export const INLINE_FORMATS: Record<InlineFormat, { key: string; transform: (text: string) => string }> = {
  italic: { key: "Mod-i", transform: toggleItalic },
  strike: { key: "Mod-Shift-x", transform: toggleStrikethrough },
  code: { key: "Mod-Shift-k", transform: toggleInlineCode },
  bold: { key: "Mod-Alt-b", transform: toggleBold },
  link: { key: "Mod-Shift-l", transform: wrapLink },
};

/** Apply one inline format to a selection, exactly as the shortcut does. */
export function inlineFormatChange(text: string, format: InlineFormat): string {
  return INLINE_FORMATS[format].transform(text);
}

/* ------------------------------------------------------------------ list and quote lines */

export type LineItemKind = "task" | "bullet" | "ordered" | "quote";

export interface LineItem {
  readonly kind: LineItemKind;
  /** The text after the marker, exactly as written (may be empty). */
  readonly content: string;
  /** The whole prefix, from the line start to the first content character. */
  readonly prefix: string;
  /** What the next line should start with, including its trailing space. */
  readonly continuation: string;
  readonly prefixLength: number;
}

const TASK = /^(\s*)([-*+])([ \t]+)\[([ xX])\](?:([ \t]+)(.*))?$/;
const BULLET = /^(\s*)([-*+])([ \t]+)(.*)$/;
const ORDERED = /^(\s*)(\d{1,9})([.)])([ \t]+)(.*)$/;
const QUOTE = /^(\s*(?:>[ \t]*)+)(.*)$/;

/** How a non-empty line continues on the next Enter, or `null` for prose. */
export function lineItem(text: string): LineItem | null {
  const task = TASK.exec(text);
  if (task) {
    const indent = task[1] ?? "";
    const marker = task[2] ?? "";
    const content = task[6] ?? "";
    return {
      kind: "task", content,
      prefix: text.slice(0, text.length - content.length),
      continuation: indent + marker + " [ ] ",
      prefixLength: text.length - content.length,
    };
  }

  const bullet = BULLET.exec(text);
  if (bullet) {
    const indent = bullet[1] ?? "";
    const marker = bullet[2] ?? "";
    const content = bullet[4] ?? "";
    return {
      kind: "bullet", content,
      prefix: text.slice(0, text.length - content.length),
      continuation: indent + marker + " ",
      prefixLength: text.length - content.length,
    };
  }

  const ordered = ORDERED.exec(text);
  if (ordered) {
    const indent = ordered[1] ?? "";
    const number = Number(ordered[2] ?? "0");
    const punct = ordered[3] ?? ".";
    const content = ordered[5] ?? "";
    return {
      kind: "ordered", content,
      prefix: text.slice(0, text.length - content.length),
      continuation: indent + String(number + 1) + punct + " ",
      prefixLength: text.length - content.length,
    };
  }

  const quote = QUOTE.exec(text);
  if (quote) {
    const prefix = quote[1] ?? "";
    const content = quote[2] ?? "";
    return {
      kind: "quote", content, prefix,
      continuation: /[ \t]$/.test(prefix) ? prefix : prefix + " ",
      prefixLength: text.length - content.length,
    };
  }

  return null;
}

/** Drop the innermost `>` level, keeping whatever indentation and nesting remain. */
export function stripQuoteLevel(prefix: string): string {
  let end = prefix.length;
  while (end > 0 && /\s/.test(prefix.charAt(end - 1))) end--;
  if (prefix.charAt(end - 1) !== ">") return prefix;
  end--;
  const rest = prefix.slice(0, end);
  if (!rest.trim()) return "";
  return /[ \t]$/.test(rest) ? rest : rest + " ";
}

/**
 * The edit that leaves an empty list item: a task or bullet loses its marker, a quote loses one
 * `>` level. A non-empty item continues instead, which `lineItem().continuation` describes.
 */
export function exitItemChange(item: LineItem): LineChange {
  if (item.kind === "quote") {
    return { from: 0, to: item.prefixLength, insert: stripQuoteLevel(item.prefix) };
  }
  return { from: 0, to: item.prefixLength, insert: "" };
}

/* ------------------------------------------------------------------ headings */

const HEADING = /^( {0,3})(#{1,6})([ \t]+)/;

/** 1 for `#`, 6 for `######`, 0 for anything else. */
export function headingLevel(text: string): number {
  const match = HEADING.exec(text);
  return match ? (match[2] ?? "").length : 0;
}

/**
 * Set the heading level of one line. Pressing the same key again removes the marker, which is
 * the toggle writers expect; a different key replaces the existing marker in place.
 */
export function headingLineChange(text: string, level: number): LineChange | null {
  if (level < 1 || level > 6) return null;
  const hashes = "#".repeat(level);
  const match = HEADING.exec(text);
  if (match) {
    const prefix = match[0] ?? "";
    const current = (match[2] ?? "").length;
    return { from: 0, to: prefix.length, insert: current === level ? "" : hashes + " " };
  }
  const lead = /^( *)/.exec(text)?.[0].length ?? 0;
  const at = Math.min(lead, 3);
  return { from: at, to: at, insert: hashes + " " };
}

/** Remove any ATX marker from one line; `null` when the line is already prose. */
export function clearHeadingLineChange(text: string): LineChange | null {
  const match = HEADING.exec(text);
  if (!match) return null;
  return { from: 0, to: (match[0] ?? "").length, insert: "" };
}

/* ------------------------------------------------------------------ task boxes */

const TASK_BOX = /^(\s*[-*+][ \t]+)(\[[ xX]\])/;
const BULLET_PREFIX = /^(\s*[-*+][ \t]+)/;

/** Toggle `- [ ]` ↔ `- [x]`, and turn a plain bullet into an unchecked task. */
export function toggleTaskChange(text: string): LineChange | null {
  const box = TASK_BOX.exec(text);
  if (box) {
    const from = (box[1] ?? "").length;
    const done = /\[[xX]\]/.test(box[2] ?? "");
    return { from, to: from + 3, insert: done ? "[ ]" : "[x]" };
  }
  if (!/^\s*[-*+][ \t]+(?!\[[ xX]\])/.test(text)) return null;
  const at = (BULLET_PREFIX.exec(text)?.[1] ?? "").length;
  return { from: at, to: at, insert: "[ ] " };
}

/* ------------------------------------------------------------------ link paste */

const URL_ONLY = /^https?:\/\/\S+$/;

/**
 * A selected phrase plus a URL on the clipboard becomes `[phrase](url)`.
 *
 * Anything ambiguous — a multi-line selection, a selection that is already a URL, or a clipboard
 * that is not a bare http(s) link — is left alone so the ordinary paste still happens.
 */
export function linkFromSelection(selected: string, clipboard: string): string | null {
  const label = selected.trim();
  const url = clipboard.trim();
  if (!label || selected.includes("\n") || selected.includes("\r")) return null;
  if (URL_ONLY.test(label) || !URL_ONLY.test(url)) return null;
  return "[" + label + "](" + url + ")";
}
