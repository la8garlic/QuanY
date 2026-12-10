/**
 * The optimistic document-sync protocol, per viewport.
 *
 * Every keystroke is composed into a `pending` change set, staged to the host as one batch,
 * and only declared saved once the host confirms its version. Two windows editing the same
 * document converge through `applyRemote`, which rebases unsent edits onto the committed
 * version, and through `refresh`, which re-reads the body when a patch cannot be replayed.
 *
 * This module also owns the two exclusion protocols: per-tab/document locks (rename, read-only
 * toggle, delete) and the exit freeze window, during which no viewport may accept an edit.
 */
import { ChangeSet, Text, Transaction } from "@codemirror/state";
import { EditorView, type ViewUpdate } from "@codemirror/view";
import { snapshotDiff } from "../diff";
import { errorText, rawErrorText } from "../i18n";
import { ipc, type DocId, type DocumentData, type Edit, type FlushRequest, type TabId } from "../ipc";
import { remoteSync } from "../writing";
import {
  createSyncState, localMeta, remoteMeta, type EditorPort, type Remote, type RemoteMeta, type SyncState, type TabSession,
} from "./session";

function toEdits(changes: ChangeSet) {
  const edits: Edit[] = [];
  changes.iterChanges((from, to, _newFrom, _newTo, inserted) => {
    edits.push({ from, to, insert: inserted.toString() });
  });
  return edits;
}

export class DocumentSyncController {
  private readonly states = new Map<TabId, SyncState>();
  private readonly locks = new Map<TabId, number>();
  private readonly docLocks = new Map<DocId, number>();
  private readonly missedRefreshTimers = new Map<TabId, number>();
  private readonly activeFlushes = new Map<number, DocId | null>();

  constructor(private readonly port: EditorPort) {}

  /** Every viewport is frozen for a window-wide action (exit, merge, update). */
  get frozen() {
    for (const doc of this.activeFlushes.values()) {
      if (doc === null) return true;
    }
    return false;
  }

  frozenTab(tabId: TabId) {
    if (this.frozen) return true;
    const session = this.port.sessionOf(tabId);
    if (!session) return false;
    for (const doc of this.activeFlushes.values()) {
      if (doc === null || doc === session.docId) return true;
    }
    return false;
  }

  isLocked(tabId: TabId) {
    const docId = this.port.docIdOf(tabId);
    return this.locks.has(tabId) || (docId !== null && this.docLocks.has(docId));
  }

  /** Create the protocol state of a freshly loaded viewport. */
  attach(session: TabSession, data: DocumentData, remote: Remote[]) {
    this.states.set(session.tabId, createSyncState(data, session.editorState.doc, remote));
  }

  detach(tabId: TabId) {
    const state = this.states.get(tabId);
    if (state) clearTimeout(state.timer);
    const missedRefreshTimer = this.missedRefreshTimers.get(tabId);
    if (missedRefreshTimer !== undefined) clearTimeout(missedRefreshTimer);
    this.missedRefreshTimers.delete(tabId);
    this.states.delete(tabId);
  }

  private clearMissedRefresh(tabId: TabId, state: SyncState) {
    const timer = this.missedRefreshTimers.get(tabId);
    if (timer !== undefined) clearTimeout(timer);
    this.missedRefreshTimers.delete(tabId);
    state.missedRefresh = null;
  }

  private expireMissedRefresh(tabId: TabId, state: SyncState) {
    const timer = this.missedRefreshTimers.get(tabId);
    if (timer !== undefined) clearTimeout(timer);
    this.missedRefreshTimers.set(tabId, window.setTimeout(() => {
      this.missedRefreshTimers.delete(tabId);
      if (this.states.get(tabId) === state) state.missedRefresh = null;
    }, 8000));
  }

  dirty(tabId: TabId) {
    const state = this.states.get(tabId);
    return state !== undefined && !state.pending.empty;
  }

  /** True while a viewport still holds edits that are not on disk. */
  hasPending(tabId: TabId) { return this.dirty(tabId); }

  /** Stage-compose one local transaction; called from the editor's update listener. */
  localEdit(session: TabSession, update: ViewUpdate) {
    const state = this.states.get(session.tabId);
    if (!state) return;
    const wasClean = state.pending.empty;
    state.pending = state.pending.compose(update.changes);
    if (state.sending) state.sending.tail = state.sending.tail.compose(update.changes);
    if (state.missedRefresh) state.missedRefresh.tail = state.missedRefresh.tail.compose(update.changes);
    this.port.shiftRemote(session, update);
    this.schedule(session);
    if (wasClean !== state.pending.empty) this.port.structureChanged();
  }

  queue<T>(session: TabSession, task: () => Promise<T>) {
    const state = this.states.get(session.tabId);
    if (!state) return task();
    const next = state.work.then(task);
    state.work = next.then(() => {}, () => {});
    return next;
  }

  /** Stage one viewport without publishing; used when its text must reach the host first. */
  stageOnly(session: TabSession) { return this.queue(session, () => this.stage(session)); }

  /** Stage and publish a viewport that is about to leave the in-memory cache. */
  flush(session: TabSession) {
    return this.queue(session, async () => {
      await this.stage(session);
      await this.writeBack(session, null, true);
    });
  }

  /** Receive a host notification and reconcile it in this viewport's queue order. */
  enqueue(session: TabSession, remote: Remote) {
    const state = this.states.get(session.tabId);
    if (!state) return;
    state.incoming.push(remote);
    void this.queue(session, () => this.reconcile(session)).catch(error => this.port.report(error, session.docId));
  }

  /** Re-arm an existing autosave timer after the delay preference changed. */
  reschedule(session: TabSession) {
    if (this.states.get(session.tabId)?.timer !== undefined) this.schedule(session);
  }

  schedule(session: TabSession) {
    const state = this.states.get(session.tabId);
    if (!state) return;
    clearTimeout(state.timer);
    if (this.frozenTab(session.tabId) || this.port.disposed()) return;
    state.timer = window.setTimeout(() => {
      state.timer = undefined;
      void this.save(session.tabId, null, true, true).catch(error => this.port.report(error, session.docId));
    }, this.port.prefs.autosave_ms);
  }

  /** Stop a queued autosave without touching the protocol queue. */
  cancelSchedule(session: TabSession) {
    const state = this.states.get(session.tabId);
    if (!state) return;
    clearTimeout(state.timer);
    state.timer = undefined;
  }

  private async stage(session: TabSession) {
    const state = this.states.get(session.tabId);
    if (!state || !this.port.exists(session)) return;
    let conflicts = 0;
    for (;;) {
      if (!this.port.exists(session)) return;
      if (!state.sending) {
        await this.reconcile(session);
        if (!this.port.exists(session)) return;
        const changes = state.pending;
        if (changes.empty) return;
        state.sending = {
          changes, baseVersion: state.docVersion, token: crypto.randomUUID(),
          tail: ChangeSet.empty(changes.newLength),
        };
      }
      const batch = state.sending;
      try {
        // Preserve this exact token and batch until the host confirms it or reports a version conflict.
        const result = await ipc.stage({
          doc_id: session.docId, tab_id: session.tabId, base_version: batch.baseVersion, token: batch.token,
          utf16_length: batch.changes.length, edits: toEdits(batch.changes), place: this.port.place(session),
        }, this.port.hasHold(session.docId));
        if (!this.port.exists(session)) return;
        state.savedBody = batch.changes.apply(state.savedBody);
        state.pending = batch.tail;
        state.docVersion = result.doc_version;
        state.sending = null;
        if (!session.summary.pending) this.port.updateMetadata({ ...session.summary, pending: true });
        if (batch.tail.empty) this.port.structureChanged();
      } catch (error) {
        // A batch that failed is no longer in flight. Leaving `sending` set would make
        // `reconcile()` skip every later remote patch forever, so it is cleared on *every*
        // failure — the unsent edits stay safe in `pending` and are simply staged again.
        const conflict = rawErrorText(error).includes("Document version conflict");
        state.sending = null;
        if (!conflict) throw error;
        if (!this.port.exists(session)) return;
        if (++conflicts > 4) throw error;
        await this.reconcile(session);
        if (!this.port.exists(session)) return;
        if (state.docVersion === batch.baseVersion) await this.refresh(session);
      }
    }
  }

  /** Stage and publish one viewport. */
  async save(tabId: TabId, destination: string | null = null, publish = true, automatic = false) {
    const session = this.port.sessionOf(tabId);
    const docId = session?.docId ?? this.port.docIdOf(tabId);
    if (docId === null) return;
    if (!session) {
      if (destination === null && this.port.hasConflict(docId)) return;
      const summary = this.port.summaryOf(docId);
      if (publish && (destination !== null || (summary?.path && summary.pending))) {
        this.port.updateMetadata(await ipc.publish(docId, destination, automatic));
        if (destination !== null) this.port.clearConflict(docId);
      }
      return;
    }
    const state = this.states.get(tabId);
    if (!state) return;
    clearTimeout(state.timer);
    state.timer = undefined;
    await this.queue(session, async () => {
      await this.stage(session);
      if (!this.port.exists(session)) return;
      if (publish) {
        await this.writeBack(session, destination, automatic);
        this.clearMissedRefresh(tabId, state);
      }
      if (!this.port.exists(session)) return;
      await ipc.bookmarkTab(tabId, this.port.place(session));
    });
    if (!publish && this.port.exists(session) && session.summary.path && session.summary.pending) this.schedule(session);
  }

  /** Stage every viewport of a document, then publish the document once. */
  async saveDoc(docId: DocId, destination: string | null = null, publish = true, automatic = false) {
    const tabIds = (this.port.layout()?.tabs ?? []).filter(tab => tab.doc_id === docId).map(tab => tab.tab_id);
    for (const tabId of tabIds) await this.save(tabId, null, false, automatic);
    if (!publish) return;
    const session = [...this.port.sessions()].find(candidate => candidate.docId === docId);
    if (session) {
      await this.queue(session, () => this.writeBack(session, destination, automatic));
      return;
    }
    const summary = this.port.summaryOf(docId);
    if (destination === null && (this.port.hasConflict(docId) || !summary?.path || !summary.pending)) return;
    this.port.updateMetadata(await ipc.publish(docId, destination, automatic));
    if (destination !== null) this.port.clearConflict(docId);
  }

  private async writeBack(session: TabSession, destination: string | null, automatic: boolean) {
    const state = this.states.get(session.tabId);
    if (!state || !this.port.exists(session)) return;
    if (destination === null && (this.port.hasConflict(session.docId) || !session.summary.path || !session.summary.pending)) return;
    const version = state.docVersion;
    const saved = await ipc.publish(session.docId, destination, automatic);
    if (!this.port.exists(session)) return;
    if (version === state.docVersion) this.port.updateMetadata(saved);
    if (destination !== null && !saved.pending) this.port.clearConflict(session.docId);
  }

  async resolveConflict(docId: DocId, overwrite: boolean) {
    await this.withLockedDoc(docId, async () => {
      await this.saveDoc(docId, null, false);
      if (overwrite) this.port.updateMetadata(await ipc.overwriteDisk(docId));
      else await ipc.reloadDisk(docId);
      this.port.clearConflict(docId);
    });
  }

  async withLockedTab<T>(tabId: TabId, action: () => Promise<T>) {
    this.locks.set(tabId, (this.locks.get(tabId) ?? 0) + 1);
    const current = this.port.sessionOf(tabId);
    if (current) this.port.configure(current);
    this.port.structureChanged();
    try {
      return await action();
    } finally {
      const count = (this.locks.get(tabId) ?? 1) - 1;
      if (count) this.locks.set(tabId, count);
      else this.locks.delete(tabId);
      const session = this.port.sessionOf(tabId);
      if (session) this.port.configure(session);
      this.port.structureChanged();
    }
  }

  /** Freeze every viewport of a document while a document-level action runs. */
  async withLockedDoc<T>(docId: DocId, action: () => Promise<T>) {
    this.docLocks.set(docId, (this.docLocks.get(docId) ?? 0) + 1);
    for (const session of this.port.sessions()) {
      if (session.docId === docId) this.port.configure(session);
    }
    this.port.structureChanged();
    try {
      return await action();
    } finally {
      const count = (this.docLocks.get(docId) ?? 1) - 1;
      if (count) this.docLocks.set(docId, count);
      else this.docLocks.delete(docId);
      for (const session of this.port.sessions()) if (session.docId === docId) this.port.configure(session);
      this.port.structureChanged();
    }
  }

  async prepareExit(request: FlushRequest) {
    const agent = request.reason === "agent-document";
    this.activeFlushes.set(request.request_id, agent ? request.doc_id : null);
    if (!agent || this.port.activeId() === request.doc_id) this.port.clearBookmarkTimer();
    const targets = [...this.port.sessions()].filter(session =>
      request.reason !== "agent-document" || session.docId === request.doc_id);
    for (const session of agent ? targets : [...this.port.sessions()]) {
      this.cancelSchedule(session);
      this.port.configure(session);
    }
    this.port.structureChanged();
    const results = await Promise.allSettled(targets.map(session => this.save(session.tabId, null, !agent, true)));
    const failed = results.findIndex(result => result.status === "rejected");
    const result = results[failed];
    const error = result?.status === "rejected" ? errorText(result.reason) : null;
    if (error) this.port.report(error, targets[failed]!.docId);
    await ipc.flushDone({ request_id: request.request_id, error });
  }

  finishExit(requestId: number) {
    if (!this.activeFlushes.has(requestId)) return;
    const target = this.activeFlushes.get(requestId)!;
    this.activeFlushes.delete(requestId);
    for (const session of this.port.sessions()) {
      if (target !== null && session.docId !== target) continue;
      this.port.configure(session);
      if (this.frozenTab(session.tabId)) continue;
      const state = this.states.get(session.tabId);
      if (state && (!state.pending.empty || (session.summary.path && session.summary.pending))) this.schedule(session);
    }
    this.port.structureChanged();
  }

  private applyRemote(session: TabSession, changes: ChangeSet, version: number, meta: RemoteMeta = localMeta) {
    const state = this.states.get(session.tabId);
    if (!state) return;
    const docBefore = this.docOf(session);
    const local = state.pending;
    // Place the committed remote changes first, then rebase unsent edits onto that version.
    const display = changes.map(local, true);
    state.pending = local.map(changes);
    state.savedBody = changes.apply(state.savedBody);
    state.docVersion = version;
    if (state.missedRefresh) state.missedRefresh.tail = state.missedRefresh.tail.compose(display);
    const transaction = {
      changes: display,
      annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
    };
    if (this.port.shown() === session) {
      const view = this.port.view;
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
        // The document can shrink between the dispatch and this frame, so the anchor is clamped
        // to what is still there before it is measured.
        read: () => view.lineBlockAt(Math.min(mappedPos, view.state.doc.length)).top + pad + offsetInBlock,
        write: top => {
          if (this.port.shown() === session) {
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
    this.port.trackRemote(session, display, this.docOf(session), meta, docBefore);
    if (local.empty !== state.pending.empty) this.port.structureChanged();
  }

  private docOf(session: TabSession) {
    return this.port.shown() === session ? this.port.view.state.doc : session.editorState.doc;
  }

  private async refresh(session: TabSession, meta: RemoteMeta = localMeta) {
    const state = this.states.get(session.tabId);
    if (!state || !this.port.exists(session)) return;
    const current = await ipc.readDocument(session.docId);
    if (!this.port.exists(session)) return;
    if (current.doc_version < state.docVersion) return;
    const external = current.external_version !== null && current.external_version > state.docVersion;
    const body = Text.of(current.body.split("\n"));
    if (external && !state.pending.empty) {
      // Keep the entire local draft when the disk reload raced unsent keystrokes.
      state.pending = snapshotDiff(body, session.editorState.doc);
      state.savedBody = body;
      state.docVersion = current.doc_version;
      this.clearMissedRefresh(session.tabId, state);
      this.port.addHold(session.docId);
      this.port.externalConflict({ doc_id: session.docId, path: current.summary.path!, disk_modified: null, missing: false });
      void this.save(session.tabId, null, false).catch(error => this.port.report(error, session.docId));
    } else {
      const changes = snapshotDiff(state.savedBody, body);
      if (external) {
        const docBefore = this.docOf(session);
        const place = this.port.place(session);
        const transaction = {
          changes,
          selection: { anchor: Math.min(place.cursor_start, body.length), head: Math.min(place.cursor_end, body.length) },
          annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
        };
        state.savedBody = body;
        state.pending = ChangeSet.empty(body.length);
        state.docVersion = current.doc_version;
        this.clearMissedRefresh(session.tabId, state);
        session.scrollSnapshot = null;
        if (session.scrollPos !== null) session.scrollPos = Math.min(session.scrollPos, body.length);
        if (this.port.shown() === session) {
          this.port.view.dispatch(transaction);
          const pos = session.scrollPos;
          if (pos !== null && pos > 0) {
            this.port.view.dispatch({
              effects: EditorView.scrollIntoView(pos, { y: "start", yMargin: 0 }),
              annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
            });
          } else {
            this.port.view.requestMeasure({ read: () => place.scroll_top, write: top => {
              if (this.port.shown() === session) this.port.view.scrollDOM.scrollTop = top;
            } });
          }
        } else session.editorState = session.editorState.update(transaction).state;
        if (!changes.empty) {
          this.port.trackRemote(session, changes, this.docOf(session), meta, docBefore);
        }
      } else {
        const fromVersion = state.docVersion;
        const prevSavedBody = state.savedBody;
        const localPending = state.pending;
        this.applyRemote(session, changes, current.doc_version, meta);
        if (meta.origin === "viewport" && current.doc_version > fromVersion) {
          state.missedRefresh = {
            fromVersion,
            toVersion: current.doc_version,
            savedBody: prevSavedBody,
            localPending,
            tail: ChangeSet.empty(this.docOf(session).length),
            patches: [],
          };
          this.expireMissedRefresh(session.tabId, state);
        } else {
          this.clearMissedRefresh(session.tabId, state);
        }
      }
    }
    this.port.updateMetadata(current.summary);
  }

  async reconcile(session: TabSession) {
    const state = this.states.get(session.tabId);
    if (!state || state.sending || !this.port.exists(session)) return;
    while (state.incoming.length) {
      if (!this.port.exists(session)) return;
      const next = state.incoming[0]!;
      const version = next.record.doc_version;
      try {
        if (version > state.docVersion && state.missedRefresh) this.clearMissedRefresh(session.tabId, state);
        if (version > state.docVersion) {
          const meta = remoteMeta(next);
          if (next.kind === "patch" && version === state.docVersion + 1) {
            const { edits, pending, modified } = next.record;
            let changes: ChangeSet | null = null;
            try {
              changes = ChangeSet.of(edits, state.savedBody.length);
            } catch {
              changes = null;
            }
            if (changes) {
              this.applyRemote(session, changes, version, meta);
              this.port.updateMetadata({ ...session.summary, pending, modified });
            } else {
              await this.refresh(session, meta);
            }
          } else {
            await this.refresh(session, meta);
          }
        } else if (state.missedRefresh && version > state.missedRefresh.fromVersion && version <= state.missedRefresh.toVersion) {
          const meta = remoteMeta(next);
          const missed = state.missedRefresh;
          if (next.kind === "patch" && version === missed.fromVersion + 1) {
            let patchChanges: ChangeSet | null = null;
            try {
              patchChanges = ChangeSet.of(next.record.edits, missed.savedBody.length);
            } catch {
              patchChanges = null;
            }
            if (patchChanges) {
              const display = patchChanges.map(missed.localPending, true);
              const docBefore = missed.localPending.apply(missed.savedBody);
              missed.savedBody = patchChanges.apply(missed.savedBody);
              missed.localPending = missed.localPending.map(patchChanges);
              missed.fromVersion = version;
              if (meta.origin !== "viewport") missed.patches.push({ display, docBefore, meta });
              if (missed.fromVersion >= missed.toVersion) {
                if (missed.patches.length > 0) {
                  this.port.replayMissedRemote(session, missed.patches, missed.tail);
                }
                this.clearMissedRefresh(session.tabId, state);
              }
            } else {
              if (meta.origin !== "viewport") this.port.promoteRemoteMeta(session, meta);
              this.clearMissedRefresh(session.tabId, state);
            }
          } else {
            if (meta.origin !== "viewport") this.port.promoteRemoteMeta(session, meta);
            this.clearMissedRefresh(session.tabId, state);
          }
        }
      } finally {
        state.incoming.shift();
      }
    }
  }
}
