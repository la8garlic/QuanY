/**
 * Markdown engine entry point. Everything the editor needs is re-exported here so the rest of
 * the app only ever imports "./markdown". The stylesheet is imported once from this module.
 *
 * One extension builder serves the two editing modes:
 *   live  — Live Preview decorations (Typora / Obsidian feel),
 *   split — honest, dimmed source for the left pane (the preview lives in `./split`).
 * Both share the same GFM parser and the same muscle-memory keymap.
 */

import "./markdown.css";

import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import { EditorState, type Extension } from "@codemirror/state";
import type { EditorView } from "@codemirror/view";
import { ipc, type DocId } from "../ipc";
import { t } from "../i18n";
import type { MarkdownEditMode } from "../preferences";
import { liveEditorExtensions } from "./live-preview";
import { linkFromSelection } from "./muscle-rules";
import { markdownMuscleMemory } from "./muscle-memory";
import { sourceDimmingExtension } from "./source-dimming";

export { MarkdownPreview, readerScrollFraction, type MarkdownPreviewProps } from "./preview";
export { MarkdownReader, type MarkdownReaderProps } from "./reader";
export { MarkdownSplit, type MarkdownSplitProps } from "./split";
export { contentKey, mountChart, renderMath, renderMermaid, type ChartHandle, type ChartLang } from "./renderers";

/** Shared GFM syntax support. `addKeymap: false` keeps our own keymap the only one. */
const syntax = markdown({ base: markdownLanguage, addKeymap: false, completeHTMLTags: false, pasteURLAsLink: false });

/**
 * The Markdown editing extension for one viewport.
 *
 * KaTeX, Mermaid and ECharts stay behind dynamic import() inside ./renderers; the split mode
 * never hydrates them, so its left pane costs nothing beyond the parser.
 */
export function markdownExtension(docId: DocId | null, mode: MarkdownEditMode = "live"): Extension {
  return [
    syntax,
    EditorState.tabSize.of(4),
    mode === "split" ? sourceDimmingExtension() : liveEditorExtensions(docId),
    markdownMuscleMemory(),
  ];
}

/* ------------------------------------------------------------------ clipboard */

/** Clipboard images arrive as File objects; the host only stores PNG, JPEG and WebP. */
const PASTABLE = new Set(["image/png", "image/jpeg", "image/webp"]);

/** The pasteable image files in this event, in clipboard order. */
export function clipboardImageFiles(event: ClipboardEvent) {
  return [...(event.clipboardData?.items ?? [])]
    .filter(item => item.kind === "file")
    .map(item => item.getAsFile())
    .filter((file): file is File => file !== null && PASTABLE.has(file.type));
}

async function toBytes(file: File) {
  return [...new Uint8Array(await file.arrayBuffer())];
}

/**
 * Persist a pasted screenshot beside the document and insert `![](assets/…)` at the caret.
 * Returns true when an image was handled, so the caller can skip the default paste.
 */
export async function pasteClipboardImage(
  view: EditorView,
  event: ClipboardEvent,
  docId: DocId | null,
  canWrite: boolean,
  report: (error: unknown) => void,
  stillValid?: () => boolean,
): Promise<boolean> {
  const files = clipboardImageFiles(event);
  if (!files.length) return false;
  event.preventDefault();
  if (docId === null || !canWrite) {
    report(new Error(t("请先把文档保存到磁盘，再粘贴图片。", "Save the document to disk before pasting images.")));
    return true;
  }
  try {
    const references: string[] = [];
    for (const file of files) {
      const ref = await ipc.saveDocumentImage(docId, await toBytes(file));
      if (stillValid && !stillValid()) return true;
      references.push(`![](${ref})`);
    }
    if (view.state.readOnly || (stillValid && !stillValid())) return true;
    const text = references.join("\n");
    const { from, to } = view.state.selection.main;
    view.dispatch({
      changes: { from, to, insert: text },
      selection: { anchor: from + text.length },
      scrollIntoView: true,
      userEvent: "input.paste",
    });
  } catch (error) {
    report(error);
  }
  return true;
}

/**
 * Paste a bare URL over a selected phrase and get `[phrase](url)`.
 *
 * Only a single non-empty, single-line selection that is not itself a URL qualifies, and only
 * when the clipboard holds exactly one http(s) address. Everything else keeps the normal paste.
 */
export function pasteClipboardLink(view: EditorView, event: ClipboardEvent): boolean {
  const { state } = view;
  if (state.readOnly) return false;
  if (state.selection.ranges.length !== 1) return false;
  const range = state.selection.main;
  if (range.empty) return false;
  const selected = state.sliceDoc(range.from, range.to);
  const link = linkFromSelection(selected, event.clipboardData?.getData("text/plain") ?? "");
  if (link === null) return false;
  event.preventDefault();
  view.dispatch({
    changes: { from: range.from, to: range.to, insert: link },
    selection: { anchor: range.from + link.length },
    scrollIntoView: true,
    userEvent: "input.paste",
  });
  return true;
}
