
import type { Text } from "@codemirror/state";
import { closesFence, openFence, type Fence } from "./markdown-syntax";

export interface OutlineItem { level: 1 | 2 | 3 | 4 | 5 | 6; title: string; pos: number; line: number; ratio: number }
type RawOutlineItem = Omit<OutlineItem, "ratio">;
export type DocumentExtension = "txt" | "md";
interface DocumentFormat {
  extension: DocumentExtension;
  parseOutline(doc: Text): readonly OutlineItem[];
}

const outlineBlocks = new WeakMap<Text, readonly OutlineItem[]>();
/**
 * Headings of one node, relative to that node's own start.
 *
 * The document tree is persistent: an edit rebuilds only the nodes on the path to the change and
 * reuses every other leaf by identity. Caching per node therefore turns a keystroke into a rescan
 * of the touched line plus a merge of the untouched siblings, instead of a full walk with a regex
 * over every line of the document.
 */
const plainNodes = new WeakMap<Text, readonly RawOutlineItem[]>();
const markdownOutlines = new WeakMap<Text, readonly OutlineItem[]>();
interface MarkdownAtom { text: string; heading: ReturnType<typeof markdownHeading>; opener: Fence | null }
const markdownAtoms = new WeakMap<Text, readonly MarkdownAtom[]>();
const chineseNumber = "[\\d０-９〇零一二两三四五六七八九十百千万壹贰叁肆伍陆柒捌玖拾佰仟]+";
const chapter = new RegExp("^第\\s*" + chineseNumber + "\\s*[章节回卷幕]");
const section = new RegExp("^" + chineseNumber + "、");

/**
 * Where a heading sits in the document, 0..1. The margin ruler positions its ticks from this, so
 * a heading near the end of a long file lands near the bottom of the rail instead of being
 * spread evenly.
 */
function withRatio(items: readonly RawOutlineItem[], doc: Text): readonly OutlineItem[] {
  const span = Math.max(1, doc.length);
  return items.map(item => ({ ...item, ratio: item.pos / span }));
}

function plainItems(doc: Text): readonly RawOutlineItem[] {
  const known = plainNodes.get(doc);
  if (known) return known;
  const items: RawOutlineItem[] = [];
  if (doc.children) {
    let pos = 0, lines = 0;
    for (const child of doc.children) {
      // An untouched child answers from the cache; only its offset has to be added.
      for (const item of plainItems(child)) {
        items.push({ ...item, pos: item.pos + pos, line: item.line + lines });
      }
      pos += child.length + 1;
      lines += child.lines;
    }
  } else {
    let pos = 0, line = 1;
    for (const raw of doc.iterLines()) {
      const title = raw.trim();
      const markdown = /^(#{1,2})\s+(.+)$/.exec(title);
      if (markdown) {
        items.push({ level: markdown[1] === "#" ? 1 : 2, title: markdown[2]!, pos, line });
      } else if (chapter.test(title) || section.test(title)) {
        items.push({ level: chapter.test(title) ? 1 : 2, title, pos, line });
      }
      pos += raw.length + 1;
      line++;
    }
  }
  plainNodes.set(doc, items);
  return items;
}

/** Plain text keeps two levels: `第 N 章` / `一、` and the two shallowest Markdown headings. */
function plainOutline(doc: Text): readonly OutlineItem[] {
  const existing = outlineBlocks.get(doc);
  if (existing) return existing;
  const items = withRatio(plainItems(doc), doc);
  outlineBlocks.set(doc, items);
  return items;
}

/** 1-based closing line of a closed YAML frontmatter block starting on line 1, or 0. */
function frontmatterEndLine(doc: Text): number {
  const lines = markdownLines(doc);
  if (lines.length < 2 || !/^---[ \t]*$/.test(lines[0]!.text)) return 0;
  for (let n = 1; n < lines.length; n++) {
    if (/^(?:---|\.\.\.)[ \t]*$/.test(lines[n]!.text)) return n + 1;
  }
  return 0;
}

/** Parsed line blocks inherit identity from unchanged CM Text children. */
function markdownLines(doc: Text): readonly MarkdownAtom[] {
  const cached = markdownAtoms.get(doc);
  if (cached) return cached;
  const lines: MarkdownAtom[] = [];
  if (doc.children) {
    for (const child of doc.children) for (const line of markdownLines(child)) lines.push(line);
  } else {
    for (const text of doc.iterLines()) lines.push({ text, heading: markdownHeading(text), opener: openFence(text) });
  }
  markdownAtoms.set(doc, lines);
  return lines;
}

/**
 * Markdown outline: every ATX heading from `#` to `######`, each keeping its real depth so the
 * outline panel, the margin ruler and the standalone outline window can indent them honestly.
 */
function markdownOutline(doc: Text): readonly OutlineItem[] {
  const existing = markdownOutlines.get(doc);
  if (existing) return existing;
  const items: RawOutlineItem[] = [];
  const skipUntilLine = frontmatterEndLine(doc);
  let pos = 0, line = 1;
  let fence: Fence | null = null;
  for (const atom of markdownLines(doc)) {
    const raw = atom.text;
    if (line <= skipUntilLine) {
      pos += raw.length + 1;
      line++;
      continue;
    }
    if (fence) {
      if (closesFence(raw, fence)) fence = null;
    } else {
      fence = atom.opener;
      if (!fence) {
        const heading = atom.heading;
        if (heading) items.push({ level: heading.level as OutlineItem["level"], title: heading.title, pos, line });
      }
    }
    pos += raw.length + 1;
    line++;
  }
  const outlined = withRatio(items, doc);
  markdownOutlines.set(doc, outlined);
  return outlined;
}

const plainText: DocumentFormat = { extension: "txt", parseOutline: plainOutline };
const markdown: DocumentFormat = { extension: "md", parseOutline: markdownOutline };
const formats = [plainText, markdown];
export const defaultExtension = plainText.extension;

/**
 * A Markdown ATX heading as the outline and the folding engine both read it.
 *
 * They share this rule, so a heading that appears in the margin ruler is exactly a heading that
 * can be collapsed.
 */
export function markdownHeading(line: string): { level: number; title: string } | null {
  const heading = /^ {0,3}(#{1,6})[ \t]+(.+)$/.exec(line);
  if (!heading) return null;
  const title = heading[2]!.replace(/[ \t]+#+[ \t]*$/, "").trim();
  return title ? { level: heading[1]!.length, title } : null;
}

/** The depth of a Markdown ATX heading, or `null` when the line is not one. */
export function markdownHeadingLevel(line: string): number | null {
  return markdownHeading(line)?.level ?? null;
}

/**
 * The depth of a plain-text chapter heading — `第 N 章/节/回/卷/幕` is level 1, `一、` is level 2 —
 * or `null` when the line is ordinary prose.
 */
export function plainHeadingLevel(line: string): 1 | 2 | null {
  const title = line.trim();
  if (chapter.test(title)) return 1;
  if (section.test(title)) return 2;
  return null;
}

export function fileName(path: string) {
  return path.replace(/[\\/]+$/, "").split(/[\\/]/).at(-1)!;
}

export function parentPath(path: string) {
  const slash = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  const parent = slash < 0 ? "" : path.slice(0, slash);
  return parent.endsWith(":") ? parent + "\\" : parent;
}

export function joinPath(root: string, relative: string) {
  return root.replace(/[\\/]+$/, "") + "\\" + relative;
}

export function pathKey(path: string) {
  return path.replaceAll("/", "\\").replace(/[\\]+$/, "").toLowerCase();
}

function formatOf(path: string) {
  const name = fileName(path).toLowerCase();
  return formats.find(format => name.length > format.extension.length + 1 && name.endsWith("." + format.extension));
}

export function documentExtension(path: string | null): DocumentExtension {
  return path === null ? defaultExtension : formatOf(path)?.extension ?? defaultExtension;
}

export function inferDraftFormat(body: string): DocumentExtension {
  for (const line of body.split("\n")) {
    if (openFence(line) || /^ {0,3}(?:#{1,6}[ \t]+\S|\$\$(?:[^$]|$))/.test(line)
      || /^ {0,3}\|?[ \t]*:?-+:?[ \t]*\|[ \t]*:?-+:?(?:[ \t]*\|[ \t]*:?-+:?)*[ \t]*\|?[ \t]*$/.test(line)) return "md";
  }
  return "txt";
}

export function draftSaveName(firstLine: string) {
  const name = firstLine.trim().replace(/^#{1,6}[ \t]+/, "").replace(/[<>:"/\\|?*\p{Cc}]/gu, "")
    .trim().slice(0, 56).replace(/[\uD800-\uDBFF]$/, "").replace(/[. ]+$/, "");
  return /^(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[1-9¹²³])(?:\.|$)/i.test(name) ? "" : name;
}

export function isSupportedPath(path: string) {
  return formatOf(path) !== undefined;
}

export function stripExtension(name: string) {
  const format = formatOf(name);
  return format ? name.slice(0, -format.extension.length - 1) : name;
}

export function parseOutline(doc: Text, format: DocumentExtension) {
  return (format === "md" ? markdown : plainText).parseOutline(doc);
}

export function suggestNextSequentialName(existingFiles: string[]) {
  const groups = new Map<string, { maximum: number; width: number; count: number; suffix: string }>();
  for (const path of existingFiles) {
    if (!isSupportedPath(path)) continue;
    const match = /^第(\d+)([章节回卷幕])([_\- ]*)/.exec(stripExtension(fileName(path)));
    if (!match) continue;
    const digits = match[1]!, unit = match[2]!, suffix = match[3] || "_";
    const number = Number(digits);
    if (!Number.isSafeInteger(number) || number >= Number.MAX_SAFE_INTEGER) continue;
    const group = groups.get(unit);
    if (!group) groups.set(unit, { maximum: number, width: digits.length, count: 1, suffix });
    else {
      if (number >= group.maximum) group.suffix = suffix;
      group.maximum = Math.max(group.maximum, number);
      group.width = Math.max(group.width, digits.length);
      group.count++;
    }
  }
  const [best] = [...groups].sort(([, a], [, b]) => b.count - a.count);
  return best ? "第" + String(best[1].maximum + 1).padStart(best[1].width, "0") + best[0] + best[1].suffix : "";
}
