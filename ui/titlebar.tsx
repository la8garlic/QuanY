
import { CircleAlert, EllipsisVertical, File, FileText, Folder, FolderOpen, Pin, Plus, X } from "lucide-react";
import { memo, useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type PointerEvent as ReactPointerEvent, type RefObject } from "react";
import { stripExtension, type DocumentExtension } from "./formats";
import { t } from "./i18n";
import { ipc, asTabId, type DocId, type TabDropTarget, type TabId } from "./ipc";
import type { Shortcuts } from "./shortcuts";
import { WindowControls } from "./window-controls";

export interface TabLabel {
  /** Stable viewport id; the tab strip is keyed on this, never on the document id. */
  id: TabId;
  docId: DocId;
  name: string;
  path: string | null;
  draft: boolean;
  format: DocumentExtension | null;
  dirty: boolean;
  readOnly: boolean;
  /** Faint locator shown only while the document has two or more open viewports. */
  viewHint?: string;
}

interface Props {
  tabs: TabLabel[];
  active: TabId | null;
  pinned: boolean;
  /** The title-bar reminder that Windows does not open TXT/MD with QuanY yet. */
  showDefaultAppHint?: boolean;
  openDefaultApp?: () => void;
  /** The folder this window is bound to, or `null` for a single-file window. */
  folder: string | null;
  /** The navigation hub is on screen. */
  hubOpen: boolean;
  shortcuts: Shortcuts;
  mergePreview: boolean;
  frozen: boolean;
  renaming: TabId | null;
  activate(id: TabId): void;
  closeTab(id: TabId): void;
  create(): void;
  /** Open or close the navigation hub; the folder icon and Ctrl+K are the same switch. */
  folderTrigger(): void;
  togglePinned(): void;
  more(event: MouseEvent<HTMLButtonElement>): void;
  tabMenu(event: MouseEvent<HTMLDivElement>, tab: TabLabel): void;
  beginRename(id: TabId): void;
  cancelRename(): void;
  rename(id: TabId, name: string): Promise<void>;
  reorder(id: TabId, position: number): Promise<void>;
  drop(id: TabId, target: TabDropTarget): Promise<void>;
  closeWindow(): void;
  report(error: unknown): void;
}

/** Tooltip text with the chord appended. An action left unbound by a conflicting saved
 *  configuration has an empty chord, and must not leave a stray "()" behind. */
function hint(label: string, chord: string) {
  return chord ? label + " (" + chord + ")" : label;
}

interface Drag {
  tab: TabLabel;
  owner: HTMLDivElement;
  pointer: number;
  startX: number;
  startY: number;
  dragging: boolean;
  inside: boolean;
  position: number;
  target: TabDropTarget | null;
  probe: Promise<void> | null;
  lastProbe: number;
}
interface Ghost { name: string; hint: string }

function TabGhost({ name, hint, element }: Ghost & { element: RefObject<HTMLDivElement | null> }) {
  return <div className="tab-ghost" ref={element} style={{ left: 0, top: 0 }}><span>{stripExtension(name)}</span><small>{hint}</small></div>;
}

function RenameField({ tab, commit, cancel, report }: {
  tab: TabLabel; commit(name: string): Promise<void>; cancel(): void; report(error: unknown): void;
}) {
  const [value, setValue] = useState(tab.draft ? "" : stripExtension(tab.name));
  const [busy, setBusy] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => { input.current!.focus(); input.current!.select(); }, []);
  return (
    <input className="tab-rename" ref={input} value={value} readOnly={busy} aria-label={t("文件名", "Filename")}
      placeholder={t("文件名，回车确认", "Filename, then Enter")}
      onChange={event => setValue(event.target.value)}
      onBlur={() => { if (!busy) cancel(); }}
      onKeyDown={event => {
        if (event.nativeEvent.isComposing) return;
        if (event.key === "Escape") { event.stopPropagation(); cancel(); }
        if (event.key !== "Enter" || busy || !value.trim()) return;
        event.preventDefault();
        setBusy(true);
        void commit(value).catch(error => {
          report(error);
          setBusy(false);
          input.current?.focus();
          input.current?.select();
        });
      }} />
  );
}

export const Titlebar = memo(function Titlebar(props: Props) {
  const bar = useRef<HTMLElement>(null);
  const tabList = useRef<HTMLDivElement>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const ghostElement = useRef<HTMLDivElement>(null);
  const active = useRef(props.active);
  active.current = props.active;
  const ghostPoint = useRef({ x: 0, y: 0 });
  const ghostHint = useRef("");
  const gesture = useRef<Drag | null>(null);
  const [ghost, setGhost] = useState<Ghost | null>(null);
  const finishing = useRef(false);
  const pointerHandlers = useRef({ move, end });
  pointerHandlers.current = { move, end };

  useEffect(() => {
    const moving = (event: PointerEvent) => pointerHandlers.current.move(event);
    const released = (event: PointerEvent) => pointerHandlers.current.end(event, false);
    const cancelled = (event: PointerEvent) => pointerHandlers.current.end(event, true);
    window.addEventListener("pointermove", moving);
    window.addEventListener("pointerup", released);
    window.addEventListener("pointercancel", cancelled);
    return () => {
      window.removeEventListener("pointermove", moving);
      window.removeEventListener("pointerup", released);
      window.removeEventListener("pointercancel", cancelled);
    };
  }, []);

  function revealActive() {
    const list = tabList.current!;
    const id = active.current;
    if (id !== null) list.querySelector('[data-tab="' + id + '"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  useLayoutEffect(() => { revealActive(); }, [props.active]);

  useLayoutEffect(() => {
    const observer = new ResizeObserver(revealActive);
    observer.observe(tabList.current!);
    return () => observer.disconnect();
  }, []);

  useLayoutEffect(() => {
    if (ghostElement.current) ghostElement.current.style.transform = `translate3d(${ghostPoint.current.x}px, ${ghostPoint.current.y}px, 0)`;
  }, [ghost]);

  function start(event: ReactPointerEvent<HTMLDivElement>, tab: TabLabel) {
    if (event.button !== 0 || props.frozen || finishing.current || gesture.current || (event.target as Element).closest("input,.tab-close")) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    gesture.current = {
      tab, owner: event.currentTarget, pointer: event.pointerId, startX: event.clientX, startY: event.clientY,
      dragging: false, inside: true, position: 0, target: null, probe: null, lastProbe: -Infinity,
    };
  }

  function move(event: PointerEvent) {
    const drag = gesture.current;
    if (!drag || drag.pointer !== event.pointerId) return;
    if ((event.buttons & 1) === 0) { end(event, true); return; }
    const { clientX: x, clientY: y } = event;
    const bounds = bar.current!.getBoundingClientRect();
    const scale = bounds.height / 44;
    if (!drag.dragging && Math.hypot(x - drag.startX, y - drag.startY) <= 9 * scale) return;
    drag.dragging = true;
    // WebView2 can release capture when a native gesture takes over a pointer event.
    // Window-level listeners still see the gesture, and reacquire capture at its next move.
    if (drag.owner.isConnected && !drag.owner.hasPointerCapture(drag.pointer)) {
      drag.owner.setPointerCapture(drag.pointer);
    }
    const inside = x >= bounds.left && x <= bounds.right && y >= bounds.top && y <= bounds.bottom;
    const rect = tabList.current!.getBoundingClientRect();
    const tabs = [...tabList.current!.querySelectorAll<HTMLElement>("[data-tab]")]
      .filter(tab => asTabId(Number(tab.dataset.tab)) !== drag.tab.id);
    let before: TabId | null = null;
    let hint = t("拖动标签", "Move tab");
    if (inside) {
      if (!drag.inside) {
        drag.target = null;
        if (!drag.probe) void ipc.cancelTabDrop().catch(props.report);
      }
      if (x < rect.left + 20 * scale) tabList.current!.scrollLeft -= 16 * scale;
      else if (x > rect.right - 20 * scale) tabList.current!.scrollLeft += 16 * scale;
      const position = tabs.findIndex(tab => {
        const bounds = tab.getBoundingClientRect();
        return x < bounds.left + bounds.width / 2;
      });
      drag.position = position < 0 ? tabs.length : position;
      before = position < 0 ? null : asTabId(Number(tabs[position]!.dataset.tab));
      hint = t("松手调序", "Release to reorder");
    } else {
      hint = drag.target?.kind === "merge-into" ? t("松手合并", "Release to merge")
        : props.tabs.length > 1 ? t("松手独立成窗", "Release to detach") : hint;
    }
    drag.inside = inside;
    ghostPoint.current = { x: x + 14, y: y + 14 };
    if (ghostElement.current) ghostElement.current.style.transform = `translate3d(${x + 14}px, ${y + 14}px, 0)`;
    if (!ghostElement.current || ghostHint.current !== hint) {
      ghostHint.current = hint;
      setGhost(previous => previous ? { ...previous, hint } : { name: drag.tab.name, hint });
    }
    for (const tab of tabList.current!.querySelectorAll<HTMLElement>("[data-tab]")) {
      tab.classList.toggle("drop-before", inside && before !== null && Number(tab.dataset.tab) === before);
    }
    addButton.current!.classList.toggle("drop-before", inside && before === null);
    if (!inside && !drag.probe && performance.now() - drag.lastProbe >= 65) {
      drag.lastProbe = performance.now();
      drag.probe = ipc.probeTabDrop().then(async target => {
        if (gesture.current === drag && !drag.inside) {
          drag.target = target;
          if (target.kind === "merge-into") {
            const mergeHint = t("松手合并", "Release to merge");
            ghostHint.current = mergeHint;
            setGhost(previous => previous && { ...previous, hint: mergeHint });
          }
        } else await ipc.cancelTabDrop();
      }).catch(props.report).finally(() => { drag.probe = null; });
    }
  }

  function end(event: PointerEvent, cancelled: boolean) {
    const drag = gesture.current;
    if (!drag || drag.pointer !== event.pointerId) return;
    gesture.current = null;
    setGhost(null);
    ghostHint.current = "";
    for (const tab of tabList.current!.querySelectorAll<HTMLElement>("[data-tab]")) tab.classList.remove("drop-before");
    addButton.current!.classList.remove("drop-before");
    if (!drag.dragging) {
      if (!cancelled) props.activate(drag.tab.id);
      return;
    }
    finishing.current = true;
    void (async () => {
      try {
        await drag.probe;
        if (cancelled) return;
        const bounds = bar.current!.getBoundingClientRect();
        const inside = event.clientX >= bounds.left && event.clientX <= bounds.right &&
          event.clientY >= bounds.top && event.clientY <= bounds.bottom;
        if (inside && drag.inside) await props.reorder(drag.tab.id, drag.position);
        else if (!inside) {
          const target = await ipc.probeTabDrop();
          if (target.kind === "merge-into" || props.tabs.length > 1) await props.drop(drag.tab.id, target);
        }
      } finally {
        try { await ipc.cancelTabDrop(); }
        finally { finishing.current = false; }
      }
    })().catch(props.report);
  }

  return (
    <header ref={bar} className={"titlebar" + (props.mergePreview ? " merge-target" : "")} data-tauri-drag-region data-chrome>
      <button
        className={"icon-button folder-trigger" + (props.hubOpen ? " active" : "") + (props.folder ? " bound" : "")}
        type="button"
        title={props.folder
          ? `${props.folder} — ${hint(t("目录与命令", "Folders and commands"), props.shortcuts.palette)}`
          : hint(t("目录与命令", "Folders and commands"), props.shortcuts.palette)}
        aria-label={t("目录与命令", "Folders and commands")}
        aria-expanded={props.hubOpen}
        onClick={props.folderTrigger}
      >
        {props.folder ? <FolderOpen /> : <Folder />}
      </button>
      <span className="title-divider" aria-hidden="true" />
      <div className="ribbon" data-tauri-drag-region>
        <div className="tab-list" ref={tabList} role="tablist" aria-label={t("文档标签", "Document tabs")}
          onWheel={event => {
            const list = tabList.current;
            if (!list || list.scrollWidth <= list.clientWidth || !event.deltaY) return;
            list.scrollLeft += event.deltaY;
          }}>
          {props.tabs.map(tab => (
            <div key={tab.id} data-tab={tab.id} title={tab.path ?? tab.name}
              className={["tab", tab.dirty && "is-dirty", props.active === tab.id && "active", props.renaming === tab.id && "renaming", props.tabs.length === 1 && "single", tab.draft && "scratch"].filter(Boolean).join(" ")}
              onPointerDown={event => start(event, tab)}
              onAuxClick={event => { if (event.button === 1) { event.preventDefault(); props.closeTab(tab.id); } }}
              onDoubleClick={event => { if (!(event.target as Element).closest("input,.tab-close")) props.beginRename(tab.id); }}
              onContextMenu={event => props.tabMenu(event, tab)}>
              {tab.format && <span className={"tab-format format-" + tab.format} title={tab.format.toUpperCase()} aria-hidden="true">
                {tab.format === "md" ? <FileText /> : <File />}
              </span>}
              {tab.draft && <i className="tab-dot draft" aria-label={t("草稿", "Draft")} />}
              {props.renaming === tab.id
                ? <RenameField tab={tab} commit={name => props.rename(tab.id, name)} cancel={props.cancelRename} report={props.report} />
                : <button type="button" role="tab" aria-selected={props.active === tab.id} title={tab.path ?? tab.name}
                  className="tab-name" onClick={event => { if (event.detail === 0) props.activate(tab.id); }}>
                  {tab.draft ? tab.name : stripExtension(tab.name)}
                </button>}
              {tab.viewHint && <span className="tab-view" aria-hidden="true">{tab.viewHint}</span>}
              <button className="tab-close" type="button" aria-label={t("关闭", "Close") + " " + tab.name}
                title={t("关闭标签", "Close tab")} onClick={() => props.closeTab(tab.id)}><X /></button>
            </div>
          ))}
        </div>
        <button ref={addButton} className="icon-button tab-add"
          type="button" disabled={props.frozen} title={hint(t("新建草稿", "New draft"), props.shortcuts.scratch)}
          aria-label={t("新建草稿", "New draft")} onClick={props.create}><Plus /></button>
      </div>
      <div className="title-actions">
        {props.showDefaultAppHint && <button className="icon-button default-app-hint" type="button"
          title={t("设为 TXT / MD 默认打开方式", "Set as default app for TXT / MD")}
          aria-label={t("设为 TXT / MD 默认打开方式", "Set as default app for TXT / MD")}
          onClick={props.openDefaultApp}><CircleAlert /></button>}
        <button className={"icon-button pin-button" + (props.pinned ? " selected" : "")} type="button"
          title={props.pinned ? t("取消置顶", "Unpin window") : t("窗口置顶", "Pin window")}
          aria-label={t("窗口置顶", "Pin window")} aria-pressed={props.pinned}
          onClick={props.togglePinned}><Pin /></button>
        <button className="icon-button" type="button" title={t("更多操作", "More actions")}
          aria-label={t("更多操作", "More actions")} aria-haspopup="menu" onClick={props.more}><EllipsisVertical /></button>
      </div>
      <WindowControls close={props.closeWindow} report={props.report} />
      {ghost && <TabGhost {...ghost} element={ghostElement} />}
    </header>
  );
});
