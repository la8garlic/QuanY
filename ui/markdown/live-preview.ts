/**
 * Unified click-to-source Live Preview on top of CodeMirror 6.
 *
 * Every Markdown construct follows the same mental model:
 *   - While unfocused (or while a multi-line drag sweeps across the page), headings, inline
 *     emphasis, links, code blocks, tables, charts, images and math render cleanly with syntax
 *     hidden via `Decoration.replace({})` or block widgets.
 *   - Clicking into a construct reveals its Markdown source cleanly (code blocks, tables, charts
 *     and display math unfold to pure plain text with the caret landing on the exact clicked
 *     line/column; headings and inline tokens reveal dimmed markers while keeping typography
 *     steady so lines never collapse vertically or jitter).
 *   - Every block widget uses a zero-margin outer shell with padding so CodeMirror's `heightMap`
 *     stays 100% pixel-exact across the entire document.
 */

import { ensureSyntaxTree, syntaxTree } from "@codemirror/language";
import type { SyntaxNode, Tree } from "@lezer/common";
import { EditorState, Facet, StateEffect, StateField, Transaction, type Extension, type Range, type Text } from "@codemirror/state";
import { Decoration, type DecorationSet, EditorView, ViewPlugin, WidgetType, type ViewUpdate } from "@codemirror/view";
import { t } from "../i18n";
import type { DocId } from "../ipc";
import { remoteSync } from "../writing";
import { imageSource } from "./image-source";
import { highlightCode } from "./highlight";
import {
  blockRevealFootprint, isNonEmptyAtxHeading, shouldRevealBlock, shouldRevealInlineNode,
  shouldRevealLineSyntax, type LineRange, type SelectionSpan,
} from "./live-preview-rules";
import { mathSpans } from "./math";
import { highlightRanges, parseFrontmatter, type FrontmatterEntry } from "./syntax-extras";
import { ICONS, copyText, currentTheme, mountChart, renderMath, renderMermaid, watchTheme, type ChartLang } from "./renderers";

/* ------------------------------------------------------------------ helpers */

const assetDocument = Facet.define<DocId | null, DocId | null>({ combine: values => values[0] ?? null });
/** Signals `livePreview` to reconcile syntax visibility once a pointer gesture ends. */
const refreshLivePreview = StateEffect.define<null>();

const replaceHidden = Decoration.replace({});
const activeMark = Decoration.mark({ class: "md-mark-active" });
const strongMark = Decoration.mark({ class: "md-strong" });
const emMark = Decoration.mark({ class: "md-em" });
const strikeMark = Decoration.mark({ class: "md-strike" });
const codeMark = Decoration.mark({ class: "md-code" });
const linkMark = Decoration.mark({ class: "md-link" });
const listMark = Decoration.mark({ class: "md-list-mark" });
const highlightMark = Decoration.mark({ class: "md-highlight" });

const lineClass = (name: string) => Decoration.line({ class: name });
const headingClasses = [1, 2, 3, 4, 5, 6].map(level => lineClass("md-heading md-h" + level));
const quoteClass = lineClass("md-quote");
const listClass = lineClass("md-list");
const hrClass = lineClass("md-hr");

interface SourceLanding {
  readonly lineOffset: number;
  readonly colOffset?: number;
}

/**
 * Unfold a rendered block widget to pure Markdown source and place the caret right where the user
 * clicked (exact line and column when available, instead of always dumping it on line 1).
 */
function enterSource(view: EditorView, host: HTMLElement, resolveLanding?: (event: MouseEvent) => SourceLanding) {
  return (event: MouseEvent) => {
    if (event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    let pos = -1;
    try {
      pos = view.posAtDOM(host);
    } catch {
      pos = -1;
    }
    if (pos >= 0) {
      const landing = resolveLanding ? resolveLanding(event) : { lineOffset: 0, colOffset: 0 };
      const doc = view.state.doc;
      const startLine = doc.lineAt(pos).number;
      const targetLine = doc.line(Math.min(doc.lines, Math.max(1, startLine + landing.lineOffset)));
      const col = Math.max(0, Math.min(targetLine.length, landing.colOffset ?? 0));
      pos = targetLine.from + col;
      view.dispatch({ selection: { anchor: pos }, scrollIntoView: true });
    }
    view.focus();
  };
}

/** Wide CJK / full-width glyphs occupy roughly twice a monospace ASCII character width. */
const WIDE_CHAR = /[\u2E80-\u9FFF\uF900-\uFAFF\uFF00-\uFFEF]/;

function codeLandingForEvent(pre: HTMLElement, code: string, event: MouseEvent): SourceLanding {
  const preRect = pre.getBoundingClientRect();
  const style = getComputedStyle(pre);
  const padTop = parseFloat(style.paddingTop) || 0;
  const padLeft = parseFloat(style.paddingLeft) || 0;
  const fontSize = parseFloat(style.fontSize) || 14;
  const lineHeight = parseFloat(style.lineHeight) || fontSize * 1.6;
  const lines = code.split("\n");
  const rawLine = Math.floor((event.clientY - preRect.top - padTop + pre.scrollTop) / lineHeight);
  const lineIndex = Math.max(0, Math.min(lines.length - 1, rawLine));
  const charWidth = fontSize * 0.6;
  const xInLine = Math.max(0, event.clientX - preRect.left - padLeft + pre.scrollLeft);
  const lineText = lines[lineIndex] ?? "";
  let width = 0;
  let col = 0;
  for (const ch of lineText) {
    const advance = WIDE_CHAR.test(ch) ? charWidth * 1.9 : charWidth;
    if (width + advance * 0.5 >= xInLine) break;
    width += advance;
    col += ch.length;
  }
  // +1 skips the opening ```lang fence line so the caret lands directly on the clicked code line.
  return { lineOffset: lineIndex + 1, colOffset: col };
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

/**
 * Rendered fenced code block card; clicking any line unfolds the block to pure plain text with
 * the caret placed right on the clicked line and column, matching the Mermaid diagram workflow.
 */
class CodeBlockWidget extends WidgetType {
  constructor(readonly code: string, readonly lang: string) { super(); }
  eq(other: CodeBlockWidget) { return other.code === this.code && other.lang === this.lang; }
  toDOM(view: EditorView) {
    // Outer shell uses padding (never vertical margin) so CodeMirror's heightMap stays exact.
    const shell = document.createElement("div");
    shell.className = "md-widget md-widget-block";
    const card = document.createElement("div");
    card.className = "md-codeblock";
    shell.append(card);

    const bar = document.createElement("div");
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
        window.setTimeout(() => { if (copy.isConnected) copy.textContent = t("复制", "Copy"); }, 1400);
      });
    });
    bar.append(label, copy);

    const pre = document.createElement("pre");
    const codeEl = document.createElement("code");
    codeEl.textContent = this.code;
    pre.append(codeEl);
    card.append(bar, pre);

    shell.addEventListener("mousedown", enterSource(view, shell, event => {
      if ((event.target as Element | null)?.closest(".md-codeblock-bar")) return { lineOffset: 0, colOffset: 0 };
      if (!this.code) return { lineOffset: 0, colOffset: 0 };
      return codeLandingForEvent(pre, this.code, event);
    }));

    if (this.lang) {
      void highlightCode(this.code, this.lang).then(html => {
        if (!html || !codeEl.isConnected) return;
        codeEl.classList.add("hljs");
        codeEl.innerHTML = html;
      });
    }
    return shell;
  }
  ignoreEvent() { return false; }
}

class TableWidget extends WidgetType {
  private readonly live = new WeakSet<HTMLElement>();
  constructor(readonly source: string, readonly docId: DocId | null) { super(); }
  eq(other: TableWidget) { return other.source === this.source && other.docId === this.docId; }
  toDOM(view: EditorView) {
    const shell = document.createElement("div");
    shell.className = "md-widget md-widget-block";
    const table = document.createElement("div");
    table.className = "md-table-scroll";
    shell.append(table);
    shell.addEventListener("mousedown", enterSource(view, shell, event => {
      const row = (event.target as Element | null)?.closest("tr");
      if (!row) return { lineOffset: 0, colOffset: 0 };
      const rows = [...table.querySelectorAll("tr")];
      const index = rows.indexOf(row);
      return { lineOffset: index <= 0 ? 0 : index + 1, colOffset: 0 };
    }));
    this.live.add(shell);
    void import("./preview").then(({ hydrateInline, renderMarkdown }) => {
      if (!this.live.has(shell)) return;
      table.replaceChildren(renderMarkdown(this.source));
      hydrateInline(table, this.docId, () => !this.live.has(shell), () => view.requestMeasure());
    });
    return shell;
  }
  destroy(dom: HTMLElement) { this.live.delete(dom); }
  ignoreEvent() { return false; }
}

class ChartWidget extends WidgetType {
  private readonly cleanups = new WeakMap<HTMLElement, () => void>();
  constructor(readonly code: string, readonly lang: ChartLang | "mermaid") { super(); }
  eq(other: ChartWidget) { return other.code === this.code && other.lang === this.lang; }
  toDOM(view: EditorView) {
    const shell = document.createElement("div");
    shell.className = "md-widget md-widget-block";
    const card = document.createElement("div");
    card.className = "md-chart-card";
    shell.append(card);
    shell.addEventListener("mousedown", enterSource(view, shell));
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
      this.cleanups.set(shell, () => { ticket++; stop(); });
    } else {
      const handle = mountChart(body, this.lang, this.code, currentTheme(), () => view.requestMeasure());
      const stop = watchTheme(theme => handle.update(this.code, theme));
      this.cleanups.set(shell, () => { stop(); handle.dispose(); });
    }
    return shell;
  }
  destroy(dom: HTMLElement) { this.cleanups.get(dom)?.(); this.cleanups.delete(dom); }
  ignoreEvent() { return false; }
}

/**
 * The collapsed YAML frontmatter bar.
 *
 * A block widget, so the whole `---` … `---` range folds into one thin metadata strip while the
 * caret is elsewhere; clicking it unfolds the raw YAML for editing.
 */
class FrontmatterWidget extends WidgetType {
  constructor(readonly entries: readonly FrontmatterEntry[], readonly raw: string) { super(); }
  eq(other: FrontmatterWidget) { return other.raw === this.raw; }
  toDOM(view: EditorView) {
    const shell = document.createElement("div");
    shell.className = "md-widget md-widget-block md-frontmatter-live";
    const bar = document.createElement("div");
    bar.className = "md-frontmatter-live-bar";
    const label = document.createElement("span");
    label.className = "md-frontmatter-live-title";
    const find = (key: string) => this.entries.find(entry => entry.key.toLowerCase() === key)?.value;
    const parts = [find("title"), find("date")].filter((value): value is string => Boolean(value));
    label.textContent = parts.length
      ? parts.join(" · ")
      : t(this.entries.length + " 项元数据", this.entries.length + " metadata fields");
    const hint = document.createElement("span");
    hint.className = "md-frontmatter-live-hint";
    hint.textContent = t("点击展开", "Click to edit");
    bar.append(label, hint);
    shell.append(bar);
    shell.addEventListener("mousedown", enterSource(view, shell));
    return shell;
  }
  ignoreEvent() { return false; }
}

/* ------------------------------------------------------------------ content scan */

const DELIMITED_CONTAINERS = new Set(["StrongEmphasis", "Emphasis", "Strikethrough", "InlineCode"]);
const DELIMITED_MARKS = new Set(["EmphasisMark", "StrongEmphasisMark", "StrikethroughMark", "CodeMark"]);

/** True inside a construct that owns its own rendering: fenced/indented code and tables. */
function insideLiteral(state: EditorState, pos: number) {
  for (let node: SyntaxNode | null = syntaxTree(state).resolveInner(pos, 1); node; node = node.parent) {
    if (node.name === "FencedCode" || node.name === "CodeBlock" || node.name === "Table") return true;
  }
  return false;
}

interface FrontmatterRange {
  readonly from: number;
  readonly to: number;
  readonly lastLine: number;
  readonly entries: readonly FrontmatterEntry[];
  readonly raw: string;
}

/**
 * The document's frontmatter, when line 1 is exactly `---` and a later line closes it.
 *
 * Only the first two lines and the delimiter scan are read, so a long document pays nothing for
 * the common case of having no frontmatter at all.
 */
function frontmatterRange(doc: Text): FrontmatterRange | null {
  const first = doc.line(1);
  if (!/^---[ \t]*$/.test(first.text)) return null;
  for (let number = 2; number <= Math.min(doc.lines, 201); number++) {
    const line = doc.line(number);
    if (!/^(?:---|\.\.\.)[ \t]*$/.test(line.text)) continue;
    const raw = doc.sliceString(first.from, line.to);
    const parsed = parseFrontmatter(raw);
    return { from: first.from, to: line.to, lastLine: number, entries: parsed?.entries ?? [], raw };
  }
  return null;
}

function selectionSpans(state: EditorState): SelectionSpan[] {
  return state.selection.ranges.map(range => ({
    from: range.from,
    to: range.to,
    head: range.head,
    empty: range.empty,
  }));
}

function selectionLineRanges(state: EditorState): LineRange[] {
  return state.selection.ranges.map(range => ({
    first: state.doc.lineAt(range.from).number,
    last: state.doc.lineAt(range.to).number,
    empty: range.empty,
  }));
}

function outerMarks(node: SyntaxNode): { open: SyntaxNode; close: SyntaxNode } | null {
  const open = node.firstChild;
  const close = node.lastChild;
  if (!open || !close || open === close) return null;
  if (!DELIMITED_MARKS.has(open.name) || open.name !== close.name) return null;
  return { open, close };
}

/**
 * Opening `[` and closing `]` marks of a real inline Markdown link (`[label](url)`).
 *
 * Bare bracketed text like `[TODO]`, `[1]` or `[x]` is also parsed by Lezer as a shortcut `Link`
 * node even when no reference definition exists; requiring an explicit inline `(…)` destination
 * guarantees plain bracket notes are never stripped of their brackets or styled as hyperlinks.
 */
function linkBrackets(doc: Text, node: SyntaxNode): { open: SyntaxNode; close: SyntaxNode } | null {
  const marks = node.getChildren("LinkMark");
  if (marks.length < 4) return null;
  const open = marks[0]!;
  const close = marks[1]!;
  const parenOpen = marks[2]!;
  const parenClose = marks[marks.length - 1]!;
  if (doc.sliceString(open.from, open.to) !== "[" || doc.sliceString(close.from, close.to) !== "]") return null;
  if (doc.sliceString(parenOpen.from, parenOpen.to) !== "(" || doc.sliceString(parenClose.from, parenClose.to) !== ")") return null;
  return { open, close };
}

/**
 * Emit a zero-width replace only when `start..end` stays on one line: CodeMirror forbids
 * multi-line replace decorations inside a `ViewPlugin`.
 */
function hideSingleLine(doc: Text, ranges: Range<Decoration>[], start: number, end: number) {
  if (start >= end) return;
  if (doc.lineAt(start).number === doc.lineAt(end).number) {
    ranges.push(replaceHidden.range(start, end));
  } else {
    ranges.push(activeMark.range(start, end));
  }
}

function overlapsAny(ranges: readonly { from: number; to: number }[], from: number, to: number): boolean {
  return ranges.some(range => from < range.to && to > range.from);
}

function scanContent(state: EditorState) {
  const { doc } = state;
  // Reuse CodeMirror's incremental syntax tree (with a small parse budget for offscreen blocks)
  // instead of copying the whole document into a string and re-parsing from scratch.
  const tree = ensureSyntaxTree(state, doc.length, 25) ?? syntaxTree(state);
  const blocks: Range<Decoration>[] = [];
  const inlineMath: Range<Decoration>[] = [];
  const displayMath: { from: number; to: number }[] = [];
  const frontmatter = frontmatterRange(doc);
  if (frontmatter) {
    blocks.push(Decoration.replace({
      widget: new FrontmatterWidget(frontmatter.entries, frontmatter.raw),
      block: true,
    }).range(frontmatter.from, frontmatter.to));
  }
  let cursor = frontmatter ? frontmatter.to : 0;
  const scanMath = (end: number) => {
    if (cursor >= end) return;
    let opening = -1;
    let position = cursor;
    while (position < end) {
      const line = doc.lineAt(position);
      const from = Math.max(position, line.from);
      const to = Math.min(end, line.to);
      const text = doc.sliceString(from, to);
      let search = 0;
      while ((search = text.indexOf("$$", search)) >= 0) {
        let slashes = 0;
        for (let back = search - 1; back >= 0 && text[back] === "\\"; back--) slashes++;
        search += 2;
        if (slashes % 2) continue;
        const delimiter = from + search - 2;
        if (opening < 0) {
          opening = delimiter;
          continue;
        }
        const candidate = doc.sliceString(opening, delimiter + 2);
        const math = [...mathSpans(candidate)].find(span => span.display);
        if (!math?.tex) {
          opening = -1;
          continue;
        }
        const start = opening + math.from;
        const finish = opening + math.to;
        const first = doc.lineAt(start);
        const last = doc.lineAt(finish);
        const block = first.number !== last.number || (start === first.from && finish === last.to);
        if (block) {
          displayMath.push({ from: start, to: finish });
          blocks.push(Decoration.replace({ widget: new MathWidget(math.tex, true), block: true }).range(start, finish));
        }
        opening = -1;
      }
      position = line.to + 1;
    }
  };

  tree.iterate({
    from: cursor,
    enter(node) {
      switch (node.name) {
        case "FencedCode": {
          const first = doc.lineAt(node.from);
          const last = doc.lineAt(node.to);
          const marks = node.node.getChildren("CodeMark");
          // An unclosed fence (missing closing ``` / ~~~) is incomplete Markdown and must stay
          // plain text instead of swallowing the rest of the document into a rendered code card.
          // Fences nested inside a blockquote also stay as quoted lines so `> ` prefixes are not
          // baked into the highlighted or copied code.
          if (marks.length < 2 || node.node.parent?.name === "Blockquote") {
            scanMath(first.from);
            cursor = last.to;
            return false;
          }
          scanMath(first.from);
          cursor = last.to;
          const info = node.node.getChild("CodeInfo");
          const lang = info ? doc.sliceString(info.from, info.to).trim().split(/\s+/, 1)[0]!.toLowerCase() : "";
          const end = last.from - 1;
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
  return { tree, blocks, inlineMath: Decoration.set(inlineMath), displayMath, frontmatter };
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

function buildBlockDecorations(state: EditorState): DecorationSet {
  const lineRanges = selectionLineRanges(state);
  return Decoration.set(state.field(content).blocks.filter(({ from, to }) =>
    !shouldRevealBlock(lineRanges, state.doc.lineAt(from).number, state.doc.lineAt(to).number)));
}

function blockFootprint(state: EditorState) {
  const blocks = state.field(content).blocks.map(({ from, to }) => ({
    first: state.doc.lineAt(from).number,
    last: state.doc.lineAt(to).number,
  }));
  return blockRevealFootprint(selectionLineRanges(state), blocks);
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
    if (!transaction.selection) return value;
    return blockFootprint(transaction.startState)
      === blockFootprint(transaction.state)
      ? value
      : buildBlockDecorations(transaction.state);
  },
  provide: field => EditorView.decorations.from(field),
});

/* ------------------------------------------------------------------ reveal signature */

/**
 * Signature of ONLY the syntax nodes actually revealed for the current selection. Moving within
 * the same heading, plain prose, or an unfolded code block keeps the signature unchanged so clicks
 * and drags never trigger pointless DOM rebuilds.
 */
function activeRevealSignature(
  state: EditorState,
  tree: Tree,
  inlineMath: DecorationSet,
  displayMath: readonly { from: number; to: number }[],
  pointerSelecting: boolean,
): string {
  if (pointerSelecting || state.selection.ranges.length !== 1) return "none";
  const main = state.selection.main;
  const doc = state.doc;
  const firstLine = doc.lineAt(main.from);
  const lastLine = doc.lineAt(main.to);
  if (firstLine.number !== lastLine.number) return "none";
  const fm = state.field(content).frontmatter;
  if (fm && firstLine.number <= fm.lastLine) return "none";

  const spans = selectionSpans(state);
  const revealed: string[] = [];
  const skipHighlight: { from: number; to: number }[] = [];
  const seen = new Set<string>();
  const add = (tag: string) => {
    if (seen.has(tag)) return;
    seen.add(tag);
    revealed.push(tag);
  };

  tree.iterate({
    from: firstLine.from,
    to: firstLine.to,
    enter(node) {
      const name = node.name;
      if (name === "FencedCode" || name === "CodeBlock" || name === "Table") {
        skipHighlight.push({ from: node.from, to: node.to });
        return false;
      }
      if (name === "HeaderMark") {
        if (!node.node.parent?.name.startsWith("ATXHeading")) return false;
        if (!isNonEmptyAtxHeading(firstLine.text)) return false;
        if (shouldRevealLineSyntax(spans, firstLine.from, firstLine.to, false)) {
          add(`ln:${name}:${node.from}:${node.to}`);
        }
        return false;
      }
      if (name === "QuoteMark" || name === "HorizontalRule") {
        if (shouldRevealLineSyntax(spans, firstLine.from, firstLine.to, false)) {
          add(`ln:${name}:${node.from}:${node.to}`);
        }
        return false;
      }
      if (name === "Link") {
        skipHighlight.push({ from: node.from, to: node.to });
        if (!linkBrackets(doc, node.node)) return true;
        const startLine = doc.lineAt(node.from);
        const endLine = doc.lineAt(node.to);
        if (shouldRevealInlineNode(spans, node.from, node.to, startLine.from, endLine.to, false)) {
          add(`in:${name}:${node.from}:${node.to}`);
        }
        return true;
      }
      if (DELIMITED_CONTAINERS.has(name) || name === "Autolink"
        || name === "Image" || name === "TaskMarker") {
        if (name === "Image" || name === "InlineCode") skipHighlight.push({ from: node.from, to: node.to });
        const startLine = doc.lineAt(node.from);
        const endLine = doc.lineAt(node.to);
        if (shouldRevealInlineNode(spans, node.from, node.to, startLine.from, endLine.to, false)) {
          add(`in:${name}:${node.from}:${node.to}`);
        }
        return name !== "InlineCode" && name !== "Image" && name !== "TaskMarker";
      }
      return true;
    },
  });

  inlineMath.between(firstLine.from, firstLine.to, (start, end) => {
    if (shouldRevealInlineNode(spans, start, end, firstLine.from, firstLine.to, false)) {
      add(`m:${start}:${end}`);
    }
  });

  if (firstLine.text.includes("==") && !insideLiteral(state, firstLine.from)) {
    for (const span of highlightRanges(firstLine.text)) {
      const fullFrom = firstLine.from + span.from - 2;
      const fullTo = firstLine.from + span.to + 2;
      if (overlapsAny(skipHighlight, fullFrom, fullTo) || overlapsAny(displayMath, fullFrom, fullTo)) continue;
      if (shouldRevealInlineNode(spans, fullFrom, fullTo, firstLine.from, firstLine.to, false)) {
        add(`hl:${fullFrom}:${fullTo}`);
      }
    }
  }

  if (!revealed.length) return "none";
  revealed.sort();
  return revealed.join("|");
}

/* ------------------------------------------------------------------ decoration builder */

function buildInlineDecorations(view: EditorView, docId: DocId | null, pointerSelecting: boolean): DecorationSet {
  const { state } = view;
  const doc = state.doc;
  const spans = selectionSpans(state);
  const ranges: Range<Decoration>[] = [];
  const quoted = new Set<number>();
  const mathStarts = new Set<number>();
  const { tree, inlineMath, displayMath, frontmatter } = state.field(content);
  const frontmatterEnd = frontmatter?.to ?? 0;

  for (const { from, to } of view.visibleRanges) {
    const firstVisible = doc.lineAt(from).number;
    const lastVisible = doc.lineAt(to).number;
    const skipHighlight: { from: number; to: number }[] = [];
    /** Apply inline typography across every visible line — never stripped on active lines. */
    const style = (decoration: Decoration, start: number, end: number) => {
      if (start >= end) return;
      const first = Math.max(firstVisible, doc.lineAt(start).number);
      const last = Math.min(lastVisible, doc.lineAt(end).number);
      for (let number = first; number <= last; number++) {
        const line = doc.line(number);
        const startOnLine = Math.max(start, line.from);
        const endOnLine = Math.min(end, line.to);
        if (startOnLine < endOnLine) ranges.push(decoration.range(startOnLine, endOnLine));
      }
    };
    const markOrHide = (start: number, end: number, revealed: boolean) => {
      if (start >= end) return;
      if (revealed) style(activeMark, start, end);
      else hideSingleLine(doc, ranges, start, end);
    };

    const iterFrom = Math.max(from, frontmatterEnd);
    if (iterFrom < to) tree.iterate({
      from: iterFrom, to,
      enter(node) {
        const name = node.name;
        if (name !== "Document" && node.from < frontmatterEnd) return false;
        const line = doc.lineAt(node.from);

        switch (name) {
          case "ATXHeading1": case "ATXHeading2": case "ATXHeading3":
          case "ATXHeading4": case "ATXHeading5": case "ATXHeading6": {
            // Bare `## ` with no title text stays visible plain text instead of turning into an
            // invisible ghost line when the caret moves away.
            if (!isNonEmptyAtxHeading(line.text)) return false;
            // Keep heading typography on the active line so clicking or selecting a heading
            // reveals `### ` cleanly without ever collapsing its height or jittering.
            ranges.push(headingClasses[Number(name.slice(-1)) - 1]!.range(line.from));
            return true;
          }
          case "Blockquote": {
            const last = Math.min(lastVisible, doc.lineAt(node.to).number);
            for (let number = Math.max(firstVisible, line.number); number <= last; number++) {
              if (quoted.has(number)) continue;
              quoted.add(number);
              ranges.push(quoteClass.range(doc.line(number).from));
            }
            return true;
          }
          case "HorizontalRule": {
            if (shouldRevealLineSyntax(spans, line.from, line.to, pointerSelecting)) {
              style(activeMark, node.from, node.to);
            } else {
              ranges.push(hrClass.range(line.from));
              hideSingleLine(doc, ranges, node.from, node.to);
            }
            return false;
          }
          case "ListItem": {
            ranges.push(listClass.range(line.from));
            return true;
          }
          case "TaskMarker": {
            if (shouldRevealInlineNode(spans, node.from, node.to, line.from, line.to, pointerSelecting)) {
              style(activeMark, node.from, node.to);
              return false;
            }
            ranges.push(Decoration.replace({
              widget: new TaskWidget(/\[[xX]\]/.test(doc.sliceString(node.from, node.to))),
            }).range(node.from, node.to));
            return false;
          }
          case "ListMark": {
            ranges.push(listMark.range(node.from, node.to));
            return false;
          }
          case "HeaderMark": {
            // Setext underlines (`Title\n---`) also emit `HeaderMark`; only hide ATX `#` marks
            // on non-empty ATX headings.
            if (!node.node.parent?.name.startsWith("ATXHeading")) return false;
            if (!isNonEmptyAtxHeading(line.text)) return false;
            const revealed = shouldRevealLineSyntax(spans, line.from, line.to, pointerSelecting);
            const leading = node.from <= line.from + 3;
            if (leading) {
              const after = doc.sliceString(node.to, node.to + 1);
              const end = after === " " || after === "\t" ? node.to + 1 : node.to;
              markOrHide(node.from, end, revealed);
            } else {
              const before = doc.sliceString(Math.max(line.from, node.from - 1), node.from);
              const start = before === " " || before === "\t" ? node.from - 1 : node.from;
              markOrHide(start, node.to, revealed);
            }
            return false;
          }
          case "QuoteMark": {
            const after = doc.sliceString(node.to, node.to + 1);
            const end = after === " " || after === "\t" ? node.to + 1 : node.to;
            markOrHide(node.from, end, shouldRevealLineSyntax(spans, line.from, line.to, pointerSelecting));
            return false;
          }
          case "StrongEmphasis":
          case "Emphasis":
          case "Strikethrough":
          case "InlineCode": {
            if (name === "InlineCode") skipHighlight.push({ from: node.from, to: node.to });
            const deco = name === "StrongEmphasis" ? strongMark
              : name === "Emphasis" ? emMark
              : name === "Strikethrough" ? strikeMark
              : codeMark;
            const pair = outerMarks(node.node);
            if (pair) {
              const endLine = doc.lineAt(node.to);
              const revealed = shouldRevealInlineNode(spans, node.from, node.to, line.from, endLine.to, pointerSelecting);
              style(deco, pair.open.to, pair.close.from);
              markOrHide(pair.open.from, pair.open.to, revealed);
              markOrHide(pair.close.from, pair.close.to, revealed);
            } else {
              style(deco, node.from, node.to);
            }
            return name !== "InlineCode";
          }
          case "Link": {
            skipHighlight.push({ from: node.from, to: node.to });
            const brackets = linkBrackets(doc, node.node);
            // Bare `[TODO]` / `[1]` notes are not inline links: leave brackets untouched.
            if (!brackets) return true;
            const endLine = doc.lineAt(node.to);
            const revealed = shouldRevealInlineNode(spans, node.from, node.to, line.from, endLine.to, pointerSelecting);
            style(linkMark, brackets.open.to, brackets.close.from);
            markOrHide(brackets.open.from, brackets.open.to, revealed);
            markOrHide(brackets.close.from, node.to, revealed);
            return true;
          }
          case "Autolink": {
            const marks = node.node.getChildren("LinkMark");
            const open = marks[0], close = marks[1];
            if (open && close) {
              const endLine = doc.lineAt(node.to);
              const revealed = shouldRevealInlineNode(spans, node.from, node.to, line.from, endLine.to, pointerSelecting);
              style(linkMark, open.to, close.from);
              markOrHide(open.from, open.to, revealed);
              markOrHide(close.from, close.to, revealed);
            } else {
              style(linkMark, node.from, node.to);
            }
            return false;
          }
          case "LinkMark":
          case "URL":
          case "LinkTitle": {
            // Only dim revealed Image syntax (`Link` and `Autolink` handle their own marks;
            // `LinkReference` definitions `[id]: https://...` and unrendered reference images
            // must never hide their `:`, URL, or title).
            const parent = node.node.parent;
            if (parent?.name !== "Image") return false;
            const endLine = doc.lineAt(parent.to);
            if (shouldRevealInlineNode(spans, parent.from, parent.to, line.from, endLine.to, pointerSelecting)) {
              style(activeMark, node.from, node.to);
            }
            return false;
          }
          case "Image": {
            skipHighlight.push({ from: node.from, to: node.to });
            const endLine = doc.lineAt(node.to);
            const revealed = shouldRevealInlineNode(spans, node.from, node.to, line.from, endLine.to, pointerSelecting);
            if (revealed) return true;
            if (line.number !== endLine.number) return false;
            const match = /^!\[([^\]]*)\]\(\s*([^)\s]+)(?:\s+"[^"]*")?\s*\)$/
              .exec(doc.sliceString(node.from, node.to));
            if (!match) return false;
            ranges.push(Decoration.replace({
              widget: new ImageWidget(match[2]!, match[1]!, docId),
            }).range(node.from, node.to));
            return false;
          }
          case "FencedCode": case "CodeBlock": case "Table":
            skipHighlight.push({ from: node.from, to: node.to });
            return false;
          default: {
            if (DELIMITED_MARKS.has(name)) {
              const parent = node.node.parent;
              if (parent && DELIMITED_CONTAINERS.has(parent.name)) return false;
            }
            return true;
          }
        }
      },
    });
    const protectedMath: { from: number; to: number }[] = [];
    tree.iterate({ from, to, enter(node) {
      if (node.name === "FencedCode" || node.name === "CodeBlock" || node.name === "InlineCode" || node.name === "Image") {
        protectedMath.push({ from: node.from, to: node.to });
        return false;
      }
      return true;
    } });
    const visibleText = doc.sliceString(from, to);
    for (const math of mathSpans(visibleText)) {
      const start = from + math.from;
      const end = from + math.to;
      if (protectedMath.some(range => start < range.to && end > range.from)) continue;
      if (mathStarts.has(start) || math.display || frontmatter && start < frontmatter.to) continue;
      mathStarts.add(start);
      const line = doc.lineAt(start);
      if (shouldRevealInlineNode(spans, start, end, line.from, line.to, pointerSelecting)) continue;
      ranges.push(Decoration.replace({ widget: new MathWidget(math.tex, false) }).range(start, end));
    }

    // `==text==`: the delimiters hide while the caret is elsewhere and the text keeps the wash,
    // exactly like `**bold**` keeps its weight with the asterisks revealed on the active line.
    for (let number = firstVisible; number <= lastVisible; number++) {
      const line = doc.line(number);
      if (line.from < frontmatterEnd) continue;
      if (!line.text.includes("==") || insideLiteral(state, line.from)) continue;
      for (const span of highlightRanges(line.text)) {
        const start = line.from + span.from;
        const end = line.from + span.to;
        const fullFrom = start - 2;
        const fullTo = end + 2;
        if (overlapsAny(skipHighlight, fullFrom, fullTo) || overlapsAny(displayMath, fullFrom, fullTo)) continue;
        const revealed = shouldRevealInlineNode(spans, fullFrom, fullTo, line.from, line.to, pointerSelecting);
        style(highlightMark, start, end);
        markOrHide(fullFrom, start, revealed);
        markOrHide(end, fullTo, revealed);
      }
    }
  }

  return Decoration.set(ranges, true);
}

function livePreview(docId: DocId | null) {
  return ViewPlugin.fromClass(class {
    decorations: DecorationSet;
    private pointerSelecting = false;
    private revealSig: string;
    private settleFrame = 0;
    private alive = true;

    private signature(state: EditorState, selecting: boolean) {
      const { tree, inlineMath, displayMath } = state.field(content);
      return activeRevealSignature(state, tree, inlineMath, displayMath, selecting);
    }

    private readonly onMouseDown = (event: MouseEvent) => {
      if (event.button !== 0) return;
      // Freeze syntax visibility during the pointer drag so dragging across headings or inline
      // tokens never shifts the text under the cursor mid-selection.
      this.pointerSelecting = true;
      if (this.settleFrame) { cancelAnimationFrame(this.settleFrame); this.settleFrame = 0; }
    };

    private readonly onPointerEnd = () => {
      if (!this.pointerSelecting) return;
      this.pointerSelecting = false;
      if (this.settleFrame) cancelAnimationFrame(this.settleFrame);
      this.settleFrame = requestAnimationFrame(() => {
        this.settleFrame = 0;
        if (!this.alive || !this.view.dom.isConnected) return;
        const nextSig = this.signature(this.view.state, false);
        if (nextSig === this.revealSig) return;
        this.view.dispatch({
          effects: refreshLivePreview.of(null),
          annotations: [remoteSync.of(true), Transaction.addToHistory.of(false)],
        });
      });
    };

    constructor(private readonly view: EditorView) {
      this.revealSig = this.signature(view.state, false);
      this.decorations = buildInlineDecorations(view, docId, false);
      view.contentDOM.addEventListener("mousedown", this.onMouseDown);
      window.addEventListener("mouseup", this.onPointerEnd);
      window.addEventListener("pointerup", this.onPointerEnd);
      window.addEventListener("blur", this.onPointerEnd);
    }

    update(update: ViewUpdate) {
      const forced = update.transactions.some(tr => tr.effects.some(effect => effect.is(refreshLivePreview)));
      if (update.docChanged || update.viewportChanged || forced
        || syntaxTree(update.startState) !== syntaxTree(update.state)) {
        this.revealSig = this.signature(update.state, this.pointerSelecting);
        this.decorations = buildInlineDecorations(update.view, docId, this.pointerSelecting);
        return;
      }
      if (!update.selectionSet || this.pointerSelecting) return;
      const nextSig = this.signature(update.state, false);
      if (nextSig === this.revealSig) return;
      this.revealSig = nextSig;
      this.decorations = buildInlineDecorations(update.view, docId, false);
    }

    destroy() {
      this.alive = false;
      if (this.settleFrame) cancelAnimationFrame(this.settleFrame);
      this.view.contentDOM.removeEventListener("mousedown", this.onMouseDown);
      window.removeEventListener("mouseup", this.onPointerEnd);
      window.removeEventListener("pointerup", this.onPointerEnd);
      window.removeEventListener("blur", this.onPointerEnd);
    }
  }, { decorations: plugin => plugin.decorations });
}

/* ------------------------------------------------------------------ public API */

/**
 * The Live Preview half of the Markdown extension: the GFM syntax tree plus click-to-source
 * widgets and inline styling.
 */
export function liveEditorExtensions(docId: DocId | null): Extension {
  return [
    assetDocument.of(docId),
    content,
    blockDecorations,
    livePreview(docId),
  ];
}
