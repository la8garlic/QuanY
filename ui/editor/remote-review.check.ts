import assert from "node:assert/strict";
import { test } from "node:test";
import { ChangeSet, EditorState, Text, Transaction, type StateEffect } from "@codemirror/state";
import "../test-hooks.mjs";

interface ScheduledTimer {
  id: number;
  delay: number;
  fn: () => void;
  cleared: boolean;
}

let nextTimerId = 1;
const timers = new Map<number, ScheduledTimer>();

(globalThis as Record<string, unknown>).window = {
  setTimeout(fn: () => void, delay = 0) {
    const id = nextTimerId++;
    timers.set(id, { id, delay, fn, cleared: false });
    return id;
  },
  clearTimeout(id?: number) {
    if (id !== undefined) timers.delete(id);
  },
  __TAURI__: {
    core: { invoke: async () => null, Channel: class {} },
    webviewWindow: { getCurrentWebviewWindow: () => ({ label: "main", listen: async () => () => {} }) },
  },
};

const { RemoteReviewTracker } = await import("./remote-review.ts");
const { asDocId, asTabId } = await import("../ipc.ts");

function makeHarness(initialBody: string, opts: { shown?: boolean; readOnly?: boolean; pumpShift?: boolean } = {}) {
  const tabId = asTabId(1);
  const docId = asDocId(10);
  let editorState = EditorState.create({ doc: initialBody });
  let isShown = opts.shown ?? true;
  let isDead = false;
  let isAlive = true;
  const dispatchedEffects: StateEffect<unknown>[][] = [];

  const session = {
    tabId,
    docId,
    get editorState() { return editorState; },
    set editorState(next: EditorState) { editorState = next; },
    summary: { id: docId, name: "test.md", path: "C:\\test.md", is_draft: false, encoding: "utf-8" as const, pending: false, modified: 0 },
    readOnly: opts.readOnly ?? false,
    scrollTop: 0,
    scrollPos: 0,
    scrollSnapshot: null,
    viewLine: 1,
    lastUsedAt: 0,
    markdownExt: [],
  };

  const view = {
    get state() { return editorState; },
    scrollDOM: { clientHeight: 0, scrollTop: 0 },
    documentPadding: { top: 0 },
    lineBlockAt() { return { top: 0, bottom: 0, from: 0, to: 0 }; },
    dispatch(spec: { changes?: ChangeSet | { from: number; to?: number; insert?: string }; effects?: readonly StateEffect<unknown>[] }) {
      const tr = editorState.update(spec);
      editorState = tr.state;
      if (spec.effects?.length) dispatchedEffects.push([...spec.effects]);
      if (opts.pumpShift && !tr.changes.empty) {
        tracker.shiftRemote(session as never, { changes: tr.changes, state: editorState } as never);
      }
      return tr;
    },
  };

  const port = {
    view,
    prefs: {} as never,
    shown: () => (isShown ? session : null),
    layout: () => null,
    activeId: () => (isShown ? docId : null),
    sessionOf: (id: typeof tabId) => (id === tabId && isAlive ? session : undefined),
    sessions: () => (isAlive ? [session] : []),
    docIdOf: (id: typeof tabId) => (id === tabId ? docId : null),
    summaryOf: () => session.summary,
    place: () => ({ cursor_start: 0, cursor_end: 0, scroll_top: 0, scroll_pos: 0 }),
    configure: () => {},
    dispatchEffects: (_s: typeof session, effects: readonly StateEffect<unknown>[]) => {
      dispatchedEffects.push([...effects]);
    },
    structureChanged: () => {},
    report: () => {},
    updateMetadata: () => {},
    exists: (s: typeof session) => !isDead && isAlive && s === session,
    disposed: () => isDead,
    isLocked: () => false,
    isFrozenTab: () => false,
    hasConflict: () => false,
    hasHold: () => false,
    addHold: () => {},
    externalConflict: () => {},
    clearConflict: () => {},
    trackRemote: () => {},
    shiftRemote: () => {},
    stopRemoteTimers: () => {},
    clearBookmarkTimer: () => {},
  };

  const tracker = new RemoteReviewTracker(port as never);
  tracker.attach(tabId);

  function applyAgentEdits(edits: { from: number; to: number; insert: string }[], source = "agent", snapshotSeq: number | null = 1) {
    const docBefore = editorState.doc;
    const changes = ChangeSet.of(edits, docBefore.length);
    editorState = editorState.update({ changes, annotations: Transaction.addToHistory.of(false) }).state;
    tracker.trackRemote(session as never, changes, editorState.doc, { origin: "agent", source, snapshotSeq }, docBefore);
  }

  function applyUserEdits(edits: { from: number; to: number; insert: string }[]) {
    const changes = ChangeSet.of(edits, editorState.doc.length);
    const tr = editorState.update({ changes });
    editorState = tr.state;
    tracker.shiftRemote(session as never, { changes: tr.changes, state: editorState } as never);
  }

  return {
    tabId,
    session,
    tracker,
    dispatchedEffects,
    docText: () => editorState.doc.toString(),
    setShown: (v: boolean) => { isShown = v; },
    applyAgentEdits,
    applyUserEdits,
  };
}

test("surgical revert removes only two agent edits and preserves independent user edit at EOF", async () => {
  timers.clear();
  const h = makeHarness("alpha\nbeta\ngamma\ndelta");
  // Two disjoint agent edits in the middle/top
  h.applyAgentEdits([
    { from: 0, to: 5, insert: "ALPHA_AI" },
    { from: 11, to: 16, insert: "GAMMA_AI" },
  ], "claude", 10);
  assert.equal(h.docText(), "ALPHA_AI\nbeta\nGAMMA_AI\ndelta");

  // Independent user edit at EOF
  h.applyUserEdits([{ from: h.docText().length, to: h.docText().length, insert: "\nINDEPENDENT" }]);
  assert.equal(h.docText(), "ALPHA_AI\nbeta\nGAMMA_AI\ndelta\nINDEPENDENT");

  const ok = await h.tracker.revert(h.tabId, async () => {
    throw new Error("should not read full snapshot when inverse spans are available");
  });
  assert.equal(ok, true);
  assert.equal(h.docText(), "alpha\nbeta\ngamma\ndelta\nINDEPENDENT");
  assert.equal(h.tracker.getSummary(h.tabId), null);
});

test("surgical revert preserves overlapping user edit while reverting untouched agent span", async () => {
  timers.clear();
  const h = makeHarness("first line\nsecond line\nthird line");
  h.applyAgentEdits([
    { from: 0, to: 5, insert: "FIRST_AI" },
    { from: 23, to: 28, insert: "THIRD_AI" },
  ]);
  // User edits inside the first agent span ("FIRST_AI" -> "FIRST_USER")
  h.applyUserEdits([{ from: 6, to: 8, insert: "USER" }]);
  assert.equal(h.docText(), "FIRST_USER line\nsecond line\nTHIRD_AI line");

  const ok = await h.tracker.revert(h.tabId);
  assert.equal(ok, true);
  // First span kept user's edit; second untouched span reverted back to "third"
  assert.equal(h.docText(), "FIRST_USER line\nsecond line\nthird line");
});

test("surgical revert refuses to wipe user edits when all agent spans were modified", async () => {
  timers.clear();
  const h = makeHarness("hello world");
  h.applyAgentEdits([{ from: 0, to: 5, insert: "HELLO_AI" }], "claude", 5);
  // User modifies inside the only agent span
  h.applyUserEdits([{ from: 6, to: 8, insert: "HUMAN" }]);
  const beforeRevert = h.docText();
  assert.equal(beforeRevert, "HELLO_HUMAN world");

  assert.equal(h.tracker.getSummary(h.tabId)?.canRevert, false);
  const ok = await h.tracker.revert(h.tabId, async () => "hello world");
  assert.equal(ok, false);
  assert.equal(h.docText(), beforeRevert);
});

test("multi-patch agent revert undoes consecutive disjoint and overlapping batches in reverse order", async () => {
  timers.clear();
  const h = makeHarness("line1\nline2\nline3");
  // Batch 1 edits line1 and line2
  h.applyAgentEdits([
    { from: 0, to: 5, insert: "ONE_A" },
    { from: 6, to: 11, insert: "TWO_A" },
  ], "agent", 1);
  // User adds an independent suffix
  h.applyUserEdits([{ from: h.docText().length, to: h.docText().length, insert: "\nUSER_END" }]);
  // Batch 2 refines line1 (contained in batch 1) and edits line3
  h.applyAgentEdits([
    { from: 0, to: 5, insert: "ONE_B" },
    { from: 12, to: 17, insert: "THREE_B" },
  ], "agent", 2);

  assert.equal(h.docText(), "ONE_B\nTWO_A\nTHREE_B\nUSER_END");
  assert.equal(h.tracker.snapshotSeq(h.tabId), 1);

  const ok = await h.tracker.revert(h.tabId);
  assert.equal(ok, true);
  assert.equal(h.docText(), "line1\nline2\nline3\nUSER_END");
});

test("surgical revert handles agent deletion followed by user edit at EOF", async () => {
  timers.clear();
  const h = makeHarness("keep\ndelete_me");
  h.applyAgentEdits([{ from: 4, to: 14, insert: "" }], "agent", 3);
  assert.equal(h.docText(), "keep");
  h.applyUserEdits([{ from: 4, to: 4, insert: "\nINDEPENDENT" }]);
  assert.equal(h.docText(), "keep\nINDEPENDENT");

  const ok = await h.tracker.revert(h.tabId);
  assert.equal(ok, true);
  assert.equal(h.docText(), "keep\ndelete_me\nINDEPENDENT");
});

test("an agent pill never arms a timer, so a long review is never cleared behind the reader", () => {
  timers.clear();
  const h = makeHarness("hello");
  h.applyAgentEdits([{ from: 0, to: 5, insert: "HELLO" }], "agent", 1);
  // Only the short highlight pulse is allowed; nothing may count down to clearing the review.
  const dismissTimers = () => [...timers.values()].filter(t => t.delay !== 1700);
  assert.equal(dismissTimers().length, 0, "an agent review arms no dismiss timer at all");
  assert.equal(h.tracker.getSummary(h.tabId)?.showPill, true);
  assert.equal(h.tracker.getSummary(h.tabId)?.total, 1);

  // Leaving and re-entering the tab must not start one either.
  h.setShown(false);
  h.tracker.syncVisibility(h.session as never);
  h.setShown(true);
  h.tracker.syncVisibility(h.session as never);
  assert.equal(dismissTimers().length, 0, "visibility changes arm no timer for an agent pill");
  assert.equal(h.tracker.getSummary(h.tabId)?.total, 1);

  // The same holds for a tab that was in the background when the agent wrote.
  const background = makeHarness("hello", { shown: false });
  background.applyAgentEdits([{ from: 0, to: 5, insert: "HELLO" }], "agent", 1);
  assert.equal(dismissTimers().length, 0, "a background agent tab arms no timer either");
  assert.equal(background.tracker.getSummary(background.tabId)?.showPill, true);
});

test("a plain multi-window sync still steps aside after ten seconds", () => {
  timers.clear();
  const h = makeHarness("hello");
  const changes = ChangeSet.of([{ from: 0, to: 5, insert: "HELLO" }], h.session.editorState.doc.length);
  h.session.editorState = h.session.editorState.update({ changes }).state;
  h.tracker.trackRemote(h.session as never, changes, h.session.editorState.doc, {
    origin: "viewport", source: null, snapshotSeq: null,
  });
  assert.equal(h.tracker.getSummary(h.tabId)?.showPill, true);

  const dismissTimers = () => [...timers.values()].filter(t => t.delay === 10_000);
  assert.equal(dismissTimers().length, 1, "a plain sync keeps its ten-second lifetime");
  dismissTimers()[0]!.fn();
  assert.equal(h.tracker.getSummary(h.tabId), null);
});

test("acceptCurrentHunk drops one hunk, keeps its agent text, and leaves the other revertable", () => {
  timers.clear();
  const h = makeHarness("a1\nb2\nc3\nd4\ne5\nf6\ng7\nh8");
  h.applyAgentEdits([
    { from: 0, to: 2, insert: "A1_AI" },
    { from: 18, to: 20, insert: "G7_AI" },
  ], "claude", 3);
  const summary = h.tracker.getSummary(h.tabId);
  assert.equal(summary?.total, 2);
  assert.equal(summary?.activeHunk?.line, 1);
  assert.equal(summary?.activeHunk?.canRevert, true);
  assert.equal(summary?.activeHunk?.insertedPreview, "A1_AI");
  assert.equal(summary?.activeHunk?.originalPreview, "a1");

  assert.equal(h.tracker.acceptCurrentHunk(h.tabId), true);
  assert.equal(h.docText(), "A1_AI\nb2\nc3\nd4\ne5\nf6\nG7_AI\nh8");
  const rest = h.tracker.getSummary(h.tabId);
  assert.equal(rest?.total, 1);
  assert.equal(rest?.activeHunk?.line, 7);

  // The accepted hunk is out of reach, the remaining one still reverts.
  assert.equal(h.tracker.revertCurrentHunk(h.tabId), true);
  assert.equal(h.docText(), "A1_AI\nb2\nc3\nd4\ne5\nf6\ng7\nh8");
  assert.equal(h.tracker.getSummary(h.tabId), null);
});

test("acceptCurrentHunk targets the hunk the reader jumped to", () => {
  timers.clear();
  const h = makeHarness("a1\nb2\nc3\nd4\ne5\nf6\ng7\nh8");
  h.applyAgentEdits([
    { from: 0, to: 2, insert: "A1_AI" },
    { from: 18, to: 20, insert: "G7_AI" },
  ], "claude", 3);
  h.tracker.jump(h.tabId, 1);
  h.tracker.jump(h.tabId, 1);
  assert.equal(h.tracker.getSummary(h.tabId)?.activeHunk?.line, 7);
  assert.equal(h.tracker.acceptCurrentHunk(h.tabId), true);
  assert.equal(h.docText(), "A1_AI\nb2\nc3\nd4\ne5\nf6\nG7_AI\nh8");
  const rest = h.tracker.getSummary(h.tabId);
  assert.equal(rest?.total, 1);
  assert.equal(rest?.activeHunk?.line, 1);
});

test("revertCurrentHunk restores one hunk and leaves another hunk and a user edit alone", async () => {
  timers.clear();
  const h = makeHarness("a1\nb2\nc3\nd4\ne5\nf6\ng7\nh8");
  h.applyAgentEdits([
    { from: 0, to: 2, insert: "A1_AI" },
    { from: 18, to: 20, insert: "G7_AI" },
  ], "claude", 5);
  h.applyUserEdits([{ from: h.docText().length, to: h.docText().length, insert: "\nUSER" }]);
  assert.equal(h.docText(), "A1_AI\nb2\nc3\nd4\ne5\nf6\nG7_AI\nh8\nUSER");

  assert.equal(h.tracker.revertCurrentHunk(h.tabId), true);
  assert.equal(h.docText(), "a1\nb2\nc3\nd4\ne5\nf6\nG7_AI\nh8\nUSER");
  const rest = h.tracker.getSummary(h.tabId);
  assert.equal(rest?.total, 1);
  assert.equal(rest?.activeHunk?.line, 7);

  // The full revert still works on what is left, and the user's own suffix survives it.
  assert.equal(await h.tracker.revert(h.tabId), true);
  assert.equal(h.docText(), "a1\nb2\nc3\nd4\ne5\nf6\ng7\nh8\nUSER");
  assert.equal(h.tracker.getSummary(h.tabId), null);
});

test("revertCurrentHunk refuses when the reader already typed over that hunk", () => {
  timers.clear();
  const h = makeHarness("hello world");
  h.applyAgentEdits([{ from: 0, to: 5, insert: "HELLO_AI" }], "claude", 5);
  h.applyUserEdits([{ from: 6, to: 8, insert: "HUMAN" }]);
  assert.equal(h.docText(), "HELLO_HUMAN world");
  const before = h.docText();
  assert.equal(h.tracker.revertCurrentHunk(h.tabId), false);
  assert.equal(h.docText(), before);
  assert.equal(h.tracker.getSummary(h.tabId)?.total, 1);
});

test("snapshot fallback works only when no inverse spans and no local edits occurred", async () => {
  timers.clear();
  const h = makeHarness("original");
  // Track without docBefore (simulating full reload without inverse spans)
  const docBefore = Text.of(["original"]);
  const changes = ChangeSet.of([{ from: 0, to: 8, insert: "rewritten" }], docBefore.length);
  h.session.editorState = h.session.editorState.update({ changes }).state;
  h.tracker.trackRemote(h.session as never, changes, h.session.editorState.doc, {
    origin: "agent", source: "agent", snapshotSeq: 9,
  });

  // If user edits locally, snapshot fallback refuses so user edits are not wiped
  h.applyUserEdits([{ from: 9, to: 9, insert: " + user" }]);
  assert.equal(await h.tracker.revert(h.tabId, async () => "original"), false);
  assert.equal(h.docText(), "rewritten + user");

  // Fresh reload without local edits uses snapshot fallback cleanly
  const h2 = makeHarness("original");
  const changes2 = ChangeSet.of([{ from: 0, to: 8, insert: "rewritten" }], 8);
  h2.session.editorState = h2.session.editorState.update({ changes: changes2 }).state;
  h2.tracker.trackRemote(h2.session as never, changes2, h2.session.editorState.doc, {
    origin: "agent", source: "agent", snapshotSeq: 9,
  });
  assert.equal(await h2.tracker.revert(h2.tabId, async () => "original"), true);
  assert.equal(h2.docText(), "original");
});

test("revertCurrentHunk does not double-shift or throw when view.dispatch synchronously calls shiftRemote", () => {
  timers.clear();
  // Shrinking hunk 1 via deletion then restoring it grows the document past its pre-revert length,
  // which previously threw RangeError on the second mapPos pass when EditorPump called shiftRemote.
  const h = makeHarness("first_very_long_deleted_line\nb2\nc3\nd4\ne5\nf6\ng7\nh8", { pumpShift: true });
  h.applyAgentEdits([
    { from: 0, to: 28, insert: "x" },
    { from: 44, to: 46, insert: "G7_AI" },
  ], "claude", 5);
  assert.equal(h.docText(), "x\nb2\nc3\nd4\ne5\nf6\nG7_AI\nh8");
  assert.equal(h.tracker.getSummary(h.tabId)?.total, 2);

  assert.equal(h.tracker.revertCurrentHunk(h.tabId), true);
  assert.equal(h.docText(), "first_very_long_deleted_line\nb2\nc3\nd4\ne5\nf6\nG7_AI\nh8");
  const rest = h.tracker.getSummary(h.tabId);
  assert.equal(rest?.total, 1);
  assert.equal(rest?.activeHunk?.line, 7);
  assert.equal(rest?.activeHunk?.canRevert, true);

  assert.equal(h.tracker.revertCurrentHunk(h.tabId), true);
  assert.equal(h.docText(), "first_very_long_deleted_line\nb2\nc3\nd4\ne5\nf6\ng7\nh8");
  assert.equal(h.tracker.getSummary(h.tabId), null);
});

test("revertCurrentHunk reverts Batch 2 refining Batch 1 in the same hunk", () => {
  timers.clear();
  const h = makeHarness("alpha\nb2\nc3\nd4\ne5\nf6\ng7");
  h.applyAgentEdits([{ from: 0, to: 5, insert: "BETA_1" }], "claude", 1);
  h.applyAgentEdits([
    { from: 0, to: 6, insert: "GAMMA_2" },
    { from: 22, to: 24, insert: "G7_AI" },
  ], "claude", 2);
  assert.equal(h.docText(), "GAMMA_2\nb2\nc3\nd4\ne5\nf6\nG7_AI");

  const summary = h.tracker.getSummary(h.tabId);
  assert.equal(summary?.activeHunk?.canRevert, true);
  assert.equal(summary?.activeHunk?.originalPreview, "alpha");
  assert.equal(summary?.activeHunk?.insertedPreview, "GAMMA_2");

  assert.equal(h.tracker.revertCurrentHunk(h.tabId), true);
  assert.equal(h.docText(), "alpha\nb2\nc3\nd4\ne5\nf6\nG7_AI");
  const rest = h.tracker.getSummary(h.tabId);
  assert.equal(rest?.total, 1);
  assert.equal(rest?.activeHunk?.line, 7);
  assert.equal(h.tracker.revertCurrentHunk(h.tabId), true);
  assert.equal(h.docText(), "alpha\nb2\nc3\nd4\ne5\nf6\ng7");
});

test("revertCurrentHunk restores two consecutive deletions in the same hunk in original order", () => {
  timers.clear();
  const h = makeHarness("ONE TWO THREE\nb2\nc3\nd4\ne5\nf6\ng7");
  // Batch 1 deletes "ONE " at start, then Batch 2 deletes "TWO " at the same offset.
  h.applyAgentEdits([{ from: 0, to: 4, insert: "" }], "claude", 1);
  assert.equal(h.docText(), "TWO THREE\nb2\nc3\nd4\ne5\nf6\ng7");
  h.applyAgentEdits([{ from: 0, to: 4, insert: "" }], "claude", 2);
  assert.equal(h.docText(), "THREE\nb2\nc3\nd4\ne5\nf6\ng7");

  const summary = h.tracker.getSummary(h.tabId);
  assert.equal(summary?.activeHunk?.canRevert, true);
  assert.equal(summary?.activeHunk?.originalPreview, "ONE TWO");

  assert.equal(h.tracker.revertCurrentHunk(h.tabId), true);
  assert.equal(h.docText(), "ONE TWO THREE\nb2\nc3\nd4\ne5\nf6\ng7");
  assert.equal(h.tracker.getSummary(h.tabId), null);
});

test("originalPreview reconstructs multi-span hunk in forward order and notifies on active hunk taint", () => {
  timers.clear();
  const h = makeHarness("one and two\nb2\nc3\nd4\ne5\nf6\ng7");
  h.applyAgentEdits([
    { from: 0, to: 3, insert: "ONE" },
    { from: 8, to: 11, insert: "TWO" },
    { from: 24, to: 26, insert: "G7_AI" },
  ], "claude", 1);
  const first = h.tracker.getSummary(h.tabId);
  assert.equal(first?.activeHunk?.originalPreview, "one and two");
  assert.equal(first?.activeHunk?.insertedPreview, "ONE and TWO");

  let notifications = 0;
  const unsubscribe = h.tracker.subscribe(() => { notifications++; });
  // Same-length replacement inside the first span taints only that span while keeping the second span
  // in the hunk (or tainting the whole hunk if single-span), triggering a subscriber update.
  h.applyUserEdits([{ from: 0, to: 3, insert: "USR" }, { from: 8, to: 11, insert: "END" }]);
  unsubscribe();
  assert.ok(notifications > 0, "tainting the active hunk notifies subscribers");
  const after = h.tracker.getSummary(h.tabId);
  assert.equal(after?.activeHunk?.canRevert, false);
  assert.equal(after?.canRevert, true, "second hunk is still revertable");
});

test("acceptCurrentHunk on snapshot-fallback disables later full revert", async () => {
  timers.clear();
  const body = "one\na\nb\nc\nd\ne\ntwo";
  const h = makeHarness(body);
  const changes = ChangeSet.of([
    { from: 0, to: 3, insert: "ONE_AI" },
    { from: 14, to: 17, insert: "TWO_AI" },
  ], body.length);
  h.session.editorState = h.session.editorState.update({ changes }).state;
  h.tracker.trackRemote(h.session as never, changes, h.session.editorState.doc, {
    origin: "agent", source: "claude", snapshotSeq: 9,
  });
  assert.equal(h.tracker.getSummary(h.tabId)?.total, 2);
  assert.equal(h.tracker.getSummary(h.tabId)?.canRevert, true);

  assert.equal(h.tracker.acceptCurrentHunk(h.tabId), true);
  assert.equal(h.tracker.getSummary(h.tabId)?.total, 1);
  assert.equal(h.tracker.getSummary(h.tabId)?.canRevert, false);
  assert.equal(await h.tracker.revert(h.tabId, async () => "one\na\nb\nc\nd\ne\ntwo"), false);
  assert.equal(h.docText(), "ONE_AI\na\nb\nc\nd\ne\nTWO_AI");
});
