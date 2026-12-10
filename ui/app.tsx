
import { isolateHistory } from "@codemirror/commands";
import { Text } from "@codemirror/state";
import { FileText } from "lucide-react";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type MouseEvent } from "react";
import { buildCommands, moreMenuItems, paletteCommands, type CommandContext } from "./commands/registry";
import { Popup } from "./components/popup-menu";
import { DefaultAppDialog } from "./components/default-app-dialog";
import { StatsPopup, StatusBar } from "./components/status-bar";
import { ConvertCard, DiskConflictBanner, NoticeBanner, RemotePill, ToastNote, type Failure } from "./components/workspace-banners";
import { useDocumentActions, useToast } from "./hooks/use-document-actions";
import { useDocumentExport } from "./hooks/use-document-export";
import { useContextMenus } from "./hooks/use-context-menus";
import { useEvent } from "./hooks/use-event";
import { useHotkeys, useZoom } from "./hooks/use-hotkeys";
import { useOverlayStack } from "./hooks/use-overlay-stack";
import { usePrintExpand } from "./hooks/use-print-expand";
import { useReadingView } from "./hooks/use-reading-view";
import { useWindowSession } from "./hooks/use-window-session";
import { findAnchorLine } from "./editor/context-detect";
import { refreshPipes } from "./editor/pipe-runner";
import { documentExtension, fileName, stripExtension } from "./formats";
import { snapshotDiff } from "./diff";
import { errorText, locale, t } from "./i18n";
import { desktop, ipc, OPEN_DOCUMENT_EVENT, setAssetDocument, type DefaultAppStatus, type DocId, type TabId } from "./ipc";
import { buildTreeRows, type TreeFile, type TreeRow } from "./navigation/folder-tree";
import { WorkspaceOutlineLayer } from "./navigation/workspace-outline-layer";
import { useOutlineWindow } from "./navigation/use-outline-window";
import { useWorkspaceTree } from "./navigation/use-workspace-tree";
import { defaultPrefs, usePreferences, type FontPreset, type Preferences, type StatusMetric } from "./preferences";
import type { ShortcutAction } from "./shortcuts";
import { TabPool } from "./tabs";
import { loadThemes, watchThemes } from "./themes";
import { Titlebar, type TabLabel } from "./titlebar";

const CommandHub = lazy(() => import("./navigation/command-hub").then(module => ({ default: module.CommandHub })));
const FolderSearch = lazy(() => import("./folder-search").then(module => ({ default: module.FolderSearch })));
const Snapshots = lazy(() => import("./snapshots").then(module => ({ default: module.Snapshots })));
const Layouts = lazy(() => import("./layouts").then(module => ({ default: module.Layouts })));
const DeleteFile = lazy(() => import("./delete-file").then(module => ({ default: module.DeleteFile })));
const FindBar = lazy(() => import("./find-bar").then(module => ({ default: module.FindBar })));
// The reader pulls in marked and DOMPurify, so it is only fetched when the reading view opens.
const MarkdownReader = lazy(() => import("./markdown").then(module => ({ default: module.MarkdownReader })));
// Same lazy boundary: a `.txt`-only window never downloads the preview engine at all.
const MarkdownSplit = lazy(() => import("./markdown").then(module => ({ default: module.MarkdownSplit })));

/** Stable empty row list, so a closed hub never pays for building one. */
const noRows: readonly TreeRow[] = [];

/**
 * The editor window.
 *
 * Every concern with its own lifecycle lives in a hook or a component and this function only
 * wires them together: the session (`useWindowSession`), the document actions
 * (`useDocumentActions`), the reading view (`useReadingView`), the overlay stack
 * (`useOverlayStack`), the key dispatcher (`useHotkeys`), the command catalog
 * (`commands/registry`), the status strip, the banners and the popup menu. What is left here is
 * the layout shell and the few joins between them.
 */
export function App() {
  const host = useRef<HTMLDivElement>(null);
  const pool = useRef<TabPool | null>(null);
  const overlays = useOverlayStack();
  /**
   * Whether the reader is on screen, readable from handlers that run outside a render — the
   * outline's jump and the `doc-jump` event both have to route to the reader instead of the
   * editor that it is covering.
   */
  const readingRef = useRef(overlays.reading);
  readingRef.current = overlays.reading;
  /** Filled in by the document actions; the session calls it when paths are dropped on us. */
  const incomingDrops = useRef<(paths: string[]) => Promise<void>>(async () => {});
  const applyEditorPrefs = useCallback((next: Preferences) => pool.current?.setPreferences(next), []);
  const preferences = usePreferences(applyEditorPrefs);
  const { prefs, currentPrefs, receivePrefs, changePreference } = preferences;

  const [notice, setNotice] = useState<Failure | null>(null);
  /** The document whose file on disk the snapshot panel should compare against, if any. */
  const [diskCompare, setDiskCompare] = useState<DocId | null>(null);
  const [focusMode, setFocusMode] = useState(false);
  /** What Windows opens `.txt` and `.md` with today; `null` until the first read lands. */
  const [defaultAppStatus, setDefaultAppStatus] = useState<DefaultAppStatus | null>(null);
  /** Two guards for one background read: never overlap, never touch an unmounted shell. */
  const defaultAppReading = useRef(false);
  const defaultAppAlive = useRef(true);
  /** The term the folder search starts from, seeded by "search the folder for this selection". */
  const [searchSeed, setSearchSeed] = useState("");
  const { toast, notify } = useToast();

  const report = useCallback((error: unknown, docId: DocId | null = null) => {
    const message = errorText(error);
    setNotice(previous => docId === null && previous?.docId != null && message.includes(previous.message)
      ? previous : { message, docId });
  }, []);
  const run = useCallback((action: () => Promise<unknown>, docId: DocId | null = null) => {
    void action().catch(error => report(error, docId));
  }, [report]);
  /** Read-only: the registry is only ever written from the dialog's confirm button. */
  const refreshDefaultAppStatus = useCallback(async () => {
    if (defaultAppReading.current) return;
    defaultAppReading.current = true;
    try {
      const status = await ipc.getDefaultAppStatus();
      if (defaultAppAlive.current) setDefaultAppStatus(status);
    } catch {
      // A read that fails leaves the previous answer in place: the hint must not flicker.
    } finally {
      defaultAppReading.current = false;
    }
  }, []);

  const session = useWindowSession({ host, pool, preferences, dropPaths: incomingDrops, overlays, report, readingRef });
  const { editor, layout, windows, documents, mergePreview, externalDrag, windowState, focus, receiveLayout } = session;

  /** Whether the standalone outline window is on screen; the host owns the answer and broadcasts it. */
  const outlineOpen = useOutlineWindow();
  /**
   * One folder tree for every navigation surface. It is scanned and watched here, above the
   * overlays, so closing the hub never throws the listing or the fold state away.
   */
  const tree = useWorkspaceTree({
    folder: layout?.folder ?? null,
    scan: () => ipc.scanFolder(),
    wait: after => ipc.waitFolderChange(after),
  }, locale);

  /** A preset only takes effect once any installed writing family is cleared. */
  async function chooseFontPreset(preset: FontPreset) {
    if (currentPrefs.current.writing_font) await changePreference("writing_font", "");
    await changePreference("font", preset);
  }

  /* ------------------------------------------------------------------ slices */

  // The shell re-renders on structural changes only; the status bar and the banners subscribe to
  // their own slices, so typing never walks this component.
  const metaRevision = useSyncExternalStore(
    useCallback((receive: () => void) => editor ? editor.subscribeMeta(receive) : () => {}, [editor]),
    useCallback(() => editor ? editor.getMetaRevision() : 0, [editor]),
  );
  const activeId = layout?.active_doc ?? null;
  const activeTabId = layout?.active_tab ?? null;
  const activeSummary = activeId === null ? undefined : documents.get(activeId);
  const activeFormat = editor && activeId !== null ? editor.getFormat(activeId) : ("txt" as const);
  const markdownActive = activeFormat === "md";
  /** 左右对照: only a real `.md` viewport that is not hidden behind the reading overlay. */
  const splitMode = markdownActive && prefs.md_edit_mode === "split" && !overlays.reading;
  const activeTab = layout?.tabs.find(tab => tab.tab_id === activeTabId);
  const active = editor?.active ?? null;
  /**
   * Whether any surface is actually showing the outline: the paper-edge ruler, the standalone
   * outline window, or the CommandHub. With none of them open the hook must not subscribe to the
   * body or the caret, otherwise plain typing re-renders this whole shell.
   */
  const outlineNeeded = prefs.margin_outline || outlineOpen || overlays.control === "hub";
  const outlinePublisher = useRef<(force?: boolean) => void>(() => {});
  /** The headings of the visible document, shared by the margin ruler, the hub and the outline window. */
  /**
   * The heading the reader is actually showing. The caret does not move while the reader scrolls,
   * so the caret-derived `outline.currentIndex` would freeze on whatever line was last edited;
   * while reading, the visible heading wins everywhere the outline is drawn or published.
   */
  /** What the standalone outline window shows as "the document it follows". */
  const activeDocTitle = activeSummary
    ? (activeSummary.path
      ? stripExtension(activeSummary.name ?? fileName(activeSummary.path))
      : activeSummary.name ?? t("未命名草稿", "Untitled draft"))
    : "";
  const diskConflict = useSyncExternalStore(
    useCallback((receive: () => void) => editor ? editor.subscribeConflicts(receive) : () => {}, [editor]),
    useCallback(() => activeId !== null && editor ? editor.conflict(activeId) : undefined, [editor, activeId]),
  );
  /** Unreviewed remote/agent changes on the visible viewport, or `null` when there are none. */
  const remoteChanges = useSyncExternalStore(
    useCallback((receive: () => void) => editor ? editor.subscribeReview(receive) : () => {}, [editor]),
    useCallback(() => activeTabId === null || !editor ? null : editor.getRemoteChanges(activeTabId), [editor, activeTabId]),
  );
  /**
   * The read-only disk comparison handed to the snapshot panel. It is memoised so the panel only
   * re-reads the file when the target document actually changes, and cleared when that panel closes.
   */
  const externalCompare = useMemo(() => diskCompare !== null && diskCompare === activeId
    ? { title: t("磁盘文件", "Disk file"), load: () => ipc.readDocumentDiskBody(diskCompare) }
    : undefined, [diskCompare, activeId]);
  // Leaving the snapshot panel (Esc, switching overlays, closing) always clears disk-compare mode.
  useEffect(() => {
    if (overlays.control !== "snapshots") setDiskCompare(null);
  }, [overlays.control]);
  // Leaving a `.md` tab must never strand the reader over a plain-text document.
  useEffect(() => { if (!markdownActive) overlays.setReading(false); }, [markdownActive, overlays]);
  // A scroll position belongs to one document and one visit: a new tab, or leaving the reader,
  // must not leave a stale heading lit in the outline or published to the outline window.
  // A draft's screenshots live in the host's sandbox, so images resolve against whatever document
  // is visible rather than only against a file that already exists on disk.
  useEffect(() => { setAssetDocument(activeId); }, [activeId]);

  const canMerge = windows.some(window => window.id !== desktop.label);
  /** The reminder only exists while something is actually wrong, and only until it is dismissed. */
  const showDefaultAppHint = Boolean(session.capabilities?.file_association && defaultAppStatus && !defaultAppStatus.all_default && !prefs.suppress_default_app_hint);
  const dirty = Boolean(active && (active.summary.pending || editor!.dirty(active.tabId)));
  const pathLabel = active?.summary.path ?? (active?.summary.is_draft ? t("临时草稿", "Draft") : "");
  const currentWindows = useMemo(
    () => layout ? [...windows.filter(window => window.id !== layout.id), layout] : windows,
    [layout, windows],
  );
  const syncCount = active ? currentWindows.reduce((total, window) =>
    total + window.tabs.filter(tab => tab.doc_id === active.docId).length, 0) : 0;

  /**
   * Follow a relative document link clicked in the reading view or the split preview.
   *
   * The page raises a window event instead of importing the IPC layer, so a `.txt`-only window
   * still never loads the Markdown engine. The newest handler is kept in a ref, so the listener
   * is registered once and never goes stale.
   */
  const followLink = useRef<(path: string, anchor: string | null) => void>(() => {});
  followLink.current = (path, anchor) => {
    if (activeId === null || !editor) return;
    run(async () => {
      const opened = await ipc.openRelativeDocument(activeId, path);
      if (!anchor) return;
      const body = editor.bodyFor(opened)?.toString() ?? (await ipc.readDocument(opened)).body;
      const line = findAnchorLine(body, anchor);
      if (line === null) return;
      await ipc.jumpWindowLine(desktop.label, opened, line);
    }, activeId);
  };
  useEffect(() => {
    const receive = (event: Event) => {
      const detail = (event as CustomEvent<{ path?: unknown; anchor?: unknown }>).detail;
      if (!detail || typeof detail.path !== "string") return;
      followLink.current(detail.path, typeof detail.anchor === "string" ? detail.anchor : null);
    };
    window.addEventListener(OPEN_DOCUMENT_EVENT, receive);
    return () => window.removeEventListener(OPEN_DOCUMENT_EVENT, receive);
  }, []);

  /* ----------------------------------------------------------- window chrome */

  function toggleFocusMode() {
    const next = !focusMode;
    setFocusMode(next);
    void desktop.setFullscreen(next).catch(report);
  }

  useEffect(() => {
    let live = true;
    // Leaving fullscreen by any other means (system shortcut, window manager) keeps the chrome in sync.
    const sync = () => {
      void desktop.isFullscreen().then(value => { if (live) setFocusMode(value); }).catch(() => {});
    };
    window.addEventListener("resize", sync);
    return () => { live = false; window.removeEventListener("resize", sync); };
  }, []);

  usePrintExpand(pool);
  // The host resolves every theme; the stylesheet already painted the first frame, so this only
  // fills in the full token set. A reload from any window re-applies it here too.
  useEffect(() => {
    void loadThemes().catch(report);
    return watchThemes();
  }, [report]);

  const reading = useReadingView({
    pool, reading: overlays.reading, setReading: overlays.setReading,
    setFind: overlays.setFind, markdownActive,
  });
  const documentActions = useDocumentActions({
    pool, layout, windows, documents, windowState, currentPrefs, overlays, readingRef,
    focus, receiveLayout, jumpTarget: session.jumpTarget, run, notify,
    noticeCleared: id => setNotice(previous => previous?.docId === id ? null : previous),
    dropPaths: incomingDrops,
  });
  const {
    activate, create, chooseFile, chooseFolder, bindParent, save, rename, closeTab, readOnly,
    dropTab, detach, openElsewhere, openFile, openInNewWindow, goto, jump, openHit, checkpoint, reopen,
    openFolder, newWindow, openAdjacent, formatProse,
  } = documentActions;

  /* -------------------------------------------------------- menu & shortcuts */

  /** The folder icon and Ctrl+K are one switch: the same hub opens and closes. */
  function toggleHub() {
    if (overlays.control === "hub") overlays.closeControl();
    else overlays.openControl("hub");
  }

  /**
   * The pipe list is read once up front and again whenever this window regains focus, so the
   * right-click menu can be built synchronously from a warm cache and a pipe the user has just
   * configured in `pipes.json` shows up without restarting the application.
   */
  useEffect(() => {
    void refreshPipes();
    const warm = () => void refreshPipes();
    window.addEventListener("focus", warm);
    return () => window.removeEventListener("focus", warm);
  }, []);

  // Coming back from Windows' Default apps is the moment the answer changes, so focus is the
  // refresh signal; the first read covers a cold start.
  useEffect(() => {
    defaultAppAlive.current = true;
    void refreshDefaultAppStatus();
    const onFocus = () => { void refreshDefaultAppStatus(); };
    window.addEventListener("focus", onFocus);
    return () => {
      defaultAppAlive.current = false;
      window.removeEventListener("focus", onFocus);
    };
  }, [refreshDefaultAppStatus]);

  /** Open the folder search already filled with `query`, so it starts without typing. */
  function openFolderSearch(query: string) {
    setSearchSeed(query);
    overlays.openControl("folder-search");
  }

  const contextMenus = useContextMenus({ pool, editor, layout, activeTabId, activeId, activeTab, overlays,
    preferences: prefs, openFolderSearch, run, notify, report, actions: documentActions,
    focus, windowState: session.windowState });

  /**
   * The document id images resolve against. A draft keeps its screenshots in the host's sandbox,
   * so it is just as valid a target as a file on disk.
   */
  const assetDocId = active ? active.docId : null;

  const { printDocument, copyRichHtml, exportHtml } = useDocumentExport({
    editor, markdownActive, reading: overlays.reading, docId: assetDocId, title: activeDocTitle, notify,
  });

  /**
   * Open the standalone outline panel.
   *
   * The panel is a separate WebView that reads the host's cache on its first frame, so the cache
   * is seeded synchronously first — otherwise the panel would open on whatever an earlier
   * document left behind, or on nothing at all.
   */
  function openOutlinePanel(open: () => Promise<unknown>, publish = outlinePublisher.current) {
    if (!outlineOpen) publish(true);
    run(open);
  }

  const actions: Record<ShortcutAction, () => void> = {
    palette: toggleHub,
    settings: () => run(ipc.openSettings),
    folderSearch: () => overlays.openControl("folder-search"),
    scratch: create, window: newWindow,
    close: () => activeTabId === null ? run(ipc.closeWindow) : closeTab(activeTabId),
    reopen, outlineWindow: () => openOutlinePanel(ipc.toggleOutlineWindow), open: () => run(chooseFile),
    // The find bar is not rendered while reading, so opening it there would leave `overlays.find`
    // set and pop the bar up the moment the reader switches back to source editing.
    find: () => { if (!overlays.reading) overlays.openFind(false); },
    replace: () => { if (!overlays.reading) overlays.openFind(true); },
    save: () => { if (activeId !== null) save(activeId); },
    saveAs: () => { if (activeId !== null) save(activeId, true); },
    rename: () => { if (activeTabId !== null) overlays.beginRename(activeTabId); },
    toggleReading: reading.toggle,
  };

  const commandContext: CommandContext = {
    layout: layout!, windows, prefs, activeId, activeTabId, activeTab, activeSummary,
    reading: overlays.reading, markdownActive, canMerge, outlineOpen, actions, run,
    openControl: overlays.openControl, openFolder, changePreference, chooseFontPreset, notify,
    toggleFocusMode, openElsewhere, readOnly, checkpoint, openAdjacent, formatProse,
    detach, openConvert: overlays.openConvert, openDelete: overlays.openDelete,
    toggleReading: reading.toggle,
    copyRichHtml, exportHtml, printDocument,
  };
  // The catalog is rebuilt on every render, exactly like the palette list it replaces.
  const commands = layout ? buildCommands(commandContext) : [];

  function more(event: MouseEvent<HTMLButtonElement>) {
    if (overlays.menu?.kind === "more") { overlays.closeMenu(); return; }
    const location = event.currentTarget.getBoundingClientRect();
    overlays.openMenu({ x: location.right, y: location.bottom, kind: "more", items: moreMenuItems(commands, prefs, outlineOpen) });
  }

  const zoom = useZoom({ currentPrefs, receivePrefs, changePreference, defaultValue: defaultPrefs.text_size, run });
  useHotkeys({
    layout, currentPrefs, overlays, actions, pool, host, zoom,
    toggleFocusMode, openAdjacent: direction => run(() => openAdjacent(direction)), activate,
    print: () => run(printDocument),
  });
  /** Escape falls through to the document: the review pill, then the reader, then the editor. */
  overlays.fallbacks.current = {
    closeRemotePill: () => {
      if (!remoteChanges?.showPill || activeTabId === null) return false;
      pool.current?.clearRemoteChanges(activeTabId);
      return true;
    },
    exitReading: reading.toggle,
    focusEditor: () => pool.current?.view.focus(),
  };

  /* --------------------------------------------------------------- rendering */

  const layoutTabs = layout?.tabs;
  /** How many viewports of each document are open across every window. */
  const viewCounts = useMemo(() => {
    const counts = new Map<DocId, number>();
    for (const window of currentWindows) {
      for (const tab of window.tabs) counts.set(tab.doc_id, (counts.get(tab.doc_id) ?? 0) + 1);
    }
    return counts;
  }, [currentWindows]);
  const hasMultiView = [...viewCounts.values()].some(count => count >= 2);
  // The locator next to a multi-view tab is the caret's line, so it has to follow the caret.
  // `TabPool` already debounces cross-line moves by 130ms, and a single-view window never pays
  // for the subscription at all.
  const [cursorTick, setCursorTick] = useState(0);
  useEffect(() => {
    if (!hasMultiView || !editor) return;
    return editor.subscribeCursor(() => setCursorTick(tick => tick + 1));
  }, [editor, hasMultiView]);
  const tabs = useMemo<TabLabel[]>(() => layoutTabs?.map(tab => {
    const doc = documents.get(tab.doc_id);
    // The locator only earns its place once a document has a second viewport to tell apart.
    const line = (viewCounts.get(tab.doc_id) ?? 0) >= 2 ? editor?.getTabLine(tab.tab_id) ?? null : null;
    return {
      id: tab.tab_id, docId: tab.doc_id,
      name: doc?.name ?? (doc?.is_draft ? t("未命名草稿", "Untitled draft") : t("正在读取…", "Loading…")),
      path: doc?.path ?? null, draft: doc?.is_draft ?? false,
      format: doc ? (doc.is_draft ? editor?.getFormat(doc.id) ?? "txt" : documentExtension(doc.path)) : null,
      dirty: Boolean(doc?.pending || editor?.dirty(tab.tab_id)), readOnly: tab.read_only,
      viewHint: line === null ? undefined : "L" + line,
    };
  }) ?? [], [layoutTabs, documents, editor, metaRevision, prefs.language, viewCounts, cursorTick]);

  const titlebarActions = {
    activate: useEvent(activate),
    closeTab: useEvent(closeTab),
    create: useEvent(create),
    folderTrigger: useEvent(toggleHub),
    togglePinned: useEvent(() => run(() => ipc.pin(!layout!.pinned))),
    more: useEvent(more),
    tabMenu: useEvent(contextMenus.tabMenu),
    beginRename: overlays.beginRename,
    cancelRename: useEvent(overlays.cancelRename),
    rename: useEvent(rename),
    reorder: useEvent(async (tabId: TabId, position: number) => { await ipc.moveTab(tabId, position); }),
    drop: useEvent(dropTab),
    closeWindow: useEvent(() => run(ipc.closeWindow)),
    report,
  };

  /** Only the open hub pays for the row list; the tree itself stays warm either way. */
  const rows = useMemo(() => layout && overlays.control === "hub"
    ? buildTreeRows({
      tree, documents, windows: currentWindows, selfWindow: desktop.label, activeDoc: activeId,
      recentDocuments: prefs.recent_documents, locale,
    })
    : noRows, [layout, overlays.control, tree, documents, currentWindows, activeId, prefs.recent_documents, prefs.language]);

  // Only the reader needs the whole body as a string, so it is subscribed lazily and the string
  // is memoised on the Text identity to keep useSyncExternalStore cheap.
  const bodyCache = useRef<{ source: unknown; text: string }>({ source: null, text: "" });
  const readerBody = useSyncExternalStore(
    useCallback((receive: () => void) => (overlays.reading && editor ? editor.subscribeBody(receive) : () => {}), [editor, overlays.reading]),
    useCallback(() => {
      const source = overlays.reading && editor ? editor.getBody() : null;
      if (bodyCache.current.source !== source) bodyCache.current = { source, text: source ? String(source) : "" };
      return bodyCache.current.text;
    }, [editor, overlays.reading]),
  );
  const toggleMdMode = useCallback(() => run(() => changePreference("md_edit_mode", prefs.md_edit_mode === "split" ? "live" : "split")), [run, changePreference, prefs.md_edit_mode]);
  const resumeTabEditing = useCallback((tabId: TabId) => readOnly(tabId, false), [readOnly]);
  const toggleTypewriter = useCallback(() => run(() => changePreference("typewriter", !prefs.typewriter)), [run, changePreference, prefs.typewriter]);
  const toggleDraftFormat = useCallback((docId: DocId) => editor?.toggleDraftFormat(docId), [editor]);
  const closeHub = overlays.closeControl;
  const openTreeFile = useCallback((file: TreeFile) => { closeHub(); run(() => openFile(file), file.document?.id ?? null); }, [closeHub, run, openFile]);
  const openTreeInNewWindow = useCallback((file: TreeFile, readOnlyFile: boolean) => {
    closeHub(); run(() => openInNewWindow(file, readOnlyFile), file.document?.id ?? null);
  }, [closeHub, run, openInNewWindow]);
  const createTreeFile = useCallback(async (name: string, relativeDir: string) => {
    focus(await ipc.createFile(name, relativeDir)); closeHub();
  }, [focus, closeHub]);
  const bindTreeFolder = useCallback(() => run(chooseFolder), [run, chooseFolder]);
  const bindParentFolder = useCallback(() => run(bindParent), [run, bindParent]);
  const treeProps = useMemo(() => ({
    tree, documents, windows: currentWindows, selfWindow: desktop.label, activeDoc: activeId,
    recentDocuments: prefs.recent_documents, locale, open: openTreeFile,
    openInNewWindow: openTreeInNewWindow, createFile: createTreeFile, bindFolder: bindTreeFolder,
    bindParent: activeSummary?.path ? bindParentFolder : undefined, report,
  }), [tree, documents, currentWindows, activeId, prefs.recent_documents, prefs.language, openTreeFile,
    openTreeInNewWindow, createTreeFile, bindTreeFolder, activeSummary?.path, bindParentFolder, report]);

  return (
    <WorkspaceOutlineLayer body={editor} format={activeFormat} enabled={outlineNeeded} reading={overlays.reading}
      docId={activeId} docTitle={activeDocTitle} open={outlineOpen} margin={prefs.margin_outline}
      suppressed={outlineOpen} avoidTop={Boolean(overlays.find) || overlays.reading}
      avoidBottom={Boolean(notice) || Boolean(diskConflict) || (!overlays.reading && Boolean(remoteChanges?.showPill))}
      jump={jump} openOutline={() => openOutlinePanel(ipc.openOutlineWindow)}>
    {({ effectiveOutline, setReaderLine, publishNow }) => {
    outlinePublisher.current = publishNow;
    return (
    <main className={"shell" + (externalDrag ? " os-drop" : "") + (focusMode ? " focus-mode" : "")}
      onPointerDown={event => {
        const target = event.target as Element;
        if (overlays.menu && !target.closest(".popup,.title-actions")) overlays.closeMenu();
        if (overlays.statsOpen && !target.closest(".stats-popup,.word-count")) overlays.closeStats();
      }}>
      {focusMode && <button type="button" className="focus-exit" data-chrome onClick={toggleFocusMode}
        aria-label={t("退出专注（F11）", "Exit focus (F11)")}>{t("退出专注（F11）", "Exit focus (F11)")}</button>}
      {layout ? <Titlebar tabs={tabs} active={layout.active_tab} pinned={layout.pinned}
        folder={layout.folder} hubOpen={overlays.control === "hub"}
        shortcuts={prefs.shortcuts} frozen={editor!.frozen} mergePreview={mergePreview} renaming={overlays.renaming}
        showDefaultAppHint={showDefaultAppHint} openDefaultApp={overlays.openDefaultApp}
        {...titlebarActions} />
        : <header className="titlebar starting" data-tauri-drag-region data-chrome>{t("泉涌", "QuanY")}</header>}
      <section className={"workspace" + (splitMode ? " md-split" : "")}>
        <div className={"writing" + (!active ? " writing-empty" : "")} ref={host} onContextMenu={contextMenus.editorMenu} />
        {/* Filled only while printing a Markdown page; `print.css` swaps it in for `.writing`. */}
        <div id="md-print-sheet" aria-hidden="true" />
        {splitMode && active && editor && (
          <Suspense fallback={null}>
            <MarkdownSplit key={active.tabId} editor={editor} docId={active.docId} />
          </Suspense>
        )}
        {layout && !layout.tabs.length && <button className="empty-editor" data-chrome type="button" onClick={create}><FileText />{t("新建草稿", "New draft")}</button>}
        {overlays.reading && markdownActive && active && (
          <Suspense fallback={null}>
            <MarkdownReader key={active.tabId} body={readerBody} docId={active.docId} scrollFraction={reading.scroll.current}
              shortcut={prefs.shortcuts.toggleReading} outlineOpen={outlineOpen}
              onToggleOutline={() => openOutlinePanel(ipc.toggleOutlineWindow, publishNow)}
              onActiveLineChange={setReaderLine}
              exit={reading.toggle} />
          </Suspense>
        )}
        {/* The paper-edge ruler stays during the reading view — the reader needs it most — but
            steps below the reader's toolbar and above any bottom banner. */}
        <Suspense fallback={null}>
          {overlays.control === "snapshots" && active && <Snapshots key={active.docId} docId={active.docId}
            body={editor!} readOnly={editor!.view.state.readOnly}
            externalCompare={externalCompare}
            mark={async label => {
              // A named milestone is pinned; an unnamed one keeps the ordinary manual defaults.
              await pool.current!.saveDoc(active.docId, null, false);
              await ipc.createRevision(active.docId, label, "manual", true);
            }}
            restore={body => {
              const view = editor!.view;
              view.dispatch({ changes: snapshotDiff(view.state.doc, Text.of(body.split("\n"))), annotations: isolateHistory.of("full"), userEvent: "input.restore" });
            }} close={() => { setDiskCompare(null); overlays.closeControl(); }} />}
          {overlays.control === "layouts" && <Layouts close={overlays.closeControl} />}
          {overlays.find && active && !overlays.reading && <FindBar view={editor!.view} request={overlays.find} close={overlays.closeFind}
            subscribeBody={editor!.subscribeBody} subscribeMeta={editor!.subscribeMeta} tabId={activeTabId} />}
        </Suspense>
        {overlays.convert !== null && <ConvertCard docId={overlays.convert} editor={editor!} run={run} save={save} close={overlays.closeConvert} />}
        {diskConflict && <DiskConflictBanner conflict={diskConflict} editor={editor!} run={run} save={save}
          compare={() => { setDiskCompare(diskConflict.doc_id); overlays.showControl("snapshots"); }}
          dismiss={() => editor!.dismissConflict(diskConflict.doc_id)} />}
        {notice && !diskConflict && <NoticeBanner notice={notice} editor={editor!} run={run} save={save} close={() => setNotice(null)} />}
        {toast && <ToastNote message={toast} />}
        {remoteChanges?.showPill && !overlays.reading && activeTabId !== null && (
          <RemotePill changes={remoteChanges} editor={editor!} tabId={activeTabId} docId={activeId}
            readOnly={Boolean(active?.readOnly)} run={run}
            compare={() => { setDiskCompare(null); overlays.showControl("snapshots"); }} />
        )}
      </section>
      {editor && <StatusBar editor={editor} active={active} metric={prefs.status_metric} goal={prefs.daily_word_goal} activeFormat={activeFormat}
        markdownActive={markdownActive} mdEditMode={prefs.md_edit_mode} reading={overlays.reading} dirty={dirty}
        typewriter={prefs.typewriter}
        syncCount={syncCount} pathLabel={pathLabel}
        toggleReadingHint={prefs.shortcuts.toggleReading} statsOpen={overlays.statsOpen}
        onToggleReading={reading.toggle} onToggleMdMode={toggleMdMode} onResumeEditing={resumeTabEditing}
        onToggleTypewriter={toggleTypewriter}
        onConvert={overlays.openConvert} onToggleDraftFormat={toggleDraftFormat}
        onToggleStats={overlays.toggleStats} />}
      {overlays.statsOpen && editor && <StatsPopup editor={editor} metric={prefs.status_metric}
        goal={prefs.daily_word_goal}
        setGoal={next => run(() => changePreference("daily_word_goal", next))}
        chooseMetric={(next: StatusMetric) => run(() => changePreference("status_metric", next))} close={overlays.closeStats} />}
      {overlays.menu && <Popup menu={overlays.menu} close={overlays.closeMenu} />}
      <Suspense fallback={null}>
        {layout && editor && overlays.control === "hub" && (
          <CommandHub rows={rows} commands={paletteCommands(commands, prefs)} body={editor} outline={effectiveOutline}
            goto={goto} jump={jump} close={overlays.closeControl}
            chooseFolder={() => run(chooseFolder)}
            unbindFolder={() => run(() => ipc.setFolder(null))}
            openFolderSearch={() => overlays.openControl("folder-search")}
            treeProps={treeProps} />
        )}
        {layout && overlays.control === "folder-search" && <FolderSearch key={searchSeed} folder={layout.folder} initialQuery={searchSeed}
          choose={chooseFolder} browse={() => overlays.openControl("hub")} open={openHit} close={overlays.closeControl}
          flushBeforeReplace={() => editor ? editor.flushAllDirty() : Promise.resolve()} />}
        {overlays.deleteTarget && <DeleteFile target={overlays.deleteTarget}
          close={overlays.closeDelete} confirm={() => {
            // Only the command catalog opens this, and it always carries an open document id.
            const target = overlays.deleteTarget!;
            return target.id === null
              ? Promise.reject(new Error(t("文件路径已失效。", "The file path is no longer available.")))
              : ipc.deleteDocument(target.id, target.path);
          }} />}
        {overlays.defaultAppOpen && <DefaultAppDialog
          status={defaultAppStatus}
          suppressHint={prefs.suppress_default_app_hint}
          onRefresh={refreshDefaultAppStatus}
          onSetSuppressHint={suppress => changePreference("suppress_default_app_hint", suppress)}
          onApply={async (txt, md) => {
            const result = await ipc.applyDefaultApps(txt, md);
            setDefaultAppStatus(result.status);
            return result;
          }}
          close={overlays.closeDefaultApp} />}
      </Suspense>
    </main>
    );
    }}
    </WorkspaceOutlineLayer>
  );
}
