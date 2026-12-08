import assert from "node:assert/strict";
import test from "node:test";
import { EditorState } from "@codemirror/state";
import "../test-hooks.mjs";

(globalThis as Record<string, unknown>).window = {
  __TAURI__: {
    core: { invoke: async () => null, Channel: class {} },
    webviewWindow: { getCurrentWebviewWindow: () => ({ label: "main", listen: async () => () => {} }) },
  },
};

const { isSelectionUnchanged } = await import("./pipe-runner.ts");

test("isSelectionUnchanged rejects prepended duplicate prefix at old offsets", () => {
  const initial = EditorState.create({ doc: "same same same" });
  const docAtStart = initial.doc;
  const from = 5;
  const to = 9;
  const selected = docAtStart.sliceString(from, to);
  assert.equal(selected, "same");

  const prepended = initial.update({ changes: { from: 0, to: 0, insert: "same " } }).state.doc;
  // Old offsets still slice "same", but the document instance changed and the target shifted.
  assert.equal(prepended.sliceString(from, to), "same");
  assert.equal(isSelectionUnchanged(docAtStart, prepended, from, to, selected), false);
});

test("isSelectionUnchanged rejects overlapping edits on the selected range", () => {
  const initial = EditorState.create({ doc: "alpha beta gamma" });
  const docAtStart = initial.doc;
  const from = 6;
  const to = 10;
  const selected = docAtStart.sliceString(from, to);

  const edited = initial.update({ changes: { from: 7, to: 8, insert: "X" } }).state.doc;
  assert.equal(isSelectionUnchanged(docAtStart, edited, from, to, selected), false);
});

test("isSelectionUnchanged accepts unchanged document and matching selection", () => {
  const initial = EditorState.create({ doc: "alpha beta gamma" });
  const docAtStart = initial.doc;
  const from = 6;
  const to = 10;
  const selected = docAtStart.sliceString(from, to);

  assert.equal(isSelectionUnchanged(docAtStart, initial.doc, from, to, selected), true);
});
