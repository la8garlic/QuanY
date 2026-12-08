import assert from "node:assert/strict";
import { test } from "node:test";
import { ChangeSet, EditorState, Text } from "@codemirror/state";
import "../test-hooks.mjs";

type InvokeHandler = (name: string, args?: Record<string, unknown>) => Promise<unknown>;
let invokeHandler: InvokeHandler = async () => null;

(globalThis as Record<string, unknown>).window = {
  setTimeout,
  clearTimeout,
  __TAURI__: {
    core: {
      invoke: (name: string, args?: Record<string, unknown>) => invokeHandler(name, args),
      Channel: class {},
    },
    webviewWindow: {
      getCurrentWebviewWindow: () => ({ label: "main", listen: async () => () => {} }),
    },
  },
};

const { DocumentSyncController } = await import("./sync-controller.ts");
const { RemoteReviewTracker } = await import("./remote-review.ts");
const { asDocId, asTabId } = await import("../ipc.ts");

function makeSyncHarness(initialBody: string) {
  const tabId = asTabId(1);
  const docId = asDocId(42);
  let editorState = EditorState.create({ doc: initialBody });
  let alive = true;
  let shown = true;
  const configured: boolean[] = [];
  const reports: unknown[] = [];

  const session = {
    tabId,
    docId,
    get editorState() { return editorState; },
    set editorState(next: EditorState) { editorState = next; },
    summary: { id: docId, name: "doc.md", path: "C:\\doc.md", is_draft: false, encoding: "utf-8" as const, pending: false, modified: 0 },
    readOnly: false,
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
    lineBlockAtHeight: () => ({ top: 0, bottom: 0, from: 0, to: 0 }),
    lineBlockAt: () => ({ top: 0, bottom: 0, from: 0, to: 0 }),
    requestMeasure: () => {},
    dispatch(spec: { changes?: ChangeSet; effects?: readonly unknown[] }) {
      const tr = editorState.update(spec as never);
      editorState = tr.state;
      return tr;
    },
  };

  let review!: InstanceType<typeof RemoteReviewTracker>;
  const port = {
    view,
    prefs: { autosave_ms: 500 },
    shown: () => (shown && alive ? session : null),
    layout: () => ({ id: "main", folder: null, geometry: null, pinned: false, active_tab: tabId, active_doc: docId, z_order: 0, tabs: [{ tab_id: tabId, doc_id: docId, read_only: false, place: { cursor_start: 0, cursor_end: 0, scroll_top: 0 } }] }),
    activeId: () => (shown && alive ? docId : null),
    sessionOf: (id: typeof tabId) => (id === tabId && alive ? session : undefined),
    sessions: () => (alive ? [session] : []),
    docIdOf: (id: typeof tabId) => (id === tabId ? docId : null),
    summaryOf: () => session.summary,
    place: () => ({ cursor_start: 0, cursor_end: 0, scroll_top: 0, scroll_pos: 0 }),
    configure: (s: typeof session) => { configured.push(controller.frozenTab(s.tabId) || controller.isLocked(s.tabId)); },
    dispatchEffects: () => {},
    structureChanged: () => {},
    report: (err: unknown) => { reports.push(err); },
    updateMetadata: (summary: typeof session.summary) => { session.summary = summary; },
    exists: (s: typeof session) => alive && s === session,
    disposed: () => false,
    isLocked: (id: typeof tabId) => controller.isLocked(id),
    isFrozenTab: (id: typeof tabId) => controller.frozenTab(id),
    hasConflict: () => false,
    hasHold: () => false,
    addHold: () => {},
    externalConflict: () => {},
    clearConflict: () => {},
    trackRemote: (s: typeof session, changes: ChangeSet, doc: Text, meta?: never, docBefore?: Text) => {
      review.trackRemote(s as never, changes, doc, meta, docBefore);
    },
    promoteRemoteMeta: (s: typeof session, meta: never) => {
      review.promoteRemoteMeta(s as never, meta);
    },
    replayMissedRemote: (s: typeof session, patches: never, tail: never) => {
      review.replayMissedRemote(s as never, patches, tail);
    },
    shiftRemote: (s: typeof session, update: never) => {
      review.shiftRemote(s as never, update);
    },
    stopRemoteTimers: () => {},
    clearBookmarkTimer: () => {},
  };

  review = new RemoteReviewTracker(port as never);
  review.attach(tabId);
  const controller = new DocumentSyncController(port as never);
  controller.attach(session as never, {
    summary: session.summary,
    body: initialBody,
    place: { cursor_start: 0, cursor_end: 0, scroll_top: 0 },
    doc_version: 1,
    external_version: null,
    encoding_label: null,
  }, []);

  return {
    tabId,
    docId,
    session,
    controller,
    review,
    reports,
    configured,
    kill: () => { alive = false; },
    docText: () => editorState.doc.toString(),
    localEdit: (edits: { from: number; to: number; insert: string }[]) => {
      const tr = editorState.update({ changes: edits });
      editorState = tr.state;
      controller.localEdit(session as never, { changes: tr.changes, state: editorState } as never);
    },
  };
}

test("overlapping window-flush-request does not permanently lock tabs read-only", async () => {
  invokeHandler = async () => null;
  const h = makeSyncHarness("hello");

  await h.controller.prepareExit({ request_id: 1, reason: "agent-document", doc_id: h.docId });
  assert.equal(h.controller.frozenTab(h.tabId), true);

  await h.controller.prepareExit({ request_id: 2, reason: "close-window" });
  assert.equal(h.controller.frozenTab(h.tabId), true);
  assert.equal(h.controller.frozen, true);

  // Finishing request 1 keeps tab frozen while request 2 is still active
  h.controller.finishExit(1);
  assert.equal(h.controller.frozenTab(h.tabId), true);
  assert.equal(h.controller.frozen, true);

  // Finishing request 2 unfreezes the tab cleanly
  h.controller.finishExit(2);
  assert.equal(h.controller.frozenTab(h.tabId), false);
  assert.equal(h.controller.frozen, false);
});

test("stage conflict before doc-patched preserves agent review metadata and inverse spans when doc-patched arrives", async () => {
  const h = makeSyncHarness("hello world");
  h.localEdit([{ from: 11, to: 11, insert: "!" }]);

  let stageCount = 0;
  invokeHandler = async (name) => {
    if (name === "stage_document") {
      stageCount++;
      if (stageCount === 1) throw new Error("Document version conflict");
      return { doc_version: 3 };
    }
    if (name === "read_document") {
      // Agent patched v1 -> v2 before doc-patched arrived
      return {
        summary: h.session.summary,
        body: "hi world",
        place: { cursor_start: 0, cursor_end: 0, scroll_top: 0 },
        doc_version: 2,
        external_version: null,
        encoding_label: null,
      };
    }
    return null;
  };

  await h.controller.save(h.tabId, null, false);
  assert.equal(h.docText(), "hi world!");

  // Now the delayed doc-patched arrives for v2 with agent metadata
  h.controller.enqueue(h.session as never, {
    kind: "patch",
    record: {
      doc_id: h.docId,
      doc_version: 2,
      edits: [{ from: 0, to: 5, insert: "hi" }],
      pending: true,
      modified: 1,
      source_tab_id: null,
      origin: "agent",
      source: "claude",
      snapshot_seq: 7,
    },
  });
  await h.controller.queue(h.session as never, async () => {});

  const summary = h.review.getSummary(h.tabId);
  assert.ok(summary);
  assert.equal(summary.origin, "agent");
  assert.equal(summary.source, "claude");
  assert.equal(summary.snapshotSeq, 7);
  assert.equal(summary.canRevert, true);

  // Surgical revert restores "hello" while keeping user's "!"
  const reverted = await h.review.revert(h.tabId);
  assert.equal(reverted, true);
  assert.equal(h.docText(), "hello world!");
});

test("mismatched patch in reconcile falls back to refresh and shifts incoming without bricking tab", async () => {
  const h = makeSyncHarness("abc");
  invokeHandler = async (name) => {
    if (name === "read_document") {
      return {
        summary: h.session.summary,
        body: "xyz",
        place: { cursor_start: 0, cursor_end: 0, scroll_top: 0 },
        doc_version: 2,
        external_version: null,
        encoding_label: null,
      };
    }
    return null;
  };

  // Out-of-bounds edit triggers ChangeSet.of error -> falls back to refresh() and shifts incoming
  h.controller.enqueue(h.session as never, {
    kind: "patch",
    record: {
      doc_id: h.docId,
      doc_version: 2,
      edits: [{ from: 99, to: 100, insert: "bad" }],
      pending: true,
      modified: 1,
      source_tab_id: null,
    },
  });
  await h.controller.queue(h.session as never, async () => {});
  assert.equal(h.docText(), "xyz");

  // Subsequent patch applies cleanly (tab is not bricked)
  h.controller.enqueue(h.session as never, {
    kind: "patch",
    record: {
      doc_id: h.docId,
      doc_version: 3,
      edits: [{ from: 3, to: 3, insert: "!" }],
      pending: true,
      modified: 2,
      source_tab_id: null,
    },
  });
  await h.controller.queue(h.session as never, async () => {});
  assert.equal(h.docText(), "xyz!");
});

test("stage stops cleanly when session is deleted during async IPC", async () => {
  const h = makeSyncHarness("hello");
  h.localEdit([{ from: 5, to: 5, insert: " world" }]);

  invokeHandler = async (name) => {
    if (name === "stage_document") {
      h.kill();
      return { doc_version: 2 };
    }
    if (name === "bookmark_tab") {
      throw new Error("bookmark_tab must not be called for deleted session");
    }
    return null;
  };

  await h.controller.save(h.tabId, null, false);
  assert.equal(h.reports.length, 0);
});

test("conflict-refresh replay across growing multi-patch agent edits preserves user edits without RangeError", async () => {
  const h = makeSyncHarness("start");
  h.localEdit([{ from: 0, to: 0, insert: "USER " }]);

  let stageCount = 0;
  invokeHandler = async (name) => {
    if (name === "stage_document") {
      stageCount++;
      if (stageCount === 1) throw new Error("Document version conflict");
      return { doc_version: 4 };
    }
    if (name === "read_document") {
      return {
        summary: h.session.summary,
        body: "start\nagent line 1\nagent line 2\nagent line 3",
        place: { cursor_start: 0, cursor_end: 0, scroll_top: 0 },
        doc_version: 3,
        external_version: null,
        encoding_label: null,
      };
    }
    return null;
  };

  await h.controller.save(h.tabId, null, false);
  assert.equal(h.docText(), "USER start\nagent line 1\nagent line 2\nagent line 3");

  // User adds another edit after refresh, before delayed doc-patched notifications arrive.
  h.localEdit([{ from: 5, to: 5, insert: "MORE " }]);

  h.controller.enqueue(h.session as never, {
    kind: "patch",
    record: {
      doc_id: h.docId,
      doc_version: 2,
      edits: [{ from: 5, to: 5, insert: "\nagent line 1\nagent line 2" }],
      pending: true,
      modified: 1,
      source_tab_id: null,
      origin: "agent",
      source: "claude",
      snapshot_seq: 11,
    },
  });
  h.controller.enqueue(h.session as never, {
    kind: "patch",
    record: {
      doc_id: h.docId,
      doc_version: 3,
      edits: [{ from: 31, to: 31, insert: "\nagent line 3" }],
      pending: true,
      modified: 2,
      source_tab_id: null,
      origin: "agent",
      source: "claude",
      snapshot_seq: 12,
    },
  });
  await h.controller.queue(h.session as never, async () => {});

  const summary = h.review.getSummary(h.tabId);
  assert.ok(summary);
  assert.equal(summary.origin, "agent");
  assert.equal(summary.snapshotSeq, 11);
  assert.equal(summary.canRevert, true);

  const reverted = await h.review.revert(h.tabId);
  assert.equal(reverted, true);
  assert.equal(h.docText(), "USER MORE start");
});
