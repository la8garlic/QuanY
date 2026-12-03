
import { FileText, LockKeyhole, X } from "lucide-react";
import { createRoot } from "react-dom/client";
import { useCallback, useEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { Drawer, type DrawerFile } from "./drawer";
import { FindBar, type FindRequest } from "./find-bar";
import { defaultExtension, fileName, parentPath, type OutlineItem } from "./formats";
import { errorText, locale, t } from "./i18n";
import { desktop, ipc, listen, type DocumentSummary, type TabDropTarget, type WindowSession } from "./ipc";
import { applyPreferences, defaultPrefs, updatePreference, type Preferences } from "./preferences";
import { manuscriptStats } from "./statistics";
import { TabPool } from "./tabs";
import { Titlebar, type TabLabel } from "./titlebar";
import { page } from "./writing";
import "./style.css";

type Feature = "commands" | "settings" | "folder-search" | "snapshots";
interface MenuItem { label: string; run(): void; shortcut?: string; disabled?: boolean }
interface Menu { x: number; y: number; items: (MenuItem | null)[]; appearance?: boolean }
interface Failure { message: string; docId: number | null }

function Appearance({ prefs, change }: { prefs: Preferences; change<K extends keyof Preferences>(key: K, value: Preferences[K]): void }) {
  return (
    <details className="appearance">
      <summary>{t("外观与排版", "Appearance and typography")}</summary>
      <label>{t("主题", "Theme")}<select value={prefs.theme} onChange={event => change("theme", event.target.value as Preferences["theme"])}>
        <option value="night">{t("深夜黑", "Midnight")}</option><option value="paper">{t("宣纸白", "Rice paper")}</option>
      </select></label>
      <label>{t("字体", "Font")}<select value={prefs.font} onChange={event => change("font", event.target.value as Preferences["font"])}>
        <option value="sans">{t("无衬线", "Sans serif")}</option><option value="serif">{t("宋体", "Serif")}</option><option value="mono">{t("等宽", "Monospace")}</option>
      </select></label>
      <label>{t("正文宽度", "Text width")}<select value={prefs.width} onChange={event => change("width", event.target.value as Preferences["width"])}>
        <option value="reading">{t("阅读宽度", "Reading")}</option><option value="full">{t("铺满窗口", "Full width")}</option>
      </select></label>
      <label>{t("行距", "Line spacing")}<select value={prefs.leading} onChange={event => change("leading", Number(event.target.value))}>
        <option value="1.6">{t("紧凑", "Compact")}</option><option value="1.88">{t("标准", "Standard")}</option><option value="2.15">{t("宽松", "Loose")}</option>
      </select></label>
      <label>{t("段间距", "Paragraph spacing")}<select value={prefs.paragraph_spacing} onChange={event => change("paragraph_spacing", event.target.value as Preferences["paragraph_spacing"])}>
        <option value="compact">{t("紧凑", "Compact")}</option><option value="comfortable">{t("舒适", "Comfortable")}</option><option value="loose">{t("宽松", "Loose")}</option>
      </select></label>
      <label>{t("自动换行", "Wrap lines")}<input type="checkbox" checked={prefs.wrap} onChange={event => change("wrap", event.target.checked)} /></label>
    </details>
  );
}

function Popup({ menu, close, children }: { menu: Menu; close(): void; children?: ReactNode }) {
  const node = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const first = node.current!.querySelector<HTMLButtonElement>("button:not(:disabled)");
    first?.focus({ preventScroll: true });
  }, [menu]);
  return (
    <div className="popup" ref={node} role="menu" aria-label={t("操作", "Actions")}
      style={{ left: Math.max(8, Math.min(menu.x, window.innerWidth - 246)),
        top: Math.max(8, Math.min(menu.y, window.innerHeight - Math.min(330, 30 * menu.items.length + 18))) }}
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
      {children}
    </div>
  );
}

function App() {
  const host = useRef<HTMLDivElement>(null);
  const pool = useRef<TabPool>(null);
  const windowState = useRef<WindowSession | null>(null);
  const [layout, setLayout] = useState<WindowSession | null>(null);
  const [windows, setWindows] = useState<WindowSession[]>([]);
  const [documents, setDocuments] = useState<ReadonlyMap<number, DocumentSummary>>(new Map());
  const [prefs, setPrefs] = useState(defaultPrefs);
  const currentPrefs = useRef(defaultPrefs);
  const [drawer, setDrawer] = useState(false);
  const [renaming, setRenaming] = useState<number | null>(null);
  const [find, setFind] = useState<FindRequest | null>(null);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [notice, setNotice] = useState<Failure | null>(null);
  const [toast, setToast] = useState("");
  const [mergePreview, setMergePreview] = useState(false);
  const [externalDrag, setExternalDrag] = useState(false);
  const [convert, setConvert] = useState<number | null>(null);
  const [, redraw] = useState(0);

  const toastTimer = useRef<number | undefined>(undefined);
  const zoomTimer = useRef<number | undefined>(undefined);
  const focusTarget = useRef<number | null>(null);
  const inventoryTimer = useRef<number | undefined>(undefined);
  const inventoryGeneration = useRef(0);
  const latestMeta = useRef(new Map<number, number>());
  const metaClock = useRef(0);
  const incomingDrops = useRef<(paths: string[]) => Promise<void>>(async () => {});
  const hotkeys = useRef<(event: KeyboardEvent) => void>(() => {});
  const layoutClock = useRef(0);

  const report = useCallback((error: unknown, docId: number | null = null) => {
    const message = errorText(error);
    setNotice(previous => docId === null && previous?.docId != null && message.includes(previous.message)
      ? previous : { message, docId });
  }, []);

  function run(action: () => Promise<unknown>, docId: number | null = null) {
    void action().catch(error => report(error, docId));
  }

  function notify(message: string) {
    clearTimeout(toastTimer.current);
    setToast(message);
    toastTimer.current = window.setTimeout(() => setToast(""), 2200);
  }

  function phaseThree(feature: Feature) {
    setDrawer(false);
    const name = {
      commands: t("总控面板", "Command palette"), settings: t("设置中心", "Settings"),
      "folder-search": t("文件夹全文搜索", "Search folder contents"), snapshots: t("版本快照", "Snapshots"),
    }[feature];
    notify(name + t("将在下一阶段接入", " arrives in Phase 3"));
  }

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

  const receiveLayout = useCallback((snapshot: WindowSession) => {
    layoutClock.current++;
    windowState.current = snapshot;
    pool.current!.setLayout(snapshot);
    setLayout(snapshot);

    if (snapshot.active_doc === null) setFind(null);
  }, []);

  const receivePrefs = useCallback((next: Preferences) => {
    currentPrefs.current = next;
    applyPreferences(next);
    pool.current!.setPreferences(next);
    setPrefs(next);
  }, []);

  useEffect(() => {
    let disposed = false;
    const mounted = new TabPool(host.current!, currentPrefs.current, () => {
      redraw(value => value + 1);
      if (focusTarget.current !== null && mounted.active?.docId === focusTarget.current) {
        const id = focusTarget.current;
        focusTarget.current = null;
        requestAnimationFrame(() => { if (!disposed) mounted.focus(id); });
      }
    }, metadata, report);
    pool.current = mounted;
    const listening = [
      listen("window-session-changed", receiveLayout),
      listen("windows-changed", refreshInventory),
      listen("doc-patched", patch => mounted.patched(patch)),
      listen("doc-reloaded", patch => mounted.reloaded(patch)),
      listen("doc-meta-changed", doc => mounted.updateMetadata(doc)),
      listen("document-deleted", id => {
        latestMeta.current.set(id, ++metaClock.current);
        setDocuments(previous => {
          const next = new Map(previous);
          next.delete(id);
          return next;
        });
      }),
      listen("prefs-changed", ({ key, value }) => receivePrefs(updatePreference(currentPrefs.current, key, value))),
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
      const stored = await ipc.listPrefs();
      if (disposed) return;
      receivePrefs(Object.entries(stored).reduce((result, [key, value]) => updatePreference(result, key, value), defaultPrefs));
      const clock = layoutClock.current;
      const snapshot = await ipc.windowReady();
      if (disposed) return;
      if (clock === layoutClock.current) receiveLayout(snapshot);
      refreshInventory();
      const info = await ipc.runtimeInfo();
      if (info.capabilities.file_association && !disposed) await ipc.registerTxtHandler();
    })().catch(error => { if (!disposed) report(error); });
    const key = (event: KeyboardEvent) => hotkeys.current(event);
    window.addEventListener("keydown", key);
    return () => {
      disposed = true;
      for (const listeningPromise of listening) void listeningPromise.then(unlisten => unlisten(), () => {});
      window.removeEventListener("keydown", key);
      clearTimeout(toastTimer.current);
      clearTimeout(zoomTimer.current);
      clearTimeout(inventoryTimer.current);
      inventoryGeneration.current++;
      mounted.dispose();
      pool.current = null;
    };
  }, [metadata, receiveLayout, receivePrefs, refreshInventory, report]);

  function changePreference<K extends keyof Preferences>(key: K, value: Preferences[K]) {
    receivePrefs({ ...currentPrefs.current, [key]: value });
    run(async () => {
      try { await ipc.setPref(key, value); }
      catch (error) {
        const stored = await ipc.listPrefs();
        receivePrefs(updatePreference(currentPrefs.current, key, stored[key] ?? defaultPrefs[key]));
        throw error;
      }
    });
  }

  const zoom = useRef<(delta: number | "reset") => void>(() => {});
  zoom.current = delta => {
    const current = currentPrefs.current.text_size;
    const size = delta === "reset" ? defaultPrefs.text_size : Math.max(12, Math.min(36, current + delta));
    if (current === size) return;
    receivePrefs({ ...currentPrefs.current, text_size: size });
    clearTimeout(zoomTimer.current);
    zoomTimer.current = window.setTimeout(() => changePreference("text_size", currentPrefs.current.text_size), 140);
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

  async function chooseFolder() {
    const folder = await ipc.chooseFolder(windowState.current!.folder);
    if (folder) {
      if (windowState.current!.kind === "quick") await ipc.newWindow({ kind: "path", path: folder });
      else {
        await ipc.setFolder(folder);
        setDrawer(true);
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
        const chosen = await ipc.choosePath(true, doc?.name ?? t("未命名", "Untitled") + "." + defaultExtension);
        if (!chosen) return;
        await editor.save(id, chosen);
      } else await editor.save(id);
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
        await editor.save(id);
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
      await editor.save(id);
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
    setFind(previous => ({ replace, sequence: (previous?.sequence ?? 0) + 1 }));
  }

  function closeFind() {
    setFind(null);
    pool.current?.view.focus();
  }

  function jump(item: OutlineItem) {
    const view = pool.current!.view;
    if (item.pos > view.state.doc.length) return;
    setDrawer(false);
    const top = Math.max(0, view.lineBlockAt(item.pos).top - view.scrollDOM.clientHeight * 0.28);
    view.dispatch({ selection: { anchor: item.pos } });
    view.focus();
    view.scrollDOM.scrollTo({ top, behavior: "smooth" });
  }

  function tabMenu(event: MouseEvent<HTMLDivElement>, tab: TabLabel) {
    event.preventDefault();
    const id = tab.id;
    setMenu({ x: event.clientX, y: event.clientY, items: [
      { label: t("重命名", "Rename"), shortcut: "F2", run: () => setRenaming(id) },
      { label: t("独立成窗", "Detach to window"), run: () => run(() => detach(id), id) },
      { label: t("在新窗口同步打开", "Open a synced copy"), run: () => openElsewhere(id, tab.readOnly) },
      { label: tab.readOnly ? t("恢复编辑", "Resume editing") : t("只读阅读", "Read-only reading"), run: () => readOnly(id, !tab.readOnly) },
      { label: t("在资源管理器中显示", "Show in Explorer"), disabled: !tab.path, run: () => run(() => ipc.reveal(id), id) },
      null,
      { label: t("关闭标签", "Close tab"), shortcut: "Ctrl+W", run: () => closeTab(id) },
      { label: t("关闭其他标签", "Close other tabs"), disabled: layout!.tabs.length < 2, run: () => run(async () => {
        const others = windowState.current!.tabs.filter(tab => tab.doc_id !== id);
        await ipc.activateTab(id);
        for (const tab of others) {
          await pool.current!.withLockedTab(tab.doc_id, async () => {
            await pool.current!.save(tab.doc_id);
            await ipc.closeTab(tab.doc_id);
          });
        }
        focus(id);
      }) },
    ] });
  }

  function more(event: MouseEvent<HTMLButtonElement>) {
    const active = layout!.active_doc;
    const currentTab = layout!.tabs.find(tab => tab.doc_id === active);
    const location = event.currentTarget.getBoundingClientRect();
    if (menu?.appearance) { setMenu(null); return; }
    setMenu({ x: location.right - 228, y: location.bottom + 6, appearance: true, items: [
      { label: t("查找 / 替换", "Find / Replace"), shortcut: "Ctrl+F / Ctrl+H", disabled: active === null, run: () => openFind(false) },
      { label: currentTab?.read_only ? t("恢复编辑", "Resume editing") : t("只读阅读", "Read-only reading"),
        disabled: !currentTab, run: () => readOnly(active!, !currentTab!.read_only) },
      { label: t("版本快照", "Snapshots"), disabled: active === null, run: () => phaseThree("snapshots") },
      null,
      { label: t("打开文件", "Open file"), shortcut: "Ctrl+O", run: () => run(chooseFile) },
      { label: t("打开文件夹", "Open folder"), run: () => run(chooseFolder) },
      { label: t("文件夹全文搜索", "Search folder contents"), shortcut: "Ctrl+Shift+F", disabled: !layout!.folder, run: () => phaseThree("folder-search") },
      { label: t("另存为", "Save as"), shortcut: "Ctrl+Shift+S", disabled: active === null, run: () => save(active!, true) },
      null,
      { label: t("当前标签独立成窗", "Detach current tab"), disabled: active === null, run: () => run(() => detach(active!), active) },
      { label: t("合并全部编辑窗口", "Merge editor windows"), disabled: !windows.some(window => window.id !== desktop.label && window.kind === "editor"), run: () => run(ipc.mergeWindows) },
      { label: t("新建独立窗口", "New window"), shortcut: "Ctrl+N", run: () => run(() => ipc.newWindow({ kind: "empty" })) },
      null,
      { label: t("设置中心", "Settings"), shortcut: "Ctrl+,", run: () => phaseThree("settings") },
      { label: t("保存并退出", "Save and exit"), run: () => run(ipc.exit) },
    ] });
  }

  hotkeys.current = event => {
    if (event.isComposing || event.defaultPrevented || !layout) return;
    const active = layout.active_doc;
    const key = event.key.toLowerCase();
    if (key === "escape") {
      if (menu) setMenu(null);
      else if (convert !== null) setConvert(null);
      else if (renaming !== null) setRenaming(null);
      else if (drawer) setDrawer(false);
      else if (find) closeFind();
      return;
    }
    if (!event.ctrlKey || event.altKey || event.metaKey) {
      if (key === "f2" && active !== null) { event.preventDefault(); setRenaming(active); }
      else if (key === " " && host.current!.contains(event.target as Node) && page(pool.current!.view, event.shiftKey)) event.preventDefault();
      return;
    }
    const actions: Record<string, () => void> = {
      t: event.shiftKey ? () => run(async () => {
        const restored = await ipc.reopenClosed();
        if (restored?.id === desktop.label && restored.active_doc !== null) focus(restored.active_doc);
        if (!restored) notify(t("没有最近关闭的标签", "No recently closed tabs"));
      }) : create,
      n: () => run(() => ipc.newWindow({ kind: "empty" })),
      w: () => { if (active !== null) closeTab(active); else run(ipc.closeWindow); },
      b: () => setDrawer(value => !value),
      f: event.shiftKey ? () => phaseThree("folder-search") : () => openFind(false),
      h: () => openFind(true),
      s: () => { if (active !== null) save(active, event.shiftKey); },
      o: () => run(chooseFile),
      k: () => phaseThree("commands"),
      ",": () => phaseThree("settings"),
      "+": () => zoom.current(1), "=": () => zoom.current(1), "-": () => zoom.current(-1), "0": () => zoom.current("reset"),
    };
    if (/^[1-9]$/.test(key)) {
      event.preventDefault();
      const tab = layout.tabs[Number(key) - 1];
      if (tab) activate(tab.doc_id);
      return;
    }
    const action = actions[key];
    if (action) { event.preventDefault(); action(); }
  };

  const editor = pool.current;
  const active = editor?.active;
  const currentWindows = layout ? [...windows.filter(window => window.id !== layout.id), layout] : windows;
  const tabs: TabLabel[] = layout?.tabs.map(tab => {
    const doc = documents.get(tab.doc_id);
    return {
      id: tab.doc_id, name: doc?.name ?? (doc?.is_draft ? t("未命名草稿", "Untitled draft") : t("正在读取…", "Loading…")),
      path: doc?.path ?? null, draft: doc?.is_draft ?? false,
      dirty: Boolean(doc?.pending || editor?.dirty(tab.doc_id)), readOnly: tab.read_only,
    };
  }) ?? [];
  const syncCount = active ? currentWindows.filter(window => window.tabs.some(tab => tab.doc_id === active.docId)).length : 0;
  const dirty = active && (active.summary.pending || editor!.dirty(active.docId));
  const pathLabel = active?.summary.path ?? (active?.summary.is_draft ? t("临时草稿", "Draft") : "");
  const showEncoding = active && active.summary.encoding !== "utf-8";
  const encodingLabel: Record<string, string> = {
    "utf-8-bom": "UTF-8 BOM", "utf-16-le": "UTF-16 LE", "utf-16-be": "UTF-16 BE", gb18030: "GB18030",
  };
  const stats = active ? manuscriptStats(active.editorState) : null;

  return (
    <main className={"shell" + (externalDrag ? " os-drop" : "") + (layout?.kind === "quick" ? " quick" : "")}
      onPointerDown={event => { if (menu && !(event.target as Element).closest(".popup,.title-actions")) setMenu(null); }}>
      {layout ? <Titlebar tabs={tabs} active={layout.active_doc} pinned={layout.pinned}
        drawerOpen={drawer} frozen={editor!.frozen} mergePreview={mergePreview} renaming={renaming}
        activate={activate} closeTab={closeTab} create={create} toggleDrawer={() => setDrawer(value => !value)}
        palette={() => phaseThree("commands")} togglePinned={() => run(() => ipc.pin(!layout.pinned))}
        more={more} tabMenu={tabMenu} beginRename={id => setRenaming(id)} cancelRename={() => setRenaming(null)}
        rename={rename} reorder={async (id, position) => { await ipc.moveTab(id, position); }} drop={dropTab}
        closeWindow={() => run(ipc.closeWindow)} report={report} />
        : <header className="titlebar starting" data-tauri-drag-region>{t("泉涌", "QuanY")}</header>}
      <section className="workspace">
        <div className={"writing" + (!active ? " writing-empty" : "")} ref={host} onPointerDown={() => { if (drawer) setDrawer(false); }} />
        {layout && !layout.tabs.length && <button className="empty-editor" type="button" onClick={create}><FileText />{t("新建草稿", "New draft")}</button>}
        {layout && drawer && <Drawer key={layout.folder ?? ""} layout={layout} windows={currentWindows} documents={documents}
          body={active?.editorState.doc ?? null} activePath={active?.summary.path ?? null}
          chooseFolder={() => run(chooseFolder)} bindParent={() => run(bindParent)}
          unbind={() => run(async () => { await ipc.setFolder(null); setDrawer(true); })}
          open={file => run(() => openFromDrawer(file, false), file.document?.id ?? null)}
          openNew={file => run(() => openFromDrawer(file, true), file.document?.id ?? null)}
          create={async (name, relative) => { focus(await ipc.createFile(name, relative)); setDrawer(false); }}
          jump={jump} palette={() => phaseThree("commands")} settings={() => phaseThree("settings")} report={report} />}
        {find && active && <FindBar view={editor!.view} request={find} close={closeFind} />}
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
        {notice && <div className="save-error" role="alert">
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
      </section>
      <footer className="statusbar">
        <div className="status-left">
          {active && <i className={"status-dot" + (active.summary.is_draft ? " draft" : dirty ? " dirty" : "")} />}
          {pathLabel && <span className="status-path" title={pathLabel}>{pathLabel}</span>}
          {active?.readOnly && <button type="button" className="status-chip locked" title={t("点击恢复编辑", "Click to resume editing")}
            onClick={() => readOnly(active.docId, false)}><LockKeyhole />{t("只读阅读", "Read only")}</button>}
          {syncCount > 1 && <span className="sync-chip">· {syncCount}{t(" 窗同步", " windows synced")}</span>}
          {showEncoding && <button type="button" className="status-chip encoding" title={t("转换为 UTF-8", "Convert to UTF-8")}
            onClick={() => setConvert(active.docId)}>{encodingLabel[active.summary.encoding]}</button>}
        </div>
        {stats && <output className="word-count" aria-label={t("字数", "Character count")}>
          {stats.选区 > 0 ? stats.选区.toLocaleString(locale) + " / " : ""}{stats.字数.toLocaleString(locale)}{t(" 字", " chars")}
        </output>}
      </footer>
      {menu && <Popup menu={menu} close={() => setMenu(null)}>
        {menu.appearance && <Appearance prefs={prefs} change={changePreference} />}
      </Popup>}
    </main>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
