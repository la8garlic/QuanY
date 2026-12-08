import assert from "node:assert/strict";
import { test } from "node:test";
import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import { EditorState } from "@codemirror/state";
import "../test-hooks.mjs";

const { detectUrlAt } = await import("./context-detect.ts");

function mdState(doc: string) {
  return EditorState.create({
    doc,
    extensions: [markdown({ base: markdownLanguage })],
  });
}

test("detectUrlAt resolves Markdown link label, URL target, and autolinks without angle brackets", () => {
  const doc = "See [click label](https://example.com/path) and <https://auto.example/x>.";
  const state = mdState(doc);

  // Inside [click label]
  assert.equal(detectUrlAt(state, doc.indexOf("label"), "md"), "https://example.com/path");
  // Inside URL target
  assert.equal(detectUrlAt(state, doc.indexOf("path"), "md"), "https://example.com/path");
  // Inside autolink <...>
  assert.equal(detectUrlAt(state, doc.indexOf("auto.example"), "md"), "https://auto.example/x");
});

test("detectUrlAt rejects non-http(s) protocols and relative paths", () => {
  const doc = "Bad [xss](javascript:alert(1)) and [rel](./note.md) and [mail](mailto:a@b.c).";
  const state = mdState(doc);

  assert.equal(detectUrlAt(state, doc.indexOf("xss"), "md"), null);
  assert.equal(detectUrlAt(state, doc.indexOf("javascript"), "md"), null);
  assert.equal(detectUrlAt(state, doc.indexOf("rel"), "md"), null);
  assert.equal(detectUrlAt(state, doc.indexOf("note.md"), "md"), null);
  assert.equal(detectUrlAt(state, doc.indexOf("mail"), "md"), null);
});

test("detectUrlAt detects bare http(s) URLs in plain text", () => {
  const doc = "Visit https://example.org/docs) now";
  const state = EditorState.create({ doc });
  assert.equal(detectUrlAt(state, doc.indexOf("example.org"), "txt"), "https://example.org/docs");
});
