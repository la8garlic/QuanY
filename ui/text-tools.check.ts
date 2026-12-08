import assert from "node:assert/strict";
import { test } from "node:test";
import "./test-hooks.mjs";

const {
  cleanPastedText,
  collapseExtraNewlines,
  formatChineseProse,
  normalizeTypographyAndPunctuation,
  toggleBold,
  toggleBulletList,
  toggleInlineCode,
  toggleItalic,
  toggleStrikethrough,
} = await import("./text-tools.ts");

test("cleanPastedText preserves trailing spaces inside fenced code blocks and avoids false fence close", () => {
  const input = [
    "第一行被硬换行",
    "切断了。",
    "",
    "```ts",
    "const a = 1;  ",
    "```not-a-close",
    "const b = 2;   ",
    "```",
    "结尾行  ",
  ].join("\n");

  const expected = [
    "第一行被硬换行切断了。",
    "",
    "```ts",
    "const a = 1;  ",
    "```not-a-close",
    "const b = 2;   ",
    "```",
    "结尾行",
  ].join("\n");

  assert.equal(cleanPastedText(input), expected);
});

test("cleanPastedText does not open backtick fence when info string contains backtick", () => {
  const input = "```a`b\n第一行\n第二行";
  assert.equal(cleanPastedText(input), "```a`b\n第一行第二行");
});

test("normalizeTypographyAndPunctuation preserves newlines, leading indent, fences, and balanced parens", () => {
  const input = [
    "中文,",
    "下一行",
    "",
    "    - 列表项:  测试",
    "中文(ABC)和中文(测试)",
    "```js",
    "const x = '中文,   English';",
    "```",
    "看`a  b`和https://example.com/a,b。",
  ].join("\n");

  const expected = [
    "中文，",
    "下一行",
    "",
    "    - 列表项：测试",
    "中文(ABC)和中文（测试）",
    "```js",
    "const x = '中文,   English';",
    "```",
    "看`a  b`和https://example.com/a,b。",
  ].join("\n");

  assert.equal(normalizeTypographyAndPunctuation(input), expected);
});

test("formatChineseProse skips fenced code blocks and inline code spans", () => {
  const input = [
    "中文test与`code测试1`以及``a`b测试``",
    "",
    "```python",
    "# 中文test  ",
    "",
    "",
    "",
    "x = '中文123'",
    "```",
  ].join("\n");

  const expected = [
    "中文 test 与`code测试1`以及``a`b测试``",
    "",
    "```python",
    "# 中文test  ",
    "",
    "",
    "",
    "x = '中文123'",
    "```",
  ].join("\n");

  assert.equal(formatChineseProse(input, { spaceCjkLatin: true }), expected);
});

test("toggleBulletList handles indented bullets cleanly", () => {
  assert.equal(toggleBulletList("  - item 1\n  * item 2"), "  item 1\n  item 2");
  assert.equal(toggleBulletList("item 1\nitem 2"), "- item 1\n- item 2");
});

test("inline formatting toggles do not strip outer marks across two separate spans", () => {
  assert.equal(toggleBold("**a** and **b**"), "****a** and **b****");
  assert.equal(toggleBold("**hello *world***"), "hello *world*");

  assert.equal(toggleItalic("*a* and *b*"), "**a* and *b**");
  assert.equal(toggleItalic("*hello **world***"), "hello **world**");

  assert.equal(toggleStrikethrough("~~a~~ and ~~b~~"), "~~~~a~~ and ~~b~~~~");
  assert.equal(toggleStrikethrough("~~hello~~"), "hello");

  assert.equal(toggleInlineCode("`a` and `b`"), "``a` and `b``");
  assert.equal(toggleInlineCode("`code`"), "code");
});

test("cleanPastedText preserves ZWJ/ZWNJ emoji and strips zero-width noise only outside code", () => {
  const input = [
    "团队成员：👩‍💻 👨‍👩‍👧‍👦 🏳️‍🌈 和波斯语\u200C连字。",
    "正文\u200B有\u2060噪声\uFEFF，但行内`a\u200Bb\uFEFF`保留",
    "跨行行内代码 `第一行",
    "第二行` 不会合并",
    "```ts",
    "const z = '\u200B\u2060\uFEFF';",
    "```",
    "",
  ].join("\n");

  const expected = [
    "团队成员：👩‍💻 👨‍👩‍👧‍👦 🏳️‍🌈 和波斯语\u200C连字。",
    "正文有噪声，但行内`a\u200Bb\uFEFF`保留",
    "跨行行内代码 `第一行",
    "第二行` 不会合并",
    "```ts",
    "const z = '\u200B\u2060\uFEFF';",
    "```",
  ].join("\n");

  assert.equal(cleanPastedText(input), expected);
});

test("cleanPastedText preserves trailing blank lines inside unclosed fence and joins non-BMP CJK wraps", () => {
  assert.equal(cleanPastedText("生僻字𠮷\n测试"), "生僻字𠮷测试");
  assert.equal(cleanPastedText("第一段\n\n"), "第一段");
  assert.equal(cleanPastedText("```py\ndef f():\n\n\n"), "```py\ndef f():\n\n\n");
});

test("collapseExtraNewlines preserves fenced code blocks", () => {
  const input = [
    "",
    "第一段",
    "",
    "",
    "```py",
    "def a():  ",
    "",
    "",
    "def b():",
    "```",
    "",
    "",
  ].join("\n");

  const expected = [
    "第一段",
    "",
    "```py",
    "def a():  ",
    "",
    "",
    "def b():",
    "```",
  ].join("\n");

  assert.equal(collapseExtraNewlines(input), expected);
});

test("normalizeTypographyAndPunctuation and formatChineseProse protect links, URLs, math, ellipsis, filenames, CRLF, sentinel, and ext CJK", () => {
  const input = [
    "见[说明](assets/图1.png)和中文(见https://example.com)与看https://example.com测试",
    "「https://example.com」与公式$a,b$和\u0001`code`",
    "中文...与设计.md和𠮷test",
    "$$",
    "x = 1, y = 2",
    "$$",
    "```js",
    "const a = '中文,test';",
    "```",
  ].join("\r\n");

  const normalized = normalizeTypographyAndPunctuation(input);
  assert.equal(normalized, [
    "见[说明](assets/图1.png)和中文（见https://example.com）与看https://example.com测试",
    "「https://example.com」与公式$a,b$和\u0001`code`",
    "中文...与设计.md 和𠮷 test",
    "$$",
    "x = 1, y = 2",
    "$$",
    "```js",
    "const a = '中文,test';",
    "```",
  ].join("\n"));

  const prose = formatChineseProse("```js\r\nconst a='中文test';\r\n```\r\n𠮷test", { spaceCjkLatin: true });
  assert.equal(prose, "```js\nconst a='中文test';\n```\n𠮷 test");
});

test("text-tools handles bracketed URLs, non-ASCII URL paths, escaped backticks, and inline-opened math blocks", () => {
  assert.equal(
    normalizeTypographyAndPunctuation("[https://example.com](assets/图1,测试.png)"),
    "[https://example.com](assets/图1,测试.png)",
  );
  assert.equal(
    normalizeTypographyAndPunctuation("见https://zh.wikipedia.org/wiki/泉涌,测试 和 https://example.com/文档1.md"),
    "见https://zh.wikipedia.org/wiki/泉涌,测试 和 https://example.com/文档1.md",
  );
  assert.equal(
    formatChineseProse("看 \\`中文test\\` 结束", { spaceCjkLatin: true }),
    "看 \\`中文 test\\` 结束",
  );
  assert.equal(
    cleanPastedText("看 \\`正文\u200B噪声\\` 结束"),
    "看 \\`正文噪声\\` 结束",
  );
  assert.equal(
    normalizeTypographyAndPunctuation("$$x = 1,\n中文, y = 2$$"),
    "$$x = 1,\n中文, y = 2$$",
  );
});
