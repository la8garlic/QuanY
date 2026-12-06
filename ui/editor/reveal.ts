
/**
 * Put the caret on a line, bring it into view and mark where it landed.
 *
 * Three very different callers need this: the host's "jump to line" notification (a search hit,
 * an agent edit, a restored layout, a click in the standalone outline window), the folder
 * navigation and the margin outline. All of them address a viewport and all of them are no-ops
 * unless that viewport is the visible one, which is the whole reason this lives in one place
 * instead of being spelled out three times.
 */
import type { EditorView } from "@codemirror/view";
import type { TabId } from "../ipc";
import { flashLines } from "../writing";

/** Only the slice of the pool this needs, so the module never depends on the pool itself. */
interface LineHost {
  readonly view: EditorView;
  readonly active: { readonly tabId: TabId } | null;
}

export interface RevealOptions {
  /** Glide to the line instead of cutting to it. */
  smooth?: boolean;
  /** Wash the target line once, so the eye finds it after the scroll. */
  flash?: boolean;
}

/** Land the caret on `line`, scroll it to roughly the upper third, and flash it. */
export function moveToLine(host: LineHost, tabId: TabId, line: number, options: RevealOptions = {}) {
  if (host.active?.tabId !== tabId) return;
  const view = host.view;
  const doc = view.state.doc;
  const at = doc.line(Math.min(Math.max(1, line), doc.lines)).from;
  view.dispatch({ selection: { anchor: at } });
  view.focus();
  const top = Math.max(0, view.lineBlockAt(at).top - view.scrollDOM.clientHeight * 0.28);
  view.scrollDOM.scrollTo({ top, behavior: options.smooth === false ? "auto" : "smooth" });
  if (options.flash !== false) flashLines(view, [at]);
}

/** Scroll to a document offset without moving the caret; used by the outline's own jump. */
export function revealPosition(host: LineHost, tabId: TabId, pos: number, options: RevealOptions = {}) {
  if (host.active?.tabId !== tabId) return;
  const view = host.view;
  const at = Math.max(0, Math.min(pos, view.state.doc.length));
  const top = Math.max(0, view.lineBlockAt(at).top - view.scrollDOM.clientHeight * 0.28);
  view.scrollDOM.scrollTo({ top, behavior: options.smooth === false ? "auto" : "smooth" });
  if (options.flash !== false) flashLines(view, [view.state.doc.lineAt(at).from]);
}
