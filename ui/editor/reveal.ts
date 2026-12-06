
/**
 * Put the caret on a line and bring it into view.
 *
 * Two very different callers need this: the host's "jump to line" notification (a search hit, an
 * agent edit, a restored layout) and the folder drawer. Both address a viewport and both are
 * no-ops unless that viewport is the visible one, which is the whole reason this lives in one
 * place instead of being spelled out twice.
 */
import type { EditorView } from "@codemirror/view";
import type { TabId } from "../ipc";
import { selectText } from "../writing";

/** Only the slice of the pool this needs, so the module never depends on the pool itself. */
interface LineHost {
  readonly view: EditorView;
  readonly active: { readonly tabId: TabId } | null;
}

export function moveToLine(host: LineHost, tabId: TabId, line: number) {
  if (host.active?.tabId !== tabId) return;
  const view = host.view;
  const at = view.state.doc.line(Math.min(line, view.state.doc.lines)).from;
  selectText(view, at);
  view.focus();
}
