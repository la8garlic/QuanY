/**
 * Shortcut chords, bindings and labels.
 *
 * The parser itself lives in `./shortcut-chords` because `ui/shortcuts.check.ts` has to import it
 * under plain Node, which cannot resolve a relative runtime import without an extension. This
 * module re-exports all of it so every existing `../shortcuts` import keeps working unchanged,
 * and only adds the translated labels, which need `./i18n`.
 */
export * from "./shortcut-chords";

import { t } from "./i18n";
import type { ShortcutAction } from "./shortcut-chords";

export function shortcutLabel(action: ShortcutAction) {
  return {
    palette: t("目录与命令", "Folders and commands"), settings: t("设置中心", "Settings"),
    outlineWindow: t("独立大纲窗口", "Standalone outline window"), scratch: t("新建空白草稿", "New blank draft"),
    window: t("新建独立窗口", "New window"), close: t("关闭标签", "Close tab"),
    reopen: t("恢复最近关闭", "Reopen last closed"), open: t("打开文件", "Open file"),
    find: t("在当前稿件中查找", "Find in document"), replace: t("查找替换", "Find and replace"),
    folderSearch: t("文件夹正文全文搜索", "Search folder contents"),
    save: t("保存", "Save"), saveAs: t("另存为", "Save as"), rename: t("重命名当前文件", "Rename current file"),
    toggleReading: t("切换阅读视图与源码编辑", "Toggle reading view and source editing"),
  }[action];
}
