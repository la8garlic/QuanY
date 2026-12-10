import { useCallback } from "react";
import { ipc, type DocId } from "../ipc";
import { t } from "../i18n";
import type { TabPool } from "../tabs";

export function useDocumentExport({ editor, markdownActive, reading, docId, title, notify }: {
  editor: TabPool | null; markdownActive: boolean; reading: boolean; docId: DocId | null;
  title: string; notify(message: string): void;
}) {
  const printDocument = useCallback(async () => {
    if (markdownActive && !reading && editor) {
      const body = editor.getBody();
      const sheet = document.getElementById("md-print-sheet");
      if (body && sheet) {
        const { prepareMarkdownPrint } = await import("../markdown/export");
        await prepareMarkdownPrint(sheet, { body: body.toString(), docId });
      }
    }
    window.print();
  }, [markdownActive, reading, editor, docId]);

  const copyRichHtml = useCallback(async () => {
    const body = editor?.getBody();
    if (!body) return;
    const { copyRichHtml: copy } = await import("../markdown/export");
    await copy({ body: body.toString(), docId });
    notify(t("已复制为富文本 HTML", "Copied as rich HTML"));
  }, [editor, docId, notify]);

  const exportHtml = useCallback(async () => {
    const body = editor?.getBody();
    if (!body) return;
    const { buildStandaloneHtml } = await import("../markdown/export");
    const exportTitle = title || t("泉涌导出", "QuanY export");
    const html = await buildStandaloneHtml({ title: exportTitle, body: body.toString(), docId });
    const path = await ipc.exportHtmlFile(exportTitle + ".html", html);
    notify(path ? t("已导出：", "Exported: ") + path : t("已取消导出", "Export cancelled"));
  }, [editor, title, docId, notify]);

  return { printDocument, copyRichHtml, exportHtml };
}
