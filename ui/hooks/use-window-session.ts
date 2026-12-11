/**
 * The window's session with the host.
 *
 * Everything the host tells this window and everything it must be told back used to live in one
 * thousand-line component: fourteen event subscriptions, a start-up buffer so no notification
 * lands before the first snapshot, the layout/windows/documents/capabilities inventory, the
 * drag-and-drop state and two debounced refreshes. None of it is presentation, so it moved here
 * and `App` only reads the result.
 *
 * The pool is the one object that is not state: CodeMirror owns a DOM node, so it is created
 * once per mount and mirrored into `editor` state purely so React can subscribe to its slices.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { desktop, ipc, listen, type DocId, type DocumentData, type DocumentSummary, type RuntimeInfo, type TabId, type WindowSession } from "../ipc";
import { parsePreferences, usePreferences } from "../preferences";
import { TabPool } from "../tabs";
import { isReaderRenderedFor, jumpReaderToLine, READER_RENDERED_EVENT } from "../markdown/reader-nav";
import { moveToLine, placeCaret } from "../editor/reveal";
import type { OverlayStack } from "./use-overlay-stack";

export interface WindowSessionOptions {
  /** The `<div>` the editor mounts into. */
  host: { readonly current: HTMLDivElement | null };
  /** The preference store, shared with the editor so a change reaches both. */
  preferences: ReturnType<typeof usePreferences>;
  /** Where a dropped path lands; the window owns the tab actions it needs. */
  dropPaths: { current: (paths: string[]) => Promise<void> };
  /** The overlay stack, so an empty layout can close the find bar. */
  overlays: OverlayStack;
  /** The editor pool; the window creates it, so preferences can reach it before it mounts. */
  pool: { current: TabPool | null };
  /** True while the reading view covers this editor, so a jump scrolls the page instead. */
  readingRef: { readonly current: boolean };
  /** Surface an error in the save bar. */
  report(error: unknown, docId?: DocId | null): void;
}

/**
 * A window session.
 *
 * `pool` is the live ref (safe to use from event handlers at any time); `editor` is the same
 * object mirrored into state, so render code can subscribe to it with `useSyncExternalStore`.
 */
export function useWindowSession({ host, pool, preferences, dropPaths, overlays, readingRef, report }: WindowSessionOptions) {
  const { currentPrefs, receivePrefs, syncPref } = preferences;
  const { setFind } = overlays;
  const [editor, setEditor] = useState<TabPool | null>(null);
  /** The last snapshot the host sent; read by handlers that must not wait for a re-render. */
  const windowState = useRef<WindowSession | null>(null);
  const [layout, setLayout] = useState<WindowSession | null>(null);
  const [windows, setWindows] = useState<WindowSession[]>([]);
  const [documents, setDocuments] = useState<ReadonlyMap<DocId, DocumentSummary>>(new Map());
  const [capabilities, setCapabilities] = useState<RuntimeInfo["capabilities"] | null>(null);
  const [mergePreview, setMergePreview] = useState(false);
  const [externalDrag, setExternalDrag] = useState(false);
  const [firstFrameSent, setFirstFrameSent] = useState(false);
  /** Both targets address a viewport, never a document. */
  const focusTarget = useRef<TabId | null>(null);
  const jumpTarget = useRef<{ id: TabId; line: number } | null>(null);
  const pendingReaderJump = useRef<{ tabId: TabId; docId: DocId; line: number } | null>(null);
  const inventoryTimer = useRef<number | undefined>(undefined);
  const inventoryGeneration = useRef(0);
  /** Newest metadata moment per document, so a slow inventory cannot undo a fresh summary. */
  const latestMeta = useRef(new Map<DocId, number>());
  const metaClock = useRef(0);
  const alive = useRef(true);

  const metadata = useCallback((summary: DocumentSummary) => {
    latestMeta.current.set(summary.id, ++metaClock.current);
    setDocuments(previous => new Map(previous).set(summary.id, summary));
  }, []);

  const refreshInventory = useCallback(() => {
    clearTimeout(inventoryTimer.current);
    const generation = ++inventoryGeneration.current;
    inventoryTimer.current = window.setTimeout(() => {
      const start = metaClock.current;
      void Promise.all([ipc.listWindows(), ipc.listDocuments()]).then(([allWindows, docs]) => {
        if (generation !== inventoryGeneration.current) return;
        setWindows(allWindows);
        setDocuments(previous => {
          const result = new Map(docs.map(doc => [doc.id, doc]));
          for (const [id, version] of latestMeta.current) {
            if (version <= start) continue;
            const current = previous.get(id);
            if (current) result.set(id, current);
            else result.delete(id);
          }
          return result;
        });
      }).catch(report);
    }, 40);
  }, [report]);

  /** A viewport is focused as soon as it becomes the visible one, not while it is still loading. */
  const focus = useCallback((tabId: TabId) => {
    if (pool.current!.active?.tabId === tabId) pool.current!.focus(tabId);
    else focusTarget.current = tabId;
  }, []);

  const receiveLayout = useCallback((snapshot: WindowSession, documentData?: DocumentData) => {
    const changed = windowState.current?.active_tab !== snapshot.active_tab;
    windowState.current = snapshot;
    pool.current!.setLayout(snapshot, documentData);
    setLayout(snapshot);

    if (snapshot.active_doc === null) setFind(null);
    else if (changed && document.hasFocus()) void ipc.recordRecent(snapshot.active_doc).catch(report);
  }, [report, setFind]);

  /**
   * Honour a jump in the reading view, where scrolling the editor would be invisible.
   *
   * Returns `false` when the reader is not the surface on screen, so the caller keeps its normal
   * editor behaviour. The caret is parked on the line without focus or scrolling: it is the
   * bookmark the reader returns to, and moving it must not drag the typewriter or the page.
   */
  const jumpInReader = useCallback((mounted: TabPool, tabId: TabId, line: number, smooth = true) => {
    const docId = mounted.docIdOf(tabId);
    if (!readingRef.current || mounted.activeTabId !== tabId || docId === null) return false;
    if (!isReaderRenderedFor(docId)) return false;
    if (!jumpReaderToLine(line, smooth, docId)) {
      placeCaret(mounted, tabId, line);
      return true;
    }
    placeCaret(mounted, tabId, line);
    return true;
  }, [readingRef]);

  /** Honour a jump immediately, or defer it while `<MarkdownReader>` mounts/paints its page. */
  const applyOrQueueJump = useCallback((mounted: TabPool, tabId: TabId, line: number) => {
    const docId = mounted.docIdOf(tabId);
    if (readingRef.current && docId !== null && mounted.getFormat(docId) === "md") {
      if (jumpInReader(mounted, tabId, line)) {
        pendingReaderJump.current = null;
        return;
      }
      pendingReaderJump.current = { tabId, docId, line };
      return;
    }
    pendingReaderJump.current = null;
    moveToLine(mounted, tabId, line);
  }, [jumpInReader, readingRef]);

  /**
   * A jump or a focus is remembered until its viewport is actually on screen.
   *
   * The pool reports a structural change every time the visible viewport moves, which is exactly
   * when a queued target can be honoured — the caret can only be placed in a document that is
   * currently mounted.
   */
  const resolveTargets = useCallback((mounted: TabPool) => {
    const jump = jumpTarget.current;
    if (jump && mounted.active?.tabId === jump.id) {
      jumpTarget.current = null;
      focusTarget.current = null;
      pendingReaderJump.current = null;
      requestAnimationFrame(() => {
        if (!alive.current || mounted.activeTabId !== jump.id) return;
        applyOrQueueJump(mounted, jump.id, jump.line);
      });
    } else if (pendingReaderJump.current && mounted.activeTabId !== pendingReaderJump.current.tabId) {
      pendingReaderJump.current = null;
    }
    if (focusTarget.current !== null && mounted.active?.tabId === focusTarget.current) {
      const id = focusTarget.current;
      focusTarget.current = null;
      requestAnimationFrame(() => { if (alive.current) mounted.focus(id); });
    }
  }, [applyOrQueueJump]);

  useEffect(() => {
    alive.current = true;
    let bootstrapping = true;
    const events: (() => void)[] = [];
    const afterBootstrap = (apply: () => void) => {
      if (bootstrapping) events.push(apply);
      else apply();
    };
    const mounted = new TabPool(host.current!, currentPrefs.current, metadata, report);
    pool.current = mounted;
    setEditor(mounted);
    // Subscribing to the meta slice is what re-renders the shell, so the pool no longer needs a
    // window-wide "redraw" counter of its own.
    const unsubscribe = mounted.subscribeMeta(() => resolveTargets(mounted));
    const listening = [
      listen("window-session-changed", next => afterBootstrap(() => receiveLayout(next))),
      listen("windows-changed", () => afterBootstrap(refreshInventory)),
      listen("doc-patched", patch => afterBootstrap(() => mounted.patched(patch))),
      listen("doc-reloaded", patch => afterBootstrap(() => mounted.reloaded(patch))),
      listen("doc-external-conflict", conflict => afterBootstrap(() => mounted.externalConflict(conflict))),
      listen("doc-external-cleared", id => afterBootstrap(() => mounted.clearConflict(id))),
      listen("doc-jump", ({ doc_id, line }) => afterBootstrap(() => {
        const tabId = mounted.tabIdForDoc(doc_id);
        if (tabId === null) return;
        if (line === null) {
          if (mounted.activeTabId === tabId) mounted.focus(tabId);
          else focusTarget.current = tabId;
          return;
        }
        pendingReaderJump.current = null;
        jumpTarget.current = { id: tabId, line };
        if (mounted.activeTabId === tabId) {
          jumpTarget.current = null;
          requestAnimationFrame(() => {
            if (!alive.current || mounted.activeTabId !== tabId) return;
            applyOrQueueJump(mounted, tabId, line);
          });
        }
      })),
      listen("doc-meta-changed", doc => afterBootstrap(() => mounted.updateMetadata(doc))),
      listen("document-deleted", id => afterBootstrap(() => {
        mounted.discardDeleted(id);
        latestMeta.current.set(id, ++metaClock.current);
        setDocuments(previous => {
          const next = new Map(previous);
          next.delete(id);
          return next;
        });
      })),
      listen("prefs-changed", pref => afterBootstrap(() => syncPref(pref))),
      listen("tab-merge-preview", ({ active }) => setMergePreview(active)),
      listen("window-flush-request", request => afterBootstrap(() => { void mounted.prepareExit(request).catch(report); })),
      listen("window-flush-finished", id => mounted.finishExit(id)),
      listen("window-action-error", message => report(message)),
      desktop.onDragDropEvent(({ payload }) => {
        if (payload.type === "enter" || payload.type === "over") setExternalDrag(true);
        if (payload.type === "leave" || payload.type === "drop") setExternalDrag(false);
        if (payload.type === "drop") void dropPaths.current(payload.paths).catch(report);
      }),
    ];
    void (async () => {
      await Promise.all(listening);
      if (!alive.current) return;
      events.length = 0;
      const snapshot = await ipc.windowBootstrap();
      if (!alive.current) return;
      receivePrefs(parsePreferences(snapshot.prefs));
      setWindows(snapshot.windows);
      setDocuments(new Map(snapshot.documents.map(doc => [doc.id, doc])));
      windowState.current = snapshot.layout;
      const jumpTab = snapshot.jump
        ? snapshot.layout.tabs.find(tab => tab.doc_id === snapshot.jump!.doc_id)?.tab_id ?? null
        : null;
      if (jumpTab !== null && snapshot.jump?.line === null) focusTarget.current = jumpTab;
      else if (jumpTab !== null && snapshot.jump && snapshot.jump.line !== null) jumpTarget.current = { id: jumpTab, line: snapshot.jump.line };
      mounted.setLayout(snapshot.layout, snapshot.active_document);
      for (const conflict of snapshot.conflicts) mounted.externalConflict(conflict);
      setLayout(snapshot.layout);
      setCapabilities(snapshot.capabilities);
      bootstrapping = false;
      for (const apply of events.splice(0)) apply();
    })().catch(error => { if (alive.current) report(error); });
    const visit = () => {
      const id = windowState.current?.active_doc;
      if (id != null) void ipc.recordRecent(id).catch(report);
    };
    const onReaderRendered = () => {
      const pending = pendingReaderJump.current;
      if (!pending || !alive.current) return;
      if (mounted.activeTabId !== pending.tabId || mounted.activeDocId !== pending.docId) return;
      if (!readingRef.current) {
        pendingReaderJump.current = null;
        moveToLine(mounted, pending.tabId, pending.line);
        return;
      }
      if (jumpInReader(mounted, pending.tabId, pending.line, false)) {
        pendingReaderJump.current = null;
      }
    };
    window.addEventListener("focus", visit);
    window.addEventListener(READER_RENDERED_EVENT, onReaderRendered);
    return () => {
      alive.current = false;
      unsubscribe();
      for (const listeningPromise of listening) void listeningPromise.then(unlisten => unlisten(), () => {});
      window.removeEventListener("focus", visit);
      window.removeEventListener(READER_RENDERED_EVENT, onReaderRendered);
      clearTimeout(inventoryTimer.current);
      inventoryGeneration.current++;
      mounted.dispose();
      pool.current = null;
      setEditor(null);
    };
  }, [applyOrQueueJump, currentPrefs, dropPaths, host, jumpInReader, metadata, readingRef, receiveLayout, receivePrefs, refreshInventory, report, resolveTargets, syncPref]);

  useEffect(() => {
    if (overlays.reading) return;
    const pending = pendingReaderJump.current;
    const mounted = pool.current;
    if (!pending || !mounted) return;
    pendingReaderJump.current = null;
    if (mounted.activeTabId === pending.tabId) {
      requestAnimationFrame(() => {
        if (alive.current && mounted.activeTabId === pending.tabId && !readingRef.current) {
          moveToLine(mounted, pending.tabId, pending.line);
        }
      });
    }
  }, [overlays.reading, pool, readingRef]);

  // The host paints the first frame as soon as a body is mounted. Nothing is written to the
  // registry here: file associations belong to the user, and only the dialog may change them.
  const bodyMounted = layout !== null && editor?.activeTabId === layout.active_tab;
  useLayoutEffect(() => {
    if (!bodyMounted || firstFrameSent) return;
    const frame = window.setTimeout(() => {
      setFirstFrameSent(true);
      void ipc.windowFirstFrame().catch(report);
    }, 0);
    return () => clearTimeout(frame);
  }, [bodyMounted, firstFrameSent, report]);

  return {
    /** The live pool: safe to read from any handler, even before the next render. */
    pool,
    /** The same pool as state, for `useSyncExternalStore` in render code. */
    editor,
    layout, windows, documents, capabilities, mergePreview, externalDrag,
    windowState, focusTarget, jumpTarget,
    receiveLayout, refreshInventory, focus, metadata,
  };
}

export type WindowSessionState = ReturnType<typeof useWindowSession>;
