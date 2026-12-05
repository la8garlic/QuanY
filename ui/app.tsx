
import { isolateHistory } from "@codemirror/commands";
import { BookOpen, FileText, LockKeyhole, PencilLine, X } from "lucide-react";
import { Fragment, lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type MouseEvent } from "react";
import { Drawer, type DrawerFile } from "./drawer";
import type { FindRequest } from "./find-bar";
import { useFloatingPosition } from "./floating-position";
import { documentExtension, draftSaveName, inferDraftFormat, parentPath, stripExtension, type OutlineItem } from "./formats";
import { encodingName, errorText, locale, promoteQuickTabName, t, trayActionName } from "./i18n";
import { desktop, ipc, listen, type DocumentData, type DocumentSummary, type LayerColor, type MarginKind, type MarginNote, type RuntimeInfo, type SearchHit, type TabDropTarget, type WindowSession } from "./ipc";
import { defaultPrefs, parsePreferences, usePreferences, type FontPreset, type Preferences } from "./preferences";
import { TabPool } from "./tabs";
import { Titlebar, type TabLabel } from "./titlebar";
import { MarginTabs, noteKey, useMarginNotes } from "./margin-tabs";
import { page, selectText } from "./writing";
import type { PaletteCommand } from "./palette";
import type { DeleteFileTarget } from "./delete-file";
import { shortcutAction, shortcutLabel, type ShortcutAction } from "./shortcuts";
import { detailedStats, type DetailedStats } from "./statistics";
import { formatChineseProse } from "./text-tools";
import { currentMode, installedThemes, loadThemes, watchThemes } from "./themes";

const Palette = lazy(() => import("./palette").then(module => ({ default: module.Palette })));
const FolderSearch = lazy(() => import("./folder-search").then(module => ({ default: module.FolderSearch })));
const Snapshots = lazy(() => import("./snapshots").then(module => ({ default: module.Snapshots })));
const DeleteFile = lazy(() => import("./delete-file").then(module => ({ default: module.DeleteFile })));
const FindBar = lazy(() => import("./find-bar").then(module => ({ default: module.FindBar })));
// The layer chrome only exists once a window has layers, so it never enters the first bundle.
const LayersPanel = lazy(() => import("./layers-panel").then(module => ({ default: module.LayersPanel })));
const ReferenceDeck = lazy(() => import("./reference-deck").then(module => ({ default: module.ReferenceDeck })));
// The reader pulls in marked and DOMPurify, so it is only fetched when the reading view opens.
const MarkdownReader = lazy(() => import("./markdown").then(module => ({ default: module.MarkdownReader })));

const DECK_WIDTH_KEY = "quany.deck-width";
const JUMP_STACK_LIMIT = 20;

function readDeckWidth() {
  try {
    const stored = Number(localStorage.getItem(DECK_WIDTH_KEY));
    if (Number.isFinite(stored) && stored >= 260 && stored <= 900) return stored;
  } catch { /* storage unavailable: fall through to the default */ }
  return 340;
}

type Control = "commands" | "folder-search" | "snapshots";
interface MenuItem { label: string; run(): void; shortcut?: string; disabled?: boolean }
interface Menu { x: number; y: number; items: (MenuItem | null)[]; kind?: "more" }
interface Failure { message: string; docId: number | null }

function useEvent<Args extends unknown[], Result>(handler: (...args: Args) => Result) {
  const committed = useRef(handler);
  useLayoutEffect(() => { committed.current = handler; });
  return useCallback((...args: Args) => committed.current(...args), []);
}

function Popup({ menu, close }: { menu: Menu; close(): void }) {
  const node = useFloatingPosition(menu.x, menu.y, menu.kind === "more" ? "right-aligned" : "pointer");
  useEffect(() => {
    const first = node.current!.querySelector<HTMLButtonElement>("button:not(:disabled)");
    first?.focus({ preventScroll: true });
  }, [menu]);
  return (
    <div className="popup" ref={node} role="menu" aria-label={t("操作", "Actions")}
      onKeyDown={event => {
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
        if ((event.target as Element).matches("input,select")) return;
        const buttons = [...node.current!.querySelectorAll<HTMLButtonElement>("button[role=menuitem]:not(:disabled)")];
        if (!buttons.length) return;
        event.preventDefault();
        const offset = buttons.indexOf(document.activeElement as HTMLButtonElement) + (event.key === "ArrowDown" ? 1 : -1);
        buttons[(offset + buttons.length) % buttons.length]!.focus();
      }}>
      {menu.items.map((item, index) => item
        ? <button type="button" role="menuitem" key={item.label} disabled={item.disabled} onClick={() => { close(); item.run(); }}>
          <span>{item.label}</span>{item.shortcut && <kbd>{item.shortcut}</kbd>}
        </button>
        : <div className="menu-rule" role="separator" key={index} />)}
    </div>
  );
}

function WordCount({ editor, metric, open, toggle }: {
  editor: TabPool; metric: StatusMetric; open: boolean; toggle(): void;
}) {
  const stats = useSyncExternalStore(editor.subscribeStats, editor.getStats);
  if (!stats) return null;
  const words = metric === "words";
  const selected = words ? stats.选区词数 : stats.选区;
  const total = words ? stats.词数 : stats.字数;
  return <button type="button" className="word-count" aria-expanded={open} aria-haspopup="dialog"
    aria-label={t("字数统计", "Word count")} onClick={toggle}>
    {selected > 0 ? selected.toLocaleString(locale) + " / " : ""}{total.toLocaleString(locale)}
    {words ? t(" 字", " words") : t(" 字符", " chars")}
  </button>;
}

/** Which figure the status bar shows. Remembered across sessions. */
type StatusMetric = "words" | "characters";
const METRIC_KEY = "quany.status-metric";

function readMetric(): StatusMetric {
  try { return localStorage.getItem(METRIC_KEY) === "characters" ? "characters" : "words"; }
  catch { return "words"; }
}

function StatsPopup({ editor, metric, chooseMetric, close }: {
  editor: TabPool; metric: StatusMetric; chooseMetric(next: StatusMetric): void; close(): void;
}) {
  const stats = useSyncExternalStore(editor.subscribeStats, editor.getStats);
  // The breakdown walks the whole document, so it is computed when the popover opens and then
  // refreshed on a short delay — never on the typing path.
  const [detail, setDetail] = useState(() => {
    const state = editor.active?.editorState ?? null;
    return state ? detailedStats(state) : null;
  });
  const seen = useRef(stats);
  useEffect(() => {
    if (seen.current === stats) return;
    seen.current = stats;
    const state = editor.active?.editorState ?? null;
    if (!state) return;
    const timer = window.setTimeout(() => setDetail(detailedStats(state)), 300);
    return () => clearTimeout(timer);
  }, [editor, stats]);

  const rows: [string, (entry: DetailedStats) => number][] = [
    [t("写作字数", "Writing words"), entry => entry.words],
    [t("中文 / CJK", "Chinese / CJK"), entry => entry.cjk],
    [t("英文 / 数字词", "Latin / digit words"), entry => entry.latinWords],
    [t("字符（不含空白）", "Characters (no spaces)"), entry => entry.charsNoSpace],
    [t("字符（含空白）", "Characters (with spaces)"), entry => entry.charsWithSpace],
    [t("行数", "Lines"), entry => entry.lines],
    [t("段落", "Paragraphs"), entry => entry.paragraphs],
  ];
  const number = (value: number) => value.toLocaleString(locale);

  return (
    <div className="popup stats-popup" role="dialog" aria-label={t("字数统计", "Word count")}>
      {!detail ? <p className="stats-empty">{t("暂无内容", "Nothing to count")}</p> : <>
        <div className={"stats-grid" + (detail.selection ? " has-selection" : "")}>
          <span className="stats-head" />
          {detail.selection && <span className="stats-head selection">{t("选区", "Selection")}</span>}
          <span className="stats-head">{t("全文", "Document")}</span>
          {rows.map(([label, read]) => <Fragment key={label}>
            <span className="stats-label">{label}</span>
            {detail.selection && <span className="stats-value selection">{number(read(detail.selection))}</span>}
            <span className="stats-value">{number(read(detail.document))}</span>
          </Fragment>)}
        </div>
        <p className="stats-note">
          {t("预计阅读", "About")} {detail.document.readingMinutes} {t("分钟", "min read")}
          {detail.selection ? ` · ${t("选区约", "selection about")} ${detail.selection.readingMinutes} ${t("分钟", "min")}` : ""}
        </p>
      </>}
      <div className="stats-footer" role="group" aria-label={t("状态栏显示口径", "Status bar metric")}>
        <span>{t("状态栏显示", "Status bar shows")}</span>
        <button type="button" aria-pressed={metric === "words"} onClick={() => chooseMetric("words")}>{t("写作字数", "Words")}</button>
        <button type="button" aria-pressed={metric === "characters"} onClick={() => chooseMetric("characters")}>{t("非空字符", "Characters")}</button>
        <button type="button" className="stats-close" aria-label={t("关闭", "Close")} onClick={close}><X /></button>
      </div>
    </div>
  );
}

export function App() {
  const host = useRef<HTMLDivElement>(null);
  const pool = useRef<TabPool>(null);
  const windowState = useRef<WindowSession | null>(null);
  const [layout, setLayout] = useState<WindowSession | null>(null);
  const [capabilities, setCapabilities] = useState<RuntimeInfo["capabilities"] | null>(null);
  const firstFrameSent = useRef(false);
  const [quickRefill, setQuickRefill] = useState<number | null>(null);
  const [windows, setWindows] = useState<WindowSession[]>([]);
  const [documents, setDocuments] = useState<ReadonlyMap<number, DocumentSummary>>(new Map());
  const applyEditorPrefs = useCallback((next: Preferences) => pool.current!.setPreferences(next), []);
  const { prefs, currentPrefs, receivePrefs, syncPref, changePreference } = usePreferences(applyEditorPrefs);
  const [drawer, setDrawer] = useState(false);
  const [renaming, setRenaming] = useState<number | null>(null);
  const [find, setFind] = useState<FindRequest | null>(null);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [notice, setNotice] = useState<Failure | null>(null);
  const [toast, setToast] = useState("");
  const [mergePreview, setMergePreview] = useState(false);
  const [externalDrag, setExternalDrag] = useState(false);
  const [convert, setConvert] = useState<number | null>(null);
  const [control, setControl] = useState<Control | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<DeleteFileTarget | null>(null);
  const [focusMode, setFocusMode] = useState(false);
  const [structureVersion, redraw] = useState(0);
  /** Pure reading view for the active `.md` document. */
  const [reading, setReading] = useState(false);
  const readerScroll = useRef(0);
  /** Word-count breakdown popover, opened from the status bar. */
  const [statsOpen, setStatsOpen] = useState(false);
  const [metric, setMetric] = useState<StatusMetric>(readMetric);
  /** The PS-style layer panel: a popup, or a pinned narrow column. */
  const [layersOpen, setLayersOpen] = useState(false);
  const [layersPinned, setLayersPinned] = useState(false);
  /** Margin tabs the user sent to the reference deck, by key. */
  const [deckKeys, setDeckKeys] = useState<string[]>([]);
  const [focusedCard, setFocusedCard] = useState<string | null>(null);
  const [deckWidth, setDeckWidth] = useState(readDeckWidth);
  const [viewport, setViewport] = useState<{ from: number; to: number } | null>(null);
  /** Positions to return to after a bookmark or outline jump, newest last. */
  const jumpStack = useRef<{ docId: number; pos: number; scrollTop: number }[]>([]);
  const restoreTarget = useRef<{ docId: number; pos: number; scrollTop: number } | null>(null);
  function chooseMetric(next: StatusMetric) {
    setMetric(next);
    try { localStorage.setItem(METRIC_KEY, next); } catch { /* storage unavailable: keep in memory */ }
  }

  const toastTimer = useRef<number | undefined>(undefined);
  const zoomTimer = useRef<number | undefined>(undefined);
  const focusTarget = useRef<number | null>(null);
  const jumpTarget = useRef<{ id: number; line: number } | null>(null);
  const inventoryTimer = useRef<number | undefined>(undefined);
  const inventoryGeneration = useRef(0);
  const latestMeta = useRef(new Map<number, number>());
  const metaClock = useRef(0);
  const incomingDrops = useRef<(paths: string[]) => Promise<void>>(async () => {});
  const hotkeys = useRef<(event: KeyboardEvent) => void>(() => {});

  const report = useCallback((error: unknown, docId: number | null = null) => {
    const message = errorText(error);
    setNotice(previous => docId === null && previous?.docId != null && message.includes(previous.message)
      ? previous : { message, docId });
  }, []);

  function run(action: () => Promise<unknown>, docId: number | null = null) {
    void action().catch(error => report(error, docId));
  }

  /** A preset only takes effect once any installed writing family is cleared. */
  async function chooseFontPreset(preset: FontPreset) {
    if (currentPrefs.current.writing_font) await changePreference("writing_font", "");
    await changePreference("font", preset);
  }

  function notify(message: string) {
    clearTimeout(toastTimer.current);
    setToast(message);
    toastTimer.current = window.setTimeout(() => setToast(""), 2200);
  }


  function openControl(next: Control) {
    setDrawer(false);
    setMenu(null);
    setFind(null);
    setControl(previous => previous === next ? null : next);
  }

  function closeControl() {
    setControl(null);
    requestAnimationFrame(() => pool.current?.view.focus());
  }

  function toggleFocusMode() {
    const next = !focusMode;
    setFocusMode(next);
    void desktop.setFullscreen(next).catch(report);
  }

  useEffect(() => {
    let active = true;
    // Leaving fullscreen by any other means (system shortcut, window manager) keeps the chrome in sync.
    const sync = () => {
      void desktop.isFullscreen().then(value => { if (active) setFocusMode(value); }).catch(() => {});
    };
    window.addEventListener("resize", sync);
    return () => { active = false; window.removeEventListener("resize", sync); };
  }, []);

  const metadata = useCallback((summary: DocumentSummary) => {
    latestMeta.current.set(summary.id, ++metaClock.current);
    setDocuments(previous => new Map(previous).set(summary.id, summary));
  }, []);

  const refreshInventory = useCallback(() => {
    clearTimeout(inventoryTimer.current);
    const generation = ++inventoryGeneration.current;
    inventoryTimer.current = window.setTimeout(() => {
      const start = metaClock.current;
      void Promise.all([ipc.listWindows(), ipc.listDocuments()]).then(([allWindows, docs]) => {
        if (generation !== inventoryGeneration.current) return;
        setWindows(allWindows);
        setDocuments(previous => {
          const result = new Map(docs.map(doc => [doc.id, doc]));
          for (const [id, version] of latestMeta.current) {
            if (version <= start) continue;
            const current = previous.get(id);
            if (current) result.set(id, current);
            else result.delete(id);
          }
          return result;
        });
      }).catch(report);
    }, 40);
  }, [report]);

  const receiveLayout = useCallback((snapshot: WindowSession, documentData?: DocumentData) => {
    const changed = windowState.current?.active_doc !== snapshot.active_doc;
    windowState.current = snapshot;
    pool.current!.setLayout(snapshot, documentData);
    setLayout(snapshot);

    if (snapshot.active_doc === null) setFind(null);
    else if (changed && document.hasFocus()) void ipc.recordRecent(snapshot.active_doc).catch(report);
  }, [report]);

  useEffect(() => {
    let disposed = false;
    let bootstrapping = true;
    const events: (() => void)[] = [];
    const afterBootstrap = (apply: () => void) => {
      if (bootstrapping) events.push(apply);
      else apply();
    };
    const mounted = new TabPool(host.current!, currentPrefs.current, () => {
      redraw(value => value + 1);
      const restore = restoreTarget.current;
      if (restore && mounted.active?.docId === restore.docId) {
        restoreTarget.current = null;
        requestAnimationFrame(() => {
          if (disposed) return;
          const view = mounted.view;
          const pos = Math.min(restore.pos, view.state.doc.length);
          view.dispatch({ selection: { anchor: pos } });
          view.scrollDOM.scrollTop = restore.scrollTop;
        });
      }
      const jump = jumpTarget.current;
      if (jump && mounted.active?.docId === jump.id) {
        jumpTarget.current = null;
        focusTarget.current = null;
        requestAnimationFrame(() => { if (!disposed) moveToLine(mounted, jump.id, jump.line); });
      }
      if (focusTarget.current !== null && mounted.active?.docId === focusTarget.current) {
        const id = focusTarget.current;
        focusTarget.current = null;
        requestAnimationFrame(() => { if (!disposed) mounted.focus(id); });
      }
    }, metadata, report);
    pool.current = mounted;
    const listening = [
      listen("window-session-changed", layout => afterBootstrap(() => receiveLayout(layout))),
      listen("quick-refilled", ([layout, doc]) => afterBootstrap(() => {
        metadata(doc.summary);
        receiveLayout(layout, doc);
        setQuickRefill(doc.summary.id);
      })),
      listen("windows-changed", () => afterBootstrap(refreshInventory)),
      listen("doc-patched", patch => afterBootstrap(() => mounted.patched(patch))),
      listen("doc-reloaded", patch => afterBootstrap(() => mounted.reloaded(patch))),
      listen("doc-external-conflict", conflict => afterBootstrap(() => mounted.externalConflict(conflict))),
      listen("doc-external-cleared", id => afterBootstrap(() => mounted.clearConflict(id))),
      listen("doc-jump", ({ doc_id, line }) => afterBootstrap(() => {
        if (line === null) {
          if (mounted.activeId === doc_id) mounted.focus(doc_id);
          else focusTarget.current = doc_id;
          return;
        }
        jumpTarget.current = { id: doc_id, line };
        if (mounted.activeId === doc_id) {
          jumpTarget.current = null;
          requestAnimationFrame(() => { if (!disposed) moveToLine(mounted, doc_id, line); });
        }
      })),
      listen("doc-meta-changed", doc => afterBootstrap(() => mounted.updateMetadata(doc))),
      listen("document-deleted", id => afterBootstrap(() => {
        mounted.discardDeleted(id);
        latestMeta.current.set(id, ++metaClock.current);
        setDocuments(previous => {
          const next = new Map(previous);
          next.delete(id);
          return next;
        });
      })),
      listen("prefs-changed", pref => afterBootstrap(() => syncPref(pref))),
      listen("layout-changed", snapshot => afterBootstrap(() => receiveLayout(snapshot))),
      listen("tab-merge-preview", ({ active }) => setMergePreview(active)),
      listen("window-flush-request", request => { void mounted.prepareExit(request).catch(report); }),
      listen("window-flush-finished", id => mounted.finishExit(id)),
      listen("window-action-error", message => report(message)),
      desktop.onDragDropEvent(({ payload }) => {
        if (payload.type === "enter" || payload.type === "over") setExternalDrag(true);
        if (payload.type === "leave" || payload.type === "drop") setExternalDrag(false);
        if (payload.type === "drop") void incomingDrops.current(payload.paths).catch(report);
      }),
    ];
    void (async () => {
      await Promise.all(listening);
      if (disposed) return;
      events.length = 0;
      const snapshot = await ipc.windowBootstrap();
      if (disposed) return;
      receivePrefs(parsePreferences(snapshot.prefs));
      setWindows(snapshot.windows);
      setDocuments(new Map(snapshot.documents.map(doc => [doc.id, doc])));
      windowState.current = snapshot.layout;
      if (snapshot.jump?.line === null) focusTarget.current = snapshot.jump.doc_id;
      else if (snapshot.jump) jumpTarget.current = { id: snapshot.jump.doc_id, line: snapshot.jump.line };
      mounted.setLayout(snapshot.layout, snapshot.active_document);
      for (const conflict of snapshot.conflicts) mounted.externalConflict(conflict);
      setLayout(snapshot.layout);
      setCapabilities(snapshot.capabilities);
      bootstrapping = false;
      for (const apply of events.splice(0)) apply();
    })().catch(error => { if (!disposed) report(error); });
    const key = (event: KeyboardEvent) => hotkeys.current(event);
    const visit = () => {
      const id = windowState.current?.active_doc;
      if (id != null) void ipc.recordRecent(id).catch(report);
    };
    window.addEventListener("focus", visit);
    window.addEventListener("keydown", key);
    return () => {
      disposed = true;
      for (const listeningPromise of listening) void listeningPromise.then(unlisten => unlisten(), () => {});
      window.removeEventListener("focus", visit);
      window.removeEventListener("keydown", key);
      clearTimeout(toastTimer.current);
      clearTimeout(zoomTimer.current);
      clearTimeout(inventoryTimer.current);
      inventoryGeneration.current++;
      mounted.dispose();
      pool.current = null;
    };
  }, [currentPrefs, metadata, receiveLayout, receivePrefs, refreshInventory, report, syncPref]);

  // The host resolves every theme; the stylesheet already painted the first frame, so this
  // only fills in the full token set. A reload from any window re-applies it here too.
  useEffect(() => {
    void loadThemes().catch(report);
    return watchThemes();
  }, [report]);

  const zoom = useRef<(delta: number | "reset") => void>(() => {});
  zoom.current = delta => {
    const current = currentPrefs.current.text_size;
    const size = delta === "reset" ? defaultPrefs.text_size : Math.max(12, Math.min(36, current + delta));
    if (current === size) return;
    receivePrefs({ ...currentPrefs.current, text_size: size });
    clearTimeout(zoomTimer.current);
    zoomTimer.current = window.setTimeout(() => run(() => changePreference("text_size", currentPrefs.current.text_size)), 140);
  };

  useEffect(() => {
    const wheel = (event: WheelEvent) => {
      if (!event.ctrlKey || !event.deltaY) return;
      event.preventDefault();
      zoom.current(event.deltaY > 0 ? -1 : 1);
    };
    window.addEventListener("wheel", wheel, { passive: false });
    return () => window.removeEventListener("wheel", wheel);
  }, []);

  function focus(id: number) {
    if (pool.current!.active?.docId === id) pool.current!.focus(id);
    else focusTarget.current = id;
  }

  function activate(id: number) {
    if (pool.current!.frozen) return;
    focus(id);
    if (windowState.current!.active_doc !== id) run(() => ipc.activateTab(id), id);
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
      if (windowState.current!.kind === "quick") await ipc.newWindow({ kind: "path", path: folder });
      else {
        await ipc.setFolder(folder);
        if (showDrawer) setDrawer(true);
      }
    }
  }

  async function bindParent() {
    const path = pool.current!.active?.summary.path;
    if (!path) await chooseFolder();
    else if (windowState.current!.kind === "quick") await ipc.newWindow({ kind: "path", path: parentPath(path) });
    else await ipc.setFolder(parentPath(path));
  }

  function save(id: number, as = false) {
    run(async () => {
      const editor = pool.current!;
      const doc = documents.get(id);
      if (as || doc?.is_draft) {
        const body = doc?.is_draft ? editor.bodyFor(id) : undefined;
        const draftText = doc?.is_draft ? body?.toString() ?? (await ipc.readDocument(id)).body : "";
        const preferred = doc?.is_draft ? editor.draftFormat(id) ?? inferDraftFormat(draftText) : documentExtension(doc?.path ?? null);
        const stem = doc?.name ? stripExtension(doc.name) : draftSaveName(draftText.split("\n", 1)[0]!);
        const chosen = await ipc.choosePath(true, stem || t("未命名", "Untitled"), preferred);
        if (!chosen) return;
        await editor.save(id, chosen);
      } else {
        await editor.save(id);
        editor.showConflict(id);
      }
      setNotice(previous => previous?.docId === id ? null : previous);
    }, id);
  }

  async function rename(id: number, name: string) {
    const editor = pool.current!;
    await editor.withLockedTab(id, async () => {
      await editor.save(id, null, false);
      const doc = documents.get(id);
      const summary = doc?.is_draft ? await ipc.nameDraft(id, name) : await ipc.rename(id, name);
      editor.updateMetadata(summary);
      if (summary.pending) await editor.save(id);
    });
    setRenaming(null);
    focus(id);
  }

  function closeTab(id: number) {
    run(async () => {
      const editor = pool.current!;
      if (editor.frozen) return;
      await editor.withLockedTab(id, async () => {
        await editor.save(id, null, true, true);
        const next = await ipc.closeTab(id);
        if (next.tabs.length === 0 && !next.folder) {
          if (next.kind === "quick" || windows.some(window => window.id !== next.id && window.kind === "editor")) {
            await ipc.closeWindow();
          } else focus(await ipc.createScratch());
        }
      });
    }, id);
  }

  function readOnly(id: number, value: boolean) {
    run(async () => {
      const editor = pool.current!;
      await editor.withLockedTab(id, async () => {
        await editor.save(id, null, false);
        const changed = await ipc.setReadOnly(id, value);
        receiveLayout(changed);
      });
    }, id);
  }

  async function dropTab(id: number, target: TabDropTarget) {
    const editor = pool.current!;
    await editor.withLockedTab(id, async () => {
      await editor.save(id, null, true, true);
      if (target.kind === "merge-into") {
        await ipc.transferTab(id, target.window_id, Number.MAX_SAFE_INTEGER);
      } else {
        await ipc.detachTab(id, target, currentPrefs.current.inherit_folder);
      }
    });
  }

  async function detach(id: number) {
    const pos = await desktop.outerPosition();
    await dropTab(id, { kind: "detach-at", x: pos.x + 54, y: pos.y + 46 });
  }

  function openElsewhere(id: number, readOnly: boolean) {
    run(async () => {
      await pool.current!.save(id, null, false);
      await ipc.newWindow({ kind: "document", doc_id: id, read_only: readOnly });
    }, id);
  }

  async function openFromDrawer(file: DrawerFile, separate: boolean) {
    setDrawer(false);
    const id = file.document?.id;
    if (separate) {
      if (id !== undefined) {
        await pool.current!.save(id, null, false);
        await ipc.newWindow({ kind: "document", doc_id: id, read_only: false });
      } else await ipc.newWindow({ kind: "path", path: file.path! });
      return;
    }
    if (id !== undefined) {
      if (windowState.current!.tabs.some(tab => tab.doc_id === id)) { activate(id); return; }
      const elsewhere = windows.find(window => window.id !== desktop.label && window.tabs.some(tab => tab.doc_id === id));
      if (elsewhere) { await ipc.focusDocument(elsewhere.id, id); return; }
    }
    if (file.relative !== null) focus(await ipc.openWorkspaceDocument(file.relative));
    else if (file.path !== null) focus(await ipc.openDocument(file.path));
    else {
      await ipc.openExisting(id!);
      focus(id!);
    }
  }

  incomingDrops.current = async paths => {
    const editor = pool.current!;
    const here = windowState.current!;
    const active = editor.active;
    let bindHere = here.kind === "editor" && (here.tabs.length === 0 ||
      (here.tabs.length === 1 && active?.summary.is_draft && active.editorState.doc.length === 0));
    const classified = await ipc.classifyDrop(paths);
    for (const target of classified) {
      if (target.kind === "document") {
        focus(await ipc.openDocument(target.path));
        bindHere = false;
      } else if (target.kind === "directory") {
        if (bindHere) { await ipc.setFolder(target.path); setDrawer(true); }
        else await ipc.newWindow({ kind: "path", path: target.path });
        bindHere = false;
      }
    }
    const skipped = classified.filter(path => path.kind === "unsupported").length;
    if (skipped) notify(t("已跳过不支持的文件", "Unsupported files skipped") + " · " + skipped);
  };

  function openFind(replace: boolean) {
    if (!pool.current!.active) return;
    setControl(null);
    setFind(previous => ({ replace, sequence: (previous?.sequence ?? 0) + 1 }));
  }

  function closeFind() {
    setFind(null);
    pool.current?.view.focus();
  }

  /** Swap the hybrid editor for the pure reading view and back. */
  function toggleReading() {
    const editor = pool.current;
    if (!editor || !markdownActive) return;
    if (!reading) {
      const scroller = editor.view.scrollDOM;
      const span = scroller.scrollHeight - scroller.clientHeight;
      readerScroll.current = span > 0 ? scroller.scrollTop / span : 0;
      setFind(null);
      setReading(true);
      return;
    }
    const reader = document.querySelector<HTMLElement>(".md-reader");
    if (reader) {
      const span = reader.scrollHeight - reader.clientHeight;
      readerScroll.current = span > 0 ? reader.scrollTop / span : 0;
    }
    setReading(false);
    requestAnimationFrame(() => {
      const scroller = editor.view.scrollDOM;
      scroller.scrollTop = readerScroll.current * Math.max(0, scroller.scrollHeight - scroller.clientHeight);
      editor.view.focus();
    });
  }

  function jump(item: OutlineItem) {
    const view = pool.current!.view;
    if (item.pos > view.state.doc.length) return;
    setDrawer(false);
    pushJump();
    const top = Math.max(0, view.lineBlockAt(item.pos).top - view.scrollDOM.clientHeight * 0.28);
    view.dispatch({ selection: { anchor: item.pos } });
    view.focus();
    view.scrollDOM.scrollTo({ top, behavior: "smooth" });
  }

  /** Remember where the caret is, so a long jump can be undone with Alt+Backspace. */
  function pushJump() {
    const editor = pool.current;
    if (!editor?.active) return;
    jumpStack.current.push({
      docId: editor.active.docId,
      pos: editor.view.state.selection.main.head,
      scrollTop: editor.view.scrollDOM.scrollTop,
    });
    if (jumpStack.current.length > JUMP_STACK_LIMIT) jumpStack.current.shift();
  }

  function jumpBack() {
    const entry = jumpStack.current.pop();
    if (!entry) {
      notify(t("没有可返回的位置", "Nowhere to go back to"));
      return;
    }
    restoreTarget.current = entry;
    if (windowState.current!.active_doc === entry.docId) {
      // The document is already mounted, so the restore has to run here.
      restoreTarget.current = null;
      const view = pool.current!.view;
      view.dispatch({ selection: { anchor: Math.min(entry.pos, view.state.doc.length) } });
      view.scrollDOM.scrollTop = entry.scrollTop;
      view.focus();
    } else run(() => openInCanvas(entry.docId, null));
  }

  /** Bring a document onto the main canvas, making its layer the primary one when needed. */
  async function openInCanvas(docId: number, line: number | null) {
    const here = windowState.current!;
    const layerId = here.tabs.find(tab => tab.doc_id === docId)?.layer_id ?? null;
    const primary = here.layers.find(layer => layer.is_primary);
    if (layerId && primary && layerId !== primary.id) await ipc.updateLayer(layerId, { is_primary: true });
    if (!windowState.current!.tabs.some(tab => tab.doc_id === docId)) await ipc.openExisting(docId, false);
    if (line !== null) jumpTarget.current = { id: docId, line };
    else focusTarget.current = docId;
    await ipc.activateTab(docId);
  }

  function layerOf(docId: number) {
    return windowState.current?.tabs.find(tab => tab.doc_id === docId)?.layer_id ?? null;
  }

  async function addMarginNote(kind: MarginKind, targetDocId: number | null = null) {
    const active = pool.current?.active;
    if (!active) return;
    const state = pool.current!.view.state;
    const pos = state.selection.main.head;
    const line = state.doc.lineAt(pos);
    const body = line.text.trim();
    const title = kind === "sticky" ? t("旁白", "Narration")
      : kind === "pin" ? (documents.get(targetDocId!)?.name ?? t("引用", "Reference"))
        : body.slice(0, 24) || t("书签", "Bookmark");
    await ipc.createMarginNote({
      doc_id: active.docId,
      kind,
      title,
      line_number: line.number,
      char_offset: pos,
      excerpt: kind === "anchor" ? line.text.slice(0, 160) : "",
      note_body: kind === "sticky" ? "" : undefined,
      layer_id: layerOf(active.docId),
      target_doc_id: targetDocId,
    });
  }

  function pinMenu() {
    const active = pool.current?.active;
    if (!active) return;
    const candidates = [...documents.values()]
      .filter(doc => doc.id !== active.docId)
      .slice(0, 14)
      .map(doc => ({
        label: doc.name ?? (doc.is_draft ? t("未命名草稿", "Untitled draft") : String(doc.id)),
        run: () => run(() => addMarginNote("pin", doc.id), active.docId),
      }));
    if (!candidates.length) {
      notify(t("没有可引用的其他文档", "No other document to reference"));
      return;
    }
    setMenu({ x: Math.round(window.innerWidth / 2), y: 120, items: candidates });
  }

  function compareNote(note: MarginNote) {
    const key = noteKey(note);
    const layer = note.layer_id ? layout?.layers.find(entry => entry.id === note.layer_id) : undefined;
    if (layer && !layer.visible) run(() => ipc.updateLayer(layer.id, { visible: true }));
    setDeckKeys(keys => keys.includes(key) ? keys : [...keys, key]);
    setFocusedCard(key);
  }

  function jumpToNote(note: MarginNote) {
    const target = note.kind === "pin" ? note.target_doc_id : note.doc_id;
    if (target === null) return;
    pushJump();
    if (note.kind === "anchor" && pool.current?.active?.docId === target) {
      moveToLine(pool.current, target, note.line_number);
      return;
    }
    run(() => openInCanvas(target, note.kind === "anchor" ? note.line_number : null), target);
  }

  function tearOff(docId: number) {
    run(async () => {
      await pool.current!.save(docId, null, false);
      await ipc.newWindow({ kind: "document", doc_id: docId, read_only: false });
    }, docId);
  }

  function tabMenu(event: MouseEvent<HTMLDivElement>, tab: TabLabel) {
    event.preventDefault();
    const id = tab.id;
    const layerItems = [
      { label: t("新建图层…", "New layer…"), run: () => run(async () => {
        const created = await ipc.createLayer(t("图层", "Layer") + " " + (layout!.layers.length + 1), null, id);
        const layer = created.layers[created.layers.length - 1];
        if (layer) await ipc.updateLayer(layer.id, { is_primary: true });
      }, id) },
      ...layout!.layers
        .filter(layer => layer.id !== layerOf(id))
        .map(layer => ({ label: t("移入图层：", "Move to layer: ") + layer.name,
          run: () => run(() => ipc.assignTabLayer(id, layer.id), id) })),
      ...(layerOf(id) ? [{ label: t("移出图层", "Remove from its layer"), run: () => run(() => ipc.assignTabLayer(id, null), id) }] : []),
    ];
    setMenu({ x: event.clientX, y: event.clientY, items: [
      { label: t("重命名", "Rename"), shortcut: prefs.shortcuts.rename, run: () => setRenaming(id) },
      { label: t("独立成窗", "Detach to window"), disabled: layout!.tabs.length < 2, run: () => run(() => detach(id), id) },
      { label: t("在新窗口同步打开", "Open a synced copy"), run: () => openElsewhere(id, tab.readOnly) },
      { label: tab.readOnly ? t("恢复编辑", "Resume editing") : t("只读阅读", "Read-only reading"), run: () => readOnly(id, !tab.readOnly) },
      { label: t("在资源管理器中显示", "Show in Explorer"), disabled: !tab.path, run: () => run(() => ipc.reveal(id), id) },
      null,
      ...layerItems,
      null,
      { label: t("关闭标签", "Close tab"), shortcut: prefs.shortcuts.close, run: () => closeTab(id) },
      { label: t("关闭其他标签", "Close other tabs"), disabled: layout!.tabs.length < 2, run: () => run(async () => {
        const others = windowState.current!.tabs.filter(tab => tab.doc_id !== id);
        await ipc.activateTab(id);
        for (const tab of others) {
          await pool.current!.withLockedTab(tab.doc_id, async () => {
            await pool.current!.save(tab.doc_id, null, true, true);
            await ipc.closeTab(tab.doc_id);
          });
        }
        focus(id);
      }) },
    ] });
  }


  function moveToLine(editor: TabPool, id: number, line: number) {
    if (editor.active?.docId !== id) return;
    const view = editor.view;
    const at = view.state.doc.line(Math.min(line, view.state.doc.lines)).from;
    selectText(view, at);
    view.focus();
  }

  function goto(line: number) {
    const editor = pool.current!;
    const active = editor.active;
    if (active) requestAnimationFrame(() => moveToLine(editor, active.docId, line));
  }

  async function openHit(hit: SearchHit) {
    const id = await ipc.openWorkspaceDocument(hit.relative);
    closeControl();
    if (pool.current!.active?.docId === id) goto(hit.line);
    else jumpTarget.current = { id, line: hit.line };
  }

  async function checkpoint(id: number) {
    await pool.current!.save(id, null, false);
    await ipc.createRevision(id);
  }

  function reopen() {
    run(async () => {
      const restored = await ipc.reopenClosed();
      if (restored?.id === desktop.label && restored.active_doc !== null) focus(restored.active_doc);
      if (!restored) notify(t("没有最近关闭的标签或窗口", "No recently closed tabs or windows"));
    });
  }

  function unbind() { run(() => ipc.setFolder(null)); }
  function newWindow() { run(() => ipc.newWindow({ kind: "empty" })); }
  function openFolder() { run(chooseFolder); }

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

  // CodeMirror only renders the viewport, so printing needs the whole document laid out first.
  useEffect(() => {
    const expand = () => {
      const view = pool.current?.view;
      if (!view) return;
      view.scrollDOM.dataset.printHeight = String(view.contentHeight);
      view.scrollDOM.style.height = view.contentHeight + "px";
      view.requestMeasure();
    };
    const restore = () => {
      const view = pool.current?.view;
      if (!view) return;
      delete view.scrollDOM.dataset.printHeight;
      view.scrollDOM.style.height = "";
      view.requestMeasure();
    };
    window.addEventListener("beforeprint", expand);
    window.addEventListener("afterprint", restore);
    return () => {
      window.removeEventListener("beforeprint", expand);
      window.removeEventListener("afterprint", restore);
    };
  }, []);

  const activeId = layout?.active_doc ?? null;
  const activeSummary = activeId === null ? undefined : documents.get(activeId);
  const activeFormat = activeId === null ? "txt" : pool.current!.getFormat(activeId);
  const markdownActive = activeFormat === "md";
  // Leaving a `.md` tab must never strand the reader overlay over a plain-text document.
  useEffect(() => { if (!markdownActive) setReading(false); }, [markdownActive]);
  const activeTab = layout?.tabs.find(tab => tab.doc_id === activeId);
  const diskConflict = activeId === null ? undefined : pool.current?.conflict(activeId);
  const canMerge = windows.some(window => window.id !== desktop.label && window.kind === "editor");
  const quickMainCommands: (PaletteCommand & { disabled?: boolean })[] = layout?.kind === "quick" ? [
    { id: "main-window", title: trayActionName("main"), quick: true, run: () => run(ipc.summonMain) },
    { id: "promote-quick-tab", title: promoteQuickTabName(), quick: true, disabled: activeId === null,
      run: () => run(() => ipc.promoteQuickTab(activeId!), activeId) },
  ] : [];
  const actions: Record<ShortcutAction, () => void> = {
    palette: () => openControl("commands"),
    settings: () => run(ipc.openSettings),
    folderSearch: () => openControl("folder-search"),
    scratch: create, window: newWindow, close: () => activeId === null ? run(ipc.closeWindow) : closeTab(activeId),
    reopen, drawer: () => setDrawer(value => !value), open: () => run(chooseFile),
    find: () => openFind(false), replace: () => openFind(true),
    save: () => { if (activeId !== null) save(activeId); },
    saveAs: () => { if (activeId !== null) save(activeId, true); },
    rename: () => { if (activeId !== null) setRenaming(activeId); },
    toggleReading,
    toggleLayers: () => setLayersOpen(value => !value),
    addBookmark: () => { if (activeId !== null) run(() => addMarginNote("anchor"), activeId); },
  };

  function shortcutCommand(action: ShortcutAction, quick = false): PaletteCommand {
    return { id: action, title: shortcutLabel(action), shortcut: prefs.shortcuts[action], run: actions[action], quick };
  }

  function paletteCommands() {
    const commands: PaletteCommand[] = [
      ...quickMainCommands.filter(command => !command.disabled),
      shortcutCommand("scratch", true), shortcutCommand("open", true),
      shortcutCommand("window"), shortcutCommand("reopen"), shortcutCommand("drawer"),
      shortcutCommand("folderSearch", true), shortcutCommand("settings", true),
      { id: "open-folder", title: t("打开文件夹", "Open folder"), run: openFolder },
      { id: "quick", title: t("呼出置顶速记窗", "Summon quick capture"), run: () => run(ipc.summonQuick) },
      { id: "pin", title: layout!.pinned ? t("取消窗口置顶", "Unpin window") : t("置顶当前窗口", "Pin window"),
        run: () => run(() => ipc.pin(!layout!.pinned)) },
      { id: "theme", title: currentMode() === "dark" ? t("切换为宣纸白", "Switch to Rice paper") : t("切换为深夜黑", "Switch to Midnight"),
        keywords: "theme 主题 明暗 light dark", run: () => run(() => changePreference("theme", currentMode() === "dark" ? "paper" : "night")) },
      ...installedThemes().map(theme => ({
        id: "theme-" + theme.id,
        title: t("主题：", "Theme: ") + t(theme.name.zh, theme.name.en),
        keywords: "theme 主题 " + theme.id + " " + theme.name.zh + " " + theme.name.en,
        run: () => run(() => changePreference("theme", theme.id)),
      })),
      { id: "font-sans", title: t("切换无衬线字体", "Use sans-serif font"), run: () => run(() => chooseFontPreset("sans")) },
      { id: "font-serif", title: t("切换宋体", "Use serif font"), run: () => run(() => chooseFontPreset("serif")) },
      { id: "font-mono", title: t("切换等宽字体", "Use monospace font"), run: () => run(() => chooseFontPreset("mono")) },
      { id: "language", title: prefs.language === "zh" ? "Switch to English" : "切换为简体中文",
        keywords: "language 语言 中文 English", run: () => run(() => changePreference("language", prefs.language === "zh" ? "en" : "zh")) },
      { id: "focus-mode", title: t("专注全屏", "Focus fullscreen"), shortcut: "F11",
        keywords: "focus fullscreen 专注 全屏", run: toggleFocusMode },
      { id: "typewriter", title: prefs.typewriter ? t("关闭打字机居中滚动", "Turn off typewriter scrolling") : t("切换打字机居中滚动", "Toggle typewriter scrolling"),
        keywords: "typewriter 打字机 居中", run: () => run(() => changePreference("typewriter", !prefs.typewriter)) },
      { id: "print", title: t("打印 / 导出 PDF", "Print / export PDF"),
        keywords: "print pdf 打印 导出", run: () => window.print() },
      shortcutCommand("toggleLayers"),
      shortcutCommand("addBookmark"),
      { id: "new-sticky", title: t("新建旁白便签", "New narration note"), keywords: "sticky note 便签 旁白",
        run: () => { if (activeId !== null) run(() => addMarginNote("sticky"), activeId); } },
      { id: "pin-document", title: t("将当前文档钉为跨文档引用签…", "Pin a document as a cross-reference…"),
        keywords: "pin reference 引用 钉", run: pinMenu },
      { id: "jump-back", title: t("返回跳转前位置", "Return to the position before the last jump"), shortcut: "Alt+Backspace",
        keywords: "back return 返回 跳转", run: jumpBack },
    ];
    if (layout!.folder) commands.push({ id: "unbind", title: t("关闭当前文件夹", "Unbind current folder"), run: unbind });
    if (canMerge) commands.push({ id: "merge", title: t("合并全部编辑窗口到此窗", "Merge editor windows into this window"), run: () => run(ipc.mergeWindows) });
    if (activeId !== null) {
      const id = activeId;
      commands.push(...(["save", "saveAs", "rename", "find", "replace"] as const).map(action => shortcutCommand(action)),
        { id: "read-only", title: activeTab?.read_only ? t("恢复编辑", "Resume editing") : t("只读阅读", "Read-only reading"),
          run: () => readOnly(id, !activeTab!.read_only) },
        { id: "snapshots", title: t("查看版本快照", "View snapshots"), run: () => openControl("snapshots") },
        { id: "checkpoint", title: t("保存当前快照", "Save snapshot"), run: () => run(() => checkpoint(id), id) },
        { id: "adjacent-prev", title: t("同目录上一篇", "Previous file in folder"), shortcut: "Alt+←",
          keywords: "previous adjacent 上一篇 同目录", run: () => run(() => openAdjacent(-1), id) },
        { id: "adjacent-next", title: t("同目录下一篇", "Next file in folder"), shortcut: "Alt+→",
          keywords: "next adjacent 下一篇 同目录", run: () => run(() => openAdjacent(1), id) },
        { id: "format-chinese", title: t("一键中文规范排版", "Normalize Chinese prose"),
          keywords: "format chinese 排版 中文 规范", run: () => formatProse(false) },
        { id: "format-chinese-space", title: t("中文规范排版（含中英间距）", "Normalize Chinese prose (with CJK–Latin spacing)"),
          keywords: "format chinese spacing 排版 中文 间距", run: () => formatProse(true) });
      if (layout!.tabs.length > 1) commands.push({ id: "detach", title: t("当前标签独立成窗", "Detach current tab"), run: () => run(() => detach(id), id) });
      if (markdownActive) commands.push({
        id: "reading-view", shortcut: prefs.shortcuts.toggleReading,
        title: reading ? t("返回 Markdown 源码编辑", "Back to Markdown source") : t("纯净阅读视图", "Pure reading view"),
        keywords: "markdown md 阅读 预览 reader preview", run: toggleReading,
      });
      if (activeSummary?.path) {
        commands.push(
          { id: "reveal", title: t("在资源管理器中显示", "Show in Explorer"), run: () => run(() => ipc.reveal(id), id) },
          { id: "delete", title: t("永久删除当前文件…", "Permanently delete current file…"), danger: true, run: () => run(async () => {
            const path = await ipc.followPath(id);
            if (!path) throw new Error(t("文件路径已失效。", "The file path is no longer available."));
            setDeleteTarget({ id, path });
          }, id) },
        );
        if (activeSummary.encoding !== "utf-8") commands.unshift({
          id: "utf-8", title: t("转换为 UTF-8 保存", "Save as UTF-8"), prominent: true, quick: true, run: () => setConvert(id),
        });
      }
    }
    return commands;
  }

  function more(event: MouseEvent<HTMLButtonElement>) {
    const location = event.currentTarget.getBoundingClientRect();
    if (menu?.kind === "more") { setMenu(null); return; }
    setMenu({ x: location.right, y: location.bottom, kind: "more", items: [
      ...quickMainCommands.map(({ title, run, disabled }) => ({ label: title, run, disabled })),
      ...(quickMainCommands.length ? [null] : []),
      { label: shortcutLabel("palette"), shortcut: prefs.shortcuts.palette, run: actions.palette },
      { label: layout!.pinned ? t("取消置顶", "Unpin window") : t("窗口置顶", "Pin window"),
        run: () => run(() => ipc.pin(!layout!.pinned)) },
      null,
      { label: shortcutLabel("find"), shortcut: prefs.shortcuts.find, disabled: activeId === null, run: actions.find },
      { label: shortcutLabel("replace"), shortcut: prefs.shortcuts.replace, disabled: activeId === null, run: actions.replace },
      { label: activeTab?.read_only ? t("恢复编辑", "Resume editing") : t("只读阅读", "Read-only reading"),
        disabled: !activeTab, run: () => readOnly(activeId!, !activeTab!.read_only) },
      { label: t("版本快照", "Snapshots"), disabled: activeId === null, run: () => openControl("snapshots") },
      null,
      { label: shortcutLabel("open"), shortcut: prefs.shortcuts.open, run: actions.open },
      { label: t("打开文件夹", "Open folder"), run: openFolder },
      { label: shortcutLabel("folderSearch"), shortcut: prefs.shortcuts.folderSearch, run: actions.folderSearch },
      { label: shortcutLabel("saveAs"), shortcut: prefs.shortcuts.saveAs, disabled: activeId === null, run: actions.saveAs },
      null,
      { label: t("当前标签独立成窗", "Detach current tab"), disabled: activeId === null || layout!.tabs.length < 2,
        run: () => run(() => detach(activeId!), activeId) },
      { label: t("合并全部编辑窗口", "Merge editor windows"), disabled: !canMerge, run: () => run(ipc.mergeWindows) },
      { label: shortcutLabel("window"), shortcut: prefs.shortcuts.window, run: actions.window },
      null,
      { label: shortcutLabel("settings"), shortcut: prefs.shortcuts.settings, run: actions.settings },
      { label: t("保存并退出", "Save and exit"), run: () => run(ipc.exit) },
    ] });
  }

  hotkeys.current = event => {
    if (event.isComposing || event.defaultPrevented || !layout) return;
    const key = event.key.toLowerCase();
    if (deleteTarget) return;
    const action = shortcutAction(event, currentPrefs.current.shortcuts);
    if (!action && key === "f11" && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey) {
      event.preventDefault();
      toggleFocusMode();
      return;
    }
    if (control && control !== "snapshots") {
      if (action) {
        event.preventDefault();
        if (action === "palette" || action === "settings" || action === "folderSearch") actions[action]();
      }
      return;
    }
    if (key === "escape") {
      if (menu) setMenu(null);
      else if (convert !== null) setConvert(null);
      else if (renaming !== null) setRenaming(null);
      else if (control === "snapshots") closeControl();
      else if (drawer) setDrawer(false);
      else if (find) closeFind();
      else if (statsOpen) setStatsOpen(false);
      // The reader's lightbox closes itself on Esc and stops the event, so reaching here means
      // no overlay is open and leaving the reading view is what the key should do.
      else if (reading) toggleReading();
      return;
    }
    if (action) { event.preventDefault(); actions[action](); return; }
    // Layer flow: Alt+N focuses a layer, Alt+Shift+N overlays or hides it, like clicking its eye.
    if (event.altKey && !event.ctrlKey && !event.metaKey && layout.layers.length && /^[1-9]$/.test(key)) {
      const layer = layout.layers[Number(key) - 1];
      if (!layer) return;
      event.preventDefault();
      if (event.shiftKey) run(() => ipc.updateLayer(layer.id, { visible: !layer.visible }));
      else if (!layer.is_primary) run(() => ipc.updateLayer(layer.id, { is_primary: true }));
      return;
    }
    // Only intercept Alt+Backspace while there is somewhere to go back to, so an unlayered
    // window keeps whatever the platform does with that chord.
    if (event.altKey && !event.ctrlKey && !event.metaKey && key === "backspace" && jumpStack.current.length) {
      event.preventDefault();
      jumpBack();
      return;
    }
    if (event.altKey && !event.ctrlKey && !event.shiftKey && !event.metaKey && !control && !menu && !find
      && (event.key === "ArrowLeft" || event.key === "ArrowRight")) {
      event.preventDefault();
      run(() => openAdjacent(event.key === "ArrowLeft" ? -1 : 1));
      return;
    }
    if (!event.ctrlKey || event.altKey || event.metaKey) {
      if (key === " " && host.current!.contains(event.target as Node) && page(pool.current!.view, event.shiftKey)) event.preventDefault();
      return;
    }
    if (/^[1-9]$/.test(key)) {
      event.preventDefault();
      const tab = tabs[Number(key) - 1];
      if (tab) activate(tab.id);
    } else if (key === "+" || key === "=" || key === "-" || key === "0") {
      event.preventDefault();
      zoom.current(key === "0" ? "reset" : key === "-" ? -1 : 1);
    }
  };
  const editor = pool.current;
  const active = editor?.active;
  const mountedDoc = active?.docId ?? null;
  const quick = layout?.kind === "quick";
  const bodyMounted = layout !== null && mountedDoc === layout.active_doc;
  useLayoutEffect(() => {
    if (!capabilities || !bodyMounted || firstFrameSent.current) return;
    const frame = window.setTimeout(() => {
      if (quick && mountedDoc !== null) editor!.focus(mountedDoc);
      firstFrameSent.current = true;
      void ipc.windowFirstFrame().then(() => {
        if (capabilities.file_association) {
          window.setTimeout(() => { void ipc.registerTxtHandler().catch(report); }, 0);
        }
      }).catch(report);
    }, 0);
    return () => clearTimeout(frame);
  }, [bodyMounted, capabilities, editor, mountedDoc, quick, report]);
  useLayoutEffect(() => {
    if (quickRefill === null || quickRefill !== mountedDoc) return;
    editor!.focus(quickRefill);
    setQuickRefill(null);
    void ipc.windowFirstFrame(quickRefill).catch(report);
  }, [editor, mountedDoc, quickRefill, report]);

  const currentWindows = useMemo(
    () => layout ? [...windows.filter(window => window.id !== layout.id), layout] : windows,
    [layout, windows],
  );
  // Only the reader needs the whole body as a string, so it is subscribed lazily and the
  // string is memoised on the Text identity to keep useSyncExternalStore cheap.
  const bodyCache = useRef<{ source: unknown; text: string }>({ source: null, text: "" });
  const readerBody = useSyncExternalStore(
    useCallback((receive: () => void) => (editor ? editor.subscribeBody(receive) : () => {}), [editor]),
    useCallback(() => {
      const source = reading && editor ? editor.getBody() : null;
      if (bodyCache.current.source !== source) bodyCache.current = { source, text: source ? String(source) : "" };
      return bodyCache.current.text;
    }, [editor, reading]),
  );
  const layoutTabs = layout?.tabs;
  const layoutLayers = layout?.layers;
  /** With layers the ribbon only carries the main canvas layer, so stacked documents stay out of the way. */
  const primaryLayer = layoutLayers?.find(layer => layer.is_primary) ?? null;
  const tabs = useMemo<TabLabel[]>(() => {
    const colors = new Map((layoutLayers ?? []).map(layer => [layer.id, layer.color as LayerColor]));
    const shown = primaryLayer
      ? (layoutTabs ?? []).filter(tab => !tab.layer_id || tab.layer_id === primaryLayer.id)
      : layoutTabs ?? [];
    return shown.map(tab => {
      const doc = documents.get(tab.doc_id);
      return {
        id: tab.doc_id, name: doc?.name ?? (doc?.is_draft ? t("未命名草稿", "Untitled draft") : t("正在读取…", "Loading…")),
        path: doc?.path ?? null, draft: doc?.is_draft ?? false,
        format: doc ? editor?.getFormat(doc.id) ?? documentExtension(doc.path) : null,
        dirty: Boolean(doc?.pending || editor?.dirty(tab.doc_id)), readOnly: tab.read_only,
        layerColor: layoutLayers?.length ? colors.get(tab.layer_id ?? primaryLayer?.id ?? "") ?? null : null,
      };
    });
  }, [layoutTabs, layoutLayers, primaryLayer, documents, editor, structureVersion, prefs.language]);
  const titlebarActions = {
    activate: useEvent(activate),
    closeTab: useEvent(closeTab),
    create: useEvent(create),
    toggleDrawer: useEvent(() => setDrawer(value => !value)),
    palette: useEvent(actions.palette),
    toggleLayers: useEvent(() => setLayersOpen(value => !value)),
    togglePinned: useEvent(() => run(() => ipc.pin(!layout!.pinned))),
    more: useEvent(more),
    tabMenu: useEvent(tabMenu),
    beginRename: setRenaming,
    cancelRename: useEvent(() => setRenaming(null)),
    rename: useEvent(rename),
    reorder: useEvent(async (id: number, position: number) => {
      // The ribbon may only show the main layer, so the drop index has to be translated
      // back into a position inside the window's full tab list.
      const all = windowState.current!.tabs;
      const primary = windowState.current!.layers.find(layer => layer.is_primary);
      const shown = primary ? all.filter(tab => !tab.layer_id || tab.layer_id === primary.id) : all;
      const others = shown.filter(tab => tab.doc_id !== id);
      const before = position >= others.length ? null : others[position];
      await ipc.moveTab(id, before ? all.findIndex(tab => tab.doc_id === before.doc_id) : all.length);
    }),
    drop: useEvent(dropTab),
    closeWindow: useEvent(() => run(ipc.closeWindow)),
    report,
  };
  const drawerActions = {
    chooseFolder: useEvent(() => run(chooseFolder)),
    bindParent: useEvent(() => run(bindParent)),
    unbind: useEvent(() => run(async () => { await ipc.setFolder(null); setDrawer(true); })),
    open: useEvent((file: DrawerFile) => run(() => openFromDrawer(file, false), file.document?.id ?? null)),
    openNew: useEvent((file: DrawerFile) => run(() => openFromDrawer(file, true), file.document?.id ?? null)),
    create: useEvent(async (name: string, relative: string | null) => { focus(await ipc.createFile(name, relative)); setDrawer(false); }),
    jump: useEvent(jump),
    palette: titlebarActions.palette,
    settings: useEvent(actions.settings),
    report,
  };
  const syncCount = active ? currentWindows.filter(window => window.tabs.some(tab => tab.doc_id === active.docId)).length : 0;
  const { notes: marginNotes } = useMarginNotes(editor ?? null, activeId, report);
  const overlayLayers = useMemo(
    () => (layout?.layers ?? []).filter(layer => layer.visible && !layer.is_primary),
    [layout?.layers],
  );
  const deckCards = useMemo(() => deckKeys.flatMap(key => {
    const note = marginNotes.find(entry => noteKey(entry) === key);
    return note ? [{ key, note }] : [];
  }), [deckKeys, marginNotes]);
  const deckOpen = overlayLayers.length > 0 || deckCards.length > 0;
  const openKeys = useMemo(() => new Set(deckKeys), [deckKeys]);
  const layerDot = overlayLayers[0]?.color ?? null;

  // Which lines the canvas is showing drives the "this bookmark is on screen" nudge.
  useEffect(() => {
    const view = editor?.view;
    if (!view) return;
    let timer: number | undefined;
    const measure = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        if (!view.state.doc.length) { setViewport(null); return; }
        const top = view.scrollDOM.scrollTop;
        const bottom = top + view.scrollDOM.clientHeight;
        const from = view.state.doc.lineAt(Math.min(view.lineBlockAtHeight(top).from, view.state.doc.length)).number;
        const to = view.state.doc.lineAt(Math.min(view.lineBlockAtHeight(bottom).to, view.state.doc.length)).number;
        setViewport(previous => previous && previous.from === from && previous.to === to ? previous : { from, to });
      }, 160);
    };
    view.scrollDOM.addEventListener("scroll", measure, { passive: true });
    measure();
    return () => {
      window.clearTimeout(timer);
      view.scrollDOM.removeEventListener("scroll", measure);
    };
  }, [editor, activeId, structureVersion]);

  // Splitting or closing the deck changes the canvas width, so CodeMirror has to re-measure.
  useEffect(() => {
    const frame = requestAnimationFrame(() => pool.current?.view.requestMeasure());
    return () => cancelAnimationFrame(frame);
  }, [deckOpen, deckWidth, layersPinned, layersOpen]);
  const dirty = active && (active.summary.pending || editor!.dirty(active.docId));
  const pathLabel = active?.summary.path ?? (active?.summary.is_draft ? t("临时草稿", "Draft") : "");
  const showEncoding = active && active.summary.encoding !== "utf-8";

  return (
    <main className={"shell" + (externalDrag ? " os-drop" : "") + (layout?.kind === "quick" ? " quick" : "") + (focusMode ? " focus-mode" : "")}
      onPointerDown={event => {
        const target = event.target as Element;
        if (menu && !target.closest(".popup,.title-actions")) setMenu(null);
        if (statsOpen && !target.closest(".stats-popup,.word-count")) setStatsOpen(false);
      }}>
      {focusMode && <button type="button" className="focus-exit" onClick={toggleFocusMode}
        aria-label={t("退出专注（F11）", "Exit focus (F11)")}>{t("退出专注（F11）", "Exit focus (F11)")}</button>}
      {layout ? <Titlebar tabs={tabs} active={layout.active_doc} pinned={layout.pinned}
        drawerOpen={drawer} shortcuts={prefs.shortcuts} frozen={editor!.frozen} mergePreview={mergePreview} renaming={renaming}
        layersOpen={layersOpen} layerDot={layerDot}
        {...titlebarActions} />
        : <header className="titlebar starting" data-tauri-drag-region>{t("泉涌", "QuanY")}</header>}
      <section className={"workspace" + (deckOpen ? " has-deck" : "") + (layersOpen && layersPinned ? " has-pinned" : "")}>
        <div className={"canvas" + (prefs.margin_side === "left" ? " margin-left" : "")}>
          <div className={"writing" + (!active ? " writing-empty" : "")} ref={host} onPointerDown={() => { if (drawer) setDrawer(false); }} />
          {layout && !quick && (marginNotes.length > 0 || layout.layers.length > 0) && (
            <MarginTabs notes={marginNotes} side={prefs.margin_side} layers={layout.layers} viewport={viewport}
              openKeys={openKeys} jump={jumpToNote} compare={compareNote}
              edit={note => compareNote(note)}
              remove={note => run(() => ipc.deleteMarginNote(note.id), note.doc_id)}
              create={kind => { if (activeId !== null) run(() => addMarginNote(kind), activeId); }} />
          )}
        </div>
        {layout && !layout.tabs.length && <button className="empty-editor" type="button" onClick={create}><FileText />{t("新建草稿", "New draft")}</button>}
        {reading && markdownActive && active && (
          <Suspense fallback={null}>
            <MarkdownReader body={readerBody} docId={active.summary.is_draft ? null : active.docId} scrollFraction={readerScroll.current}
              shortcut={prefs.shortcuts.toggleReading} exit={toggleReading} />
          </Suspense>
        )}
        {layout && drawer && <Drawer key={layout.folder ?? ""} layout={layout} windows={currentWindows} documents={documents}
          body={editor!} activeFormat={activeFormat} locale={locale} {...drawerActions} />}
        <Suspense fallback={null}>
          {control === "snapshots" && active && <Snapshots key={active.docId} docId={active.docId}
            body={editor!} readOnly={editor!.view.state.readOnly}
            mark={() => checkpoint(active.docId)}
            restore={body => {
              const view = editor!.view;
              view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: body }, annotations: isolateHistory.of("full"), userEvent: "input.restore" });
            }} close={closeControl} />}
          {find && active && !reading && <FindBar view={editor!.view} request={find} close={closeFind} />}
        </Suspense>
        {convert !== null && <section className="confirm-card" role="dialog" aria-label={t("转换为 UTF-8", "Convert to UTF-8")}>
          <span>{t("转换为 UTF-8 保存？", "Save this file as UTF-8?")}</span>
          <div><button type="button" onClick={() => setConvert(null)}>{t("取消", "Cancel")}</button>
            <button type="button" className="accent" onClick={() => {
              const id = convert;
              setConvert(null);
              run(async () => {
                await editor!.withLockedTab(id, async () => {
                  await editor!.save(id, null, false);
                  editor!.updateMetadata(await ipc.toUtf8(id));
                });
              }, id);
            }}>{t("转换", "Convert")}</button></div>
        </section>}
        {diskConflict && <div className="save-error disk-conflict" role="status">
          <span>{diskConflict.missing
            ? t("磁盘上的原文件已找不到，你的本地内容已安全保留。", "The original file is missing. Your local copy is safe.")
            : t("磁盘上的原文件已被外部程序修改，你的本地改动已安全保留。", "Another application changed the original file. Your local edits are safe.")}</span>
          <div>
            <button type="button" disabled={diskConflict.missing} onClick={() =>
              run(() => pool.current!.resolveConflict(diskConflict.doc_id, false), diskConflict.doc_id)
            }>{t("载入磁盘新版", "Load disk version")}</button>
            <button type="button" disabled={diskConflict.missing} onClick={() =>
              run(() => pool.current!.resolveConflict(diskConflict.doc_id, true), diskConflict.doc_id)
            }>{t("保留我的并覆盖磁盘", "Keep mine and overwrite")}</button>
            <button type="button" onClick={() => save(diskConflict.doc_id, true)}>{t("另存为", "Save as")}</button>
          </div>
          <button type="button" className="icon-button" aria-label={t("关闭提示", "Dismiss message")}
            onClick={() => pool.current!.dismissConflict(diskConflict.doc_id)}><X /></button>
        </div>}
        {notice && !diskConflict && <div className="save-error" role="alert">
          <span>{notice.message}</span>
          {notice.docId !== null && <div>
            <button type="button" onClick={() => {
              const id = notice.docId!;
              run(async () => { await pool.current!.save(id); setNotice(null); }, id);
            }}>{t("重试", "Retry")}</button>
            <button type="button" onClick={() => save(notice.docId!, true)}>{t("另存为", "Save as")}</button>
          </div>}
          <button type="button" className="icon-button" aria-label={t("关闭提示", "Dismiss message")} onClick={() => setNotice(null)}><X /></button>
        </div>}
        {toast && <aside className="toast" role="status">{toast}</aside>}
        <Suspense fallback={null}>
          {layout && !quick && layersOpen && (
            <LayersPanel layout={layout} documents={documents} side={prefs.margin_side} pinned={layersPinned}
              togglePin={() => setLayersPinned(value => !value)} close={() => setLayersOpen(false)}
              openInCanvas={docId => run(() => openInCanvas(docId, null), docId)}
              openInDeck={(layerId, docId) => {
                const layer = layout.layers.find(entry => entry.id === layerId);
                if (layer && !layer.visible) run(() => ipc.updateLayer(layerId, { visible: true }));
                setFocusedCard("tab:" + docId);
              }}
              report={report} />
          )}
          {layout && !quick && deckOpen && (
            <ReferenceDeck layout={layout} documents={documents} side={prefs.margin_side} width={deckWidth}
              cards={deckCards} focusedCard={focusedCard} focusCard={setFocusedCard}
              resize={width => {
                setDeckWidth(width);
                try { localStorage.setItem(DECK_WIDTH_KEY, String(width)); } catch { /* keep it in memory */ }
              }}
              hideLayer={layerId => run(() => ipc.updateLayer(layerId, { visible: false }))}
              removeCard={key => setDeckKeys(keys => keys.filter(entry => entry !== key))}
              openInCanvas={(docId, line) => run(() => openInCanvas(docId, line), docId)}
              tearOff={tearOff} report={report} />
          )}
        </Suspense>
      </section>
      <footer className="statusbar">
        <div className="status-left">
          {active && <i className={"status-dot" + (active.summary.is_draft ? " draft" : dirty ? " dirty" : "")} />}
          {pathLabel && <span className="status-path" title={pathLabel}>{pathLabel}</span>}
          {active?.summary.is_draft && <button type="button" className={"status-chip draft-format format-" + activeFormat}
            aria-pressed={markdownActive} title={t("切换草稿 TXT / Markdown 模式", "Toggle draft TXT / Markdown mode")}
            onClick={() => editor!.toggleDraftFormat(active.docId)}>{activeFormat.toUpperCase()}</button>}
          {markdownActive && <button type="button" className={"status-chip md-mode" + (reading ? " on" : "")}
            title={t(`切换阅读视图与源码编辑（${prefs.shortcuts.toggleReading}）`, `Toggle the reading view and source editing (${prefs.shortcuts.toggleReading})`)}
            onClick={toggleReading}>{reading ? <PencilLine /> : <BookOpen />}
            {reading ? t("编辑源码", "Edit source") : t("阅读视图", "Reading view")}</button>}
          {active?.readOnly && <button type="button" className="status-chip locked" title={t("点击恢复编辑", "Click to resume editing")}
            onClick={() => readOnly(active.docId, false)}><LockKeyhole />{t("只读阅读", "Read only")}</button>}
          {syncCount > 1 && <span className="sync-chip">· {syncCount}{t(" 窗同步", " windows synced")}</span>}
          {showEncoding && <button type="button" className="status-chip encoding" title={t("转换为 UTF-8", "Convert to UTF-8")}
            onClick={() => setConvert(active.docId)}>{encodingName(active.summary.encoding)}</button>}
        </div>
        {editor && <WordCount editor={editor} metric={metric} open={statsOpen} toggle={() => setStatsOpen(value => !value)} />}
      </footer>
      {statsOpen && editor && <StatsPopup editor={editor} metric={metric} chooseMetric={chooseMetric} close={() => setStatsOpen(false)} />}
      {menu && <Popup menu={menu} close={() => setMenu(null)} />}
      <Suspense fallback={null}>
        {layout && control === "commands" && <Palette layout={layout} windows={currentWindows} documents={documents}
          recent={prefs.recent_documents} body={editor!}
          commands={paletteCommands()} close={closeControl} goto={goto}
          open={file => run(() => openFromDrawer(file, false), file.document?.id ?? null)} />}
        {layout && control === "folder-search" && <FolderSearch folder={layout.folder} choose={() => chooseFolder(false)} open={openHit} close={closeControl} />}
        {deleteTarget && <DeleteFile target={deleteTarget}
          close={() => { setDeleteTarget(null); requestAnimationFrame(() => pool.current?.view.focus()); }}
          confirm={() => ipc.deleteDocument(deleteTarget.id, deleteTarget.path)} />}
      </Suspense>
    </main>
  );
}
