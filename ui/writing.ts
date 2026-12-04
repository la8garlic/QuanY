
import { Annotation, Compartment, EditorSelection, EditorState, type Extension, type Text, type TransactionSpec } from "@codemirror/state";
import { history, historyKeymap, insertNewline, standardKeymap } from "@codemirror/commands";
import { Decoration, drawSelection, EditorView, keymap, placeholder, ViewPlugin, type ViewUpdate } from "@codemirror/view";
import { t } from "./i18n";
import { documentCounts } from "./statistics";
import type { Place } from "./ipc";

export const remoteSync = Annotation.define<boolean>();
const wrapping = new Compartment(), access = new Compartment(), labels = new Compartment(), spacing = new Compartment();
const typewriter = new Compartment();
/** Holds the Markdown live preview for `.md` tabs and stays empty (`[]`) for `.txt`. */
export const markdown = new Compartment();
const readRules = (readOnly: boolean) => [EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly)];
const labelRules = () => [
  placeholder(t("在这里写下正文…", "Start writing…")),
  EditorView.contentAttributes.of({ "aria-label": t("正文", "Document body"), spellcheck: "false", tabindex: "0" }),
];

const spacedLine = Decoration.line({ class: "paragraph-start" });
function paragraphDecorations(view: EditorView) {
  const ranges = [];
  let previous = -1;
  for (const { from, to } of view.visibleRanges) {
    let line = view.state.doc.lineAt(from);
    while (line.from <= to) {
      if (line.number > 1 && line.from !== previous && line.text.trim() && !view.state.doc.line(line.number - 1).text.trim()) {
        ranges.push(spacedLine.range(line.from));
        previous = line.from;
      }
      if (line.number === view.state.doc.lines) break;
      line = view.state.doc.line(line.number + 1);
    }
  }
  return Decoration.set(ranges);
}

const paragraphSpacing = ViewPlugin.fromClass(class {
  decorations;
  constructor(view: EditorView) { this.decorations = paragraphDecorations(view); }
  update(update: ViewUpdate) {
    if (update.docChanged || update.viewportChanged) this.decorations = paragraphDecorations(update.view);
  }
}, { decorations: plugin => plugin.decorations });

export function page(view: EditorView, backwards: boolean) {
  if (!view.state.readOnly) return false;
  view.scrollDOM.scrollBy({ top: view.scrollDOM.clientHeight * (backwards ? -0.88 : 0.88), behavior: "smooth" });
  return true;
}

/** Keeps the caret near the 45% line while typing. Wheel scrolling never triggers an update, so manual reading stays free. */
const typewriterScroll = EditorView.updateListener.of(update => {
  if (!update.selectionSet && !update.docChanged) return;
  if (!update.view.hasFocus) return;
  if (update.transactions.length && update.transactions.every(transaction => transaction.annotation(remoteSync))) return;
  update.view.requestMeasure({
    read: view => view.coordsAtPos(view.state.selection.main.head),
    write: (coords, view) => {
      if (!coords) return;
      const scroller = view.scrollDOM;
      const box = scroller.getBoundingClientRect();
      const offset = (coords.top + coords.bottom) / 2 - (box.top + box.height * 0.45);
      if (Math.abs(offset) > 24) scroller.scrollTop += offset;
    },
  });
});

const keys = keymap.of([
  { key: "Space", run: view => page(view, false), shift: view => page(view, true) },
  { key: "Enter", run: insertNewline, shift: insertNewline },
  ...historyKeymap,
  ...standardKeymap,
]);

export function writingState(doc: string | Text, place: Place, readOnly: boolean, wrap: boolean, spaced: boolean, typewriterMode: boolean, updates: Extension, markdownExt: Extension) {
  return EditorState.create({
    doc,
    selection: EditorSelection.single(Math.min(doc.length, place.cursor_start), Math.min(doc.length, place.cursor_end)),
    extensions: [
      documentCounts, keys, history(), drawSelection(), spacing.of(spaced ? paragraphSpacing : []), updates,
      typewriter.of(typewriterMode ? typewriterScroll : []),
      labels.of(labelRules()), access.of(readRules(readOnly)), wrapping.of(wrap ? EditorView.lineWrapping : []),
      markdown.of(markdownExt),
    ],
  });
}

export function writingConfiguration(state: EditorState, readOnly: boolean, wrap: boolean, spaced: boolean, typewriterMode: boolean, relabel: boolean, markdownExt: Extension): TransactionSpec | undefined {
  const effects = [];
  if (state.readOnly !== readOnly) effects.push(access.reconfigure(readRules(readOnly)));
  if ((wrapping.get(state) === EditorView.lineWrapping) !== wrap) {
    effects.push(wrapping.reconfigure(wrap ? EditorView.lineWrapping : []));
  }
  if ((spacing.get(state) === paragraphSpacing) !== spaced) {
    effects.push(spacing.reconfigure(spaced ? paragraphSpacing : []));
  }
  if ((typewriter.get(state) === typewriterScroll) !== typewriterMode) {
    effects.push(typewriter.reconfigure(typewriterMode ? typewriterScroll : []));
  }
  if (markdown.get(state) !== markdownExt) {
    effects.push(markdown.reconfigure(markdownExt));
  }
  if (relabel) effects.push(labels.reconfigure(labelRules()));
  return effects.length ? { effects } : undefined;
}

export function selectText(view: EditorView, from: number, to = from) {
  view.dispatch({ selection: { anchor: from, head: to }, effects: EditorView.scrollIntoView(from, { y: "center" }) });
}
