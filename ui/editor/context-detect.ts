/**
 * What the pointer is actually pointing at.
 *
 * A right-click can only offer "open this link" when there really is a link under the pointer,
 * so this module answers that question from the document itself rather than from a guess about
 * the pixel: the Markdown syntax tree first, because it knows where a real `URL` node starts and
 * ends, and a line-level scan second, because plain text has no tree to ask.
 */
import { syntaxTree } from "@codemirror/language";
import type { EditorState } from "@codemirror/state";
import type { DocumentExtension } from "../formats";

/**
 * A bare link in running text. The closing brackets and quotes are excluded because a URL that
 * ends inside `)` or `」` is almost always the sentence's punctuation, not part of the address.
 */
const bareUrl = /https?:\/\/[^\s)>"'\]）】」]+/;

/** The URL node a Markdown tree gives us, when the pointer is inside one. */
function urlFromTree(state: EditorState, pos: number): string | null {
  let node = syntaxTree(state).resolveInner(pos, 1);
  while (node.parent) {
    if (node.name === "URL") return state.doc.sliceString(node.from, node.to);
    node = node.parent;
  }
  return null;
}

/**
 * The link under `pos`, or `null` when there is none.
 *
 * `.md` asks the Lezer tree first so an autolink and a `[text](url)` target resolve to exactly
 * the span the renderer would have made clickable; both formats then fall back to scanning the
 * line for a bare URL that covers the offset.
 */
export function detectUrlAt(state: EditorState, pos: number, format: DocumentExtension): string | null {
  if (pos < 0 || pos > state.doc.length) return null;
  if (format === "md") {
    const fromTree = urlFromTree(state, pos) ?? urlFromTree(state, Math.max(0, pos - 1));
    if (fromTree) return fromTree;
  }
  const line = state.doc.lineAt(pos);
  for (const match of line.text.matchAll(new RegExp(bareUrl, "g"))) {
    const from = line.from + match.index;
    if (pos >= from && pos <= from + match[0].length) return match[0];
  }
  return null;
}
