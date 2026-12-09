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

const { detectLinkTargetAt, findAnchorLine, normalizeHeading } = await import("./context-detect.ts");

test("detectLinkTargetAt resolves an external URL inside a Markdown link", () => {
  const doc = "See [docs](https://example.com/a/b) here.";
  const state = mdState(doc);
  assert.deepEqual(detectLinkTargetAt(state, doc.indexOf("docs"), "md"), {
    kind: "external", url: "https://example.com/a/b",
  });
  assert.deepEqual(detectLinkTargetAt(state, doc.indexOf("a/b"), "md"), {
    kind: "external", url: "https://example.com/a/b",
  });
});

test("detectLinkTargetAt resolves Chinese and Latin `#anchor` links", () => {
  const doc = "跳到 [第一节](#第一章　标题) 和 [intro](#getting-started).";
  const state = mdState(doc);
  assert.deepEqual(detectLinkTargetAt(state, doc.indexOf("第一节"), "md"), {
    kind: "anchor", heading: "第一章　标题",
  });
  assert.deepEqual(detectLinkTargetAt(state, doc.indexOf("intro"), "md"), {
    kind: "anchor", heading: "getting-started",
  });
});

test("detectLinkTargetAt resolves `./ch02.md` and `sub/a.txt#节` as relative documents", () => {
  const doc = "下一章 [二](./ch02.md) 或 [附录](sub/a.txt#节).";
  const state = mdState(doc);
  assert.deepEqual(detectLinkTargetAt(state, doc.indexOf("二]"), "md"), {
    kind: "relative", path: "./ch02.md",
  });
  assert.deepEqual(detectLinkTargetAt(state, doc.indexOf("附录"), "md"), {
    kind: "relative", path: "sub/a.txt", anchor: "节",
  });
});

test("detectLinkTargetAt refuses file://, absolute and escaping links", () => {
  const doc = [
    "[f](file:///C:/Windows/win.ini)",
    "[abs](/etc/passwd.md)",
    "[drive](C://notes//a.md)",
    "[up](../../secrets.md)",
    "[unc](\\\\server\\share\\a.md)",
    "[mail](mailto:a@b.c)",
    "[exe](./run.exe)",
  ].join(" ");
  const state = mdState(doc);
  for (const label of ["f]", "abs]", "drive]", "up]", "unc]", "mail]", "exe]"]) {
    assert.equal(detectLinkTargetAt(state, doc.indexOf(label), "md"), null, label);
  }
});

test("detectLinkTargetAt only yields bare URLs for plain text", () => {
  const doc = "Visit https://example.org/docs now, see ./ch02.md too";
  const state = EditorState.create({ doc });
  assert.deepEqual(detectLinkTargetAt(state, doc.indexOf("example.org"), "txt"), {
    kind: "external", url: "https://example.org/docs",
  });
  assert.equal(detectLinkTargetAt(state, doc.indexOf("ch02"), "txt"), null);
});

test("anchors are matched on the heading's normalised text", () => {
  const body = "# 第一章　开端\n\n正文\n\n## **加粗** 标题 `code` ##\n";
  assert.equal(findAnchorLine(body, "第一章 开端"), 1);
  assert.equal(findAnchorLine(body, "#第一章　开端"), 1);
  assert.equal(findAnchorLine(body, "加粗 标题 code"), 5);
  assert.equal(normalizeHeading("## **粗体** `x` ##"), "粗体 x");
  assert.equal(findAnchorLine(body, "不存在的标题"), null);
});

test("findAnchorLine skips `#` comments inside fenced code blocks", () => {
  const body = [
    "```python",
    "# Intro",
    "print('hi')",
    "```",
    "",
    "~~~bash",
    "# Intro",
    "~~~",
    "",
    "# Intro",
  ].join("\n");
  assert.equal(findAnchorLine(body, "Intro"), 10);
});
