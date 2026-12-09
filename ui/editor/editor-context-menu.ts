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
import { type DocId, type PipeSummary, type TabId, type WindowSession } from "../ipc";
import type { TabPool } from "../tabs";
import { cleanPastedText, collapseExtraNewlines, formatSelection, normalizeTypographyAndPunctuation, toggleBold, toggleBulletList, toggleInlineCode, toggleItalic, toggleQuote, toggleStrikethrough, toggleTaskList, wrapCodeBlock, wrapLink } from "../text-tools";
import { detectLinkTargetAt, type LinkTarget } from "./context-detect";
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
  layout: WindowSession;
  format: DocumentExtension;
  readOnly: boolean;
  openFind(replace: boolean): void;
  openSnapshots(): void;
  openFolderSearch(query: string): void;
  /** Follow the link under the pointer: a browser, another document, or a heading in this one. */
  openLinkTarget(target: LinkTarget): void;
  /** Open a synced standalone editor window of this document, landed on the right-clicked offset. */
  cloneToWindowAt(pos: number): void;
  setReadOnly(tabId: TabId, value: boolean): void;
  runPipe(pipe: PipeSummary): void;
  run(action: () => Promise<unknown>, docId?: DocId | null): void;
  notify(message: string): void;
}

function isActiveMenuTarget(ctx: EditorMenuContext): boolean {
  return !ctx.editor.disposed()
    && ctx.editor.activeTabId === ctx.tabId
    && ctx.editor.activeDocId === ctx.docId;
}

function isEditableMenuTarget(ctx: EditorMenuContext): boolean {
  return isActiveMenuTarget(ctx)
    && !ctx.view.state.readOnly
    && ctx.editor.isTabEditable(ctx.tabId);
}

/** Copy, cut and paste, all through the clipboard API so the menu and the keys behave alike. */
function clipboardAction(view: EditorView, kind: "copy" | "cut" | "paste", ctx: EditorMenuContext): () => void {
  return () => {
    if (kind === "paste") {
      void navigator.clipboard.readText().then(text => {
        if (!text || !isEditableMenuTarget(ctx)) return;
        const { from, to } = view.state.selection.main;
        view.dispatch({ changes: { from, to, insert: text }, userEvent: "input.paste" });
      }).catch(error => ctx.notify(String(error)));
      return;
    }
    const { from, to } = view.state.selection.main;
    if (from === to) return;
    const docAtStart = view.state.doc;
    const selected = docAtStart.sliceString(from, to);
    void navigator.clipboard.writeText(selected).then(() => {
      if (kind !== "cut" || !isEditableMenuTarget(ctx)) return;
      if (view.state.doc !== docAtStart || to > view.state.doc.length || view.state.doc.sliceString(from, to) !== selected) return;
      view.dispatch({ changes: { from, to }, userEvent: "delete.cut" });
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
      if (!isEditableMenuTarget(ctx)) return;
      const text = cleanPastedText(raw);
      if (!text) return;
      const { from, to } = view.state.selection.main;
      view.dispatch({ changes: { from, to, insert: text }, userEvent: "input.paste" });
    }).catch(error => ctx.notify(String(error)));
  };
}

/** One selection transform, reported the same way whatever it did. */
function transformRow(view: EditorView, label: string, transform: (text: string) => string, ctx: EditorMenuContext): MenuItem {
  return {
    label,
    run: () => {
      if (!isEditableMenuTarget(ctx)) return;
      if (!formatSelection(view, transform)) ctx.notify(t("选区没有可改的地方", "Nothing to change in the selection"));
    },
  };
}

/** The rows for a selection: the clipboard, the format and typography submenus, then search. */
function selectionRows(ctx: EditorMenuContext): MenuRow[] {
  const { view, format, readOnly, layout } = ctx;
  const state = view.state;
  const selected = state.doc.sliceString(state.selection.main.from, state.selection.main.to);
  // Flat, not a submenu: one or two rows do not earn a second level.
  const search: MenuItem[] = [{ label: t("在当前稿件查找", "Find in this document"), run: () => ctx.openFind(false) }];
  // A window without a bound folder cannot search one, so the row is not offered at all.
  if (layout.folder !== null) {
    search.push({ label: t("在文件夹中搜索", "Search the folder"), run: () => ctx.openFolderSearch(selected) });
  }

  // A read-only viewport cannot be rewritten, so every writing row is simply absent — never greyed.
  if (readOnly) {
    return [{ label: t("复制", "Copy"), shortcut: "Ctrl+C", run: clipboardAction(view, "copy", ctx) }, null, ...search];
  }

  const rows: MenuRow[] = [
    { label: t("剪切", "Cut"), shortcut: "Ctrl+X", run: clipboardAction(view, "cut", ctx) },
    { label: t("复制", "Copy"), shortcut: "Ctrl+C", run: clipboardAction(view, "copy", ctx) },
    { label: t("粘贴", "Paste"), shortcut: "Ctrl+V", run: clipboardAction(view, "paste", ctx) },
    { label: t("纯净粘贴", "Paste without formatting"), shortcut: "Ctrl+Shift+V", run: cleanPasteAction(view, ctx) },
    null,
  ];
  // Markdown wrapping is meaningless in a plain-text manuscript, so `.txt` never sees these rows.
  if (format === "md") {
    rows.push({
      label: t("格式", "Format"),
      // Nine rows plus one rule: the single-level limit of this menu.
      items: [
        transformRow(view, t("加粗", "Bold"), toggleBold, ctx),
        transformRow(view, t("斜体", "Italic"), toggleItalic, ctx),
        transformRow(view, t("删除线", "Strikethrough"), toggleStrikethrough, ctx),
        transformRow(view, t("行内代码", "Inline code"), toggleInlineCode, ctx),
        transformRow(view, t("链接", "Link"), wrapLink, ctx),
        null,
        transformRow(view, t("引用", "Quote"), toggleQuote, ctx),
        transformRow(view, t("代码块", "Code block"), wrapCodeBlock, ctx),
        transformRow(view, t("无序列表", "Bullet list"), toggleBulletList, ctx),
        transformRow(view, t("待办列表", "Task list"), toggleTaskList, ctx),
      ],
    });
  }
  rows.push({
    label: t("中文排版", "Chinese typography"),
    items: [
      transformRow(view, t("合并多余换行", "Collapse extra blank lines"), collapseExtraNewlines, ctx),
      transformRow(view, t("中英文排版与标点规范", "Normalize spacing and punctuation"), normalizeTypographyAndPunctuation, ctx),
    ],
  });
  rows.push(null, ...search);
  // No configured pipe matching this format means no row at all, not a disabled one.
  const pipes = pipesForFormat(format);
  if (pipes.length) {
    rows.push(null, {
      label: t("发送到外部管道", "Send to an external pipe"),
      // The host accepts a dozen pipes in `pipes.json`, but no level of this menu may grow past
      // nine rows, so only the first nine are offered.
      items: pipes.slice(0, menuPipeLimit).map(pipe => ({ label: pipe.name, run: () => ctx.runPipe(pipe) })),
    });
  }
  return rows;
}

/** The rows for a bare caret: seven fixed entries when editable, five when read-only. */
function caretRows(ctx: EditorMenuContext): MenuRow[] {
  const { view, pos, readOnly, tabId, layout } = ctx;
  const state = view.state;
  const rows: MenuRow[] = [];
  const target = detectLinkTargetAt(state, pos, ctx.format);
  if (target?.kind === "external") {
    rows.push(
      { label: t("打开链接", "Open link"), run: () => ctx.openLinkTarget(target) },
      {
        label: t("复制链接", "Copy link"),
        run: () => { void navigator.clipboard.writeText(target.url).catch(error => ctx.notify(String(error))); },
      },
      null,
    );
  } else if (target?.kind === "relative") {
    rows.push(
      { label: t("打开链接的文档", "Open linked document"), run: () => ctx.openLinkTarget(target) },
      null,
    );
  } else if (target?.kind === "anchor") {
    rows.push(
      { label: t("跳到链接的标题", "Jump to linked heading"), run: () => ctx.openLinkTarget(target) },
      null,
    );
  } else {
    const fold = headingFoldStateAt(state, state.doc.lineAt(pos).number);
    if (fold) {
      rows.push({
        label: fold === "folded" ? t("展开本节", "Expand this section") : t("折叠本节", "Collapse this section"),
        run: () => {
          if (!isActiveMenuTarget(ctx)) return;
          const live = view.state;
          toggleHeadingFoldAt(view, live.doc.lineAt(Math.min(pos, live.doc.length)).number);
        },
      }, null);
    }
  }
  const tab = layout.tabs.find(entry => entry.tab_id === tabId);
  // A read-only viewport has nothing to paste into, so those rows never appear at all.
  if (!readOnly) {
    rows.push(
      { label: t("粘贴", "Paste"), shortcut: "Ctrl+V", run: clipboardAction(view, "paste", ctx) },
      { label: t("纯净粘贴", "Paste without formatting"), shortcut: "Ctrl+Shift+V", run: cleanPasteAction(view, ctx) },
    );
  }
  rows.push(
    { label: t("在此位置克隆到新窗口", "Clone to a new window here"), run: () => ctx.cloneToWindowAt(pos) },
    {
      label: tab?.read_only ? t("恢复编辑", "Resume editing") : t("只读阅读", "Read-only reading"),
      run: () => ctx.setReadOnly(tabId, !tab?.read_only),
    },
    { label: readOnly ? t("查找", "Find") : t("查找与替换", "Find and replace"), shortcut: "Ctrl+F", run: () => ctx.openFind(false) },
    { label: t("版本快照", "Snapshots"), run: () => ctx.openSnapshots() },
    {
      label: t("全选", "Select all"),
      shortcut: "Ctrl+A",
      run: () => {
        if (!isActiveMenuTarget(ctx)) return;
        view.dispatch({ selection: { anchor: 0, head: view.state.doc.length } });
      },
    },
  );
  return rows;
}

/**
 * The menu for a right-click at `ctx.pos`.
 *
 * A selection menu opens straight on its first row — the status bar already reports the selection
 * live, so a grey summary line above the rows would only read as a disabled button.
 */
export function editorContextMenu(ctx: EditorMenuContext, x: number, y: number): Menu {
  const { from, to } = ctx.view.state.selection.main;
  if (from === to) return { x, y, items: caretRows(ctx) };
  return { x, y, items: selectionRows(ctx) };
}
