
/**
 * Put the caret on a line, bring it into view and mark where it landed.
 *
 * Three very different callers need this: the host's "jump to line" notification (a search hit,
 * an agent edit, a restored layout, a click in the standalone outline window), the folder
 * navigation and the margin outline. All of them address a viewport and all of them are no-ops
 * unless that viewport is the visible one, which is the whole reason this lives in one place
 * instead of being spelled out three times.
 *
 * Landing height matters as much as the target: the line is placed a fifth of a viewport below the
 * top, not at the very bottom, which is where an unmeasured scroll used to leave a heading near
 * the end of a long file.
 */
import { EditorView } from "@codemirror/view";
import type { TabId } from "../ipc";
import { flashLines, programmaticJump } from "../writing";

/** Only the slice of the pool this needs, so the module never depends on the pool itself. */
interface LineHost {
  readonly view: EditorView;
  readonly active: { readonly tabId: TabId } | null;
}

export interface RevealOptions {
  /** Wash the target line once, so the eye finds it after the scroll. */
  flash?: boolean;
}

/**
 * Where the target line should sit: about 22% down the viewport.
 *
 * High enough to read on from, low enough not to hug the top edge or the reader's toolbar.
 */
function readingMargin(height: number) {
  return height > 0 ? Math.max(0, Math.round(height * 0.22)) : 0;
}

/**
 * Correct for geometry that changed after the scroll was requested.
 *
 * Markdown live preview switches a line back to its source form, and an image or a rendered
 * formula loads asynchronously; either can move the target by a whole line or more. Anything
 * within 24px is close enough that a second correction would only cause a visible twitch.
 */
function settleAt(view: EditorView, at: number, margin: number) {
  requestAnimationFrame(() => {
    if (!view.dom.isConnected) return;
    view.requestMeasure({
      read: current => current.coordsAtPos(Math.min(at, current.state.doc.length)),
      write: (coords, current) => {
        if (!coords) return;
        const offset = coords.top - (current.scrollDOM.getBoundingClientRect().top + margin);
        if (Math.abs(offset) <= 24) return;
        // The browser clamps at the real scroll limit, so the document's end never over-scrolls.
        current.scrollDOM.scrollTop = Math.max(0, current.scrollDOM.scrollTop + offset);
      },
    });
  });
}

/** Land the caret on `line`, scroll it to the upper fifth of the viewport, and flash it. */
export function moveToLine(host: LineHost, tabId: TabId, line: number, options: RevealOptions = {}) {
  if (host.active?.tabId !== tabId) return;
  const view = host.view;
  const doc = view.state.doc;
  const at = doc.line(Math.min(Math.max(1, line), doc.lines)).from;
  const margin = readingMargin(view.scrollDOM.clientHeight);
  view.dispatch({
    selection: { anchor: at },
    // CM6's own scroll target measures the real, wrapped block height, unlike the unmeasured
    // `lineBlockAt().top` this used to subtract from.
    effects: EditorView.scrollIntoView(at, { y: "start", yMargin: margin }),
    annotations: programmaticJump.of(true),
  });
  view.focus();
  settleAt(view, at, margin);
  if (options.flash !== false) flashLines(view, [at]);
}

/** Scroll to a document offset without moving the caret; used by the outline's own jump. */
export function revealPosition(host: LineHost, tabId: TabId, pos: number, options: RevealOptions = {}) {
  if (host.active?.tabId !== tabId) return;
  const view = host.view;
  const at = Math.max(0, Math.min(pos, view.state.doc.length));
  const margin = readingMargin(view.scrollDOM.clientHeight);
  view.dispatch({
    effects: EditorView.scrollIntoView(at, { y: "start", yMargin: margin }),
    annotations: programmaticJump.of(true),
  });
  settleAt(view, at, margin);
  if (options.flash !== false) flashLines(view, [view.state.doc.lineAt(at).from]);
}

/**
 * Bookmark `line` without stealing focus, scrolling or flashing.
 *
 * The reading view owns the scroll and the focus while it is open, but the editor underneath must
 * still know where the reader went, so returning to it lands in the right place.
 */
export function placeCaret(host: LineHost, tabId: TabId, line: number) {
  if (host.active?.tabId !== tabId) return;
  const view = host.view;
  const doc = view.state.doc;
  const at = doc.line(Math.min(Math.max(1, line), doc.lines)).from;
  if (view.state.selection.main.anchor === at) return;
  view.dispatch({ selection: { anchor: at }, annotations: programmaticJump.of(true) });
}
