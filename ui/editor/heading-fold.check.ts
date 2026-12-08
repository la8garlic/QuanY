import assert from "node:assert/strict";
import { test } from "node:test";
import { foldedRanges } from "@codemirror/language";
import { EditorState, Transaction, type StateEffect } from "@codemirror/state";
import "../test-hooks.mjs";

const { headingFoldExtension, headingFoldStateAt, toggleHeadingFoldAt } = await import("./heading-fold.ts");

function makeView(doc: string, format: "md" | "txt" = "md") {
  let state = EditorState.create({
    doc,
    extensions: [headingFoldExtension(format)],
  });
  return {
    get state() { return state; },
    dispatch(spec: { changes?: { from: number; to: number; insert: string }; effects?: StateEffect<unknown> | readonly StateEffect<unknown>[] }) {
      state = state.update(spec).state;
    },
  };
}

test("folding a heading stops before the newline preceding the next heading", () => {
  const doc = "# Chapter 1\nBody line\n# Chapter 2\nMore";
  const view = makeView(doc, "md");

  assert.equal(headingFoldStateAt(view.state, 1), "foldable");
  assert.equal(toggleHeadingFoldAt(view as never, 1), true);
  assert.equal(headingFoldStateAt(view.state, 1), "folded");

  const ranges: { from: number; to: number }[] = [];
  foldedRanges(view.state).between(0, view.state.doc.length, (from, to) => { ranges.push({ from, to }); });
  assert.equal(ranges.length, 1);
  // Line 1 is "# Chapter 1" (0..11). Line 3 is "# Chapter 2" (starting at 22).
  // Fold must end at 21 (before the '\n' at 21), NOT 22!
  assert.deepEqual(ranges[0], { from: 11, to: 21 });
  assert.equal(view.state.doc.sliceString(ranges[0]!.to, ranges[0]!.to + 1), "\n");
});

test("folded heading stays detectable and unfoldable even after heading below is deleted", () => {
  const doc = "# Chapter 1\nBody line\n# Chapter 2\nMore";
  const view = makeView(doc, "md");

  assert.equal(toggleHeadingFoldAt(view as never, 1), true);
  assert.equal(headingFoldStateAt(view.state, 1), "folded");

  // Delete "# Chapter 2\nMore" and append extra body text while Chapter 1 is folded (changing range.to)
  const h2From = doc.indexOf("\n# Chapter 2");
  view.dispatch({ changes: { from: h2From, to: doc.length, insert: "\nExtra line" } });
  assert.equal(headingFoldStateAt(view.state, 1), "folded");

  // Even shrinking the folded body down to "\n" (where headingFoldRange is null) keeps it detectable & unfoldable
  const keepTo = doc.indexOf("# Chapter 1") + "# Chapter 1".length + 1;
  view.dispatch({ changes: { from: keepTo, to: view.state.doc.length, insert: "" } });

  assert.equal(headingFoldStateAt(view.state, 1), "folded");
  assert.equal(toggleHeadingFoldAt(view as never, 1), true);
  assert.equal(headingFoldStateAt(view.state, 1), null);
});

test("ignores markdown headings inside fenced code blocks and supports plain-text chapters", () => {
  const md = "# Real\n```md\n# Fake\n```\n# Next\nEnd";
  const mdView = makeView(md, "md");
  assert.equal(headingFoldStateAt(mdView.state, 3), null);
  assert.equal(headingFoldStateAt(mdView.state, 1), "foldable");

  const txt = "第一章 开端\n正文内容\n第二章 继续\n结尾";
  const txtView = makeView(txt, "txt");
  assert.equal(headingFoldStateAt(txtView.state, 1), "foldable");
  assert.equal(toggleHeadingFoldAt(txtView as never, 1), true);
  assert.equal(headingFoldStateAt(txtView.state, 1), "folded");
  assert.equal(toggleHeadingFoldAt(txtView as never, 1), true);
  assert.equal(headingFoldStateAt(txtView.state, 1), "foldable");
});
