/**
 * Scroll anchoring for a viewport switch.
 *
 * CodeMirror's `setState` resets its measured heightMap to uniform line estimates, so applying a
 * raw pixel `scrollTop` overshoots on long wrapped files. Both directions therefore work on
 * document offsets: `captureViewport` records the block at the top of the viewport plus an exact
 * CM6 snapshot, and `restoreViewport` replays that anchor after the state swap.
 */
import { Text, Transaction, type EditorState, type Extension, type StateEffect, type TransactionSpec } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import type { DocumentExtension } from "../formats";
import type { DocumentData, DocId, Place, TabId, WindowSession } from "../ipc";
import type { Preferences } from "../preferences";
import { remoteSync, writingConfiguration, writingState } from "../writing";
import { emptyPlace, noMarkdown, type TabSession } from "./session";

/** Annotations for a programmatic scroll: never a local edit, never in the undo history. */
export const scrollAnnotations = [remoteSync.of(true), Transaction.addToHistory.of(false)];

/** Remember where the reader is inside a viewport that is about to be hidden. */
export function captureViewport(view: EditorView, session: TabSession) {
  const scrollTop = view.scrollDOM.scrollTop;
  session.scrollTop = scrollTop;
  const pad = view.documentPadding.top;
  const topBlock = view.lineBlockAtHeight(Math.max(0, scrollTop + 12 - pad));
  session.scrollPos = scrollTop <= 0 ? 0 : topBlock.from;
  session.scrollSnapshot = view.scrollSnapshot();
  const doc = view.state.doc;
  const head = Math.min(view.state.selection.main.head, doc.length);
  const headBlock = view.lineBlockAt(head);
  const visTop = Math.max(0, scrollTop - pad);
  const visBottom = visTop + view.scrollDOM.clientHeight;
  const headVisible = view.scrollDOM.clientHeight > 0
    && headBlock.bottom > visTop && headBlock.top < visBottom;
  const anchorPos = headVisible ? head : Math.min(topBlock.from, doc.length);
  session.viewLine = doc.lineAt(anchorPos).number;
}

/** Replay a viewport's remembered anchor once its editor state has been installed. */
export function restoreViewport(view: EditorView, session: TabSession) {
  if (session.scrollSnapshot) {
    view.dispatch({ effects: session.scrollSnapshot, annotations: scrollAnnotations });
  } else if (session.scrollPos !== null && session.scrollPos > 0) {
    const pos = Math.min(session.scrollPos, session.editorState.doc.length);
    view.dispatch({ effects: EditorView.scrollIntoView(pos, { y: "start", yMargin: 0 }), annotations: scrollAnnotations });
  } else if (session.scrollPos === null && session.scrollTop > 0 && session.editorState.selection.main.head > 0) {
    // Legacy bookmark persisted before `scroll_pos` existed: center on the saved caret.
    const head = Math.min(session.editorState.selection.main.head, session.editorState.doc.length);
    view.dispatch({ effects: EditorView.scrollIntoView(head, { y: "center" }), annotations: scrollAnnotations });
  } else {
    view.scrollDOM.scrollTop = session.scrollTop;
  }
}

/* ---------------------------------------------------------- state construction */

/** The empty state shown when no tab is open. */
export function emptyState(prefs: Preferences, updates: Extension): EditorState {
  return writingState("", emptyPlace, true, prefs.wrap, prefs.paragraph_spacing !== "compact",
    prefs.typewriter, "off", updates, noMarkdown);
}

/** Build a viewport's editor state and chrome metadata from the host's document snapshot. */
export function createSession(prefs: Preferences, updates: Extension,
  tabId: TabSession["tabId"], data: DocumentData, readOnly: boolean, format: DocumentExtension): TabSession {
  const doc = Text.of(data.body.split("\n"));
  const scrollPos = data.place.scroll_pos == null
    ? null
    : Math.max(0, Math.min(data.place.scroll_pos, doc.length));
  const head = Math.max(0, Math.min(data.place.cursor_end, doc.length));
  const initialAnchor = scrollPos !== null && data.place.scroll_top > 0 ? scrollPos : head;
  return {
    tabId, docId: data.summary.id,
    editorState: writingState(doc, data.place, readOnly, prefs.wrap, prefs.paragraph_spacing !== "compact",
      prefs.typewriter, prefs.caret_guide, updates, noMarkdown, format),
    summary: data.summary, readOnly, scrollTop: data.place.scroll_top, scrollPos, scrollSnapshot: null,
    viewLine: doc.lineAt(initialAnchor).number, lastUsedAt: performance.now(), markdownExt: noMarkdown,
  };
}

/** Re-derive the editor configuration of one viewport (read-only, wrap, caret guide, Markdown). */
export function applyConfiguration(view: EditorView, visible: boolean, prefs: Preferences,
  session: TabSession, locked: boolean, relabel: boolean, format: DocumentExtension) {
  const transaction = writingConfiguration(session.editorState, locked, prefs.wrap,
    prefs.paragraph_spacing !== "compact", prefs.typewriter, prefs.caret_guide, relabel, session.markdownExt, format);
  if (!transaction) return;
  if (visible) view.dispatch(transaction);
  else session.editorState = session.editorState.update(transaction).state;
}

/** Decoration-only transaction: never enters the undo history and never counts as a local edit. */
export function dispatchEffects(view: EditorView, visible: boolean, session: TabSession, effects: readonly StateEffect<unknown>[]) {
  const transaction: TransactionSpec = { effects, annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)] };
  if (visible) view.dispatch(transaction);
  else session.editorState = session.editorState.update(transaction).state;
}

/** Which parts of the editor must react to a preference change. */
export function preferenceDelta(previous: Preferences, next: Preferences) {
  const relabel = next.language !== previous.language;
  const delay = next.autosave_ms !== previous.autosave_ms;
  const layout = previous.caret_guide !== next.caret_guide || next.ui_scale !== previous.ui_scale
    // Typewriter centring only exists as a compartment swap, but flipping it changes where the
    // caret should rest, and CodeMirror only re-reads that on the next measure.
    || previous.typewriter !== next.typewriter
    || next.text_size !== previous.text_size || next.font !== previous.font || next.leading !== previous.leading
    || next.width !== previous.width || next.paragraph_spacing !== previous.paragraph_spacing || next.wrap !== previous.wrap
    // The three zones are plain CSS variables, but CodeMirror caches line metrics.
    || next.ui_font !== previous.ui_font || next.writing_font !== previous.writing_font
    || next.code_font !== previous.code_font;
  return { relabel, delay, layout };
}

/* --------------------------------------------------------------- tab geometry */

/** What the tab strip needs to know about a viewport it is drawing. */
export interface TabGeometryPort {
  readonly view: EditorView;
  shown(): TabSession | null;
  sessionOf(tabId: TabId): TabSession | undefined;
  sessions(): Iterable<TabSession>;
  layout(): WindowSession | null;
  bodyFor(docId: DocId): Text | undefined;
}

/** Faint locator beside a multi-view tab: the caret line when visible, else the top visible line. */
export function tabLine(port: TabGeometryPort, tabId: TabId): number | null {
  const session = port.sessionOf(tabId);
  if (session) {
    if (session.viewLine !== null) return session.viewLine;
    const state = port.shown() === session ? port.view.state : session.editorState;
    const head = Math.min(state.selection.main.head, state.doc.length);
    return state.doc.lineAt(head).number;
  }
  const tab = port.layout()?.tabs.find(entry => entry.tab_id === tabId);
  if (!tab) return null;
  const doc = port.bodyFor(tab.doc_id);
  if (!doc) return null;
  const raw = tab.place.scroll_pos ?? tab.place.cursor_end;
  return doc.lineAt(Math.max(0, Math.min(raw, doc.length))).number;
}

/** The visible viewport of a document, or the first one that has it open. */
export function tabForDoc(port: TabGeometryPort, docId: DocId): TabId | null {
  const visible = port.shown();
  if (visible?.docId === docId) return visible.tabId;
  for (const session of port.sessions()) if (session.docId === docId) return session.tabId;
  return port.layout()?.tabs.find(tab => tab.doc_id === docId)?.tab_id ?? null;
}
