
import { LiteralIndex } from "./literal-index";
import { selectText } from "./writing";
import type { Text } from "@codemirror/state";
import type { EditorView } from "@codemirror/view";

interface Match {
  from: number;
  to: number;
  text: string;
  groups: (string | undefined)[];
  named: Record<string, string | undefined>;
}

/** The index reuses unchanged CodeMirror document nodes across edits and replacements. */
export class FindSession {
  private index: LiteralIndex | null = null;
  private pattern: { query: string; doc: Text; matches: Match[] } | null = null;
  private invalid = false;

  constructor(private readonly view: EditorView) {}

  /** True when the last regex query could not be compiled. */
  get regexInvalid() { return this.invalid; }

  private regexMatches(query: string): Match[] | null {
    const doc = this.view.state.doc;
    if (this.pattern?.query === query && this.pattern.doc === doc) return this.pattern.matches;
    this.pattern = null;
    this.invalid = false;
    let expression: RegExp;
    try {
      expression = new RegExp(query, "gu");
    } catch {
      this.invalid = true;
      return null;
    }
    const text = doc.toString();
    const matches: Match[] = [];
    for (let match = expression.exec(text); match !== null; match = expression.exec(text)) {
      // Zero-width matches would otherwise spin forever on the same offset.
      if (match[0].length === 0) {
        if (match.index + 1 > text.length) break;
        expression.lastIndex = match.index + 1;
        continue;
      }
      matches.push({
        from: match.index, to: match.index + match[0].length, text: match[0],
        groups: match.slice(1), named: match.groups ?? {},
      });
      if (matches.length >= 100_000) break;
    }
    this.pattern = { query, doc, matches };
    return matches;
  }

  count(query: string, regex = false) {
    if (!query) return 0;
    if (regex) return this.regexMatches(query)?.length ?? 0;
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
      let previous: Match | undefined;
      for (const match of matches) {
        if (match.to > boundary) break;
        previous = match;
      }
      const at = backwards ? previous ?? matches[matches.length - 1]! : matches.find(match => match.from >= boundary) ?? matches[0]!;
      selectText(this.view, at.from, at.to);
      return;
    }
    const at = this.index!.nearest(doc, boundary, backwards);
    selectText(this.view, at, at + query.length);
  }

  private expansion(match: Match, value: string) {
    // Standard replacement patterns: $1…$99, $&, $`, $', $$ and $<name>.
    return value.replace(/\$(?:\$|&|`|'|\d{1,2}|<[^>]*>)/g, token => {
      const body = token.slice(1);
      if (body === "$") return "$";
      if (body === "&") return match.text;
      if (body === "`" || body === "'") return "";
      if (body.startsWith("<")) return match.named[body.slice(1, -1)] ?? "";
      return match.groups[Number(body) - 1] ?? "";
    });
  }

  replace(query: string, value: string, all: boolean, regex = false) {
    if (this.view.state.readOnly || !this.count(query, regex)) return;
    const { doc, selection } = this.view.state;
    if (regex) {
      const matches = this.regexMatches(query)!;
      if (all) {
        this.view.dispatch({
          changes: matches.map(match => ({ from: match.from, to: match.to, insert: this.expansion(match, value) })),
          userEvent: "input.replace.all",
        });
        return;
      }
      const { from, to } = selection.main;
      const current = matches.find(match => match.from === from && match.to === to)
        ?? matches.find(match => match.from >= from) ?? matches[0]!;
      const insert = this.expansion(current, value);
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
