
import { ChevronDown, FolderOpen, Plus, RefreshCw, Search, Settings, X } from "lucide-react";
import { memo, useEffect, useMemo, useRef, useState, useSyncExternalStore, type FormEvent, type ReactNode, type RefObject } from "react";
import { fileName, joinPath, parentPath, parseOutline, pathKey, stripExtension, suggestNextSequentialName, type DocumentExtension, type OutlineItem } from "./formats";
import { t, type locale } from "./i18n";
import { ipc, type DocId, type DocumentSummary, type FolderView, type WindowSession } from "./ipc";
import type { ActiveBody } from "./tabs";

export interface DrawerFile {
  name: string;
  path: string | null;
  relative: string | null;
  document: DocumentSummary | undefined;
}
interface Props {
  layout: WindowSession;
  windows: WindowSession[];
  documents: ReadonlyMap<DocId, DocumentSummary>;
  activeFormat: DocumentExtension;
  body: ActiveBody;
  locale: typeof locale;
  chooseFolder(): void;
  bindParent(): void;
  unbind(): void;
  open(file: DrawerFile): void;
  openNew(file: DrawerFile): void;
  create(name: string, relativeDir: string | null): Promise<void>;
  jump(item: OutlineItem): void;
  palette(): void;
  settings(): void;
  report(error: unknown): void;
}

function DrawerOutline({ body, activeFormat, jump, scrollRef }: Pick<Props, "body" | "activeFormat" | "jump"> & { scrollRef: RefObject<HTMLDivElement | null> }) {
  const doc = useSyncExternalStore(body.subscribeBody, body.getBody);
  const cursorPos = useSyncExternalStore(body.subscribeCursor, body.getCursorPos);
  const outline = useMemo(() => doc ? parseOutline(doc, activeFormat) : [], [doc, activeFormat]);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(0);
  // Binary search for the last heading at or before the caret.
  const currentIndex = useMemo(() => {
    let low = 0, high = outline.length;
    while (low < high) {
      const middle = (low + high) >>> 1;
      if (outline[middle]!.pos <= cursorPos) low = middle + 1;
      else high = middle;
    }
    return low - 1;
  }, [outline, cursorPos]);
  const rowHeight = useMemo(() => Math.round(parseFloat(getComputedStyle(document.documentElement).fontSize) * 2), []);
  const positioned = useRef(false);

  // Land on the current chapter when the outline first opens, never on the previous tab's offset.
  useEffect(() => {
    const element = scrollRef.current;
    if (!element || positioned.current || !outline.length) return;
    positioned.current = true;
    if (currentIndex < 0) { element.scrollTop = 0; return; }
    const row = element.querySelector<HTMLElement>(".outline-item.current");
    const top = row ? row.offsetTop : currentIndex * rowHeight;
    element.scrollTop = Math.max(0, top - element.clientHeight * 0.35);
  }, [currentIndex, outline.length, rowHeight, scrollRef]);

  useEffect(() => {
    const element = scrollRef.current;
    if (!element || outline.length <= 120) return;
    const sync = () => {
      setScrollTop(element.scrollTop);
      setViewportHeight(element.clientHeight);
    };
    sync();
    element.addEventListener("scroll", sync, { passive: true });
    const observer = new ResizeObserver(sync);
    observer.observe(element);
    return () => {
      element.removeEventListener("scroll", sync);
      observer.disconnect();
    };
  }, [scrollRef, outline.length]);

  if (!outline.length) return <p className="drawer-empty">{t("章节标题会出现在这里。", "Chapter headings will appear here.")}</p>;
  if (outline.length <= 120) return <>{outline.map((item, index) => (
    <button type="button" key={item.pos} className={"outline-item level-" + item.level + (index === currentIndex ? " current" : "")}
      aria-current={index === currentIndex ? "true" : undefined}
      onClick={() => jump(item)}>{item.title}</button>
  ))}</>;

  const start = Math.max(0, Math.floor(scrollTop / rowHeight) - 15);
  const end = Math.min(outline.length, Math.ceil((scrollTop + viewportHeight) / rowHeight) + 15);
  return (
    <div style={{ position: "relative", height: outline.length * rowHeight }}>
      {outline.slice(start, end).map((item, index) => (
        <button type="button" key={item.pos} title={item.title}
          className={"outline-item virtual level-" + item.level + (start + index === currentIndex ? " current" : "")}
          aria-current={start + index === currentIndex ? "true" : undefined}
          onClick={() => jump(item)}
          style={{ position: "absolute", top: (start + index) * rowHeight, left: 0, right: 0, height: rowHeight }}>{item.title}</button>
      ))}
    </div>
  );
}

export const Drawer = memo(function Drawer(props: Props) {
  const [view, setView] = useState<"files" | "outline">("files");
  const [folderView, setFolderView] = useState<FolderView | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [createIn, setCreateIn] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [creating, setCreating] = useState(false);
  const [revision, setRevision] = useState(0);
  const field = useRef<HTMLInputElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const folder = props.layout.folder;
  const report = props.report;

  useEffect(() => {
    if (folder === null || view !== "files") return;
    let current = true;
    const scan = async () => {
      let version = await ipc.waitFolderChange(null);
      while (current) {
        const listing = await ipc.scanFolder();
        if (!current) return;
        if (pathKey(listing.root) === pathKey(folder)) setFolderView(listing);
        if (version === null) return;
        version = await ipc.waitFolderChange(version);
      }
    };
    void scan().catch(error => { if (current) report(error); });
    return () => { current = false; };
  }, [folder, revision, view, report]);

  useEffect(() => {
    if (createIn === null) return;
    const input = field.current!;
    input.focus();
    input.setSelectionRange(input.value.length, input.value.length);
  }, [createIn]);

  // Each tab owns its own reading position; never inherit the other tab's offset.
  useEffect(() => {
    if (view === "files" && scrollRef.current) scrollRef.current.scrollTop = 0;
  }, [view]);

  const natural = useMemo(() => new Intl.Collator(props.locale, { numeric: true, sensitivity: "base" }), [props.locale]);
  const activeListing = folder && folderView && pathKey(folder) === pathKey(folderView.root) ? folderView : null;
  const openIds = new Set(props.windows.flatMap(window => window.tabs.map(tab => tab.doc_id)));
  const byPath = new Map([...props.documents.values()].flatMap(doc => doc.path ? [[pathKey(doc.path), doc] as const] : []));
  const groups = new Map<string, DrawerFile[]>();
  if (activeListing) {
    groups.set("", []);
    for (const directory of activeListing.directories) groups.set(directory, []);
    for (const relative of activeListing.files) {
      const group = parentPath(relative);
      const path = joinPath(activeListing.root, relative);
      groups.get(group)!.push({ name: fileName(relative), path, relative, document: byPath.get(pathKey(path)) });
    }
  }
  const documents = [...props.documents.values()];
  const toFile = (doc: DocumentSummary): DrawerFile => ({
    name: doc.name ?? t("未命名草稿", "Untitled draft"), path: doc.path, relative: null, document: doc,
  });
  const drafts = documents.filter(doc => doc.is_draft).map(toFile);
  const opened = documents.filter(doc => !doc.is_draft && openIds.has(doc.id)).map(toFile)
    .sort((a, b) => natural.compare(a.name, b.name));

  function row(file: DrawerFile) {
    const id = file.document?.id;
    const here = id !== undefined && props.layout.tabs.some(tab => tab.doc_id === id);
    const elsewhere = !here && id !== undefined && props.windows.some(window => window.id !== props.layout.id && window.tabs.some(tab => tab.doc_id === id));
    const isActive = id !== undefined && id === props.layout.active_doc;
    const title = file.path ? stripExtension(file.name) : file.name;
    return (
      <div key={file.path ?? id} className={"drawer-item" + (isActive ? " active" : "")}>
        <button type="button" className="drawer-file" title={file.path ?? title} onClick={() => props.open(file)} aria-current={isActive}>
          <span>{title}</span>
          {elsewhere && <small className="elsewhere">{t("已在别窗", "Open elsewhere")}</small>}
        </button>
        <button type="button" className="new-window-file" aria-label={t("在新窗口打开", "Open in new window") + " " + title}
          title={t("在新窗口打开", "Open in new window")} onClick={() => props.openNew(file)}>{t("新窗", "New window")}</button>
      </div>
    );
  }

  function toggle(key: string) {
    setCollapsed(previous => {
      const next = new Set(previous);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  function section(key: string, label: string, items: DrawerFile[], canCreate = false) {
    const open = !collapsed.has(key);
    return (
      <section className="drawer-group" key={key}>
        <header>
          <button className="group-toggle" aria-expanded={open} type="button" onClick={() => toggle(key)} title={label}>
            <ChevronDown className={open ? "" : "collapsed"} /><span>{label}</span>
          </button>
          {canCreate && <button className="icon-button group-add" type="button"
            aria-label={t("在此目录新建文件", "Create file here") + " " + label}
            title={t("在此目录新建文件", "Create file here")} onClick={() => {
              if (!open) toggle(key);
              setName(suggestNextSequentialName(items.map(item => item.name)));
              setCreateIn(key);
            }}><Plus /></button>}
        </header>
        {open && <>
          {createIn === key && <form className="inline-create" onSubmit={event => submit(event, key)}>
            <input ref={field} value={name} readOnly={creating} aria-label={t("新文件名称", "New filename")}
              placeholder={t("文件名，回车创建", "Filename, then Enter")}
              onChange={event => setName(event.target.value)} onKeyDown={event => {
                if (event.key === "Escape" && !event.nativeEvent.isComposing) {
                  event.stopPropagation();
                  setCreateIn(null);
                }
              }} />
          </form>}
          {items.map(row)}
        </>}
      </section>
    );
  }

  function submit(event: FormEvent, key: string) {
    event.preventDefault();
    if (creating || !name.trim()) return;
    setCreating(true);
    void props.create(name, key === "" ? null : key).then(() => setCreateIn(null)).catch(report)
      .finally(() => setCreating(false));
  }

  let contents: ReactNode;
  if (view === "outline") {
    contents = <DrawerOutline body={props.body} activeFormat={props.activeFormat} jump={props.jump} scrollRef={scrollRef} />;
  } else {
    contents = <>
      {folder ? (
        activeListing ? [...groups].sort(([a], [b]) => natural.compare(a, b)).map(([dir, items]) =>
          section(dir, dir || t("根目录", "Root folder"), items.sort((a, b) => natural.compare(a.name, b.name)), true))
          : <p className="drawer-empty">{t("正在读取文件夹…", "Reading folder…")}</p>
      ) : section("@opened", t("已打开", "Open files"), opened)}
      {drafts.length > 0 && section("@drafts", t("临时草稿", "Drafts"), drafts)}
      {activeListing && activeListing.errors.length > 0 && <p className="drawer-empty" title={activeListing.errors.join("\n")}>
        {t("部分目录无法读取", "Some directories could not be read")} · {activeListing.errors.length}
      </p>}
    </>;
  }

  return (
    <aside className="drawer" aria-label={t("文件与大纲", "Files and outline")} data-chrome>
      <div className="drawer-segments" role="tablist" aria-label={t("抽屉视图", "Drawer view")}>
        <button type="button" role="tab" aria-selected={view === "files"} onClick={() => setView("files")}>{t("文件", "Files")}</button>
        <button type="button" role="tab" aria-selected={view === "outline"} onClick={() => setView("outline")}>{t("大纲", "Outline")}</button>
      </div>
      {view === "files" && (folder
        ? <div className="folder-bar">
          <span title={folder}><FolderOpen />{fileName(folder)}</span>
          <button className="icon-button" type="button" aria-label={t("切换文件夹", "Switch folder")} title={t("切换文件夹", "Switch folder")} onClick={props.chooseFolder}><FolderOpen /></button>
          <button className="icon-button" type="button" aria-label={t("刷新", "Refresh")} title={t("刷新", "Refresh")} onClick={() => setRevision(value => value + 1)}><RefreshCw /></button>
          <button className="icon-button" type="button" aria-label={t("关闭文件夹", "Unbind folder")} title={t("关闭文件夹", "Unbind folder")} onClick={props.unbind}><X /></button>
        </div>
        : <button type="button" className="folder-open" onClick={props.bindParent}><FolderOpen />{t("打开所在文件夹", "Open containing folder")}</button>)}
      <div className="drawer-scroll" ref={scrollRef}>{contents}</div>
      <footer className="drawer-footer">
        <button type="button" onClick={props.palette}><Search />{t("总控面板", "Commands")}</button>
        <button type="button" onClick={props.settings}><Settings />{t("设置", "Settings")}</button>
      </footer>
    </aside>
  );
});
