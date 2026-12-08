/**
 * Acceptance checks for the outline title parser, runnable without a test framework:
 *
 *   node --experimental-strip-types ui/navigation/outline-markdown.check.ts
 *
 * Every case runs the same pure function the outline surfaces use, so a green run means what the
 * margin ruler, the floating card and the standalone outline window draw really matches the
 * contract — no bare `**` left on screen, and no ordinary prose mangled into emphasis.
 */
import { parseOutlineInline, plainOutlineTitle, type OutlineInlineNode } from "./outline-markdown.ts";

let passed = 0;
const failures: string[] = [];

function check(name: string, condition: boolean, detail?: () => string) {
  if (condition) { passed++; return; }
  failures.push(name + (detail ? " — " + detail() : ""));
}

function equal(name: string, actual: unknown, expected: unknown) {
  check(name, JSON.stringify(actual) === JSON.stringify(expected),
    () => "expected " + JSON.stringify(expected) + ", got " + JSON.stringify(actual));
}

const text = (value: string): OutlineInlineNode => ({ kind: "text", text: value });
const strong = (...children: OutlineInlineNode[]): OutlineInlineNode => ({ kind: "strong", children });
const em = (...children: OutlineInlineNode[]): OutlineInlineNode => ({ kind: "em", children });
const del = (...children: OutlineInlineNode[]): OutlineInlineNode => ({ kind: "del", children });
const code = (value: string): OutlineInlineNode => ({ kind: "code", text: value });

/* ---------------------------------------------------------------- bold */

equal("plain bold", parseOutlineInline("**3. 经脉**"), [strong(text("3. 经脉"))]);
equal("plain bold flattens to its text", plainOutlineTitle("**3. 经脉**"), "3. 经脉");

equal("Chinese bold with a space before the closing run",
  parseOutlineInline("**1. 灵根（Spiritual Root） **"), [strong(text("1. 灵根（Spiritual Root）"))]);
equal("Chinese bold with a space keeps no marker in the tooltip",
  plainOutlineTitle("**1. 灵根（Spiritual Root） **"), "1. 灵根（Spiritual Root）");
equal("question-mark heading with a padded closing run",
  plainOutlineTitle("**四、什么是邪修？ **"), "四、什么是邪修？");
check("padded bold leaves no stray asterisks", !plainOutlineTitle("**四、什么是邪修？ **").includes("*"));

equal("underscore bold", parseOutlineInline("__加粗__"), [strong(text("加粗"))]);

/* ---------------------------------------------------------------- italic / both / strike */

equal("star italic", parseOutlineInline("*斜体*"), [em(text("斜体"))]);
equal("underscore italic", parseOutlineInline("_italic_"), [em(text("italic"))]);
equal("triple stars wrap an em inside a strong",
  parseOutlineInline("***粗斜体***"), [strong(em(text("粗斜体")))]);
equal("strikethrough", parseOutlineInline("~~旧标题~~"), [del(text("旧标题"))]);

/* ---------------------------------------------------------------- code */

equal("code keeps its markers literally", parseOutlineInline("`**不是加粗**`"), [code("**不是加粗**")]);
equal("double-backtick code", parseOutlineInline("``code``"), [code("code")]);
equal("bold code is not bold", plainOutlineTitle("`**不是加粗**`"), "**不是加粗**");

/* ---------------------------------------------------------------- links and images */

equal("link label survives, url does not", parseOutlineInline("[章节名称](https://example.com)"), [text("章节名称")]);
equal("bold link keeps its weight", parseOutlineInline("[**加粗链接**](url)"), [strong(text("加粗链接"))]);
equal("image alt stands in for the picture", parseOutlineInline("![图注](a.png)"), [text("图注")]);
equal("image with empty alt adds nothing", parseOutlineInline("![](a.png)"), []);

/* ---------------------------------------------------------------- escapes */

equal("escaped asterisks stay literal", parseOutlineInline("\\*星号\\*"), [text("*星号*")]);
equal("escaped marker is not emphasis", plainOutlineTitle("\\*星号\\*"), "*星号*");

/* ---------------------------------------------------------------- false positives */

equal("identifier underscores are untouched", parseOutlineInline("foo_bar_baz"), [text("foo_bar_baz")]);
equal("arithmetic is untouched", parseOutlineInline("2 * 3 * 4"), [text("2 * 3 * 4")]);
equal("unclosed bold falls back to literal text", parseOutlineInline("**未闭合标题"), [text("**未闭合标题")]);
equal("unclosed bold keeps every character", plainOutlineTitle("**未闭合标题"), "**未闭合标题");
equal("a lone tilde is literal", parseOutlineInline("~单波浪~"), [text("~单波浪~")]);

/* ---------------------------------------------------------------- nesting */

equal("bold containing italic and code",
  parseOutlineInline("**外层 *斜体* 与 `code`**"),
  [strong(text("外层 "), em(text("斜体")), text(" 与 "), code("code"))]);

/* ---------------------------------------------------------------- degenerate input */

equal("empty title", parseOutlineInline(""), []);
equal("empty title falls back to its source", plainOutlineTitle(""), "");
equal("whitespace-only bold keeps something readable", plainOutlineTitle("**  **"), "**  **");
check("no input can loop forever", (() => {
  const probes = ["*", "**", "***", "`", "``", "[", "![", "~~", "\\", "[a](", "**a *b"];
  for (const probe of probes) parseOutlineInline(probe);
  return true;
})());

/* ---------------------------------------------------------------- report */

if (failures.length) {
  console.error("FAILED " + failures.length + " check(s):");
  for (const failure of failures) console.error("  ✗ " + failure);
  process.exit(1);
}
console.log("outline markdown: " + passed + " checks passed");
