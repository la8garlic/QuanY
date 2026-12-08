import assert from "node:assert/strict";
import { test } from "node:test";
import "./test-hooks.mjs";

const {
  cleanPastedText,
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
