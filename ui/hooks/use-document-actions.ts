/**
 * Everything that changes a document or a window.
 *
 * Saving, renaming, closing, detaching, dropping a tab, opening a neighbour, normalising prose —
 * these are the operations the command catalog, the menus, the drawer, the title bar and the drop
 * handler all reach for. They share one precondition (the pool must exist), one error reporter and
 * one rule about locking, so they live together instead of being threaded through `App`.
 *
 * Every function here is rebuilt on each render and reads the latest props through the closure it
 * closes over; the mutable bits that must be visible from an event handler (`incomingDrops`) are
 * refs the caller owns.
 */
import { useEffect, useRef, useState } from "react";
import { desktop, ipc, type DocId, type DocumentSummary, type SearchHit, type TabDropTarget, type TabId, type WindowSession } from "../ipc";
import { documentExtension, draftSaveName, inferDraftFormat, parentPath, stripExtension, type OutlineItem } from "../formats";
import { t } from "../i18n";
import type { Preferences } from "../preferences";
import { formatChineseProse } from "../text-tools";
import type { TabPool } from "../tabs";
import { moveToLine } from "../editor/reveal";
import type { DrawerFile } from "../drawer";
import type { OverlayStack } from "./use-overlay-stack";

export interface DocumentActionOptions {
  pool: { current: TabPool | null };
  layout: WindowSession | null;
  windows: WindowSession[];
  documents: ReadonlyMap<DocId, DocumentSummary>;
  windowState: { readonly current: WindowSession | null };
  currentPrefs: { readonly current: Preferences };
  overlays: OverlayStack;
  focus(tabId: TabId): void;
  receiveLayout(snapshot: WindowSession): void;
  jumpTarget: { current: { id: TabId; line: number } | null };
  run(action: () => Promise<unknown>, docId?: DocId | null): void;
  notify(message: string): void;
  /** A save that finally succeeded clears the bar that was reporting its failure. */
  noticeCleared(docId: DocId): void;
  /** Filled in here: the session calls it when the OS drops paths on the window. */
  dropPaths: { current: (paths: string[]) => Promise<void> };
}

export function useDocumentActions(options: DocumentActionOptions) {
  const { pool, layout, windows, documents, windowState, currentPrefs, overlays, focus, receiveLayout, jumpTarget, run, notify, noticeCleared, dropPaths } = options;

  function activate(tabId: TabId) {
    if (pool.current!.frozen) return;
    focus(tabId);
    if (windowState.current!.active_tab !== tabId) run(() => ipc.activateTab(tabId));
  }

  function create() {
    if (!layout || pool.current!.frozen) return;
    run(async () => focus(await ipc.createScratch()));
  }

  async function chooseFile() {
    const path = await ipc.choosePath(false);
    if (path) focus(await ipc.openDocument(path));
  }

  async function chooseFolder(showDrawer = true) {
    const folder = await ipc.chooseFolder(windowState.current!.folder);
    if (folder) {
      await ipc.setFolder(folder);
      if (showDrawer) overlays.openDrawer();
    }
  }

  async function bindParent() {
    const path = pool.current!.active?.summary.path;
    if (!path) await chooseFolder();
    else await ipc.setFolder(parentPath(path));
  }

  function save(id: DocId, as = false) {
    run(async () => {
      const current = pool.current!;
      const doc = documents.get(id);
      if (as || doc?.is_draft) {
        const body = doc?.is_draft ? current.bodyFor(id) : undefined;
        const draftText = doc?.is_draft ? body?.toString() ?? (await ipc.readDocument(id)).body : "";
        const preferred = doc?.is_draft ? current.draftFormat(id) ?? inferDraftFormat(draftText) : documentExtension(doc?.path ?? null);
        const stem = doc?.name ? stripExtension(doc.name) : draftSaveName(draftText.split("\n", 1)[0]!);
        const chosen = await ipc.choosePath(true, stem || t("未命名", "Untitled"), preferred);
        if (!chosen) return;
        await current.saveDoc(id, chosen);
      } else {
        await current.saveDoc(id);
        current.showConflict(id);
      }
      noticeCleared(id);
    }, id);
  }

  /** `tabId` addresses a viewport; the document it shows has to be looked up from it. */
  async function rename(tabId: TabId, name: string) {
    const docId = windowState.current?.tabs.find(entry => entry.tab_id === tabId)?.doc_id ?? null;
    if (docId === null) { overlays.cancelRename(); return; }
    const current = pool.current!;
    await current.withLockedDoc(docId, async () => {
      await current.saveDoc(docId, null, false);
      const doc = documents.get(docId);
      const summary = doc?.is_draft ? await ipc.nameDraft(docId, name) : await ipc.rename(docId, name);
      current.updateMetadata(summary);
      if (summary.pending) await current.saveDoc(docId);
    });
    overlays.cancelRename();
    focus(tabId);
  }

  function closeTab(tabId: TabId) {
    const docId = windowState.current!.tabs.find(tab => tab.tab_id === tabId)?.doc_id ?? null;
    run(async () => {
      const current = pool.current!;
      if (current.frozen) return;
      await current.withLockedTab(tabId, async () => {
        await current.save(tabId, null, true, true);
        const next = await ipc.closeTab(tabId);
        if (next.tabs.length === 0 && !next.folder) {
          if (windows.some(window => window.id !== next.id && window.kind === "editor")) await ipc.closeWindow();
          else focus(await ipc.createScratch());
        }
      });
    }, docId);
  }

  function readOnly(tabId: TabId, value: boolean) {
    const docId = windowState.current!.tabs.find(tab => tab.tab_id === tabId)?.doc_id ?? null;
    run(async () => {
      const current = pool.current!;
      await current.withLockedTab(tabId, async () => {
        await current.save(tabId, null, false);
        receiveLayout(await ipc.setReadOnly(tabId, value));
      });
    }, docId);
  }

  /** Open a second viewport of the same document in this window. */
  function cloneTab(tabId: TabId) {
    run(async () => {
      const current = pool.current!;
      await current.save(tabId, null, false);
      receiveLayout(await ipc.cloneTab(tabId));
    });
  }

  async function dropTab(tabId: TabId, target: TabDropTarget) {
    const current = pool.current!;
    await current.withLockedTab(tabId, async () => {
      await current.save(tabId, null, true, true);
      if (target.kind === "merge-into") {
        await ipc.transferTab(tabId, target.window_id, Number.MAX_SAFE_INTEGER);
      } else {
        await ipc.detachTab(tabId, target, currentPrefs.current.inherit_folder);
      }
    });
  }

  async function detach(tabId: TabId) {
    const pos = await desktop.outerPosition();
    await dropTab(tabId, { kind: "detach-at", x: pos.x + 54, y: pos.y + 46 });
  }

  function openElsewhere(tabId: TabId, readOnlyHere: boolean) {
    const tab = windowState.current!.tabs.find(entry => entry.tab_id === tabId);
    if (!tab) return;
    run(async () => {
      await pool.current!.save(tabId, null, false);
      await ipc.newWindow({ kind: "document", doc_id: tab.doc_id, read_only: readOnlyHere, place: pool.current!.placeFor(tabId) ?? tab.place });
    }, tab.doc_id);
  }

  async function openFromDrawer(file: DrawerFile, separate: boolean) {
    overlays.closeDrawer();
    const id = file.document?.id;
    if (separate) {
      if (id !== undefined) {
        await pool.current!.saveDoc(id, null, false);
        const tabId = pool.current!.tabIdForDoc(id);
        const place = tabId !== null ? pool.current!.placeFor(tabId) ?? undefined : undefined;
        await ipc.newWindow({ kind: "document", doc_id: id, read_only: false, place });
      } else await ipc.newWindow({ kind: "path", path: file.path! });
      return;
    }
    if (id !== undefined) {
      const here = windowState.current!.tabs.find(tab => tab.doc_id === id);
      if (here) { activate(here.tab_id); return; }
      const elsewhere = windows.find(window => window.id !== desktop.label && window.tabs.some(tab => tab.doc_id === id));
      if (elsewhere) { await ipc.focusDocument(elsewhere.id, id); return; }
    }
    if (file.relative !== null) focus(await ipc.openWorkspaceDocument(file.relative));
    else if (file.path !== null) focus(await ipc.openDocument(file.path));
    else {
      const changed = await ipc.openExisting(id!);
      const tabId = changed.tabs.find(tab => tab.doc_id === id)?.tab_id;
      if (tabId !== undefined) focus(tabId);
    }
  }

  /** A drop lands in the active window when it is still empty, and opens windows otherwise. */
  dropPaths.current = async paths => {
    const current = pool.current!;
    const here = windowState.current!;
    const visible = current.active;
    let bindHere = here.kind === "editor" && (here.tabs.length === 0 ||
      (here.tabs.length === 1 && visible?.summary.is_draft && visible.editorState.doc.length === 0));
    const classified = await ipc.classifyDrop(paths);
    for (const target of classified) {
      if (target.kind === "document") {
        focus(await ipc.openDocument(target.path));
        bindHere = false;
      } else if (target.kind === "directory") {
        if (bindHere) { await ipc.setFolder(target.path); overlays.openDrawer(); }
        else await ipc.newWindow({ kind: "path", path: target.path });
        bindHere = false;
      }
    }
    const skipped = classified.filter(path => path.kind === "unsupported").length;
    if (skipped) notify(t("已跳过不支持的文件", "Unsupported files skipped") + " · " + skipped);
  };

  function goto(line: number) {
    const current = pool.current!;
    const visible = current.active;
    if (visible) requestAnimationFrame(() => moveToLine(current, visible.tabId, line));
  }

  function jump(item: OutlineItem) {
    const view = pool.current!.view;
    if (item.pos > view.state.doc.length) return;
    overlays.closeDrawer();
    const top = Math.max(0, view.lineBlockAt(item.pos).top - view.scrollDOM.clientHeight * 0.28);
    view.dispatch({ selection: { anchor: item.pos } });
    view.focus();
    view.scrollDOM.scrollTo({ top, behavior: "smooth" });
  }

  async function openHit(hit: SearchHit) {
    const tabId = await ipc.openWorkspaceDocument(hit.relative);
    overlays.closeControl();
    if (pool.current!.activeTabId === tabId) goto(hit.line);
    else jumpTarget.current = { id: tabId, line: hit.line };
  }

  async function checkpoint(id: DocId) {
    await pool.current!.saveDoc(id, null, false);
    await ipc.createRevision(id);
  }

  function reopen() {
    run(async () => {
      const restored = await ipc.reopenClosed();
      if (restored?.id === desktop.label && restored.active_tab !== null) focus(restored.active_tab);
      if (!restored) notify(t("没有最近关闭的标签或窗口", "No recently closed tabs or windows"));
    });
  }

  function openFolder() { run(chooseFolder); }
  function newWindow() { run(() => ipc.newWindow({ kind: "empty" })); }

  async function openAdjacent(direction: number) {
    const id = pool.current!.active?.docId;
    if (id === undefined) return;
    const path = await ipc.adjacentDocument(id, direction);
    if (!path) {
      notify(direction < 0 ? t("已经是同目录第一篇", "Already the first file in this folder")
        : t("已经是同目录最后一篇", "Already the last file in this folder"));
      return;
    }
    focus(await ipc.openDocument(path));
  }

  function formatProse(spaceCjkLatin: boolean) {
    const view = pool.current?.view;
    if (!view) return;
    if (view.state.readOnly) {
      notify(t("只读阅读下无法排版", "Cannot format while reading only"));
      return;
    }
    const body = view.state.doc.toString();
    const formatted = formatChineseProse(body, { spaceCjkLatin });
    if (formatted === body) {
      notify(t("正文已经符合规范", "The text is already normalized"));
      return;
    }
    // One dispatch keeps the whole rewrite a single undo step for Ctrl+Z.
    view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: formatted }, userEvent: "input.format" });
    notify(t("已规范排版，Ctrl+Z 可撤回", "Formatted. Ctrl+Z undoes it"));
  }

  return {
    activate, create, chooseFile, chooseFolder, bindParent, save, rename, closeTab, readOnly, cloneTab,
    dropTab, detach, openElsewhere, openFromDrawer, goto, jump, openHit, checkpoint, reopen,
    openFolder, newWindow, openAdjacent, formatProse,
  };
}

export type DocumentActions = ReturnType<typeof useDocumentActions>;

/** A one-shot confirmation message, cleared after two seconds. */
export function useToast() {
  const timer = useRef<number | undefined>(undefined);
  const [toast, setToast] = useState("");
  function notify(message: string) {
    clearTimeout(timer.current);
    setToast(message);
    timer.current = window.setTimeout(() => setToast(""), 2200);
  }
  useEffect(() => () => clearTimeout(timer.current), []);
  return { toast, notify };
}
