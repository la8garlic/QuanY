/**
 * The window's overlay stack.
 *
 * Every transient surface — the navigation hub, folder search, snapshots, layouts, find bar,
 * menu, UTF-8 confirmation, delete confirmation, the default-app dialog, rename field, word-count
 * popover and the reading view — used to be eight loose `useState` hooks in `App`, with a
 * ten-branch `if/else if` chain deciding what Escape closes first. They live here together so the
 * mutual exclusion and that priority chain have exactly one definition.
 */
import { useCallback, useRef, useState } from "react";
import type { DeleteFileTarget } from "../delete-file";
import type { FindRequest } from "../find-bar";
import type { DocId, TabId } from "../ipc";
import type { Menu } from "../components/popup-menu";

/** The full-window control panels that share one slot. */
export type WorkspaceControl = "hub" | "folder-search" | "snapshots" | "layouts";

/** Escape fallbacks that only the document actions know how to perform. */
export interface OverlayFallbacks {
  /** Close the remote-review pill when one is on screen; returns true when it did. */
  closeRemotePill(): boolean;
  /** Leave the reading view and return focus to the editor. */
  exitReading(): void;
  /** Put the caret back in the editor after an overlay closed. */
  focusEditor(): void;
}

const noFallbacks: OverlayFallbacks = {
  closeRemotePill: () => false,
  exitReading: () => {},
  focusEditor: () => {},
};

export function useOverlayStack() {
  const [control, setControl] = useState<WorkspaceControl | null>(null);
  const [find, setFind] = useState<FindRequest | null>(null);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [convert, setConvert] = useState<DocId | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<DeleteFileTarget | null>(null);
  const [defaultAppOpen, setDefaultAppOpen] = useState(false);
  const [renaming, setRenaming] = useState<TabId | null>(null);
  const [statsOpen, setStatsOpen] = useState(false);
  const [reading, setReading] = useState(false);
  const fallbacks = useRef<OverlayFallbacks>(noFallbacks);

  /** Opening any control panel closes the menu and the find bar first. */
  const openControl = useCallback((next: WorkspaceControl) => {
    setMenu(null);
    setFind(null);
    setControl(previous => previous === next ? null : next);
  }, []);

  /** Shows a control panel without toggling it off if it is already open. */
  const showControl = useCallback((next: WorkspaceControl) => {
    setMenu(null);
    setFind(null);
    setControl(next);
  }, []);

  /** Closing a full-window panel always hands the caret back to the editor. */
  const closeControl = useCallback(() => {
    setControl(null);
    requestAnimationFrame(() => fallbacks.current.focusEditor());
  }, []);
  const openMenu = useCallback((next: Menu) => setMenu(next), []);
  const closeMenu = useCallback(() => setMenu(null), []);
  const openConvert = useCallback((id: DocId) => setConvert(id), []);
  const closeConvert = useCallback(() => setConvert(null), []);
  const openDelete = useCallback((target: DeleteFileTarget) => setDeleteTarget(target), []);
  const closeDelete = useCallback(() => {
    setDeleteTarget(null);
    requestAnimationFrame(() => fallbacks.current.focusEditor());
  }, []);
  const openDefaultApp = useCallback(() => setDefaultAppOpen(true), []);
  /** Same hand-back as `closeDelete`: the caret returns to the editor, never to the title bar. */
  const closeDefaultApp = useCallback(() => {
    setDefaultAppOpen(false);
    requestAnimationFrame(() => fallbacks.current.focusEditor());
  }, []);
  const beginRename = useCallback((tabId: TabId) => setRenaming(tabId), []);
  const cancelRename = useCallback(() => setRenaming(null), []);
  const toggleStats = useCallback(() => setStatsOpen(value => !value), []);
  const closeStats = useCallback(() => setStatsOpen(false), []);
  const closeFind = useCallback(() => {
    setFind(null);
    fallbacks.current.focusEditor();
  }, []);

  /** The find bar reuses its state so a second Ctrl+F starts from the previous query. */
  const openFind = useCallback((replace: boolean) => {
    setControl(null);
    setFind(previous => ({ replace, sequence: (previous?.sequence ?? 0) + 1 }));
  }, []);

  /**
   * One Escape resolution order for every surface.
   *
   * A full-window control (the hub, folder search) handles Escape itself before this runs, and
   * the layout panel swallows it; everything else unwinds from the topmost surface down.
   */
  const escape = useCallback((): boolean => {
    // The default-app dialog is not handled here: `use-hotkeys` swallows the key while it is open
    // and the native `<dialog>` cancel event runs its own `dismiss`, which is also the only place
    // the "don't remind me" preference is persisted. Escaping in two places would skip that write.
    if (menu) { setMenu(null); return true; }
    if (convert !== null) { setConvert(null); return true; }
    if (renaming !== null) { setRenaming(null); return true; }
    if (control === "snapshots") { closeControl(); return true; }
    if (find) { setFind(null); fallbacks.current.focusEditor(); return true; }
    if (statsOpen) { setStatsOpen(false); return true; }
    // Nothing else is open, so Esc belongs to the review pill whenever one is actually on screen.
    if (!reading && fallbacks.current.closeRemotePill()) return true;
    // The reader's lightbox closes itself on Esc and stops the event, so reaching here means
    // no overlay is open and leaving the reading view is what the key should do.
    if (reading) { fallbacks.current.exitReading(); return true; }
    return false;
  }, [closeControl, menu, convert, renaming, control, find, statsOpen, reading]);

  return {
    control, openControl, showControl, closeControl,
    find, openFind, closeFind, setFind,
    menu, openMenu, closeMenu,
    convert, openConvert, closeConvert,
    deleteTarget, openDelete, closeDelete,
    defaultAppOpen, openDefaultApp, closeDefaultApp,
    renaming, beginRename, cancelRename,
    statsOpen, toggleStats, closeStats,
    reading, setReading,
    escape,
    fallbacks,
  };
}

export type OverlayStack = ReturnType<typeof useOverlayStack>;
