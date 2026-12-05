
import { ChangeSet, EditorState, Text, Transaction, type Extension } from "@codemirror/state";
import { EditorView, type ViewUpdate } from "@codemirror/view";
import { errorText, t } from "./i18n";
import { documentExtension, type DocumentExtension } from "./formats";
import { ipc, type DocPatched, type DocReloaded, type DocumentData, type DocumentSummary, type Edit, type ExternalConflict, type FlushRequest, type Place, type WindowSession } from "./ipc";
import type { Preferences } from "./preferences";
import { manuscriptStats } from "./statistics";
import { remoteSync, writingConfiguration, writingState } from "./writing";

const capacity = 8;
const maxCachedChars = 6_000_000;
const emptyPlace: Place = { cursor_start: 0, cursor_end: 0, scroll_top: 0 };
/** Shared identity so a `.txt` compartment is never reconfigured by accident. */
const noMarkdown: Extension = [];
type Remote = { kind: "patch"; record: DocPatched } | { kind: "reload"; record: DocReloaded };
type MarkdownModule = typeof import("./markdown");

interface StageBatch {
  baseVersion: number;
  token: string;
  changes: ChangeSet;
  tail: ChangeSet;
}

interface TabSession {
  docId: number;
  docVersion: number;
  editorState: EditorState;
  savedBody: Text;
  pendingChanges: ChangeSet;
  sending: StageBatch | null;
  summary: DocumentSummary;
  readOnly: boolean;
  scrollTop: number;
  lastUsedAt: number;
  timer: number | undefined;
  work: Promise<void>;
  remote: Remote[];
  /** The Markdown live preview extension for this document, or `noMarkdown` for `.txt`. */
  markdownExt: Extension;
  markdownAssetId?: number | null;
}

interface LoadingTab { promise: Promise<TabSession>; remote: Remote[] }

export interface ActiveBody {
  subscribeBody(receive: () => void): () => void;
  getBody(): Text | null;
  getFormat(id: number): DocumentExtension;
  subscribeCursor(receive: () => void): () => void;
  getCursorPos(): number;
}

/** Lets a margin tab follow the text: the listener maps its stored offset through the change. */
export type DocumentChangeListener = (docId: number, changes: ChangeSet, state: EditorState) => void;

function toEdits(changes: ChangeSet) {
  const edits: Edit[] = [];
  changes.iterChanges((from, to, _newFrom, _newTo, inserted) => {
    edits.push({ from, to, insert: inserted.toString() });
  });
  return edits;
}

function snapshotDiff(before: Text, after: Text) {
  if (before.eq(after)) return ChangeSet.empty(before.length);
  const oldBody = before.toString(), body = after.toString();
  let from = 0, to = oldBody.length, end = body.length;
  while (from < to && from < end && oldBody.charCodeAt(from) === body.charCodeAt(from)) from++;
  while (from < to && from < end && oldBody.charCodeAt(to - 1) === body.charCodeAt(end - 1)) {
    to--;
    end--;
  }
  const low = (code: number) => code >= 0xdc00 && code <= 0xdfff;
  if (low(oldBody.charCodeAt(from)) || low(body.charCodeAt(from))) from--;
  if (low(oldBody.charCodeAt(to)) || low(body.charCodeAt(end))) { to++; end++; }
  return ChangeSet.of({ from, to, insert: body.slice(from, end) }, before.length);
}

/** One native EditorView, with independent state, undo history and save queue per tab. */
export class TabPool implements ActiveBody {
  readonly view: EditorView;
  private readonly sessions = new Map<number, TabSession>();
  private readonly summaries = new Map<number, DocumentSummary>();
  private readonly draftFormats = new Map<number, DocumentExtension>();
  private readonly loading = new Map<number, LoadingTab>();
  private readonly locks = new Map<number, number>();
  private readonly updates = EditorView.updateListener.of(update => this.onUpdate(update));
  private readonly statsListeners = new Set<() => void>();
  private readonly bodyListeners = new Set<() => void>();
  private readonly cursorListeners = new Set<() => void>();
  private readonly changeListeners = new Set<DocumentChangeListener>();
  private cursorLine = 0;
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
    const canWrite = !session.readOnly && !this.frozenTab(session.docId)
      && !this.locks.has(session.docId) && session.summary.path !== null;
    void this.markdownModule.pasteClipboardImage(this.view, event, session.docId, canWrite,
      error => this.report(error, session.docId));
  };

  get activeId() { return this.shown?.docId ?? null; }
  get active() { return this.shown?.docId === this.layout?.active_doc ? this.shown : null; }
  get frozen() { return this.freezeRequest?.doc === null; }

  private frozenTab(id: number) {
    return this.frozen || this.freezeRequest?.doc === id;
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

  bodyFor(id: number) { return this.sessions.get(id)?.editorState.doc; }

  getFormat(id: number): DocumentExtension {
    const summary = this.summaries.get(id);
    return summary?.is_draft ? this.draftFormats.get(id) ?? "txt" : documentExtension(summary?.path ?? null);
  }

  draftFormat(id: number) { return this.draftFormats.get(id); }

  toggleDraftFormat(id: number) {
    const session = this.sessions.get(id)!;
    if (!session.summary.is_draft) return;
    this.draftFormats.set(id, this.getFormat(id) === "md" ? "txt" : "md");
    this.refreshMarkdown(session);
    this.structureChanged();
  }

  readonly subscribeCursor = (receive: () => void) => {
    this.cursorListeners.add(receive);
    return () => { this.cursorListeners.delete(receive); };
  };

  readonly getCursorPos = () => this.active?.editorState.selection.main.head ?? 0;

  readonly subscribeChanges = (receive: DocumentChangeListener) => {
    this.changeListeners.add(receive);
    return () => { this.changeListeners.delete(receive); };
  };

  dirty(id: number) {
    const session = this.sessions.get(id);
    return session !== undefined && !session.pendingChanges.empty;
  }

  focus(docId: number) {
    if (this.activeId === docId) this.view.focus();
  }

  private emptyState() {
    return writingState("", emptyPlace, true, this.prefs.wrap, this.prefs.paragraph_spacing !== "compact",
      this.prefs.typewriter, this.updates, noMarkdown);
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
      if (this.disposed || this.sessions.get(id) !== session || this.getFormat(id) !== "md") return;
      const assetId = session.summary.is_draft ? null : id;
      if (assetId === session.markdownAssetId) return;
      session.markdownExt = module.markdownExtension(assetId);
      session.markdownAssetId = assetId;
      this.configure(session);
    }).catch(error => this.report(error, id));
  }

  private configure(session: TabSession, relabel = false) {
    const locked = session.readOnly || this.frozenTab(session.docId) || this.locks.has(session.docId)
      || (this.shown === session && this.layout?.active_doc !== session.docId);
    const transaction = writingConfiguration(session.editorState, locked, this.prefs.wrap,
      this.prefs.paragraph_spacing !== "compact", this.prefs.typewriter, relabel, session.markdownExt);
    if (!transaction) return;
    if (this.shown === session) this.view.dispatch(transaction);
    else session.editorState = session.editorState.update(transaction).state;
  }

  setPreferences(prefs: Preferences) {
    const relabel = prefs.language !== this.prefs.language;
    const delayChanged = prefs.autosave_ms !== this.prefs.autosave_ms;
    const layoutChanged = prefs.ui_scale !== this.prefs.ui_scale || prefs.text_size !== this.prefs.text_size ||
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
    const tabs = new Map(layout.tabs.map(tab => [tab.doc_id, tab.read_only]));
    for (const id of this.conflicts.keys()) {
      if (!tabs.has(id)) this.clearConflict(id);
    }
    if (data) {
      const session = this.createSession(data, tabs.get(data.summary.id)!, []);
      this.sessions.set(session.docId, session);
      this.summaries.set(session.docId, session.summary);
      this.refreshMarkdown(session);
      if (session.summary.pending && session.summary.path) this.schedule(session);
    }
    for (const [id, session] of this.sessions) {
      const readOnly = tabs.get(id);
      if (readOnly === undefined) {
        clearTimeout(session.timer);
        if (session.pendingChanges.empty) this.sessions.delete(id);
        else this.report(new Error(t("标签关闭时还有编辑尚未暂存。", "A tab closed before its last edit could be saved.")), id);
      } else {
        session.readOnly = readOnly;
        this.configure(session);
      }
    }
    const generation = ++this.activation;
    const id = layout.active_doc;
    if (id === this.shown?.docId) return;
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
      }).catch(error => this.report(error, id));
    }
  }

  private show(session: TabSession | null) {
    if (session === this.shown) return;
    if (this.shown) {
      const previous = this.shown;
      previous.scrollTop = this.view.scrollDOM.scrollTop;
      clearTimeout(this.bookmarkTimer);
      if (this.layout?.tabs.some(tab => tab.doc_id === previous.docId)) {
        void this.queue(previous, () => ipc.bookmark(previous.docId, this.place(previous)))
          .catch(error => this.report(error, previous.docId));
      }
    }
    this.shown = null;
    if (!session) {
      this.view.setState(this.emptyState());
    } else {
      this.configure(session);
      session.lastUsedAt = performance.now();
      this.shown = session;
      this.view.setState(session.editorState);
      const top = session.scrollTop;
      this.view.scrollDOM.scrollTop = top;
      this.view.requestMeasure({ read: () => top, write: value => {
        if (this.shown === session) this.view.scrollDOM.scrollTop = value;
      } });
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

  private createSession(data: DocumentData, readOnly: boolean, remote: Remote[]): TabSession {
    const doc = Text.of(data.body.split("\n"));
    return {
      docId: data.summary.id, docVersion: data.doc_version,
      editorState: writingState(doc, data.place, readOnly, this.prefs.wrap, this.prefs.paragraph_spacing !== "compact",
        this.prefs.typewriter, this.updates, noMarkdown),
      savedBody: doc, pendingChanges: ChangeSet.empty(doc.length), sending: null, summary: data.summary,
      readOnly, scrollTop: data.place.scroll_top, lastUsedAt: performance.now(),
      work: Promise.resolve(), remote, timer: undefined, markdownExt: noMarkdown,
    };
  }

  private load(id: number) {
    const cached = this.sessions.get(id);
    if (cached) return Promise.resolve(cached);
    const current = this.loading.get(id);
    if (current) return current.promise;
    const remote: Remote[] = [];
    const promise = this.loadTail.then(async () => {
      await this.makeRoom();
      const data = await ipc.readDocument(id);
      const tab = this.layout?.tabs.find(tab => tab.doc_id === id);
      const session = this.createSession(data, tab?.read_only ?? true, remote);
      if (tab && !this.disposed) {
        this.sessions.set(id, session);
        this.updateMetadata(data.summary);
        this.refreshMarkdown(session);
        await this.queue(session, () => this.reconcile(session));
        if (session.summary.pending && session.summary.path) this.schedule(session);
      }
      return session;
    }).finally(() => this.loading.delete(id));
    this.loading.set(id, { promise, remote });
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
      await this.queue(victim, async () => {
        await this.stage(victim);
        await this.writeBack(victim, null, true).catch(error => this.report(error, victim.docId));
      });
      if (victim === this.shown || !victim.pendingChanges.empty) return;
      this.sessions.delete(victim.docId);
    }
  }

  private readonly onScroll = () => {
    if (this.shown) {
      this.shown.scrollTop = this.view.scrollDOM.scrollTop;
      this.scheduleBookmark(this.shown);
    }
  };

  private onUpdate(update: ViewUpdate) {
    const session = this.shown;
    if (!session) return;
    session.editorState = update.state;
    if (update.docChanged && this.changeListeners.size) {
      for (const receive of this.changeListeners) receive(session.docId, update.changes, update.state);
    }
    if (update.docChanged && update.transactions.some(tr => tr.docChanged && !tr.annotation(remoteSync))) {
      const wasClean = session.pendingChanges.empty;
      session.pendingChanges = session.pendingChanges.compose(update.changes);
      if (session.sending) session.sending.tail = session.sending.tail.compose(update.changes);
      this.schedule(session);
      if (wasClean !== session.pendingChanges.empty) this.structureChanged();
    }
    if (update.selectionSet && !update.docChanged) this.scheduleBookmark(session);
    if (update.docChanged || update.selectionSet) for (const receive of this.statsListeners) receive();
    if ((update.docChanged || update.selectionSet) && this.cursorListeners.size) {
      // Only a caret that crossed a line boundary can change the highlighted heading.
      const line = update.state.doc.lineAt(update.state.selection.main.head).number;
      if (line !== this.cursorLine) {
        this.cursorLine = line;
        clearTimeout(this.cursorTimer);
        this.cursorTimer = window.setTimeout(() => {
          for (const receive of this.cursorListeners) receive();
        }, 130);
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
    const { anchor, head } = session.editorState.selection.main;
    return {
      cursor_start: anchor,
      cursor_end: head,
      scroll_top: this.shown === session ? this.view.scrollDOM.scrollTop : session.scrollTop,
    };
  }

  private scheduleBookmark(session: TabSession) {
    if (this.frozenTab(session.docId)) return;
    clearTimeout(this.bookmarkTimer);
    this.bookmarkTimer = window.setTimeout(() => {
      if (this.shown !== session || this.frozenTab(session.docId)) return;
      void this.queue(session, () => ipc.bookmark(session.docId, this.place(session)))
        .catch(error => this.report(error, session.docId));
    }, 500);
  }

  private schedule(session: TabSession) {
    clearTimeout(session.timer);
    if (this.frozenTab(session.docId) || this.disposed) return;
    session.timer = window.setTimeout(() => {
      session.timer = undefined;
      void this.save(session.docId, null, true, true).catch(error => this.report(error, session.docId));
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
    const session = this.sessions.get(summary.id);
    if (session) {
      const wasDraft = session.summary.is_draft;
      session.summary = summary;
      if (wasDraft !== summary.is_draft || oldFormat !== this.getFormat(summary.id)) this.refreshMarkdown(session);
    }
    this.metadata(summary);
  }

  discardDeleted(id: number) {
    this.clearConflict(id);
    const session = this.sessions.get(id);
    if (session) clearTimeout(session.timer);
    this.sessions.delete(id);
    this.summaries.delete(id);
    this.draftFormats.delete(id);
    if (this.shown?.docId === id) {
      clearTimeout(this.bookmarkTimer);
      this.shown = null;
      this.view.setState(this.emptyState());
      this.activeChanged();
    }
  }

  patched(record: DocPatched) { this.receive({ kind: "patch", record }); }
  reloaded(record: DocReloaded) { this.receive({ kind: "reload", record }); }

  private receive(remote: Remote) {
    const session = this.sessions.get(remote.record.doc_id);
    if (!session) {
      this.loading.get(remote.record.doc_id)?.remote.push(remote);
      return;
    }
    session.remote.push(remote);
    void this.queue(session, () => this.reconcile(session)).catch(error => this.report(error, session.docId));
  }

  private applyRemote(session: TabSession, changes: ChangeSet, version: number) {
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
    if (this.shown === session) this.view.dispatch(transaction);
    else session.editorState = session.editorState.update(transaction).state;
    if (local.empty !== session.pendingChanges.empty) this.structureChanged();
  }

  private async refresh(session: TabSession) {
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
      void this.save(session.docId, null, false).catch(error => this.report(error, session.docId));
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
        if (this.shown === session) {
          this.view.dispatch(transaction);
          this.view.requestMeasure({ read: () => place.scroll_top, write: top => {
            if (this.shown === session) this.view.scrollDOM.scrollTop = top;
          } });
        } else session.editorState = session.editorState.update(transaction).state;
      } else this.applyRemote(session, changes, current.doc_version);
    }
    this.updateMetadata(current.summary);
  }

  private async reconcile(session: TabSession) {
    if (session.sending) return;
    while (session.remote.length) {
      const next = session.remote[0]!;
      const version = next.record.doc_version;
      if (version > session.docVersion) {
        if (next.kind === "patch" && version === session.docVersion + 1) {
          const { edits, pending, modified } = next.record;
          this.applyRemote(session, ChangeSet.of(edits, session.savedBody.length), version);
          this.updateMetadata({ ...session.summary, pending, modified });
        } else await this.refresh(session);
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
          doc_id: session.docId, base_version: batch.baseVersion, token: batch.token,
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

  async save(id: number, destination: string | null = null, publish = true, automatic = false) {
    const session = this.sessions.get(id);
    if (!session) {
      if (destination === null && this.conflicts.has(id)) return;
      const summary = this.summaries.get(id);
      if (publish && (destination !== null || (summary?.path && summary.pending))) {
        this.updateMetadata(await ipc.publish(id, destination, automatic));
        if (destination !== null) this.clearConflict(id);
      }
      return;
    }
    clearTimeout(session.timer);
    session.timer = undefined;
    await this.queue(session, async () => {
      await this.stage(session);
      if (publish) await this.writeBack(session, destination, automatic);
      await ipc.bookmark(id, this.place(session));
    });
    if (!publish && session.summary.path && session.summary.pending) this.schedule(session);
  }

  private async writeBack(session: TabSession, destination: string | null, automatic: boolean) {
    if (destination === null && (this.conflicts.has(session.docId) || !session.summary.path || !session.summary.pending)) return;
    const version = session.docVersion;
    const saved = await ipc.publish(session.docId, destination, automatic);
    if (version === session.docVersion) this.updateMetadata(saved);
    if (destination !== null && !saved.pending) this.clearConflict(session.docId);
  }

  async resolveConflict(id: number, overwrite: boolean) {
    await this.withLockedTab(id, async () => {
      await this.save(id, null, false);
      if (overwrite) this.updateMetadata(await ipc.overwriteDisk(id));
      else await ipc.reloadDisk(id);
      this.clearConflict(id);
    });
  }

  async withLockedTab<T>(id: number, action: () => Promise<T>) {
    this.locks.set(id, (this.locks.get(id) ?? 0) + 1);
    const current = this.sessions.get(id);
    if (current) this.configure(current);
    try {
      return await action();
    } finally {
      const count = this.locks.get(id)! - 1;
      if (count) this.locks.set(id, count);
      else this.locks.delete(id);
      const session = this.sessions.get(id);
      if (session) this.configure(session);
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
    const results = await Promise.allSettled(targets.map(session => this.save(session.docId, null, !agent, true)));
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
    for (const session of this.sessions.values()) clearTimeout(session.timer);
    this.view.scrollDOM.removeEventListener("scroll", this.onScroll);
    this.view.contentDOM.removeEventListener("paste", this.onPaste, true);
    this.view.destroy();
  }
}
