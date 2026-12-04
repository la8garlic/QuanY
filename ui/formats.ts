
import type { Text } from "@codemirror/state";

export interface OutlineItem { level: 1 | 2; title: string; pos: number; line: number }
interface DocumentFormat {
  extension: string;
  parseOutline(doc: Text): readonly OutlineItem[];
}

const outlineBlocks = new WeakMap<Text, readonly OutlineItem[]>();
const chineseNumber = "[\\d０-９〇零一二两三四五六七八九十百千万壹贰叁肆伍陆柒捌玖拾佰仟]+";
const chapter = new RegExp("^第\\s*" + chineseNumber + "\\s*[章节回卷幕]");
const section = new RegExp("^" + chineseNumber + "、");

function plainOutline(doc: Text): readonly OutlineItem[] {
  const existing = outlineBlocks.get(doc);
  if (existing) return existing;
  const items: OutlineItem[] = [];
  if (doc.children) {
    let pos = 0, lines = 0;
    for (const child of doc.children) {
      for (const item of plainOutline(child)) {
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
  outlineBlocks.set(doc, items);
  return items;
}

/**
 * Markdown outline: every ATX heading from `#` to `######`. The outline panel only has two
 * visual levels, so h1/h2 keep their level and h3–h6 fold into level 2.
 */
function markdownOutline(doc: Text): readonly OutlineItem[] {
  const existing = outlineBlocks.get(doc);
  if (existing) return existing;
  const items: OutlineItem[] = [];
  if (doc.children) {
    let pos = 0, lines = 0;
    for (const child of doc.children) {
      for (const item of markdownOutline(child)) {
        items.push({ ...item, pos: item.pos + pos, line: item.line + lines });
      }
      pos += child.length + 1;
      lines += child.lines;
    }
  } else {
    let pos = 0, line = 1;
    let fence: string | null = null;
    for (const raw of doc.iterLines()) {
      const fenceMatch = /^\s{0,3}(`{3,}|~{3,})/.exec(raw);
      if (fenceMatch) {
        // A fenced block toggles; headings inside it are literal code, not structure.
        if (fence === null) fence = fenceMatch[1]![0]!;
        else if (fenceMatch[1]![0] === fence) fence = null;
      } else if (fence === null) {
        const heading = /^(#{1,6})\s+(.+?)\s*#*\s*$/.exec(raw);
        if (heading) {
          const depth = heading[1]!.length;
          items.push({ level: depth === 1 ? 1 : 2, title: heading[2]!, pos, line });
        }
      }
      pos += raw.length + 1;
      line++;
    }
  }
  outlineBlocks.set(doc, items);
  return items;
}

const plainText: DocumentFormat = { extension: "txt", parseOutline: plainOutline };
const markdown: DocumentFormat = { extension: "md", parseOutline: markdownOutline };
const formats = [plainText, markdown];
export const defaultExtension = plainText.extension;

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

/** True for `.md` documents, which get the Markdown live preview and reader view. */
export function isMarkdownPath(path: string | null) {
  return path !== null && formatOf(path) === markdown;
}

export function isSupportedPath(path: string) {
  return formatOf(path) !== undefined;
}

export function stripExtension(name: string) {
  const format = formatOf(name);
  return format ? name.slice(0, -format.extension.length - 1) : name;
}

export function parseOutline(doc: Text, path: string | null = null) {
  return (path === null ? plainText : formatOf(path) ?? plainText).parseOutline(doc);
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
