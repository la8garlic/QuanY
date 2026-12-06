
import { ChevronDown, Ellipsis, Minimize2, Pin, Plus, Search, X } from "lucide-react";
import { memo, useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type PointerEvent as ReactPointerEvent } from "react";
import { useFloatingPosition } from "./floating-position";
import { fileName, stripExtension, type DocumentExtension } from "./formats";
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
  /** The folder this window is bound to, or `null` for a single-file window. */
  folder: string | null;
  /** The navigation hub is on screen. */
  hubOpen: boolean;
  /** The directory has been torn out into its own window. */
  auxDirectory: boolean;
  /** Any panel at all is torn out, so "back to one window" has something to do. */
  hasAux: boolean;
  shortcuts: Shortcuts;
  mergePreview: boolean;
  frozen: boolean;
  renaming: TabId | null;
  activate(id: TabId): void;
  closeTab(id: TabId): void;
  create(): void;
  /** Open or close the navigation hub. */
  folderTrigger(): void;
  palette(): void;
  togglePinned(): void;
  more(event: MouseEvent<HTMLButtonElement>): void;
  tabMenu(event: MouseEvent<HTMLDivElement>, tab: TabLabel): void;
  beginRename(id: TabId): void;
  cancelRename(): void;
  rename(id: TabId, name: string): Promise<void>;
  reorder(id: TabId, position: number): Promise<void>;
  drop(id: TabId, target: TabDropTarget): Promise<void>;
  closeWindow(): void;
  resetPure(): void;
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
interface Ghost { x: number; y: number; name: string; hint: string; before: TabId | null; end: boolean }

function TabGhost({ x, y, name, hint }: Ghost) {
  const card = useFloatingPosition(x, y, "drag");
  return <div className="tab-ghost" ref={card}><span>{stripExtension(name)}</span><small>{hint}</small></div>;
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
  const ribbon = useRef<HTMLDivElement>(null);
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

  useLayoutEffect(() => {
    if (props.active === null) return;
    const list = ribbon.current!;
    const reveal = () => list.querySelector('[data-tab="' + props.active + '"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
    reveal();
    const observer = new ResizeObserver(reveal);
    observer.observe(list);
    return () => observer.disconnect();
  }, [props.active]);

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
    const rect = ribbon.current!.getBoundingClientRect();
    const tabs = [...ribbon.current!.querySelectorAll<HTMLElement>("[data-tab]")]
      .filter(tab => asTabId(Number(tab.dataset.tab)) !== drag.tab.id);
    let before: TabId | null = null;
    let hint = t("拖动标签", "Move tab");
    if (inside) {
      if (!drag.inside) {
        drag.target = null;
        if (!drag.probe) void ipc.cancelTabDrop().catch(props.report);
      }
      if (x < rect.left + 20 * scale) ribbon.current!.scrollLeft -= 16 * scale;
      else if (x > rect.right - 20 * scale) ribbon.current!.scrollLeft += 16 * scale;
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
    setGhost({ x, y, name: drag.tab.name, before, hint, end: inside && before === null });
    if (!inside && !drag.probe && performance.now() - drag.lastProbe >= 65) {
      drag.lastProbe = performance.now();
      drag.probe = ipc.probeTabDrop().then(async target => {
        if (gesture.current === drag && !drag.inside) {
          drag.target = target;
          if (target.kind === "merge-into") setGhost(previous => previous && { ...previous, hint: t("松手合并", "Release to merge") });
        } else await ipc.cancelTabDrop();
      }).catch(props.report).finally(() => { drag.probe = null; });
    }
  }

  function end(event: PointerEvent, cancelled: boolean) {
    const drag = gesture.current;
    if (!drag || drag.pointer !== event.pointerId) return;
    gesture.current = null;
    setGhost(null);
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
      <button className={"folder-trigger" + (props.hubOpen ? " active" : "") + (props.folder ? "" : " unbound")} type="button"
        title={props.folder ?? hint(t("打开目录浮层", "Open the folder hub"), props.shortcuts.drawer)}
        aria-label={props.folder ? fileName(props.folder) : t("打开目录浮层", "Open the folder hub")}
        aria-expanded={props.hubOpen} onClick={props.folderTrigger}>
        <span>{props.folder ? fileName(props.folder) : props.tabs.length ? t("单文件", "Single file") : t("打开目录", "Open a folder")}</span>
        <ChevronDown />
        {props.auxDirectory && <i className="aux-dot" aria-label={t("目录已在独立小窗中打开", "The folder is open in its own window")} />}
      </button>
      <span className="title-divider" aria-hidden="true" />
      <div className="ribbon" ref={ribbon} data-tauri-drag-region>
        <div className="tab-list" role="tablist" aria-label={t("文档标签", "Document tabs")}>
          {props.tabs.map(tab => (
            <div key={tab.id} data-tab={tab.id}
              className={["tab", tab.dirty && "is-dirty", props.active === tab.id && "active", props.tabs.length === 1 && "single", tab.draft && "scratch", ghost?.before === tab.id && "drop-before"].filter(Boolean).join(" ")}
              onPointerDown={event => start(event, tab)}
              onAuxClick={event => { if (event.button === 1) { event.preventDefault(); props.closeTab(tab.id); } }}
              onDoubleClick={event => { if (!(event.target as Element).closest("input,.tab-close")) props.beginRename(tab.id); }}
              onContextMenu={event => props.tabMenu(event, tab)}>
              {tab.format && <span className={"tab-format format-" + tab.format}>{tab.format.toUpperCase()}</span>}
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
        <button className={"icon-button tab-add" + (ghost?.end ? " drop-before" : "")}
          type="button" disabled={props.frozen} title={hint(t("新建草稿", "New draft"), props.shortcuts.scratch)}
          aria-label={t("新建草稿", "New draft")} onClick={props.create}><Plus /></button>
      </div>
      <div className="title-actions">
        {props.hasAux && (
          <button className="icon-button pure-reset" type="button" title={t("回归纯净单窗", "Back to a single window")}
            aria-label={t("回归纯净单窗", "Back to a single window")} onClick={props.resetPure}><Minimize2 /></button>
        )}
        <button className="icon-button palette-button" type="button" title={hint(t("目录与命令", "Folders and commands"), props.shortcuts.palette)}
          aria-label={t("目录与命令", "Folders and commands")} onClick={props.palette}><Search /></button>
        <button className={"icon-button pin-button" + (props.pinned ? " selected" : "")} type="button"
          title={props.pinned ? t("取消置顶", "Unpin window") : t("窗口置顶", "Pin window")}
          aria-label={t("窗口置顶", "Pin window")} aria-pressed={props.pinned}
          onClick={props.togglePinned}><Pin /></button>
        <button className="icon-button" type="button" title={t("更多操作", "More actions")}
          aria-label={t("更多操作", "More actions")} aria-haspopup="menu" onClick={props.more}><Ellipsis /></button>
      </div>
      <WindowControls close={props.closeWindow} report={props.report} />
      {ghost && <TabGhost {...ghost} />}
    </header>
  );
});
