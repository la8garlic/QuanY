/**
 * The editor coordinator: one native `EditorView`, composed from cohesive collaborators.
 *
 * It owns the EditorView and its update pump, and composes the rendered-viewport cache, the
 * lazy Markdown engine, the conflict store, the review tracker and the sync protocol. Every
 * React-facing fact has its own subscription, so a remote patch never re-renders the tab strip.
 */
import { isolateHistory } from "@codemirror/commands";
import { Text, Transaction, type ChangeSet, type StateEffect, type TransactionSpec } from "@codemirror/state";
import { EditorView, type ViewUpdate } from "@codemirror/view";
import { recordDailyDelta } from "../components/status-bar";
import { snapshotDiff } from "../diff";
import { documentExtension, type DocumentExtension } from "../formats";
import { t } from "../i18n";
import {
  desktop, ipc, type DocId, type DocPatched, type DocReloaded, type DocumentData, type DocumentSummary, type ExternalConflict,
  type FlushRequest, type Place, type TabId, type WindowSession,
} from "../ipc";
import type { Preferences } from "../preferences";
import { chordKey } from "../shortcut-chords";
import { manuscriptStats } from "../statistics";
import { cleanPastedText } from "../text-tools";
import { clearFindHighlightEffect, remoteSync, setFindScope, writingConfiguration, writingState } from "../writing";
import { ConflictStore } from "./conflict-store";
import { detectLinkTargetAt, findAnchorLine, type LinkTarget } from "./context-detect";
import { EditorPump } from "./editor-pump";
import { MarkdownHost } from "./markdown-host";
import { moveToLine } from "./reveal";
import { RemoteReviewTracker, type RemoteChangesSummary } from "./remote-review";
import { emptyPlace, noMarkdown, type EditorPort, type Remote, type RemoteMeta, type TabSession } from "./session";
import { SessionCache } from "./session-cache";
import { DocumentSyncController } from "./sync-controller";
import { applyConfiguration, captureViewport, createSession, dispatchEffects, emptyState, preferenceDelta, restoreViewport, tabForDoc, tabLine } from "./viewport";

export class TabPool implements EditorPort {
  readonly view: EditorView;
  prefs: Preferences;
  private readonly summaries = new Map<DocId, DocumentSummary>();
  private readonly draftFormats = new Map<DocId, DocumentExtension>();
  private readonly metaListeners = new Set<() => void>();
  private readonly statsListeners = new Set<() => void>();
  private readonly bodyListeners = new Set<() => void>();
  private readonly cursorListeners = new Set<() => void>();
  private readonly updates = EditorView.updateListener.of(update => this.pump.onUpdate(update));
  private readonly conflicts: ConflictStore;
  private readonly review: RemoteReviewTracker;
  private readonly sync: DocumentSyncController;
  private readonly cache: SessionCache;
  private readonly markdown: MarkdownHost;
  private readonly pump: EditorPump;
  private metaRevision = 0;
  private restoringScroll = false;
  private scrollRestoreToken = 0;
  private statsState: EditorView["state"] | null = null;
  private stats: ReturnType<typeof manuscriptStats> | null = null;
  private windowLayout: WindowSession | null = null;
  private visible: TabSession | null = null;
  private activation = 0;
  private bookmarkTimer: number | undefined;
  private dead = false;

  constructor(
    parent: HTMLElement,
    prefs: Preferences,
    private readonly metadata: (summary: DocumentSummary) => void,
    private readonly onError: (error: unknown, docId: DocId | null) => void,
    /**
     * A comparison window mirrors a document it may never write: the host reserves staging,
     * publishing and bookmarking to main editors. `passive` switches those three off so the
     * window follows patches and reloads without ever calling a command it is not allowed to.
     */
    private readonly passive = false,
  ) {
    this.prefs = prefs;
    this.conflicts = new ConflictStore();
    this.review = new RemoteReviewTracker(this);
    this.sync = new DocumentSyncController(this);
    this.view = new EditorView({ parent, state: emptyState(this.prefs, this.updates) });
    this.cache = new SessionCache({
      layout: () => this.windowLayout,
      visible: () => this.visible,
      dead: () => this.dead,
      build: (tabId, data, readOnly) => createSession(this.prefs, this.updates, tabId, data, readOnly, this.formatOf(data.summary)),
      // Review state first: `sync.attach` may apply a queued remote patch straight away, and the
      // tracker silently drops a change recorded for a viewport it has no state for yet.
      attach: (session, data, remote) => { this.review.attach(session.tabId); this.sync.attach(session, data, remote); },
      loaded: async (session, data) => {
        this.updateMetadata(data.summary);
        this.refreshMarkdown(session);
        await this.sync.queue(session, () => this.sync.reconcile(session));
        if (!this.passive && session.summary.pending && session.summary.path) this.sync.schedule(session);
      },
      evict: async session => {
        this.sync.cancelSchedule(session);
        this.review.stopTimers(session.tabId);
        if (!this.passive) await this.sync.flush(session).catch(error => this.onError(error, session.docId));
      },
      forget: tabId => this.forget(tabId),
      pending: tabId => this.sync.hasPending(tabId),
      docIdOf: tabId => this.docIdOf(tabId),
    });
    this.markdown = new MarkdownHost({
      view: this.view,
      format: docId => this.getFormat(docId),
      editMode: () => this.prefs.md_edit_mode,
      configure: session => this.configure(session),
      alive: session => this.exists(session),
      writable: session => this.writable(session),
      canPaste: session => !this.dead && this.visible === session && !this.view.state.readOnly && this.writable(session),
      report: (error, docId) => this.onError(error, docId),
    });
    this.pump = new EditorPump({
      visible: () => this.visible,
      restoring: () => this.isRestoring(),
      capture: session => this.captureViewport(session),
      bookmark: session => this.scheduleBookmark(session),
      localEdit: (session, update) => {
        this.sync.localEdit(session, update);
        if (!this.passive) {
          let delta = 0;
          for (const tr of update.transactions) {
            if (!tr.docChanged || tr.annotation(remoteSync) || tr.isUserEvent("input.restore")) continue;
            delta += manuscriptStats(tr.state).词数 - manuscriptStats(tr.startState).词数;
          }
          if (delta !== 0) recordDailyDelta(delta);
        }
      },
      statsWanted: () => this.notify(this.statsListeners),
      bodyWanted: () => this.notify(this.bodyListeners),
      bodySubscribed: () => this.bodyListeners.size > 0,
      cursorWanted: () => this.notify(this.cursorListeners),
      cursorSubscribed: () => this.cursorListeners.size > 0,
    });
    if (!this.passive) recordDailyDelta(0);
    this.view.scrollDOM.addEventListener("scroll", this.pump.onScroll, { passive: true });
    this.view.contentDOM.addEventListener("paste", this.onPaste, true);
    // Capture phase, so the clean paste claims Ctrl+Shift+V before CodeMirror's own keymap and
    // before the window-level shortcut dispatcher ever see the key.
    this.view.contentDOM.addEventListener("keydown", this.onKeyDown, true);
    // Ctrl+click opens a link where the pointer is; it never moves the caret first.
    this.view.contentDOM.addEventListener("click", this.onLinkClick, true);
  }

  /* -------------------------------------------------------------- editor port */

  shown() { return this.visible; }
  layout() { return this.windowLayout; }
  activeId() { return this.visible?.docId ?? null; }
  sessionOf(tabId: TabId) { return this.cache.get(tabId); }
  sessions() { return this.cache.all(); }
  summaryOf(docId: DocId) { return this.summaries.get(docId); }
  exists(session: TabSession) { return !this.dead && this.cache.get(session.tabId) === session; }
  disposed() { return this.dead; }
  docIdOf(tabId: TabId) { return this.windowLayout?.tabs.find(tab => tab.tab_id === tabId)?.doc_id ?? null; }
  hasConflict(docId: DocId) { return this.conflicts.has(docId); }
  hasHold(docId: DocId) { return this.conflicts.hasHold(docId); }
  addHold(docId: DocId) { this.conflicts.addHold(docId); }
  externalConflict(conflict: ExternalConflict) { this.conflicts.set(conflict); }
  clearConflict(docId: DocId) { this.conflicts.clear(docId); }
  trackRemote(session: TabSession, changes: ChangeSet, doc: Text, meta?: RemoteMeta, docBefore?: Text) {
    this.review.trackRemote(session, changes, doc, meta, docBefore);
  }
  promoteRemoteMeta(session: TabSession, meta: RemoteMeta) {
    this.review.promoteRemoteMeta(session, meta);
  }
  replayMissedRemote(
    session: TabSession,
    patches: readonly { display: ChangeSet; docBefore: Text; meta: RemoteMeta }[],
    tail: ChangeSet,
  ) {
    this.review.replayMissedRemote(session, patches, tail);
  }
  shiftRemote(session: TabSession, update: ViewUpdate) { this.review.shiftRemote(session, update); }
  stopRemoteTimers(session: TabSession) { this.review.stopTimers(session.tabId); }
  isLocked(tabId: TabId) { return this.sync.isLocked(tabId); }
  isFrozenTab(tabId: TabId) { return this.sync.frozenTab(tabId); }
  clearBookmarkTimer() { clearTimeout(this.bookmarkTimer); }
  report(error: unknown, docId: DocId | null) { this.onError(error, docId); }

  private channel(set: Set<() => void>) {
    return (receive: () => void) => {
      set.add(receive);
      return () => { set.delete(receive); };
    };
  }

  readonly subscribeMeta = this.channel(this.metaListeners);
  readonly subscribeStats = this.channel(this.statsListeners);
  readonly subscribeBody = this.channel(this.bodyListeners);
  readonly subscribeCursor = this.channel(this.cursorListeners);
  readonly subscribeConflicts = (receive: () => void) => this.conflicts.subscribe(receive);
  readonly subscribeReview = (receive: () => void) => this.review.subscribe(receive);

  /** A monotonic number that changes exactly when the meta slice does, for `useSyncExternalStore`. */
  getMetaRevision() { return this.metaRevision; }

  /** Structural change: the tab strip, the dirty marker, the active document or its format. */
  structureChanged() {
    this.metaRevision += 1;
    for (const receive of this.metaListeners) receive();
  }

  private notify(set: Set<() => void>) { for (const receive of set) receive(); }

  readonly getStats = () => {
    const state = this.active?.editorState ?? null;
    if (state !== this.statsState) {
      this.statsState = state;
      const stats = state && manuscriptStats(state);
      // The snapshot must keep its identity while nothing visible changed, so every figure the
      // status bar can show has to take part in the comparison.
      if (stats?.字数 !== this.stats?.字数 || stats?.选区 !== this.stats?.选区
        || stats?.词数 !== this.stats?.词数 || stats?.选区词数 !== this.stats?.选区词数) this.stats = stats;
    }
    return this.stats;
  };

  readonly getBody = () => this.active?.editorState.doc ?? null;
  readonly getCursorPos = () => this.active?.editorState.selection.main.head ?? 0;

  /** Document id of the visible viewport, and the stable id of the visible tab. */
  get activeDocId() { return this.visible?.docId ?? null; }
  get activeTabId() { return this.visible?.tabId ?? null; }
  get active() { return this.visible?.tabId === this.windowLayout?.active_tab ? this.visible : null; }
  get frozen() { return this.sync.frozen; }

  conflict(id: DocId) { return this.conflicts.getConflict(id); }
  showConflict(id: DocId) { this.conflicts.show(id); }
  dismissConflict(id: DocId) { this.conflicts.dismiss(id); }
  dirty(tabId: TabId) { return this.sync.dirty(tabId); }
  isTabEditable(tabId: TabId) {
    const session = this.visible;
    return !this.dead && session?.tabId === tabId && this.exists(session) && !this.locked(session) && !this.view.state.readOnly;
  }

  bodyFor(docId: DocId) {
    for (const session of this.cache.all()) if (session.docId === docId) return session.editorState.doc;
    return undefined;
  }


  getFormat(id: DocId): DocumentExtension {
    const summary = this.summaries.get(id);
    return summary ? this.formatOf(summary) : "txt";
  }

  /** The format a summary reads as, including the draft override that has no file to look at. */
  private formatOf(summary: DocumentSummary): DocumentExtension {
    return summary.is_draft ? this.draftFormats.get(summary.id) ?? "txt" : documentExtension(summary.path ?? null);
  }

  draftFormat(id: DocId) { return this.draftFormats.get(id); }

  toggleDraftFormat(docId: DocId) {
    const summary = this.summaries.get(docId);
    if (!summary?.is_draft) return;
    this.draftFormats.set(docId, this.getFormat(docId) === "md" ? "txt" : "md");
    for (const session of this.cache.all()) {
      if (session.docId === docId) this.refreshMarkdown(session);
    }
    this.structureChanged();
  }

  focus(tabId: TabId) {
    if (this.activeTabId === tabId) this.view.focus();
  }

  /* ------------------------------------------------------- remote review facade */

  getRemoteChanges(tabId: TabId): RemoteChangesSummary | null { return this.review.getSummary(tabId); }
  jumpRemoteChange(tabId: TabId, step: 1 | -1) { this.review.jump(tabId, step); }
  clearRemoteChanges(tabId: TabId) { this.review.clear(tabId); }

  /** Accept the hunk the pill is pointing at: the agent text stays, its review mark goes. */
  acceptCurrentRemoteChange(tabId: TabId): boolean { return this.review.acceptCurrentHunk(tabId); }

  /** Revert only the hunk the pill is pointing at, leaving every other change untouched. */
  revertCurrentRemoteChange(tabId: TabId): Promise<boolean> {
    return Promise.resolve(this.review.revertCurrentHunk(tabId));
  }

  /** One-click revert of an agent rewrite, staged like anything the reader typed. */
  revertRemoteChanges(tabId: TabId): Promise<boolean> {
    return this.review.revert(tabId, (session, seq) =>
      this.sync.queue(session, () => ipc.readRevision(session.docId, seq)));
  }

  /**
   * Announce a rewrite an external tool made to this viewport's own text.
   *
   * The edit itself is already in the document as an ordinary local change; this only puts it
   * through the same review surface an agent patch gets, so the reader sees the warm amber marks
   * and the pill that can compare, revert and step through them.
   */
  trackToolChange(tabId: TabId, changes: ChangeSet, source: string, snapshotSeq: number | null, docBefore?: Text) {
    const session = this.sessionOf(tabId);
    if (!session || changes.empty) return;
    this.review.trackRemote(session, changes, this.view.state.doc, { origin: "agent", source, snapshotSeq }, docBefore);
  }

  /* ------------------------------------------------------------ sync facade */

  save(tabId: TabId, destination: string | null = null, publish = true, automatic = false) {
    return this.sync.save(tabId, destination, publish, automatic);
  }
  saveDoc(docId: DocId, destination: string | null = null, publish = true, automatic = false) {
    return this.sync.saveDoc(docId, destination, publish, automatic);
  }
  resolveConflict(docId: DocId, overwrite: boolean) { return this.sync.resolveConflict(docId, overwrite); }
  withLockedTab<T>(tabId: TabId, action: () => Promise<T>) { return this.sync.withLockedTab(tabId, action); }
  withLockedDoc<T>(docId: DocId, action: () => Promise<T>) { return this.sync.withLockedDoc(docId, action); }
  prepareExit(request: FlushRequest) { return this.sync.prepareExit(request); }
  finishExit(requestId: number) { this.sync.finishExit(requestId); }

  /** Stage and publish any dirty open sessions so folder-wide replacements read current text. */
  async flushAllDirty(): Promise<void> {
    if (this.passive) return;
    for (const session of this.cache.all()) {
      if (this.sync.hasPending(session.tabId) || (session.summary.pending && session.summary.path)) {
        await this.sync.flush(session);
      }
    }
  }

  /* ------------------------------------------------------------ session cache */

  /** Line shown as the faint locator next to a multi-view tab. */
  getTabLine(tabId: TabId): number | null { return tabLine(this, tabId); }

  /** The visible viewport of a document, or the first one that has it open. */
  tabIdForDoc(docId: DocId): TabId | null { return tabForDoc(this, docId); }

  /**
   * The live reading position of a viewport, falling back to the last one the host stored.
   * "Open a synced copy" uses this so the new window lands where the caret really is, not
   * where it was at the last bookmark.
   */
  placeFor(tabId: TabId): Place | null {
    const session = this.cache.get(tabId);
    if (session) return this.place(session);
    return this.windowLayout?.tabs.find(tab => tab.tab_id === tabId)?.place ?? null;
  }

  private isRestoring() {
    return this.restoringScroll || Boolean(this.view.scrollDOM.dataset.printHeight);
  }

  private captureViewport(session: TabSession) {
    if (this.visible !== session || this.isRestoring()) return;
    captureViewport(this.view, session);
  }

  place(session: TabSession): Place {
    if (this.visible === session && !this.isRestoring()) this.captureViewport(session);
    const { anchor, head } = session.editorState.selection.main;
    return { cursor_start: anchor, cursor_end: head, scroll_top: session.scrollTop, scroll_pos: session.scrollPos };
  }

  /* ---------------------------------------------------------- markdown engine */

  /** Reconcile the Markdown extension of one viewport after metadata changed. */
  private refreshMarkdown(session: TabSession) { this.markdown.refresh(session); }

  /**
   * True when the reader may write beside this viewport's document right now.
   *
   * A scratch draft counts: its pasted screenshots are stored in the host's per-document sandbox
   * and moved next to the file the moment it is named.
   */
  private writable(session: TabSession) {
    return !session.readOnly && !this.isFrozenTab(session.tabId)
      && !this.sync.isLocked(session.tabId);
  }

  /** A pasted screenshot becomes `![](…)` beside a writable `.md`; a draft keeps it in its sandbox. */
  private readonly onPaste = (event: ClipboardEvent) => {
    const session = this.visible;
    if (!session || this.getFormat(session.docId) !== "md") return;
    this.markdown.paste(event, session);
  };

  /**
   * Ctrl+click follows the link under the pointer, in a `.md` viewport only.
   *
   * The three destinations are the three things a reader means: a browser for an address, a
   * scroll for an in-page `#heading`, and another QuanY tab for a relative document — never a
   * blank external window. A plain-text manuscript has no link syntax, so it is left alone.
   */
  private readonly onLinkClick = (event: MouseEvent) => {
    if (!event.ctrlKey || event.button !== 0) return;
    const session = this.visible;
    if (!session || this.getFormat(session.docId) !== "md") return;
    const pos = this.view.posAtCoords({ x: event.clientX, y: event.clientY });
    if (pos === null) return;
    const target = detectLinkTargetAt(this.view.state, pos, "md");
    if (!target) return;
    event.preventDefault();
    event.stopPropagation();
    this.openLinkTarget(target, session.docId);
  };

  /** Follow one classified link. */
  openLinkTarget(target: LinkTarget, docId: DocId) {
    if (target.kind === "external") {
      void ipc.openExternalUrl(target.url).catch(error => this.onError(error, docId));
      return;
    }
    if (target.kind === "anchor") {
      this.jumpToHeading(target.heading);
      return;
    }
    void (async () => {
      const opened = await ipc.openRelativeDocument(docId, target.path);
      if (!target.anchor) return;
      const body = this.bodyFor(opened)?.toString() ?? (await ipc.readDocument(opened)).body;
      const line = findAnchorLine(body, target.anchor);
      if (line === null) return;
      await ipc.jumpWindowLine(desktop.label, opened, line);
    })().catch(error => this.onError(error, docId));
  }

  /** Scroll this viewport to the heading an `#anchor` names and flash the line. */
  private jumpToHeading(heading: string) {
    const tabId = this.visible?.tabId;
    if (tabId === undefined) return;
    const line = findAnchorLine(this.view.state.doc.toString(), heading);
    if (line === null) {
      this.onError(new Error(t("本文没有该标题。", "This document has no such heading.")), this.visible?.docId ?? null);
      return;
    }
    moveToLine(this, tabId, line);
  }

  /**
   * Ctrl+Shift+V pastes without the source's formatting noise.
   *
   * The clipboard is read and cleaned asynchronously, so the key is claimed synchronously and
   * the insert lands as one transaction — which is also what makes a single Ctrl+Z take it back.
   * The key is read through `chordKey` so a non-Latin layout (which changes `key` but not `code`)
   * and a synthetic event (which has no `code` at all) both still paste as plain text.
   */
  private readonly onKeyDown = (event: KeyboardEvent) => {
    if (!event.ctrlKey || !event.shiftKey || event.altKey || event.metaKey) return;
    if (chordKey(event) !== "V") return;
    const view = this.view;
    const session = this.visible;
    if (!session || view.state.readOnly) return;
    const docId = session.docId;
    event.preventDefault();
    event.stopPropagation();
    void navigator.clipboard.readText().then(raw => {
      if (this.dead || this.visible !== session || session.docId !== docId || !this.exists(session) || this.locked(session) || view.state.readOnly) return;
      const text = cleanPastedText(raw);
      if (!text) return;
      const { from, to } = view.state.selection.main;
      view.dispatch({ changes: { from, to, insert: text }, userEvent: "input.paste" });
    }).catch(error => { if (!this.dead) this.onError(error, docId); });
  };

  configure(session: TabSession, relabel = false) {
    applyConfiguration(this.view, this.visible === session, this.prefs, session, this.locked(session), relabel, this.getFormat(session.docId));
  }

  /** A viewport is locked while it is read-only, frozen, or hidden behind another active tab. */
  private locked(session: TabSession) {
    return session.readOnly || this.isFrozenTab(session.tabId) || this.sync.isLocked(session.tabId)
      || (this.visible === session && this.windowLayout?.active_tab !== session.tabId);
  }

  dispatchEffects(session: TabSession, effects: readonly StateEffect<unknown>[]) {
    dispatchEffects(this.view, this.visible === session, session, effects);
  }

  setPreferences(prefs: Preferences) {
    const delta = preferenceDelta(this.prefs, prefs);
    // The Markdown extension itself depends on the editing mode, so it is rebuilt as well.
    const modeChanged = this.prefs.md_edit_mode !== prefs.md_edit_mode;
    this.prefs = prefs;
    for (const session of this.cache.all()) {
      this.configure(session, delta.relabel);
      if (modeChanged) this.refreshMarkdown(session);
      if (delta.delay) this.sync.reschedule(session);
    }
    if (delta.layout || delta.relabel || modeChanged) this.view.requestMeasure();
  }

  /* ------------------------------------------------------------------ layout */

  setLayout(layout: WindowSession, data?: DocumentData | null) {
    this.windowLayout = layout;
    const tabs = new Map(layout.tabs.map(tab => [tab.tab_id, tab]));
    const openDocs = new Set(layout.tabs.map(tab => tab.doc_id));
    for (const id of [...this.conflicts.ids()]) {
      if (!openDocs.has(id)) this.clearConflict(id);
    }
    if (data) {
      const tab = layout.tabs.find(entry => entry.tab_id === layout.active_tab);
      if (tab && tab.doc_id === data.summary.id) {
        const place = { ...data, place: tab.place };
        const session = createSession(this.prefs, this.updates, tab.tab_id, place, tab.read_only, this.formatOf(data.summary));
        this.cache.push(session);
        this.summaries.set(session.docId, session.summary);
        this.review.attach(session.tabId);
        this.sync.attach(session, place, []);
        this.refreshMarkdown(session);
        if (!this.passive && session.summary.pending && session.summary.path) this.sync.schedule(session);
      }
    }
    let metaChanged = false;
    for (const [tabId, session] of this.cache.entries()) {
      const tab = tabs.get(tabId);
      if (!tab || tab.doc_id !== session.docId) {
        this.sync.cancelSchedule(session);
        this.review.stopTimers(tabId);
        if (this.sync.hasPending(tabId)) {
          this.onError(new Error(t("标签关闭时还有编辑尚未暂存。", "A tab closed before its last edit could be saved.")), session.docId);
        }
        this.forget(tabId);
      } else {
        if (session.readOnly !== tab.read_only) metaChanged = true;
        session.readOnly = tab.read_only;
        this.configure(session);
      }
    }
    if (metaChanged) this.structureChanged();
    const generation = ++this.activation;
    const id = layout.active_tab;
    if (id === this.visible?.tabId) return;
    if (id === null) {
      this.show(null);
      return;
    }
    const cached = this.cache.get(id);
    if (cached) this.show(cached);
    else {
      this.show(null);
      void this.cache.load(id).then(session => {
        if (generation === this.activation && !this.dead) this.show(session);
      }).catch(error => this.onError(error, null));
    }
  }

  private forget(tabId: TabId) {
    this.cache.remove(tabId);
    this.sync.detach(tabId);
    this.review.detach(tabId);
  }

  private show(session: TabSession | null) {
    if (session === this.visible) return;
    if (this.visible) {
      const previous = this.visible;
      this.captureViewport(previous);
      clearTimeout(this.bookmarkTimer);
      this.review.stopTimers(previous.tabId);
      if (!this.passive && this.windowLayout?.tabs.some(tab => tab.tab_id === previous.tabId)) {
        void this.sync.queue(previous, () => ipc.bookmarkTab(previous.tabId, this.place(previous)))
          .catch(error => this.onError(error, previous.docId));
      }
      // Switching between two viewports of the same document must never reveal stale text, so
      // the outgoing viewport stages before the incoming one paints.
      if (!this.passive && session && session.docId === previous.docId && this.sync.hasPending(previous.tabId)) {
        void this.sync.stageOnly(previous).catch(error => this.onError(error, previous.docId));
      }
      this.dispatchEffects(previous, [clearFindHighlightEffect(), setFindScope.of(null)]);
    }
    this.visible = null;
    const token = ++this.scrollRestoreToken;
    if (!session) {
      this.restoringScroll = false;
      this.view.setState(emptyState(this.prefs, this.updates));
    } else {
      this.restoringScroll = true;
      this.configure(session);
      session.lastUsedAt = performance.now();
      this.visible = session;
      this.view.setState(session.editorState);
      restoreViewport(this.view, session);
      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          if (this.scrollRestoreToken !== token || this.visible !== session || this.dead) return;
          const prevLine = session.viewLine;
          this.restoringScroll = false;
          this.captureViewport(session);
          this.review.syncVisibility(session);
          this.pump.settled(session, prevLine);
        });
      });
    }
    this.activeChanged();
  }

  private activeChanged() {
    this.pump.reset();
    this.structureChanged();
    this.notify(this.statsListeners);
    this.notify(this.bodyListeners);
    this.notify(this.cursorListeners);
  }

  private scheduleBookmark(session: TabSession) {
    if (this.passive || this.isFrozenTab(session.tabId)) return;
    clearTimeout(this.bookmarkTimer);
    this.bookmarkTimer = window.setTimeout(() => {
      if (this.visible !== session || this.isFrozenTab(session.tabId)) return;
      void this.sync.queue(session, () => ipc.bookmarkTab(session.tabId, this.place(session)))
        .catch(error => this.onError(error, session.docId));
    }, 500);
  }

  /* ----------------------------------------------------------------- metadata */

  updateMetadata(summary: DocumentSummary) {
    const oldFormat = this.getFormat(summary.id);
    this.summaries.set(summary.id, summary);
    if (!summary.is_draft) this.draftFormats.delete(summary.id);
    // Every viewport of the document shares the metadata, so all of them are refreshed.
    for (const session of this.cache.all()) {
      if (session.docId !== summary.id) continue;
      const wasDraft = session.summary.is_draft;
      session.summary = summary;
      if (wasDraft !== summary.is_draft || oldFormat !== this.getFormat(summary.id)) this.refreshMarkdown(session);
    }
    this.metadata(summary);
  }

  discardDeleted(docId: DocId) {
    this.clearConflict(docId);
    for (const [tabId, session] of this.cache.entries()) {
      if (session.docId !== docId) continue;
      this.sync.cancelSchedule(session);
      this.review.stopTimers(tabId);
      this.forget(tabId);
    }
    this.summaries.delete(docId);
    this.draftFormats.delete(docId);
    if (this.visible?.docId === docId) {
      clearTimeout(this.bookmarkTimer);
      this.visible = null;
      this.view.setState(emptyState(this.prefs, this.updates));
      this.activeChanged();
    }
  }

  patched(record: DocPatched) {
    for (const session of this.cache.all()) {
      if (session.docId !== record.doc_id || session.tabId === record.source_tab_id) continue;
      this.sync.enqueue(session, { kind: "patch", record });
    }
    this.cache.pendingLoads(record.doc_id, record.source_tab_id, { kind: "patch", record });
  }

  reloaded(record: DocReloaded) {
    for (const session of this.cache.all()) {
      if (session.docId === record.doc_id) this.sync.enqueue(session, { kind: "reload", record });
    }
    this.cache.pendingLoads(record.doc_id, null, { kind: "reload", record });
  }

  dispose() {
    this.dead = true;
    clearTimeout(this.bookmarkTimer);
    this.pump.dispose();
    for (const session of this.cache.all()) {
      this.sync.cancelSchedule(session);
      this.review.stopTimers(session.tabId);
    }
    this.view.scrollDOM.removeEventListener("scroll", this.pump.onScroll);
    this.view.contentDOM.removeEventListener("paste", this.onPaste, true);
    this.view.contentDOM.removeEventListener("keydown", this.onKeyDown, true);
    this.view.contentDOM.removeEventListener("click", this.onLinkClick, true);
    this.view.destroy();
  }
}
