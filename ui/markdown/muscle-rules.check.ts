/**
 * Acceptance checks for the Markdown muscle memory, runnable without a test framework:
 *
 *   node --experimental-strip-types ui/markdown/muscle-rules.check.ts
 *
 * Every assertion goes through the same pure rules the editor uses, so a green run means the
 * behaviour in `muscle-rules.ts` really matches the written contract.
 */
import "../test-hooks.mjs";

const {
  clearHeadingLineChange, exitItemChange, headingLevel, headingLineChange, INLINE_FORMATS,
  inlineFormatChange, linkFromSelection, lineItem, pairFor, toggleTaskChange,
} = await import("./muscle-rules.ts");
type LineChange = import("./muscle-rules.ts").LineChange;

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

/** Mimic `pairWrapExtension`: only the pair table decides, the selection stays on the text. */
function wrap(doc: string, from: number, to: number, input: string, format: "txt" | "md") {
  const pair = pairFor(input, format);
  if (!pair) return null;
  return {
    doc: doc.slice(0, from) + pair.open + doc.slice(from, to) + pair.close + doc.slice(to),
    from: from + pair.open.length,
    to: to + pair.open.length,
  };
}

/* ---------------------------------------------------------------- select-and-wrap */

const star = wrap("text", 0, 4, "*", "md");
equal(".md first * wraps text", star?.doc, "*text*");
equal(".md selection stays on the text", star && [star.from, star.to], [1, 5]);

const twice = star ? wrap(star.doc, star.from, star.to, "*", "md") : null;
equal(".md second * doubles the wrap", twice?.doc, "**text**");
equal(".md selection still covers the text", twice && [twice.from, twice.to], [2, 6]);

equal(".md 「 wraps in corner quotes", wrap("text", 0, 4, "「", "md")?.doc, "「text」");
equal(".md ` wraps inline code", wrap("text", 0, 4, "`", "md")?.doc, "`text`");
equal(".md second ` doubles inline code", (() => {
  const once = wrap("text", 0, 4, "`", "md");
  return once ? wrap(once.doc, once.from, once.to, "`", "md")?.doc : null;
})(), "``text``");

check(".txt still refuses * (default replace)", wrap("text", 0, 4, "*", "txt") === null);
check(".txt still refuses ~", wrap("text", 0, 4, "~", "txt") === null);
equal(".txt 「 wraps", wrap("text", 0, 4, "「", "txt")?.doc, "「text」");
equal(".txt ( wraps", wrap("text", 0, 4, "(", "txt")?.doc, "(text)");
equal(".txt 《 wraps", wrap("text", 0, 4, "《", "txt")?.doc, "《text》");

/* ---------------------------------------------------------------- paste a link */

equal(".md selection + URL becomes a link", linkFromSelection("text", "https://example.com"), "[text](https://example.com)");
equal("pasted link is trimmed", linkFromSelection("  text  ", " https://example.com "), "[text](https://example.com)");
check("plain clipboard text stays a plain paste", linkFromSelection("text", "hello") === null);
check("a selected URL is never nested", linkFromSelection("https://a.example", "https://b.example") === null);
check("a multi-line selection is ignored", linkFromSelection("a\nb", "https://example.com") === null);

/* ---------------------------------------------------------------- Enter continuation */

equal("ordered list continues with the next number", lineItem("1. 第一项")?.continuation, "2. ");
equal("ordered list keeps its own punctuation", lineItem("3) 第三项")?.continuation, "4) ");
equal("task list continues unchecked", lineItem("- [x] 已完成")?.continuation, "- [ ] ");
equal("bullet list continues with its marker", lineItem("- 一项")?.continuation, "- ");
equal("indented bullet keeps its indent", lineItem("  * 一项")?.continuation, "  * ");
equal("quote continues", lineItem("> 引用")?.continuation, "> ");
equal("nested quote continues one level", lineItem(">> 引用")?.continuation, ">> ");
check("prose is not a list item", lineItem("普通正文") === null);
check("a bare asterisk is not a list item", lineItem("*斜体*") === null);

const emptyOrdered = lineItem("2. ");
equal("empty ordered item is empty", emptyOrdered?.content, "");
equal("empty ordered item clears its prefix", exitItemChange(emptyOrdered!), { from: 0, to: 3, insert: "" });
const emptyTask = lineItem("- [ ] ");
equal("empty task clears its prefix", exitItemChange(emptyTask!), { from: 0, to: 6, insert: "" });
const emptyQuote = lineItem("> ");
equal("empty quote leaves the quote", exitItemChange(emptyQuote!), { from: 0, to: 2, insert: "" });
const nestedQuote = lineItem(">> ");
equal("empty nested quote loses one level", exitItemChange(nestedQuote!), { from: 0, to: 3, insert: "> " });
equal("indented quote exits cleanly", exitItemChange(lineItem("  > ")!), { from: 0, to: 4, insert: "" });

/* ---------------------------------------------------------------- headings */

equal("Ctrl+2 turns prose into H2", headingLineChange("正文", 2), { from: 0, to: 0, insert: "## " });
equal("Ctrl+2 again removes H2", headingLineChange("## 正文", 2), { from: 0, to: 3, insert: "" });
equal("Ctrl+3 replaces H2 with H3", headingLineChange("## 正文", 3), { from: 0, to: 3, insert: "### " });
equal("heading levels are read back", headingLevel("###### deep"), 6);
equal("Ctrl+0 clears any level", clearHeadingLineChange("### 正文"), { from: 0, to: 4, insert: "" });
check("Ctrl+0 on prose changes nothing", clearHeadingLineChange("正文") === null);
equal("up to three leading spaces are respected", headingLineChange("   正文", 1), { from: 3, to: 3, insert: "# " });
equal("deeper indentation clamps to three", headingLineChange("     正文", 1), { from: 3, to: 3, insert: "# " });

/* ---------------------------------------------------------------- task toggle */

function apply(doc: string, change: LineChange | null) {
  return change ? doc.slice(0, change.from) + change.insert + doc.slice(change.to) : null;
}

equal("Ctrl+Enter checks a task", apply("- [ ] 待办", toggleTaskChange("- [ ] 待办")), "- [x] 待办");
equal("Ctrl+Enter unchecks a task", apply("- [x] 待办", toggleTaskChange("- [x] 待办")), "- [ ] 待办");
equal("Ctrl+Enter upgrades a plain bullet", apply("- 待办", toggleTaskChange("- 待办")), "- [ ] 待办");
equal("Ctrl+Enter accepts upper-case X", apply("* [X] 完成", toggleTaskChange("* [X] 完成")), "* [ ] 完成");
check("Ctrl+Enter on prose is not consumed", toggleTaskChange("正文") === null);
check("Ctrl+Enter on a quote is not consumed", toggleTaskChange("> 待办") === null);

/* ---------------------------------------------------------------- inline formats */

equal("Ctrl+I wraps italic", inlineFormatChange("text", "italic"), "*text*");
equal("Ctrl+I again unwraps italic", inlineFormatChange("*text*", "italic"), "text");
equal("Ctrl+Shift+X wraps strikethrough", inlineFormatChange("text", "strike"), "~~text~~");
equal("Ctrl+Shift+X again unwraps strikethrough", inlineFormatChange("~~text~~", "strike"), "text");
equal("Ctrl+Shift+K wraps inline code", inlineFormatChange("text", "code"), "`text`");
equal("Ctrl+Shift+K again unwraps inline code", inlineFormatChange("`text`", "code"), "text");
equal("Ctrl+Alt+B wraps bold", inlineFormatChange("text", "bold"), "**text**");
equal("Ctrl+Alt+B again unwraps bold", inlineFormatChange("**text**", "bold"), "text");
equal("Ctrl+Shift+L wraps a link", inlineFormatChange("text", "link"), "[text](url)");
equal("Ctrl+Shift+L on an existing link unwraps it", inlineFormatChange("[text](https://a.example)", "link"), "text");
equal("Ctrl+Shift+L turns a bare URL into its own link", inlineFormatChange("https://a.example", "link"), "[https://a.example](https://a.example)");

equal("italic keeps CJK text intact", inlineFormatChange("中文", "italic"), "*中文*");
equal("bold leaves an inner italic run alone", inlineFormatChange("*强调*", "bold"), "***强调***");
equal("bold on an already-bold run does not double the markers", inlineFormatChange("**a**", "bold"), "a");
equal("inline code refuses to nest backticks", inlineFormatChange("`a`", "code"), "a");
equal("strikethrough keeps inner text verbatim", inlineFormatChange("a~~b", "strike"), "~~a~~b~~");

equal("the five chords are the documented ones", Object.fromEntries(
  Object.entries(INLINE_FORMATS).map(([name, entry]) => [name, entry.key])),
  { italic: "Mod-i", strike: "Mod-Shift-x", code: "Mod-Shift-k", bold: "Mod-Alt-b", link: "Mod-Shift-l" });
check("Ctrl+B is never claimed by bold", INLINE_FORMATS.bold.key !== "Mod-b");

/* ---------------------------------------------------------------- report */

if (failures.length) {
  console.error("FAILED " + failures.length + " check(s):");
  for (const failure of failures) console.error("  ✗ " + failure);
  process.exit(1);
}
console.log("muscle rules: " + passed + " checks passed");
