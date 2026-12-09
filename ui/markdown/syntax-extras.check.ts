/**
 * Acceptance checks for the modern Markdown extras, runnable under plain Node:
 *
 *   node --test --experimental-transform-types ui/markdown/syntax-extras.check.ts
 *
 * `syntax-extras.ts` has no DOM and no CodeMirror import, so these run against the very rules
 * the preview uses.
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import "../test-hooks.mjs";

const {
  applyHighlights, calloutMatch, extractFootnotes, footnoteToken, highlightRanges,
  parseFrontmatter, splitFrontmatter,
} = await import("./syntax-extras.ts");

/* ---------------------------------------------------------------- frontmatter */

test("frontmatter: a closed block on line 1 is parsed", () => {
  const frontmatter = parseFrontmatter("---\ntitle: 泉涌\ndate: 2026-01-02\n---\n# 正文\n");
  assert.deepEqual(frontmatter?.entries, [
    { key: "title", value: "泉涌" },
    { key: "date", value: "2026-01-02" },
  ]);
  assert.equal(frontmatter?.endLine, 4);
});

test("frontmatter: trailing blanks on the fences are allowed", () => {
  assert.equal(parseFrontmatter("---   \ntitle: x\n...  \nbody\n")?.endLine, 3);
});

test("frontmatter: quotes are stripped from a scalar value", () => {
  assert.deepEqual(parseFrontmatter('---\ntitle: "泉涌"\n---\n')?.entries, [{ key: "title", value: "泉涌" }]);
});

test("frontmatter: an unclosed block is not frontmatter", () => {
  assert.equal(parseFrontmatter("---\ntitle: 泉涌\n# 正文\n"), null);
});

test("frontmatter: a --- in the middle of the document is not frontmatter", () => {
  assert.equal(parseFrontmatter("# 标题\n\n---\ntitle: x\n---\n"), null);
});

test("frontmatter: the first line must be exactly ---", () => {
  assert.equal(parseFrontmatter(" ---\ntitle: x\n---\n"), null);
  assert.equal(parseFrontmatter("---x\ntitle: x\n---\n"), null);
});

test("frontmatter: splitFrontmatter keeps the body and its real start line", () => {
  const split = splitFrontmatter("---\ntitle: x\n---\n# 正文\n");
  assert.equal(split.body, "# 正文\n");
  assert.equal(split.startLine, 4);
});

test("frontmatter: a document without one keeps every line", () => {
  const split = splitFrontmatter("# 正文\n");
  assert.equal(split.frontmatter, null);
  assert.equal(split.body, "# 正文\n");
  assert.equal(split.startLine, 1);
});

/* ---------------------------------------------------------------- callouts */

test("callouts: the five kinds are recognised case-insensitively", () => {
  assert.equal(calloutMatch("[!NOTE] 说明")?.kind, "note");
  assert.equal(calloutMatch("[!tip]")?.kind, "tip");
  assert.equal(calloutMatch("[!Important] 重要")?.kind, "important");
  assert.equal(calloutMatch("[!WARNING]")?.kind, "warning");
  assert.equal(calloutMatch("[!caution] 小心")?.kind, "caution");
  assert.equal(calloutMatch("普通引用") , null);
  assert.equal(calloutMatch("[!UNKNOWN] x"), null);
});

test("callouts: the text after the marker becomes the title", () => {
  assert.equal(calloutMatch("[!NOTE] 自定义标题")?.title, "自定义标题");
  assert.equal(calloutMatch("[!NOTE]")?.title, "");
});

test("callouts: standard multi-line callouts match only the first line", () => {
  assert.deepEqual(calloutMatch("[!NOTE]\nbody line"), { kind: "note", title: "" });
  assert.deepEqual(calloutMatch("[!WARNING] 注意\nbody line 1\nbody line 2"), { kind: "warning", title: "注意" });
  assert.equal(calloutMatch("[!NOTE]tight"), null);
});

/* ---------------------------------------------------------------- ==highlight== */

test("highlight: a plain ==pair== becomes a mark", () => {
  assert.equal(applyHighlights("这是 ==重点== 内容"), '这是 <mark class="md-highlight">重点</mark> 内容');
});

test("highlight: an inline code span is untouched", () => {
  assert.equal(applyHighlights("`==不是高亮==` 与 ==是=="), '`==不是高亮==` 与 <mark class="md-highlight">是</mark>');
});

test("highlight: a fenced code block is untouched", () => {
  const source = "```js\nconst x = '==no==';\n```\n\n==yes==";
  assert.equal(applyHighlights(source), "```js\nconst x = '==no==';\n```\n\n<mark class=\"md-highlight\">yes</mark>");
});

test("highlight: math is untouched", () => {
  assert.equal(applyHighlights("$a==b$ 和 ==c=="), '$a==b$ 和 <mark class="md-highlight">c</mark>');
});

test("highlight: a lone == is not a pair", () => {
  assert.equal(applyHighlights("a == b"), "a == b");
  assert.equal(applyHighlights("==未闭合"), "==未闭合");
});

test("highlight: markdown-significant characters inside are escaped", () => {
  assert.equal(applyHighlights("==a < b & c=="), '<mark class="md-highlight">a &lt; b &amp; c</mark>');
});

test("highlight: multi-line $$...$$ math with == is untouched", () => {
  const source = "$$\na == b == c\n$$\n\n==outside==";
  assert.equal(applyHighlights(source), "$$\na == b == c\n$$\n\n<mark class=\"md-highlight\">outside</mark>");
});

test("highlight: URLs and link destinations containing == are untouched", () => {
  assert.equal(
    applyHighlights("see https://example.com/?a==1&b==2 and ==real=="),
    'see https://example.com/?a==1&b==2 and <mark class="md-highlight">real</mark>',
  );
  assert.equal(
    applyHighlights("[==label==](https://example.com/?a==1&b==2)"),
    '[<mark class="md-highlight">label</mark>](https://example.com/?a==1&b==2)',
  );
  assert.deepEqual(highlightRanges("https://example.com/?a==1&b==2"), []);
  assert.deepEqual(highlightRanges("[==ok==](https://example.com/?a==1&b==2)"), [{ from: 3, to: 5 }]);
});

test("highlight: highlightRanges reports the inner text only", () => {
  assert.deepEqual(highlightRanges("x ==ab== y"), [{ from: 4, to: 6 }]);
  assert.deepEqual(highlightRanges("`==ab==`"), []);
});

/* ---------------------------------------------------------------- footnotes */

test("footnotes: definitions are collected and removed from the body", () => {
  const scan = extractFootnotes("正文[^a]\n\n[^a]: 脚注内容\n");
  assert.equal(scan.body, "正文" + footnoteToken(1) + "\n\n");
  assert.deepEqual(scan.footnotes, [{ id: "a", text: "脚注内容", number: 1 }]);
});

test("footnotes: numbering follows the first reference, not the definition order", () => {
  const scan = extractFootnotes("b[^b] a[^a]\n\n[^a]: 甲\n[^b]: 乙\n");
  assert.deepEqual(scan.footnotes.map(footnote => [footnote.id, footnote.number]), [["b", 1], ["a", 2]]);
});

test("footnotes: a reference without a definition stays literal", () => {
  const scan = extractFootnotes("正文[^missing]\n");
  assert.equal(scan.body, "正文[^missing]\n");
  assert.deepEqual(scan.footnotes, []);
});

test("footnotes: an unreferenced definition is dropped", () => {
  const scan = extractFootnotes("正文\n\n[^unused]: 没有人引用\n");
  assert.equal(scan.body, "正文\n\n");
  assert.deepEqual(scan.footnotes, []);
});

test("footnotes: a reference inside inline code or a fence is ignored", () => {
  const source = "`[^a]` 与\n\n```\n[^a]\n```\n\n[^a]: 甲\n";
  const scan = extractFootnotes(source);
  assert.equal(scan.footnotes.length, 0);
  assert.equal(scan.body.includes("[^a]: 甲"), false);
});

test("footnotes: the same reference twice keeps one definition", () => {
  const scan = extractFootnotes("a[^x] b[^x]\n\n[^x]: 甲\n");
  assert.equal(scan.footnotes.length, 1);
  assert.equal(scan.body, "a" + footnoteToken(1) + " b" + footnoteToken(1) + "\n\n");
});

test("footnotes: multi-line $$...$$ math and URLs protect [^1]", () => {
  const source = "$$\nx[^1]\n$$\n\n[link](https://example.com/[^1]) and prose[^1]\n\n[^1]: real\n";
  const scan = extractFootnotes(source);
  assert.equal(scan.footnotes.length, 1);
  assert.equal(scan.body.includes("$$\nx[^1]\n$$"), true);
  assert.equal(scan.body.includes("[link](https://example.com/[^1])"), true);
  assert.equal(scan.body.includes("prose" + footnoteToken(1)), true);
});
