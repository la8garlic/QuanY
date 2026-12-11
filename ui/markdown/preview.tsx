/**
 * The reusable Markdown page renderer.
 *
 * Two surfaces share this kernel: the pure reading view (Ctrl+E) and the right-hand pane of the
 * split editor. It owns everything that turns a source string into a comfortable page — marked,
 * DOMPurify, KaTeX, highlight.js, Mermaid, ECharts, local image hydration, the lightbox and the
 * copy buttons — while the callers own only their chrome and their scroll behaviour.
 *
 * Markdown HTML is sanitized before controlled math placeholders are restored.
 */
import DOMPurify from "dompurify";
import { markdownLanguage } from "@codemirror/lang-markdown";
import { marked, type Tokens } from "marked";
import { useEffect, useRef, useState, type MouseEventHandler, type ReactNode, type RefObject, type UIEventHandler } from "react";
import type { DocId } from "../ipc";
import { OPEN_DOCUMENT_EVENT } from "../ipc";
import { normalizeHeading, parseRelativeLink } from "../editor/context-detect";
import { markdownHeading } from "../formats";
import { t } from "../i18n";
import { closesFence, openFence, type Fence } from "../markdown-syntax";
import { mathSpans } from "./math";
import { highlightCode } from "./highlight";
import { imageSource as cachedImageSource } from "./image-source";
import { READER_RENDERED_EVENT } from "./reader-nav";
import {
  applyHighlights, calloutMatch, extractFootnotes, FOOTNOTE_TOKEN, splitFrontmatter,
  type CalloutKind, type Footnote, type Frontmatter,
} from "./syntax-extras";
import { ICONS, copyText, currentTheme, iconButton, mountChart, renderMath, renderMermaid, watchTheme, type ChartLang } from "./renderers";

/* ------------------------------------------------------------------ sanitising */

const PURIFY_CONFIG = {
  FORBID_TAGS: ["script", "style", "iframe", "object", "embed", "form", "button", "link", "meta", "base"],
  FORBID_ATTR: ["srcset", "onerror", "onload", "onclick", "onmouseover", "onfocus", "formaction", "srcdoc"],
  ALLOW_DATA_ATTR: false,
  RETURN_DOM_FRAGMENT: true as const,
};

const purify = DOMPurify(window);
purify.addHook("afterSanitizeAttributes", node => {
  if (node.localName !== "input") return;
  if (node instanceof HTMLInputElement && node.type === "checkbox") node.disabled = true;
  else node.remove();
});

function sanitize(html: string) {
  const clean = purify.sanitize(html, PURIFY_CONFIG)!;
  for (const link of clean.querySelectorAll("a")) {
    link.setAttribute("target", "_blank");
    link.setAttribute("rel", "noopener noreferrer");
  }
  return clean;
}

/* ------------------------------------------------------------------ markdown */

/** Fenced blocks we render ourselves. Everything else falls through to marked. */
const RICH_LANGS = new Set(["mermaid", "echarts", "chart"]);

type Segment = { kind: "markdown"; text: string; startLine: number } | { kind: "rich"; text: string; lang: string };

function splitRichBlocks(source: string): Segment[] {
  const result: Segment[] = [];
  let copied = 0;
  let copiedLine = 1;
  const tree = markdownLanguage.parser.parse(source);
  for (let node = tree.topNode.firstChild; node; node = node.nextSibling) {
    if (node.name !== "FencedCode") continue;
    const info = node.getChild("CodeInfo");
    if (!info) continue;
    const lang = source.slice(info.from, info.to).trim().split(/\s+/, 1)[0]!.toLowerCase();
    if (!RICH_LANGS.has(lang)) continue;
    // Unclosed rich fences must not swallow the rest of the page into a broken chart.
    if (node.getChildren("CodeMark").length < 2) continue;
    const markdown = source.slice(copied, node.from);
    result.push({ kind: "markdown", text: markdown, startLine: copiedLine });
    copiedLine += (markdown.match(/\n/g) ?? []).length;
    const richSource = source.slice(node.from, node.to);
    const lines = richSource.split("\n");
    result.push({ kind: "rich", lang, text: lines.slice(1, -1).join("\n") });
    copiedLine += (richSource.match(/\n/g) ?? []).length;
    copied = node.to;
  }
  result.push({ kind: "markdown", text: source.slice(copied), startLine: copiedLine });
  return result;
}

/** Replace `$...$` / `$$...$$` with placeholders so marked never sees the TeX. */
interface MathSlot { tex: string; display: boolean }

const MATH_TOKEN = /\u0001md-math-(\d+)\u0001/g;

/**
 * Walk the source once, copying code spans and fences verbatim so their `$` characters are
 * never treated as math, and turning every real formula into a placeholder token.
 */
function extractMath(source: string) {
  const slots: MathSlot[] = [];
  const parts: string[] = [];
  let copied = 0, cursor = 0;
  const extractBefore = (end: number) => {
    for (const { from, to, tex, display } of mathSpans(source.slice(cursor, end))) {
      parts.push(source.slice(copied, cursor + from), "\u0001md-math-" + slots.length + "\u0001");
      slots.push({ tex, display });
      copied = cursor + to;
    }
  };
  markdownLanguage.parser.parse(source).iterate({
    enter(node) {
      if (node.name !== "FencedCode" && node.name !== "CodeBlock" && node.name !== "InlineCode" && node.name !== "Image") return;
      extractBefore(node.from);
      cursor = node.to;
      return false;
    },
  });
  extractBefore(source.length);
  parts.push(source.slice(copied));
  return { source: parts.join(""), slots };
}

const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/g;

function safeEncodeURIComponent(value: string): string {
  try {
    return encodeURIComponent(value);
  } catch {
    return encodeURIComponent(value.replace(LONE_SURROGATE, "\uFFFD"));
  }
}

function safeDecodeURIComponent(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function restoreMath(fragment: DocumentFragment, slots: MathSlot[]) {
  const walker = document.createTreeWalker(fragment, NodeFilter.SHOW_TEXT);
  const textNodes: Text[] = [];
  for (let node = walker.nextNode(); node; node = walker.nextNode()) textNodes.push(node as Text);
  for (const node of textNodes) {
    const parts: (string | HTMLElement)[] = [];
    let copied = 0;
    for (const match of node.data.matchAll(MATH_TOKEN)) {
      const slot = slots[Number(match[1])];
      if (!slot) continue;
      const span = document.createElement("span");
      span.className = slot.display ? "md-math-block" : "md-math-inline";
      span.dataset.math = safeEncodeURIComponent(slot.tex);
      span.dataset.display = slot.display ? "1" : "0";
      parts.push(node.data.slice(copied, match.index), span);
      copied = match.index + match[0].length;
    }
    if (parts.length) {
      const replacement = document.createDocumentFragment();
      for (const part of parts) replacement.append(part);
      replacement.append(node.data.slice(copied));
      node.replaceWith(replacement);
    }
  }
  return fragment;
}

/** The renderer instance type, so the overridden `heading` keeps its `this.parser` access typed. */
type MarkedRenderer = InstanceType<typeof marked.Renderer>;

export interface SharedFootnotes {
  readonly footnotes: readonly Footnote[];
  readonly counts: Map<number, number>;
}

function renderMarkdownImpl(source: string, startLine: number, sharedFootnotes: SharedFootnotes | undefined, sanitizeOutput: boolean) {
  const atxLines = atxHeadingLines(source, startLine);
  // Footnote definitions leave the body (per-document when `sharedFootnotes` is passed, or
  // locally for standalone slices) and math is extracted before `applyHighlights` so `==` inside
  // formulas never becomes `<mark>`.
  const footnoteScan = sharedFootnotes ? null : extractFootnotes(source);
  const footnotes = sharedFootnotes?.footnotes ?? footnoteScan!.footnotes;
  const counts = sharedFootnotes?.counts ?? new Map<number, number>();
  const { source: guarded, slots } = extractMath(footnoteScan ? footnoteScan.body : source);
  const tokens = marked.lexer(applyHighlights(guarded), { gfm: true, breaks: false });
  const headingLines = new WeakMap<object, number>();
  // Only the top level is walked: `> # 标题` and a heading inside a list are nested tokens, and
  // letting them claim a line would push every later heading one slot out of step.
  for (const token of tokens) {
    if (token.type !== "heading") continue;
    // The very rule the scan used decides which tokens own a scanned line, so an ATX heading and
    // a Setext heading (`===` / `---`, which has no line to claim) can never drift out of step.
    if (!markdownHeading(token.raw.split("\n", 1)[0]!)) continue;
    const line = atxLines.shift();
    if (line !== undefined) headingLines.set(token, line);
  }
  const renderer = new marked.Renderer();
  renderer.heading = function (this: MarkedRenderer, token: Tokens.Heading) {
    const line = headingLines.get(token);
    // A private-use marker survives marked and DOMPurify as text; `restoreHeadingLines` turns it
    // into `data-source-line` afterwards, which keeps `ALLOW_DATA_ATTR` off.
    const marker = line === undefined ? "" : "\u0001md-hl-" + line + "\u0001";
    return "<h" + token.depth + ">" + marker + this.parser.parseInline(token.tokens) + "</h" + token.depth + ">\n";
  };
  const html = marked.parser(tokens, { renderer, gfm: true, breaks: false });
  const cleaned = sanitizeOutput ? sanitize(html) : (() => {
    const fragment = document.createDocumentFragment();
    fragment.append(...new DOMParser().parseFromString(html, "text/html").body.childNodes);
    return fragment;
  })();
  for (const image of cleaned.querySelectorAll("img")) {
    const source = image.getAttribute("src");
    if (source && !/^(data:|https?:)/i.test(source)) {
      image.removeAttribute("src");
      image.dataset.mdSrc = source;
    }
  }
  restoreHeadingLines(cleaned);
  restoreFootnotes(cleaned, footnotes, counts, !sharedFootnotes);
  return restoreMath(cleaned, slots);
}

export function renderMarkdown(source: string, startLine = 1, sharedFootnotes?: SharedFootnotes) {
  return renderMarkdownImpl(source, startLine, sharedFootnotes, true);
}

/**
 * Every top-level ATX heading line of one slice, in order.
 *
 * Run on the raw slice, before `extractMath` folds a multi-line `$$…$$` block into one token, so
 * the numbers stay the lines the caret and the outline count. Fenced code is skipped because a
 * `#` inside a fence is a comment, not a heading.
 */
function atxHeadingLines(source: string, startLine: number) {
  const lines: number[] = [];
  let line = startLine;
  let fence: Fence | null = null;
  for (const raw of source.split("\n")) {
    if (fence) {
      if (closesFence(raw, fence)) fence = null;
    } else {
      fence = openFence(raw);
      if (!fence && markdownHeading(raw)) lines.push(line);
    }
    line++;
  }
  return lines;
}

const HEADING_LINE = /\u0001md-hl-(\d+)\u0001/;

/** Move each heading's marker out of its text and onto the element, as `data-source-line`. */
function restoreHeadingLines(fragment: DocumentFragment) {
  for (const heading of fragment.querySelectorAll<HTMLElement>("h1,h2,h3,h4,h5,h6")) {
    const walker = document.createTreeWalker(heading, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const text = node as Text;
      const match = HEADING_LINE.exec(text.data);
      if (!match) continue;
      heading.dataset.sourceLine = match[1]!;
      text.data = text.data.replace(HEADING_LINE, "");
      break;
    }
  }
}

/* ------------------------------------------------------------------ footnotes */

/**
 * Turn each footnote token into a numbered superscript and optionally append the definition list.
 *
 * Both directions use unique numeric anchors (`#md-fn-<n>` / `#md-fnref-<n>-<occ>`) so repeated
 * references and special characters in author-chosen IDs never collide or break fragment jumps.
 */
function restoreFootnotes(
  fragment: DocumentFragment,
  footnotes: readonly Footnote[],
  counts: Map<number, number>,
  appendSection: boolean,
) {
  if (!footnotes.length) return;
  const byNumber = new Map(footnotes.map(footnote => [footnote.number, footnote]));
  const walker = document.createTreeWalker(fragment, NodeFilter.SHOW_TEXT);
  const textNodes: Text[] = [];
  for (let node = walker.nextNode(); node; node = walker.nextNode()) textNodes.push(node as Text);
  for (const node of textNodes) {
    const parts: (string | HTMLElement)[] = [];
    let copied = 0;
    for (const match of node.data.matchAll(FOOTNOTE_TOKEN)) {
      const footnote = byNumber.get(Number(match[1]));
      if (!footnote) continue;
      const occ = (counts.get(footnote.number) ?? 0) + 1;
      counts.set(footnote.number, occ);
      const sup = document.createElement("sup");
      sup.className = "md-fn-ref";
      const link = document.createElement("a");
      link.id = "md-fnref-" + footnote.number + "-" + occ;
      link.href = "#md-fn-" + footnote.number;
      link.textContent = String(footnote.number);
      sup.append(link);
      parts.push(node.data.slice(copied, match.index), sup);
      copied = match.index + match[0].length;
    }
    if (!parts.length) continue;
    const replacement = document.createDocumentFragment();
    for (const part of parts) replacement.append(part);
    replacement.append(node.data.slice(copied));
    node.replaceWith(replacement);
  }

  if (appendSection) fragment.append(buildFootnotesSection(footnotes));
}

function buildFootnotesSection(footnotes: readonly Footnote[]) {
  const section = document.createElement("section");
  section.className = "md-footnotes";
  const list = document.createElement("ol");
  for (const footnote of footnotes) {
    const item = document.createElement("li");
    item.id = "md-fn-" + footnote.number;
    item.append(document.createTextNode(footnote.text + " "));
    const back = document.createElement("a");
    back.className = "md-fn-back";
    back.href = "#md-fnref-" + footnote.number + "-1";
    back.title = t("返回正文", "Back to the text");
    back.textContent = "↩";
    item.append(back);
    list.append(item);
  }
  section.append(list);
  return section;
}

/* ------------------------------------------------------------------ callouts */

const CALLOUT_LABELS: Record<CalloutKind, [string, string]> = {
  note: ["说明", "Note"],
  tip: ["提示", "Tip"],
  important: ["重要", "Important"],
  warning: ["警告", "Warning"],
  caution: ["注意", "Caution"],
};

/** The icon body of each kind, drawn as `<path d>` data. Never user content. */
const CALLOUT_PATHS: Record<CalloutKind, readonly string[]> = {
  note: ["M12 16v-5", "M12 8h.01"],
  tip: ["M9 18h6", "M10 22h4", "M12 2a7 7 0 0 0-4 12.7V18h8v-3.3A7 7 0 0 0 12 2Z"],
  important: ["M12 8v5", "M12 16h.01"],
  warning: ["M12 3 2 21h20Z", "M12 9v5", "M12 17h.01"],
  caution: ["M8 2h8l6 6v8l-6 6H8l-6-6V8Z", "M12 8v5", "M12 16h.01"],
};

/** A note/important icon also carries a circle; the others are pure glyphs. */
const CALLOUT_RINGED = new Set<CalloutKind>(["note", "important"]);

function calloutIcon(kind: CalloutKind) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.8");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  if (CALLOUT_RINGED.has(kind)) {
    const ring = document.createElementNS("http://www.w3.org/2000/svg", "circle");
    ring.setAttribute("cx", "12");
    ring.setAttribute("cy", "12");
    ring.setAttribute("r", "9");
    svg.append(ring);
  }
  for (const data of CALLOUT_PATHS[kind]) {
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", data);
    svg.append(path);
  }
  return svg;
}

function firstLineText(paragraph: Element): string {
  let text = "";
  for (const child of paragraph.childNodes) {
    if (child.nodeName === "BR") break;
    const raw = child.textContent ?? "";
    const nl = raw.search(/\r?\n/);
    if (nl >= 0) {
      text += raw.slice(0, nl);
      break;
    }
    text += raw;
  }
  return text;
}

function stripFirstLine(paragraph: Element): void {
  while (paragraph.firstChild) {
    const child = paragraph.firstChild;
    if (child.nodeName === "BR") {
      child.remove();
      break;
    }
    if (child.nodeType === Node.TEXT_NODE) {
      const textNode = child as Text;
      const match = /\r?\n/.exec(textNode.data);
      if (match) {
        const rest = textNode.data.slice(match.index + match[0].length);
        if (rest) textNode.data = rest;
        else textNode.remove();
        break;
      }
      textNode.remove();
    } else {
      child.remove();
    }
  }
}

/**
 * Turn `> [!NOTE]` quotes into tinted callout cards with a bilingual title bar.
 *
 * Only the first line of the opening paragraph (up to `\n` or `<br>`) is consumed so body text
 * in the same paragraph (`> [!NOTE]\n> body`) stays intact with its inline formatting.
 */
export function decorateCallouts(root: DocumentFragment | HTMLElement) {
  for (const quote of [...root.querySelectorAll("blockquote")]) {
    const first = quote.querySelector(":scope > p:first-child");
    if (!first) continue;
    const match = calloutMatch(firstLineText(first));
    if (!match) continue;
    quote.classList.add("md-callout", "md-callout-" + match.kind);
    const bar = document.createElement("div");
    bar.className = "md-callout-title";
    const label = document.createElement("span");
    label.textContent = match.title || t(...CALLOUT_LABELS[match.kind]);
    bar.append(calloutIcon(match.kind), label);
    stripFirstLine(first);
    if (!first.querySelector("img,svg,input,span,code,br") && !(first.textContent ?? "").trim()) {
      first.remove();
    }
    quote.prepend(bar);
  }
}

/* ------------------------------------------------------------------ frontmatter */

/** `title · date` when both exist, otherwise a plain count of the fields. */
export function frontmatterSummary(frontmatter: Frontmatter) {
  const find = (key: string) => frontmatter.entries.find(entry => entry.key.toLowerCase() === key)?.value;
  const parts = [find("title"), find("date")].filter((value): value is string => Boolean(value));
  if (parts.length) return parts.join(" · ");
  return t(frontmatter.entries.length + " 项元数据", frontmatter.entries.length + " metadata fields");
}

/** A collapsible metadata card for the top of a rendered page. */
export function frontmatterDetails(frontmatter: Frontmatter) {
  const details = document.createElement("details");
  details.className = "md-frontmatter";
  const summary = document.createElement("summary");
  summary.textContent = frontmatterSummary(frontmatter);
  details.append(summary);
  if (frontmatter.entries.length) {
    const list = document.createElement("dl");
    for (const entry of frontmatter.entries) {
      const term = document.createElement("dt");
      term.textContent = entry.key;
      const value = document.createElement("dd");
      value.textContent = entry.value;
      list.append(term, value);
    }
    details.append(list);
  }
  return details;
}

/* ------------------------------------------------------------------ DOM post-processing */

/** Fence label as marked writes it into the class list. `#`, `+` and `.` appear in real labels. */
const LANGUAGE_CLASS = /language-([\w+#.-]+)/;

function decorateCodeBlocks(root: DocumentFragment) {
  for (const pre of [...root.querySelectorAll("pre")]) {
    const code = pre.querySelector("code");
    if (!code) continue;
    const language = LANGUAGE_CLASS.exec(code.className)?.[1] ?? "";
    // Captured before any highlighting runs, so the copy button always yields the source text.
    const rawCode = code.textContent ?? "";
    const card = document.createElement("div");
    card.className = "md-code";
    const bar = document.createElement("div");
    bar.className = "md-code-bar";
    const label = document.createElement("span");
    label.textContent = language || "text";
    const copy = document.createElement("button");
    copy.type = "button";
    copy.className = "md-copy";
    copy.textContent = t("复制", "Copy");
    copy.addEventListener("click", () => {
      void copyText(rawCode).then(copied => {
        if (!copied) return;
        copy.textContent = t("已复制", "Copied");
        window.setTimeout(() => { copy.textContent = t("复制", "Copy"); }, 1400);
      });
    });
    bar.append(label, copy);
    pre.replaceWith(card);
    card.append(bar, pre);
  }
}

function decorateTaskLists(root: DocumentFragment) {
  for (const item of [...root.querySelectorAll("li")]) {
    const box = item.querySelector(":scope > input[type=checkbox], :scope > p:first-child > input[type=checkbox]");
    if (!box) continue;
    if (box.parentElement !== item) item.prepend(box);
    item.classList.add("md-task-item");
    item.parentElement?.classList.add("md-task-list");
  }
}

function decorateTables(root: DocumentFragment) {
  for (const table of [...root.querySelectorAll("table")]) {
    const scroll = document.createElement("div");
    scroll.className = "md-table-scroll";
    table.replaceWith(scroll);
    scroll.append(table);
  }
}

function figureCard(lang: string, body: HTMLElement, source: string, extra?: HTMLElement) {
  const card = document.createElement("div");
  card.className = "md-figure";
  const bar = document.createElement("div");
  bar.className = "md-figure-bar";
  const label = document.createElement("span");
  label.textContent = lang;
  const actions = document.createElement("div");
  actions.className = "md-figure-actions";
  const sourceView = document.createElement("pre");
  sourceView.className = "md-figure-source";
  sourceView.textContent = source;
  sourceView.hidden = true;
  actions.append(iconButton(t("查看源码", "View source"), ICONS.code, () => {
    sourceView.hidden = !sourceView.hidden;
  }));
  if (extra) actions.append(extra);
  bar.append(label, actions);
  const wrap = document.createElement("div");
  wrap.className = "md-figure-body";
  wrap.append(body);
  card.append(bar, wrap, sourceView);
  return card;
}

function expandButton(onClick: () => void) {
  return iconButton(t("放大预览", "Expand"), ICONS.expand, onClick);
}

function openLightbox(content: HTMLElement, onClose: () => void) {
  const overlay = document.createElement("div");
  overlay.className = "md-lightbox";
  overlay.append(content);
  const finish = () => {
    overlay.remove();
    window.removeEventListener("keydown", key, true);
    onClose();
  };
  const key = (event: KeyboardEvent) => {
    if (event.key !== "Escape") return;
    // Keep the key away from the app-level handler, which would otherwise read the very next
    // Escape as "leave the reading view" and close the page behind the overlay.
    event.preventDefault();
    event.stopPropagation();
    finish();
  };
  overlay.addEventListener("click", event => { if (event.target === overlay) finish(); });
  window.addEventListener("keydown", key, true);
  document.body.append(overlay);
  return finish;
}

interface Live { dispose(): void }

interface PreviewSlot {
  readonly key: string;
  readonly nodes: Node[];
  readonly live: Live[];
}

function contentKey(value: string): string {
  let hash = 2166136261;
  for (let index = 0; index < value.length; index++) {
    hash = Math.imul(hash ^ value.charCodeAt(index), 16777619);
  }
  return (hash >>> 0).toString(36) + ":" + value.length;
}

/**
 * Resolve one image reference to a `data:` URL.
 *
 * A scratch draft is built without a document id, so the visible document is the fallback: its
 * pasted screenshots live in the host's per-document sandbox and must still render.
 */
export function imageSource(docId: DocId | null, src: string) {
  return cachedImageSource(docId, src);
}

export function hydrateInline(root: HTMLElement, docId: DocId | null, cancelled: () => boolean,
  measure = () => {}, openImage?: (image: HTMLImageElement) => void) {
  for (const node of root.querySelectorAll<HTMLElement>("[data-math]")) {
    void renderMath(safeDecodeURIComponent(node.dataset.math!), node.dataset.display === "1").then(html => {
      if (cancelled()) return;
      node.innerHTML = html;
      measure();
    });
  }

  for (const image of root.querySelectorAll("img")) {
    const src = image.dataset.mdSrc;
    image.loading = "lazy";
    image.addEventListener("load", () => { if (!cancelled()) measure(); }, { once: true });
    const showMissing = () => {
      if (cancelled()) return;
      const missing = document.createElement("span");
      missing.className = "md-image-missing";
      missing.textContent = image.alt || src || "";
      image.replaceWith(missing);
      measure();
    };
    image.addEventListener("error", showMissing, { once: true });
    if (src) {
      delete image.dataset.mdSrc;
      void imageSource(docId, src).then(resolved => {
        if (cancelled()) return;
        if (resolved) image.src = resolved;
        else showMissing();
      });
    } else if (!image.hasAttribute("src")) showMissing();
    if (openImage) image.addEventListener("click", () => openImage(image));
  }
}

function hydrate(root: HTMLElement, docId: DocId | null, theme: string, live: Live[], cancelled: () => boolean) {
  const showOverlay = (content: HTMLElement, onClose: () => void) => {
    let entry: Live;
    const close = openLightbox(content, () => {
      onClose();
      const index = live.indexOf(entry);
      if (index >= 0) live.splice(index, 1);
    });
    entry = { dispose: () => { if (content.isConnected) close(); } };
    live.push(entry);
  };
  hydrateInline(root, docId, cancelled, undefined,
    image => { if (image.complete && image.naturalWidth) showOverlay(image.cloneNode(true) as HTMLImageElement, () => {}); });
  // Plain code blocks keep the text marked produced; colouring is layered on afterwards so a
  // document without code, or with an unknown language, never waits for highlight.js.
  for (const code of root.querySelectorAll<HTMLElement>(".md-code pre code")) {
    const language = LANGUAGE_CLASS.exec(code.className)?.[1] ?? "";
    if (!language) continue;
    const rawCode = code.textContent ?? "";
    void highlightCode(rawCode, language).then(html => {
      if (!html || cancelled() || !code.isConnected) return;
      code.classList.add("hljs");
      code.innerHTML = html;
    });
  }
  for (const node of root.querySelectorAll<HTMLElement>("[data-md-block]")) {
    const lang = node.dataset.mdBlock!;
    const code = node.textContent!;
    const holder = document.createElement("div");
    if (lang === "mermaid") {
      holder.className = "md-mermaid-body";
      void renderMermaid(code, theme).then(svg => { if (!cancelled()) holder.innerHTML = svg; });
      node.replaceWith(figureCard("mermaid", holder, code, expandButton(() => {
        if (holder.querySelector("svg")) showOverlay(holder.cloneNode(true) as HTMLElement, () => {});
      })));
    } else {
      holder.className = "md-echarts-body";
      live.push(mountChart(holder, lang as ChartLang, code, theme));
      node.replaceWith(figureCard(lang, holder, code, expandButton(() => {
        const clone = document.createElement("div");
        clone.className = "md-echarts-body";
        const zoom = mountChart(clone, lang as ChartLang, code, theme);
        showOverlay(clone, () => zoom.dispose());
      })));
    }
  }
}

/* ------------------------------------------------------------------ standalone page */

/** A code card with no copy button: the shape an exported page keeps. */
function exportCodeCard(label: string, code: string) {
  const card = document.createElement("div");
  card.className = "md-code";
  const bar = document.createElement("div");
  bar.className = "md-code-bar";
  const name = document.createElement("span");
  name.textContent = label;
  bar.append(name);
  const pre = document.createElement("pre");
  const element = document.createElement("code");
  element.textContent = code;
  pre.append(element);
  card.append(bar, pre);
  return card;
}

/**
 * Render a whole document to a fully hydrated element, for the HTML export and the print sheet.
 *
 * The result is the same DOM the reader sees, except that every asynchronous piece (KaTeX,
 * highlight.js, Mermaid, local images) is awaited, ECharts degrades to its source block — a
 * canvas cannot survive a static file — and every interactive control is removed.
 */
export async function renderStandalone(body: string, docId: DocId | null, theme = currentTheme()): Promise<HTMLElement> {
  const root = document.createElement("div");
  root.className = "md-reader-sheet";
  const split = splitFrontmatter(body);
  if (split.frontmatter) root.append(frontmatterDetails(split.frontmatter));
  const footnoteScan = extractFootnotes(split.body);
  const sharedFootnotes: SharedFootnotes = { footnotes: footnoteScan.footnotes, counts: new Map() };

  for (const segment of splitRichBlocks(footnoteScan.body)) {
    if (segment.kind === "markdown") {
      const holder = renderMarkdownImpl(segment.text, segment.startLine + split.startLine - 1, sharedFootnotes, false);
      decorateCodeBlocks(holder);
      decorateTaskLists(holder);
      decorateTables(holder);
      decorateCallouts(holder);
      root.append(holder);
    } else if (segment.lang === "mermaid") {
      const figure = document.createElement("div");
      figure.className = "md-figure";
      const holder = document.createElement("div");
      holder.className = "md-mermaid-body";
      holder.innerHTML = await renderMermaid(segment.text, theme);
      figure.append(holder);
      root.append(figure);
    } else {
      root.append(exportCodeCard(segment.lang, segment.text));
    }
  }
  if (footnoteScan.footnotes.length) root.append(buildFootnotesSection(footnoteScan.footnotes));

  await Promise.all([...root.querySelectorAll<HTMLElement>("[data-math]")].map(async node => {
    node.innerHTML = await renderMath(safeDecodeURIComponent(node.dataset.math!), node.dataset.display === "1");
  }));
  await Promise.all([...root.querySelectorAll<HTMLElement>("pre > code")].map(async code => {
    const language = LANGUAGE_CLASS.exec(code.className)?.[1] ?? "";
    if (!language) return;
    const html = await highlightCode(code.textContent ?? "", language);
    if (!html) return;
    code.classList.add("hljs");
    code.innerHTML = html;
  }));
  await Promise.all([...root.querySelectorAll("img")].map(async image => {
    const source = image.dataset.mdSrc;
    if (source) {
      delete image.dataset.mdSrc;
      const resolved = await imageSource(docId, source);
      if (resolved) image.src = resolved;
      else image.replaceWith(missingImage(image.alt || source));
    } else if (!image.getAttribute("src")) {
      image.replaceWith(missingImage(image.alt));
    }
  }));
  for (const button of [...root.querySelectorAll("button")]) button.remove();
  root.replaceChildren(sanitize(root.innerHTML));
  return root;
}

function missingImage(label: string) {
  const span = document.createElement("span");
  span.className = "md-image-missing";
  span.textContent = label;
  return span;
}

/* ------------------------------------------------------------------ in-page links */

/** The heading `heading` names, matched on its normalised text, or `null`. */
function findHeading(root: HTMLElement, heading: string): HTMLElement | null {
  const target = normalizeHeading(heading);
  if (!target) return null;
  let loose: HTMLElement | null = null;
  for (const node of root.querySelectorAll<HTMLElement>("h1,h2,h3,h4,h5,h6")) {
    const title = normalizeHeading(node.textContent ?? "");
    if (!title) continue;
    if (title === target) return node;
    if (loose === null && title.toLowerCase() === target.toLowerCase()) loose = node;
  }
  return loose;
}

/* ------------------------------------------------------------------ component */

export interface MarkdownPreviewProps {
  body: string;
  docId: DocId | null;
  className?: string;
  /** Split view uses 180ms so typing never repaints the preview on every keystroke. */
  debounceMs?: number;
  /** Exposed so the split view can drive scroll synchronisation. */
  scrollerRef?: RefObject<HTMLDivElement | null>;
  onScroll?: UIEventHandler<HTMLDivElement>;
  onDoubleClick?: MouseEventHandler<HTMLDivElement>;
  /** Called after every paint, so a caller can align once when the first page is ready. */
  onRendered?: () => void;
  /** Reading view reopens at the fraction it left at. */
  initialFraction?: number;
  /** Chrome rendered inside the scroller, before the sheet (the reader toolbar). */
  children?: ReactNode;
}

/**
 * Render `body` as a sanitized, hydrated Markdown page.
 *
 * A repaint keeps the reader where they were: the scroll fraction of the previous page is
 * captured before the DOM is replaced and restored immediately afterwards.
 */
export function MarkdownPreview(props: MarkdownPreviewProps) {
  const {
    body, docId, className, debounceMs = 0, scrollerRef, onScroll, onDoubleClick,
    onRendered, initialFraction = 0, children,
  } = props;
  const host = useRef<HTMLDivElement | null>(null);
  const scroller = useRef<HTMLDivElement | null>(null);
  const live = useRef<Live[]>([]);
  const slots = useRef<PreviewSlot[]>([]);
  const rendered = useRef(onRendered);
  rendered.current = onRendered;
  const placed = useRef(false);
  const programmaticScroll = useRef(false);
  const programmaticTimer = useRef<number | undefined>(undefined);
  const [theme, setTheme] = useState(currentTheme);
  useEffect(() => watchTheme(setTheme), []);

  const guardProgrammaticScroll = () => {
    programmaticScroll.current = true;
    window.clearTimeout(programmaticTimer.current);
    programmaticTimer.current = window.setTimeout(() => { programmaticScroll.current = false; }, 120);
  };

  const setScrollTop = (box: HTMLDivElement, top: number) => {
    if (Math.abs(box.scrollTop - top) < 0.5) return;
    guardProgrammaticScroll();
    box.scrollTop = top;
  };

  const attach = (node: HTMLDivElement | null) => {
    scroller.current = node;
    if (scrollerRef) scrollerRef.current = node;
  };

  useEffect(() => {
    let cancelled = false;
    const paint = () => {
      if (cancelled) return;
      const node = host.current;
      if (!node) return;
      const box = scroller.current;
      const span = box ? box.scrollHeight - box.clientHeight : 0;
      const fraction = box && span > 0 ? box.scrollTop / span : null;
      // Reconciliation can move nodes and clamp scroll, so suppress its scroll echo.
      if (box && box.scrollTop > 0) guardProgrammaticScroll();
      // Frontmatter is a metadata card, never an `<hr>` plus a paragraph of YAML.
      const split = splitFrontmatter(body);
      const footnoteScan = extractFootnotes(split.body);
      const sharedFootnotes: SharedFootnotes = { footnotes: footnoteScan.footnotes, counts: new Map() };
      const oldSlots = new Map<string, PreviewSlot[]>();
      for (const slot of slots.current) {
        const queue = oldSlots.get(slot.key) ?? [];
        queue.push(slot);
        oldSlots.set(slot.key, queue);
      }
      const nextSlots: PreviewSlot[] = [];
      const contextKey = docId + ":" + theme + ":";
      const takeSlot = (key: string, create: (root: HTMLElement, handles: Live[]) => void,
        headingLines?: number[], onReuse?: () => void) => {
        const slotKey = contextKey + key;
        const old = oldSlots.get(slotKey)?.shift();
        if (old) {
          if (headingLines) {
            const headings = old.nodes.flatMap(root => root instanceof Element
              ? [...root.querySelectorAll<HTMLElement>("h1,h2,h3,h4,h5,h6")]
              : []);
            headings.forEach((heading, index) => {
              const line = headingLines[index];
              if (line === undefined) delete heading.dataset.sourceLine;
              else heading.dataset.sourceLine = String(line);
            });
          }
          onReuse?.();
          nextSlots.push(old);
          return;
        }
        const root = document.createElement("div");
        const handles: Live[] = [];
        create(root, handles);
        const slot: PreviewSlot = { key: slotKey, nodes: [...root.childNodes], live: handles };
        nextSlots.push(slot);
      };
      if (split.frontmatter) {
        const raw = JSON.stringify(split.frontmatter.entries);
        takeSlot("frontmatter:" + contentKey(raw), root => root.append(frontmatterDetails(split.frontmatter!)));
      }
      for (const segment of splitRichBlocks(footnoteScan.body)) {
        if (segment.kind === "markdown") {
          let line = segment.startLine + split.startLine - 1;
          for (const token of marked.lexer(segment.text, { gfm: true, breaks: false })) {
            const tokenLine = line;
            line += (token.raw.match(/\n/g) ?? []).length;
            const key = "markdown:" + contentKey(token.raw);
            const headingLines = atxHeadingLines(token.raw, tokenLine);
            takeSlot(key, (root, handles) => {
              const holder = renderMarkdown(token.raw, tokenLine, sharedFootnotes);
              decorateCodeBlocks(holder);
              decorateTaskLists(holder);
              decorateTables(holder);
              decorateCallouts(holder);
              root.append(holder);
              hydrate(root, docId, theme, handles, () => !root.firstChild?.isConnected);
            }, headingLines, () => {
              for (const match of token.raw.matchAll(FOOTNOTE_TOKEN)) {
                const number = Number(match[1]);
                if (sharedFootnotes.footnotes.some(footnote => footnote.number === number)) {
                  sharedFootnotes.counts.set(number, (sharedFootnotes.counts.get(number) ?? 0) + 1);
                }
              }
            });
          }
        } else {
          takeSlot("rich:" + segment.lang + ":" + contentKey(segment.text), (root, handles) => {
            const placeholder = document.createElement("div");
            placeholder.dataset.mdBlock = segment.lang;
            placeholder.hidden = true;
            placeholder.textContent = segment.text;
            root.append(placeholder);
            hydrate(root, docId, theme, handles, () => !root.firstChild?.isConnected);
          });
        }
      }
      if (footnoteScan.footnotes.length) {
        const key = "footnotes:" + contentKey(JSON.stringify(footnoteScan.footnotes));
        takeSlot(key, root => root.append(buildFootnotesSection(footnoteScan.footnotes)));
      }
      for (const queue of oldSlots.values()) for (const slot of queue) {
        for (const item of slot.live) item.dispose();
        for (const child of slot.nodes) child.parentNode?.removeChild(child);
      }
      const orderedNodes = nextSlots.flatMap(slot => slot.nodes);
      orderedNodes.forEach((child, index) => {
        if (node.childNodes[index] !== child) node.insertBefore(child, node.childNodes[index] ?? null);
      });
      while (node.childNodes.length > orderedNodes.length) node.lastChild!.remove();
      slots.current = nextSlots;
      live.current = nextSlots.flatMap(slot => slot.live);
      if (!placed.current) {
        placed.current = true;
        if (box && initialFraction > 0) {
          setScrollTop(box, Math.max(0, Math.min(1, initialFraction)) * Math.max(0, box.scrollHeight - box.clientHeight));
        }
      } else if (box && fraction !== null) {
        setScrollTop(box, fraction * Math.max(0, box.scrollHeight - box.clientHeight));
      }
      if (box) box.dataset.renderedDoc = docId === null ? "" : String(docId);
      rendered.current?.();
      if (box?.classList.contains("md-reader")) {
        window.dispatchEvent(new CustomEvent(READER_RENDERED_EVENT, { detail: { docId } }));
      }
    };
    if (debounceMs > 0) {
      const timer = window.setTimeout(paint, debounceMs);
      return () => { cancelled = true; window.clearTimeout(timer); };
    }
    paint();
    return () => { cancelled = true; };
  }, [body, docId, theme, debounceMs]);

  // Dispose chart handles and timers when the preview itself goes away.
  useEffect(() => () => {
    window.clearTimeout(programmaticTimer.current);
    for (const item of [...live.current]) item.dispose();
    live.current = [];
  }, []);

  const handleScroll: UIEventHandler<HTMLDivElement> = event => {
    if (programmaticScroll.current) return;
    onScroll?.(event);
  };

  /**
   * A click on a link inside the rendered page.
   *
   * `#anchor` scrolls this page to the heading it names — marked emits no heading ids, so the
   * match is made on the heading text. A relative `.md` / `.txt` link is handed to the editor
   * shell through a window event, so QuanY opens it in a tab instead of a blank browser window.
   * Everything else (an `http(s)` address, a footnote back-reference) keeps its default.
   */
  const handleClick: MouseEventHandler<HTMLDivElement> = event => {
    const anchor = (event.target as Element | null)?.closest("a");
    const href = anchor?.getAttribute("href") ?? "";
    if (!anchor || !href) return;
    if (href.startsWith("#md-fn")) return;
    if (href.startsWith("#")) {
      event.preventDefault();
      const heading = safeDecodeURIComponent(href.slice(1)).trim();
      const sheet = host.current ?? event.currentTarget;
      findHeading(sheet, heading)?.scrollIntoView({ behavior: "smooth", block: "start" });
      return;
    }
    if (/^https?:\/\//i.test(href)) return;
    event.preventDefault();
    const relative = parseRelativeLink(href);
    if (!relative) return;
    window.dispatchEvent(new CustomEvent(OPEN_DOCUMENT_EVENT, { detail: relative }));
  };

  return (
    <div className={"md-preview" + (className ? " " + className : "")} ref={attach}
      onScroll={handleScroll} onClick={handleClick} onDoubleClick={onDoubleClick}>
      {children}
      <article className="md-reader-sheet" ref={host} />
    </div>
  );
}

/** Share a page's scroll fraction with the editor so Ctrl+E round-trips cleanly. */
export function readerScrollFraction(node: HTMLElement | null) {
  if (!node) return 0;
  const range = node.scrollHeight - node.clientHeight;
  return range > 0 ? node.scrollTop / range : 0;
}
