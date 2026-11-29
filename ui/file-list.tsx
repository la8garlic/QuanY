import { ArchiveX, Check, ChevronLeft, ChevronRight, SlidersHorizontal, Trash2 } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { t } from "./i18n";
import type { Entry, FolderFile } from "./ipc";

type Row = Entry | string;
const keyOf = (row: Row) => typeof row === "string" ? row : row.id;
const sourceOf = (key: string | number, root: string | undefined) =>
  typeof key === "string" ? { root: root!, relative: key } : key;

interface Props {
  view: string;
  rows: readonly Row[];
  current: string | number | null;
  root?: string;
  term: string;
  snippets: Map<number, string>;
  dateLabel: (stamp: number) => string;
  size: number;
  empty: string;
  filtered: boolean;
}

export function FileList({ view, rows, current, root, term, snippets, dateLabel, size, empty, filtered }: Props) {
  const [page, setPage] = useState(0);
  const [selected, setSelected] = useState<Set<string | number> | null>(null);
  const [working, setWorking] = useState(false);
  const list = useRef<HTMLElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const menuTarget = useRef<{ row: HTMLButtonElement; source: number | FolderFile }>(null);
  const pages = Math.max(1, Math.ceil(rows.length / size));
  const index = Math.min(page, pages - 1);
  const visible = rows.slice(index * size, (index + 1) * size);
  const keys = useMemo(() => new Set(rows.map(keyOf)), [rows]);
  const checked = selected && [...selected].filter(key => keys.has(key));
  const all = visible.length > 0 && visible.every(row => selected?.has(keyOf(row)));
  const previousCurrent = useRef(current);
  const [previousView, setPreviousView] = useState(view);
  if (previousView !== view) {
    setPreviousView(view);
    setPage(0);
    setSelected(null);
  }

  useLayoutEffect(() => {
    if (page !== index) setPage(index);
    list.current!.scrollTop = 0;
  }, [page, index]);
  useEffect(() => {
    if (previousCurrent.current === current) return;
    previousCurrent.current = current;
    const position = rows.findIndex(row => typeof row === "string" ? row.toLowerCase() === current : row.id === current);
    if (position >= 0) setPage(Math.floor(position / size));
  }, [current, rows, size]);
  useEffect(() => {
    // 文件在资源管理器消失后清除选择，之后同名的新文件不会被旧选择命中。
    setSelected(previous => previous && [...previous].some(key => !keys.has(key))
      ? new Set([...previous].filter(key => keys.has(key))) : previous);
  }, [keys]);

  function toggle(keys: (string | number)[], remove: boolean) {
    setSelected(previous => {
      const next = new Set(previous);
      for (const key of keys) { if (remove) next.delete(key); else next.add(key); }
      return next;
    });
  }
  function showMenu(row: HTMLButtonElement, item: Row, x: number, y: number) {
    const popup = menu.current!;
    menuTarget.current = {row, source: sourceOf(keyOf(item), root)};
    popup.showPopover();
    popup.style.left = Math.max(4, Math.min(x, innerWidth - popup.offsetWidth - 4)) + "px";
    popup.style.top = Math.max(4, Math.min(y, innerHeight - popup.offsetHeight - 4)) + "px";
    popup.querySelector("button")!.focus();
  }
  function menuKey(event: KeyboardEvent<HTMLButtonElement>, item: Row) {
    if (event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")) return;
    event.preventDefault();
    const rect = event.currentTarget.getBoundingClientRect();
    showMenu(event.currentTarget, item, rect.left + 10, rect.bottom);
  }
  async function choose(kind: "hide" | "delete", batch: boolean) {
    const sources = batch ? checked!.map(key => sourceOf(key, root)) : [menuTarget.current!.source];
    if (!batch) menu.current!.hidePopover();
    setWorking(true);
    try {
      const { removeManuscripts } = await import("./editor");
      if (await removeManuscripts(sources, kind) && batch) setSelected(null);
    } finally { setWorking(false); }
  }
  async function activate(row: Row) {
    const key = keyOf(row);
    if (selected) { toggle([key], selected.has(key)); return; }
    const editor = await import("./editor");
    if (typeof row === "string") await editor.openFolderFile({root: root!, relative: row});
    else await editor.openManuscript(row.id, term);
  }

  return <>
    <div className="file-tools">
      <strong>{t("文件")} <span>{rows.length}</span></strong>
      <button className="file-options-trigger" data-filtered={filtered || undefined} popoverTarget="file-options"
        aria-label={t("选项")} title={t("选项")}><SlidersHorizontal /></button>
      <button className="select-mode" aria-label={t(selected ? "结束多选" : "多选")} aria-pressed={selected !== null} disabled={working}
        onClick={() => setSelected(selected ? null : new Set())}>{t(selected ? "完成" : "多选")}</button>
    </div>
    {selected && <div className="batch-tools">
      <span aria-live="polite">{t("已选 {n} 项").replace("{n}", String(checked!.length))}</span>
      <button disabled={working || !visible.length} onClick={() => toggle(visible.map(keyOf), all)}>{t(all ? "取消选择本页" : "选择本页")}</button>
      <div><button disabled={working || !checked!.length} onClick={() => void choose("hide", true)}>{t("移出")}</button>
        <button className="danger" disabled={working || !checked!.length} onClick={() => void choose("delete", true)}>{t("永久删除")}</button></div>
    </div>}
    <nav id="notes" ref={list} aria-label={t("手稿列表")}>
      {visible.map(row => {
        const file = typeof row === "string", key = keyOf(row);
        const split = file ? row.lastIndexOf("\\") : -1;
        const name = file ? row.slice(split + 1) : row.title || t("未命名手稿");
        const active = file ? row.toLowerCase() === current : key === current;
        return <button key={key} data-id={file ? undefined : key} data-relative={file ? row : undefined}
          role={selected ? "checkbox" : undefined} aria-checked={selected ? selected.has(key) : undefined}
          aria-current={active ? "page" : undefined} aria-haspopup={selected ? undefined : "menu"}
          disabled={working} title={file ? row : name} onClick={() => void activate(row)}
          onKeyDown={event => { if (!selected) menuKey(event, row); }}
          onContextMenu={event => { event.preventDefault(); if (!selected) showMenu(event.currentTarget, row, event.clientX, event.clientY); }}>
          {selected && <span className="row-check" aria-hidden="true">{selected.has(key) && <Check />}</span>}
          <strong>{name}</strong>
          {file ? split >= 0 && <small>{row.slice(0, split)}</small> :
            <time dateTime={new Date(row.modified).toISOString()}>{row.pinned && <b>{t("已置顶")} · </b>}{dateLabel(row.modified)}</time>}
          {!file && (term ? <small>{snippets.get(row.id)}</small> : !!row.tags.length &&
            <span className="note-tags">{row.tags.slice(0, 2).map(tag => <em key={tag}>{tag}</em>)}</span>)}
        </button>;
      })}
      {!rows.length && <p>{empty}</p>}
    </nav>
    {pages > 1 && <div className="file-pages">
      <button disabled={index === 0} onClick={() => setPage(index - 1)} aria-label={t("上一页")} title={t("上一页")}><ChevronLeft /></button>
      <span aria-live="polite">{index + 1} / {pages}</span>
      <button disabled={index + 1 === pages} onClick={() => setPage(index + 1)} aria-label={t("下一页")} title={t("下一页")}><ChevronRight /></button>
    </div>}
    <div className="note-menu" ref={menu} popover="auto" role="menu" aria-label={t("手稿操作")}
      onKeyDown={event => {
        if (event.key === "Escape" || event.key === "Tab") {
          menu.current!.hidePopover(); menuTarget.current!.row.focus();
        } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
          const buttons = event.currentTarget.querySelectorAll("button");
          buttons[document.activeElement === buttons[0] ? 1 : 0]!.focus();
        } else return;
        if (event.key !== "Tab") event.preventDefault();
        event.stopPropagation();
      }}>
      <button role="menuitem" onClick={() => void choose("hide", false)}><ArchiveX />{t("移出稿本…")}</button>
      <button role="menuitem" className="danger" onClick={() => void choose("delete", false)}><Trash2 />{t("永久删除…")}</button>
    </div>
  </>;
}
