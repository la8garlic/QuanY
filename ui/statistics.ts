import type { EditorState, Text } from "@codemirror/state";

/**
 * Two counting conventions live here.
 *
 *  - `characters` is the long-standing "non-whitespace code points" figure. It is what the
 *    status bar shows when the writer prefers the classic metric.
 *  - `words` is the Word / Typora / Obsidian mixed-script convention: every CJK ideograph,
 *    kana or Hangul syllable is one word, every run of Latin letters and digits is one word,
 *    and punctuation and whitespace count for nothing.
 *
 * All document metrics are maintained incrementally over the CodeMirror document tree.
 */

/** Han, kana (including prolonged sound mark) and Hangul: each of these characters is a word on its own. */
const CJK = "\\p{Script=Han}\\p{Script=Hiragana}\\p{Script=Katakana}\\p{Script=Hangul}\\u30FC";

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

const SPACE_OR_PAIR = /(\s+)|[\u{10000}-\u{10FFFF}]/gu;

export interface Counts {
  /** Non-whitespace characters, counted in Unicode code points. */
  characters: number;
  /** Mixed-script writing words: CJK characters plus Latin/digit runs. */
  words: number;
}

/** Count both metrics. Both figures are cached per document node by `summary`. */
type TextCounts = Counts & { cjk: number; latinWords: number; codePoints: number };

function countText(text: string): TextCounts {
  let cjk = 0, latinWords = 0, match: RegExpExecArray | null;
  TOKEN.lastIndex = 0;
  while ((match = TOKEN.exec(text)) !== null) {
    if (match[1] !== undefined) cjk++;
    else latinWords++;
  }
  let characters = text.length, codePoints = text.length;
  SPACE_OR_PAIR.lastIndex = 0;
  while ((match = SPACE_OR_PAIR.exec(text)) !== null) {
    if (match[1] !== undefined) characters -= match[1].length;
    else { characters--; codePoints--; }
  }
  return { characters, words: cjk + latinWords, cjk, latinWords, codePoints };
}

type Summary = Counts & { cjk: number; latinWords: number; codePoints: number; paragraphs: number; firstHasText: boolean; lastHasText: boolean };
const summaries = new WeakMap<Text, Summary>();

function summary(node: Text): Summary {
  const cached = summaries.get(node);
  if (cached) return cached;
  const stats = { characters: 0, words: 0, cjk: 0, latinWords: 0, codePoints: 0, paragraphs: 0, firstHasText: false, lastHasText: false };
  if (node.children) {
    for (const [index, child] of node.children.entries()) {
      const part = summary(child);
      if (index) stats.codePoints++;
      if (child === node.children[0]) stats.firstHasText = part.firstHasText;
      stats.characters += part.characters;
      stats.words += part.words;
      stats.cjk += part.cjk;
      stats.latinWords += part.latinWords;
      stats.codePoints += part.codePoints;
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
      if (!first) stats.codePoints++;
      stats.characters += count.characters;
      stats.words += count.words;
      stats.cjk += count.cjk;
      stats.latinWords += count.latinWords;
      stats.codePoints += count.codePoints;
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

/** Mixed-script writing word count for a document, without touching selection state. */
export function docWordCount(doc: Text) {
  return summary(doc).words;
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

/**
 * The full breakdown behind the status-bar popover. Walks the text, so it is only called while
 * the popover is open — never on the typing path.
 */
function measureSummary(whole: Summary, lines: number, paragraphs: number): DetailedStats {
  const { cjk, latinWords } = whole;
  const words = cjk + latinWords;
  return {
    words, cjk, latinWords, charsNoSpace: whole.characters, charsWithSpace: whole.codePoints,
    lines, paragraphs, readingMinutes: words === 0 ? 0 : Math.max(1, Math.ceil(cjk / 400 + latinWords / 200)),
  };
}

export function detailedStats(state: EditorState) {
  const { doc, selection } = state;
  const whole = summary(doc);
  const document = measureSummary(whole, doc.length ? doc.lines : 0, whole.paragraphs);
  const from = selection.main.from, to = selection.main.to;
  if (from === to) return { document, selection: null };
  const text = doc.sliceString(from, to);
  let paragraphs = 0, previousHasText = false;
  const selected = { characters: 0, words: 0, cjk: 0, latinWords: 0, codePoints: 0 };
  for (const [index, line] of text.split("\n").entries()) {
    const part = countText(line), hasText = part.characters > 0;
    if (hasText && !previousHasText) paragraphs++;
    previousHasText = hasText;
    selected.characters += part.characters;
    selected.words += part.words;
    selected.cjk += part.cjk;
    selected.latinWords += part.latinWords;
    selected.codePoints += part.codePoints + Number(index > 0);
  }
  const lines = doc.lineAt(to).number - doc.lineAt(from).number + 1;
  return { document, selection: {
    words: selected.words, cjk: selected.cjk, latinWords: selected.latinWords,
    charsNoSpace: selected.characters, charsWithSpace: selected.codePoints,
    lines, paragraphs,
    readingMinutes: selected.words === 0 ? 0 : Math.max(1, Math.ceil(selected.cjk / 400 + selected.latinWords / 200)),
  } };
}
