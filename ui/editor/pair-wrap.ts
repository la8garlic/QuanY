/**
 * Select-and-type wrapping, as a light input handler.
 *
 * It is the only Markdown-adjacent muscle memory a `.txt` document gets: type `(` `[` `「` `《`
 * or a full-width quote around a selection and the selection is wrapped, caret/selection intact.
 * Markdown adds `*` `_` `` ` `` `~` on top (see `../markdown/muscle-memory.ts`), and because the
 * wrapped text stays selected, typing the same symbol twice doubles the wrap — `*text*` becomes
 * `**text**` — which is the Typora / Obsidian / VS Code feel.
 */
import { EditorSelection, type Extension } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { pairFor, type TextFormat } from "../markdown/muscle-rules";

const extensions = new Map<TextFormat, Extension>();

/** One shared handler per format; the extension itself is stateless. */
export function pairWrapExtension(format: TextFormat): Extension {
  const cached = extensions.get(format);
  if (cached) return cached;
  const extension = EditorView.inputHandler.of((view, _from, _to, text) => wrapTyped(view, text, format));
  extensions.set(format, extension);
  return extension;
}

/**
 * Wrap every selection range with the pair `input` names.
 *
 * Returns false — leaving the keystroke to CodeMirror — when the editor is read-only, an IME is
 * composing, there is nothing selected, or the key is not a pair for this format.
 */
export function wrapTyped(view: EditorView, input: string, format: TextFormat): boolean {
  if (view.composing || view.state.readOnly) return false;
  const { state } = view;
  if (!state.selection.ranges.length || state.selection.ranges.some(range => range.empty)) return false;
  const pair = pairFor(input, format);
  if (!pair) return false;
  const change = state.changeByRange(range => {
    const text = state.sliceDoc(range.from, range.to);
    const forward = range.head >= range.anchor;
    return {
      changes: { from: range.from, to: range.to, insert: pair.open + text + pair.close },
      range: forward
        ? EditorSelection.range(range.from + pair.open.length, range.to + pair.open.length)
        : EditorSelection.range(range.to + pair.open.length, range.from + pair.open.length),
    };
  });
  view.dispatch(change);
  return true;
}
