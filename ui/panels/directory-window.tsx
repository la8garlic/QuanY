/**
 * The standalone directory panel (`#tool-dir`).
 *
 * It follows whichever main editor last had the focus: the host resolves that editor, this panel
 * scans its bound folder and opens files back into it. The tree itself is the very same component
 * the Ctrl+K hub renders, so a file looks and behaves the same wherever it is listed.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import { fileName } from "../formats";
import { errorText, t } from "../i18n";
import { desktop, ipc, listen, type ActiveEditorContext, type DocId, type DocumentSummary, type WindowSession } from "../ipc";
import { FolderTree, buildTreeRows, type TreeFile } from "../navigation/folder-tree";
import { useWorkspaceTree } from "../navigation/use-workspace-tree";
import { AuxShell, AuxTitlebar, useAuxChrome } from "./chrome";

/** Nothing is open "here": the panel is not an editor, so every file belongs to another window. */
const noDocuments: ReadonlyMap<DocId, DocumentSummary> = new Map();
const noWindows: readonly WindowSession[] = [];

export function DirectoryWindow() {
  const { prefs } = useAuxChrome();
  const [context, setContext] = useState<ActiveEditorContext | null>(null);
  const [failure, setFailure] = useState("");
  const report = useCallback((error: unknown) => setFailure(errorText(error)), []);

  useEffect(() => {
    let live = true;
    void ipc.getActiveEditorContext().then(next => { if (live) setContext(next); }).catch(error => { if (live) report(error); });
    const stop = listen("active-editor-changed", next => { if (live) setContext(next); });
    return () => {
      live = false;
      void stop.then(unlisten => unlisten(), () => {});
    };
  }, [report]);

  const windowId = context?.window_id ?? null;
  const tree = useWorkspaceTree({
    folder: context?.folder ?? null,
    scan: () => ipc.scanFolderForWindow(windowId),
    wait: after => ipc.waitFolderChangeForWindow(windowId, after),
  }, prefs.language === "en" ? "en-US" : "zh-CN");

  const rows = useMemo(() => buildTreeRows({
    tree, documents: noDocuments, windows: noWindows,
    selfWindow: windowId ?? desktop.label, activeDoc: context?.active_doc ?? null,
    locale: prefs.language === "en" ? "en-US" : "zh-CN",
  }), [tree, windowId, context?.active_doc, prefs.language]);

  const open = useCallback((file: TreeFile) => {
    void ipc.openFileInEditor({ target_window: windowId, relative: file.relative, path: file.path })
      .catch(report);
  }, [windowId, report]);

  /** Tear out a comparison window beside the editor this panel follows. */
  const openReference = useCallback((file: TreeFile) => {
    void ipc.openReferenceWindow({ relative: file.relative, path: file.path, target_window: windowId })
      .catch(report);
  }, [windowId, report]);

  const createFile = useCallback(async (name: string, relativeDir: string | null) => {
    await ipc.createFile(name, relativeDir, windowId);
  }, [windowId]);

  const title = context?.folder ? fileName(context.folder) : t("未绑定文件夹", "No folder bound");

  return (
    <AuxShell>
      <AuxTitlebar title={title + " · " + t("独立目录窗", "Folder panel")} close={() => void ipc.closeAuxWindow(desktop.label).catch(report)} />
      <div className="aux-body">
        <FolderTree tree={tree} rows={rows} documents={noDocuments} windows={noWindows}
          selfWindow={windowId ?? desktop.label} activeDoc={context?.active_doc ?? null}
          locale={prefs.language === "en" ? "en-US" : "zh-CN"}
          targetWindow={windowId} canCreateFile canReveal
          open={open} openReference={openReference} createFile={createFile}
          report={report} />
        {failure && <p className="aux-error" role="alert">{failure}</p>}
      </div>
    </AuxShell>
  );
}
