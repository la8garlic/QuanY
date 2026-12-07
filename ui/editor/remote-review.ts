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
}

function emptyState(): ReviewState {
  return {
    hunks: [], cursor: -1, pulseToken: 0, pulseTimer: undefined, dismissTimer: undefined,
    showPill: false, origin: "viewport", source: null, snapshotSeq: null,
  };
}

export class RemoteReviewTracker {
  private readonly states = new Map<TabId, ReviewState>();
  /** Snapshots are cached so `useSyncExternalStore` sees one identity per real change. */
  private readonly summaries = new Map<TabId, RemoteChangesSummary | null>();
  private readonly listeners = new Set<() => void>();

  constructor(private readonly port: EditorPort) {}

  readonly subscribe = (receive: () => void) => {
    this.listeners.add(receive);
    return () => { this.listeners.delete(receive); };
  };

  attach(tabId: TabId) { this.states.set(tabId, emptyState()); }

  detach(tabId: TabId) {
    this.stopTimers(tabId);
    this.states.delete(tabId);
    this.summaries.delete(tabId);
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
    if (!this.summaries.has(tabId)) this.summaries.set(tabId, this.build(tabId));
    return this.summaries.get(tabId)!;
  }

  private build(tabId: TabId): RemoteChangesSummary | null {
    const session = this.port.sessionOf(tabId);
    const state = this.states.get(tabId);
    if (!session || !state || !state.hunks.length) return null;
    return {
      total: state.hunks.length,
      offscreen: state.hunks.length - this.countVisible(session, state),
      lines: state.hunks.map(hunk => hunk.line),
      cursor: state.cursor,
      showPill: state.showPill,
      origin: state.origin,
      source: state.source,
      snapshotSeq: state.snapshotSeq,
    };
  }

  /** Records a new summary and drops the cached snapshot so subscribers re-read it. */
  private changed(tabId: TabId) {
    this.summaries.delete(tabId);
    for (const receive of this.listeners) receive();
  }

  /** How many of a viewport's hunks actually sit inside the visible vertical range right now. */
  private countVisible(session: TabSession, state: ReviewState) {
    if (this.port.shown() !== session) return 0;
    const view = this.port.view;
    const scroller = view.scrollDOM;
    if (scroller.clientHeight <= 0) return 0;
    const top = Math.max(0, scroller.scrollTop - view.documentPadding.top);
    const bottom = top + scroller.clientHeight;
    const length = view.state.doc.length;
    let visible = 0;
    for (const hunk of state.hunks) {
      const block = view.lineBlockAt(Math.min(hunk.pos, length));
      if (block.bottom > top && block.top < bottom) visible++;
    }
    return visible;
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
  trackRemote(session: TabSession, changes: ChangeSet, doc: Text, meta: RemoteMeta = localMeta) {
    // Defensive: a viewport that was never attached must still be reviewed, never silently dropped.
    let state = this.states.get(session.tabId);
    if (!state) {
      state = emptyState();
      this.states.set(session.tabId, state);
    }
    const hunks = collectChangedHunks(changes, doc);
    if (!hunks.length) return;
    // The cause is sticky: once a batch is known to come from an agent, a later sync pulse must
    // not downgrade the pill (and its compare/revert actions) back to a plain multi-window update.
    if (meta.origin === "agent" || state.origin !== "agent") {
      state.origin = meta.origin;
      state.source = meta.source;
      state.snapshotSeq = meta.snapshotSeq;
    }
    const tone: RemoteTone = state.origin === "agent" ? "agent" : "sync";
    const before = this.signature(state);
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
    }
    if (state.showPill) this.armDismiss(session, state);
    else this.clearDismiss(state);
    // Repainting on every patch would make a remote typing session jittery; only a summary the
    // reader could actually see change is worth a React render.
    if (before !== this.signature(state)) this.changed(session.tabId);
  }

  /** Everything the review pill can display, in one comparable string. */
  private signature(state: ReviewState) {
    return `${state.showPill ? 1 : 0}:${state.origin}:${state.source ?? ""}:${state.snapshotSeq ?? ""}:${state.hunks.map(hunk => hunk.line).join(",")}`;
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
    clearTimeout(state.dismissTimer);
    const lifetime = state.origin === "agent" ? agentPillLifetime : pillLifetime;
    state.dismissTimer = window.setTimeout(() => {
      state.dismissTimer = undefined;
      if (this.port.disposed() || !this.port.exists(session) || !state.showPill) return;
      state.hunks = [];
      state.cursor = -1;
      state.showPill = false;
      // Once the reminder is gone the next change starts from scratch, so a plain multi-window
      // sync after an expired agent pill is announced in its own quieter tone again.
      state.origin = "viewport";
      state.source = null;
      state.snapshotSeq = null;
      this.port.dispatchEffects(session, [setRemoteMarks.of({ lines: [], tone: "sync" })]);
      this.changed(session.tabId);
    }, lifetime);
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
    if (changed) this.changed(session.tabId);
  }

  /** Keeps pending review marks on their own text while the reader keeps typing here. */
  shiftRemote(session: TabSession, update: ViewUpdate) {
    const state = this.states.get(session.tabId);
    if (!state || !state.hunks.length) return;
    let moved = false;
    state.hunks = state.hunks.map(hunk => {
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
    if (moved) this.changed(session.tabId);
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
   * Puts the body from before an agent change back, as one ordinary local edit.
   *
   * The revert is a minimal diff between what the reader sees now and the snapshot, dispatched as
   * `input.restore` inside an isolated undo group: the caret and every untouched line stay put, and
   * the rebuilt text is staged and saved like anything the reader typed themselves.
   */
  async revert(tabId: TabId, read: (session: TabSession, seq: number) => Promise<string>): Promise<boolean> {
    const session = this.port.sessionOf(tabId);
    if (!session || !this.writableNow(session)) return false;
    const seq = this.states.get(tabId)?.snapshotSeq ?? null;
    if (seq === null) return false;
    const body = await read(session, seq);
    if (!this.port.exists(session) || !this.writableNow(session)) return false;
    const changes = snapshotDiff(this.port.view.state.doc, Text.of(body.split("\n")));
    if (!changes.empty) {
      this.port.view.dispatch({ changes, annotations: isolateHistory.of("full"), userEvent: "input.restore" });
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
    this.port.dispatchEffects(session, [
      setRemoteMarks.of({ lines: [], tone: "sync" }),
      clearRemotePulse.of(state.pulseToken),
    ]);
    this.changed(tabId);
  }
}
