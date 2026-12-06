
import { isolateHistory } from "@codemirror/commands";
import { ChangeSet, EditorState, Text, Transaction, type Extension, type StateEffect, type TransactionSpec } from "@codemirror/state";
import { EditorView, type ViewUpdate } from "@codemirror/view";
import { errorText, t } from "./i18n";
import { collectChangedHunks, snapshotDiff, type RemoteHunk } from "./diff";
import { documentExtension, type DocumentExtension } from "./formats";
import { ipc, type ChangeOrigin, type DocPatched, type DocReloaded, type DocumentData, type DocumentSummary, type Edit, type ExternalConflict, type FlushRequest, type Place, type WindowSession } from "./ipc";
import type { Preferences } from "./preferences";
import { manuscriptStats } from "./statistics";
import { clearRemotePulse, remoteSync, setRemoteMarks, setRemotePulse, writingConfiguration, writingState, type RemoteTone } from "./writing";

const capacity = 8;
const maxCachedChars = 6_000_000;
/** A single viewport never tracks more than this many pending remote hunks. */
const maxRemoteHunks = 64;
/** Two hunks this close to each other are the same place as far as the reader is concerned. */
const hunkMergeDistance = 2;
const pulseDuration = 1700;
/** How long a review pill stays up before it steps out of the reader's way on its own. */
const pillLifetime = 10_000;
/**
 * An agent rewrite is the one change the reader must not miss, so its pill lingers much longer
 * than a plain multi-window sync and stays until they act on it or close it.
 */
const agentPillLifetime = 30_000;
const emptyPlace: Place = { cursor_start: 0, cursor_end: 0, scroll_top: 0, scroll_pos: null };
/** Shared identity so a `.txt` compartment is never reconfigured by accident. */
const noMarkdown: Extension = [];
type Remote = { kind: "patch"; record: DocPatched } | { kind: "reload"; record: DocReloaded };
/** Everything the review pill needs to know about who caused a batch of remote changes. */
type RemoteMeta = { origin: ChangeOrigin; source: string | null; snapshotSeq: number | null };
const localMeta: RemoteMeta = { origin: "viewport", source: null, snapshotSeq: null };
type MarkdownModule = typeof import("./markdown");

/** Older hosts may omit the new fields, so a missing origin still reads as the obvious cause. */
function remoteMeta(remote: Remote): RemoteMeta {
  const { origin, source, snapshot_seq } = remote.record;
  return {
    origin: origin ?? (remote.kind === "reload" ? "disk" : "viewport"),
    source: source ?? null,
    snapshotSeq: snapshot_seq ?? null,
  };
}

interface StageBatch {
  baseVersion: number;
  token: string;
  changes: ChangeSet;
  tail: ChangeSet;
}

/** One viewport onto a document. Several sessions may share a `docId` and differ by `tabId`. */
interface TabSession {
  tabId: number;
  docId: number;
  docVersion: number;
  editorState: EditorState;
  savedBody: Text;
  pendingChanges: ChangeSet;
  sending: StageBatch | null;
  summary: DocumentSummary;
  readOnly: boolean;
  scrollTop: number;
  /** Document offset of the line at the top of the viewport, resilient to CM6 heightMap resets. */
  scrollPos: number | null;
  /** Exact CM6 scroll snapshot for pixel-accurate in-memory tab switches. */
  scrollSnapshot: ReturnType<EditorView["scrollSnapshot"]> | null;
  /** 1-based line shown in the multi-view tab locator: caret line when visible, else top visible line. */
  viewLine: number | null;
  lastUsedAt: number;
  timer: number | undefined;
  work: Promise<void>;
  remote: Remote[];
  /** Remote/agent hunks this viewport has not reviewed yet, in ascending document order. */
  remoteHunks: RemoteHunk[];
  /** Index of the hunk the reader last jumped to, or `-1` before the first jump. */
  remoteCursor: number;
  remotePulseToken: number;
  remotePulseTimer: number | undefined;
  remoteDismissTimer: number | undefined;
  remoteShowPill: boolean;
  /** Who caused the changes this viewport has not reviewed yet. */
  remoteOrigin: ChangeOrigin;
  /** The agent that authored them, when it declared a source. */
  remoteSource: string | null;
  /** Snapshot of the body before the change, when the host kept one. */
  remoteSnapshotSeq: number | null;
  /** The Markdown live preview extension for this document, or `noMarkdown` for `.txt`. */
  markdownExt: Extension;
  markdownAssetId?: number | null;
}

interface LoadingTab { promise: Promise<TabSession>; remote: Remote[] }

/** What the floating review pill needs to know about a viewport's unreviewed remote changes. */
export interface RemoteChangesSummary {
  total: number;
  offscreen: number;
  /** 1-based start line of each hunk, ascending. */
  lines: number[];
  /** Index the reader last jumped to, `-1` while they have not looked at any of them yet. */
  cursor: number;
  showPill: boolean;
  origin: ChangeOrigin;
  source: string | null;
  snapshotSeq: number | null;
}

export interface ActiveBody {
  subscribeBody(receive: () => void): () => void;
  getBody(): Text | null;
  getFormat(id: number): DocumentExtension;
  subscribeCursor(receive: () => void): () => void;
  getCursorPos(): number;
}

function toEdits(changes: ChangeSet) {
  const edits: Edit[] = [];
  changes.iterChanges((from, to, _newFrom, _newTo, inserted) => {
    edits.push({ from, to, insert: inserted.toString() });
  });
  return edits;
}

/** One native EditorView, with independent state, undo history and save queue per viewport. */
export class TabPool implements ActiveBody {
  readonly view: EditorView;
  /** Keyed by `tabId`: two viewports of the same document are two independent sessions. */
  private readonly sessions = new Map<number, TabSession>();
  private readonly summaries = new Map<number, DocumentSummary>();
  private readonly draftFormats = new Map<number, DocumentExtension>();
  private readonly loading = new Map<number, LoadingTab>();
  private readonly locks = new Map<number, number>();
  private readonly updates = EditorView.updateListener.of(update => this.onUpdate(update));
  private readonly statsListeners = new Set<() => void>();
  private readonly bodyListeners = new Set<() => void>();
  private readonly cursorListeners = new Set<() => void>();
  private cursorLine = 0;
  private restoringScroll = false;
  private scrollRestoreToken = 0;
  /** The Markdown engine is loaded on first use; a `.txt`-only session never fetches it. */
  private markdownModule: MarkdownModule | null = null;
  private markdownLoading: Promise<MarkdownModule> | null = null;
  private statsState: EditorState | null = null;
  private stats: ReturnType<typeof manuscriptStats> | null = null;
  private layout: WindowSession | null = null;
  private shown: TabSession | null = null;
  private freezeRequest: { id: number; doc: number | null } | null = null;
  private readonly conflicts = new Map<number, ExternalConflict>();
  private readonly dismissed = new Set<number>();
  private readonly externalHolds = new Set<number>();
  private activation = 0;
  private bookmarkTimer: number | undefined;
  private bodyTimer: number | undefined;
  private cursorTimer: number | undefined;
  private loadTail = Promise.resolve();
  private disposed = false;

  constructor(
    parent: HTMLElement,
    private prefs: Preferences,
    private readonly structureChanged: () => void,
    private readonly metadata: (summary: DocumentSummary) => void,
    private readonly report: (error: unknown, docId: number | null) => void,
  ) {
    this.view = new EditorView({ parent, state: this.emptyState() });
    this.view.scrollDOM.addEventListener("scroll", this.onScroll, { passive: true });
    this.view.contentDOM.addEventListener("paste", this.onPaste, true);
  }

  /** A pasted screenshot is stored beside a linked, writable `.md` and inserted as `![](…)`. */
  private readonly onPaste = (event: ClipboardEvent) => {
    const session = this.shown;
    if (!session || !this.markdownModule || this.getFormat(session.docId) !== "md") return;
    if (!event.clipboardData?.items.length) return;
    const canWrite = !session.readOnly && !this.frozenTab(session.tabId)
      && !this.locks.has(session.tabId) && session.summary.path !== null;
    void this.markdownModule.pasteClipboardImage(this.view, event, session.docId, canWrite,
      error => this.report(error, session.docId));
  };

  /** Document id of the visible viewport, for document-level chrome. */
  get activeId() { return this.shown?.docId ?? null; }
  /** Stable viewport id of the visible tab. */
  get activeTabId() { return this.shown?.tabId ?? null; }
  get active() { return this.shown?.tabId === this.layout?.active_tab ? this.shown : null; }
  get frozen() { return this.freezeRequest?.doc === null; }

  private frozenTab(tabId: number) {
    const session = this.sessions.get(tabId);
    return this.frozen || (session !== undefined && this.freezeRequest?.doc === session.docId);
  }

  conflict(id: number) {
    return this.dismissed.has(id) ? undefined : this.conflicts.get(id);
  }

  externalConflict(conflict: ExternalConflict) {
    const previous = this.conflicts.get(conflict.doc_id);
    this.conflicts.set(conflict.doc_id, conflict);
    if (previous?.path !== conflict.path || previous.disk_modified !== conflict.disk_modified
      || previous.missing !== conflict.missing) this.dismissed.delete(conflict.doc_id);
    this.structureChanged();
  }

  showConflict(id: number) {
    if (this.dismissed.delete(id)) this.structureChanged();
  }

  dismissConflict(id: number) {
    this.dismissed.add(id);
    this.structureChanged();
  }

  clearConflict(id: number) {
    this.externalHolds.delete(id);
    this.dismissed.delete(id);
    if (this.conflicts.delete(id)) this.structureChanged();
  }

  readonly subscribeStats = (receive: () => void) => {
    this.statsListeners.add(receive);
    return () => { this.statsListeners.delete(receive); };
  };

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

  readonly subscribeBody = (receive: () => void) => {
    this.bodyListeners.add(receive);
    return () => { this.bodyListeners.delete(receive); };
  };

  readonly getBody = () => this.active?.editorState.doc ?? null;

  bodyFor(docId: number) {
    for (const session of this.sessions.values()) if (session.docId === docId) return session.editorState.doc;
    return undefined;
  }

  getFormat(id: number): DocumentExtension {
    const summary = this.summaries.get(id);
    return summary?.is_draft ? this.draftFormats.get(id) ?? "txt" : documentExtension(summary?.path ?? null);
  }

  draftFormat(id: number) { return this.draftFormats.get(id); }

  toggleDraftFormat(docId: number) {
    const summary = this.summaries.get(docId);
    if (!summary?.is_draft) return;
    this.draftFormats.set(docId, this.getFormat(docId) === "md" ? "txt" : "md");
    for (const session of this.sessions.values()) {
      if (session.docId === docId) this.refreshMarkdown(session);
    }
    this.structureChanged();
  }

  readonly subscribeCursor = (receive: () => void) => {
    this.cursorListeners.add(receive);
    return () => { this.cursorListeners.delete(receive); };
  };

  readonly getCursorPos = () => this.active?.editorState.selection.main.head ?? 0;

  dirty(tabId: number) {
    const session = this.sessions.get(tabId);
    return session !== undefined && !session.pendingChanges.empty;
  }

  focus(tabId: number) {
    if (this.activeTabId === tabId) this.view.focus();
  }

  /** Line shown as the faint locator next to a multi-view tab: caret line when visible, else top visible line. */
  getTabLine(tabId: number): number | null {
    const session = this.sessions.get(tabId);
    if (session) {
      if (session.viewLine !== null) return session.viewLine;
      const state = this.shown === session ? this.view.state : session.editorState;
      const head = Math.min(state.selection.main.head, state.doc.length);
      return state.doc.lineAt(head).number;
    }
    const tab = this.layout?.tabs.find(entry => entry.tab_id === tabId);
    if (!tab) return null;
    const doc = this.bodyFor(tab.doc_id);
    if (!doc) return null;
    const raw = tab.place.scroll_pos ?? tab.place.cursor_end;
    return doc.lineAt(Math.max(0, Math.min(raw, doc.length))).number;
  }

  /** The visible viewport of a document, or the first one that has it open. */
  tabIdForDoc(docId: number): number | null {
    if (this.shown?.docId === docId) return this.shown.tabId;
    for (const session of this.sessions.values()) if (session.docId === docId) return session.tabId;
    return this.layout?.tabs.find(tab => tab.doc_id === docId)?.tab_id ?? null;
  }

  private emptyState() {
    return writingState("", emptyPlace, true, this.prefs.wrap, this.prefs.paragraph_spacing !== "compact",
      this.prefs.typewriter, "off", this.updates, noMarkdown);
  }

  /** Reconcile the extension against the latest tab metadata after the lazy import. */
  private refreshMarkdown(session: TabSession) {
    const id = session.docId;
    if (this.getFormat(id) !== "md") {
      if (session.markdownExt === noMarkdown) return;
      session.markdownExt = noMarkdown;
      session.markdownAssetId = undefined;
      this.configure(session);
      return;
    }
    this.markdownLoading ??= import("./markdown").then(module => this.markdownModule = module).catch(error => {
      this.markdownLoading = null;
      throw error;
    });
    void this.markdownLoading.then(module => {
      if (this.disposed || this.sessions.get(session.tabId) !== session || this.getFormat(id) !== "md") return;
      const assetId = session.summary.is_draft ? null : id;
      if (assetId === session.markdownAssetId) return;
      session.markdownExt = module.markdownExtension(assetId);
      session.markdownAssetId = assetId;
      this.configure(session);
    }).catch(error => this.report(error, id));
  }

  private configure(session: TabSession, relabel = false) {
    const locked = session.readOnly || this.frozenTab(session.tabId) || this.locks.has(session.tabId)
      || (this.shown === session && this.layout?.active_tab !== session.tabId);
    const transaction = writingConfiguration(session.editorState, locked, this.prefs.wrap,
      this.prefs.paragraph_spacing !== "compact", this.prefs.typewriter, this.prefs.caret_guide, relabel, session.markdownExt);
    if (!transaction) return;
    if (this.shown === session) this.view.dispatch(transaction);
    else session.editorState = session.editorState.update(transaction).state;
  }

  setPreferences(prefs: Preferences) {
    const relabel = prefs.language !== this.prefs.language;
    const delayChanged = prefs.autosave_ms !== this.prefs.autosave_ms;
    const guideChanged = prefs.caret_guide !== this.prefs.caret_guide;
    const layoutChanged = guideChanged || prefs.ui_scale !== this.prefs.ui_scale || prefs.text_size !== this.prefs.text_size ||
      prefs.font !== this.prefs.font || prefs.leading !== this.prefs.leading || prefs.width !== this.prefs.width ||
      prefs.paragraph_spacing !== this.prefs.paragraph_spacing || prefs.wrap !== this.prefs.wrap ||
      // The three zones are plain CSS variables, but CodeMirror caches line metrics.
      prefs.ui_font !== this.prefs.ui_font || prefs.writing_font !== this.prefs.writing_font ||
      prefs.code_font !== this.prefs.code_font;
    this.prefs = prefs;
    for (const session of this.sessions.values()) {
      this.configure(session, relabel);
      if (delayChanged && session.timer !== undefined) this.schedule(session);
    }
    if (layoutChanged || relabel) this.view.requestMeasure();
  }

  setLayout(layout: WindowSession, data?: DocumentData | null) {
    this.layout = layout;
    const tabs = new Map(layout.tabs.map(tab => [tab.tab_id, tab]));
    const openDocs = new Set(layout.tabs.map(tab => tab.doc_id));
    for (const id of this.conflicts.keys()) {
      if (!openDocs.has(id)) this.clearConflict(id);
    }
    if (data) {
      const tab = layout.tabs.find(entry => entry.tab_id === layout.active_tab);
      if (tab && tab.doc_id === data.summary.id) {
        const session = this.createSession(tab.tab_id, { ...data, place: tab.place }, tab.read_only, []);
        this.sessions.set(session.tabId, session);
        this.summaries.set(session.docId, session.summary);
        this.refreshMarkdown(session);
        if (session.summary.pending && session.summary.path) this.schedule(session);
      }
    }
    for (const [tabId, session] of this.sessions) {
      const tab = tabs.get(tabId);
      if (!tab || tab.doc_id !== session.docId) {
        clearTimeout(session.timer);
        this.stopRemoteTimers(session);
        if (session.pendingChanges.empty) this.sessions.delete(tabId);
        else this.report(new Error(t("标签关闭时还有编辑尚未暂存。", "A tab closed before its last edit could be saved.")), session.docId);
      } else {
        session.readOnly = tab.read_only;
        this.configure(session);
      }
    }
    const generation = ++this.activation;
    const id = layout.active_tab;
    if (id === this.shown?.tabId) return;
    if (id === null) {
      this.show(null);
      return;
    }
    const cached = this.sessions.get(id);
    if (cached) this.show(cached);
    else {
      this.show(null);
      void this.load(id).then(session => {
        if (generation === this.activation && !this.disposed) this.show(session);
      }).catch(error => this.report(error, null));
    }
  }

  private captureViewport(session: TabSession) {
    if (this.shown !== session || this.restoringScroll) return;
    const scrollTop = this.view.scrollDOM.scrollTop;
    session.scrollTop = scrollTop;
    const pad = this.view.documentPadding.top;
    const topBlock = this.view.lineBlockAtHeight(Math.max(0, scrollTop + 12 - pad));
    session.scrollPos = scrollTop <= 0 ? 0 : topBlock.from;
    session.scrollSnapshot = this.view.scrollSnapshot();
    const doc = this.view.state.doc;
    const head = Math.min(this.view.state.selection.main.head, doc.length);
    const headBlock = this.view.lineBlockAt(head);
    const visTop = Math.max(0, scrollTop - pad);
    const visBottom = visTop + this.view.scrollDOM.clientHeight;
    const headVisible = this.view.scrollDOM.clientHeight > 0
      && headBlock.bottom > visTop && headBlock.top < visBottom;
    const anchorPos = headVisible ? head : Math.min(topBlock.from, doc.length);
    session.viewLine = doc.lineAt(anchorPos).number;
  }

  private notifyCursorDebounced(line: number) {
    if (!this.cursorListeners.size || line === this.cursorLine) return;
    this.cursorLine = line;
    clearTimeout(this.cursorTimer);
    this.cursorTimer = window.setTimeout(() => {
      for (const receive of this.cursorListeners) receive();
    }, 130);
  }

  private show(session: TabSession | null) {
    if (session === this.shown) return;
    if (this.shown) {
      const previous = this.shown;
      this.captureViewport(previous);
      clearTimeout(this.bookmarkTimer);
      if (this.layout?.tabs.some(tab => tab.tab_id === previous.tabId)) {
        void this.queue(previous, () => ipc.bookmarkTab(previous.tabId, this.place(previous)))
          .catch(error => this.report(error, previous.docId));
      }
      // Switching between two viewports of the same document must never reveal stale text, so
      // the outgoing viewport stages before the incoming one paints.
      if (session && session.docId === previous.docId && !previous.pendingChanges.empty) {
        void this.queue(previous, () => this.stage(previous)).catch(error => this.report(error, previous.docId));
      }
    }
    this.shown = null;
    const token = ++this.scrollRestoreToken;
    if (!session) {
      this.restoringScroll = false;
      this.view.setState(this.emptyState());
    } else {
      this.restoringScroll = true;
      this.configure(session);
      session.lastUsedAt = performance.now();
      this.shown = session;
      this.view.setState(session.editorState);
      // CodeMirror's `setState` resets its measured heightMap to uniform line estimates, so
      // applying a raw pixel `scrollTop` overshoots on long wrapped files. Restore via CM6's
      // document-offset anchor (`scrollSnapshot` in-memory, `scrollPos` across reloads/clones).
      const annotations = [remoteSync.of(true), Transaction.addToHistory.of(false)];
      if (session.scrollSnapshot) {
        this.view.dispatch({ effects: session.scrollSnapshot, annotations });
      } else if (session.scrollPos !== null && session.scrollPos > 0) {
        const pos = Math.min(session.scrollPos, session.editorState.doc.length);
        this.view.dispatch({ effects: EditorView.scrollIntoView(pos, { y: "start", yMargin: 0 }), annotations });
      } else if (session.scrollPos === null && session.scrollTop > 0 && session.editorState.selection.main.head > 0) {
        // Legacy bookmark persisted before `scroll_pos` existed: center on the saved caret.
        const head = Math.min(session.editorState.selection.main.head, session.editorState.doc.length);
        this.view.dispatch({ effects: EditorView.scrollIntoView(head, { y: "center" }), annotations });
      } else {
        this.view.scrollDOM.scrollTop = session.scrollTop;
      }
      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          if (this.scrollRestoreToken !== token || this.shown !== session || this.disposed) return;
          const prevLine = session.viewLine;
          this.restoringScroll = false;
          this.captureViewport(session);
          this.syncRemoteVisibility(session);
          if (session.viewLine !== prevLine) {
            for (const receive of this.cursorListeners) receive();
          }
        });
      });
    }
    this.activeChanged();
  }

  private activeChanged() {
    clearTimeout(this.bodyTimer);
    clearTimeout(this.cursorTimer);
    this.cursorLine = 0;
    this.structureChanged();
    for (const receive of this.statsListeners) receive();
    for (const receive of this.bodyListeners) receive();
    for (const receive of this.cursorListeners) receive();
  }

  private createSession(tabId: number, data: DocumentData, readOnly: boolean, remote: Remote[]): TabSession {
    const doc = Text.of(data.body.split("\n"));
    const scrollPos = data.place.scroll_pos == null
      ? null
      : Math.max(0, Math.min(data.place.scroll_pos, doc.length));
    const head = Math.max(0, Math.min(data.place.cursor_end, doc.length));
    const initialAnchor = scrollPos !== null && data.place.scroll_top > 0 ? scrollPos : head;
    return {
      tabId, docId: data.summary.id, docVersion: data.doc_version,
      editorState: writingState(doc, data.place, readOnly, this.prefs.wrap, this.prefs.paragraph_spacing !== "compact",
        this.prefs.typewriter, this.prefs.caret_guide, this.updates, noMarkdown),
      savedBody: doc, pendingChanges: ChangeSet.empty(doc.length), sending: null, summary: data.summary,
      readOnly, scrollTop: data.place.scroll_top, scrollPos, scrollSnapshot: null,
      viewLine: doc.lineAt(initialAnchor).number, lastUsedAt: performance.now(),
      work: Promise.resolve(), remote, timer: undefined, markdownExt: noMarkdown,
      remoteHunks: [], remoteCursor: -1, remotePulseToken: 0,
      remotePulseTimer: undefined, remoteDismissTimer: undefined, remoteShowPill: false,
      remoteOrigin: "viewport", remoteSource: null, remoteSnapshotSeq: null,
    };
  }

  private docIdOf(tabId: number) {
    return this.layout?.tabs.find(tab => tab.tab_id === tabId)?.doc_id ?? null;
  }

  private load(tabId: number) {
    const cached = this.sessions.get(tabId);
    if (cached) return Promise.resolve(cached);
    const current = this.loading.get(tabId);
    if (current) return current.promise;
    const remote: Remote[] = [];
    const promise = this.loadTail.then(async () => {
      await this.makeRoom();
      const tab = this.layout?.tabs.find(entry => entry.tab_id === tabId);
      if (!tab) throw new Error(t("标签已关闭。", "That tab is no longer open."));
      const data = await ipc.readDocument(tab.doc_id);
      // A clone or a read-only toggle may have landed while the body was in flight.
      const latest = this.layout?.tabs.find(entry => entry.tab_id === tabId) ?? tab;
      // Each viewport opens at its own remembered place, not at the document default.
      const session = this.createSession(tabId, { ...data, place: latest.place }, latest.read_only, remote);
      if (this.layout?.tabs.some(entry => entry.tab_id === tabId) && !this.disposed) {
        this.sessions.set(tabId, session);
        this.updateMetadata(data.summary);
        this.refreshMarkdown(session);
        await this.queue(session, () => this.reconcile(session));
        if (session.summary.pending && session.summary.path) this.schedule(session);
      }
      return session;
    }).finally(() => this.loading.delete(tabId));
    this.loading.set(tabId, { promise, remote });
    this.loadTail = promise.then(() => {}, () => {});
    return promise;
  }

  private backgroundChars() {
    let total = 0;
    for (const session of this.sessions.values()) {
      if (session !== this.shown) total += session.editorState.doc.length;
    }
    return total;
  }

  private async makeRoom() {
    for (;;) {
      const victims = [...this.sessions.values()]
        .filter(session => session !== this.shown)
        .sort((a, b) => a.lastUsedAt - b.lastUsedAt);
      if (!victims.length) return;
      const overCount = this.sessions.size >= capacity;
      const overBudget = victims.length > 1 && this.backgroundChars() > maxCachedChars;
      if (!overCount && !overBudget) return;
      const victim = victims[0]!;
      clearTimeout(victim.timer);
      this.stopRemoteTimers(victim);
      await this.queue(victim, async () => {
        await this.stage(victim);
        await this.writeBack(victim, null, true).catch(error => this.report(error, victim.docId));
      });
      if (victim === this.shown || !victim.pendingChanges.empty) return;
      this.sessions.delete(victim.tabId);
    }
  }

  private readonly onScroll = () => {
    if (!this.shown || this.restoringScroll) return;
    const session = this.shown;
    this.captureViewport(session);
    this.scheduleBookmark(session);
    if (session.viewLine !== null) this.notifyCursorDebounced(session.viewLine);
  };

  private onUpdate(update: ViewUpdate) {
    const session = this.shown;
    if (!session) return;
    session.editorState = update.state;
    if (update.docChanged && update.transactions.some(tr => tr.docChanged && !tr.annotation(remoteSync))) {
      const wasClean = session.pendingChanges.empty;
      session.pendingChanges = session.pendingChanges.compose(update.changes);
      if (session.sending) session.sending.tail = session.sending.tail.compose(update.changes);
      if (session.remoteHunks.length) this.shiftRemote(session, update);
      this.schedule(session);
      if (wasClean !== session.pendingChanges.empty) this.structureChanged();
    }
    if (update.selectionSet && !update.docChanged) this.scheduleBookmark(session);
    if (update.docChanged || update.selectionSet) {
      for (const receive of this.statsListeners) receive();
      const local = update.transactions.some(tr => !tr.annotation(remoteSync));
      if (local) {
        const line = update.state.doc.lineAt(update.state.selection.main.head).number;
        session.viewLine = line;
        this.notifyCursorDebounced(line);
      } else if (!this.restoringScroll) {
        this.captureViewport(session);
        if (session.viewLine !== null) this.notifyCursorDebounced(session.viewLine);
      }
    }
    if (update.docChanged && this.bodyListeners.size) {
      clearTimeout(this.bodyTimer);
      this.bodyTimer = window.setTimeout(() => {
        for (const receive of this.bodyListeners) receive();
      }, 130);
    }
  }

  private place(session: TabSession): Place {
    if (this.shown === session && !this.restoringScroll) this.captureViewport(session);
    const { anchor, head } = session.editorState.selection.main;
    return {
      cursor_start: anchor,
      cursor_end: head,
      scroll_top: session.scrollTop,
      scroll_pos: session.scrollPos,
    };
  }

  /**
   * The live reading position of a viewport, falling back to the last one the host stored.
   * "Open a synced copy" uses this so the new window lands where the caret really is, not
   * where it was at the last bookmark.
   */
  placeFor(tabId: number): Place | null {
    const session = this.sessions.get(tabId);
    if (session) return this.place(session);
    return this.layout?.tabs.find(tab => tab.tab_id === tabId)?.place ?? null;
  }

  private scheduleBookmark(session: TabSession) {
    if (this.frozenTab(session.tabId)) return;
    clearTimeout(this.bookmarkTimer);
    this.bookmarkTimer = window.setTimeout(() => {
      if (this.shown !== session || this.frozenTab(session.tabId)) return;
      void this.queue(session, () => ipc.bookmarkTab(session.tabId, this.place(session)))
        .catch(error => this.report(error, session.docId));
    }, 500);
  }

  private schedule(session: TabSession) {
    clearTimeout(session.timer);
    if (this.frozenTab(session.tabId) || this.disposed) return;
    session.timer = window.setTimeout(() => {
      session.timer = undefined;
      void this.save(session.tabId, null, true, true).catch(error => this.report(error, session.docId));
    }, this.prefs.autosave_ms);
  }

  private queue<T>(session: TabSession, task: () => Promise<T>) {
    const next = session.work.then(task);
    session.work = next.then(() => {}, () => {});
    return next;
  }

  updateMetadata(summary: DocumentSummary) {
    const oldFormat = this.getFormat(summary.id);
    this.summaries.set(summary.id, summary);
    if (!summary.is_draft) this.draftFormats.delete(summary.id);
    // Every viewport of the document shares the metadata, so all of them are refreshed.
    for (const session of this.sessions.values()) {
      if (session.docId !== summary.id) continue;
      const wasDraft = session.summary.is_draft;
      session.summary = summary;
      if (wasDraft !== summary.is_draft || oldFormat !== this.getFormat(summary.id)) this.refreshMarkdown(session);
    }
    this.metadata(summary);
  }

  discardDeleted(docId: number) {
    this.clearConflict(docId);
    for (const [tabId, session] of this.sessions) {
      if (session.docId !== docId) continue;
      clearTimeout(session.timer);
      this.stopRemoteTimers(session);
      this.sessions.delete(tabId);
    }
    this.summaries.delete(docId);
    this.draftFormats.delete(docId);
    if (this.shown?.docId === docId) {
      clearTimeout(this.bookmarkTimer);
      this.shown = null;
      this.view.setState(this.emptyState());
      this.activeChanged();
    }
  }

  patched(record: DocPatched) {
    for (const session of this.sessions.values()) {
      if (session.docId !== record.doc_id || session.tabId === record.source_tab_id) continue;
      this.enqueue(session, { kind: "patch", record });
    }
    for (const [tabId, pending] of this.loading) {
      if (tabId !== record.source_tab_id && this.docIdOf(tabId) === record.doc_id) {
        pending.remote.push({ kind: "patch", record });
      }
    }
  }

  reloaded(record: DocReloaded) {
    for (const session of this.sessions.values()) {
      if (session.docId === record.doc_id) this.enqueue(session, { kind: "reload", record });
    }
    for (const [tabId, pending] of this.loading) {
      if (this.docIdOf(tabId) === record.doc_id) pending.remote.push({ kind: "reload", record });
    }
  }

  private enqueue(session: TabSession, remote: Remote) {
    session.remote.push(remote);
    void this.queue(session, () => this.reconcile(session)).catch(error => this.report(error, session.docId));
  }

  /** Re-derives a hunk's line numbers after its offsets moved. */
  private snapHunk(hunk: RemoteHunk, doc: Text): RemoteHunk {
    const pos = Math.max(0, Math.min(hunk.pos, doc.length));
    const endPos = Math.max(pos, Math.min(hunk.endPos, doc.length));
    return {
      pos, endPos,
      line: doc.lineAt(pos).number,
      endLine: doc.lineAt(endPos > pos ? endPos - 1 : pos).number,
    };
  }

  /** How many of a viewport's hunks actually sit inside the visible vertical range right now. */
  private countVisible(session: TabSession) {
    if (this.shown !== session) return 0;
    const scroller = this.view.scrollDOM;
    if (scroller.clientHeight <= 0) return 0;
    const top = Math.max(0, scroller.scrollTop - this.view.documentPadding.top);
    const bottom = top + scroller.clientHeight;
    const length = this.view.state.doc.length;
    let visible = 0;
    for (const hunk of session.remoteHunks) {
      const block = this.view.lineBlockAt(Math.min(hunk.pos, length));
      if (block.bottom > top && block.top < bottom) visible++;
    }
    return visible;
  }

  /** Decoration-only transaction: never enters the undo history and never counts as a local edit. */
  private dispatchEffects(session: TabSession, effects: readonly StateEffect<unknown>[]) {
    const transaction: TransactionSpec = {
      effects,
      annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
    };
    if (this.shown === session) this.view.dispatch(transaction);
    else session.editorState = session.editorState.update(transaction).state;
  }

  private pulse(session: TabSession, positions: readonly number[], tone: RemoteTone) {
    if (!positions.length) return;
    clearTimeout(session.remotePulseTimer);
    const token = ++session.remotePulseToken;
    this.dispatchEffects(session, [setRemotePulse.of({ lines: [...positions], token, tone })]);
    session.remotePulseTimer = window.setTimeout(() => {
      session.remotePulseTimer = undefined;
      if (this.disposed || this.sessions.get(session.tabId) !== session) return;
      this.dispatchEffects(session, [clearRemotePulse.of(token)]);
    }, pulseDuration);
  }

  /** Collects every line-start offset covered by `hunks`, capped so a full-file rewrite stays light. */
  private hunkLines(doc: Text, hunks: readonly RemoteHunk[]) {
    const positions: number[] = [];
    const maxTotal = 80, maxPerHunk = 24;
    for (const hunk of hunks) {
      const first = Math.max(1, Math.min(hunk.line, doc.lines));
      const last = Math.max(first, Math.min(hunk.endLine, doc.lines, first + maxPerHunk - 1));
      for (let line = first; line <= last && positions.length < maxTotal; line++) {
        positions.push(doc.line(line).from);
      }
      if (positions.length >= maxTotal) break;
    }
    return positions;
  }

  private armDismiss(session: TabSession) {
    clearTimeout(session.remoteDismissTimer);
    const lifetime = session.remoteOrigin === "agent" ? agentPillLifetime : pillLifetime;
    session.remoteDismissTimer = window.setTimeout(() => {
      session.remoteDismissTimer = undefined;
      if (this.disposed || this.sessions.get(session.tabId) !== session || !session.remoteShowPill) return;
      session.remoteHunks = [];
      session.remoteCursor = -1;
      session.remoteShowPill = false;
      // Once the reminder is gone the next change starts from scratch, so a plain multi-window
      // sync after an expired agent pill is announced in its own quieter tone again.
      session.remoteOrigin = "viewport";
      session.remoteSource = null;
      session.remoteSnapshotSeq = null;
      this.dispatchEffects(session, [setRemoteMarks.of({ lines: [], tone: "sync" })]);
      this.structureChanged();
    }, lifetime);
  }

  private clearDismiss(session: TabSession) {
    clearTimeout(session.remoteDismissTimer);
    session.remoteDismissTimer = undefined;
  }

  private stopRemoteTimers(session: TabSession) {
    clearTimeout(session.remotePulseTimer);
    clearTimeout(session.remoteDismissTimer);
    session.remotePulseTimer = undefined;
    session.remoteDismissTimer = undefined;
  }

  /**
   * Records what a remote patch changed and decides how loudly to announce it.
   *
   * One change the reader can already see only pulses: the text moves under their eyes, so a pill
   * would just be noise. Anything off screen, or several places at once (an agent editing line 5
   * and line 2900 in one go), also raises the review pill and leaves a hairline beside each line.
   * An agent rewrite always raises the pill, however small it is, because the reader has no other
   * cue that their draft moved without them.
   */
  private trackRemote(session: TabSession, changes: ChangeSet, doc: Text, meta: RemoteMeta = localMeta) {
    const hunks = collectChangedHunks(changes, doc);
    if (!hunks.length) return;
    // The cause is sticky: once a batch is known to come from an agent, a later sync pulse must
    // not downgrade the pill (and its compare/revert actions) back to a plain multi-window update.
    if (meta.origin === "agent" || session.remoteOrigin !== "agent") {
      session.remoteOrigin = meta.origin;
      session.remoteSource = meta.source;
      session.remoteSnapshotSeq = meta.snapshotSeq;
    }
    const tone: RemoteTone = session.remoteOrigin === "agent" ? "agent" : "sync";
    const before = this.remoteSignature(session);
    // Existing hunks follow the new patch first, so a long remote typing session keeps collapsing
    // onto the same place instead of growing one hunk per keystroke.
    const candidates = [
      ...session.remoteHunks.map(hunk => this.snapHunk({
        pos: changes.mapPos(hunk.pos, 1),
        endPos: changes.mapPos(hunk.endPos, 1),
        line: hunk.line,
        endLine: hunk.endLine,
      }, doc)),
      ...hunks,
    ].sort((a, b) => a.pos - b.pos);
    const merged: RemoteHunk[] = [];
    for (const hunk of candidates) {
      const previous = merged[merged.length - 1];
      if (previous && hunk.line <= previous.endLine + hunkMergeDistance) {
        previous.endPos = Math.max(previous.endPos, hunk.endPos);
        previous.endLine = Math.max(previous.endLine, hunk.endLine);
      } else merged.push({ ...hunk });
    }
    session.remoteHunks = merged.slice(0, maxRemoteHunks);
    if (session.remoteCursor >= session.remoteHunks.length) session.remoteCursor = -1;
    const total = session.remoteHunks.length;
    const offscreen = total - this.countVisible(session);
    session.remoteShowPill = tone === "agent" || offscreen > 0 || total >= 2;
    if (this.shown === session) {
      this.pulse(session, this.hunkLines(doc, hunks), meta.origin === "agent" ? "agent" : "sync");
      this.dispatchEffects(session, [setRemoteMarks.of({
        lines: session.remoteShowPill ? this.hunkLines(doc, session.remoteHunks) : [],
        tone,
      })]);
    }
    if (session.remoteShowPill) this.armDismiss(session);
    else this.clearDismiss(session);
    // Repainting on every patch would make a remote typing session jittery; only a summary the
    // reader could actually see change is worth a React render.
    if (before !== this.remoteSignature(session)) this.structureChanged();
  }

  /** Everything the review pill can display, in one comparable string. */
  private remoteSignature(session: TabSession) {
    return `${session.remoteShowPill ? 1 : 0}:${session.remoteOrigin}:${session.remoteSource ?? ""}:${session.remoteSnapshotSeq ?? ""}:${session.remoteHunks.map(hunk => hunk.line).join(",")}`;
  }

  /** A viewport that has just become visible re-evaluates what the reader can actually see. */
  private syncRemoteVisibility(session: TabSession) {
    if (this.shown !== session || !session.remoteHunks.length) return;
    const total = session.remoteHunks.length;
    const showPill = session.remoteOrigin === "agent" || total - this.countVisible(session) > 0 || total >= 2;
    const changed = showPill !== session.remoteShowPill;
    session.remoteShowPill = showPill;
    this.dispatchEffects(session, [setRemoteMarks.of({
      lines: showPill ? this.hunkLines(this.view.state.doc, session.remoteHunks) : [],
      tone: session.remoteOrigin === "agent" ? "agent" : "sync",
    })]);
    if (showPill) this.armDismiss(session);
    if (changed) this.structureChanged();
  }

  /** Keeps pending review marks on their own text while the reader keeps typing here. */
  private shiftRemote(session: TabSession, update: ViewUpdate) {
    let moved = false;
    session.remoteHunks = session.remoteHunks.map(hunk => {
      const next = this.snapHunk({
        pos: update.changes.mapPos(hunk.pos, 1),
        endPos: update.changes.mapPos(hunk.endPos, 1),
        line: hunk.line,
        endLine: hunk.endLine,
      }, update.state.doc);
      if (next.line !== hunk.line || next.endLine !== hunk.endLine) moved = true;
      return next;
    });
    // The pill deliberately stays up: someone mid-sentence should not lose a reminder they have
    // not read yet just because they kept typing.
    if (moved) this.structureChanged();
  }

  /** Unreviewed remote changes of one viewport, or `null` when there is nothing to review. */
  getRemoteChanges(tabId: number): RemoteChangesSummary | null {
    const session = this.sessions.get(tabId);
    if (!session || !session.remoteHunks.length) return null;
    return {
      total: session.remoteHunks.length,
      offscreen: session.remoteHunks.length - this.countVisible(session),
      lines: session.remoteHunks.map(hunk => hunk.line),
      cursor: session.remoteCursor,
      showPill: session.remoteShowPill,
      origin: session.remoteOrigin,
      source: session.remoteSource,
      snapshotSeq: session.remoteSnapshotSeq,
    };
  }

  /**
   * Centres the next (or previous) hunk. Only the scroll position moves — never the selection —
   * so a reader typing elsewhere keeps both their caret and their draft exactly where they were.
   */
  jumpRemoteChange(tabId: number, step: 1 | -1) {
    const session = this.sessions.get(tabId);
    if (!session || !session.remoteHunks.length || this.shown !== session) return;
    const total = session.remoteHunks.length;
    session.remoteCursor = session.remoteCursor < 0
      ? (step > 0 ? 0 : total - 1)
      : (session.remoteCursor + step + total) % total;
    const hunk = session.remoteHunks[session.remoteCursor]!;
    const pos = Math.min(hunk.pos, this.view.state.doc.length);
    this.view.dispatch({
      effects: EditorView.scrollIntoView(pos, { y: "center" }),
      annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
    });
    this.pulse(session, this.hunkLines(this.view.state.doc, [hunk]), session.remoteOrigin === "agent" ? "agent" : "sync");
    if (session.remoteShowPill) this.armDismiss(session);
    this.structureChanged();
  }

  clearRemoteChanges(tabId: number) {
    const session = this.sessions.get(tabId);
    if (!session) return;
    this.clearDismiss(session);
    clearTimeout(session.remotePulseTimer);
    session.remotePulseTimer = undefined;
    session.remoteHunks = [];
    session.remoteCursor = -1;
    session.remoteShowPill = false;
    session.remoteOrigin = "viewport";
    session.remoteSource = null;
    session.remoteSnapshotSeq = null;
    this.dispatchEffects(session, [
      setRemoteMarks.of({ lines: [], tone: "sync" }),
      clearRemotePulse.of(session.remotePulseToken),
    ]);
    this.structureChanged();
  }

  /**
   * Puts the body from before an agent change back, as one ordinary local edit.
   *
   * The revert is a minimal diff between what the reader sees now and the snapshot, dispatched as
   * `input.restore` inside an isolated undo group: the caret and every untouched line stay put, and
   * the rebuilt text is staged and saved like anything the reader typed themselves.
   */
  async revertRemoteChanges(tabId: number): Promise<boolean> {
    const session = this.sessions.get(tabId);
    if (!session || this.shown !== session || session.readOnly || this.frozenTab(tabId) || this.locks.has(tabId)) return false;
    const seq = session.remoteSnapshotSeq;
    if (seq === null) return false;
    const body = await this.queue(session, () => ipc.readRevision(session.docId, seq));
    if (this.disposed || this.shown !== session || this.sessions.get(tabId) !== session
      || session.readOnly || this.frozenTab(tabId) || this.locks.has(tabId)) return false;
    const changes = snapshotDiff(this.view.state.doc, Text.of(body.split("\n")));
    if (!changes.empty) {
      this.view.dispatch({ changes, annotations: isolateHistory.of("full"), userEvent: "input.restore" });
    }
    this.clearRemoteChanges(tabId);
    return true;
  }

  private applyRemote(session: TabSession, changes: ChangeSet, version: number, meta: RemoteMeta = localMeta) {
    const local = session.pendingChanges;
    // Place the committed remote changes first, then rebase unsent edits onto that version.
    const display = changes.map(local, true);
    session.pendingChanges = local.map(changes);
    session.savedBody = changes.apply(session.savedBody);
    session.docVersion = version;
    const transaction = {
      changes: display,
      annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
    };
    if (this.shown === session) {
      const view = this.view;
      // Anchor on the block that is currently at the top of the viewport. Mapping that
      // position through the incoming changes keeps the same text under the reader's eyes
      // even when the patch lands far above it, and CodeMirror's own selection mapping
      // keeps the caret where the author left it.
      const scrollTop = view.scrollDOM.scrollTop;
      const pad = view.documentPadding.top;
      const docOffset = Math.max(0, scrollTop - pad);
      const topBlock = view.lineBlockAtHeight(docOffset);
      const offsetInBlock = Math.max(0, docOffset - topBlock.top);
      const mappedPos = display.mapPos(topBlock.from, 1);
      view.dispatch(transaction);
      session.scrollPos = scrollTop <= 0 ? 0 : mappedPos;
      session.scrollSnapshot = null;
      view.requestMeasure({
        read: () => view.lineBlockAt(mappedPos).top + pad + offsetInBlock,
        write: top => {
          if (this.shown === session) {
            view.scrollDOM.scrollTop = Math.max(0, top);
            session.scrollTop = view.scrollDOM.scrollTop;
            session.scrollSnapshot = view.scrollSnapshot();
          }
        },
      });
    } else {
      session.editorState = session.editorState.update(transaction).state;
      if (session.scrollSnapshot) session.scrollSnapshot = session.scrollSnapshot.map(display) ?? null;
      if (session.scrollPos !== null) session.scrollPos = display.mapPos(session.scrollPos, 1);
      const doc = session.editorState.doc;
      const anchor = session.scrollPos !== null && session.scrollTop > 0
        ? Math.min(session.scrollPos, doc.length)
        : Math.min(session.editorState.selection.main.head, doc.length);
      session.viewLine = doc.lineAt(anchor).number;
    }
    this.trackRemote(session, display, this.shown === session ? this.view.state.doc : session.editorState.doc, meta);
    if (local.empty !== session.pendingChanges.empty) this.structureChanged();
  }

  private async refresh(session: TabSession, meta: RemoteMeta = localMeta) {
    const current = await ipc.readDocument(session.docId);
    if (current.doc_version < session.docVersion) return;
    const external = current.external_version !== null && current.external_version > session.docVersion;
    const body = Text.of(current.body.split("\n"));
    if (external && !session.pendingChanges.empty) {
      // Keep the entire local draft when the disk reload raced unsent keystrokes.
      session.pendingChanges = snapshotDiff(body, session.editorState.doc);
      session.savedBody = body;
      session.docVersion = current.doc_version;
      this.externalHolds.add(session.docId);
      this.externalConflict({ doc_id: session.docId, path: current.summary.path!, disk_modified: null, missing: false });
      void this.save(session.tabId, null, false).catch(error => this.report(error, session.docId));
    } else {
      const changes = snapshotDiff(session.savedBody, body);
      if (external) {
        const place = this.place(session);
        const transaction = {
          changes,
          selection: { anchor: Math.min(place.cursor_start, body.length), head: Math.min(place.cursor_end, body.length) },
          annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
        };
        session.savedBody = body;
        session.pendingChanges = ChangeSet.empty(body.length);
        session.docVersion = current.doc_version;
        session.scrollSnapshot = null;
        if (session.scrollPos !== null) session.scrollPos = Math.min(session.scrollPos, body.length);
        if (this.shown === session) {
          this.view.dispatch(transaction);
          const pos = session.scrollPos;
          if (pos !== null && pos > 0) {
            this.view.dispatch({
              effects: EditorView.scrollIntoView(pos, { y: "start", yMargin: 0 }),
              annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
            });
          } else {
            this.view.requestMeasure({ read: () => place.scroll_top, write: top => {
              if (this.shown === session) this.view.scrollDOM.scrollTop = top;
            } });
          }
        } else session.editorState = session.editorState.update(transaction).state;
        if (!changes.empty) {
          this.trackRemote(session, changes, this.shown === session ? this.view.state.doc : session.editorState.doc, meta);
        }
      } else this.applyRemote(session, changes, current.doc_version, meta);
    }
    this.updateMetadata(current.summary);
  }

  private async reconcile(session: TabSession) {
    if (session.sending) return;
    while (session.remote.length) {
      const next = session.remote[0]!;
      const version = next.record.doc_version;
      if (version > session.docVersion) {
        const meta = remoteMeta(next);
        if (next.kind === "patch" && version === session.docVersion + 1) {
          const { edits, pending, modified } = next.record;
          this.applyRemote(session, ChangeSet.of(edits, session.savedBody.length), version, meta);
          this.updateMetadata({ ...session.summary, pending, modified });
        } else await this.refresh(session, meta);
      }
      session.remote.shift();
    }
  }


  private async stage(session: TabSession) {
    let conflicts = 0;
    for (;;) {
      if (!session.sending) {
        await this.reconcile(session);
        const changes = session.pendingChanges;
        if (changes.empty) return;
        session.sending = {
          changes, baseVersion: session.docVersion, token: crypto.randomUUID(),
          tail: ChangeSet.empty(changes.newLength),
        };
      }
      const batch = session.sending;
      try {
        // Preserve this exact token and batch until the host confirms it or reports a version conflict.
        const result = await ipc.stage({
          doc_id: session.docId, tab_id: session.tabId, base_version: batch.baseVersion, token: batch.token,
          utf16_length: batch.changes.length, edits: toEdits(batch.changes), place: this.place(session),
        }, this.externalHolds.has(session.docId));
        session.savedBody = batch.changes.apply(session.savedBody);
        session.pendingChanges = batch.tail;
        session.docVersion = result.doc_version;
        session.sending = null;
        this.updateMetadata({ ...session.summary, pending: true });
        if (batch.tail.empty) this.structureChanged();
      } catch (error) {
        if (!errorText(error).includes("Document version conflict")) throw error;
        session.sending = null;
        if (++conflicts > 4) throw error;
        await this.reconcile(session);
        if (session.docVersion === batch.baseVersion) await this.refresh(session);
      }
    }
  }

  /** Stage and publish one viewport. */
  async save(tabId: number, destination: string | null = null, publish = true, automatic = false) {
    const session = this.sessions.get(tabId);
    const docId = session?.docId ?? this.docIdOf(tabId);
    if (docId === null) return;
    if (!session) {
      if (destination === null && this.conflicts.has(docId)) return;
      const summary = this.summaries.get(docId);
      if (publish && (destination !== null || (summary?.path && summary.pending))) {
        this.updateMetadata(await ipc.publish(docId, destination, automatic));
        if (destination !== null) this.clearConflict(docId);
      }
      return;
    }
    clearTimeout(session.timer);
    session.timer = undefined;
    await this.queue(session, async () => {
      await this.stage(session);
      if (publish) await this.writeBack(session, destination, automatic);
      await ipc.bookmarkTab(tabId, this.place(session));
    });
    if (!publish && session.summary.path && session.summary.pending) this.schedule(session);
  }

  /** Stage every viewport of a document, then publish the document once. */
  async saveDoc(docId: number, destination: string | null = null, publish = true, automatic = false) {
    const tabIds = (this.layout?.tabs ?? []).filter(tab => tab.doc_id === docId).map(tab => tab.tab_id);
    for (const tabId of tabIds) await this.save(tabId, null, false, automatic);
    if (!publish) return;
    const session = [...this.sessions.values()].find(candidate => candidate.docId === docId);
    if (session) {
      await this.queue(session, () => this.writeBack(session, destination, automatic));
      return;
    }
    const summary = this.summaries.get(docId);
    if (destination === null && (this.conflicts.has(docId) || !summary?.path || !summary.pending)) return;
    this.updateMetadata(await ipc.publish(docId, destination, automatic));
    if (destination !== null) this.clearConflict(docId);
  }

  private async writeBack(session: TabSession, destination: string | null, automatic: boolean) {
    if (destination === null && (this.conflicts.has(session.docId) || !session.summary.path || !session.summary.pending)) return;
    const version = session.docVersion;
    const saved = await ipc.publish(session.docId, destination, automatic);
    if (version === session.docVersion) this.updateMetadata(saved);
    if (destination !== null && !saved.pending) this.clearConflict(session.docId);
  }

  async resolveConflict(docId: number, overwrite: boolean) {
    await this.withLockedDoc(docId, async () => {
      await this.saveDoc(docId, null, false);
      if (overwrite) this.updateMetadata(await ipc.overwriteDisk(docId));
      else await ipc.reloadDisk(docId);
      this.clearConflict(docId);
    });
  }

  async withLockedTab<T>(tabId: number, action: () => Promise<T>) {
    this.locks.set(tabId, (this.locks.get(tabId) ?? 0) + 1);
    const current = this.sessions.get(tabId);
    if (current) this.configure(current);
    try {
      return await action();
    } finally {
      const count = this.locks.get(tabId)! - 1;
      if (count) this.locks.set(tabId, count);
      else this.locks.delete(tabId);
      const session = this.sessions.get(tabId);
      if (session) this.configure(session);
    }
  }

  /** Freeze every viewport of a document while a document-level action runs. */
  async withLockedDoc<T>(docId: number, action: () => Promise<T>) {
    const tabIds = (this.layout?.tabs ?? []).filter(tab => tab.doc_id === docId).map(tab => tab.tab_id);
    for (const tabId of tabIds) this.locks.set(tabId, (this.locks.get(tabId) ?? 0) + 1);
    for (const session of this.sessions.values()) {
      if (session.docId === docId) this.configure(session);
    }
    try {
      return await action();
    } finally {
      for (const tabId of tabIds) {
        const count = this.locks.get(tabId)! - 1;
        if (count) this.locks.set(tabId, count);
        else this.locks.delete(tabId);
        const session = this.sessions.get(tabId);
        if (session) this.configure(session);
      }
    }
  }

  async prepareExit(request: FlushRequest) {
    const agent = request.reason === "agent-document";
    this.freezeRequest = { id: request.request_id, doc: agent ? request.doc_id : null };
    if (!agent || this.activeId === request.doc_id) clearTimeout(this.bookmarkTimer);
    const targets = [...this.sessions.values()].filter(session =>
      (request.reason !== "promote-quick-tab" && request.reason !== "agent-document") || session.docId === request.doc_id);
    for (const session of agent ? targets : this.sessions.values()) {
      clearTimeout(session.timer);
      session.timer = undefined;
      this.configure(session);
    }
    this.structureChanged();
    const results = await Promise.allSettled(targets.map(session => this.save(session.tabId, null, !agent, true)));
    const failed = results.findIndex(result => result.status === "rejected");
    const result = results[failed];
    const error = result?.status === "rejected" ? errorText(result.reason) : null;
    if (error) this.report(error, targets[failed]!.docId);
    await ipc.flushDone({ request_id: request.request_id, error });
  }

  finishExit(requestId: number) {
    if (this.freezeRequest?.id !== requestId) return;
    const target = this.freezeRequest.doc;
    this.freezeRequest = null;
    for (const session of this.sessions.values()) {
      if (target !== null && session.docId !== target) continue;
      this.configure(session);
      if (!session.pendingChanges.empty || (session.summary.path && session.summary.pending)) this.schedule(session);
    }
    this.structureChanged();
  }

  dispose() {
    this.disposed = true;
    clearTimeout(this.bookmarkTimer);
    clearTimeout(this.bodyTimer);
    clearTimeout(this.cursorTimer);
    for (const session of this.sessions.values()) {
      clearTimeout(session.timer);
      this.stopRemoteTimers(session);
    }
    this.view.scrollDOM.removeEventListener("scroll", this.onScroll);
    this.view.contentDOM.removeEventListener("paste", this.onPaste, true);
    this.view.destroy();
  }
}
