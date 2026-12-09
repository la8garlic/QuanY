/**
 * The publication loop: copy the rendered page as rich HTML, save it as one standalone file, and
 * hand the print dialog a rendered sheet instead of Markdown source.
 *
 * The skeleton builders (`escapeHtml`, `stripScripts`, `buildDocumentHtml`) are pure, so
 * `export.check.ts` runs them under plain Node. Everything that needs the DOM — the actual
 * Markdown render, the theme tokens, the clipboard — is reached through `./preview` only at call
 * time, which also keeps `marked` out of the always-loaded entry bundle.
 */
import type { DocId } from "../ipc";
import { t } from "../i18n";

/* ------------------------------------------------------------------ escaping */

const HTML_ESCAPES: Record<string, string> = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
  '"': "&quot;",
  "'": "&#39;",
};

/** Escape text for an HTML text node or a double-quoted attribute. */
export function escapeHtml(text: string) {
  return text.replace(/[&<>"']/g, ch => HTML_ESCAPES[ch]!);
}

/**
 * Remove every executable fragment from already-sanitised markup.
 *
 * `renderMarkdown` runs DOMPurify, so this is defence in depth for the one place the body leaves
 * the app: a `<script>` (or an `on…=` handler) that somehow survived must not reach the file.
 */
export function stripScripts(html: string) {
  return html
    .replace(/<script\b[\s\S]*?<\/script\s*>/gi, "")
    .replace(/<script\b[^>]*>/gi, "")
    .replace(/\son[a-z]+\s*=\s*("[^"]*"|'[^']*'|[^\s>]+)/gi, "")
    .replace(/(href|src)\s*=\s*("|')\s*javascript:[^"']*\2/gi, "$1=$2#$2");
}

/* ------------------------------------------------------------------ document skeleton */

export interface DocumentHtmlOptions {
  readonly title: string;
  /** Sanitised body markup. */
  readonly body: string;
  readonly css: string;
  /** `zh-CN` unless the interface is in English. */
  readonly language?: string;
}

/**
 * One self-contained `<!doctype html>` page: no CDN, no script, no external stylesheet.
 *
 * The title and the style block are escaped, and the body goes through `stripScripts`, so a
 * document called `<script>alert(1)</script>` can never execute from the exported file.
 */
export function buildDocumentHtml(options: DocumentHtmlOptions): string {
  // A `</style>` inside the sheet would close the block early, so it is escaped first and the
  // whole thing then goes through the same script scrub as the body.
  const css = stripScripts(options.css.replace(/<\/style/gi, "<\\/style"));
  return [
    "<!doctype html>",
    '<html lang="' + escapeHtml(options.language ?? "zh-CN") + '">',
    "<head>",
    '<meta charset="utf-8">',
    '<meta name="viewport" content="width=device-width, initial-scale=1">',
    "<title>" + escapeHtml(options.title) + "</title>",
    "<style>" + css + "</style>",
    "</head>",
    "<body>",
    '<article class="md-reader-sheet">',
    stripScripts(options.body),
    "</article>",
    "</body>",
    "</html>",
  ].join("\n");
}

/* ------------------------------------------------------------------ stylesheet */

/**
 * Typography, code, table, callout, highlight, footnote and frontmatter rules for the exported
 * page. Colours always resolve through the token block written by `themeVariablesCss`, so the
 * file carries the theme it was exported from.
 */
export const EXPORT_CSS = `
:root {
  color-scheme: light dark;
  --writing-font: "Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei", system-ui, sans-serif;
  --code-font: "Cascadia Code", Consolas, "Courier New", monospace;
  --ui-font: "Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei", system-ui, sans-serif;
  --text-size: 17px;
  --leading: 1.85;
  --paragraph-gap: .95em;
  --canvas: #ffffff;
  --surface: #f4f5f7;
  --surface-2: #eceef1;
  --ink: #1f1f1f;
  --muted: #444746;
  --subtle: #6b6f73;
  --line: #1f1f1f14;
  --border: #1f1f1f26;
  --hover: #1f1f1f0a;
  --accent: #0b57d0;
  --accent-soft: #0b57d01f;
  --error: #b3261e;
  --draft: #b06000;
  --saved: #146c2e;
  --hl-keyword: #9334e6;
  --hl-string: #137333;
  --hl-number: #b06000;
  --hl-function: #185abc;
  --hl-type: #0b57d0;
  --hl-variable: #444746;
  --hl-tag: #137333;
  --hl-meta: #0b57d0;
  --hl-comment: #747775;
  --hl-addition: #137333;
  --hl-deletion: #b3261e;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 48px 24px 96px;
  background: var(--canvas);
  color: var(--ink);
  font: var(--text-size)/var(--leading) var(--writing-font);
  letter-spacing: .014em;
}
.md-reader-sheet { max-width: 46rem; margin-inline: auto; }
.md-reader-sheet > :first-child { margin-top: 0; }
.md-reader-sheet h1, .md-reader-sheet h2, .md-reader-sheet h3,
.md-reader-sheet h4, .md-reader-sheet h5, .md-reader-sheet h6 {
  margin: 1.5em 0 .5em;
  font-weight: 650;
  line-height: 1.34;
  letter-spacing: 0;
}
.md-reader-sheet h1 { font-size: 1.72em; }
.md-reader-sheet h2 { font-size: 1.44em; }
.md-reader-sheet h3 { font-size: 1.22em; }
.md-reader-sheet h4 { font-size: 1.1em; }
.md-reader-sheet h6 { color: var(--muted); font-size: .94em; }
.md-reader-sheet p { margin: 0 0 var(--paragraph-gap); }
.md-reader-sheet a { color: var(--accent); text-underline-offset: .18em; }
.md-reader-sheet strong { font-weight: 680; }
.md-reader-sheet del { color: var(--muted); }
.md-reader-sheet ul, .md-reader-sheet ol { margin: 0 0 var(--paragraph-gap); padding-left: 1.35em; }
.md-reader-sheet li { margin: .14em 0; }
.md-reader-sheet li::marker { color: var(--muted); }
.md-reader-sheet ul.md-task-list { list-style: none; padding-left: .2em; }
.md-reader-sheet li.md-task-item { display: flex; align-items: baseline; gap: .45em; }
.md-reader-sheet hr { height: 1px; margin: 1.7em 0; border: 0; background: var(--line); }
.md-reader-sheet blockquote {
  margin: 0 0 var(--paragraph-gap);
  padding: .15em 0 .15em .95em;
  border-left: .1875rem solid var(--accent-soft);
  color: var(--muted);
}
.md-reader-sheet blockquote > :last-child { margin-bottom: 0; }
.md-reader-sheet code {
  padding: .12em .4em;
  border-radius: .375em;
  background: var(--surface);
  font-family: var(--code-font);
  font-size: .88em;
  letter-spacing: 0;
}
.md-reader-sheet .md-code { margin: .9em 0; border-radius: .75rem; background: var(--surface); overflow: hidden; }
.md-reader-sheet .md-code-bar {
  display: flex; justify-content: space-between; gap: .5rem;
  padding: .34rem .9rem;
  background: var(--surface-2);
  color: var(--muted);
  font: .72rem var(--ui-font);
}
.md-reader-sheet .md-code pre {
  margin: 0; padding: .75rem .95rem; overflow-x: auto;
  font: .88em/1.64 var(--code-font); letter-spacing: 0; white-space: pre;
}
.md-reader-sheet .md-code pre code { padding: 0; background: transparent; font-size: 1em; }
.md-table-scroll { margin: .9em 0; overflow-x: auto; }
.md-table-scroll table { width: 100%; border-collapse: collapse; font-size: .92em; }
.md-table-scroll th, .md-table-scroll td { padding: .52em .78em; border-bottom: 1px solid var(--line); text-align: left; }
.md-table-scroll th { background: var(--surface); color: var(--muted); font-weight: 600; }
.md-table-scroll tr:last-child td { border-bottom: 0; }
.md-reader-sheet img { display: block; max-width: 100%; height: auto; margin: .9em auto; border: 1px solid var(--line); border-radius: .75rem; }
.md-reader-sheet .md-image-missing {
  display: inline-block; padding: .25em .6em; border: 1px dashed var(--border);
  border-radius: .4rem; color: var(--subtle); font-size: .86em;
}
.md-reader-sheet .md-math-block { margin: 1em 0; text-align: center; overflow-x: auto; }
.md-reader-sheet .md-mermaid-body { padding: .85rem; overflow-x: auto; }
.md-reader-sheet .md-mermaid-body svg { display: block; max-width: 100%; height: auto; margin-inline: auto; }
.md-frontmatter {
  margin: 0 0 1.5em; border: 1px solid var(--line); border-radius: .625rem;
  background: var(--surface); color: var(--muted); font-size: .86em;
}
.md-frontmatter > summary { padding: .5em .85em; color: var(--ink); font-weight: 600; cursor: pointer; }
.md-frontmatter dl { display: grid; grid-template-columns: max-content 1fr; gap: .3em .9em; margin: 0; padding: .1em .95em .8em; }
.md-frontmatter dt { color: var(--subtle); font: .86em var(--ui-font); }
.md-frontmatter dd { margin: 0; color: var(--ink); word-break: break-word; }
.md-reader-sheet .md-callout {
  --callout-accent: var(--accent);
  margin: 0 0 var(--paragraph-gap);
  padding: 0;
  border: 1px solid color-mix(in srgb, var(--callout-accent) 32%, transparent);
  border-left: .22rem solid var(--callout-accent);
  border-radius: .625rem;
  background: color-mix(in srgb, var(--callout-accent) 8%, var(--canvas));
  color: var(--ink);
  overflow: hidden;
}
.md-reader-sheet .md-callout-tip { --callout-accent: var(--saved); }
.md-reader-sheet .md-callout-warning { --callout-accent: var(--draft); }
.md-reader-sheet .md-callout-caution { --callout-accent: var(--error); }
.md-reader-sheet .md-callout-title {
  display: flex; align-items: center; gap: .45em;
  padding: .55em .9em .1em;
  color: var(--callout-accent);
  font: 600 .86em var(--ui-font);
}
.md-reader-sheet .md-callout-title svg { flex: none; width: 1em; height: 1em; }
.md-reader-sheet .md-callout > p { margin: .4em .95em .8em; }
.md-reader-sheet .md-callout > :last-child { margin-bottom: .8em; }
.md-reader-sheet mark.md-highlight {
  padding: .02em .12em;
  border-radius: .22em;
  background: color-mix(in srgb, var(--accent) 24%, transparent);
  color: inherit;
}
.md-reader-sheet .md-footnotes {
  margin: 2em 0 0; padding-top: .9em; border-top: 1px solid var(--line);
  color: var(--muted); font-size: .88em;
}
.md-reader-sheet .md-footnotes ol { margin: 0; padding-left: 1.4em; }
.md-reader-sheet .md-fn-ref a { color: var(--accent); font-weight: 600; text-decoration: none; }
.md-reader-sheet .md-fn-back { margin-left: .35em; color: var(--subtle); text-decoration: none; }
.hljs-comment, .hljs-quote { color: var(--hl-comment); font-style: italic; }
.hljs-keyword, .hljs-doctag { color: var(--hl-keyword); }
.hljs-string, .hljs-regexp { color: var(--hl-string); }
.hljs-number { color: var(--hl-number); }
.hljs-title, .hljs-section { color: var(--hl-function); }
.hljs-type, .hljs-built_in { color: var(--hl-type); }
.hljs-variable, .hljs-attr, .hljs-attribute, .hljs-property { color: var(--hl-variable); }
.hljs-name, .hljs-tag { color: var(--hl-tag); }
.hljs-meta { color: var(--hl-meta); }
.hljs-addition { color: var(--hl-addition); }
.hljs-deletion { color: var(--hl-deletion); }
@media print {
  body { padding: 0; }
  .md-reader-sheet { max-width: none; }
  .md-reader-sheet .md-callout { background: transparent; border-color: #000; }
}
`.trim();

/** The subset of KaTeX's layout rules used when its stylesheet cannot be read back. */
const KATEX_FALLBACK_CSS = `
.katex { font: normal 1.1em/1.2 "KaTeX_Main", "Times New Roman", Times, serif; text-indent: 0; text-rendering: auto; }
.katex-display { display: block; margin: 1em 0; text-align: center; }
.katex-display > .katex { display: block; text-align: center; white-space: nowrap; }
.katex .katex-mathml { position: absolute; clip: rect(1px, 1px, 1px, 1px); height: 1px; width: 1px; overflow: hidden; }
.katex .base { position: relative; display: inline-block; white-space: nowrap; }
.katex .strut { display: inline-block; }
.katex .mord, .katex .mbin, .katex .mrel, .katex .mopen, .katex .mclose,
.katex .mpunct, .katex .mop, .katex .minner, .katex .mspace { display: inline-block; }
.katex .vlist-t { display: inline-table; table-layout: fixed; border-collapse: collapse; }
.katex .vlist-r { display: table-row; }
.katex .vlist { display: table-cell; vertical-align: bottom; position: relative; }
.katex .vlist > span { display: block; height: 0; position: relative; }
.katex .vlist > span > span { display: inline-block; }
.katex .vlist-s { display: table-cell; vertical-align: bottom; width: 1px; }
.katex .mfrac > span > span { display: block; }
.katex .mfrac .frac-line { border-bottom-style: solid; width: 100%; }
.katex .sqrt > .root { margin-left: .25em; }
.katex .sizing, .katex .fontsize-ensurer { display: inline-block; }
`.trim();

/**
 * The live theme tokens as one `:root { … }` block.
 *
 * Only values the browser really resolved are written, so an exported file keeps the palette the
 * author was looking at without shipping a single external asset.
 */
export function themeVariablesCss(): string {
  const names = [
    "--canvas", "--chrome", "--surface", "--surface-2", "--ink", "--muted", "--subtle",
    "--line", "--border", "--hover", "--accent", "--accent-soft", "--error", "--draft", "--saved",
    "--writing-font", "--code-font", "--ui-font", "--text-size", "--leading", "--paragraph-gap",
    "--hl-keyword", "--hl-string", "--hl-number", "--hl-function", "--hl-type", "--hl-variable",
    "--hl-tag", "--hl-meta", "--hl-comment", "--hl-addition", "--hl-deletion",
  ];
  const style = getComputedStyle(document.documentElement);
  const declarations: string[] = [];
  for (const name of names) {
    const value = style.getPropertyValue(name).trim();
    if (value) declarations.push(name + ": " + value + ";");
  }
  return ":root { " + declarations.join(" ") + " }";
}

/** KaTeX's own stylesheet, read back from the loaded document and stripped of font URLs. */
function katexCss(): string {
  const parts: string[] = [];
  for (const sheet of [...document.styleSheets]) {
    if (!/katex/i.test(sheet.href ?? "")) continue;
    try {
      for (const rule of [...sheet.cssRules]) parts.push(rule.cssText);
    } catch {
      // A cross-origin sheet cannot be read; the fallback below still lays formulas out.
    }
  }
  if (!parts.length) return KATEX_FALLBACK_CSS;
  // The fonts are not bundled into a single file, so every face falls back to the serif stack.
  return parts.join("\n").replace(/url\([^)]*\)/g, "none");
}

/* ------------------------------------------------------------------ the rendered page */

export interface MarkdownSource {
  readonly body: string;
  readonly docId: DocId | null;
}

/** Render + hydrate one document off-screen and hand back the sheet element. */
async function renderSheet(source: MarkdownSource) {
  const { renderStandalone } = await import("./preview");
  const { currentTheme } = await import("./renderers");
  return renderStandalone(source.body, source.docId, currentTheme());
}

/**
 * The whole document as one offline `<!doctype html>` file.
 *
 * Markdown, syntax colours, KaTeX, Mermaid SVG and local images are all resolved into the page;
 * ECharts blocks degrade to their source because a canvas cannot be serialised into static HTML.
 */
export async function buildStandaloneHtml(options: MarkdownSource & { title: string }): Promise<string> {
  const sheet = await renderSheet(options);
  const body = sheet.innerHTML;
  const css = [themeVariablesCss(), EXPORT_CSS, katexCss()].join("\n");
  // Drop the off-screen tree (and with it every detached widget) before returning.
  sheet.replaceChildren();
  return buildDocumentHtml({ title: options.title, body, css });
}

/** The inline style every pasted fragment carries, so it survives a plain rich-text target. */
const FRAGMENT_STYLE = [
  "font-family: var(--writing-font, 'Segoe UI Variable Text', 'Segoe UI', 'Microsoft YaHei', sans-serif)",
  "font-size: 16px",
  "line-height: 1.75",
  "color: #1f1f1f",
  "max-width: 46rem",
].join("; ");

/**
 * Copy the rendered page to the clipboard as rich HTML (with a plain-text twin).
 *
 * `navigator.clipboard.write` is the primary path; when the platform refuses it, a hidden
 * contenteditable selection is copied with `execCommand`, which keeps the formatting. Both
 * failing is reported as a bilingual error the caller can surface in a toast.
 */
export async function copyRichHtml(source: MarkdownSource): Promise<void> {
  const sheet = await renderSheet(source);
  const fragment = '<div style="' + FRAGMENT_STYLE + '">' + '<style>' + EXPORT_CSS.replace(/<\/style/gi, "<\\/style") + "</style>" + sheet.innerHTML + "</div>";
  const plain = sheet.textContent ?? "";
  sheet.replaceChildren();

  const ClipboardItemCtor = (globalThis as { ClipboardItem?: typeof ClipboardItem }).ClipboardItem;
  if (navigator.clipboard && typeof navigator.clipboard.write === "function" && ClipboardItemCtor) {
    try {
      await navigator.clipboard.write([new ClipboardItemCtor({
        "text/html": new Blob([fragment], { type: "text/html" }),
        "text/plain": new Blob([plain], { type: "text/plain" }),
      })]);
      return;
    } catch {
      // Fall through to the selection-based copy.
    }
  }
  if (copyViaSelection(fragment)) return;
  throw new Error(t(
    "无法写入剪贴板，请改用「导出为独立 HTML」。",
    "Could not write to the clipboard. Try “Export as standalone HTML” instead.",
  ));
}

/** Copy markup through a hidden selection; the one path that works without ClipboardItem. */
function copyViaSelection(html: string) {
  const host = document.createElement("div");
  host.contentEditable = "true";
  host.style.cssText = "position:fixed;left:-9999px;top:0;opacity:0";
  host.innerHTML = html;
  document.body.append(host);
  const range = document.createRange();
  range.selectNodeContents(host);
  const selection = window.getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
  let copied = false;
  try {
    copied = document.execCommand("copy");
  } catch {
    copied = false;
  }
  selection?.removeAllRanges();
  host.remove();
  return copied;
}

/* ------------------------------------------------------------------ print */

/** Fill the hidden print sheet with the rendered page; the print CSS shows it instead of source. */
export async function prepareMarkdownPrint(target: HTMLElement, source: MarkdownSource): Promise<void> {
  const sheet = await renderSheet(source);
  target.replaceChildren(sheet);
}

/** Empty the print sheet again, so the next document starts clean. */
export function clearMarkdownPrint(target: HTMLElement | null) {
  target?.replaceChildren();
}
