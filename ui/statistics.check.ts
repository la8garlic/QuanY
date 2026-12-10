import assert from "node:assert/strict";
import test from "node:test";
import { EditorState } from "@codemirror/state";
import "./test-hooks.mjs";

const { detailedStats, docWordCount, manuscriptStats } = await import("./statistics.ts");

test("detailedStats counts extension B-I Han characters as CJK words rather than Latin words", () => {
  const state = EditorState.create({ doc: "𠮷𠮷A" });
  const { document, selection } = detailedStats(state);
  assert.equal(selection, null);
  assert.equal(document.charsNoSpace, 3);
  assert.equal(document.cjk, 2);
  assert.equal(document.latinWords, 1);
  assert.equal(document.words, 3);
});

test("statistics handles mixed CJK, kana prolonged sound mark, hyphenated/apostrophe/version words, punctuation, and selection", () => {
  const doc = "你好，don't well-known v2.2.0 コーヒー！\n第二段𠮷";
  const state = EditorState.create({
    doc,
    selection: { anchor: 0, head: "你好，don't".length },
  });

  const live = manuscriptStats(state);
  assert.equal(live.字数, 33);
  assert.equal(live.词数, 13);
  assert.equal(live.段落, 1);
  assert.equal(live.行数, 2);

  const details = detailedStats(state);
  assert.equal(details.document.cjk, 10); // 你, 好, コ, ー, ヒ, ー, 第, 二, 段, 𠮷
  assert.equal(details.document.latinWords, 3); // don't, well-known, v2.2.0
  assert.equal(details.document.words, 13);
  assert.equal(details.document.charsNoSpace, 33);
  assert.equal(details.document.charsWithSpace, 37);

  assert.notEqual(details.selection, null);
  assert.equal(details.selection!.cjk, 2);
  assert.equal(details.selection!.latinWords, 1);
  assert.equal(details.selection!.words, 3);
  assert.equal(details.selection!.charsNoSpace, 8);
});

test("docWordCount matches manuscriptStats and detailedStats stays accurate across multi-chunk Rope edits", () => {
  const lines = Array.from({ length: 120 }, (_, i) => `第${i + 1}行 hello-world 测试`);
  const base = EditorState.create({ doc: lines.join("\n") });
  assert.equal(docWordCount(base.doc), manuscriptStats(base).词数);
  const edited = base.update({ changes: { from: 0, to: 0, insert: "新增字 alpha " } }).state;
  assert.equal(docWordCount(edited.doc), docWordCount(base.doc) + 4);
  const details = detailedStats(edited);
  assert.equal(details.document.words, docWordCount(edited.doc));
  assert.equal(details.document.cjk + details.document.latinWords, details.document.words);
});
