/**
 * Collapsing a whole chapter without leaving the writing surface.
 *
 * CodeMirror already knows how to hide a range and show a placeholder; what it does not know is
 * where a chapter ends in a manuscript that is either Markdown or plain Chinese prose. This
 * module supplies that one rule through a `foldService`, so folding reuses the installed engine
 * instead of inventing a second decoration system — and because no fold gutter is registered,
 * nothing takes a column away from the text. A section is collapsed and expanded from the
 * editor's right-click menu instead.
 */
import { codeFolding, foldEffect, foldedRanges, foldService, unfoldEffect } from "@codemirror/language";
import { Facet, Transaction, type EditorState, type Extension, type Text } from "@codemirror/state";
import type { EditorView } from "@codemirror/view";
import { markdownHeadingLevel, plainHeadingLevel, type DocumentExtension } from "../formats";
import { closesFence, openFence, type Fence } from "../markdown-syntax";

/** Which document format a viewport folds as; the extension is per-state, so this is a facet. */
const foldFormat = Facet.define<DocumentExtension>();

interface HeadingIndex {
  /** Level of every heading, keyed by its 1-based line number. */
  headings: Map<number, { level: number; from: number; to: number }>;
  /** Where each heading's body ends: the next heading of the same or a shallower level. */
  ends: Map<number, number>;
}

/** Two caches rather than one, because the same `Text` may be read under either format. */
const markdownIndexes = new WeakMap<Text, HeadingIndex>();
const plainIndexes = new WeakMap<Text, HeadingIndex>();

function buildIndex(doc: Text, format: DocumentExtension): HeadingIndex {
  const headings = new Map<number, { level: number; from: number; to: number }>();
  const ends = new Map<number, number>();
  const ordered: { line: number; level: number; from: number; to: number }[] = [];
  let fence: Fence | null = null;
  for (let number = 1; number <= doc.lines; number++) {
    const line = doc.line(number);
    if (format === "md") {
      // A `#` inside a fenced block is code, not a heading, so the fence state is tracked first.
      if (fence) { if (closesFence(line.text, fence)) fence = null; continue; }
      const opened = openFence(line.text);
      if (opened) { fence = opened; continue; }
      const level = markdownHeadingLevel(line.text);
      if (level !== null) ordered.push({ line: number, level, from: line.from, to: line.to });
      continue;
    }
    const level = plainHeadingLevel(line.text);
    if (level !== null) ordered.push({ line: number, level, from: line.from, to: line.to });
  }
  for (let index = 0; index < ordered.length; index++) {
    const heading = ordered[index]!;
    headings.set(heading.line, { level: heading.level, from: heading.from, to: heading.to });
    // The body runs up to the newline before the next heading that is not deeper, or to the end of the document.
    let end = doc.length;
    for (let next = index + 1; next < ordered.length; next++) {
      if (ordered[next]!.level <= heading.level) { end = ordered[next]!.from - 1; break; }
    }
    ends.set(heading.line, end);
  }
  return { headings, ends };
}

function indexOf(state: EditorState): HeadingIndex {
  const format = state.facet(foldFormat)[0] ?? "txt";
  const cache = format === "md" ? markdownIndexes : plainIndexes;
  const existing = cache.get(state.doc);
  if (existing) return existing;
  const built = buildIndex(state.doc, format);
  cache.set(state.doc, built);
  return built;
}

/**
 * The range a heading line would hide: everything after the heading text, up to the next
 * heading of the same or a shallower level. `null` when the line is not a heading or has no body.
 */
function headingFoldRange(state: EditorState, lineNo: number): { from: number; to: number } | null {
  const index = indexOf(state);
  const heading = index.headings.get(lineNo);
  const end = index.ends.get(lineNo);
  if (!heading || end === undefined) return null;
  // A heading immediately followed by another heading has nothing but a newline to hide.
  if (end - heading.to < 2) return null;
  return { from: heading.to, to: end };
}

function findFoldOnLine(state: EditorState, lineNo: number): { from: number; to: number } | null {
  if (lineNo < 1 || lineNo > state.doc.lines) return null;
  const line = state.doc.line(lineNo);
  let found: { from: number; to: number } | null = null;
  foldedRanges(state).between(line.from, line.to, (from, to) => {
    if (!found && from >= line.from && from <= line.to) found = { from, to };
  });
  return found;
}

/** Whether the line is a heading that could be collapsed, and whether it currently is. */
export function headingFoldStateAt(state: EditorState, lineNo: number): "foldable" | "folded" | null {
  if (findFoldOnLine(state, lineNo)) return "folded";
  const range = headingFoldRange(state, lineNo);
  return range ? "foldable" : null;
}

/** Collapse or expand the section that starts on `lineNo`; `false` when there is nothing to do. */
export function toggleHeadingFoldAt(view: EditorView, lineNo: number): boolean {
  const existing = findFoldOnLine(view.state, lineNo);
  if (existing) {
    view.dispatch({
      effects: unfoldEffect.of(existing),
      annotations: Transaction.addToHistory.of(false),
    });
    return true;
  }
  const range = headingFoldRange(view.state, lineNo);
  if (!range) return false;
  view.dispatch({
    effects: foldEffect.of(range),
    // Folding is a view change, never an edit: it must not reach the undo history or the host.
    annotations: Transaction.addToHistory.of(false),
  });
  return true;
}

/** The folding extension of one viewport, built for the format that viewport is showing. */
export function headingFoldExtension(format: DocumentExtension): Extension {
  return [
    codeFolding({ placeholderText: "…" }),
    foldFormat.of(format),
    foldService.of((state, lineStart) => {
      const line = state.doc.lineAt(lineStart);
      // The service is asked per line block; only the heading's own line may answer.
      return line.from === lineStart ? headingFoldRange(state, line.number) : null;
    }),
  ];
}
