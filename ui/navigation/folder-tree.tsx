/**
 * The real nested folder tree.
 *
 * One component serves the Ctrl+K hub — the only place folder navigation lives. It is deliberately
 * presentational: the rows come from `buildTreeRows`, a pure function of the tree, the open
 * documents and the windows — so the hub can drive the very same list with the arrow keys.
 *
 * Every mutation goes through the host's workspace API and then asks the tree to rescan; nothing
 * here keeps its own copy of the folder, so two windows never disagree about what is on disk.
 */
import { ChevronRight, File, FileText, MoreHorizontal } from "lucide-react";
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type FormEvent, type MouseEvent, type UIEvent } from "react";
import { Popup, type Menu } from "../components/popup-menu";
import { DeleteFile } from "../delete-file";
import { documentExtension, fileName, joinPath, pathKey, stripExtension, suggestNextSequentialName, type DocumentExtension } from "../formats";
import { t } from "../i18n";
import { ipc, type DocId, type DocumentSummary, type WindowSession } from "../ipc";
import type { TreeNode, WorkspaceTree } from "./use-workspace-tree";

/** A file the navigation surfaces can act on. Directories never reach this shape. */
export interface TreeFile {
  name: string;
  path: string | null;
  relative: string | null;
  document: DocumentSummary | undefined;
}

export interface TreeRow {
  key: string;
  kind: "directory" | "file" | "draft" | "opened" | "header";
  /** Indentation level; headers sit at 0 and are not selectable. */
  depth: number;
  title: string;
  name: string;
  path: string | null;
  relative: string | null;
  /** The tree's own `/`-separated path, which is what the fold state is keyed on. */
  nodePath: string;
  document: DocumentSummary | undefined;
  format: DocumentExtension | null;
  meta: string;
  elsewhere: boolean;
  active: boolean;
  expanded: boolean;
  selectable: boolean;
}

export interface TreeRowsInput {
  tree: WorkspaceTree;
  documents: ReadonlyMap<DocId, DocumentSummary>;
  windows: readonly WindowSession[];
  /** The editor the rows are drawn for: "already open here" is judged against it. */
  selfWindow: string;
  activeDoc: DocId | null;
  /** Most recently used documents first, shown when no folder is bound. */
  recentDocuments: readonly DocId[];
  locale: string;
}

/** How many entries the "recently used" group may show. */
const RECENT_LIMIT = 8;
const VIRTUAL_ROW_HEIGHT = 32;
const VIRTUAL_THRESHOLD = 150;
const VIRTUAL_OVERSCAN = 6;

/** "2 分钟前" / "3 天前", from the host's Unix seconds. `0` means the filesystem said nothing. */
export function relativeTime(seconds: number, now = Math.floor(Date.now() / 1000)) {
  if (!seconds) return "";
  const elapsed = Math.max(0, now - seconds);
  if (elapsed < 60) return t("刚刚", "just now");
  if (elapsed < 3600) return t(Math.floor(elapsed / 60) + " 分钟前", Math.floor(elapsed / 60) + " min ago");
  if (elapsed < 86400) return t(Math.floor(elapsed / 3600) + " 小时前", Math.floor(elapsed / 3600) + " h ago");
  if (elapsed < 172800) return t("昨天", "yesterday");
  if (elapsed < 86400 * 30) return t(Math.floor(elapsed / 86400) + " 天前", Math.floor(elapsed / 86400) + " d ago");
  return new Date(seconds * 1000).toLocaleDateString();
}

export function formatSize(bytes: number) {
  if (!Number.isFinite(bytes) || bytes < 0) return "";
  if (bytes < 1024) return bytes + " B";
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(bytes < 10240 ? 1 : 0) + " KB";
  return (bytes / 1024 / 1024).toFixed(1) + " MB";
}

function fileMeta(view: WorkspaceTree["view"], relative: string | null, locale: string, now: number) {
  const meta = relative === null ? undefined : view?.file_meta[relative];
  if (!meta) return "";
  const parts = [relativeTime(meta.modified, now), formatSize(meta.size_bytes)].filter(Boolean);
  return parts.length ? parts.join(" · ") : "";
}

/** The rows the hub renders, in display order. */
export function buildTreeRows({ tree, documents, windows, selfWindow, activeDoc, recentDocuments, locale }: TreeRowsInput): TreeRow[] {
  const rows: TreeRow[] = [];
  const now = Math.floor(Date.now() / 1000);
  const root = tree.view?.root ?? tree.folder ?? "";
  const byPath = new Map([...documents.values()].flatMap(doc => doc.path ? [[pathKey(doc.path), doc] as const] : []));
  const elsewhereDocIds = new Set<DocId>();
  const selfDocIds = new Set<DocId>();
  for (const window of windows) for (const tab of window.tabs) {
    if (window.id === selfWindow) selfDocIds.add(tab.doc_id);
    else elsewhereDocIds.add(tab.doc_id);
  }
  const fileRow = (depth: number, name: string, path: string | null, relative: string | null, document: DocumentSummary | undefined): TreeRow => ({
    key: "file:" + (relative ?? path ?? (document ? "doc:" + document.id : name)),
    kind: "file", depth, title: stripExtension(name), name, path, relative, nodePath: "",
    document, format: documentExtension(name), meta: fileMeta(tree.view, relative, locale, now),
    elsewhere: document !== undefined && elsewhereDocIds.has(document.id),
    active: document !== undefined && document.id === activeDoc,
    expanded: false, selectable: true,
  });

  const walk = (nodes: readonly TreeNode[], depth: number) => {
    for (const node of nodes) {
      if (node.kind === "directory") {
        const path = node.relative === null ? root : joinPath(root, node.relative);
        rows.push({
          key: "dir:" + node.path, kind: "directory", depth, title: node.name, name: node.name,
          path, relative: node.relative, nodePath: node.path, document: undefined, format: null, meta: "",
          elsewhere: false, active: false, expanded: tree.expanded.has(node.path), selectable: true,
        });
        if (tree.expanded.has(node.path)) walk(node.children, depth + 1);
        continue;
      }
      const path = node.relative === null ? null : joinPath(root, node.relative);
      rows.push(fileRow(depth, node.name, path, node.relative, path ? byPath.get(pathKey(path)) : undefined));
    }
  };
  if (root) walk(tree.tree, 0);

  const drafts = [...documents.values()].filter(doc => doc.is_draft);
  if (!root) {
    const opened = [...documents.values()].filter(doc => !doc.is_draft && selfDocIds.has(doc.id))
      .sort((a, b) => (a.name ?? "").localeCompare(b.name ?? "", locale, { numeric: true }));
    const header = (key: string, title: string): TreeRow => ({
      key, kind: "header", depth: 0, title, name: "", path: null, relative: null, nodePath: "",
      document: undefined, format: null, meta: "", elsewhere: false, active: false, expanded: false, selectable: false,
    });
    if (opened.length) {
      rows.push(header("header:opened", t("已打开文件", "Open files")));
      for (const doc of opened) rows.push({ ...fileRow(0, doc.name ?? t("未命名草稿", "Untitled draft"), doc.path, null, doc), kind: "opened" });
    }
    // A window without a folder still needs a way back to what was read earlier.
    const openedIds = new Set(opened.map(doc => doc.id));
    const recent = recentDocuments
      .map(id => documents.get(id))
      .filter((doc): doc is DocumentSummary => doc !== undefined && !doc.is_draft && !openedIds.has(doc.id))
      .slice(0, RECENT_LIMIT);
    if (recent.length) {
      rows.push(header("header:recent", t("最近使用", "Recent")));
      for (const doc of recent) rows.push({ ...fileRow(0, doc.name ?? t("未命名草稿", "Untitled draft"), doc.path, null, doc), kind: "opened" });
    }
  }
  if (drafts.length) {
    rows.push({ key: "header:drafts", kind: "header", depth: 0, title: t("临时草稿", "Drafts"), name: "", path: null, relative: null, nodePath: "", document: undefined, format: null, meta: "", elsewhere: false, active: false, expanded: false, selectable: false });
    for (const doc of drafts) rows.push({ ...fileRow(0, doc.name ?? t("未命名草稿", "Untitled draft"), doc.path, null, doc), kind: "draft" });
  }
  return rows;
}

export interface FolderTreeProps extends TreeRowsInput {
  rows: readonly TreeRow[];
  /** Key of the row the keyboard is on; `null` leaves the highlight to the pointer. */
  selected?: string | null;
  onSelect?(key: string): void;
  open(file: TreeFile): void;
  /** Open the file in a standard new editor window, optionally read-only. */
  openInNewWindow(file: TreeFile, readOnly: boolean): void;
  /** Create a file in a directory of the bound folder; the host returns the new viewport. */
  createFile(name: string, relativeDir: string | null): Promise<void>;
  bindFolder?(): void;
  bindParent?(): void;
  report(error: unknown): void;
}

interface Renaming { key: string; relative: string; directory: boolean; value: string }
interface Creating { parent: string | null; kind: "file" | "directory"; value: string }
interface Deleting { path: string; relative: string; directory: boolean; id: DocId | null }

export const FolderTree = memo(function FolderTree(props: FolderTreeProps) {
  const { tree, rows, open, openInNewWindow, createFile, report } = props;
  const [renaming, setRenaming] = useState<Renaming | null>(null);
  const [creating, setCreating] = useState<Creating | null>(null);
  const [deleting, setDeleting] = useState<Deleting | null>(null);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [busy, setBusy] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(384);
  /** Where the last row menu was opened, so a nested menu lands beside it. */
  const pointer = useRef({ x: 140, y: 140 });

  useLayoutEffect(() => {
    if (!renaming && !creating) return;
    const input = field.current;
    if (!input) return;
    input.focus();
    input.setSelectionRange(0, input.value.length);
  }, [renaming, creating]);

  // A rescan may remove the row an inline editor was attached to.
  useEffect(() => {
    if (renaming && !rows.some(row => row.key === renaming.key)) setRenaming(null);
  }, [renaming, rows]);

  const run = (action: () => Promise<unknown>) => {
    setBusy(true);
    void action().then(() => tree.refresh()).catch(report).finally(() => setBusy(false));
  };

  const directories = useMemo(() => rows.filter(row => row.kind === "directory"), [rows]);
  const virtualized = rows.length > VIRTUAL_THRESHOLD;
  const selectedIndex = props.selected == null ? -1 : rows.findIndex(row => row.key === props.selected);

  useLayoutEffect(() => {
    if (!virtualized) return;
    const element = list.current!;
    const measure = () => setViewportHeight(element.clientHeight);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [virtualized]);

  useLayoutEffect(() => {
    if (!virtualized || selectedIndex < 0) return;
    const element = list.current!;
    const top = selectedIndex * VIRTUAL_ROW_HEIGHT;
    const bottom = top + VIRTUAL_ROW_HEIGHT;
    if (top < element.scrollTop) element.scrollTop = top;
    else if (bottom > element.scrollTop + element.clientHeight) element.scrollTop = bottom - element.clientHeight;
  }, [virtualized, selectedIndex]);

  function scrollRows(event: UIEvent<HTMLDivElement>) {
    setScrollTop(event.currentTarget.scrollTop);
  }

  function commitRename(event: FormEvent) {
    event.preventDefault();
    const current = renaming;
    if (!current || busy || !current.value.trim()) return;
    setRenaming(null);
    run(() => ipc.renameWorkspacePath(current.relative, current.value.trim()));
  }

  function commitCreate(event: FormEvent) {
    event.preventDefault();
    const current = creating;
    if (!current || busy || !current.value.trim()) return;
    const name = current.value.trim();
    setCreating(null);
    if (current.kind === "directory") {
      run(() => ipc.createDirectoryInFolder(name, current.parent));
      return;
    }
    setBusy(true);
    void createFile(name, current.parent).then(() => tree.refresh()).catch(report).finally(() => setBusy(false));
  }

  function startCreate(parent: string | null, kind: Creating["kind"]) {
    const siblings = rows.filter(row => row.kind === "file"
      && (parent === null ? row.depth === 0 : row.relative !== null && parentPathOf(row.relative) === parent));
    setCreating({ parent, kind, value: kind === "file" ? suggestNextSequentialName(siblings.map(row => row.name)) : "" });
  }

  function rowMenu(event: MouseEvent<HTMLElement>, row: TreeRow) {
    event.preventDefault();
    event.stopPropagation();
    pointer.current = { x: event.clientX, y: event.clientY };
    const items = row.kind === "directory" ? directoryItems(row) : fileItems(row);
    if (items.length) setMenu({ x: event.clientX, y: event.clientY, items });
  }

  function fileItems(row: TreeRow): (Menu["items"][number])[] {
    const file: TreeFile = { name: row.name, path: row.path, relative: row.relative, document: row.document };
    const items: (Menu["items"][number])[] = [
      { label: t("在当前窗打开", "Open in this window"), run: () => open(file) },
      { label: t("在新窗口打开", "Open in a new window"), run: () => openInNewWindow(file, false) },
      { label: t("以只读新窗打开", "Open in a new read-only window"), run: () => openInNewWindow(file, true) },
    ];
    if (row.relative !== null) {
      items.push({ label: t("重命名", "Rename"), run: () => setRenaming({ key: row.key, relative: row.relative!, directory: false, value: stripExtension(row.name) }) });
      items.push({ label: t("移动到子目录…", "Move to…"), run: () => moveMenu(row) });
    }
    if (row.relative !== null || Boolean(row.document?.path)) {
      items.push({ label: t("在资源管理器中显示", "Show in Explorer"), run: () => run(() => ipc.reveal(row.document?.id ?? null, row.relative)) });
    }
    if (row.relative !== null && row.path !== null) {
      items.push(null, { label: t("删除…", "Delete…"), run: () => setDeleting({ path: row.path!, relative: row.relative!, directory: false, id: row.document?.id ?? null }) });
    }
    return items;
  }

  function directoryItems(row: TreeRow): (Menu["items"][number])[] {
    const items: (Menu["items"][number])[] = [
      { label: t("在此新建文件", "New file here"), run: () => startCreate(row.relative, "file") },
      { label: t("在此新建子目录", "New subfolder here"), run: () => startCreate(row.relative, "directory") },
    ];
    if (row.relative !== null) {
      items.push(null,
        { label: t("重命名目录", "Rename folder"), run: () => setRenaming({ key: row.key, relative: row.relative!, directory: true, value: row.name }) },
        { label: t("移动到子目录…", "Move to…"), run: () => moveMenu(row) },
        { label: t("删除空目录…", "Delete empty folder…"), run: () => setDeleting({ path: row.path!, relative: row.relative!, directory: true, id: null }) });
    }
    return items;
  }

  function moveMenu(row: TreeRow) {
    if (row.relative === null) return;
    const relative = row.relative;
    const targets: (Menu["items"][number])[] = [
      { label: t("工作区根目录", "Workspace root"), run: () => run(() => ipc.moveWorkspacePath(relative, null)) },
      ...directories.filter(other => other.relative !== null && other.relative !== row.relative && !isInside(other.relative, relative))
        .map(other => ({ label: other.relative!, run: () => run(() => ipc.moveWorkspacePath(relative, other.relative)) })),
    ];
    setMenu({ x: pointer.current.x, y: pointer.current.y, items: targets });
  }

  const inlineField = (value: string, onChange: (next: string) => void, onCancel: () => void, onSubmit: (event: FormEvent) => void, label: string, placeholder: string) => (
    <form className="tree-inline" onSubmit={onSubmit}>
      <input ref={field} value={value} readOnly={busy} aria-label={label} placeholder={placeholder}
        onChange={event => onChange(event.target.value)}
        onKeyDown={event => {
          if (event.key !== "Escape" || event.nativeEvent.isComposing) return;
          event.stopPropagation();
          onCancel();
        }}
        onBlur={() => { if (!busy) onCancel(); }} />
    </form>
  );

  const firstVisible = Math.max(0, Math.floor(scrollTop / VIRTUAL_ROW_HEIGHT) - VIRTUAL_OVERSCAN);
  const lastVisible = Math.min(rows.length, Math.ceil((scrollTop + viewportHeight) / VIRTUAL_ROW_HEIGHT) + VIRTUAL_OVERSCAN);
  const renderedRows = (virtualized ? rows.slice(firstVisible, lastVisible) : rows).map((row, offset) => {
        const index = virtualized ? firstVisible + offset : offset;
        if (row.kind === "header") return virtualized
          ? <div key={row.key} style={{ position: "absolute", top: index * VIRTUAL_ROW_HEIGHT, left: 0, width: "100%", height: VIRTUAL_ROW_HEIGHT }}><p className="tree-header" style={{ margin: 0 }}>{row.title}</p></div>
          : <p className="tree-header" key={row.key}>{row.title}</p>;
        const isRenaming = renaming?.key === row.key;
        const file: TreeFile = { name: row.name, path: row.path, relative: row.relative, document: row.document };
        const content = (
          <div key={row.key} className={"tree-row" + (row.active ? " active" : "") + (props.selected === row.key ? " current" : "")}
            style={{ paddingLeft: `calc(.4375rem + ${row.depth} * .875rem)`, ...(virtualized ? { height: "100%" } : {}) }}
            onMouseEnter={() => props.onSelect?.(row.key)}
            onContextMenu={event => rowMenu(event, row)}>
            {isRenaming
              ? inlineField(renaming!.value, value => setRenaming({ ...renaming!, value }), () => setRenaming(null), commitRename,
                t("新名称", "New name"), t("名称，回车确认", "Name, then Enter"))
              : <>
                {row.kind === "directory" && (
                  <button type="button" className={"tree-twisty" + (row.expanded ? " open" : "")}
                    aria-label={row.expanded ? t("折叠", "Collapse") : t("展开", "Expand")}
                    onClick={() => tree.toggle(row.nodePath)}><ChevronRight /></button>
                )}
                <button type="button" className="tree-label" title={row.path ?? row.title}
                  aria-current={row.active ? "true" : undefined}
                  onClick={() => {
                    props.onSelect?.(row.key);
                    if (row.kind === "directory") tree.toggle(row.nodePath);
                    else open(file);
                  }}>
                  {row.format && <span className={"tab-format format-" + row.format} title={row.format.toUpperCase()} aria-hidden="true">
                    {row.format === "md" ? <FileText /> : <File />}
                  </span>}
                  <span className="tree-title">{row.title}</span>
                  {row.elsewhere && <small className="elsewhere">{t("已在别窗", "Open elsewhere")}</small>}
                  {row.meta && <small className="tree-meta">{row.meta}</small>}
                </button>
                {/* Hidden until the row is hovered or selected, so the meta line hugs the right edge. */}
                <span className="tree-actions">
                  {row.kind !== "directory" && (
                    <button type="button" className="mini-chip tree-new-window"
                      aria-label={t("在标准新窗口打开", "Open in a new window") + " " + row.title}
                      title={t("在标准新窗口打开", "Open in a new window")}
                      onClick={event => { event.stopPropagation(); openInNewWindow(file, false); }}>{t("新窗", "New window")}</button>
                  )}
                  <button type="button" className="icon-button tree-more" aria-label={t("更多操作", "More actions") + " " + row.title}
                    onClick={event => rowMenu(event, row)}><MoreHorizontal /></button>
                </span>
              </>}
          </div>
        );
        return virtualized
          ? <div key={row.key} style={{ position: "absolute", top: index * VIRTUAL_ROW_HEIGHT, left: 0, width: "100%", height: VIRTUAL_ROW_HEIGHT }}>{content}</div>
          : content;
      });

  return (
    <div ref={list} className="folder-tree" data-chrome
      onScroll={virtualized ? scrollRows : undefined}
      style={virtualized ? { position: "relative", height: "min(24rem, 56vh)", maxHeight: "min(24rem, 56vh)", overflowY: "auto" } : undefined}>
      {virtualized && <div aria-hidden="true" style={{ height: rows.length * VIRTUAL_ROW_HEIGHT, flex: "none" }} />}
      {renderedRows}
      {creating && inlineField(creating.value, value => setCreating({ ...creating, value }), () => setCreating(null), commitCreate,
        creating.kind === "file" ? t("新文件名称", "New filename") : t("新目录名称", "New folder name"),
        creating.kind === "file" ? t("文件名，回车创建", "Filename, then Enter") : t("目录名，回车创建", "Folder name, then Enter"))}
      {!tree.folder && (props.bindFolder || props.bindParent) && (
        <div className="tree-bind-bar">
          <span className="tree-bind-hint">{t("未绑定文件夹", "No folder bound")}</span>
          {props.bindFolder && <button type="button" className="hub-bind-btn" onClick={props.bindFolder}>{t("选择文件夹…", "Open folder…")}</button>}
          {props.bindParent && <button type="button" className="hub-bind-btn" onClick={props.bindParent}>{t("当前文件目录", "Current file's folder")}</button>}
        </div>
      )}
      {tree.loading && !rows.length && <p className="tree-empty">{t("正在读取文件夹…", "Reading folder…")}</p>}
      {tree.error && <p className="tree-empty" role="alert">{tree.error}</p>}
      {tree.view && tree.view.errors.length > 0 && (
        <p className="tree-empty" title={tree.view.errors.join("\n")}>
          {t("部分目录无法读取", "Some directories could not be read")} · {tree.view.errors.length}
        </p>
      )}
      {menu && <Popup menu={menu} close={() => setMenu(null)} />}
      {deleting && (
        <DeleteFile target={{ id: deleting.id, path: deleting.path }} close={() => setDeleting(null)}
          confirm={() => ipc.deleteWorkspacePath(deleting.relative, deleting.path).then(() => tree.refresh())} />
      )}
    </div>
  );
});

/** `parentPath` works on native separators; the tree rows carry the host's own string. */
function parentPathOf(relative: string) {
  const slash = Math.max(relative.lastIndexOf("/"), relative.lastIndexOf("\\"));
  return slash < 0 ? "" : relative.slice(0, slash);
}

/** True when `candidate` is `relative` itself or lives inside it — a folder cannot move into itself. */
function isInside(candidate: string, relative: string) {
  const left = candidate.replaceAll("\\", "/");
  const right = relative.replaceAll("\\", "/");
  return left === right || left.startsWith(right + "/");
}

/** The file name a row shows, used by the hub when it builds a search item. */
export function rowFileName(row: TreeRow) {
  return row.name || fileName(row.path ?? row.title);
}
