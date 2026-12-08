/**
 * Inline Markdown for outline titles, without a Markdown engine.
 *
 * A heading is authored in Markdown, so `**3. 经脉**` or `` `code` `` really is what the author
 * wrote; showing the raw source in the margin ruler, the floating card and the standalone outline
 * window reads like a bug. Pulling `marked` in for one heading line would drag the whole preview
 * engine into a `.txt` window's lazy boundary, so this is a small, DOM-free scanner that the unit
 * checks can run in plain Node.
 *
 * Only the inline spans an outline title can plausibly carry are understood — strong, em, del,
 * code, link and image. Links and images deliberately degrade to plain text: an outline row is a
 * `<button>`, and a `<button>` may not contain another interactive element. Anything that is not
 * properly closed falls back to literal text, so a half-typed `**` never swallows the line.
 */

export type OutlineInlineNode =
  | { kind: "text"; text: string }
  | { kind: "strong"; children: OutlineInlineNode[] }
  | { kind: "em"; children: OutlineInlineNode[] }
  | { kind: "del"; children: OutlineInlineNode[] }
  | { kind: "code"; text: string };

/** Punctuation a backslash may escape. Anything else keeps its backslash, like CommonMark. */
const ESCAPABLE = new Set(["*", "_", "`", "[", "]", "~", "\\", "!", "(", ")", "#"]);

/** `[A-Za-z0-9]`, the class `_` emphasis must stay outside of so `foo_bar_baz` is left alone. */
const WORD = /[A-Za-z0-9]/;
const SPACE = /\s/;

const isWord = (char: string | undefined) => char !== undefined && WORD.test(char);
const isSpace = (char: string | undefined) => char === undefined || SPACE.test(char);

/** One matched construct plus where scanning resumes — the invariant that rules out a stall. */
interface Match {
  nodes: OutlineInlineNode[];
  next: number;
}

function runLength(text: string, at: number, end: number, char: string) {
  let length = 0;
  while (at + length < end && text[at + length] === char) length++;
  return length;
}

/**
 * The next occurrence of `marker` at or after `from` that `accept` agrees with.
 *
 * The search always restarts one character further on, so a rejected candidate can never make the
 * caller loop forever, and a marker that never closes simply yields `-1`.
 */
function findClose(text: string, from: number, end: number, marker: string, accept: (at: number) => boolean) {
  for (let cursor = from; ;) {
    const at = text.indexOf(marker, cursor);
    if (at < 0 || at + marker.length > end) return -1;
    if (accept(at)) return at;
    cursor = at + 1;
  }
}

/** A `_` delimiter may not end inside a word; `*` has no such restriction. */
function closeAllowed(text: string, after: number, char: string) {
  return char !== "_" || !isWord(text[after]);
}

/** `` `code` `` and ` ``code`` `: the fence must match exactly, and its content is never parsed. */
function matchCode(text: string, at: number, end: number): Match | null {
  const run = runLength(text, at, end, "`");
  const fence = "`".repeat(run);
  for (let cursor = at + run; ;) {
    const close = text.indexOf(fence, cursor);
    if (close < 0 || close + run > end) return null;
    // A longer run belongs to a different fence and cannot close this one.
    if (text[close + run] === "`") { cursor = close + 1; continue; }
    const content = text.slice(at + run, close);
    // CommonMark strips one space from each end when both are present, so ` `` ` `` ` holds one backtick.
    const trimmed = content.length > 1 && content.startsWith(" ") && content.endsWith(" ") ? content.slice(1, -1) : content;
    return { nodes: [{ kind: "code", text: trimmed }], next: close + run };
  }
}

/** `**bold**`, `__bold__`, `***both***` and `*em*`, with the space-tolerant closing `**` AI docs use. */
function matchEmphasis(text: string, at: number, end: number, char: "*" | "_"): Match | null {
  const run = runLength(text, at, end, char);
  // `foo_bar_baz` is an identifier, not emphasis.
  if (char === "_" && isWord(text[at - 1])) return null;

  if (run >= 3) {
    const close = findClose(text, at + 3, end, char.repeat(3), candidate =>
      text.slice(at + 3, candidate).trim() !== "" && closeAllowed(text, candidate + 3, char));
    if (close >= 0) {
      const inner = text.slice(at + 3, close).trim();
      return {
        nodes: [{ kind: "strong", children: [{ kind: "em", children: parseInline(inner, 0, inner.length) }] }],
        next: close + 3,
      };
    }
  }

  // `**1. 灵根（Spiritual Root） **` — a space before the closing run is common in generated
  // Chinese Markdown; the inner text is trimmed and the pair still reads as strong.
  if (run >= 2) {
    const close = findClose(text, at + 2, end, char.repeat(2), candidate =>
      text.slice(at + 2, candidate).trim() !== "" && closeAllowed(text, candidate + 2, char));
    if (close >= 0) {
      const inner = text.slice(at + 2, close).trim();
      return { nodes: [{ kind: "strong", children: parseInline(inner, 0, inner.length) }], next: close + 2 };
    }
  }

  // A lone `*` may not open next to a space, so `2 * 3 * 4` stays arithmetic.
  if (run === 1 && !isSpace(text[at + 1])) {
    const close = findClose(text, at + 1, end, char, candidate =>
      !isSpace(text[candidate - 1]) && closeAllowed(text, candidate + 1, char));
    if (close >= 0) {
      const inner = text.slice(at + 1, close);
      return { nodes: [{ kind: "em", children: parseInline(inner, 0, inner.length) }], next: close + 1 };
    }
  }

  return null;
}

/** `~~gone~~`. */
function matchStrike(text: string, at: number, end: number): Match | null {
  if (runLength(text, at, end, "~") < 2) return null;
  const close = findClose(text, at + 2, end, "~~", candidate => text.slice(at + 2, candidate).trim() !== "");
  if (close < 0) return null;
  const inner = text.slice(at + 2, close).trim();
  return { nodes: [{ kind: "del", children: parseInline(inner, 0, inner.length) }], next: close + 2 };
}

/** The index of the `close` that balances the `open` at `at`, honouring escapes and nesting. */
function matchingBracket(text: string, at: number, end: number, open: string, close: string) {
  let depth = 1;
  for (let cursor = at + 1; cursor < end; cursor++) {
    const char = text[cursor]!;
    if (char === "\\") { cursor++; continue; }
    if (char === open) depth++;
    else if (char === close && --depth === 0) return cursor;
  }
  return -1;
}

/** `[label](url)` — only the label survives, parsed recursively so `[**b**](u)` keeps its weight. */
function matchLink(text: string, at: number, end: number): Match | null {
  const labelEnd = matchingBracket(text, at, end, "[", "]");
  if (labelEnd < 0 || text[labelEnd + 1] !== "(") return null;
  const urlEnd = matchingBracket(text, labelEnd + 1, end, "(", ")");
  if (urlEnd < 0) return null;
  const label = text.slice(at + 1, labelEnd);
  return { nodes: parseInline(label, 0, label.length), next: urlEnd + 1 };
}

/** `![alt](url)` — the alt text stands in for the picture, which an outline row cannot show. */
function matchImage(text: string, at: number, end: number): Match | null {
  const labelEnd = matchingBracket(text, at + 1, end, "[", "]");
  if (labelEnd < 0 || text[labelEnd + 1] !== "(") return null;
  const urlEnd = matchingBracket(text, labelEnd + 1, end, "(", ")");
  if (urlEnd < 0) return null;
  const alt = text.slice(at + 2, labelEnd).trim();
  return { nodes: alt ? [{ kind: "text", text: alt }] : [], next: urlEnd + 1 };
}

function parseInline(text: string, start: number, end: number): OutlineInlineNode[] {
  const nodes: OutlineInlineNode[] = [];
  let buffer = "";
  const flush = () => {
    if (!buffer) return;
    nodes.push({ kind: "text", text: buffer });
    buffer = "";
  };
  for (let at = start; at < end;) {
    const char = text[at]!;
    if (char === "\\" && at + 1 < end && ESCAPABLE.has(text[at + 1]!)) {
      buffer += text[at + 1]!;
      at += 2;
      continue;
    }
    const match = char === "`" ? matchCode(text, at, end)
      : char === "!" && text[at + 1] === "[" ? matchImage(text, at, end)
      : char === "[" ? matchLink(text, at, end)
      : char === "*" || char === "_" ? matchEmphasis(text, at, end, char)
      : char === "~" ? matchStrike(text, at, end)
      : null;
    if (match) {
      flush();
      for (const node of match.nodes) nodes.push(node);
      at = match.next;
      continue;
    }
    buffer += char;
    at++;
  }
  flush();
  return nodes;
}

/** Split one outline title into inline nodes. Never throws, never loops, never needs a DOM. */
export function parseOutlineInline(raw: string): OutlineInlineNode[] {
  return parseInline(raw, 0, raw.length);
}

function flatten(nodes: readonly OutlineInlineNode[]): string {
  let out = "";
  for (const node of nodes) {
    if (node.kind === "text" || node.kind === "code") out += node.text;
    else out += flatten(node.children);
  }
  return out;
}

/**
 * The title as a reader would say it: `**3. 经脉**` becomes `3. 经脉`.
 *
 * Used for `title` and `aria-label`, where markup would be read out literally and the raw `**`
 * would leak into the tooltip. A title that flattens to nothing keeps its source text.
 */
export function plainOutlineTitle(raw: string): string {
  const text = flatten(parseOutlineInline(raw)).trim();
  return text || raw;
}
