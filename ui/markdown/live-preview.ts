/**
 * Obsidian / Typora style hybrid editing on top of CodeMirror 6.
 *
 * Block replacements belong to editor state; inline decorations follow the viewport.
 * A line the caret touches shows its raw Markdown source.
 */

import { ensureSyntaxTree, syntaxTree } from "@codemirror/language";
import { EditorState, Facet, StateField, type Extension, type Range } from "@codemirror/state";
import { Decoration, type DecorationSet, EditorView, ViewPlugin, WidgetType, type ViewUpdate } from "@codemirror/view";
import { t } from "../i18n";
import type { DocId } from "../ipc";
import { hydrateInline, imageSource, renderMarkdown } from "./preview";
import { highlightCode } from "./highlight";
import { mathSpans } from "./math";
import { ICONS, copyText, currentTheme, mountChart, renderMath, renderMermaid, watchTheme, type ChartLang } from "./renderers";

/* ------------------------------------------------------------------ helpers */

const assetDocument = Facet.define<DocId | null, DocId | null>({ combine: values => values[0] ?? null });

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

/**
 * Move the caret to a rendered block's source so it can be edited immediately.
 *
 * The offset is resolved at mousedown time through `view.posAtDOM(host)` instead of being
 * captured when the widget was constructed: a widget is reused across edits, so any offset
 * stored in the constructor goes stale the moment text above it changes.
 */
function enterSource(view: EditorView, host: HTMLElement) {
  return (event: Event) => {
    event.preventDefault();
    event.stopPropagation();
    let pos = -1;
    try {
      pos = view.posAtDOM(host);
    } catch {
      pos = -1;
    }
    if (pos >= 0) view.dispatch({ selection: { anchor: pos }, scrollIntoView: true });
    view.focus();
  };
}

/* ------------------------------------------------------------------ widgets */

class MathWidget extends WidgetType {
  constructor(readonly tex: string, readonly display: boolean) { super(); }
  eq(other: MathWidget) { return other.tex === this.tex && other.display === this.display; }
  toDOM(view: EditorView) {
    const host = document.createElement("span");
    host.className = this.display ? "md-widget md-math-block" : "md-widget-inline md-math-inline";
    host.addEventListener("mousedown", enterSource(view, host));
    void renderMath(this.tex, this.display).then(html => {
      if (!host.isConnected) return;
      host.innerHTML = html;
      view.requestMeasure();
    });
    return host;
  }
  ignoreEvent() { return false; }
}

class ImageWidget extends WidgetType {
  constructor(readonly src: string, readonly alt: string, readonly docId: DocId | null) { super(); }
  eq(other: ImageWidget) { return other.src === this.src && other.alt === this.alt && other.docId === this.docId; }
  toDOM(view: EditorView) {
    const host = document.createElement("span");
    host.className = "md-widget";
    host.addEventListener("mousedown", enterSource(view, host));
    const image = document.createElement("img");
    image.className = "md-image";
    image.alt = this.alt;
    image.loading = "lazy";
    const showMissing = () => {
      if (!host.isConnected) return;
      const missing = document.createElement("span");
      missing.className = "md-image-missing";
      missing.textContent = this.alt || this.src;
      host.replaceChildren(missing);
      view.requestMeasure();
    };
    image.addEventListener("load", () => view.requestMeasure(), { once: true });
    image.addEventListener("error", showMissing, { once: true });
    void imageSource(this.docId, this.src).then(resolved => {
      if (!host.isConnected) return;
      if (resolved) image.src = resolved;
      else showMissing();
    });
    host.append(image);
    return host;
  }
  ignoreEvent() { return false; }
}

class TaskWidget extends WidgetType {
  constructor(readonly checked: boolean) { super(); }
  eq(other: TaskWidget) { return other.checked === this.checked; }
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
      let from = -1;
      try {
        from = view.posAtDOM(box);
      } catch {
        from = -1;
      }
      if (from < 0 || from + 3 > view.state.doc.length) return;
      if (!/^\[[ xX]\]$/.test(view.state.doc.sliceString(from, from + 3))) return;
      view.dispatch({ changes: { from, to: from + 3, insert: this.checked ? "[ ]" : "[x]" } });
    });
    return box;
  }
  ignoreEvent() { return false; }
}

/** A fenced code block rendered as a ChatGPT style card. Click to edit the source. */
class CodeBlockWidget extends WidgetType {
  constructor(readonly code: string, readonly lang: string) { super(); }
  eq(other: CodeBlockWidget) { return other.code === this.code && other.lang === this.lang; }
  toDOM(view: EditorView) {
    const card = document.createElement("span");
    card.className = "md-widget md-codeblock";
    card.addEventListener("mousedown", enterSource(view, card));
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
      void copyText(this.code).then(copied => {
        if (!copied) return;
        copy.textContent = t("已复制", "Copied");
        window.setTimeout(() => { copy.textContent = t("复制", "Copy"); }, 1400);
      });
    });
    bar.append(label, copy);
    const pre = document.createElement("pre");
    const code = document.createElement("code");
    // Plain text first, so the very first frame is already complete and nothing flickers.
    code.textContent = this.code;
    pre.append(code);
    card.append(bar, pre);
    if (this.lang) {
      void highlightCode(this.code, this.lang).then(html => {
        if (!html || !code.isConnected) return;
        code.classList.add("hljs");
        code.innerHTML = html;
      });
    }
    return card;
  }
  ignoreEvent() { return false; }
}

class TableWidget extends WidgetType {
  /** Per-DOM disposal tracking: CodeMirror may call toDOM/destroy out of order and
   *  for several live elements at once, so a single shared flag would let one
   *  element's destroy() cancel another's hydration. */
  private readonly live = new WeakSet<HTMLElement>();
  constructor(readonly source: string, readonly docId: DocId | null) { super(); }
  eq(other: TableWidget) { return other.source === this.source && other.docId === this.docId; }
  toDOM(view: EditorView) {
    const table = document.createElement("div");
    table.className = "md-widget md-table-scroll";
    table.append(renderMarkdown(this.source));
    table.addEventListener("mousedown", enterSource(view, table));
    this.live.add(table);
    hydrateInline(table, this.docId, () => !this.live.has(table), () => view.requestMeasure());
    return table;
  }
  destroy(dom: HTMLElement) { this.live.delete(dom); }
  ignoreEvent() { return false; }
}

class ChartWidget extends WidgetType {
  /** Per-DOM disposal tracking: CodeMirror may call toDOM/destroy out of order and for several
   *  live elements at once, so a single shared field would let one element's destroy() cancel
   *  another's chart, or leak the theme listener, ResizeObserver and ECharts instance entirely. */
  private readonly cleanups = new WeakMap<HTMLElement, () => void>();
  constructor(readonly code: string, readonly lang: ChartLang | "mermaid") { super(); }
  eq(other: ChartWidget) { return other.code === this.code && other.lang === this.lang; }
  toDOM(view: EditorView) {
    const card = document.createElement("div");
    card.className = "md-widget md-chart-card";
    card.addEventListener("mousedown", enterSource(view, card));
    const bar = document.createElement("span");
    bar.className = "md-codeblock-bar";
    bar.textContent = this.lang;
    const body = document.createElement("div");
    body.className = this.lang === "mermaid" ? "md-mermaid-body" : "md-echarts-body";
    card.append(bar, body);
    if (this.lang === "mermaid") {
      let ticket = 0;
      const redraw = (theme: string) => {
        const current = ++ticket;
        void renderMermaid(this.code, theme).then(svg => {
          if (current !== ticket || !card.isConnected) return;
          body.innerHTML = svg;
          view.requestMeasure();
        });
      };
      redraw(currentTheme());
      const stop = watchTheme(redraw);
      this.cleanups.set(card, () => { ticket++; stop(); });
    } else {
      const handle = mountChart(body, this.lang, this.code, currentTheme(), () => view.requestMeasure());
      const stop = watchTheme(theme => handle.update(this.code, theme));
      this.cleanups.set(card, () => { stop(); handle.dispose(); });
    }
    return card;
  }
  destroy(dom: HTMLElement) { this.cleanups.get(dom)?.(); this.cleanups.delete(dom); }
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
  // Reuse CodeMirror's incremental syntax tree (with a small parse budget for offscreen blocks)
  // instead of copying the whole document into a string and re-parsing from scratch.
  const tree = ensureSyntaxTree(state, doc.length, 25) ?? syntaxTree(state);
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
      ranges.push(Decoration.replace({ widget: new MathWidget(tex, display), block }).range(start, finish));
    }
  };

  tree.iterate({
    enter(node) {
      switch (node.name) {
        case "FencedCode": {
          const first = doc.lineAt(node.from);
          const last = doc.lineAt(node.to);
          scanMath(first.from);
          cursor = last.to;
          const info = node.node.getChild("CodeInfo");
          const lang = info ? doc.sliceString(info.from, info.to).trim().split(/\s+/, 1)[0]!.toLowerCase() : "";
          const marks = node.node.getChildren("CodeMark");
          const end = marks.length > 1 ? last.from - 1 : node.to;
          const code = end > first.to ? doc.sliceString(first.to + 1, end) : "";
          const widget = lang === "mermaid" || lang === "echarts" || lang === "chart"
            ? new ChartWidget(code, lang)
            : new CodeBlockWidget(code, lang);
          blocks.push(Decoration.replace({ widget, block: true }).range(first.from, last.to));
          return false;
        }
        case "Table": {
          const first = doc.lineAt(node.from);
          const last = doc.lineAt(node.to);
          scanMath(first.from);
          cursor = last.to;
          const rows = [];
          for (let row = node.node.firstChild; row; row = row.nextSibling) {
            if (row.name === "TableHeader" || row.name === "TableDelimiter" || row.name === "TableRow") {
              rows.push(doc.sliceString(row.from, row.to));
            }
          }
          const widget = new TableWidget(rows.join("\n"), state.facet(assetDocument));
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
  scanMath(Math.min(doc.length, tree.length));
  return { tree, blocks, inlineMath: Decoration.set(inlineMath) };
}

const content = StateField.define({
  create: state => scanContent(state),
  update(value, transaction) {
    if (!transaction.docChanged
      && transaction.startState.facet(assetDocument) === transaction.state.facet(assetDocument)
      && syntaxTree(transaction.startState) === syntaxTree(transaction.state)) {
      return value;
    }
    return scanContent(transaction.state);
  },
});

/** The lines every selection range spans, as a comparable `first:last` fingerprint. */
function selectionFootprint(state: EditorState) {
  return state.selection.ranges
    .map(range => state.doc.lineAt(range.from).number + ":" + state.doc.lineAt(range.to).number)
    .join("|");
}

function buildBlockDecorations(state: EditorState): DecorationSet {
  const active = activeLineCheck(state);
  return Decoration.set(state.field(content).blocks.filter(({ from, to }) =>
    !active(state.doc.lineAt(from).number, state.doc.lineAt(to).number)));
}

const blockDecorations = StateField.define<DecorationSet>({
  create: buildBlockDecorations,
  update(value, transaction) {
    // The document, asset id, or incremental parse frontier moved: rebuild blocks.
    if (transaction.docChanged
      || transaction.startState.facet(assetDocument) !== transaction.state.facet(assetDocument)
      || syntaxTree(transaction.startState) !== syntaxTree(transaction.state)) {
      return buildBlockDecorations(transaction.state);
    }
    // Only the caret moved. The filtered set only depends on which lines the selection touches,
    // so a caret that stays inside the same lines cannot change the result — reuse the old set
    // instead of re-filtering and re-sorting every block on every arrow key.
    if (!transaction.selection) return value;
    return selectionFootprint(transaction.startState) === selectionFootprint(transaction.state)
      ? value
      : buildBlockDecorations(transaction.state);
  },
  provide: field => EditorView.decorations.from(field),
});

function buildInlineDecorations(view: EditorView, docId: DocId | null): DecorationSet {
  const { state } = view;
  const doc = state.doc;
  const active = activeLineCheck(state);
  const ranges: Range<Decoration>[] = [];
  const quoted = new Set<number>();
  const mathStarts = new Set<number>();
  const { tree, inlineMath } = state.field(content);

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
              widget: new TaskWidget(/\[[xX]\]/.test(doc.sliceString(node.from, node.to))),
            }).range(node.from, node.to));
            return false;
          }
          case "ListMark": {
            if (editable) ranges.push(listMark.range(node.from, node.to));
            return false;
          }
          case "HeaderMark": case "QuoteMark": {
            if (editable) {
              const end = doc.sliceString(node.to, node.to + 1) === " " ? node.to + 1 : node.to;
              ranges.push(hidden.range(node.from, end));
            }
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
              widget: new ImageWidget(match[2]!, match[1]!, docId),
            }).range(node.from, node.to));
            return false;
          }
          case "FencedCode": case "CodeBlock": case "Table":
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
    inlineMath.between(from, to, (start, end, decoration) => {
      if (mathStarts.has(start) || active(doc.lineAt(start).number, doc.lineAt(end).number)) return;
      mathStarts.add(start);
      ranges.push(decoration.range(start, end));
    });
  }

  return Decoration.set(ranges, true);
}

function livePreview(docId: DocId | null) {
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
 * The Live Preview half of the Markdown extension: the GFM syntax tree plus the widgets and
 * inline styling that make a `.md` tab read like Typora. The syntax support itself is mounted by
 * `markdown/index.ts`, which combines this with the shared muscle-memory keymap.
 */
export function liveEditorExtensions(docId: DocId | null): Extension {
  return [
    assetDocument.of(docId),
    content,
    blockDecorations,
    livePreview(docId),
  ];
}
