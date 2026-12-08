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

function normalizeHttpUrl(raw: string): string | null {
  const trimmed = raw.trim();
  const unwrapped = trimmed.startsWith("<") && trimmed.endsWith(">") ? trimmed.slice(1, -1).trim() : trimmed;
  if (!/^https?:\/\//i.test(unwrapped)) return null;
  try {
    const parsed = new URL(unwrapped);
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? unwrapped : null;
  } catch {
    return null;
  }
}

/** The URL node or enclosing Markdown `Link` in the Lezer tree, when the pointer is inside one. */
function urlFromTree(state: EditorState, pos: number): string | null {
  let node = syntaxTree(state).resolveInner(pos, 1);
  while (node) {
    if (node.name === "URL") return normalizeHttpUrl(state.doc.sliceString(node.from, node.to));
    if (node.name === "Link") {
      const urlNode = node.getChild("URL");
      return urlNode ? normalizeHttpUrl(state.doc.sliceString(urlNode.from, urlNode.to)) : null;
    }
    if (!node.parent) break;
    node = node.parent;
  }
  return null;
}

/**
 * The link under `pos`, or `null` when there is none.
 *
 * `.md` asks the Lezer tree first so an autolink and a `[text](url)` target (including clicking
 * `[text]`) resolve to exactly the span the renderer would have made clickable; both formats then
 * fall back to scanning the line for a bare `http(s)` URL that covers the offset.
 */
export function detectUrlAt(state: EditorState, pos: number, format: DocumentExtension): string | null {
  if (pos < 0 || pos > state.doc.length) return null;
  if (format === "md") {
    const fromTree = urlFromTree(state, pos) ?? (pos > 0 ? urlFromTree(state, pos - 1) : null);
    if (fromTree) return fromTree;
  }
  const line = state.doc.lineAt(pos);
  for (const match of line.text.matchAll(new RegExp(bareUrl, "g"))) {
    const from = line.from + match.index;
    if (pos >= from && pos <= from + match[0].length) {
      const valid = normalizeHttpUrl(match[0]);
      if (valid) return valid;
    }
  }
  return null;
}
