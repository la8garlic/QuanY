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

function makeHarness(initialBody: string, opts: { shown?: boolean; readOnly?: boolean } = {}) {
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

test("background tab does not arm 30s dismissTimer until tab becomes visible", () => {
  timers.clear();
  const h = makeHarness("hello", { shown: false });
  h.applyAgentEdits([{ from: 0, to: 5, insert: "HELLO" }], "agent", 1);

  const dismissTimers = () => [...timers.values()].filter(t => t.delay === 30_000);
  assert.equal(dismissTimers().length, 0);
  assert.equal(h.tracker.getSummary(h.tabId)?.showPill, true);

  // User switches back to the tab -> syncVisibility arms the 30s dismiss timer
  h.setShown(true);
  h.tracker.syncVisibility(h.session as never);
  assert.equal(dismissTimers().length, 1);

  // Firing the dismiss timer clears the pill when visible
  dismissTimers()[0]!.fn();
  assert.equal(h.tracker.getSummary(h.tabId), null);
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
