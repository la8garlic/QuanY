/**
 * Honest source, gently dimmed — the left pane of the split view.
 *
 * This is deliberately *not* Live Preview. Nothing is hidden, replaced, collapsed or resized:
 * every byte of the Markdown source stays on screen, on its own line, with its own height. The
 * only thing that changes is contrast — punctuation gets a quiet ink, headings get weight and
 * the accent colour, code gets a monospace wash, quotes get a hairline — so the eye reads
 * structure while the writer still edits the real file.
 *
 * Because no decoration changes line height, the caret can move up and down without the page
 * shifting under it: zero hidden lines, zero jumps.
 */
import { syntaxTree } from "@codemirror/language";
import type { Range } from "@codemirror/state";
import { Decoration, EditorView, ViewPlugin, type DecorationSet, type ViewUpdate } from "@codemirror/view";
import type { SyntaxNode } from "@lezer/common";

const dim = Decoration.mark({ class: "md-src-mark" });
const strong = Decoration.mark({ class: "md-src-strong" });
const emphasis = Decoration.mark({ class: "md-src-em" });
const strike = Decoration.mark({ class: "md-src-strike" });
const code = Decoration.mark({ class: "md-src-code" });

const lineClass = (name: string) => Decoration.line({ class: name });
const headingLines = [1, 2, 3, 4, 5, 6].map(level => lineClass("md-src-h" + level));
const codeLine = lineClass("md-src-code-line");
const quoteLine = lineClass("md-src-quote");

/** Nodes that are pure syntax: their glyphs stay, only their colour drops back. */
const MARK_NODES = new Set([
  "HeaderMark", "QuoteMark", "ListMark", "TaskMarker", "EmphasisMark", "StrongEmphasisMark",
  "StrikethroughMark", "CodeMark", "LinkMark", "ImageMark", "URL", "CodeInfo",
]);

/** Style only the content between a node's opening and closing mark, never the marks. */
function betweenMarks(node: SyntaxNode, markName: string) {
  const first = node.firstChild;
  const last = node.lastChild;
  if (!first || !last || first === last) return null;
  if (first.name !== markName || last.name !== markName) return null;
  return first.to < last.from ? { from: first.to, to: last.from } : null;
}

function buildDecorations(view: EditorView): DecorationSet {
  const { state } = view;
  const doc = state.doc;
  const ranges: Range<Decoration>[] = [];
  const quoted = new Set<number>();
  const add = (decoration: Decoration, from: number, to: number) => {
    if (from < to) ranges.push(decoration.range(from, to));
  };
  const addLines = (decoration: Decoration, from: number, to: number, seen?: Set<number>) => {
    const first = doc.lineAt(from).number;
    const last = doc.lineAt(to).number;
    for (let number = first; number <= last; number++) {
      const line = doc.line(number);
      if (seen) {
        if (seen.has(line.from)) continue;
        seen.add(line.from);
      }
      ranges.push(decoration.range(line.from));
    }
  };

  for (const visible of view.visibleRanges) {
    syntaxTree(state).iterate({
      from: visible.from,
      to: visible.to,
      enter(node) {
        switch (node.name) {
          case "ATXHeading1": case "ATXHeading2": case "ATXHeading3":
          case "ATXHeading4": case "ATXHeading5": case "ATXHeading6":
            ranges.push(headingLines[Number(node.name.slice(-1)) - 1]!.range(doc.lineAt(node.from).from));
            return true;
          case "Blockquote":
            addLines(quoteLine, node.from, node.to, quoted);
            return true;
          case "FencedCode": {
            const marks = node.node.getChildren("CodeMark");
            if (marks.length < 2) return false;
            addLines(codeLine, node.from, node.to);
            for (const mark of marks) add(dim, mark.from, mark.to);
            const info = node.node.getChild("CodeInfo");
            if (info) add(dim, info.from, info.to);
            return false;
          }
          case "InlineCode": {
            const content = betweenMarks(node.node, "CodeMark");
            if (content) add(code, content.from, content.to);
            for (const mark of node.node.getChildren("CodeMark")) add(dim, mark.from, mark.to);
            return false;
          }
          case "StrongEmphasis": {
            const content = betweenMarks(node.node, "EmphasisMark");
            if (content) add(strong, content.from, content.to);
            return true;
          }
          case "Emphasis": {
            const content = betweenMarks(node.node, "EmphasisMark");
            if (content) add(emphasis, content.from, content.to);
            return true;
          }
          case "Strikethrough": {
            const content = betweenMarks(node.node, "StrikethroughMark");
            if (content) add(strike, content.from, content.to);
            return true;
          }
          default:
            if (MARK_NODES.has(node.name)) {
              add(dim, node.from, node.to);
              return false;
            }
            return true;
        }
      },
    });
  }

  return Decoration.set(ranges, true);
}

const sourceDimming = ViewPlugin.fromClass(class {
  decorations: DecorationSet;
  constructor(view: EditorView) { this.decorations = buildDecorations(view); }
  update(update: ViewUpdate) {
    if (update.docChanged || update.viewportChanged) this.decorations = buildDecorations(update.view);
  }
}, { decorations: plugin => plugin.decorations });

/** The split view's left-pane extension: source only, no widgets, no replaced ranges. */
export function sourceDimmingExtension() {
  return sourceDimming;
}
