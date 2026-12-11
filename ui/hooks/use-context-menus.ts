import { useCallback } from "react";
import type { MouseEvent } from "react";
import { editorContextMenu } from "../editor/editor-context-menu";
import { refreshPipes, runSelectionPipe } from "../editor/pipe-runner";
import { ipc, type DocId, type TabId, type WindowSession } from "../ipc";
import type { OverlayStack } from "./use-overlay-stack";
import type { TabPool } from "../tabs";
import type { TabLabel } from "../titlebar";
import type { Preferences } from "../preferences";
import type { DocumentActions } from "./use-document-actions";
import { t } from "../i18n";

export function useContextMenus({ pool, editor, layout, activeTabId, activeId, activeTab, overlays,
  preferences, openFolderSearch, run, notify, report, actions, focus, windowState }: {
  pool: { current: TabPool | null }; editor: TabPool | null; layout: WindowSession | null;
  activeTabId: TabId | null; activeId: DocId | null; activeTab: WindowSession["tabs"][number] | undefined;
  overlays: OverlayStack; preferences: Preferences; openFolderSearch(query: string): void;
  run(action: () => Promise<unknown>, docId?: DocId | null): void; notify(message: string): void;
  report(error: unknown, docId?: DocId | null): void; actions: DocumentActions;
  focus(tabId: TabId): void; windowState: { current: WindowSession | null };
}) {
  const editorMenu = useCallback((event: MouseEvent<HTMLDivElement>) => {
    event.preventDefault();
    const view = pool.current?.view;
    const tabId = activeTabId, docId = activeId;
    if (!editor || !view || !layout || tabId === null || docId === null) return;
    const pos = view.posAtCoords({ x: event.clientX, y: event.clientY }) ?? view.state.selection.main.head;
    const x = event.clientX, y = event.clientY;
    void refreshPipes().then(() => overlays.openMenu(editorContextMenu({
      editor, view, pos, tabId, docId, layout,
      format: editor.getFormat(docId), readOnly: view.state.readOnly,
      openFind: replace => overlays.openFind(replace),
      openSnapshots: () => overlays.openControl("snapshots"), openFolderSearch,
      openLinkTarget: target => editor.openLinkTarget(target, docId),
      cloneToWindowAt: at => run(async () => {
        const mounted = pool.current;
        if (!mounted) return;
        await mounted.save(tabId, null, false);
        await ipc.newWindow({ kind: "document", doc_id: docId, read_only: Boolean(activeTab?.read_only),
          place: { cursor_start: at, cursor_end: at, scroll_top: 0, scroll_pos: at } });
      }, docId),
      setReadOnly: (id, value) => actions.readOnly(id, value),
      runPipe: pipe => void runSelectionPipe({ editor, view, tabId, docId, pipe, notify, report: error => report(error, docId) }),
      run, notify,
    }, x, y)));
  }, [pool, editor, layout, activeTabId, activeId, activeTab, overlays, openFolderSearch, run, notify, report, actions]);

  const tabMenu = useCallback((event: MouseEvent<HTMLDivElement>, tab: TabLabel) => {
    event.preventDefault();
    const tabId = tab.id, docId = tab.docId;
    overlays.openMenu({ x: event.clientX, y: event.clientY, items: [
      { label: t("重命名", "Rename"), shortcut: preferences.shortcuts.rename, run: () => overlays.beginRename(tabId) },
      { label: t("克隆为新窗口（同步对照）", "Clone to a new window (synced)"), run: () => actions.openElsewhere(tabId, tab.readOnly) },
      { label: t("移出为新窗口", "Move out to a new window"), disabled: !layout || layout.tabs.length < 2, run: () => run(() => actions.detach(tabId), docId) },
      { label: tab.readOnly ? t("恢复编辑", "Resume editing") : t("只读阅读", "Read-only reading"), run: () => actions.readOnly(tabId, !tab.readOnly) },
      { label: t("在资源管理器中显示", "Show in Explorer"), disabled: !tab.path, run: () => run(() => ipc.reveal(docId), docId) },
      null,
      { label: t("关闭标签", "Close tab"), shortcut: preferences.shortcuts.close, run: () => actions.closeTab(tabId) },
      { label: t("关闭其他标签", "Close other tabs"), disabled: !layout || layout.tabs.length < 2, run: () => run(async () => {
        const currentWindow = windowState.current;
        const mounted = pool.current;
        if (!currentWindow || !mounted) return;
        const others = currentWindow.tabs.filter(entry => entry.tab_id !== tabId);
        await ipc.activateTab(tabId);
        for (const other of others) await mounted.withLockedTab(other.tab_id, async () => {
          await mounted.save(other.tab_id, null, true, true);
          await ipc.closeTab(other.tab_id);
        });
        focus(tabId);
      }) },
    ] });
  }, [overlays, preferences.shortcuts, layout, actions, run, windowState, pool, focus]);
  return { editorMenu, tabMenu };
}
