/**
 * Pure reveal rules for Markdown Live Preview (unified click-to-source model).
 *
 * Every Markdown construct follows the same predictable contract as the Mermaid diagram:
 *   - While unfocused (or while a multi-line drag sweeps across the page), it renders cleanly
 *     with syntax markers hidden via `Decoration.replace({})` and visual blocks rendered as cards.
 *   - Clicking into a heading (`### 标题`), quote (`> `), inline token (`**bold**`, `` `code` ``,
 *     `[text](url)`), or block widget (code block, table, Mermaid/ECharts chart, math) unfolds
 *     that construct's Markdown source so you can edit and select raw text directly — while
 *     heading/inline typography stays applied so lines never collapse vertically or jitter.
 *   - Leaving the construct folds it cleanly back into its rendered form.
 *
 * Kept free of CodeMirror and DOM imports so plain Node checks can test every rule directly.
 */

export interface SelectionSpan {
  readonly from: number;
  readonly to: number;
  readonly head: number;
  readonly empty: boolean;
}

export interface LineRange {
  readonly first: number;
  readonly last: number;
  readonly empty: boolean;
}

/**
 * Whether a single-line heading/quote prefix (`## `, `> `) or horizontal rule should show its
 * raw Markdown markers on `lineFrom..lineTo`.
 *
 *   - Single collapsed caret on this line (outside an active pointer drag): reveal.
 *   - Non-empty selection strictly contained on this single line (e.g. dragging inside a heading
 *     you already clicked into): keep revealed so selecting text on the active line never jumps.
 *   - Multi-line selection sweeping across lines (or mid-drag from elsewhere): stay hidden so
 *     dragging across the document never shifts headings under the pointer.
 */
export function shouldRevealLineSyntax(
  ranges: readonly SelectionSpan[],
  lineFrom: number,
  lineTo: number,
  pointerSelecting: boolean,
): boolean {
  if (ranges.length !== 1) return false;
  const main = ranges[0]!;
  if (pointerSelecting) return false;
  return main.from >= lineFrom && main.to <= lineTo;
}

/**
 * Whether an inline Markdown construct (`**bold**`, `*em*`, `` `code` ``, `~~del~~`, `[text](url)`,
 * `![alt](url)`, `$math$`, `[x]`) should reveal its raw syntax markers.
 *
 * Reveals when a single caret sits inside/at the node OR when a single-line selection stays
 * within the same line touching the node (outside an active drag). Multi-line selections keep
 * inline syntax hidden so dragging across paragraphs never causes horizontal reflow.
 */
export function shouldRevealInlineNode(
  ranges: readonly SelectionSpan[],
  nodeFrom: number,
  nodeTo: number,
  lineFrom: number,
  lineTo: number,
  pointerSelecting: boolean,
): boolean {
  if (pointerSelecting || ranges.length !== 1) return false;
  const main = ranges[0]!;
  if (main.from < lineFrom || main.to > lineTo) return false;
  return main.from <= nodeTo && main.to >= nodeFrom;
}

/**
 * Whether a replaced block widget (code block, table, chart, display math) should unfold to
 * raw Markdown source.
 *
 *   - A collapsed caret inside the block opens it (click or arrow keys).
 *   - A selection strictly contained inside the block keeps it open while selecting/editing.
 *   - A selection crossing the block from outside keeps the rendered card intact so dragging
 *     across the document never explodes raw lines under the pointer.
 */
export function shouldRevealBlock(
  lineRanges: readonly LineRange[],
  blockFirstLine: number,
  blockLastLine: number,
): boolean {
  if (lineRanges.length !== 1) return false;
  const range = lineRanges[0]!;
  return range.first >= blockFirstLine && range.last <= blockLastLine;
}

/** Comparable fingerprint of `lineRanges` so unchanged moves skip rebuilding block decorations. */
export function blockRevealFootprint(
  lineRanges: readonly LineRange[],
  blocks?: readonly { first: number; last: number }[],
): string {
  if (blocks !== undefined) {
    if (lineRanges.length !== 1) return "";
    const range = lineRanges[0]!;
    const hit: number[] = [];
    for (let index = 0; index < blocks.length; index++) {
      const block = blocks[index]!;
      if (range.first >= block.first && range.last <= block.last) hit.push(index);
    }
    return hit.join(",");
  }
  return lineRanges
    .map(range => (range.empty ? `c:${range.first}` : `r:${range.first}-${range.last}`))
    .join("|");
}

/**
 * Whether `lineText` is a non-empty Markdown ATX heading (`#`..`######` + whitespace + non-empty
 * title). Bare `## ` with nothing after it stays plain text so it never vanishes when unfocused.
 */
export function isNonEmptyAtxHeading(lineText: string): boolean {
  const match = /^ {0,3}(#{1,6})[ \t]+(.+)$/.exec(lineText);
  if (!match) return false;
  return match[2]!.replace(/(?:^|[ \t]+)#+[ \t]*$/, "").trim().length > 0;
}
