
import { isolateHistory } from "@codemirror/commands";
import { FileText } from "lucide-react";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type MouseEvent } from "react";
import { buildCommands, moreMenuItems, paletteCommands, type CommandContext } from "./commands/registry";
import { Popup } from "./components/popup-menu";
import { StatsPopup, StatusBar } from "./components/status-bar";
import { ConvertCard, DiskConflictBanner, NoticeBanner, RemotePill, ToastNote, type Failure } from "./components/workspace-banners";
import { useDocumentActions, useToast } from "./hooks/use-document-actions";
import { useEvent } from "./hooks/use-event";
import { useHotkeys, useZoom } from "./hooks/use-hotkeys";
import { useOverlayStack } from "./hooks/use-overlay-stack";
import { usePrintExpand } from "./hooks/use-print-expand";
import { useReadingView } from "./hooks/use-reading-view";
import { useWindowSession } from "./hooks/use-window-session";
import { editorContextMenu } from "./editor/editor-context-menu";
import { refreshPipes, runSelectionPipe } from "./editor/pipe-runner";
import { documentExtension, fileName } from "./formats";
import { errorText, locale, t } from "./i18n";
import { desktop, ipc, type DocId, type TabId } from "./ipc";
import { buildTreeRows, type TreeRow } from "./navigation/folder-tree";
import { MarginOutline } from "./navigation/margin-outline";
import { hasAuxWindows, useAuxWindows } from "./navigation/use-aux-windows";
import { useOutline, usePublishOutline } from "./navigation/use-outline";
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
  /** Filled in by the document actions; the session calls it when paths are dropped on us. */
  const incomingDrops = useRef<(paths: string[]) => Promise<void>>(async () => {});
  const applyEditorPrefs = useCallback((next: Preferences) => pool.current?.setPreferences(next), []);
  const preferences = usePreferences(applyEditorPrefs);
  const { prefs, currentPrefs, receivePrefs, changePreference } = preferences;

  const [notice, setNotice] = useState<Failure | null>(null);
  const [focusMode, setFocusMode] = useState(false);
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

  const session = useWindowSession({ host, pool, preferences, dropPaths: incomingDrops, overlays, report });
  const { editor, layout, windows, documents, mergePreview, externalDrag, windowState, focus, receiveLayout } = session;

  /** Which panels are torn out right now; the host owns the answer and broadcasts it. */
  const aux = useAuxWindows();
  const hasAux = hasAuxWindows(aux);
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
  /** How the editor names the visible document; a reference card quotes it as its source. */
  const activeLabel = activeSummary?.name
    ?? (activeSummary?.path ? fileName(activeSummary.path) : t("未命名草稿", "Untitled draft"));
  /** The headings of the visible document, shared by the margin ruler, the hub and the outline panel. */
  const outline = useOutline(editor ?? null, activeFormat);
  usePublishOutline(outline, activeId, aux.outline);
  const diskConflict = useSyncExternalStore(
    useCallback((receive: () => void) => editor ? editor.subscribeConflicts(receive) : () => {}, [editor]),
    useCallback(() => activeId !== null && editor ? editor.conflict(activeId) : undefined, [editor, activeId]),
  );
  /** Unreviewed remote/agent changes on the visible viewport, or `null` when there are none. */
  const remoteChanges = useSyncExternalStore(
    useCallback((receive: () => void) => editor ? editor.subscribeReview(receive) : () => {}, [editor]),
    useCallback(() => activeTabId === null || !editor ? null : editor.getRemoteChanges(activeTabId), [editor, activeTabId]),
  );
  // Leaving a `.md` tab must never strand the reader over a plain-text document.
  useEffect(() => { if (!markdownActive) overlays.setReading(false); }, [markdownActive, overlays]);

  const canMerge = windows.some(window => window.id !== desktop.label && window.kind === "editor");
  const dirty = Boolean(active && (active.summary.pending || editor!.dirty(active.tabId)));
  const pathLabel = active?.summary.path ?? (active?.summary.is_draft ? t("临时草稿", "Draft") : "");
  const currentWindows = useMemo(
    () => layout ? [...windows.filter(window => window.id !== layout.id), layout] : windows,
    [layout, windows],
  );
  const syncCount = active ? currentWindows.reduce((total, window) =>
    total + window.tabs.filter(tab => tab.doc_id === active.docId).length, 0) : 0;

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
  const {
    activate, create, chooseFile, chooseFolder, bindParent, save, rename, closeTab, readOnly, cloneTab,
    dropTab, detach, openElsewhere, openFile, openReference, goto, jump, openHit, checkpoint, reopen,
    openFolder, newWindow, openAdjacent, formatProse,
  } = useDocumentActions({
    pool, layout, windows, documents, windowState, currentPrefs, overlays,
    focus, receiveLayout, jumpTarget: session.jumpTarget, run, notify,
    noticeCleared: id => setNotice(previous => previous?.docId === id ? null : previous),
    dropPaths: incomingDrops,
  });

  /* -------------------------------------------------------- menu & shortcuts */

  /** The folder capsule and Ctrl+B: the hub, unless the folder already lives in its own window. */
  function folderTrigger() {
    if (overlays.control === "hub") { overlays.closeControl(); return; }
    if (aux.directory) { run(() => ipc.openToolWindow("directory")); return; }
    overlays.openControl("hub");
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

  /** Open the folder search already filled with `query`, so it starts without typing. */
  function openFolderSearch(query: string) {
    setSearchSeed(query);
    overlays.openControl("folder-search");
  }

  /**
   * The editor's right-click menu.
   *
   * `posAtCoords` says where the pointer is without moving the caret, so right-clicking a link
   * offers to open it without disturbing a selection made elsewhere. The pipe list is refreshed
   * before the menu is built, so the pipe submenu is already there on the very first right-click.
   */
  function editorMenu(event: MouseEvent<HTMLDivElement>) {
    event.preventDefault();
    const view = pool.current?.view;
    const tabId = activeTabId, docId = activeId;
    if (!editor || !view || !layout || tabId === null || docId === null) return;
    const pos = view.posAtCoords({ x: event.clientX, y: event.clientY }) ?? view.state.selection.main.head;
    const x = event.clientX, y = event.clientY;
    void refreshPipes().then(() => overlays.openMenu(editorContextMenu({
      editor, view, pos, tabId, docId, label: activeLabel, layout,
      format: editor.getFormat(docId), readOnly: view.state.readOnly,
      openFind: replace => overlays.openFind(replace),
      openSnapshots: () => overlays.openControl("snapshots"),
      openFolderSearch,
      // The comparison window lands exactly on the right-clicked offset rather than on the caret.
      openReferenceAt: at => run(() => ipc.openReferenceWindow({
        doc_id: docId, target_window: desktop.label,
        place: { cursor_start: at, cursor_end: at, scroll_top: 0, scroll_pos: at },
      }), docId),
      setReadOnly: (id, value) => readOnly(id, value),
      openReferenceCard: (title, excerpt, sourceDoc, line) =>
        run(() => ipc.openReferenceCard(title, excerpt, sourceDoc, line), docId),
      runPipe: pipe => void runSelectionPipe({
        editor, view, tabId, docId, pipe, notify, report: error => report(error, docId),
      }),
      run, notify,
    }, x, y)));
  }

  const actions: Record<ShortcutAction, () => void> = {
    palette: () => overlays.openControl("hub"),
    settings: () => run(ipc.openSettings),
    folderSearch: () => overlays.openControl("folder-search"),
    scratch: create, window: newWindow,
    close: () => activeTabId === null ? run(ipc.closeWindow) : closeTab(activeTabId),
    reopen, drawer: folderTrigger, open: () => run(chooseFile),
    find: () => overlays.openFind(false), replace: () => overlays.openFind(true),
    save: () => { if (activeId !== null) save(activeId); },
    saveAs: () => { if (activeId !== null) save(activeId, true); },
    rename: () => { if (activeTabId !== null) overlays.beginRename(activeTabId); },
    toggleReading: reading.toggle,
  };

  const commandContext: CommandContext = {
    layout: layout!, windows, prefs, activeId, activeTabId, activeTab, activeSummary,
    reading: overlays.reading, markdownActive, canMerge, hasAux, actions, run,
    openControl: overlays.openControl, openFolder, changePreference, chooseFontPreset,
    toggleFocusMode, cloneTab, readOnly, checkpoint, openAdjacent, formatProse,
    detach, openConvert: overlays.openConvert, openDelete: overlays.openDelete,
    toggleReading: reading.toggle,
  };
  // The catalog is rebuilt on every render, exactly like the palette list it replaces.
  const commands = layout ? buildCommands(commandContext) : [];

  function tabMenu(event: MouseEvent<HTMLDivElement>, tab: TabLabel) {
    event.preventDefault();
    const tabId = tab.id;
    const docId = tab.docId;
    overlays.openMenu({ x: event.clientX, y: event.clientY, items: [
      { label: t("重命名", "Rename"), shortcut: prefs.shortcuts.rename, run: () => overlays.beginRename(tabId) },
      { label: t("克隆标签（新视口）", "Clone tab (new view)"), run: () => cloneTab(tabId) },
      { label: t("独立成窗", "Detach to window"), disabled: layout!.tabs.length < 2, run: () => run(() => detach(tabId), docId) },
      { label: t("在新窗口同步打开", "Open a synced copy"), run: () => openElsewhere(tabId, tab.readOnly) },
      { label: tab.readOnly ? t("恢复编辑", "Resume editing") : t("只读阅读", "Read-only reading"), run: () => readOnly(tabId, !tab.readOnly) },
      { label: t("在资源管理器中显示", "Show in Explorer"), disabled: !tab.path, run: () => run(() => ipc.reveal(docId), docId) },
      null,
      { label: t("关闭标签", "Close tab"), shortcut: prefs.shortcuts.close, run: () => closeTab(tabId) },
      { label: t("关闭其他标签", "Close other tabs"), disabled: layout!.tabs.length < 2, run: () => run(async () => {
        const others = windowState.current!.tabs.filter(entry => entry.tab_id !== tabId);
        await ipc.activateTab(tabId);
        for (const other of others) {
          await pool.current!.withLockedTab(other.tab_id, async () => {
            await pool.current!.save(other.tab_id, null, true, true);
            await ipc.closeTab(other.tab_id);
          });
        }
        focus(tabId);
      }) },
    ] });
  }

  function more(event: MouseEvent<HTMLButtonElement>) {
    if (overlays.menu?.kind === "more") { overlays.closeMenu(); return; }
    const location = event.currentTarget.getBoundingClientRect();
    overlays.openMenu({ x: location.right, y: location.bottom, kind: "more", items: moreMenuItems(commands, prefs) });
  }

  const zoom = useZoom({ currentPrefs, receivePrefs, changePreference, defaultValue: defaultPrefs.text_size, run });
  useHotkeys({
    layout, currentPrefs, overlays, actions, pool, host, zoom,
    toggleFocusMode, openAdjacent: direction => run(() => openAdjacent(direction)), activate,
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
      format: doc ? editor?.getFormat(doc.id) ?? documentExtension(doc.path) : null,
      dirty: Boolean(doc?.pending || editor?.dirty(tab.tab_id)), readOnly: tab.read_only,
      viewHint: line === null ? undefined : "L" + line,
    };
  }) ?? [], [layoutTabs, documents, editor, metaRevision, prefs.language, viewCounts, cursorTick]);

  const titlebarActions = {
    activate: useEvent(activate),
    closeTab: useEvent(closeTab),
    create: useEvent(create),
    folderTrigger: useEvent(folderTrigger),
    palette: useEvent(actions.palette),
    togglePinned: useEvent(() => run(() => ipc.pin(!layout!.pinned))),
    more: useEvent(more),
    tabMenu: useEvent(tabMenu),
    beginRename: overlays.beginRename,
    cancelRename: useEvent(overlays.cancelRename),
    rename: useEvent(rename),
    reorder: useEvent(async (tabId: TabId, position: number) => { await ipc.moveTab(tabId, position); }),
    drop: useEvent(dropTab),
    closeWindow: useEvent(() => run(ipc.closeWindow)),
    resetPure: useEvent(() => run(ipc.resetPureLayout)),
    report,
  };

  /** Only the open hub pays for the row list; the tree itself stays warm either way. */
  const rows = layout && overlays.control === "hub"
    ? buildTreeRows({ tree, documents, windows: currentWindows, selfWindow: desktop.label, activeDoc: activeId, locale })
    : noRows;

  // Only the reader needs the whole body as a string, so it is subscribed lazily and the string
  // is memoised on the Text identity to keep useSyncExternalStore cheap.
  const bodyCache = useRef<{ source: unknown; text: string }>({ source: null, text: "" });
  const readerBody = useSyncExternalStore(
    useCallback((receive: () => void) => (editor ? editor.subscribeBody(receive) : () => {}), [editor]),
    useCallback(() => {
      const source = overlays.reading && editor ? editor.getBody() : null;
      if (bodyCache.current.source !== source) bodyCache.current = { source, text: source ? String(source) : "" };
      return bodyCache.current.text;
    }, [editor, overlays.reading]),
  );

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
        folder={layout.folder} hubOpen={overlays.control === "hub"} auxDirectory={aux.directory} hasAux={hasAux}
        shortcuts={prefs.shortcuts} frozen={editor!.frozen} mergePreview={mergePreview} renaming={overlays.renaming}
        {...titlebarActions} />
        : <header className="titlebar starting" data-tauri-drag-region data-chrome>{t("泉涌", "QuanY")}</header>}
      <section className={"workspace" + (splitMode ? " md-split" : "")}>
        <div className={"writing" + (!active ? " writing-empty" : "")} ref={host} onContextMenu={editorMenu} />
        {splitMode && active && editor && (
          <Suspense fallback={null}>
            <MarkdownSplit editor={editor} docId={active.summary.is_draft ? null : active.docId} />
          </Suspense>
        )}
        {layout && !layout.tabs.length && <button className="empty-editor" data-chrome type="button" onClick={create}><FileText />{t("新建草稿", "New draft")}</button>}
        {overlays.reading && markdownActive && active && (
          <Suspense fallback={null}>
            <MarkdownReader body={readerBody} docId={active.summary.is_draft ? null : active.docId} scrollFraction={reading.scroll.current}
              shortcut={prefs.shortcuts.toggleReading} exit={reading.toggle} />
          </Suspense>
        )}
        {/* The paper-edge ruler steps aside for the reader, the find bar and the bottom banners. */}
        {!overlays.reading && (
          <MarginOutline outline={outline} suppressed={aux.outline}
            avoidTop={Boolean(overlays.find)}
            avoidBottom={Boolean(remoteChanges?.showPill) || Boolean(notice) || Boolean(diskConflict)}
            jump={jump} tearOut={() => run(() => ipc.openToolWindow("outline"))} />
        )}
        <Suspense fallback={null}>
          {overlays.control === "snapshots" && active && <Snapshots key={active.docId} docId={active.docId}
            body={editor!} readOnly={editor!.view.state.readOnly}
            mark={() => checkpoint(active.docId)}
            restore={body => {
              const view = editor!.view;
              view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: body }, annotations: isolateHistory.of("full"), userEvent: "input.restore" });
            }} close={overlays.closeControl} />}
          {overlays.control === "layouts" && <Layouts close={overlays.closeControl} />}
          {overlays.find && active && !overlays.reading && <FindBar view={editor!.view} request={overlays.find} close={overlays.closeFind} />}
        </Suspense>
        {overlays.convert !== null && <ConvertCard docId={overlays.convert} editor={editor!} run={run} save={save} close={overlays.closeConvert} />}
        {diskConflict && <DiskConflictBanner conflict={diskConflict} editor={editor!} run={run} save={save}
          dismiss={() => editor!.dismissConflict(diskConflict.doc_id)} />}
        {notice && !diskConflict && <NoticeBanner notice={notice} editor={editor!} run={run} save={save} close={() => setNotice(null)} />}
        {toast && <ToastNote message={toast} />}
        {remoteChanges?.showPill && !overlays.reading && activeTabId !== null && (
          <RemotePill changes={remoteChanges} editor={editor!} tabId={activeTabId} docId={activeId}
            readOnly={Boolean(active?.readOnly)} run={run} compare={() => overlays.openControl("snapshots")} />
        )}
      </section>
      {editor && <StatusBar editor={editor} active={active} metric={prefs.status_metric} activeFormat={activeFormat}
        markdownActive={markdownActive} mdEditMode={prefs.md_edit_mode} reading={overlays.reading} dirty={dirty}
        syncCount={syncCount} pathLabel={pathLabel}
        toggleReadingHint={prefs.shortcuts.toggleReading} statsOpen={overlays.statsOpen}
        onToggleReading={reading.toggle} onToggleMdMode={() => run(() => changePreference("md_edit_mode", prefs.md_edit_mode === "split" ? "live" : "split"))} onResumeEditing={tabId => readOnly(tabId, false)}
        onConvert={overlays.openConvert} onToggleDraftFormat={docId => editor.toggleDraftFormat(docId)}
        onToggleStats={overlays.toggleStats} />}
      {overlays.statsOpen && editor && <StatsPopup editor={editor} metric={prefs.status_metric}
        chooseMetric={(next: StatusMetric) => run(() => changePreference("status_metric", next))} close={overlays.closeStats} />}
      {overlays.menu && <Popup menu={overlays.menu} close={overlays.closeMenu} />}
      <Suspense fallback={null}>
        {layout && editor && overlays.control === "hub" && (
          <CommandHub rows={rows} commands={paletteCommands(commands, prefs)} body={editor} outline={outline}
            goto={goto} jump={jump} close={overlays.closeControl}
            chooseFolder={() => run(chooseFolder)}
            unbindFolder={() => run(() => ipc.setFolder(null))}
            openFolderSearch={() => overlays.openControl("folder-search")}
            tearDirectory={() => run(() => ipc.openToolWindow("directory"))}
            treeProps={{
              tree, documents, windows: currentWindows, selfWindow: desktop.label, activeDoc: activeId, locale,
              targetWindow: desktop.label, canCreateFile: true, canReveal: true,
              open: file => run(() => openFile(file), file.document?.id ?? null),
              openReference: file => run(() => openReference(file), file.document?.id ?? null),
              createFile: async (name, relativeDir) => { focus(await ipc.createFile(name, relativeDir)); },
              bindFolder: () => run(chooseFolder),
              bindParent: () => run(bindParent),
              report,
            }} />
        )}
        {layout && overlays.control === "folder-search" && <FolderSearch key={searchSeed} folder={layout.folder} initialQuery={searchSeed}
          choose={chooseFolder} browse={() => overlays.openControl("hub")} open={openHit} close={overlays.closeControl} />}
        {overlays.deleteTarget && <DeleteFile target={overlays.deleteTarget}
          close={overlays.closeDelete} confirm={() => {
            // Only the command catalog opens this, and it always carries an open document id.
            const target = overlays.deleteTarget!;
            return target.id === null
              ? Promise.reject(new Error(t("文件路径已失效。", "The file path is no longer available.")))
              : ipc.deleteDocument(target.id, target.path);
          }} />}
      </Suspense>
    </main>
  );
}
