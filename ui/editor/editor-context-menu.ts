/**
 * The editor's right-click menu.
 *
 * It is assembled from what is actually under the pointer and what the document actually is, so
 * it never offers a capability that would fail: a `.txt` file has no Markdown rows, a window
 * without a bound folder has no folder search, a document with no matching pipe has no pipe
 * submenu at all, and a pointer that is neither on a link nor on a heading gets no extra group.
 * Global commands stay in Ctrl+K; nothing here grows a second level of nesting.
 */
import type { EditorView } from "@codemirror/view";
import type { Menu, MenuItem, MenuRow } from "../components/popup-menu";
import type { DocumentExtension } from "../formats";
import { t } from "../i18n";
import { ipc, type DocId, type PipeSummary, type TabId, type WindowSession } from "../ipc";
import { detailedStats } from "../statistics";
import type { TabPool } from "../tabs";
import { cleanPastedText, collapseExtraNewlines, formatSelection, normalizeTypographyAndPunctuation, toggleBold, toggleBulletList, toggleQuote, wrapCodeBlock } from "../text-tools";
import { detectUrlAt } from "./context-detect";
import { headingFoldStateAt, toggleHeadingFoldAt } from "./heading-fold";
import { pipesForFormat } from "./pipe-runner";

/** No level of this menu may grow past nine rows, however many pipes the host reports. */
const menuPipeLimit = 9;

/** Everything the menu may ask of the window it was opened in. */
export interface EditorMenuContext {
  editor: TabPool;
  view: EditorView;
  /** Document offset under the pointer. */
  pos: number;
  tabId: TabId;
  docId: DocId;
  /** The name the editor shows for this document, used as the reference card's source. */
  label: string;
  layout: WindowSession;
  format: DocumentExtension;
  readOnly: boolean;
  openFind(replace: boolean): void;
  openSnapshots(): void;
  openFolderSearch(query: string): void;
  openReferenceAt(pos: number): void;
  setReadOnly(tabId: TabId, value: boolean): void;
  openReferenceCard(title: string, excerpt: string, sourceDoc: string, line: number): void;
  runPipe(pipe: PipeSummary): void;
  run(action: () => Promise<unknown>, docId?: DocId | null): void;
  notify(message: string): void;
}

/** Copy, cut and paste, all through the clipboard API so the menu and the keys behave alike. */
function clipboardAction(view: EditorView, kind: "copy" | "cut" | "paste", ctx: EditorMenuContext): () => void {
  return () => {
    if (kind === "paste") {
      void navigator.clipboard.readText().then(text => {
        const { from, to } = view.state.selection.main;
        if (!text || view.state.readOnly) return;
        view.dispatch({ changes: { from, to, insert: text }, userEvent: "input.paste" });
      }).catch(error => ctx.notify(String(error)));
      return;
    }
    const { from, to } = view.state.selection.main;
    if (from === to) return;
    void navigator.clipboard.writeText(view.state.doc.sliceString(from, to)).then(() => {
      if (kind === "cut" && !view.state.readOnly) {
        view.dispatch({ changes: { from, to }, userEvent: "delete.cut" });
      }
    }).catch(error => ctx.notify(String(error)));
  };
}

/**
 * The menu's twin of Ctrl+Shift+V: the same cleaning, the same single undoable insert.
 *
 * It reads the clipboard itself rather than synthesising the key, so it works from a menu row
 * just as well as from the keyboard.
 */
function cleanPasteAction(view: EditorView, ctx: EditorMenuContext): () => void {
  return () => {
    void navigator.clipboard.readText().then(raw => {
      const { from, to } = view.state.selection.main;
      const text = cleanPastedText(raw);
      if (!text || view.state.readOnly) return;
      view.dispatch({ changes: { from, to, insert: text }, userEvent: "input.paste" });
    }).catch(error => ctx.notify(String(error)));
  };
}

/** One selection transform, reported the same way whatever it did. */
function transformRow(view: EditorView, label: string, transform: (text: string) => string, ctx: EditorMenuContext): MenuItem {
  return {
    label,
    run: () => {
      if (!formatSelection(view, transform)) ctx.notify(t("选区没有可改的地方", "Nothing to change in the selection"));
    },
  };
}

/** The rows for a selection: a faint summary, the clipboard, and the one level of submenus. */
function selectionRows(ctx: EditorMenuContext): MenuRow[] {
  const { view, format, readOnly, layout } = ctx;
  const state = view.state;
  const selected = state.doc.sliceString(state.selection.main.from, state.selection.main.to);
  const search: (MenuItem | null)[] = [{ label: t("在当前稿件查找", "Find in this document"), run: () => ctx.openFind(false) }];
  // A window without a bound folder cannot search one, so the row is not offered at all.
  if (layout.folder !== null) {
    search.push({ label: t("在绑定文件夹全文搜索", "Search the bound folder"), run: () => ctx.openFolderSearch(selected) });
  }
  const craft: (MenuItem | null)[] = [
    transformRow(view, t("合并多余换行", "Collapse extra blank lines"), collapseExtraNewlines, ctx),
    transformRow(view, t("中英文排版与标点规范", "Normalize spacing and punctuation"), normalizeTypographyAndPunctuation, ctx),
  ];
  // Markdown wrapping is meaningless in a plain-text manuscript, so `.txt` never sees these rows.
  if (format === "md") {
    craft.push(null,
      transformRow(view, t("加粗", "Bold"), toggleBold, ctx),
      transformRow(view, t("引用", "Quote"), toggleQuote, ctx),
      transformRow(view, t("代码块", "Code block"), wrapCodeBlock, ctx),
      transformRow(view, t("列表", "Bullet list"), toggleBulletList, ctx));
  }
  const pipes = pipesForFormat(format);
  const rows: MenuRow[] = [
    { label: t("剪切", "Cut"), shortcut: "Ctrl+X", disabled: readOnly, run: clipboardAction(view, "cut", ctx) },
    { label: t("复制", "Copy"), shortcut: "Ctrl+C", run: clipboardAction(view, "copy", ctx) },
    { label: t("粘贴", "Paste"), shortcut: "Ctrl+V", disabled: readOnly, run: clipboardAction(view, "paste", ctx) },
    null,
    { label: t("以选区内容搜索", "Search for the selection"), items: search },
  ];
  // A read-only viewport cannot be rewritten, so the whole crafting submenu disappears.
  if (!readOnly) rows.push({ label: t("文本加工", "Text tools"), items: craft });
  // No configured pipe matching this format means no row at all, not a disabled one.
  if (!readOnly && pipes.length) {
    rows.push({
      label: t("发送到外部管道", "Send to an external pipe"),
      // The host accepts a dozen pipes in `pipes.json`, but no level of this menu may grow past
      // nine rows, so only the first nine are offered.
      items: pipes.slice(0, menuPipeLimit).map(pipe => ({ label: pipe.name, run: () => ctx.runPipe(pipe) })),
    });
  }
  rows.push({
    label: t("弹出为只读参考卡", "Pop out as a reference card"),
    run: () => ctx.openReferenceCard(ctx.label, selected, ctx.label, state.doc.lineAt(state.selection.main.from).number),
  });
  return rows;
}

/** The rows for a bare caret: seven fixed entries, plus at most one contextual group. */
function caretRows(ctx: EditorMenuContext): MenuRow[] {
  const { view, pos, readOnly, tabId, layout } = ctx;
  const state = view.state;
  const rows: MenuRow[] = [];
  const url = detectUrlAt(state, pos, ctx.format);
  if (url) {
    rows.push(
      { label: t("打开链接", "Open link"), run: () => ctx.run(() => ipc.openExternalUrl(url)) },
      {
        label: t("复制链接", "Copy link"),
        run: () => { void navigator.clipboard.writeText(url).catch(error => ctx.notify(String(error))); },
      },
      null,
    );
  } else {
    const fold = headingFoldStateAt(state, state.doc.lineAt(pos).number);
    if (fold) {
      rows.push({
        label: fold === "folded" ? t("展开本节", "Expand this section") : t("折叠本节", "Collapse this section"),
        run: () => { toggleHeadingFoldAt(view, state.doc.lineAt(pos).number); },
      }, null);
    }
  }
  const tab = layout.tabs.find(entry => entry.tab_id === tabId);
  rows.push(
    { label: t("粘贴", "Paste"), shortcut: "Ctrl+V", disabled: readOnly, run: clipboardAction(view, "paste", ctx) },
    { label: t("纯净粘贴", "Paste without formatting"), shortcut: "Ctrl+Shift+V", disabled: readOnly, run: cleanPasteAction(view, ctx) },
    { label: t("在此位置新开对照视口", "Open a comparison view here"), run: () => ctx.openReferenceAt(pos) },
    {
      label: tab?.read_only ? t("解锁当前视口只读", "Unlock this viewport") : t("锁定当前视口只读", "Lock this viewport read-only"),
      run: () => ctx.setReadOnly(tabId, !tab?.read_only),
    },
    { label: t("查找与替换", "Find and replace"), shortcut: "Ctrl+F", run: () => ctx.openFind(false) },
    { label: t("打开版本快照", "Open snapshots"), run: () => ctx.openSnapshots() },
    { label: t("全选", "Select all"), shortcut: "Ctrl+A", run: () => view.dispatch({ selection: { anchor: 0, head: state.doc.length } }) },
  );
  return rows;
}

/**
 * The menu for a right-click at `ctx.pos`.
 *
 * `header` carries the selection summary so it is never a row the keyboard or the pointer can
 * reach; a caret menu has no summary and therefore no header at all.
 */
export function editorContextMenu(ctx: EditorMenuContext, x: number, y: number): Menu {
  const { from, to } = ctx.view.state.selection.main;
  if (from === to) return { x, y, items: caretRows(ctx) };
  const stats = detailedStats(ctx.view.state).selection;
  return {
    x, y,
    header: t(`已选 ${stats?.words ?? 0} 字 · ${stats?.paragraphs ?? 0} 段`,
      `${stats?.words ?? 0} words · ${stats?.paragraphs ?? 0} paragraphs selected`),
    items: selectionRows(ctx),
  };
}
