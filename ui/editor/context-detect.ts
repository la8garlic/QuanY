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
import { closesFence, openFence, type Fence } from "../markdown-syntax";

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

/* --------------------------------------------------------------- link targets */

/**
 * Where a link in the text actually leads.
 *
 * The three shapes are deliberately different things to the application: an external address goes
 * to the shell, an in-page `#anchor` scrolls this document, and a relative path opens another
 * document inside QuanY instead of a blank browser tab.
 */
export type LinkTarget =
  | { kind: "external"; url: string }
  | { kind: "anchor"; heading: string }
  | { kind: "relative"; path: string; anchor?: string };

/** The raw destination under the pointer, exactly as written, from the Lezer tree. */
function rawLinkFromTree(state: EditorState, pos: number): string | null {
  let node = syntaxTree(state).resolveInner(pos, 1);
  while (node) {
    if (node.name === "URL") return state.doc.sliceString(node.from, node.to);
    if (node.name === "Link") {
      const urlNode = node.getChild("URL");
      if (urlNode) return state.doc.sliceString(urlNode.from, urlNode.to);
      return null;
    }
    if (!node.parent) break;
    node = node.parent;
  }
  return null;
}

function decodePart(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

/**
 * A heading name reduced to what a reader would say it is: no leading `#`s, no emphasis, code,
 * strikethrough or link syntax marks, and no runs of whitespace.
 */
export function normalizeHeading(text: string): string {
  return text
    .replace(/^\s*#{1,6}\s*/, "")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/[*_`~]+/g, "")
    .replace(/\s+/g, " ")
    .trim()
    .replace(/\s*#+\s*$/, "")
    .trim();
}

/**
 * The 1-based line of the heading `heading` names, or `null` when the document has no such
 * heading.
 *
 * ATX headings only (`# title`), matched on their normalised text: an exact match wins, and a
 * case-insensitive one is the fallback so a Latin title linked in another case still lands.
 */
export function findAnchorLine(text: string, heading: string): number | null {
  const target = normalizeHeading(heading);
  if (!target) return null;
  const lines = text.split("\n");
  let fence: Fence | null = null;
  let loose: number | null = null;
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index]!.replace(/\r$/, "");
    if (fence !== null) {
      if (closesFence(line, fence)) fence = null;
      continue;
    }
    const opened = openFence(line);
    if (opened !== null) {
      fence = opened;
      continue;
    }
    const match = /^\s{0,3}#{1,6}\s+(.+)$/.exec(line);
    if (!match) continue;
    const title = normalizeHeading(match[1]!);
    if (!title) continue;
    if (title === target) return index + 1;
    if (loose === null && title.toLowerCase() === target.toLowerCase()) loose = index + 1;
  }
  return loose;
}

/**
 * A relative document link, or `null` when the address must not be followed.
 *
 * Only a path that stays inside the document folder is accepted: absolute paths, drive letters,
 * UNC prefixes, `..` segments and every other scheme (`file:`, `mailto:`, `javascript:`) are
 * refused here, and the host refuses them again before touching the disk.
 */
export function parseRelativeLink(raw: string): { path: string; anchor: string | null } | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const hash = trimmed.indexOf("#");
  const pathPart = hash >= 0 ? trimmed.slice(0, hash) : trimmed;
  const anchorPart = hash >= 0 ? decodePart(trimmed.slice(hash + 1)).trim() : "";
  const path = decodePart(pathPart).trim();
  if (!path) return null;
  // A scheme, an absolute path, a drive letter or a UNC share is never a workspace reference.
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(path)) return null;
  if (path.startsWith("/") || path.startsWith("\\") || path.startsWith("~")) return null;
  if (path.includes("\0")) return null;
  // `.` is allowed (`./ch02.md` is the commonest way to write a sibling link); `..` is not.
  if (path.split(/[\\/]/).some(segment => segment === "..")) return null;
  if (!/\.(md|txt)$/i.test(path)) return null;
  return { path, anchor: anchorPart || null };
}

/** Classify one raw destination; `null` when it must not be followed at all. */
export function classifyLink(raw: string): LinkTarget | null {
  const trimmed = raw.trim().replace(/^<|>$/g, "").trim();
  if (!trimmed) return null;
  if (/^https?:\/\//i.test(trimmed)) {
    const url = normalizeHttpUrl(trimmed);
    return url === null ? null : { kind: "external", url };
  }
  if (trimmed.startsWith("#")) {
    const heading = decodePart(trimmed.slice(1)).trim();
    return heading ? { kind: "anchor", heading } : null;
  }
  const relative = parseRelativeLink(trimmed);
  if (relative === null) return null;
  return relative.anchor === null
    ? { kind: "relative", path: relative.path }
    : { kind: "relative", path: relative.path, anchor: relative.anchor };
}

/**
 * What the pointer is pointing at, as something the application can act on.
 *
 * A plain-text manuscript has no link syntax, so it only ever yields a bare `http(s)` address —
 * the same answer `detectUrlAt` gives. Markdown is asked through the syntax tree first, because
 * only the tree knows whether `[x](#a)` is a link or just bracketed prose.
 */
export function detectLinkTargetAt(state: EditorState, pos: number, format: DocumentExtension): LinkTarget | null {
  if (pos < 0 || pos > state.doc.length) return null;
  if (format !== "md") {
    const url = detectUrlAt(state, pos, format);
    return url === null ? null : { kind: "external", url };
  }
  const raw = rawLinkFromTree(state, pos) ?? (pos > 0 ? rawLinkFromTree(state, pos - 1) : null);
  if (raw !== null) {
    const target = classifyLink(raw);
    if (target !== null) return target;
  }
  const url = detectUrlAt(state, pos, "md");
  return url === null ? null : { kind: "external", url };
}

