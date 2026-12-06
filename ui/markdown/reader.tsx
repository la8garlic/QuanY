/**
 * Pure reading view (Ctrl+E). Renders the Markdown body as a comfortable, ChatGPT style
 * page with GFM tables, task lists, math, diagrams, charts and local images.
 *
 * Markdown HTML is sanitized before controlled math placeholders are restored.
 */

import DOMPurify from "dompurify";
import { markdownLanguage } from "@codemirror/lang-markdown";
import { marked } from "marked";
import { useEffect, useRef, useState } from "react";
import { ArrowLeft } from "lucide-react";
import { ipc, type DocId } from "../ipc";
import { t } from "../i18n";
import { mathSpans } from "./math";
import { highlightCode } from "./highlight";
import { ICONS, contentKey, copyText, currentTheme, iconButton, mountChart, renderMath, renderMermaid, watchTheme, type ChartLang } from "./renderers";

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

type Segment = { kind: "markdown"; text: string } | { kind: "rich"; text: string; lang: string };

function splitRichBlocks(source: string): Segment[] {
  const result: Segment[] = [];
  let copied = 0;
  const tree = markdownLanguage.parser.parse(source);
  for (let node = tree.topNode.firstChild; node; node = node.nextSibling) {
    if (node.name !== "FencedCode") continue;
    const info = node.getChild("CodeInfo");
    if (!info) continue;
    const lang = source.slice(info.from, info.to).trim().split(/\s+/, 1)[0]!.toLowerCase();
    if (!RICH_LANGS.has(lang)) continue;
    result.push({ kind: "markdown", text: source.slice(copied, node.from) });
    const lines = source.slice(node.from, node.to).split("\n");
    const closingFence = node.getChildren("CodeMark").length > 1;
    result.push({ kind: "rich", lang, text: lines.slice(1, closingFence ? -1 : undefined).join("\n") });
    copied = node.to;
  }
  result.push({ kind: "markdown", text: source.slice(copied) });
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
      span.dataset.math = encodeURIComponent(slot.tex);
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

export function renderMarkdown(source: string) {
  const { source: guarded, slots } = extractMath(source);
  const html = marked.parse(guarded, { async: false, gfm: true, breaks: false }) as string;
  const cleaned = sanitize(html);
  for (const image of cleaned.querySelectorAll("img")) {
    const source = image.getAttribute("src");
    if (source && !/^(data:|https?:)/i.test(source)) {
      image.removeAttribute("src");
      image.dataset.mdSrc = source;
    }
  }
  return restoreMath(cleaned, slots);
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
      void copyText(rawCode).then(() => {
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

export function imageSource(docId: DocId | null, src: string) {
  if (/^(data:|https?:)/i.test(src)) return Promise.resolve(src);
  if (docId === null) return Promise.resolve(null);
  return ipc.readDocumentAsset(docId, src.replace(/^\.\//, "")).catch(() => null);
}

export function hydrateInline(root: HTMLElement, docId: DocId | null, cancelled: () => boolean,
  measure = () => {}, openImage?: (image: HTMLImageElement) => void) {
  for (const node of root.querySelectorAll<HTMLElement>("[data-math]")) {
    void renderMath(decodeURIComponent(node.dataset.math!), node.dataset.display === "1").then(html => {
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
    const close = openLightbox(content, onClose);
    live.push({ dispose: () => { if (content.isConnected) close(); } });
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
        showOverlay(clone, () => zoom.dispose());
        const zoom = mountChart(clone, lang as ChartLang, code, theme);
      })));
    }
  }
}

/* ------------------------------------------------------------------ component */

export interface MarkdownReaderProps {
  body: string;
  docId: DocId | null;
  /** Scroll fraction (0..1) to restore when the reader opens. */
  scrollFraction?: number;
  /** Chord shown next to the exit button, so the way back is discoverable. */
  shortcut?: string;
  exit(): void;
}

/**
 * Double-clicking prose or blank paper returns to the editor. Anything the reader makes
 * interactive keeps its own behaviour: links, buttons, images (which open the lightbox), the
 * code-block copy button and the chart/diagram bodies.
 */
const INTERACTIVE = "a,button,input,label,img,.md-copy,.md-icon-button,.md-lightbox,"
  + ".md-echarts-body,.md-mermaid-body,.md-figure-actions,.md-reader-toolbar";

export function MarkdownReader({ body, docId, scrollFraction = 0, shortcut, exit }: MarkdownReaderProps) {
  const host = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const [theme, setTheme] = useState(currentTheme);
  useEffect(() => watchTheme(setTheme), []);

  useEffect(() => {
    const node = host.current;
    if (!node) return;
    const live: Live[] = [];
    let cancelled = false;
    const segments = splitRichBlocks(body);
    node.textContent = "";
    for (const segment of segments) {
      if (segment.kind === "markdown") {
        const holder = renderMarkdown(segment.text);
        decorateCodeBlocks(holder);
        decorateTaskLists(holder);
        decorateTables(holder);
        node.append(holder);
      } else {
        const placeholder = document.createElement("div");
        placeholder.dataset.mdBlock = segment.lang;
        placeholder.hidden = true;
        placeholder.textContent = segment.text;
        node.append(placeholder);
      }
    }
    hydrate(node, docId, theme, live, () => cancelled);
    return () => {
      cancelled = true;
      for (const item of live) item.dispose();
    };
  }, [body, docId, theme]);

  useEffect(() => {
    const view = scroller.current;
    if (!view) return;
    view.scrollTop = readerScrollFractionTo(view, scrollFraction);
    // Only the initial placement matters; later scrolling belongs to the reader.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <div className="md-reader" ref={scroller}
      onDoubleClick={event => { if (!(event.target as Element).closest(INTERACTIVE)) exit(); }}>
      <div className="md-reader-toolbar">
        <button type="button" className="md-reader-exit" onClick={exit}>
          <ArrowLeft />{t("返回编辑", "Back to editing")}{shortcut && <kbd>{shortcut}</kbd>}
        </button>
      </div>
      <article className="md-reader-sheet" ref={host} />
    </div>
  );
}

/** Share the reader's scroll fraction with the editor so Ctrl+E round-trips cleanly. */
export function readerScrollFraction(node: HTMLElement | null) {
  if (!node) return 0;
  const range = node.scrollHeight - node.clientHeight;
  return range > 0 ? node.scrollTop / range : 0;
}

function readerScrollFractionTo(node: HTMLElement, fraction: number) {
  return Math.max(0, Math.min(1, fraction)) * Math.max(0, node.scrollHeight - node.clientHeight);
}

export { contentKey };
