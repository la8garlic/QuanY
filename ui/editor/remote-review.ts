/**
 * Remote/agent change review, one state per viewport.
 *
 * A viewport remembers every hunk it has not reviewed yet, where the reader last jumped,
 * how long the pill should stay up, and who caused the change. All of that used to be a
 * dozen loose fields on `TabSession`, which made the pool's update path hard to reason about.
 * This tracker owns it and exposes a cached summary so React can subscribe by tab id.
 */
import { isolateHistory } from "@codemirror/commands";
import { ChangeSet, Text, Transaction, type StateEffect } from "@codemirror/state";
import { EditorView, type ViewUpdate } from "@codemirror/view";
import { collectChangedHunks, snapshotDiff, type RemoteHunk } from "../diff";
import type { ChangeOrigin, TabId } from "../ipc";
import { clearRemotePulse, remoteSync, setRemoteMarks, setRemotePulse, type RemoteTone } from "../writing";
import { localMeta, type EditorPort, type RemoteMeta, type TabSession } from "./session";
import { canSurgicallyRevert, selectHunkSpans, shiftBatchesForAgent, shiftBatchesForEdit, simulateBatchRevert, taintOrphanSpans, type AgentBatch, type AgentSpan } from "./agent-span-algebra";
import { makeReviewSummary, preview, summarySignature, type ActiveHunk, type RemoteChangesSummary } from "./review-summary";
export type { ActiveHunk, RemoteChangesSummary } from "./review-summary";
export type { AgentBatch, AgentSpan } from "./agent-span-algebra";

/** A single viewport never tracks more than this many pending remote hunks. */
const maxRemoteHunks = 64;
/** Two hunks this close to each other are the same place as far as the reader is concerned. */
const hunkMergeDistance = 2;
const pulseDuration = 1700;
/** How long a plain multi-window sync pill stays up before it steps out of the reader's way. */
const pillLifetime = 10_000;
const maxAgentBatchChars = 256_000;
interface ReviewState {
  /** Remote/agent hunks this viewport has not reviewed yet, in ascending document order. */
  hunks: RemoteHunk[];
  /** Index of the hunk the reader last jumped to, or `-1` before the first jump. */
  cursor: number;
  pulseToken: number;
  pulseTimer: number | undefined;
  dismissTimer: number | undefined;
  showPill: boolean;
  /** Who caused the changes this viewport has not reviewed yet. */
  origin: ChangeOrigin;
  /** The agent that authored them, when it declared a source. */
  source: string | null;
  /** Snapshot of the body before the change, when the host kept one. */
  snapshotSeq: number | null;
  /** Per-batch inverse spans for surgical revert without clobbering user edits. */
  agentBatches: AgentBatch[];
  /** True if any local or non-agent edit happened after an agent change. */
  localEditsAfterAgent: boolean;
}

function emptyState(): ReviewState {
  return {
    hunks: [], cursor: -1, pulseToken: 0, pulseTimer: undefined, dismissTimer: undefined,
    showPill: false, origin: "viewport", source: null, snapshotSeq: null,
    agentBatches: [], localEditsAfterAgent: false,
  };
}

function canRevertNow(state: ReviewState): boolean {
  if (state.origin !== "agent" && state.agentBatches.length === 0) return false;
  if (state.agentBatches.some(b => b.spans.length > 0)) return canSurgicallyRevert(state.agentBatches);
  return !state.localEditsAfterAgent && state.snapshotSeq !== null;
}

function compactAgentBatches(state: ReviewState) {
  const chars = () => state.agentBatches.reduce((total, batch) => total + batch.spans.reduce((sum, span) => sum + span.inserted.length + span.original.length, 0), 0);
  while (state.agentBatches.length && (state.agentBatches[0]!.spans.every(span => span.tainted || span.accepted) || chars() > maxAgentBatchChars)) {
    if (state.agentBatches[0]!.spans.some(span => span.accepted)) state.localEditsAfterAgent = true;
    for (const batch of state.agentBatches) for (const span of batch.spans) {
      const ref = span.containedIn;
      if (!ref) continue;
      if (ref.batchIndex === 0 && !(span.tainted || span.accepted)) {
        span.tainted = true; span.original = ""; span.inserted = ""; span.containedIn = undefined;
      } else if (ref.batchIndex > 0) ref.batchIndex--;
    }
    state.agentBatches.shift();
  }
}

export class RemoteReviewTracker {
  private readonly states = new Map<TabId, ReviewState>();
  /** Snapshots are cached so `useSyncExternalStore` sees one identity per real change. */
  private readonly summaries = new Map<TabId, RemoteChangesSummary | null>();
  private readonly lastSignatures = new Map<TabId, string>();
  private readonly visibleCounts = new Map<TabId, number>();
  private readonly measuring = new Set<TabId>();
  private readonly listeners = new Set<() => void>();
  private reverting = false;

  constructor(private readonly port: EditorPort) {}

  readonly subscribe = (receive: () => void) => {
    this.listeners.add(receive);
    return () => { this.listeners.delete(receive); };
  };

  attach(tabId: TabId) {
    this.measuring.delete(tabId);
    this.states.set(tabId, emptyState());
    this.summaries.delete(tabId);
    this.lastSignatures.delete(tabId);
    this.visibleCounts.delete(tabId);
  }

  detach(tabId: TabId) {
    this.stopTimers(tabId);
    this.measuring.delete(tabId);
    this.states.delete(tabId);
    this.summaries.delete(tabId);
    this.lastSignatures.delete(tabId);
    this.visibleCounts.delete(tabId);
  }

  stopTimers(tabId: TabId) {
    const state = this.states.get(tabId);
    if (!state) return;
    clearTimeout(state.pulseTimer);
    clearTimeout(state.dismissTimer);
    state.pulseTimer = undefined;
    state.dismissTimer = undefined;
  }

  /** Snapshot of the body before the change, or `null` when the host kept none. */
  snapshotSeq(tabId: TabId) { return this.states.get(tabId)?.snapshotSeq ?? null; }

  /** Unreviewed remote changes of one viewport, or `null` when there is nothing to review. */
  getSummary(tabId: TabId): RemoteChangesSummary | null {
    if (!this.summaries.has(tabId)) {
      const summary = this.build(tabId);
      this.summaries.set(tabId, summary);
      this.lastSignatures.set(tabId, summarySignature(summary));
    }
    return this.summaries.get(tabId)!;
  }

  private build(tabId: TabId, liveDoc?: Text, reuseActive?: ActiveHunk | null): RemoteChangesSummary | null {
    const session = this.port.sessionOf(tabId);
    const state = this.states.get(tabId);
    if (!session || !state || !state.hunks.length) return null;
    return makeReviewSummary(
      state.hunks.length,
      state.hunks.length - this.countVisible(session, state),
      state.hunks.map(hunk => hunk.line),
      state.cursor,
      state.showPill,
      state.origin,
      state.source,
      state.snapshotSeq,
      canRevertNow(state),
      reuseActive && reuseActive.index === this.hunkIndex(state)
        ? { ...reuseActive, line: state.hunks[reuseActive.index]!.line, endLine: state.hunks[reuseActive.index]!.endLine }
        : this.activeHunk(state, session, liveDoc),
    );
  }

  /** The hunk the per-hunk buttons act on, with a one-line preview of what it replaced. */
  private activeHunk(state: ReviewState, session: TabSession, liveDoc?: Text): ActiveHunk | null {
    const index = this.hunkIndex(state);
    const hunk = index < 0 ? undefined : state.hunks[index];
    if (!hunk) return null;
    const doc = liveDoc ?? (this.port.shown() === session ? this.port.view.state.doc : session.editorState.doc);
    const from = Math.max(0, Math.min(hunk.pos, doc.length));
    const to = Math.max(from, Math.min(hunk.endPos, doc.length));
    // Reconstruct the pre-agent text in forward order via reverse-batch simulation so multi-batch
    // edits and consecutive deletions preview the exact text a per-hunk revert will restore.
    const { keys } = selectHunkSpans(state, hunk);
    const sim = keys.size > 0
      ? simulateBatchRevert(state.agentBatches, doc, (b, s) => keys.has(`${b}:${s}`))
      : null;
    let original = "";
    if (sim && !sim.changes.empty) {
      const origFrom = sim.changes.mapPos(from, -1);
      const origTo = sim.changes.mapPos(to, 1);
      original = sim.workingDoc.sliceString(origFrom, origTo);
    }
    return {
      index,
      line: hunk.line,
      endLine: hunk.endLine,
      canRevert: Boolean(sim && !sim.changes.empty),
      originalPreview: preview(original),
      insertedPreview: preview(doc.sliceString(from, to)),
    };
  }

  /** The hunk index per-hunk actions target: the cursor's, or the first while it is unset. */
  private hunkIndex(state: ReviewState) {
    if (!state.hunks.length) return -1;
    return state.cursor < 0 ? 0 : Math.min(state.cursor, state.hunks.length - 1);
  }

  /** Records a new summary and notifies subscribers. */
  private changed(tabId: TabId, liveDoc?: Text) {
    const summary = this.build(tabId, liveDoc);
    this.summaries.set(tabId, summary);
    this.lastSignatures.set(tabId, summarySignature(summary));
    for (const receive of this.listeners) receive();
  }

  /** Updates the cached summary and notifies subscribers only when visible pill data changed. */
  private syncIfChanged(tabId: TabId, before: string, liveDoc?: Text, reuseActive?: ActiveHunk | null) {
    const summary = this.build(tabId, liveDoc, reuseActive);
    const after = summarySignature(summary);
    if (before !== after) {
      this.summaries.set(tabId, summary);
      this.lastSignatures.set(tabId, after);
      for (const receive of this.listeners) receive();
    }
  }

  /** How many of a viewport's hunks actually sit inside the visible vertical range right now. */
  private countVisible(session: TabSession, state: ReviewState) {
    if (this.port.shown() !== session) return 0;
    const tabId = session.tabId;
    const view = this.port.view;
    const hunks = state.hunks.slice();
    const measure = () => {
      if (this.port.shown() !== session) return 0;
      const scroller = view.scrollDOM;
      if (!scroller || scroller.clientHeight <= 0) return 0;
      const top = Math.max(0, scroller.scrollTop - (view.documentPadding?.top ?? 0));
      const bottom = top + scroller.clientHeight;
      let visible = 0;
      for (const hunk of hunks) {
        const block = view.lineBlockAt(Math.min(hunk.pos, view.state.doc.length));
        if (block.bottom > top && block.top < bottom) visible++;
      }
      return visible;
    };
    if (typeof view.requestMeasure !== "function") {
      const visible = measure();
      this.visibleCounts.set(tabId, visible);
      return visible;
    }
    if (!this.measuring.has(tabId) && !this.visibleCounts.has(tabId)) {
      this.measuring.add(tabId);
      view.requestMeasure({
        read: measure,
        write: visible => {
          this.measuring.delete(tabId);
          this.visibleCounts.set(tabId, visible);
          this.syncVisibility(session);
          const before = this.lastSignatures.get(tabId) ?? "";
          this.syncIfChanged(tabId, before);
        },
      });
    }
    return this.visibleCounts.get(tabId) ?? 0;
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
  trackRemote(session: TabSession, changes: ChangeSet, doc: Text, meta: RemoteMeta = localMeta, docBefore?: Text) {
    // Defensive: a viewport that was never attached must still be reviewed, never silently dropped.
    let state = this.states.get(session.tabId);
    if (!state) {
      state = emptyState();
      this.states.set(session.tabId, state);
    }
    const hunks = collectChangedHunks(changes, doc);
    if (!hunks.length) return;
    const before = this.lastSignatures.get(session.tabId) ?? "";
    if (meta.origin === "agent") {
      const newSpans: AgentSpan[] = [];
      if (docBefore) {
        changes.iterChanges((fromA, toA, fromB, toB, inserted) => {
          newSpans.push({
            from: fromB,
            to: toB,
            inserted: inserted.toString(),
            original: docBefore.sliceString(fromA, toA),
            tainted: false,
          });
        });
      }
      if (state.agentBatches.length > 0) {
        if (newSpans.length > 0) shiftBatchesForAgent(state.agentBatches, changes, state.agentBatches.length);
        else shiftBatchesForEdit(state.agentBatches, changes);
      }
      state.agentBatches.push({ source: meta.source, snapshotSeq: meta.snapshotSeq, spans: newSpans });
      compactAgentBatches(state);
      state.origin = "agent";
      state.source = meta.source;
      // Preserve the earliest pre-agent snapshot so multi-patch snapshot fallback doesn't lose earlier patches.
      state.snapshotSeq = state.snapshotSeq ?? meta.snapshotSeq;
    } else {
      if (state.agentBatches.length > 0) shiftBatchesForEdit(state.agentBatches, changes);
      if (state.origin === "agent") {
        state.localEditsAfterAgent = true;
      } else {
        state.origin = meta.origin;
        state.source = meta.source;
        state.snapshotSeq = meta.snapshotSeq;
      }
    }
    const tone: RemoteTone = state.origin === "agent" ? "agent" : "sync";
    // Existing hunks follow the new patch first, so a long remote typing session keeps collapsing
    // onto the same place instead of growing one hunk per keystroke.
    const candidates = [
      ...state.hunks.map(hunk => this.snapHunk({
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
    state.hunks = merged.slice(0, maxRemoteHunks);
    if (state.cursor >= state.hunks.length) state.cursor = -1;
    const total = state.hunks.length;
    const offscreen = total - this.countVisible(session, state);
    state.showPill = tone === "agent" || offscreen > 0 || total >= 2;
    if (this.port.shown() === session) {
      this.pulse(session, state, this.hunkLines(doc, hunks), meta.origin === "agent" ? "agent" : "sync");
      this.port.dispatchEffects(session, [setRemoteMarks.of({
        lines: state.showPill ? this.hunkLines(doc, state.hunks) : [],
        tone,
      })]);
      if (state.showPill) this.armDismiss(session, state);
      else this.clearDismiss(state);
    } else {
      // Background tabs must never start counting down their review pill before the user sees them.
      this.clearDismiss(state);
    }
    // Repainting on every patch would make a remote typing session jittery; only a summary the
    // reader could actually see change is worth a React render.
    this.syncIfChanged(session.tabId, before, doc);
  }

  /**
   * Replays patches that arrived after a fallback `refresh()` already updated the editor text
   * and recorded hunks at `toVersion`. Only the newly replayed batches are shifted against each
   * other and against `tail`, avoiding out-of-range `mapPos` on post-refresh hunks or double-
   * shifting pre-existing batches.
   */
  replayMissedRemote(
    session: TabSession,
    patches: readonly { display: ChangeSet; docBefore: Text; meta: RemoteMeta }[],
    tail: ChangeSet,
  ) {
    if (!patches.length) return;
    let state = this.states.get(session.tabId);
    if (!state) {
      state = emptyState();
      this.states.set(session.tabId, state);
    }
    const before = this.lastSignatures.get(session.tabId) ?? "";
    const replayedBatches: AgentBatch[] = [];
    for (const patch of patches) {
      if (patch.meta.origin === "agent") {
        const newSpans: AgentSpan[] = [];
        patch.display.iterChanges((fromA, toA, fromB, toB, inserted) => {
          newSpans.push({
            from: fromB,
            to: toB,
            inserted: inserted.toString(),
            original: patch.docBefore.sliceString(fromA, toA),
            tainted: false,
          });
        });
        if (replayedBatches.length > 0) {
          if (newSpans.length > 0) shiftBatchesForAgent(replayedBatches, patch.display, replayedBatches.length);
          else shiftBatchesForEdit(replayedBatches, patch.display);
        }
        replayedBatches.push({
          source: patch.meta.source,
          snapshotSeq: patch.meta.snapshotSeq,
          spans: newSpans,
        });
        state.origin = "agent";
        state.source = patch.meta.source;
        state.snapshotSeq = state.snapshotSeq ?? patch.meta.snapshotSeq;
      } else {
        if (replayedBatches.length > 0) shiftBatchesForEdit(replayedBatches, patch.display);
        if (state.origin === "agent") {
          state.localEditsAfterAgent = true;
        } else {
          state.origin = patch.meta.origin;
          state.source = patch.meta.source;
          state.snapshotSeq = patch.meta.snapshotSeq;
        }
      }
    }
    if (!tail.empty) {
      if (replayedBatches.length > 0) shiftBatchesForEdit(replayedBatches, tail);
      if (state.origin === "agent") state.localEditsAfterAgent = true;
    }
    if (replayedBatches.length > 0) {
      const baseIndex = state.agentBatches.length;
      if (baseIndex > 0) {
        for (const batch of replayedBatches) {
          for (const span of batch.spans) {
            if (span.containedIn) span.containedIn.batchIndex += baseIndex;
          }
        }
      }
      state.agentBatches.push(...replayedBatches);
      compactAgentBatches(state);
    }
    if (!state.hunks.length) {
      this.syncIfChanged(session.tabId, before);
      return;
    }
    const tone: RemoteTone = state.origin === "agent" ? "agent" : "sync";
    const total = state.hunks.length;
    const offscreen = total - this.countVisible(session, state);
    state.showPill = tone === "agent" || offscreen > 0 || total >= 2;
    if (this.port.shown() === session) {
      const doc = this.port.view.state.doc;
      this.port.dispatchEffects(session, [setRemoteMarks.of({
        lines: state.showPill ? this.hunkLines(doc, state.hunks) : [],
        tone,
      })]);
      if (state.showPill) this.armDismiss(session, state);
      else this.clearDismiss(state);
      this.syncIfChanged(session.tabId, before, doc);
    } else {
      this.clearDismiss(state);
      this.syncIfChanged(session.tabId, before);
    }
  }

  /** Attributes a previously unattributed refresh (e.g. conflict race) once its metadata arrives. */
  promoteRemoteMeta(session: TabSession, meta: RemoteMeta) {
    const state = this.states.get(session.tabId);
    if (!state || !state.hunks.length) return;
    const before = this.lastSignatures.get(session.tabId) ?? "";
    if (meta.origin === "agent") {
      state.origin = "agent";
      state.source = meta.source;
      state.snapshotSeq = state.snapshotSeq ?? meta.snapshotSeq;
    } else if (state.origin !== "agent") {
      state.origin = meta.origin;
      state.source = meta.source;
      state.snapshotSeq = meta.snapshotSeq;
    }
    const tone: RemoteTone = state.origin === "agent" ? "agent" : "sync";
    const total = state.hunks.length;
    const offscreen = total - this.countVisible(session, state);
    state.showPill = tone === "agent" || offscreen > 0 || total >= 2;
    if (this.port.shown() === session) {
      const doc = this.port.view.state.doc;
      this.port.dispatchEffects(session, [setRemoteMarks.of({
        lines: state.showPill ? this.hunkLines(doc, state.hunks) : [],
        tone,
      })]);
      if (state.showPill) this.armDismiss(session, state);
      else this.clearDismiss(state);
      this.syncIfChanged(session.tabId, before, doc);
    } else {
      this.clearDismiss(state);
      this.syncIfChanged(session.tabId, before);
    }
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

  private dispatch(session: TabSession, effects: readonly StateEffect<unknown>[]) {
    this.port.dispatchEffects(session, effects);
  }

  private pulse(session: TabSession, state: ReviewState, positions: readonly number[], tone: RemoteTone) {
    if (!positions.length) return;
    clearTimeout(state.pulseTimer);
    const token = ++state.pulseToken;
    this.dispatch(session, [setRemotePulse.of({ lines: [...positions], token, tone })]);
    state.pulseTimer = window.setTimeout(() => {
      state.pulseTimer = undefined;
      if (this.port.disposed() || !this.port.exists(session)) return;
      this.dispatch(session, [clearRemotePulse.of(token)]);
    }, pulseDuration);
  }

  private armDismiss(session: TabSession, state: ReviewState) {
    // An agent rewrite is the one change the reader must not miss, and a long draft takes longer
    // to read than any timer is worth: its pill and its line marks stay until the reader accepts,
    // reverts, closes them, or the document is closed and reloaded.
    if (state.origin === "agent") {
      this.clearDismiss(state);
      return;
    }
    clearTimeout(state.dismissTimer);
    if (this.port.shown() !== session) {
      state.dismissTimer = undefined;
      return;
    }
    state.dismissTimer = window.setTimeout(() => {
      state.dismissTimer = undefined;
      if (this.port.disposed() || !this.port.exists(session) || this.port.shown() !== session || !state.showPill) return;
      state.hunks = [];
      state.cursor = -1;
      state.showPill = false;
      // Once the reminder is gone the next change starts from scratch, so a plain multi-window
      // sync after an expired pill is announced in its own quieter tone again.
      state.origin = "viewport";
      state.source = null;
      state.snapshotSeq = null;
      state.agentBatches = [];
      state.localEditsAfterAgent = false;
      this.port.dispatchEffects(session, [setRemoteMarks.of({ lines: [], tone: "sync" })]);
      this.changed(session.tabId);
    }, pillLifetime);
  }

  private clearDismiss(state: ReviewState) {
    clearTimeout(state.dismissTimer);
    state.dismissTimer = undefined;
  }

  /** A viewport that has just become visible re-evaluates what the reader can actually see. */
  syncVisibility(session: TabSession) {
    const state = this.states.get(session.tabId);
    if (!state || this.port.shown() !== session || !state.hunks.length) return;
    const total = state.hunks.length;
    const showPill = state.origin === "agent" || total - this.countVisible(session, state) > 0 || total >= 2;
    const changed = showPill !== state.showPill;
    state.showPill = showPill;
    this.port.dispatchEffects(session, [setRemoteMarks.of({
      lines: showPill ? this.hunkLines(this.port.view.state.doc, state.hunks) : [],
      tone: state.origin === "agent" ? "agent" : "sync",
    })]);
    if (showPill) this.armDismiss(session, state);
    else this.clearDismiss(state);
    if (changed) this.changed(session.tabId);
  }

  /** Keeps pending review marks and inverse agent spans mapped while the reader keeps typing here. */
  shiftRemote(session: TabSession, update: Pick<ViewUpdate, "changes" | "state">) {
    if (this.reverting) return;
    const state = this.states.get(session.tabId);
    if (!state) return;
    const before = this.lastSignatures.get(session.tabId) ?? "";
    const previousActive = this.summaries.get(session.tabId)?.activeHunk ?? null;
    const activeHunk = previousActive && state.hunks[previousActive.index];
    let canReuseActive = Boolean(previousActive && activeHunk);
    if (canReuseActive) update.changes.iterChangedRanges((from, to) => {
      if (activeHunk!.pos < activeHunk!.endPos) {
        if (from < activeHunk!.endPos && to > activeHunk!.pos || from === to && from > activeHunk!.pos && from < activeHunk!.endPos) canReuseActive = false;
      } else if (from <= activeHunk!.pos && to >= activeHunk!.pos && from !== to) canReuseActive = false;
    });
    if (!update.changes.empty) this.visibleCounts.delete(session.tabId);
    if (!update.changes.empty && (state.origin === "agent" || state.snapshotSeq !== null || state.agentBatches.length > 0)) {
      state.localEditsAfterAgent = true;
    }
    if (state.agentBatches.length > 0) shiftBatchesForEdit(state.agentBatches, update.changes);
    if (state.hunks.length) {
      state.hunks = state.hunks.map(hunk => this.snapHunk({
        pos: update.changes.mapPos(hunk.pos, 1),
        endPos: update.changes.mapPos(hunk.endPos, 1),
        line: hunk.line,
        endLine: hunk.endLine,
      }, update.state.doc));
    }
    // The pill deliberately stays up: someone mid-sentence should not lose a reminder they have
    // not read yet just because they kept typing.
    this.syncIfChanged(session.tabId, before, update.state.doc, canReuseActive ? previousActive : undefined);
  }

  /**
   * Centres the next (or previous) hunk. Only the scroll position moves — never the selection —
   * so a reader typing elsewhere keeps both their caret and their draft exactly where they were.
   */
  jump(tabId: TabId, step: 1 | -1) {
    const session = this.port.sessionOf(tabId);
    const state = this.states.get(tabId);
    if (!session || !state || !state.hunks.length || this.port.shown() !== session) return;
    const total = state.hunks.length;
    state.cursor = state.cursor < 0
      ? (step > 0 ? 0 : total - 1)
      : (state.cursor + step + total) % total;
    const hunk = state.hunks[state.cursor]!;
    const pos = Math.min(hunk.pos, this.port.view.state.doc.length);
    this.port.view.dispatch({
      effects: EditorView.scrollIntoView(pos, { y: "center" }),
      annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
    });
    this.pulse(session, state, this.hunkLines(this.port.view.state.doc, [hunk]), state.origin === "agent" ? "agent" : "sync");
    if (state.showPill) this.armDismiss(session, state);
    this.changed(tabId);
  }

  /**
   * Accepts the hunk the reader is looking at: the agent's text stays, its review mark goes, and
   * the inverse spans that produced it can never be reverted afterwards.
   */
  acceptCurrentHunk(tabId: TabId): boolean {
    const session = this.port.sessionOf(tabId);
    const state = this.states.get(tabId);
    if (!session || !state) return false;
    const index = this.hunkIndex(state);
    if (index < 0) return false;
    const hunk = state.hunks[index]!;
    const hasTrackedSpans = state.agentBatches.some(batch => batch.spans.length > 0);
    for (const span of selectHunkSpans(state, hunk).spans) { span.accepted = true; span.original = ""; span.inserted = ""; }
    if (!hasTrackedSpans) state.localEditsAfterAgent = true;
    taintOrphanSpans(state);
    compactAgentBatches(state);
    state.hunks = state.hunks.filter((_, position) => position !== index);
    this.settleAfterHunk(tabId, session, state, index);
    return true;
  }

  /**
   * Reverts exactly one hunk back to the text the agent replaced.
   *
   * Only the inverse spans that still hold what the agent inserted are applied, as one composed
   * isolated edit — so every other hunk and every independent user edit stays put. The remaining
   * hunks and spans are then mapped over that edit.
   */
  revertCurrentHunk(tabId: TabId): boolean {
    const session = this.port.sessionOf(tabId);
    if (!session || !this.writableNow(session)) return false;
    const state = this.states.get(tabId);
    if (!state) return false;
    const index = this.hunkIndex(state);
    if (index < 0) return false;
    const hunk = state.hunks[index]!;
    const doc = this.port.view.state.doc;
    const { spans, keys } = selectHunkSpans(state, hunk);
    if (!keys.size) return false;
    const { changes } = simulateBatchRevert(state.agentBatches, doc, (b, s) => keys.has(`${b}:${s}`));
    if (changes.empty) return false;
    for (const span of spans) { span.accepted = true; span.original = ""; span.inserted = ""; }
    taintOrphanSpans(state);
    compactAgentBatches(state);
    try {
      this.reverting = true;
      this.port.view.dispatch({
        changes,
        annotations: isolateHistory.of("full"),
        userEvent: "input.restore",
      });
    } finally {
      this.reverting = false;
    }
    // Everything still pending follows the text this revert just moved.
    shiftBatchesForEdit(state.agentBatches, changes);
    const next = this.port.view.state.doc;
    state.hunks = state.hunks
      .filter((_, position) => position !== index)
      .map(other => this.snapHunk({
        pos: changes.mapPos(other.pos, 1),
        endPos: changes.mapPos(other.endPos, 1),
        line: other.line,
        endLine: other.endLine,
      }, next));
    this.settleAfterHunk(tabId, session, state, index);
    return true;
  }

  /** Re-anchors the pill on the hunk that took the removed one's place, or clears it entirely. */
  private settleAfterHunk(tabId: TabId, session: TabSession, state: ReviewState, removed: number) {
    if (!state.hunks.length) {
      this.clear(tabId);
      return;
    }
    const tone: RemoteTone = state.origin === "agent" ? "agent" : "sync";
    const doc = this.port.shown() === session ? this.port.view.state.doc : session.editorState.doc;
    state.cursor = Math.min(removed, state.hunks.length - 1);
    state.showPill = true;
    this.port.dispatchEffects(session, [setRemoteMarks.of({
      lines: this.hunkLines(doc, state.hunks),
      tone,
    })]);
    // Scrolling and pulsing only make sense on the viewport the reader is actually looking at.
    if (this.port.shown() === session) {
      const hunk = state.hunks[state.cursor]!;
      this.port.view.dispatch({
        effects: EditorView.scrollIntoView(Math.min(hunk.pos, doc.length), { y: "center" }),
        annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
      });
      this.pulse(session, state, this.hunkLines(doc, [hunk]), tone);
    }
    this.armDismiss(session, state);
    this.changed(tabId);
  }

  /**
   * Reverts pending agent edits as one isolated local edit while preserving independent user edits.
   *
   * Uses tracked per-batch inverse spans whenever available: any span still matching what the
   * agent inserted (and not overlapped by user edits) is restored to its `original` text in
   * reverse batch order, leaving all independent user edits intact. Snapshot fallback is used
   * only when no inverse spans were tracked and no subsequent local edits occurred.
   */
  async revert(tabId: TabId, read?: (session: TabSession, seq: number) => Promise<string>): Promise<boolean> {
    const session = this.port.sessionOf(tabId);
    if (!session || !this.writableNow(session)) return false;
    const state = this.states.get(tabId);
    if (!state) return false;
    const hasTrackedSpans = state.agentBatches.some(batch => batch.spans.length > 0);
    if (hasTrackedSpans) {
      const { changes: totalChanges } = simulateBatchRevert(state.agentBatches, this.port.view.state.doc);
      if (totalChanges.empty) return false;
      try {
        this.reverting = true;
        this.port.view.dispatch({ changes: totalChanges, annotations: isolateHistory.of("full"), userEvent: "input.restore" });
      } finally {
        this.reverting = false;
      }
      this.clear(tabId);
      return true;
    }

    const seq = state.snapshotSeq;
    if (seq === null || state.localEditsAfterAgent || !read) return false;
    const body = await read(session, seq);
    if (!this.port.exists(session) || !this.writableNow(session)) return false;
    if (this.states.get(tabId) !== state || state.localEditsAfterAgent || state.snapshotSeq !== seq
      || state.agentBatches.some(batch => batch.spans.length > 0)) return false;
    const changes = snapshotDiff(this.port.view.state.doc, Text.of(body.split("\n")));
    if (!changes.empty) {
      try {
        this.reverting = true;
        this.port.view.dispatch({ changes, annotations: isolateHistory.of("full"), userEvent: "input.restore" });
      } finally {
        this.reverting = false;
      }
    }
    this.clear(tabId);
    return true;
  }

  /** Still the visible viewport, readable, and not frozen or locked mid-action. */
  private writableNow(session: TabSession) {
    return this.port.shown() === session && !session.readOnly
      && !this.port.isFrozenTab(session.tabId) && !this.port.isLocked(session.tabId);
  }

  clear(tabId: TabId) {
    const session = this.port.sessionOf(tabId);
    const state = this.states.get(tabId);
    if (!session || !state) return;
    this.clearDismiss(state);
    clearTimeout(state.pulseTimer);
    state.pulseTimer = undefined;
    state.hunks = [];
    state.cursor = -1;
    state.showPill = false;
    state.origin = "viewport";
    state.source = null;
    state.snapshotSeq = null;
    state.agentBatches = [];
    state.localEditsAfterAgent = false;
    this.port.dispatchEffects(session, [
      setRemoteMarks.of({ lines: [], tone: "sync" }),
      clearRemotePulse.of(state.pulseToken),
    ]);
    this.changed(tabId);
  }
}
