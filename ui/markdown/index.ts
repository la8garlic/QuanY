/**
 * Markdown engine entry point. Everything the editor needs is re-exported here so the rest of
 * the app only ever imports "./markdown". The stylesheet is imported once from this module.
 */

import "./markdown.css";

export { markdownExtension } from "./live-preview";
export { MarkdownReader, readerScrollFraction, type MarkdownReaderProps } from "./reader";
export { contentKey, mountChart, renderMath, renderMermaid, type ChartHandle, type ChartLang } from "./renderers";

import { EditorView } from "@codemirror/view";
import { ipc, type DocId } from "../ipc";
import { t } from "../i18n";

/** Clipboard images arrive as File objects; the host only stores PNG, JPEG and WebP. */
const PASTABLE = new Set(["image/png", "image/jpeg", "image/webp"]);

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
): Promise<boolean> {
  const files = [...(event.clipboardData?.items ?? [])]
    .filter(item => item.kind === "file")
    .map(item => item.getAsFile())
    .filter((file): file is File => file !== null && PASTABLE.has(file.type));
  if (!files.length) return false;
  event.preventDefault();
  if (docId === null || !canWrite) {
    report(new Error(t("请先把文档保存到磁盘，再粘贴图片。", "Save the document to disk before pasting images.")));
    return true;
  }
  try {
    const references: string[] = [];
    for (const file of files) {
      references.push(`![](${await ipc.saveDocumentImage(docId, await toBytes(file))})`);
    }
    const { from, to } = view.state.selection.main;
    view.dispatch({
      changes: { from, to, insert: references.join("\n") },
      selection: { anchor: from + references.join("\n").length },
      scrollIntoView: true,
    });
  } catch (error) {
    report(error);
  }
  return true;
}
