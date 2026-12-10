
import { LiteralIndex } from "./literal-index";
import { selectText } from "./writing";
import type { Text } from "@codemirror/state";
import type { EditorView } from "@codemirror/view";

export interface RegexMatch {
  from: number;
  to: number;
  text: string;
  groups: (string | undefined)[];
  named: Record<string, string | undefined>;
  hasNamed: boolean;
}

export interface FindRange {
  from: number;
  to: number;
}

/**
 * Everything the find bar can switch on. Every field is optional, so the old boolean argument
 * (`count(query, true)` for a regex search) keeps meaning exactly what it did.
 */
export interface FindOptions {
  regex?: boolean;
  caseSensitive?: boolean;
  wholeWord?: boolean;
  /** `null` searches the whole document. */
  inSelection?: FindRange | null;
}

/** `FindOptions` with every switch decided, so the engine never re-checks `undefined`. */
interface Settings {
  regex: boolean;
  caseSensitive: boolean;
  wholeWord: boolean;
  scope: FindRange | null;
}

const MAX_REGEX_MATCHES = 100_000;
const DEFAULT_REGEX_BUDGET_MS = 150;
/** A viewport never needs more than this many decorations, whatever the document holds. */
export const MAX_VISIBLE_MATCHES = 2000;

const SAFE_LINE_LOCAL_ESCAPES = new Set([
  "d", "w", "S", "b", "B", "t", "f", "v",
  ".", "*", "+", "?", "(", ")", "[", "]", "{", "}", "|", "\\", "^", "$", "/", "-",
]);

/** Latin letters, digits and underscore: what "word" means for the whole-word switch. */
const WORD = /[\p{Script=Latin}\p{N}_]/u;

/**
 * Strict whitelist check: returns true only when `query` is provably equivalent under
 * line-by-line `iterLines()` scanning vs full-document `new RegExp(query, "gum")`.
 */
function isLineLocalRegex(query: string): boolean {
  let inCharClass = false;
  for (let i = 0; i < query.length; i++) {
    const ch = query[i]!;
    if (ch === "\n" || ch === "\r") return false;
    if (ch === "\\") {
      const next = query[i + 1];
      if (!next || !SAFE_LINE_LOCAL_ESCAPES.has(next)) return false;
      i++;
      continue;
    }
    if (inCharClass) {
      if (ch === "-") return false;
      if (ch === "]") inCharClass = false;
      continue;
    }
    if (ch === "[") {
      if (query[i + 1] === "^") return false;
      inCharClass = true;
      continue;
    }
    if (ch === "(" && query[i + 1] === "?") {
      const after = query[i + 2];
      const allowedGroup = after === ":" || after === "=" || after === "!"
        || (after === "<" && query[i + 3] !== undefined);
      if (!allowedGroup) return false;
    }
  }
  return true;
}

function resolve(options: boolean | FindOptions | undefined): Settings {
  if (options === undefined || typeof options === "boolean") {
    return { regex: Boolean(options), caseSensitive: false, wholeWord: false, scope: null };
  }
  return {
    regex: Boolean(options.regex),
    caseSensitive: Boolean(options.caseSensitive),
    wholeWord: Boolean(options.wholeWord),
    scope: options.inSelection ?? null,
  };
}

function inside(range: FindRange, scope: FindRange | null) {
  return !scope || (range.from >= scope.from && range.to <= scope.to);
}

function wordChar(char: string | undefined) {
  return char !== undefined && WORD.test(char);
}

/**
 * Whole-word test for a literal hit.
 *
 * A Latin edge of the query must not touch another Latin letter, digit or underscore. A CJK edge
 * carries no requirement, because Chinese runs have no spaces and demanding one would hide every
 * match inside ordinary prose.
 */
function boundaryOk(doc: Text, at: number, width: number, query: string) {
  const chars = Array.from(query);
  return boundaryOkFlags(doc, at, width, wordChar(chars[0]), wordChar(chars[chars.length - 1]));
}

function boundaryOkFlags(doc: Text, at: number, width: number, firstIsWord: boolean, lastIsWord: boolean) {
  if (firstIsWord) {
    // Two units, so a surrogate pair arrives whole.
    const before = Array.from(doc.sliceString(Math.max(0, at - 2), at)).pop();
    if (wordChar(before)) return false;
  }
  if (lastIsWord) {
    const after = Array.from(doc.sliceString(at + width, Math.min(doc.length, at + width + 2)))[0];
    if (wordChar(after)) return false;
  }
  return true;
}

function adjustScope(settings: Settings, delta: number): Settings {
  if (!settings.scope) return settings;
  const { from, to } = settings.scope;
  return { ...settings, scope: { from, to: Math.max(from, to + delta) } };
}

/** Compiles the search. Null means "invalid regex". */
function compile(query: string, settings: Settings): RegExp | null {
  try {
    return new RegExp(query, settings.caseSensitive ? "gum" : "gumi");
  } catch {
    return null;
  }
}

export function expandReplacement(match: RegexMatch, value: string, doc: Text): string {
  // Standard ECMAScript replacement patterns: $1…$99, $&, $`, $' and $<name>.
  return value.replace(/\$(?:\$|&|`|'|\d{1,2}|<[^>]*>)/g, token => {
    const body = token.slice(1);
    if (body === "$") return "$";
    if (body === "&") return match.text;
    if (body === "`") return doc.sliceString(0, match.from);
    if (body === "'") return doc.sliceString(match.to, doc.length);
    if (body.startsWith("<")) {
      if (!match.hasNamed) return token;
      return match.named[body.slice(1, -1)] ?? "";
    }
    const n = Number(body);
    if (n === 0) return token;
    if (n <= match.groups.length) return match.groups[n - 1] ?? "";
    if (body.length === 2) {
      const n1 = Number(body[0]);
      if (n1 >= 1 && n1 <= match.groups.length) return (match.groups[n1 - 1] ?? "") + body[1]!;
    }
    return token;
  });
}

function advancePastZeroWidth(text: string, index: number): number | null {
  if (index >= text.length) return null;
  const cp = text.codePointAt(index)!;
  return index + (cp > 0xffff ? 2 : 1);
}

/**
 * Matches of `query` around `[from, to]`, for the viewport highlight.
 *
 * The slice is widened to whole lines so `^`, `$` and the word boundaries see the same
 * neighbours a full-document scan would, and the literal path only walks the tree nodes that
 * overlap the range, so this stays cheap enough to run on every scroll.
 */
export function findRanges(doc: Text, query: string, options: boolean | FindOptions | undefined, from: number, to: number, budgetMs = 20): FindRange[] {
  const found: FindRange[] = [];
  if (!query) return found;
  const settings = resolve(options);
  const scope = settings.scope;
  const lo = Math.max(0, Math.min(from, doc.length), scope ? scope.from : 0);
  const hi = Math.min(doc.length, Math.max(lo, Math.min(to, doc.length)), scope ? scope.to : doc.length);
  if (lo >= hi) return found;
  const start = doc.lineAt(lo).from;
  const end = doc.lineAt(hi).to;
  // Only what the caller asked for is reported; the wider scan is there for context alone.
  const keep = (range: FindRange) => inside(range, scope) && range.from < hi && range.to > lo;
  if (settings.regex) {
    const expression = compile(query, settings);
    if (!expression) return found;
    const text = doc.sliceString(start, end);
    const started = performance.now();
    let checks = 0;
    for (let match = expression.exec(text); match !== null; match = expression.exec(text)) {
      if ((checks++ & 63) === 0 && performance.now() - started > budgetMs) break;
      const range = { from: start + match.index, to: start + match.index + match[0].length };
      if (keep(range) && (!settings.wholeWord || boundaryOk(doc, range.from, range.to - range.from, match[0]))) {
        found.push(range);
      }
      if (found.length >= MAX_VISIBLE_MATCHES) break;
      if (match[0].length === 0) {
        const next = advancePastZeroWidth(text, match.index);
        if (next === null) break;
        expression.lastIndex = next;
      }
    }
    return found;
  }
  const index = new LiteralIndex(query, settings.caseSensitive);
  for (const at of index.matchesIn(doc, start, end, MAX_VISIBLE_MATCHES)) {
    const range = { from: at, to: at + query.length };
    if (!keep(range)) continue;
    if (settings.wholeWord && !boundaryOk(doc, at, query.length, query)) continue;
    found.push(range);
    if (found.length >= MAX_VISIBLE_MATCHES) break;
  }
  return found;
}

interface RegexScan {
  key: string;
  doc: Text;
  matches: RegexMatch[];
  timedOut: boolean;
  truncated: boolean;
}

/** The index reuses unchanged CodeMirror document nodes across edits and replacements. */
export class FindSession {
  private literalCache: { key: string; index: LiteralIndex } | null = null;
  private literalHitsCache: { doc: Text; key: string; hits: number[] } | null = null;
  private scan: RegexScan | null = null;
  private invalid = false;
  private timedOut = false;
  private truncated = false;

  constructor(private readonly view: EditorView, private readonly budgetMs = DEFAULT_REGEX_BUDGET_MS) {}

  /** True when the last regex query could not be compiled. */
  get regexInvalid() { return this.invalid; }
  /** True when the last regex scan exceeded the time budget. */
  get regexTimedOut() { return this.timedOut; }
  /** True when the last regex scan stopped at the match limit. */
  get regexTruncated() { return this.truncated; }

  private literal(query: string, settings: Settings) {
    const key = (settings.caseSensitive ? "1" : "0") + query;
    if (this.literalCache?.key !== key) {
      this.literalCache = { key, index: new LiteralIndex(query, settings.caseSensitive) };
    }
    return this.literalCache.index;
  }

  private scanSegment(expression: RegExp, text: string, offset: number, started: number, matches: RegexMatch[], wholeWord: boolean, doc: Text) {
    expression.lastIndex = 0;
    let checks = 0;
    for (let match = expression.exec(text); match !== null; match = expression.exec(text)) {
      const from = offset + match.index;
      const to = from + match[0].length;
      if (!wholeWord || boundaryOk(doc, from, match[0].length, match[0])) {
        if (matches.length >= MAX_REGEX_MATCHES) {
          this.truncated = true;
          return false;
        }
        matches.push({
          from,
          to,
          text: match[0],
          groups: match.slice(1),
          named: match.groups ?? {},
          hasNamed: match.groups !== undefined,
        });
      }
      if ((++checks & 63) === 0 && performance.now() - started > this.budgetMs) {
        this.timedOut = true;
        return false;
      }
      if (match[0].length === 0) {
        const nextIndex = advancePastZeroWidth(text, match.index);
        if (nextIndex === null) break;
        expression.lastIndex = nextIndex;
      }
    }
    return true;
  }

  private regexMatches(query: string, settings: Settings): RegexMatch[] | null {
    const doc = this.view.state.doc;
    const key = (settings.caseSensitive ? "1" : "0") + (settings.wholeWord ? "1" : "0") + query;
    if (this.scan?.key === key && this.scan.doc === doc) {
      this.invalid = false;
      this.timedOut = this.scan.timedOut;
      this.truncated = this.scan.truncated;
      return this.scan.matches;
    }
    this.scan = null;
    this.invalid = false;
    this.timedOut = false;
    this.truncated = false;
    const expression = compile(query, settings);
    if (!expression) {
      this.invalid = true;
      return null;
    }
    const started = performance.now();
    const matches: RegexMatch[] = [];
    if (!isLineLocalRegex(query)) {
      this.scanSegment(expression, doc.toString(), 0, started, matches, settings.wholeWord, doc);
    } else {
      let offset = 0;
      for (const line of doc.iterLines()) {
        if (performance.now() - started > this.budgetMs) {
          this.timedOut = true;
          break;
        }
        if (!this.scanSegment(expression, line, offset, started, matches, settings.wholeWord, doc)) break;
        offset += line.length + 1;
      }
    }
    this.scan = { key, doc, matches, timedOut: this.timedOut, truncated: this.truncated };
    return matches;
  }

  /** Regex matches of the last scan, narrowed to the locked selection when there is one. */
  private regexIn(query: string, settings: Settings): RegexMatch[] {
    const matches = this.regexMatches(query, settings);
    if (!matches) return [];
    const scope = settings.scope;
    return scope ? matches.filter(match => inside(match, scope)) : matches;
  }

  /** Counts regex hits without building RegexMatch objects or copying capture arrays. */
  private regexCount(query: string, settings: Settings): number {
    const doc = this.view.state.doc;
    const expression = compile(query, settings);
    if (!expression) { this.invalid = true; return 0; }
    this.invalid = false;
    this.timedOut = false;
    this.truncated = false;
    const started = performance.now();
    const scope = settings.scope;
    let count = 0, offset = 0, checks = 0, lines = 0;
    const scan = (text: string, base: number) => {
      expression.lastIndex = 0;
      for (let match = expression.exec(text); match !== null; match = expression.exec(text)) {
        const from = base + match.index, to = from + match[0].length;
        if ((!scope || inside({ from, to }, scope))
          && (!settings.wholeWord || boundaryOk(doc, from, match[0].length, match[0]))) {
          if (count === MAX_REGEX_MATCHES) { this.truncated = true; return false; }
          count++;
        }
        if ((++checks & 63) === 0 && performance.now() - started > this.budgetMs) {
          this.timedOut = true;
          return false;
        }
        if (match[0].length === 0) {
          const next = advancePastZeroWidth(text, match.index);
          if (next === null) break;
          expression.lastIndex = next;
        }
      }
      return true;
    };
    if (!isLineLocalRegex(query)) scan(doc.toString(), 0);
    else {
      for (const line of doc.iterLines()) {
        if ((++lines & 63) === 0 && performance.now() - started > this.budgetMs) {
          this.timedOut = true;
          break;
        }
        if (!scan(line, offset)) break;
        offset += line.length + 1;
      }
    }
    return count;
  }

  /** Literal hits of `query` inside the scope, whole-word filtered, in document order. */
  private literalHits(query: string, settings: Settings): number[] {
    const doc = this.view.state.doc;
    const scope = settings.scope;
    const from = scope ? Math.max(0, Math.min(scope.from, doc.length)) : 0;
    const to = scope ? Math.max(from, Math.min(scope.to, doc.length)) : doc.length;
    const key = `${settings.caseSensitive ? 1 : 0}${settings.wholeWord ? 1 : 0}:${from}:${to}:${query}`;
    if (this.literalHitsCache?.doc === doc && this.literalHitsCache.key === key) return this.literalHitsCache.hits;
    const chars = Array.from(query);
    const firstIsWord = wordChar(chars[0]);
    const lastIsWord = wordChar(chars[chars.length - 1]);
    const hits = this.literal(query, settings).matchesIn(doc, from, to);
    const filtered = settings.wholeWord
      ? hits.filter(at => boundaryOkFlags(doc, at, query.length, firstIsWord, lastIsWord))
      : hits;
    this.literalHitsCache = { doc, key, hits: filtered };
    return filtered;
  }

  private ranges(query: string, settings: Settings): FindRange[] {
    if (settings.regex) return this.regexIn(query, settings).map(match => ({ from: match.from, to: match.to }));
    return this.literalHits(query, settings).map(at => ({ from: at, to: at + query.length }));
  }

  private countIn(query: string, settings: Settings) {
    if (!query) {
      this.invalid = false;
      this.timedOut = false;
      this.truncated = false;
      return 0;
    }
    if (settings.regex) {
      return this.regexCount(query, settings);
    }
    this.invalid = false;
    this.timedOut = false;
    this.truncated = false;
    if (!settings.scope && !settings.wholeWord) return this.literal(query, settings).count(this.view.state.doc);
    return this.literalHits(query, settings).length;
  }

  count(query: string, options: boolean | FindOptions = false) {
    return this.countIn(query, resolve(options));
  }

  /**
   * Where the current selection sits in the match list: 1-based, and 0 when the selection is not
   * exactly one of the matches.
   */
  currentIndex(query: string, options: boolean | FindOptions = false) {
    const settings = resolve(options);
    const total = this.countIn(query, settings);
    const { from, to } = this.view.state.selection.main;
    if (!total || (settings.regex ? from > to : from >= to)) return { current: 0, total };
    // Without whole-word or a scope the index can answer in log time instead of listing hits.
    if (!settings.regex && !settings.wholeWord && !settings.scope) {
      const index = this.literal(query, settings);
      const doc = this.view.state.doc;
      const at = index.nearest(doc, from, false);
      const current = at === from && to - from === query.length ? index.rank(doc, from) + 1 : 0;
      return { current, total };
    }
    const at = this.ranges(query, settings).findIndex(range => range.from === from && range.to === to);
    return { current: at >= 0 ? at + 1 : 0, total };
  }

  /** Matches the viewport shows, capped so a dense document cannot build a huge decoration set. */
  visibleMatches(query: string, options: boolean | FindOptions, from: number, to: number, budgetMs = Math.min(this.budgetMs, 20)) {
    return findRanges(this.view.state.doc, query, options, from, to, budgetMs);
  }

  move(query: string, backwards: boolean, options: boolean | FindOptions = false) {
    this.moveIn(query, backwards, resolve(options));
  }

  private moveIn(query: string, backwards: boolean, settings: Settings) {
    if (!this.countIn(query, settings)) return;
    const { doc, selection } = this.view.state;
    const boundary = backwards ? selection.main.from : selection.main.to;
    if (settings.regex) {
      const matches = this.regexIn(query, settings);
      if (!matches.length) return;
      // Wrap around once at either end, matching the literal index behaviour.
      let previous: RegexMatch | undefined;
      for (const match of matches) {
        if (match.from === match.to ? match.to >= boundary : match.to > boundary) break;
        previous = match;
      }
      const at = backwards
        ? previous ?? matches[matches.length - 1]!
        : matches.find(match => (selection.main.empty && match.from === match.to ? match.from > boundary : match.from >= boundary)) ?? matches[0]!;
      selectText(this.view, at.from, at.to);
      return;
    }
    if (!settings.wholeWord && !settings.scope) {
      const at = this.literal(query, settings).nearest(doc, boundary, backwards);
      selectText(this.view, at, at + query.length);
      return;
    }
    const hits = this.literalHits(query, settings);
    if (!hits.length) return;
    let at: number;
    if (backwards) {
      at = hits[hits.length - 1]!;
      for (const hit of hits) {
        if (hit >= boundary) break;
        at = hit;
      }
    } else {
      at = hits.find(hit => hit >= boundary) ?? hits[0]!;
    }
    selectText(this.view, at, at + query.length);
  }

  replace(query: string, value: string, all: boolean, options: boolean | FindOptions = false) {
    this.replaceIn(query, value, all, resolve(options));
  }

  private replaceIn(query: string, value: string, all: boolean, settings: Settings) {
    if (this.view.state.readOnly || !this.countIn(query, settings)) return;
    const { doc, selection } = this.view.state;
    if (settings.regex) {
      const matches = this.regexIn(query, settings);
      if (!matches.length) return;
      if (all) {
        if (this.timedOut || this.truncated) return;
        this.view.dispatch({
          changes: matches.map(match => ({ from: match.from, to: match.to, insert: expandReplacement(match, value, doc) })),
          userEvent: "input.replace.all",
        });
        return;
      }
      if (this.timedOut) return;
      const { from, to } = selection.main;
      const current = matches.find(match => match.from === from && match.to === to)
        ?? matches.find(match => match.from >= from)
        ?? (this.truncated ? undefined : matches[0]);
      if (!current) return;
      const insert = expandReplacement(current, value, doc);
      this.view.dispatch({
        changes: { from: current.from, to: current.to, insert },
        selection: { anchor: current.from + insert.length }, userEvent: "input.replace",
      });
      this.moveIn(query, false, adjustScope(settings, insert.length - (current.to - current.from)));
      return;
    }
    if (all) {
      const edits = settings.wholeWord || settings.scope
        ? this.literalHits(query, settings).map(at => ({ from: at, to: at + query.length, insert: value }))
        : this.literal(query, settings).replacements(doc, value);
      if (edits.length) this.view.dispatch({ changes: edits, userEvent: "input.replace.all" });
      return;
    }
    const { from, to } = selection.main;
    if (!settings.wholeWord && !settings.scope) {
      const index = this.literal(query, settings);
      const near = index.nearest(doc, from, false);
      const at = near === from && to - from === query.length ? from : near;
      this.view.dispatch({
        changes: { from: at, to: at + query.length, insert: value },
        selection: { anchor: at + value.length }, userEvent: "input.replace",
      });
      this.moveIn(query, false, settings);
      return;
    }
    const hits = this.literalHits(query, settings);
    if (!hits.length) return;
    const at = to - from === query.length && hits.includes(from) ? from : hits.find(hit => hit >= from) ?? hits[0]!;
    this.view.dispatch({
      changes: { from: at, to: at + query.length, insert: value },
      selection: { anchor: at + value.length }, userEvent: "input.replace",
    });
    this.moveIn(query, false, adjustScope(settings, value.length - query.length));
  }
}
