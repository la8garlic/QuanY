/**
 * Obsidian / Typora style hybrid editing on top of CodeMirror 6.
 *
 * Block replacements belong to editor state; inline decorations follow the viewport.
 * A line the caret touches shows its raw Markdown source.
 */

import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import { syntaxTree } from "@codemirror/language";
import { EditorState, StateField, type Extension, type Range } from "@codemirror/state";
import { Decoration, type DecorationSet, EditorView, ViewPlugin, WidgetType, type ViewUpdate } from "@codemirror/view";
import { t } from "../i18n";
import { ipc } from "../ipc";
import { mathSpans } from "./math";
import { ICONS, contentKey, mountChart, renderMath, renderMermaid, type ChartLang, type ChartHandle } from "./renderers";

/* ------------------------------------------------------------------ helpers */

function isDark() {
  return document.documentElement.dataset.theme === "night";
}

function escapeHtml(text: string) {
  return text.replace(/[&<>"']/g, ch => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[ch]!));
}

const hidden = Decoration.mark({ class: "md-mark-hidden" });
const strongMark = Decoration.mark({ class: "md-strong" });
const emMark = Decoration.mark({ class: "md-em" });
const strikeMark = Decoration.mark({ class: "md-strike" });
const codeMark = Decoration.mark({ class: "md-code" });
const linkMark = Decoration.mark({ class: "md-link" });
const listMark = Decoration.mark({ class: "md-list-mark" });
const urlMark = Decoration.mark({ class: "md-url-hidden" });

const lineClass = (name: string) => Decoration.line({ class: name });
const headingClasses = [1, 2, 3, 4, 5, 6].map(level => lineClass("md-heading md-h" + level));
const quoteClass = lineClass("md-quote");
const listClass = lineClass("md-list");
const hrClass = lineClass("md-hr");

/** `data:` and `http(s):` images render directly; anything else goes through the host IPC. */
function isDirectImage(src: string) {
  return /^(data:|https?:)/i.test(src);
}

function imageSource(docId: number | null, src: string) {
  if (isDirectImage(src) || docId === null) return Promise.resolve(src);
  return ipc.readDocumentAsset(docId, src.replace(/^\.\//, "")).catch(() => null);
}

/** Move the caret to a rendered block's source so it can be edited immediately. */
function enterSource(view: EditorView, from: number) {
  return (event: Event) => {
    event.preventDefault();
    event.stopPropagation();
    view.dispatch({ selection: { anchor: from }, scrollIntoView: true });
    view.focus();
  };
}

/* ------------------------------------------------------------------ widgets */

class MathWidget extends WidgetType {
  constructor(readonly tex: string, readonly display: boolean, readonly from: number) { super(); }
  eq(other: MathWidget) { return other.tex === this.tex && other.display === this.display && other.from === this.from; }
  toDOM(view: EditorView) {
    const host = document.createElement("span");
    host.className = this.display ? "md-widget md-math-block" : "md-widget-inline md-math-inline";
    host.addEventListener("mousedown", enterSource(view, this.from));
    void renderMath(this.tex, this.display).then(html => { host.innerHTML = html; });
    return host;
  }
  ignoreEvent() { return false; }
}

class ImageWidget extends WidgetType {
  constructor(readonly src: string, readonly alt: string, readonly docId: number | null, readonly from: number) { super(); }
  eq(other: ImageWidget) { return other.src === this.src && other.alt === this.alt && other.from === this.from; }
  toDOM(view: EditorView) {
    const host = document.createElement("span");
    host.className = "md-widget";
    host.addEventListener("mousedown", enterSource(view, this.from));
    const image = document.createElement("img");
    image.className = "md-image";
    image.alt = this.alt;
    image.loading = "lazy";
    void imageSource(this.docId, this.src).then(resolved => {
      if (resolved) image.src = resolved;
      else {
        const missing = document.createElement("span");
        missing.className = "md-image-missing";
        missing.textContent = this.alt || this.src;
        host.replaceChildren(missing);
      }
    });
    host.append(image);
    return host;
  }
  ignoreEvent() { return false; }
}

class TaskWidget extends WidgetType {
  constructor(readonly checked: boolean, readonly from: number, readonly to: number) { super(); }
  eq(other: TaskWidget) { return other.checked === this.checked && other.from === this.from && other.to === this.to; }
  toDOM(view: EditorView) {
    const box = document.createElement("span");
    box.className = "md-task" + (this.checked ? " checked" : "");
    box.setAttribute("role", "checkbox");
    box.setAttribute("aria-checked", String(this.checked));
    if (this.checked) {
      box.innerHTML = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"><path d="${ICONS.check}"/></svg>`;
    }
    box.addEventListener("mousedown", event => {
      event.preventDefault();
      event.stopPropagation();
      if (view.state.readOnly) return;
      view.dispatch({ changes: { from: this.from, to: this.to, insert: this.checked ? "[ ]" : "[x]" } });
    });
    return box;
  }
  ignoreEvent() { return false; }
}

/** A fenced code block rendered as a ChatGPT style card. Click to edit the source. */
class CodeBlockWidget extends WidgetType {
  constructor(readonly code: string, readonly lang: string, readonly from: number) { super(); }
  eq(other: CodeBlockWidget) { return other.code === this.code && other.lang === this.lang && other.from === this.from; }
  toDOM(view: EditorView) {
    const card = document.createElement("span");
    card.className = "md-widget md-codeblock";
    card.addEventListener("mousedown", enterSource(view, this.from));
    const bar = document.createElement("span");
    bar.className = "md-codeblock-bar";
    const label = document.createElement("span");
    label.textContent = this.lang || "text";
    const copy = document.createElement("button");
    copy.type = "button";
    copy.className = "md-copy";
    copy.textContent = t("复制", "Copy");
    copy.addEventListener("mousedown", event => event.stopPropagation());
    copy.addEventListener("click", event => {
      event.preventDefault();
      event.stopPropagation();
      void navigator.clipboard?.writeText(this.code);
    });
    bar.append(label, copy);
    const pre = document.createElement("pre");
    const code = document.createElement("code");
    code.innerHTML = escapeHtml(this.code);
    pre.append(code);
    card.append(bar, pre);
    return card;
  }
  ignoreEvent() { return false; }
}

/**
 * Mermaid / ECharts block. Both renderers cache by content hash, so unrelated edits
 * elsewhere in the document never cause a redraw.
 */
class ChartWidget extends WidgetType {
  private handle: ChartHandle | null = null;
  constructor(readonly code: string, readonly lang: ChartLang | "mermaid", readonly from: number) { super(); }
  eq(other: ChartWidget) { return other.code === this.code && other.lang === this.lang && other.from === this.from; }
  toDOM(view: EditorView) {
    const card = document.createElement("span");
    card.className = "md-widget md-chart-card";
    card.addEventListener("mousedown", enterSource(view, this.from));
    const bar = document.createElement("span");
    bar.className = "md-codeblock-bar";
    const label = document.createElement("span");
    label.textContent = this.lang;
    bar.append(label);
    const body = document.createElement("span");
    body.className = "md-chart-body";
    body.style.display = "block";
    card.append(bar, body);
    if (this.lang === "mermaid") {
      const key = contentKey(this.code);
      void renderMermaid(this.code, isDark()).then(svg => {
        if (card.isConnected && card.dataset.key !== key) {
          card.dataset.key = key;
          body.innerHTML = svg;
        }
      });
    } else {
      this.handle = mountChart(body, this.lang, this.code, isDark());
    }
    return card;
  }
  /** CodeMirror calls this when the widget leaves the document, so the chart cannot leak. */
  destroy() {
    this.handle?.dispose();
    this.handle = null;
  }
  ignoreEvent() { return false; }
}

/* ------------------------------------------------------------------ decoration builder */

const MARK_NODES = new Set([
  "EmphasisMark", "StrongEmphasisMark", "CodeMark", "StrikethroughMark",
  "HeaderMark", "LinkMark", "ImageMark",
]);

function activeLineCheck(state: EditorState) {
  const lines = state.selection.ranges.map(range => ({
    first: state.doc.lineAt(range.from).number,
    last: state.doc.lineAt(range.to).number,
  }));
  return (first: number, last = first) => lines.some(range => first <= range.last && last >= range.first);
}

function scanContent(state: EditorState) {
  const { doc } = state;
  const blocks: Range<Decoration>[] = [];
  const inlineMath: Range<Decoration>[] = [];
  let cursor = 0;
  const scanMath = (end: number) => {
    if (cursor >= end) return;
    for (const { from, to, tex, display } of mathSpans(doc.sliceString(cursor, end))) {
      if (!tex) continue;
      const start = cursor + from;
      const finish = cursor + to;
      const first = doc.lineAt(start);
      const last = doc.lineAt(finish);
      const block = first.number !== last.number || (display && start === first.from && finish === last.to);
      const ranges = block ? blocks : inlineMath;
      ranges.push(Decoration.replace({ widget: new MathWidget(tex, display, start), block }).range(start, finish));
    }
  };

  syntaxTree(state).iterate({
    enter(node) {
      switch (node.name) {
        case "FencedCode": {
          const first = doc.lineAt(node.from);
          const last = doc.lineAt(node.to);
          scanMath(first.from);
          cursor = last.to;
          const info = node.node.getChild("CodeInfo");
          const lang = info ? doc.sliceString(info.from, info.to).trim().toLowerCase() : "";
          const marks = node.node.getChildren("CodeMark");
          const end = marks.length > 1 ? last.from - 1 : node.to;
          const code = end > first.to ? doc.sliceString(first.to + 1, end) : "";
          const widget = lang === "mermaid" || lang === "echarts" || lang === "chart"
            ? new ChartWidget(code, lang, node.from)
            : new CodeBlockWidget(code, lang, node.from);
          blocks.push(Decoration.replace({ widget, block: true }).range(first.from, last.to));
          return false;
        }
        case "CodeBlock": case "InlineCode": case "Image":
          scanMath(node.from);
          cursor = Math.max(cursor, node.to);
          return false;
        default:
          return true;
      }
    },
  });
  scanMath(doc.length);
  return { blocks, inlineMath: Decoration.set(inlineMath) };
}

const content = StateField.define({
  create: scanContent,
  update(value, transaction) {
    return transaction.docChanged || syntaxTree(transaction.startState) !== syntaxTree(transaction.state)
      ? scanContent(transaction.state) : value;
  },
});

function buildBlockDecorations(state: EditorState): DecorationSet {
  const active = activeLineCheck(state);
  return Decoration.set(state.field(content).blocks.filter(({ from, to }) =>
    !active(state.doc.lineAt(from).number, state.doc.lineAt(to).number)));
}

const blockDecorations = StateField.define<DecorationSet>({
  create: buildBlockDecorations,
  update(value, transaction) {
    return transaction.docChanged || transaction.selection
      || syntaxTree(transaction.startState) !== syntaxTree(transaction.state)
      ? buildBlockDecorations(transaction.state) : value;
  },
  provide: field => EditorView.decorations.from(field),
});

function buildInlineDecorations(view: EditorView, docId: number | null): DecorationSet {
  const { state } = view;
  const doc = state.doc;
  const active = activeLineCheck(state);
  const ranges: Range<Decoration>[] = [];
  const quoted = new Set<number>();
  const mathStarts = new Set<number>();
  const tree = syntaxTree(state);

  for (const { from, to } of view.visibleRanges) {
    const firstVisible = doc.lineAt(from).number;
    const lastVisible = doc.lineAt(to).number;
    const mark = (decoration: Decoration, start: number, end: number) => {
      const first = Math.max(firstVisible, doc.lineAt(start).number);
      const last = Math.min(lastVisible, doc.lineAt(end).number);
      for (let number = first; number <= last; number++) {
        if (active(number)) continue;
        const line = doc.line(number);
        const startOnLine = Math.max(start, line.from);
        const endOnLine = Math.min(end, line.to);
        if (startOnLine < endOnLine) ranges.push(decoration.range(startOnLine, endOnLine));
      }
    };
    tree.iterate({
      from, to,
      enter(node) {
        const name = node.name;
        const line = doc.lineAt(node.from).number;
        const editable = !active(line);

        switch (name) {
          case "ATXHeading1": case "ATXHeading2": case "ATXHeading3":
          case "ATXHeading4": case "ATXHeading5": case "ATXHeading6": {
            if (!editable) return false;
            ranges.push(headingClasses[Number(name.slice(-1)) - 1]!.range(node.from));
            return true;
          }
          case "Blockquote": {
            const last = Math.min(lastVisible, doc.lineAt(node.to).number);
            for (let number = Math.max(firstVisible, line); number <= last; number++) {
              if (active(number) || quoted.has(number)) continue;
              quoted.add(number);
              ranges.push(quoteClass.range(doc.line(number).from));
            }
            return true;
          }
          case "HorizontalRule": {
            if (!editable) return false;
            ranges.push(hrClass.range(node.from));
            ranges.push(hidden.range(node.from, node.to));
            return false;
          }
          case "ListItem": {
            if (editable) ranges.push(listClass.range(node.from));
            return true;
          }
          case "TaskMarker": {
            if (!editable) return false;
            ranges.push(Decoration.replace({
              widget: new TaskWidget(/\[[xX]\]/.test(doc.sliceString(node.from, node.to)), node.from, node.to),
            }).range(node.from, node.to));
            return false;
          }
          case "ListMark": {
            if (editable) ranges.push(listMark.range(node.from, node.to));
            return false;
          }
          case "QuoteMark": {
            if (editable) ranges.push(hidden.range(node.from, node.to));
            return false;
          }
          case "StrongEmphasis": {
            mark(strongMark, node.from, node.to);
            return true;
          }
          case "Emphasis": {
            mark(emMark, node.from, node.to);
            return true;
          }
          case "Strikethrough": {
            mark(strikeMark, node.from, node.to);
            return true;
          }
          case "InlineCode": {
            mark(codeMark, node.from, node.to);
            return true;
          }
          case "Link": {
            mark(linkMark, node.from, node.to);
            return true;
          }
          case "URL": {
            mark(urlMark, node.from, node.to);
            return false;
          }
          case "Image": {
            if (!editable || line !== doc.lineAt(node.to).number) return false;
            const match = /^!\[([^\]]*)\]\(\s*([^)\s]+)(?:\s+"[^"]*")?\s*\)$/
              .exec(doc.sliceString(node.from, node.to));
            if (!match) return true;
            ranges.push(Decoration.replace({
              widget: new ImageWidget(match[2]!, match[1]!, docId, node.from),
            }).range(node.from, node.to));
            return false;
          }
          case "FencedCode": case "CodeBlock":
            return false;
          default:
            if (MARK_NODES.has(name)) {
              mark(hidden, node.from, node.to);
              return false;
            }
            return true;
        }
      },
    });
    state.field(content).inlineMath.between(from, to, (start, end, decoration) => {
      if (mathStarts.has(start) || active(doc.lineAt(start).number, doc.lineAt(end).number)) return;
      mathStarts.add(start);
      ranges.push(decoration.range(start, end));
    });
  }

  return Decoration.set(ranges, true);
}

function livePreview(docId: number | null) {
  return ViewPlugin.fromClass(class {
    decorations: DecorationSet;
    constructor(view: EditorView) { this.decorations = buildInlineDecorations(view, docId); }
    update(update: ViewUpdate) {
      if (update.docChanged || update.selectionSet || update.viewportChanged
        || syntaxTree(update.startState) !== syntaxTree(update.state)) {
        this.decorations = buildInlineDecorations(update.view, docId);
      }
    }
  }, { decorations: plugin => plugin.decorations });
}

/* ------------------------------------------------------------------ public API */

/**
 * The full Markdown editing extension: the GFM syntax tree plus live preview decorations.
 * KaTeX, Mermaid and ECharts stay behind dynamic import() inside ./renderers.
 */
export function markdownExtension(docId: number | null): Extension {
  return [
    markdown({ base: markdownLanguage, addKeymap: false, completeHTMLTags: false, pasteURLAsLink: false }),
    EditorState.tabSize.of(4),
    content,
    blockDecorations,
    livePreview(docId),
  ];
}
