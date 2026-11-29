import { locale, t } from "./i18n";
import { FileList } from "./file-list";
import { SidebarDivider } from "./sidebar-divider";
import { FolderOpen, Plus, RefreshCw, Search, Settings2, StickyNote, X } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { library, type Entry, type FolderView, type SearchHit } from "./ipc";

function dateLabel(language: string) {
  const date = new Intl.DateTimeFormat(language, { month: "long", day: "numeric" });
  const time = new Intl.DateTimeFormat(language, { hour: "2-digit", minute: "2-digit", hour12: false });
  return (stamp: number) => {
    const modified = new Date(stamp);
    const day = modified.toDateString() === new Date().toDateString() ? t("今天") : date.format(modified);
    return day + " · " + time.format(modified);
  };
}

interface SidebarProps {
  entries: Entry[];
  current: number | null;
  tags: string[];
  search: string;
  filter: string;
  onSearch: (s: string) => void;
  onFilter: (s: string) => void;
  path: string | null;
  folder: FolderView | null;
  scanning: boolean;
  folderError: string;
  refreshFolder: () => void;
  closeFolder: () => void;
}

export function Sidebar({ entries, current, tags, search, filter, onSearch, onFilter,
  path, folder, scanning, folderError, refreshFolder, closeFolder }: SidebarProps) {
  const modifiedLabel = useMemo(() => dateLabel(locale), [locale]);
  const collate = useMemo(() => new Intl.Collator(locale, { numeric: true }), [locale]);
  const [sort, setSort] = useState(() => localStorage.getItem("catalog-sort") || "recent");
  const [result, setResult] = useState<{ term: string; hits: SearchHit[]; error: string }>({term: "", hits: [], error: ""});
  const term = folder ? "" : search.trim();
  const [size, setSize] = useState(() => {
    const stored = Number(localStorage.getItem("catalog-page-size"));
    return [8, 16, 32].includes(stored) ? stored : 8;
  });
  const [folderSort, setFolderSort] = useState(() => localStorage.getItem("folder-sort") || "ascending");
  const folderFiles = useMemo(() => {
    const query = search.trim().toLowerCase();
    const nameOf = (path: string) => path.slice(path.lastIndexOf("\\") + 1);
    const byName = (a: string, b: string) => collate.compare(nameOf(a), nameOf(b)) || collate.compare(a, b);
    return folder?.files.filter(name => name.toLowerCase().includes(query) &&
      (!filter || (filter === "nested") === name.includes("\\")))
      .sort((a, b) => folderSort === "descending" ? byName(b, a) : byName(a, b)) ?? [];
  }, [folder, search, collate, filter, folderSort]);

  useEffect(() => {
    let active = true;
    let timer: number;
    const report = (reason: unknown) => { if (active) setResult({term, hits: [], error: String(reason)}); };
    void library.nextSearch().then(generation => {
      if (!active || !term) return;
      timer = window.setTimeout(() => {
        void library.search(term, generation).then(results => {
          if (active) setResult({term, hits: results, error: ""});
        }).catch(report);
      }, 140);
    }).catch(report);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [term, entries]);

  // 搜索是异步的，批量操作只能选中当前查询已经返回的条目。
  const snippets = useMemo(() => new Map(result.term === term ? result.hits.map(h => [h.id, h.snippet]) : []), [result, term]);
  const error = result.term === term ? result.error : "";
  const items = useMemo(
    () =>
      entries
        .filter(entry => {
          if (term && !snippets.has(entry.id)) return false;
          switch (filter) {
            case "": return true;
            case "pinned": return entry.pinned;
            case "tagged": return entry.tags.length > 0;
            case "untagged": return entry.tags.length === 0;
            default: return entry.tags.includes(filter.slice(4));
          }
        })
        .sort(
          (a, b) =>
            Number(b.pinned) - Number(a.pinned) ||
            (sort === "title"
              ? collate.compare(a.title, b.title)
              : sort === "oldest"
                ? a.modified - b.modified
                : b.modified - a.modified) ||
            b.id - a.id,
        ),
    [entries, term, snippets, filter, sort, collate],
  );
  const prefix = folder && folder.root.replace(/[\\/]$/, "").toLowerCase() + "\\";
  const activeFile = prefix && path?.toLowerCase().startsWith(prefix) ? path.slice(prefix.length).toLowerCase() : null;
  return (
    <aside id="library-sidebar" aria-label={t("稿本")}>
      <header className="brand" data-tauri-drag-region>
        <img className="brand-stamp" alt="" draggable={false} src={new URL("../assets/quany-mark.png", import.meta.url).href} />
        <strong data-tauri-drag-region>{t("泉涌")}</strong>
        <button id="new" aria-label={t("新建手稿")} title={t("新建手稿")}>
          <Plus aria-hidden="true" />
        </button>
      </header>
      <label className="library-search">
        <Search aria-hidden="true" />
        <input
          id="search"
          type="search"
          value={search}
          onChange={(e) => onSearch(e.target.value)}
          placeholder={t(folder ? "筛选文件名或路径" : "搜索手稿")}
          aria-label={t(folder ? "筛选文件名或路径" : "搜索标题或正文")}
        />
      </label>
      {folder && <div className="folder-controls" aria-busy={scanning}>
        <FolderOpen aria-hidden="true" />
        <strong title={folder.root}>{folder.root.split(/[\\/]/).filter(Boolean).pop() || folder.root}</strong>
        <button id="refresh-folder" disabled={scanning} onClick={refreshFolder} aria-label={t("刷新文件夹")} title={t("刷新文件夹")}><RefreshCw /></button>
        <button id="close-folder" disabled={scanning} onClick={closeFolder} aria-label={t("返回稿本")} title={t("返回稿本")}><X /></button>
      </div>}
      <div id="file-options" popover="auto" aria-label={t("选项")}>
        <label>{t("范围")}<select id="catalog-filter" value={filter} onChange={e => onFilter(e.target.value)}>
          {folder ? <>
            <option value="">{t("全部文件")}</option>
            <option value="direct">{t("仅当前目录")}</option>
            <option value="nested">{t("仅子目录")}</option>
          </> : <>
            <option value="">{t("全部手稿")}</option>
            <option value="pinned">{t("已置顶")}</option>
            <option value="tagged">{t("有标签")}</option>
            <option value="untagged">{t("无标签")}</option>
            {!!tags.length && <optgroup label={t("标签")}>
              {tags.map(tag => <option key={tag} value={"tag:" + tag}>{tag}</option>)}
            </optgroup>}
          </>}
        </select></label>
        <label>{t("排序")}<select id="catalog-sort" value={folder ? folderSort : sort} onChange={e => {
          const value = e.target.value;
          if (folder) setFolderSort(value); else setSort(value);
          localStorage.setItem(folder ? "folder-sort" : "catalog-sort", value);
        }}>
          {folder ? <>
            <option value="ascending">{t("名称升序")}</option>
            <option value="descending">{t("名称降序")}</option>
          </> : <>
            <option value="recent">{t("最近编辑")}</option>
            <option value="oldest">{t("最早编辑")}</option>
            <option value="title">{t("按标题")}</option>
          </>}
        </select></label>
        <label>{t("每页条数")}<select value={size} onChange={e => {
          setSize(Number(e.target.value)); localStorage.setItem("catalog-page-size", e.target.value);
        }}>{[8, 16, 32].map(value => <option key={value} value={value}>{value}</option>)}</select></label>
      </div>
      {(folderError || !!folder?.errors.length) && <details className="folder-errors">
        <summary>{t("文件夹读取提示")}</summary>
        <p>{[folderError, ...(folder?.errors ?? [])].filter(Boolean).join("\n")}</p>
      </details>}
      {term && error && <p role="alert" className="folder-errors">{error}</p>}
      <FileList view={JSON.stringify([folder?.root, search.trim(), filter, folder ? folderSort : sort, size])}
        rows={folder ? folderFiles : items} root={folder?.root} size={size} filtered={!!filter}
        current={folder ? activeFile : current}
        term={term} snippets={snippets} dateLabel={modifiedLabel}
        empty={folder ? t(search.trim() || filter ? "没有匹配的文件" : "文件夹中没有可显示的 TXT 文件")
          : t(filter === "pinned" ? "暂无置顶手稿" : "没有匹配的手稿")} />
      <div className="side-tools">
        <button id="memos">
          <StickyNote aria-hidden="true" />
          {t("独立便笺")}
        </button>
        <button id="options" aria-haspopup="dialog" title={t("设置")} aria-label={t("设置")}>
          <Settings2 aria-hidden="true" />
        </button>
      </div>
      <SidebarDivider />
    </aside>
  );
}
