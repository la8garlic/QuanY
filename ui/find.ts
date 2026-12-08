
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

const MAX_REGEX_MATCHES = 100_000;
const DEFAULT_REGEX_BUDGET_MS = 150;

const SAFE_LINE_LOCAL_ESCAPES = new Set([
  "d", "w", "S", "b", "B", "t", "f", "v",
  ".", "*", "+", "?", "(", ")", "[", "]", "{", "}", "|", "\\", "^", "$", "/", "-",
]);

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

export function expandReplacement(match: RegexMatch, value: string, doc: Text): string {
  // Standard ECMAScript replacement patterns: $1…$99, $&, $`, $', $$ and $<name>.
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

/** The index reuses unchanged CodeMirror document nodes across edits and replacements. */
export class FindSession {
  private index: LiteralIndex | null = null;
  private pattern: { query: string; doc: Text; matches: RegexMatch[]; timedOut: boolean; truncated: boolean } | null = null;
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

  private scanSegment(expression: RegExp, text: string, offset: number, started: number, matches: RegexMatch[]) {
    expression.lastIndex = 0;
    for (let match = expression.exec(text); match !== null; match = expression.exec(text)) {
      if (matches.length >= MAX_REGEX_MATCHES) {
        this.truncated = true;
        return false;
      }
      matches.push({
        from: offset + match.index,
        to: offset + match.index + match[0].length,
        text: match[0],
        groups: match.slice(1),
        named: match.groups ?? {},
        hasNamed: match.groups !== undefined,
      });
      if ((matches.length & 63) === 0 && performance.now() - started > this.budgetMs) {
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

  private regexMatches(query: string): RegexMatch[] | null {
    const doc = this.view.state.doc;
    if (this.pattern?.query === query && this.pattern.doc === doc) {
      this.invalid = false;
      this.timedOut = this.pattern.timedOut;
      this.truncated = this.pattern.truncated;
      return this.pattern.matches;
    }
    this.pattern = null;
    this.invalid = false;
    this.timedOut = false;
    this.truncated = false;
    let expression: RegExp;
    try {
      expression = new RegExp(query, "gum");
    } catch {
      this.invalid = true;
      return null;
    }
    const started = performance.now();
    const matches: RegexMatch[] = [];
    if (!isLineLocalRegex(query)) {
      this.scanSegment(expression, doc.toString(), 0, started, matches);
    } else {
      let offset = 0;
      for (const line of doc.iterLines()) {
        if (performance.now() - started > this.budgetMs) {
          this.timedOut = true;
          break;
        }
        if (!this.scanSegment(expression, line, offset, started, matches)) break;
        offset += line.length + 1;
      }
    }
    this.pattern = { query, doc, matches, timedOut: this.timedOut, truncated: this.truncated };
    return matches;
  }

  count(query: string, regex = false) {
    if (!query) {
      this.invalid = false;
      this.timedOut = false;
      this.truncated = false;
      return 0;
    }
    if (regex) return this.regexMatches(query)?.length ?? 0;
    this.invalid = false;
    this.timedOut = false;
    this.truncated = false;
    if (this.index?.query !== query) this.index = new LiteralIndex(query);
    return this.index!.count(this.view.state.doc);
  }

  move(query: string, backwards: boolean, regex = false) {
    if (!this.count(query, regex)) return;
    const { doc, selection } = this.view.state;
    const boundary = backwards ? selection.main.from : selection.main.to;
    if (regex) {
      const matches = this.regexMatches(query)!;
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
    const at = this.index!.nearest(doc, boundary, backwards);
    selectText(this.view, at, at + query.length);
  }

  replace(query: string, value: string, all: boolean, regex = false) {
    if (this.view.state.readOnly || !this.count(query, regex)) return;
    const { doc, selection } = this.view.state;
    if (regex) {
      const matches = this.regexMatches(query)!;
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
      this.move(query, false, true);
      return;
    }
    if (all) {
      this.view.dispatch({ changes: this.index!.replacements(doc, value), userEvent: "input.replace.all" });
      return;
    }
    const { from, to } = selection.main;
    const at = to - from === query.length && doc.sliceString(from, to) === query
      ? from : this.index!.nearest(doc, from, false);
    this.view.dispatch({
      changes: { from: at, to: at + query.length, insert: value },
      selection: { anchor: at + value.length }, userEvent: "input.replace",
    });
    this.move(query, false);
  }
}
