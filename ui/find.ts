
import { LiteralIndex } from "./literal-index";
import { selectText } from "./writing";
import type { EditorView } from "@codemirror/view";

/** The index reuses unchanged CodeMirror document nodes across edits and replacements. */
export class FindSession {
  private index: LiteralIndex | null = null;

  constructor(private readonly view: EditorView) {}

  count(query: string) {
    if (this.index?.query !== query) this.index = query ? new LiteralIndex(query) : null;
    return this.index?.count(this.view.state.doc) ?? 0;
  }

  move(query: string, backwards: boolean) {
    if (!this.count(query)) return;
    const { doc, selection } = this.view.state;
    const boundary = backwards ? selection.main.from : selection.main.to;
    const at = this.index!.nearest(doc, boundary, backwards);
    selectText(this.view, at, at + query.length);
  }

  replace(query: string, value: string, all: boolean) {
    if (this.view.state.readOnly || !this.count(query)) return;
    const { doc, selection } = this.view.state;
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
