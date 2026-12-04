/**
 * Pure reading view (Ctrl+E). Renders the Markdown body as a comfortable, ChatGPT style
 * page with GFM tables, task lists, math, diagrams, charts and local images.
 *
 * Markdown HTML is sanitized before controlled math placeholders are restored.
 */

import DOMPurify from "dompurify";
import { marked } from "marked";
import { useEffect, useRef, useState } from "react";
import { ArrowLeft } from "lucide-react";
import { ipc } from "../ipc";
import { t } from "../i18n";
import { mathSpans } from "./math";
import { ICONS, contentKey, copyText, iconButton, mountChart, renderMath, renderMermaid, type ChartHandle, type ChartLang } from "./renderers";

/* ------------------------------------------------------------------ sanitising */

const PURIFY_CONFIG = {
  FORBID_TAGS: ["script", "style", "iframe", "object", "embed", "form", "button", "link", "meta", "base"],
  FORBID_ATTR: ["onerror", "onload", "onclick", "onmouseover", "onfocus", "formaction", "srcdoc"],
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

interface Segment { kind: "markdown" | "rich"; text: string; lang?: string }

function splitRichBlocks(source: string): Segment[] {
  const segments: Segment[] = [];
  const lines = source.split("\n");
  let buffer: string[] = [];
  let fence: string | null = null;
  let lang = "";
  let body: string[] = [];
  const flush = () => {
    if (buffer.length) segments.push({ kind: "markdown", text: buffer.join("\n") });
    buffer = [];
  };
  for (const line of lines) {
    const open = /^\s{0,3}(`{3,}|~{3,})\s*([\w+-]*)/.exec(line);
    if (fence === null && open) {
      const candidate = open[2]!.toLowerCase();
      if (RICH_LANGS.has(candidate)) {
        flush();
        fence = open[1]![0]!;
        lang = candidate;
        body = [];
        continue;
      }
      buffer.push(line);
      continue;
    }
    if (fence !== null) {
      if (/^\s{0,3}(`{3,}|~{3,})\s*$/.test(line) && line.trim()[0] === fence) {
        segments.push({ kind: "rich", text: body.join("\n"), lang });
        fence = null;
        continue;
      }
      body.push(line);
      continue;
    }
    buffer.push(line);
  }
  if (fence !== null) segments.push({ kind: "rich", text: body.join("\n"), lang });
  flush();
  return segments;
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
  let copied = 0;
  for (const { from, to, tex, display } of mathSpans(source, true)) {
    parts.push(source.slice(copied, from), `\u0001md-math-${slots.length}\u0001`);
    slots.push({ tex, display });
    copied = to;
  }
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

function renderMarkdown(source: string) {
  const { source: guarded, slots } = extractMath(source);
  const html = marked.parse(guarded, { async: false, gfm: true, breaks: false }) as string;
  return restoreMath(sanitize(html), slots);
}

/* ------------------------------------------------------------------ DOM post-processing */

function decorateCodeBlocks(root: DocumentFragment) {
  for (const pre of [...root.querySelectorAll("pre")]) {
    const code = pre.querySelector("code");
    if (!code) continue;
    const language = /language-([\w+-]+)/.exec(code.className)?.[1] ?? "";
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
      void copyText(code.textContent ?? "").then(() => {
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
  const close = (event: Event) => {
    if (event.target !== overlay && !(event.target as HTMLElement).classList.contains("md-lightbox")) return;
    overlay.remove();
    onClose();
  };
  overlay.addEventListener("click", close);
  const key = (event: KeyboardEvent) => {
    if (event.key !== "Escape") return;
    overlay.remove();
    window.removeEventListener("keydown", key, true);
    onClose();
  };
  window.addEventListener("keydown", key, true);
  document.body.append(overlay);
  return () => {
    overlay.remove();
    window.removeEventListener("keydown", key, true);
  };
}

interface Live { dispose(): void }

function hydrate(root: HTMLElement, docId: number | null, dark: boolean, live: Live[]) {
  // Math placeholders left by restoreMath().
  for (const node of [...root.querySelectorAll<HTMLElement>("[data-math]")]) {
    const tex = decodeURIComponent(node.dataset.math!);
    const display = node.dataset.display === "1";
    void renderMath(tex, display).then(html => { node.innerHTML = html; });
  }

  for (const image of [...root.querySelectorAll<HTMLImageElement>("img")]) {
    const src = image.getAttribute("src") ?? "";
    if (src && !/^(data:|https?:)/i.test(src)) {
      image.loading = "lazy";
      const showMissing = () => {
        const missing = document.createElement("span");
        missing.className = "md-image-missing";
        missing.textContent = image.alt || src;
        image.replaceWith(missing);
      };
      if (docId === null) {
        showMissing();
        continue;
      }
      void ipc.readDocumentAsset(docId, src.replace(/^\.\//, "")).then(resolved => {
        image.src = resolved;
      }).catch(showMissing);
    }
    image.addEventListener("click", () => openLightbox(image.cloneNode(true) as HTMLImageElement, () => {}));
  }

  // Diagram / chart placeholders emitted by marked for fenced blocks.
  for (const node of [...root.querySelectorAll<HTMLElement>("[data-md-block]")]) {
    const lang = node.dataset.mdBlock!;
    const code = node.textContent ?? "";
    const holder = document.createElement("div");
    if (lang === "mermaid") {
      void renderMermaid(code, dark).then(svg => { holder.innerHTML = svg; });
      node.replaceWith(figureCard("mermaid", holder, code, expandButton(() => {
        const clone = holder.cloneNode(true) as HTMLElement;
        openLightbox(clone, () => {});
      })));
    } else {
      holder.className = "md-echarts";
      const handle: ChartHandle = mountChart(holder, lang as ChartLang, code, dark);
      live.push(handle);
      let zoomed: (() => void) | null = null;
      const zoom = expandButton(() => {
        if (zoomed) { zoomed(); zoomed = null; return; }
        const clone = document.createElement("div");
        clone.className = "md-echarts";
        const zoomHandle = mountChart(clone, lang as ChartLang, code, dark);
        zoomed = openLightbox(clone, () => { zoomHandle.dispose(); zoomed = null; });
      });
      node.replaceWith(figureCard(lang, holder, code, zoom));
    }
  }
}

/* ------------------------------------------------------------------ component */

export interface MarkdownReaderProps {
  body: string;
  docId: number | null;
  /** Scroll fraction (0..1) to restore when the reader opens. */
  scrollFraction?: number;
  exit(): void;
}

export function MarkdownReader({ body, docId, scrollFraction = 0, exit }: MarkdownReaderProps) {
  const host = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const [dark, setDark] = useState(() => document.documentElement.dataset.theme === "night");

  // Follow theme switches made in settings while the reader is open.
  useEffect(() => {
    const observer = new MutationObserver(() => setDark(document.documentElement.dataset.theme === "night"));
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const node = host.current;
    if (!node) return;
    const live: Live[] = [];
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
        placeholder.dataset.mdBlock = segment.lang!;
        placeholder.hidden = true;
        placeholder.textContent = segment.text;
        node.append(placeholder);
      }
    }
    hydrate(node, docId, dark, live);
    return () => { for (const item of live) item.dispose(); };
  }, [body, docId, dark]);

  useEffect(() => {
    const view = scroller.current;
    if (!view) return;
    view.scrollTop = readerScrollFractionTo(view, scrollFraction);
    // Only the initial placement matters; later scrolling belongs to the reader.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <div className="md-reader" ref={scroller}>
      <div className="md-reader-toolbar">
        <button type="button" className="md-reader-exit" onClick={exit}>
          <ArrowLeft />{t("返回编辑", "Back to editing")}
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
