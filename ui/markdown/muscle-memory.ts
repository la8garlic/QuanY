/**
 * The five Markdown muscle memories, all `.md` only:
 *
 *   1. select-and-type wrapping (`*` `_` `` ` `` `~` on top of the shared pair table),
 *   2. smart Enter: lists, tasks and quotes continue; an empty item exits,
 *   3. Tab / Shift+Tab indent list and quote lines instead of moving focus,
 *   4. Ctrl+1…6 set or toggle a heading, Ctrl+0 clears it, Ctrl+Enter toggles a task box,
 *   5. Ctrl+I / Ctrl+Shift+X / Ctrl+Shift+K / Alt+Ctrl+B / Ctrl+Shift+L apply italic,
 *      strikethrough, inline code, bold and a link around the selection,
 *   6. most of this is bound above every other keymap, so CodeMirror's default never wins.
 *
 * `.txt` never loads this module: it only gets `../editor/pair-wrap.ts`.
 */
import { insertNewline } from "@codemirror/commands";
import { syntaxTree } from "@codemirror/language";
import { EditorSelection, Prec, type EditorState, type Extension } from "@codemirror/state";
import { EditorView, keymap, type KeyBinding } from "@codemirror/view";
import type { SyntaxNode } from "@lezer/common";
import { pairWrapExtension } from "../editor/pair-wrap";
import { formatSelection } from "../text-tools";
import {
  clearHeadingLineChange, exitItemChange, headingLineChange, INLINE_FORMATS, lineItem, LIST_INDENT,
  toggleTaskChange, type InlineFormat, type LineChange,
} from "./muscle-rules";

/** True inside a fenced or indented code block, where markdown shortcuts must stay quiet. */
function inCode(state: EditorState, pos: number) {
  let node: SyntaxNode | null = syntaxTree(state).resolveInner(pos, 1);
  while (node) {
    if (node.name === "FencedCode" || node.name === "CodeBlock") return true;
    node = node.parent;
  }
  return false;
}

/** The distinct lines every selection range touches, in document order. */
function selectedLines(state: EditorState): number[] {
  const numbers = new Set<number>();
  for (const range of state.selection.ranges) {
    const first = state.doc.lineAt(range.from).number;
    const last = state.doc.lineAt(range.to).number;
    for (let number = first; number <= last; number++) numbers.add(number);
  }
  return [...numbers].sort((left, right) => left - right);
}

/** Apply one relative edit per line, mapping the selection through the batch as one transaction. */
function applyLineChanges(view: EditorView, edits: readonly { line: number; change: LineChange }[]) {
  if (!edits.length) return true;
  const { state } = view;
  const changes = state.changes(edits.map(({ line, change }) => {
    const start = state.doc.line(line).from;
    return { from: start + change.from, to: start + change.to, insert: change.insert };
  }));
  view.dispatch({ changes, selection: state.selection.map(changes, 1), scrollIntoView: true });
  return true;
}

/* ------------------------------------------------------------------ Enter */

function smartEnter(view: EditorView): boolean {
  const { state } = view;
  if (state.readOnly) return false;
  const main = state.selection.main;
  if (!main.empty) return false;
  if (inCode(state, main.head)) return false;
  const line = state.doc.lineAt(main.head);
  const item = lineItem(line.text);
  if (!item) return false;

  if (!item.content.trim()) {
    // An empty item is the writer asking to leave the list: drop the marker, keep the caret at
    // the start of the (now blank) line.
    const escape = exitItemChange(item);
    const from = line.from + escape.from;
    const to = line.from + escape.to;
    view.dispatch({ changes: { from, to, insert: escape.insert }, selection: EditorSelection.cursor(from + escape.insert.length) });
    return true;
  }

  const insert = "\n" + item.continuation;
  const at = main.head;
  // The caret sits before or inside the marker itself: Enter must simply break the line here.
  // Continuing would stamp a second marker onto the tail of the line (`\n- - 正文`), so hand the
  // key back to CodeMirror's ordinary newline instead.
  if (at < line.from + item.prefixLength) return false;
  view.dispatch({ changes: { from: at, to: at, insert }, selection: EditorSelection.cursor(at + insert.length) });
  return true;
}

/* ------------------------------------------------------------------ Tab / Shift+Tab */

/** A list item or a quote line — the lines that indent as a block rather than as prose. */
function structuredLine(text: string) {
  return /^\s*(?:[-*+][ \t]+|\d{1,9}[.)][ \t]+|>)/.test(text);
}

function changeIndent(view: EditorView, outdent: boolean): boolean {
  const { state } = view;
  if (state.readOnly) return false;
  const lines = selectedLines(state);
  const multiline = state.selection.ranges.some(range =>
    state.doc.lineAt(range.from).number !== state.doc.lineAt(range.to).number);
  const block = multiline || lines.some(number => structuredLine(state.doc.line(number).text));

  if (!outdent && !block) {
    // Plain prose: a Tab is still a Tab, not a focus escape. A selection is replaced, exactly
    // like typing the indent would.
    const main = state.selection.main;
    view.dispatch({
      changes: { from: main.from, to: main.to, insert: LIST_INDENT },
      selection: EditorSelection.cursor(main.from + LIST_INDENT.length),
    });
    return true;
  }

  const changes = [];
  for (const number of lines) {
    const line = state.doc.line(number);
    if (outdent) {
      const leading = /^(\t| {1,2})/.exec(line.text);
      if (leading) changes.push({ from: line.from, to: line.from + (leading[0] ?? "").length, insert: "" });
    } else {
      changes.push({ from: line.from, to: line.from, insert: LIST_INDENT });
    }
  }
  if (!changes.length) return true;
  const set = state.changes(changes);
  view.dispatch({ changes: set, selection: state.selection.map(set, 1) });
  return true;
}

/* ------------------------------------------------------------------ headings and tasks */

function toggleHeading(view: EditorView, level: number): boolean {
  const { state } = view;
  if (state.readOnly) return false;
  const edits: { line: number; change: LineChange }[] = [];
  for (const number of selectedLines(state)) {
    const line = state.doc.line(number);
    if (inCode(state, line.from)) continue;
    const change = headingLineChange(line.text, level);
    if (change) edits.push({ line: number, change });
  }
  return applyLineChanges(view, edits);
}

function clearHeading(view: EditorView): boolean {
  const { state } = view;
  if (state.readOnly) return false;
  const edits: { line: number; change: LineChange }[] = [];
  for (const number of selectedLines(state)) {
    const line = state.doc.line(number);
    if (inCode(state, line.from)) continue;
    const change = clearHeadingLineChange(line.text);
    if (change) edits.push({ line: number, change });
  }
  return applyLineChanges(view, edits);
}

function toggleTask(view: EditorView): boolean {
  const { state } = view;
  if (state.readOnly) return false;
  const line = state.doc.lineAt(state.selection.main.head);
  if (inCode(state, line.from)) return false;
  const change = toggleTaskChange(line.text);
  // Not a list line: let the event go, exactly as the shortcut contract says.
  if (!change) return false;
  return applyLineChanges(view, [{ line: line.number, change }]);
}

/* ------------------------------------------------------------------ inline formats */

/**
 * Wrap (or unwrap) the selection with one inline format.
 *
 * A read-only viewport, an empty selection and a caret inside a code block all hand the key back
 * untouched, so `Mod-i` never swallows an ordinary keystroke where Markdown syntax is literal.
 */
function inlineFormat(format: InlineFormat) {
  return (view: EditorView) => {
    const { state } = view;
    if (state.readOnly) return false;
    if (inCode(state, state.selection.main.head)) return false;
    return formatSelection(view, INLINE_FORMATS[format].transform);
  };
}

/* ------------------------------------------------------------------ extension */

const keys: readonly KeyBinding[] = [
  { key: "Enter", run: smartEnter },
  // Shift+Enter must stay a plain line break, never a list continuation.
  { key: "Shift-Enter", run: insertNewline },
  { key: "Tab", run: view => changeIndent(view, false), shift: view => changeIndent(view, true) },
  ...[1, 2, 3, 4, 5, 6].map(level => ({ key: "Mod-" + level, run: (view: EditorView) => toggleHeading(view, level) })),
  { key: "Mod-0", run: clearHeading },
  { key: "Mod-Enter", run: toggleTask },
  // Inline formats. Ctrl+B stays the global outline window, so bold lives on Alt+B.
  { key: INLINE_FORMATS.italic.key, run: inlineFormat("italic") },
  { key: INLINE_FORMATS.strike.key, run: inlineFormat("strike") },
  { key: INLINE_FORMATS.code.key, run: inlineFormat("code") },
  { key: INLINE_FORMATS.bold.key, run: inlineFormat("bold") },
  { key: INLINE_FORMATS.link.key, run: inlineFormat("link") },
];

/** Pairs plus the high-priority keymap, mounted only in a `.md` viewport. */
export function markdownMuscleMemory(): Extension {
  return [pairWrapExtension("md"), Prec.high(keymap.of(keys))];
}
