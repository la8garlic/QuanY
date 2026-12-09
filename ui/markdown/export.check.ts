/**
 * Acceptance checks for the HTML export skeleton, runnable under plain Node:
 *
 *   node --test --experimental-transform-types ui/markdown/export.check.ts
 *
 * Only the DOM-free half of `export.ts` is exercised here — the skeleton, the escaping and the
 * stylesheet. The rendered page itself needs a browser and is covered by the app's own preview.
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import "../test-hooks.mjs";

const { buildDocumentHtml, escapeHtml, EXPORT_CSS, stripScripts } = await import("./export.ts");

test("escapeHtml neutralises every HTML-significant character", () => {
  assert.equal(escapeHtml('a & b < c > d " e \' f'), "a &amp; b &lt; c &gt; d &quot; e &#39; f");
});

test("a title carrying a script tag can never execute", () => {
  const html = buildDocumentHtml({ title: "<script>alert(1)</script>", body: "<p>ok</p>", css: "" });
  assert.equal(html.includes("<script"), false);
  assert.equal(html.includes("&lt;script&gt;alert(1)&lt;/script&gt;"), true);
});

test("a script in the body is stripped even if sanitising missed it", () => {
  const html = buildDocumentHtml({
    title: "t",
    body: '<p>a</p><script>alert(1)</script><p onclick="alert(2)">b</p>',
    css: "",
  });
  assert.equal(html.includes("<script"), false);
  assert.equal(/onclick/i.test(html), false);
  assert.equal(html.includes("<p>a</p>"), true);
});

test("a javascript: link is neutralised", () => {
  const html = buildDocumentHtml({ title: "t", body: '<a href="javascript:alert(1)">x</a>', css: "" });
  assert.equal(/href\s*=\s*"javascript:/i.test(html), false);
});

test("the skeleton is a standalone UTF-8 document", () => {
  const html = buildDocumentHtml({ title: "泉涌", body: "<p>正文</p>", css: "body{color:#000}" });
  assert.equal(html.startsWith("<!doctype html>"), true);
  assert.equal(html.includes('<meta charset="utf-8">'), true);
  assert.equal(html.includes("<title>泉涌</title>"), true);
  assert.equal(html.includes("<style>body{color:#000}</style>"), true);
  assert.equal(html.includes("</html>"), true);
});

test("a style block in the body cannot break out of the head style", () => {
  const html = buildDocumentHtml({ title: "t", body: "<p>x</p>", css: "a{}</style><script>alert(1)</script>" });
  assert.equal(html.includes("<script"), false);
});

test("the exported stylesheet covers every modern extra", () => {
  for (const selector of [".md-frontmatter", ".md-callout", ".md-highlight", ".md-footnotes", ".md-code", ".md-table-scroll"]) {
    assert.equal(EXPORT_CSS.includes(selector), true, selector + " missing from EXPORT_CSS");
  }
});

test("the exported stylesheet pulls in no remote asset", () => {
  assert.equal(/url\(\s*["']?https?:/i.test(EXPORT_CSS), false);
  assert.equal(/@import/i.test(EXPORT_CSS), false);
});

test("stripScripts keeps ordinary markup untouched", () => {
  const body = '<h1>标题</h1><p><mark class="md-highlight">重点</mark></p>';
  assert.equal(stripScripts(body), body);
});
