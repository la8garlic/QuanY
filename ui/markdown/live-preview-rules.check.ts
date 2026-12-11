/**
 * Acceptance checks for Markdown Live Preview unified click-to-source reveal rules:
 *
 *   node --test --experimental-transform-types ui/markdown/live-preview-rules.check.ts
 */
import { markdownLanguage } from "@codemirror/lang-markdown";
import {
  blockRevealFootprint, isNonEmptyAtxHeading, shouldRevealBlock, shouldRevealInlineNode,
  shouldRevealLineSyntax, type LineRange, type SelectionSpan,
} from "./live-preview-rules.ts";

let passed = 0;
const failures: string[] = [];

function check(name: string, condition: boolean, detail?: () => string) {
  if (condition) { passed++; return; }
  failures.push(name + (detail ? " — " + detail() : ""));
}

const caret = (pos: number): SelectionSpan[] => [{ from: pos, to: pos, head: pos, empty: true }];
const range = (from: number, to: number): SelectionSpan[] => [{ from, to, head: to, empty: false }];
const lineCaret = (line: number): LineRange[] => [{ first: line, last: line, empty: true }];
const lineSpan = (first: number, last: number): LineRange[] => [{ first, last, empty: false }];

/* ---------------------------------------------------------------- heading / quote / hr line */

// Line: "### JSON 与纯文本围栏" spans [0, 14].
check("clicking heading reveals ### source", shouldRevealLineSyntax(caret(8), 0, 14, false));
check("caret at heading start reveals ### source", shouldRevealLineSyntax(caret(0), 0, 14, false));
check("caret on another line hides ###", !shouldRevealLineSyntax(caret(20), 0, 14, false));
check("single-line selection inside heading keeps ### revealed", shouldRevealLineSyntax(range(4, 10), 0, 14, false));
check("multi-line selection across heading keeps ### hidden", !shouldRevealLineSyntax(range(0, 30), 0, 14, false));
check("active pointer drag freezes reveal", !shouldRevealLineSyntax(caret(8), 0, 14, true));
check("multi-cursor keeps ### hidden", !shouldRevealLineSyntax([...caret(4), ...caret(20)], 0, 14, false));

/* ---------------------------------------------------------------- inline constructs */

// Line [0, 20]: "前文 **加粗** 后文" -> StrongEmphasis [3, 9].
check("caret outside **bold** on same line keeps ** hidden", !shouldRevealInlineNode(caret(1), 3, 9, 0, 20, false));
check("caret inside **bold** reveals **", shouldRevealInlineNode(caret(6), 3, 9, 0, 20, false));
check("caret at **bold** boundary reveals **", shouldRevealInlineNode(caret(3), 3, 9, 0, 20, false));
check("single-line selection touching **bold** keeps ** revealed", shouldRevealInlineNode(range(5, 7), 3, 9, 0, 20, false));
check("multi-line selection across **bold** keeps ** hidden", !shouldRevealInlineNode(range(0, 40), 3, 9, 0, 20, false));
check("pointer drag freezes **bold** reveal", !shouldRevealInlineNode(caret(6), 3, 9, 0, 20, true));

/* ---------------------------------------------------------------- block widgets (code / table / chart / math) */

// Code block spans lines 49..54.
check("collapsed caret inside code block unfolds to plain source", shouldRevealBlock(lineCaret(52), 49, 54));
check("collapsed caret on opening fence unfolds to plain source", shouldRevealBlock(lineCaret(49), 49, 54));
check("collapsed caret outside code block renders card", !shouldRevealBlock(lineCaret(48), 49, 54));
check("selection strictly inside code block keeps plain source open", shouldRevealBlock(lineSpan(50, 53), 49, 54));
check("selection starting above code block and crossing it keeps card", !shouldRevealBlock(lineSpan(47, 52), 49, 54));
check("selection starting inside code block and ending below keeps card", !shouldRevealBlock(lineSpan(52, 57), 49, 54));
check("selection across entire document keeps card", !shouldRevealBlock(lineSpan(1, 63), 49, 54));
check("multi-cursor never unfolds block widgets", !shouldRevealBlock([...lineCaret(50), ...lineCaret(52)], 49, 54));

check("footprint distinguishes caret from range on same line",
  blockRevealFootprint(lineCaret(52)) !== blockRevealFootprint(lineSpan(52, 52)));
check("footprint matches identical single-line range",
  blockRevealFootprint(lineSpan(50, 53)) === blockRevealFootprint(lineSpan(50, 53)));
const sampleBlocks = [{ first: 49, last: 54 }, { first: 60, last: 65 }];
check("prose caret moves keep block footprint empty and stable",
  blockRevealFootprint(lineCaret(10), sampleBlocks) === ""
  && blockRevealFootprint(lineCaret(10), sampleBlocks) === blockRevealFootprint(lineCaret(40), sampleBlocks));
check("caret inside block produces block index footprint",
  blockRevealFootprint(lineCaret(52), sampleBlocks) === "0");
check("selection crossing block boundary keeps block footprint empty",
  blockRevealFootprint(lineSpan(47, 52), sampleBlocks) === "");

/* ---------------------------------------------------------------- multi-line inline & syntax guards */

// Multi-line **bold\ntext** spanning line 1 [0..8] and line 2 [9..16] -> node [2..15].
check("caret on line 2 of multi-line **bold** reveals **",
  shouldRevealInlineNode(caret(12), 2, 15, 0, 16, false));
check("caret on line 1 of multi-line **bold** reveals **",
  shouldRevealInlineNode(caret(5), 2, 15, 0, 16, false));

/* ---------------------------------------------------------------- Lezer syntax edge cases */

function isClosedFencedCode(src: string): boolean {
  const tree = markdownLanguage.parser.parse(src);
  let closed = false;
  tree.iterate({
    enter(node) {
      if (node.name === "FencedCode") {
        closed = node.node.getChildren("CodeMark").length >= 2;
        return false;
      }
    },
  });
  return closed;
}

function isInlineLink(src: string): boolean {
  const tree = markdownLanguage.parser.parse(src);
  let found = false;
  tree.iterate({
    enter(node) {
      if (node.name === "Link") {
        const marks = node.node.getChildren("LinkMark");
        found = marks.length >= 4
          && src.slice(marks[0]!.from, marks[0]!.to) === "["
          && src.slice(marks[1]!.from, marks[1]!.to) === "]"
          && src.slice(marks[2]!.from, marks[2]!.to) === "("
          && src.slice(marks[marks.length - 1]!.from, marks[marks.length - 1]!.to) === ")";
      }
    },
  });
  return found;
}

check("unclosed ```text fence is NOT a valid code block", !isClosedFencedCode("```text\nhello"));
check("unclosed ~~~ fence is NOT a valid code block", !isClosedFencedCode("~~~\nhello"));
check("trailing garbage on closing fence is NOT a valid code block", !isClosedFencedCode("```text\nhello\n```extra"));
check("shorter closing fence is NOT a valid code block", !isClosedFencedCode("````text\nhello\n```"));
check("properly closed ```text fence IS a valid code block", isClosedFencedCode("```text\nhello\n```"));
check("properly closed ~~~ fence IS a valid code block", isClosedFencedCode("~~~\nhello\n~~~"));

check("bare [TODO] is NOT an inline link", !isInlineLink("[TODO]"));
check("bare [1] footnote marker is NOT an inline link", !isInlineLink("[1]"));
check("bare [x] in prose is NOT an inline link", !isInlineLink("status [x] ok"));
check("[label](url) IS an inline link", isInlineLink("[label](https://example.com)"));
check("empty ATX heading ##  is rejected", !isNonEmptyAtxHeading("## "));
check("empty ATX heading with closing hashes ## ## is rejected", !isNonEmptyAtxHeading("## ##"));
check("empty ATX heading with trailing hashes and spaces ## ###   is rejected", !isNonEmptyAtxHeading("## ###   "));
check("ATX heading ending with C# is accepted", isNonEmptyAtxHeading("## C#"));
check("non-empty ATX heading ## 标题 is accepted", isNonEmptyAtxHeading("## 标题"));
check("Setext underline --- is NOT an ATX heading", !isNonEmptyAtxHeading("---"));
check("StrongEmphasis uses EmphasisMark children in Lezer", (() => {
  const tree = markdownLanguage.parser.parse("**bold**");
  let ok = false;
  tree.iterate({
    enter(node) {
      if (node.name === "StrongEmphasis") {
        ok = node.node.firstChild?.name === "EmphasisMark" && node.node.lastChild?.name === "EmphasisMark";
        return false;
      }
    },
  });
  return ok;
})());
check("LinkReference URL belongs to LinkReference, not Image", (() => {
  const tree = markdownLanguage.parser.parse('[id]: https://example.com "title"');
  let urlParent = "";
  tree.iterate({
    enter(node) {
      if (node.name === "URL") urlParent = node.node.parent?.name ?? "";
    },
  });
  return urlParent === "LinkReference";
})());

/* ---------------------------------------------------------------- report */

if (failures.length) {
  console.error("FAILED " + failures.length + " check(s):");
  for (const failure of failures) console.error("  ✗ " + failure);
  process.exit(1);
}
console.log("live preview rules: " + passed + " checks passed");
