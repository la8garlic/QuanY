/**
 * The publication loop: copy the rendered page as rich HTML, save it as one standalone file, and
 * hand the print dialog a rendered sheet instead of Markdown source.
 *
 * The skeleton builders (`escapeHtml`, `buildDocumentHtml`) are pure when run without a DOM, so
 * `export.check.ts` exercises them under plain Node. Everything that needs the DOM — the actual
 * Markdown render, DOMPurify, the theme tokens, the clipboard — is reached only at call time,
 * which also keeps `marked` out of the always-loaded entry bundle.
 */
import DOMPurify from "dompurify";
import type { DocId } from "../ipc";
import { locale, t } from "../i18n";

/* ------------------------------------------------------------------ escaping & sanitising */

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

const EXPORT_PURIFY_CONFIG = {
  USE_PROFILES: { html: true, svg: true, svgFilters: true },
  FORBID_TAGS: ["script", "foreignobject", "iframe", "object", "embed", "form", "link", "meta", "base"],
  FORBID_ATTR: ["srcset", "formaction", "srcdoc"],
};

let exportPurify: ReturnType<typeof DOMPurify> | null = null;

function getExportPurify() {
  if (typeof window === "undefined" || typeof document === "undefined") return null;
  if (!exportPurify) {
    exportPurify = DOMPurify(window);
    exportPurify.addHook("afterSanitizeAttributes", node => {
      if (node.localName !== "input") return;
      if (node instanceof HTMLInputElement && node.type === "checkbox") node.disabled = true;
      else node.remove();
    });
  }
  return exportPurify;
}

const DANGEROUS_URI = /^\s*(?:javascript|vbscript|data\s*:\s*(?:text\/html|image\/svg\+xml))\s*:/i;
const URI_ATTR = /^(?:href|src|xlink:href|action)$/i;
const FORBIDDEN_ATTR = /^(?:on[a-z0-9_-]*|formaction|srcdoc)$/i;
const FORBIDDEN_TAGS = new Set([
  "script", "style", "foreignobject", "iframe", "object", "embed", "form", "link", "meta", "base",
]);
const FORBIDDEN_BLOCK_TAGS = new Set([
  "script", "foreignobject", "iframe", "object", "embed",
]);

/** Strip dangerous attributes ONLY inside an HTML tag's attribute slice, never in prose/code text. */
function stripDangerousTagAttributes(rawAttrs: string): string {
  let out = "";
  let i = 0;
  const len = rawAttrs.length;
  while (i < len) {
    const sepStart = i;
    while (i < len && (rawAttrs[i] === " " || rawAttrs[i] === "\t" || rawAttrs[i] === "\n" || rawAttrs[i] === "\r" || rawAttrs[i] === "/")) {
      i++;
    }
    if (i >= len) {
      out += rawAttrs.slice(sepStart);
      break;
    }
    const sep = rawAttrs.slice(sepStart, i);
    const nameStart = i;
    while (i < len && !/[\s=/>]/.test(rawAttrs[i]!)) i++;
    const name = rawAttrs.slice(nameStart, i);
    if (!name) { i++; continue; }
    let eqIdx = i;
    while (eqIdx < len && /\s/.test(rawAttrs[eqIdx]!)) eqIdx++;
    let rawVal = "";
    let valText = "";
    let hasVal = false;
    if (eqIdx < len && rawAttrs[eqIdx] === "=") {
      hasVal = true;
      let vStart = eqIdx + 1;
      while (vStart < len && /\s/.test(rawAttrs[vStart]!)) vStart++;
      if (vStart < len && (rawAttrs[vStart] === '"' || rawAttrs[vStart] === "'")) {
        const q = rawAttrs[vStart]!;
        let vEnd = vStart + 1;
        while (vEnd < len && rawAttrs[vEnd] !== q) vEnd++;
        valText = rawAttrs.slice(vStart + 1, vEnd);
        if (vEnd < len) vEnd++;
        rawVal = rawAttrs.slice(i, vEnd);
        i = vEnd;
      } else {
        let vEnd = vStart;
        while (vEnd < len && !/[\s>]/.test(rawAttrs[vEnd]!)) vEnd++;
        valText = rawAttrs.slice(vStart, vEnd);
        rawVal = rawAttrs.slice(i, vEnd);
        i = vEnd;
      }
    }
    if (FORBIDDEN_ATTR.test(name)) continue;
    const decodedValue = valText.replace(/&#(?:x([\da-f]+)|(\d+));?|&(colon|tab|newline);/gi, (match, hex: string | undefined, dec: string | undefined, named: string | undefined) => {
      if (hex || dec) {
        const point = parseInt(hex ?? dec!, hex ? 16 : 10);
        return Number.isInteger(point) && point >= 0 && point <= 0x10ffff ? String.fromCodePoint(point) : match;
      }
      return named?.toLowerCase() === "colon" ? ":" : named?.toLowerCase() === "tab" ? "\t" : "\n";
    });
    if (hasVal && URI_ATTR.test(name) && DANGEROUS_URI.test(decodedValue.replace(/[\x00-\x20]/g, ""))) {
      out += (out === "" && sep.includes("/") ? " " : sep) + name + '="#"';
      continue;
    }
    out += (out === "" && sep.includes("/") ? " " : sep) + name + rawVal;
  }
  return out;
}

/** Find the index just past `</tagName ...>`, or `html.length` if the block was left unclosed. */
function findClosingTagEnd(html: string, start: number, lowerTag: string): number {
  const len = html.length;
  let pos = start;
  while (pos < len) {
    const idx = html.indexOf("</", pos);
    if (idx < 0) return len;
    let j = idx + 2;
    while (j < len && /[a-zA-Z0-9:-]/.test(html[j]!)) j++;
    const name = html.slice(idx + 2, j).toLowerCase();
    if (name === lowerTag) {
      let end = j;
      while (end < len && html[end] !== ">") end++;
      return end < len ? end + 1 : len;
    }
    pos = idx + 2;
  }
  return len;
}

/**
 * Pure-Node fallback when `buildDocumentHtml` runs without a DOM (e.g. unit tests): tokenises HTML
 * tag boundaries directly (no regex tag-stripping passes), drops forbidden elements and comments,
 * scrubs `on*=` handlers and dangerous URIs inside tag attributes, escapes malformed `<`, and
 * leaves ordinary prose and code (`const one = 1;`, `once=true`, `online=1`) untouched.
 */
function sanitizeBodyFallback(html: string): string {
  let out = "";
  let i = 0;
  const len = html.length;
  while (i < len) {
    const lt = html.indexOf("<", i);
    if (lt < 0) {
      out += html.slice(i);
      break;
    }
    out += html.slice(i, lt);
    const next = html[lt + 1];
    if (!next) {
      out += "&lt;";
      i = lt + 1;
      continue;
    }
    if (next === "!") {
      if (html.startsWith("<!--", lt)) {
        const endComment = html.indexOf("-->", lt + 4);
        i = endComment < 0 ? len : endComment + 3;
      } else {
        out += "&lt;";
        i = lt + 1;
      }
      continue;
    }
    if (next === "/") {
      let j = lt + 2;
      while (j < len && /[a-zA-Z0-9:-]/.test(html[j]!)) j++;
      const closeName = html.slice(lt + 2, j);
      if (!closeName) {
        out += "&lt;";
        i = lt + 1;
        continue;
      }
      let k = j;
      while (k < len && html[k] !== ">" && html[k] !== "<") k++;
      if (k >= len || html[k] !== ">") {
        out += "&lt;";
        i = lt + 1;
        continue;
      }
      if (!FORBIDDEN_TAGS.has(closeName.toLowerCase())) {
        out += "</" + closeName + ">";
      }
      i = k + 1;
      continue;
    }
    if (!/[a-zA-Z]/.test(next)) {
      out += "&lt;";
      i = lt + 1;
      continue;
    }
    let j = lt + 1;
    while (j < len && /[a-zA-Z0-9:-]/.test(html[j]!)) j++;
    const tagName = html.slice(lt + 1, j);
    let quote: string | null = null;
    let malformed = false;
    let k = j;
    while (k < len) {
      const ch = html[k]!;
      if (quote) {
        if (ch === quote) quote = null;
      } else if (ch === '"' || ch === "'") {
        quote = ch;
      } else if (ch === "<") {
        malformed = true;
        break;
      } else if (ch === ">") {
        break;
      }
      k++;
    }
    if (malformed || k >= len) {
      out += "&lt;";
      i = lt + 1;
      continue;
    }
    let rawAttrs = html.slice(j, k);
    const selfClosing = rawAttrs.endsWith("/");
    if (selfClosing) rawAttrs = rawAttrs.slice(0, -1);
    const lower = tagName.toLowerCase();
    if (FORBIDDEN_BLOCK_TAGS.has(lower)) {
      i = selfClosing ? k + 1 : findClosingTagEnd(html, k + 1, lower);
      continue;
    }
    if (FORBIDDEN_TAGS.has(lower)) {
      i = k + 1;
      continue;
    }
    const cleanAttrs = stripDangerousTagAttributes(rawAttrs);
    out += "<" + tagName + cleanAttrs + (selfClosing ? "/>" : ">");
    i = k + 1;
  }
  return out;
}

function sanitizeExportHtml(html: string): string {
  const purify = getExportPurify();
  if (purify) return purify.sanitize(html, EXPORT_PURIFY_CONFIG);
  return sanitizeBodyFallback(html);
}

function sanitizeSheet(sheet: HTMLElement): void {
  const purify = getExportPurify();
  if (!purify) return;
  const clean = purify.sanitize(sheet.innerHTML, {
    ...EXPORT_PURIFY_CONFIG,
    RETURN_DOM_FRAGMENT: true,
  });
  if (clean) sheet.replaceChildren(clean);
  else sheet.replaceChildren();
}

/**
 * Neutralise `<` inside `<style>` as the very last step so no sequence (even split tags like
 * `</st<script></script>yle>`) can ever close `<style>` early or inject HTML.
 */
function sanitizeStyleCss(css: string): string {
  return css.replace(/</g, "\\00003c");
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
 * The title and the style block are escaped, and the body is sanitised (DOMPurify in the browser,
 * tag-boundary scrub in pure Node), so untrusted markup can never execute from the exported file.
 */
export function buildDocumentHtml(options: DocumentHtmlOptions): string {
  const safeCss = sanitizeStyleCss(options.css);
  const safeBody = sanitizeExportHtml(options.body);
  return serializeDocumentHtml(options, safeBody, safeCss);
}

function serializeDocumentHtml(options: DocumentHtmlOptions, safeBody: string, safeCss = sanitizeStyleCss(options.css)): string {
  return [
    "<!doctype html>",
    '<html lang="' + escapeHtml(options.language ?? "zh-CN") + '">',
    "<head>",
    '<meta charset="utf-8">',
    '<meta name="viewport" content="width=device-width, initial-scale=1">',
    "<title>" + escapeHtml(options.title) + "</title>",
    "<style>" + safeCss + "</style>",
    "</head>",
    "<body>",
    '<article class="md-reader-sheet">',
    safeBody,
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
  --hl-keyword-decl: #0b57d0;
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
.hljs-comment, .hljs-quote, .hljs-code, .hljs-formula { color: var(--hl-comment); font-style: italic; }
.hljs-keyword, .hljs-doctag, .hljs-template-tag, .hljs-variable.language_ { color: var(--hl-keyword); }
.hljs-literal, .hljs-symbol, .hljs-variable.constant_ { color: var(--hl-keyword-decl); }
.hljs-string, .hljs-regexp, .hljs-char.escape_ { color: var(--hl-string); }
.hljs-number { color: var(--hl-number); }
.hljs-title, .hljs-section { color: var(--hl-function); }
.hljs-type, .hljs-built_in, .hljs-title.class_, .hljs-title.class_.inherited__ { color: var(--hl-type); }
.hljs-variable, .hljs-attr, .hljs-attribute, .hljs-property { color: var(--hl-variable); }
.hljs-name, .hljs-tag { color: var(--hl-tag); }
.hljs-meta { color: var(--hl-meta); }
.hljs-addition { color: var(--hl-addition); background: color-mix(in srgb, var(--hl-addition) 14%, transparent); }
.hljs-deletion { color: var(--hl-deletion); background: color-mix(in srgb, var(--hl-deletion) 14%, transparent); }
.hljs-emphasis { font-style: italic; }
.hljs-strong { font-weight: 700; }
.hljs-link { text-decoration: underline; }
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
    "--hl-keyword", "--hl-keyword-decl", "--hl-string", "--hl-number", "--hl-function", "--hl-type", "--hl-variable",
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

/** KaTeX's own layout rules, read back from any loaded stylesheet (dev `<style>` or hashed chunk) without `@font-face`. */
function katexCss(): string {
  const parts: string[] = [];
  for (const sheet of [...document.styleSheets]) {
    let rules: CSSRuleList;
    try {
      rules = sheet.cssRules;
    } catch {
      // A cross-origin sheet cannot be read; the fallback below still lays formulas out.
      continue;
    }
    const isKatexSheet = /katex/i.test(sheet.href ?? "")
      || /katex/i.test((sheet.ownerNode as Element | null)?.getAttribute?.("data-vite-dev-id") ?? "")
      || [...rules].some(rule => /\.katex\b/.test((rule as CSSStyleRule).selectorText ?? ""));
    if (!isKatexSheet) continue;
    for (const rule of [...rules]) {
      if ((typeof CSSFontFaceRule !== "undefined" && rule instanceof CSSFontFaceRule)
        || /^\s*@font-face\b/i.test(rule.cssText)) continue;
      if (!/\.katex\b/.test((rule as CSSStyleRule).selectorText ?? rule.cssText)) continue;
      parts.push(rule.cssText);
    }
  }
  if (!parts.length) return KATEX_FALLBACK_CSS;
  return parts.join("\n");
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
  sanitizeSheet(sheet);
  const body = sheet.innerHTML;
  const css = [themeVariablesCss(), EXPORT_CSS, katexCss()].join("\n");
  // Drop the off-screen tree (and with it every detached widget) before returning.
  sheet.replaceChildren();
  const activeLang = (typeof document !== "undefined" ? document.documentElement.lang : "") || locale;
  const language = /^en\b/i.test(activeLang) ? "en" : "zh-CN";
  return serializeDocumentHtml({ title: options.title, body, css, language }, body);
}

/** The inline style every pasted fragment carries, so it survives a plain rich-text target. */
const FRAGMENT_STYLE = [
  "font-family: var(--writing-font, 'Segoe UI Variable Text', 'Segoe UI', 'Microsoft YaHei', sans-serif)",
  "font-size: 16px",
  "line-height: 1.75",
  "color: #1f1f1f",
  "max-width: 46rem",
].join("; ");

/** Scope `:root`, `*`, and `body` rules so pasting/selecting never leaks global styles into the live window. */
function scopedCopyCss(): string {
  return EXPORT_CSS
    .replace(/:root\b/g, ".quany-copy-host")
    .replace(/(^|\n)\*\s*\{/g, "$1.quany-copy-host, .quany-copy-host * {")
    .replace(/(^|\n|\s)body\s*\{/g, "$1.quany-copy-host {");
}

/**
 * Copy the rendered page to the clipboard as rich HTML (with a plain-text twin).
 *
 * `navigator.clipboard.write` is the primary path; when the platform refuses it, a hidden
 * contenteditable selection is copied with `execCommand`, which keeps the formatting. Both
 * failing is reported as a bilingual error the caller can surface in a toast.
 */
export async function copyRichHtml(source: MarkdownSource): Promise<void> {
  const sheet = await renderSheet(source);
  sanitizeSheet(sheet);
  const fragment = '<div class="quany-copy-host md-reader-sheet" style="' + FRAGMENT_STYLE + '"><style>'
    + sanitizeStyleCss(scopedCopyCss()) + "</style>" + sheet.innerHTML + "</div>";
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
  host.className = "quany-copy-host";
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

async function awaitImages(root: HTMLElement, timeoutMs = 1500): Promise<void> {
  const images = [...root.querySelectorAll("img")];
  if (!images.length) return;
  const waitOne = (img: HTMLImageElement) => {
    const loaded = img.complete
      ? Promise.resolve()
      : new Promise<void>(resolve => {
          img.addEventListener("load", () => resolve(), { once: true });
          img.addEventListener("error", () => resolve(), { once: true });
        });
    return loaded.then(() => typeof img.decode === "function" ? img.decode().catch(() => undefined) : undefined);
  };
  await Promise.race([
    Promise.all(images.map(waitOne)),
    new Promise<void>(resolve => setTimeout(resolve, timeoutMs)),
  ]);
}

/** Fill the hidden print sheet with the rendered page; the print CSS shows it instead of source. */
export async function prepareMarkdownPrint(target: HTMLElement, source: MarkdownSource): Promise<void> {
  const sheet = await renderSheet(source);
  target.replaceChildren(sheet);
  await awaitImages(sheet);
}

/** Empty the print sheet again, so the next document starts clean. */
export function clearMarkdownPrint(target: HTMLElement | null) {
  target?.replaceChildren();
}
