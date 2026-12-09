/**
 * The one command catalog.
 *
 * Before this module, every command existed three times: a palette entry, a shortcut action and
 * a row in the "more" menu — with wording that had to be kept in sync by hand. Each command is
 * now declared once, and the palette, the shortcut dispatcher and the menu are three views of
 * the same list. Only text that is intentionally different in the menu (`menuTitle`) is spelled
 * out separately.
 */
import type { DeleteFileTarget } from "../delete-file";
import type { WorkspaceControl } from "../hooks/use-overlay-stack";
import { t } from "../i18n";
import { ipc, type DocId, type DocumentSummary, type TabId, type WindowSession, type WindowTab } from "../ipc";
import type { CaretGuide, FontPreset, Preferences } from "../preferences";
import { shortcutLabel, type ShortcutAction } from "../shortcuts";
import { currentMode, installedThemes } from "../themes";
import type { MenuItem } from "../components/popup-menu";

/** One command as the navigation hub lists it. */
export interface PaletteCommand {
  id: string;
  title: string;
  keywords?: string;
  shortcut?: string;
  prominent?: boolean;
  quick?: boolean;
  danger?: boolean;
  /** Only offered once the field has a search term. */
  searchOnly?: boolean;
  run(): void;
}

/** One user-invokable action of the editor window. */
export interface AppCommand {
  id: string;
  title: string;
  /** Menu wording when it deliberately differs from the palette wording. */
  menuTitle?: string;
  keywords?: string;
  /** Set when the command also owns a rebindable shortcut. */
  shortcutAction?: ShortcutAction;
  /** A display-only shortcut that is not rebindable (F11, Alt+←). */
  fixedShortcut?: string;
  quick?: boolean;
  prominent?: boolean;
  danger?: boolean;
  /** Only offered in the palette once the field has a search term. */
  searchOnly?: boolean;
  /** False hides the command from the palette and disables it in the menu. */
  enabled?: boolean;
  /** False keeps the command out of the palette but still in the menu. */
  palette?: boolean;
  run(): void;
}

/** Everything the catalog may ask of the window. */
export interface CommandContext {
  layout: WindowSession;
  windows: WindowSession[];
  prefs: Preferences;
  activeId: DocId | null;
  activeTabId: TabId | null;
  activeTab: WindowTab | undefined;
  activeSummary: DocumentSummary | undefined;
  reading: boolean;
  markdownActive: boolean;
  canMerge: boolean;
  /** True while the standalone outline window is on screen. */
  outlineOpen: boolean;
  /** The shortcut-bound actions, already closed over the current window state. */
  actions: Record<ShortcutAction, () => void>;
  run(action: () => Promise<unknown>, docId?: DocId | null): void;
  /** A short, non-blocking confirmation shown at the bottom of the window. */
  notify(message: string): void;
  openControl(next: WorkspaceControl): void;
  openFolder(): void;
  changePreference<K extends keyof Preferences>(key: K, value: Preferences[K]): Promise<void>;
  chooseFontPreset(preset: FontPreset): Promise<void>;
  toggleFocusMode(): void;
  openElsewhere(tabId: TabId, readOnlyHere: boolean): void;
  readOnly(tabId: TabId, value: boolean): void;
  checkpoint(docId: DocId): Promise<void>;
  openAdjacent(direction: number): Promise<void>;
  formatProse(spaceCjkLatin: boolean): void;
  detach(tabId: TabId): Promise<void>;
  openConvert(id: DocId): void;
  openDelete(target: DeleteFileTarget): void;
  toggleReading(): void;
  /** Copy the visible Markdown page as rich HTML. */
  copyRichHtml(): Promise<void>;
  /** Save the visible Markdown page as one standalone HTML file. */
  exportHtml(): Promise<void>;
  /** Print; a Markdown page is rendered into the print sheet first. */
  printDocument(): Promise<void>;
}

/** The caret guide cycles rule -> margin -> line -> off -> rule from the command palette. */
const caretGuideCycle: readonly CaretGuide[] = ["rule", "margin", "line", "off"];

function caretGuideName(mode: CaretGuide) {
  return mode === "rule" ? t("虚线标尺", "Dashed rule")
    : mode === "margin" ? t("两侧刻度", "Margin ticks")
    : mode === "line" ? t("行微光", "Line wash") : t("关闭", "Off");
}

function nextCaretGuide(mode: CaretGuide) {
  return caretGuideCycle[(caretGuideCycle.indexOf(mode) + 1) % caretGuideCycle.length]!;
}

/** Build the catalog in palette order; conditional commands are included with an `enabled` flag. */
export function buildCommands(ctx: CommandContext): AppCommand[] {
  const { layout, prefs, activeId, activeTabId, activeTab, activeSummary, actions } = ctx;
  const shortcut = (action: ShortcutAction, extra: Partial<AppCommand> = {}): AppCommand =>
    ({ id: action, title: shortcutLabel(action), shortcutAction: action, run: actions[action], ...extra });
  const commands: AppCommand[] = [
    shortcut("palette", { palette: false }),
    shortcut("scratch", { quick: true }),
    shortcut("open", { quick: true }),
    shortcut("window"),
    shortcut("reopen"),
    shortcut("outlineWindow", { keywords: "outline 大纲 章节 独立窗口" }),
    shortcut("folderSearch", { quick: true }),
    shortcut("settings", { quick: true }),
    { id: "open-folder", title: t("打开文件夹", "Open folder"), run: ctx.openFolder },
    {
      id: "pin",
      title: layout.pinned ? t("取消窗口置顶", "Unpin window") : t("置顶当前窗口", "Pin window"),
      menuTitle: layout.pinned ? t("取消置顶", "Unpin window") : t("窗口置顶", "Pin window"),
      run: () => ctx.run(() => ipc.pin(!layout.pinned)),
    },
    {
      id: "theme",
      title: currentMode() === "dark" ? t("切换为晴空蓝", "Switch to Chrome Sky") : t("切换为深夜黑", "Switch to Midnight"),
      keywords: "theme 主题 明暗 light dark sky",
      run: () => ctx.run(() => ctx.changePreference("theme", currentMode() === "dark" ? "sky" : "night")),
    },
    ...installedThemes().map(theme => ({
      id: "theme-" + theme.id,
      title: t("主题：", "Theme: ") + t(theme.name.zh, theme.name.en),
      keywords: "theme 主题 " + theme.id + " " + theme.name.zh + " " + theme.name.en,
      searchOnly: true,
      run: () => ctx.run(() => ctx.changePreference("theme", theme.id)),
    })),
    { id: "font-sans", title: t("切换无衬线字体", "Use sans-serif font"), run: () => ctx.run(() => ctx.chooseFontPreset("sans")) },
    { id: "font-serif", title: t("切换宋体", "Use serif font"), run: () => ctx.run(() => ctx.chooseFontPreset("serif")) },
    { id: "font-mono", title: t("切换等宽字体", "Use monospace font"), run: () => ctx.run(() => ctx.chooseFontPreset("mono")) },
    {
      id: "language",
      title: prefs.language === "zh" ? "Switch to English" : "切换为简体中文",
      keywords: "language 语言 中文 English",
      run: () => ctx.run(() => ctx.changePreference("language", prefs.language === "zh" ? "en" : "zh")),
    },
    {
      id: "focus-mode",
      title: t("专注全屏", "Focus fullscreen"),
      fixedShortcut: "F11",
      keywords: "focus fullscreen 专注 全屏",
      run: ctx.toggleFocusMode,
    },
    {
      id: "typewriter",
      title: prefs.typewriter ? t("关闭打字机居中滚动", "Turn off typewriter scrolling") : t("切换打字机居中滚动", "Toggle typewriter scrolling"),
      keywords: "typewriter 打字机 居中",
      run: () => ctx.run(() => ctx.changePreference("typewriter", !prefs.typewriter)),
    },
    {
      id: "caret-guide",
      title: t("光标行提示：", "Caret line guide: ") + caretGuideName(prefs.caret_guide) + " → " + caretGuideName(nextCaretGuide(prefs.caret_guide)),
      keywords: "caret guide ruler line 光标 标尺 虚线 提示",
      run: () => ctx.run(() => ctx.changePreference("caret_guide", nextCaretGuide(prefs.caret_guide))),
    },
    {
      id: "print",
      title: t("打印 / 导出 PDF", "Print / export PDF"),
      keywords: "print pdf 打印 导出",
      run: () => ctx.run(ctx.printDocument),
    },
    {
      id: "copy-rich-html",
      title: t("复制为富文本 HTML", "Copy as rich HTML"),
      keywords: "copy rich html clipboard 复制 富文本 粘贴",
      enabled: ctx.markdownActive,
      run: () => ctx.run(ctx.copyRichHtml, ctx.activeId),
    },
    {
      id: "export-html",
      title: t("导出为独立 HTML…", "Export as standalone HTML…"),
      keywords: "export html standalone offline 导出 独立 离线 网页",
      enabled: ctx.markdownActive,
      run: () => ctx.run(ctx.exportHtml, ctx.activeId),
    },
    {
      id: "summon-all",
      title: t("显示全部编辑窗口", "Show all editor windows"),
      keywords: "summon alt tab 全部 窗口 平铺 抬起",
      enabled: ctx.canMerge,
      run: () => ctx.run(ipc.summonAllEditors),
    },
    {
      id: "save-layout",
      title: t("保存当前窗口布局…", "Save current window layout…"),
      menuTitle: t("窗口布局快照…", "Window layout snapshots…"),
      keywords: "layout snapshot 布局 快照 保存",
      run: () => ctx.openControl("layouts"),
    },
    {
      id: "restore-layout",
      title: t("恢复窗口布局…", "Restore a window layout…"),
      keywords: "layout snapshot restore 布局 快照 恢复",
      run: () => ctx.openControl("layouts"),
    },
    {
      id: "exit",
      title: t("保存并退出", "Save and exit"),
      palette: false,
      run: () => ctx.run(ipc.exit),
    },
    {
      id: "unbind",
      title: t("关闭当前文件夹", "Unbind current folder"),
      enabled: layout.folder !== null,
      run: () => ctx.run(() => ipc.setFolder(null)),
    },
    {
      id: "merge",
      title: t("合并全部编辑窗口到此窗", "Merge editor windows into this window"),
      menuTitle: t("合并全部编辑窗口", "Merge editor windows"),
      enabled: ctx.canMerge,
      run: () => ctx.run(ipc.mergeWindows),
    },
    shortcut("save", { enabled: activeId !== null }),
    shortcut("saveAs", { enabled: activeId !== null }),
    shortcut("rename", { enabled: activeTabId !== null }),
    shortcut("find", { enabled: activeId !== null }),
    shortcut("replace", { enabled: activeId !== null }),
    {
      id: "clone-window",
      title: t("克隆当前稿件到新窗口（同步对照）", "Clone current document to a new window (synced)"),
      keywords: "clone split view window 克隆 对照 新窗口 同步",
      enabled: activeTabId !== null,
      run: () => ctx.openElsewhere(activeTabId!, Boolean(activeTab?.read_only)),
    },
    {
      id: "read-only",
      title: activeTab?.read_only ? t("恢复编辑", "Resume editing") : t("只读阅读", "Read-only reading"),
      enabled: activeTab !== undefined,
      run: () => ctx.readOnly(activeTabId!, !activeTab!.read_only),
    },
    {
      id: "snapshots",
      title: t("查看版本快照", "View snapshots"),
      menuTitle: t("版本快照", "Snapshots"),
      enabled: activeId !== null,
      run: () => ctx.openControl("snapshots"),
    },
    {
      id: "checkpoint",
      title: t("保存当前快照", "Save snapshot"),
      enabled: activeId !== null,
      run: () => ctx.run(() => ctx.checkpoint(activeId!), activeId),
    },
    {
      id: "adjacent-prev",
      title: t("同目录上一篇", "Previous file in folder"),
      fixedShortcut: "Alt+←",
      keywords: "previous adjacent 上一篇 同目录",
      enabled: activeId !== null,
      run: () => ctx.run(() => ctx.openAdjacent(-1), activeId),
    },
    {
      id: "adjacent-next",
      title: t("同目录下一篇", "Next file in folder"),
      fixedShortcut: "Alt+→",
      keywords: "next adjacent 下一篇 同目录",
      enabled: activeId !== null,
      run: () => ctx.run(() => ctx.openAdjacent(1), activeId),
    },
    {
      id: "format-chinese",
      title: t("一键中文规范排版", "Normalize Chinese prose"),
      keywords: "format chinese 排版 中文 规范",
      enabled: activeId !== null,
      run: () => ctx.formatProse(false),
    },
    {
      id: "format-chinese-space",
      title: t("中文规范排版（含中英间距）", "Normalize Chinese prose (with CJK–Latin spacing)"),
      keywords: "format chinese spacing 排版 中文 间距",
      enabled: activeId !== null,
      run: () => ctx.formatProse(true),
    },
    {
      id: "detach",
      title: t("当前标签独立成窗", "Detach current tab"),
      enabled: activeTabId !== null && layout.tabs.length > 1,
      run: () => ctx.run(() => ctx.detach(activeTabId!), activeId),
    },
    {
      id: "md-edit-mode",
      title: prefs.md_edit_mode === "split"
        ? t("切换 Markdown 编辑模式：左右对照 → 所见即所得", "Switch Markdown editing: split → live preview")
        : t("切换 Markdown 编辑模式：所见即所得 → 左右对照", "Switch Markdown editing: live preview → split"),
      keywords: "markdown md split live preview typora 左右 对照 所见即所得 源码 预览 编辑模式",
      enabled: ctx.markdownActive,
      run: () => ctx.run(() => ctx.changePreference("md_edit_mode", prefs.md_edit_mode === "split" ? "live" : "split")),
    },
    {
      id: "reading-view",
      title: ctx.reading ? t("返回 Markdown 源码编辑", "Back to Markdown source") : t("纯净阅读视图", "Pure reading view"),
      shortcutAction: "toggleReading",
      keywords: "markdown md 阅读 预览 reader preview",
      enabled: ctx.markdownActive,
      run: ctx.toggleReading,
    },
    {
      id: "reveal",
      title: t("在资源管理器中显示", "Show in Explorer"),
      enabled: Boolean(activeSummary?.path),
      run: () => ctx.run(() => ipc.reveal(activeId!), activeId),
    },
    {
      id: "clean-unused-assets",
      title: t("清理未引用图片…", "Clean unused images…"),
      keywords: "assets images orphan unused cleanup 图片 未引用 孤儿 清理",
      // Only a linked Markdown document has an `assets/` folder of its own.
      enabled: Boolean(activeSummary?.path) && activeSummary!.path!.toLowerCase().endsWith(".md"),
      run: () => ctx.run(async () => {
        const names = await ipc.listUnusedAssets(activeId!);
        if (!names.length) {
          ctx.notify(t("没有未引用的图片", "No unused images"));
          return;
        }
        // Show exactly what would go before anything is unlinked; the reader has to say yes.
        const shown = names.slice(0, 12).join("\n") + (names.length > 12 ? "\n…" : "");
        const confirmed = window.confirm(t(
          `将删除 ${names.length} 张未被任何 .md 引用的图片：\n\n${shown}\n\n确定删除？`,
          `Delete ${names.length} image(s) no .md file references?\n\n${shown}`,
        ));
        if (!confirmed) return;
        const removed = await ipc.deleteUnusedAssets(activeId!, names);
        ctx.notify(t(`已清理 ${removed} 张未引用图片`, `Removed ${removed} unused image(s)`));
      }, activeId),
    },
    {
      id: "delete",
      title: t("永久删除当前文件…", "Permanently delete current file…"),
      danger: true,
      enabled: Boolean(activeSummary?.path),
      run: () => ctx.run(async () => {
        const path = await ipc.followPath(activeId!);
        if (!path) throw new Error(t("文件路径已失效。", "The file path is no longer available."));
        ctx.openDelete({ id: activeId!, path });
      }, activeId),
    },
  ];
  // A file that is not UTF-8 yet gets its conversion offered at the very top, as it always has.
  if (activeSummary?.path && activeSummary.encoding !== "utf-8") {
    commands.unshift({
      id: "utf-8",
      title: t("转换为 UTF-8 保存", "Save as UTF-8"),
      prominent: true,
      quick: true,
      run: () => ctx.openConvert(activeId!),
    });
  }
  return commands;
}

/** The display shortcut of a command, resolved against the current bindings. */
export function commandShortcut(command: AppCommand, prefs: Preferences) {
  if (command.shortcutAction) return prefs.shortcuts[command.shortcutAction];
  return command.fixedShortcut;
}

/** The palette sees every enabled command, in catalog order. */
export function paletteCommands(commands: AppCommand[], prefs: Preferences): PaletteCommand[] {
  return commands
    .filter(command => command.palette !== false && command.enabled !== false)
    .map(command => ({
      id: command.id, title: command.title, keywords: command.keywords,
      shortcut: commandShortcut(command, prefs), prominent: command.prominent,
      quick: command.quick, danger: command.danger, searchOnly: command.searchOnly, run: command.run,
    }));
}

/** The "more" menu order: eleven rows in four groups, with `null` separators and no scrollbar. */
const moreMenuOrder: (string | null)[] = [
  "open", "open-folder", "saveAs", null,
  "window", "reopen", "summon-all", "merge", "save-layout", null,
  "outlineWindow", null,
  "settings", "exit",
];

/** The title-bar menu: same commands, menu wording, and disabled rows instead of hidden ones. */
export function moreMenuItems(commands: AppCommand[], prefs: Preferences, outlineOpen: boolean): (MenuItem | null)[] {
  const byId = new Map(commands.map(command => [command.id, command]));
  return moreMenuOrder.map(id => {
    if (id === null) return null;
    const command = byId.get(id);
    if (!command) return null;
    return {
      label: command.menuTitle ?? command.title,
      shortcut: commandShortcut(command, prefs),
      disabled: command.enabled === false,
      checked: command.id === "outlineWindow" ? outlineOpen : undefined,
      run: command.run,
    };
  });
}
