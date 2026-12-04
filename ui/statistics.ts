import { StateField, type EditorState, type Text } from "@codemirror/state";

/**
 * Two counting conventions live here.
 *
 *  - `characters` is the long-standing "non-whitespace code points" figure. It is what the
 *    status bar shows when the writer prefers the classic metric.
 *  - `words` is the Word / Typora / Obsidian mixed-script convention: every CJK ideograph,
 *    kana or Hangul syllable is one word, every run of Latin letters and digits is one word,
 *    and punctuation and whitespace count for nothing.
 *
 * Both are maintained incrementally over the CodeMirror document tree, so typing in a very long
 * manuscript only rescans the lines that actually changed. The full breakdown behind the status
 * bar popover is deliberately *not* incremental: `detailedStats` walks the text on demand and is
 * only ever called while that popover is open.
 */

/** Han, kana and Hangul: each of these characters is a word on its own. */
const CJK = "\u3040-\u309F\u30A0-\u30FF\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF\uAC00-\uD7A3";

/**
 * One token is either a single CJK character or a run of letters and digits. Inside a run an
 * apostrophe, hyphen or decimal point is allowed, so `don't`, `well-known` and `v2.2.0` each stay
 * one word while `word.` and `'quoted'` shed their punctuation. The lookahead keeps a run from
 * swallowing the CJK characters that follow it.
 */
const TOKEN = new RegExp(
  `([${CJK}])|((?:(?![${CJK}])[\\p{L}\\p{N}])+(?:['.\\-](?:(?![${CJK}])[\\p{L}\\p{N}])+)*)`,
  "gu",
);

const WHITESPACE = /\s+/g;
const SURROGATE_PAIR = /[\uD800-\uDBFF][\uDC00-\uDFFF]/g;

export interface Counts {
  /** Non-whitespace characters, counted in Unicode code points. */
  characters: number;
  /** Mixed-script writing words: CJK characters plus Latin/digit runs. */
  words: number;
}

/** Non-whitespace characters, counted in Unicode code points. */
function nonSpaceCodePoints(text: string) {
  // Ordinary CJK and ASCII need no code-point correction; only surrogate pairs and whitespace
  // have to be discounted from the UTF-16 length.
  let characters = text.length, match: RegExpExecArray | null;
  WHITESPACE.lastIndex = 0;
  while ((match = WHITESPACE.exec(text)) !== null) characters -= match[0].length;
  SURROGATE_PAIR.lastIndex = 0;
  while ((match = SURROGATE_PAIR.exec(text)) !== null) characters -= 1;
  return characters;
}

/** Count both metrics. Both figures are cached per document node by `summary`. */
function countText(text: string): Counts {
  let words = 0, match: RegExpExecArray | null;
  TOKEN.lastIndex = 0;
  while ((match = TOKEN.exec(text)) !== null) words++;
  return { characters: nonSpaceCodePoints(text), words };
}

/** Code points in `text`, whitespace included. */
function codePointLength(text: string) {
  let length = text.length, match: RegExpExecArray | null;
  SURROGATE_PAIR.lastIndex = 0;
  while ((match = SURROGATE_PAIR.exec(text)) !== null) length -= 1;
  return length;
}

type Summary = Counts & { paragraphs: number; firstHasText: boolean; lastHasText: boolean };
const summaries = new WeakMap<Text, Summary>();

function summary(node: Text): Summary {
  const cached = summaries.get(node);
  if (cached) return cached;
  const stats = { characters: 0, words: 0, paragraphs: 0, firstHasText: false, lastHasText: false };
  if (node.children) {
    for (const child of node.children) {
      const part = summary(child);
      if (child === node.children[0]) stats.firstHasText = part.firstHasText;
      stats.characters += part.characters;
      stats.words += part.words;
      // 子树之间是一处换行；两侧都是非空行时，计作同一个自然段。
      stats.paragraphs += part.paragraphs - Number(stats.lastHasText && part.firstHasText);
      stats.lastHasText = part.lastHasText;
    }
  } else {
    let first = true;
    for (const line of node.iterLines()) {
      const count = countText(line), hasText = count.characters > 0;
      if (first) stats.firstHasText = hasText;
      if (hasText && !stats.lastHasText) stats.paragraphs++;
      stats.characters += count.characters;
      stats.words += count.words;
      stats.lastHasText = hasText;
      first = false;
    }
  }
  summaries.set(node, stats);
  return stats;
}

function rangeCounts(node: Text, from: number, to: number): Counts {
  if (from === to) return { characters: 0, words: 0 };
  if (from === 0 && to === node.length) {
    const whole = summary(node);
    return { characters: whole.characters, words: whole.words };
  }
  if (!node.children) return countText(node.sliceString(from, to));
  let characters = 0, words = 0, offset = 0;
  for (const child of node.children) {
    if (offset >= to) break;
    const end = offset + child.length;
    if (from < end) {
      const part = rangeCounts(child, Math.max(0, from - offset), Math.min(to, end) - offset);
      characters += part.characters;
      words += part.words;
    }
    offset = end + 1;
  }
  return { characters, words };
}

/**
 * Keeps the per-node summaries warm. Nobody reads the field's value: `manuscriptStats` reads the
 * cached `summary(doc)`, which stays cheap only because this field re-scans just the nodes a
 * transaction touched.
 */
export const documentCounts = StateField.define<Counts>({
  create(state) {
    const whole = summary(state.doc);
    return { characters: whole.characters, words: whole.words };
  },
  update(total, transaction) {
    if (!transaction.docChanged) return total;
    const before = transaction.startState.doc, after = transaction.newDoc;
    let oldStart = 0, oldEnd = 0, newStart = 0, newEnd = 0;
    function apply() {
      const added = rangeCounts(after, newStart, newEnd), removed = rangeCounts(before, oldStart, oldEnd);
      total = { characters: total.characters + added.characters - removed.characters,
        words: total.words + added.words - removed.words };
    }
    // 各带一个相邻码元，覆盖插入/删除恰好拆开或接合代理对的情况。
    transaction.changes.iterChangedRanges((a, b, x, y) => {
      const left = Math.max(0, a - 1);
      if (left > oldEnd) {
        apply();
        oldStart = left;
        newStart = Math.max(0, x - 1);
      }
      oldEnd = Math.min(before.length, b + 1);
      newEnd = Math.min(after.length, y + 1);
    });
    apply();
    return total;
  },
});

export function manuscriptStats(state: EditorState) {
  const { doc, selection } = state;
  const whole = summary(doc);
  const selected = rangeCounts(doc, selection.main.from, selection.main.to);
  return {
    字数: whole.characters,
    词数: whole.words,
    选区: selected.characters,
    选区词数: selected.words,
    行数: doc.length ? doc.lines : 0,
    段落: whole.paragraphs,
  };
}

/* ------------------------------------------------------------------ on-demand breakdown */

export interface DetailedStats {
  /** 写作字数：中文字 + 英文词，不含标点。 */
  words: number;
  /** 纯中文 / CJK 字数。 */
  cjk: number;
  /** 英文 / 数字词数。 */
  latinWords: number;
  /** 字符数（不含空白，含标点）——即原有口径。 */
  charsNoSpace: number;
  /** 总字符数（含空白）。 */
  charsWithSpace: number;
  lines: number;
  paragraphs: number;
  /** 预计阅读时长（分钟）。空文档为 0。 */
  readingMinutes: number;
}

function measure(text: string, lines: number, paragraphs: number): DetailedStats {
  let cjk = 0, latinWords = 0, match: RegExpExecArray | null;
  TOKEN.lastIndex = 0;
  while ((match = TOKEN.exec(text)) !== null) {
    if (match[1] !== undefined) cjk++;
    else latinWords++;
  }
  const words = cjk + latinWords;
  return {
    words, cjk, latinWords,
    charsNoSpace: nonSpaceCodePoints(text),
    charsWithSpace: codePointLength(text),
    lines, paragraphs,
    readingMinutes: words === 0 ? 0 : Math.max(1, Math.ceil(cjk / 400 + latinWords / 200)),
  };
}

/**
 * The full breakdown behind the status-bar popover. Walks the text, so it is only called while
 * the popover is open — never on the typing path.
 */
export function detailedStats(state: EditorState) {
  const { doc, selection } = state;
  const whole = summary(doc);
  const document = measure(doc.toString(), doc.length ? doc.lines : 0, whole.paragraphs);
  const from = selection.main.from, to = selection.main.to;
  if (from === to) return { document, selection: null };
  const text = doc.sliceString(from, to);
  let paragraphs = 0, previousHasText = false;
  for (const line of text.split("\n")) {
    const hasText = countText(line).characters > 0;
    if (hasText && !previousHasText) paragraphs++;
    previousHasText = hasText;
  }
  const lines = doc.lineAt(to).number - doc.lineAt(from).number + 1;
  return { document, selection: measure(text, lines, paragraphs) };
}
