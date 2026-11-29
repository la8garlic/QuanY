import { locale, t, useLanguage } from "./i18n";
import { WindowControls } from "./window-controls";
import {
  ArchiveX,
  BookOpen,
  ChevronDown,
  ChevronRight,
  Columns2,
  FilePenLine,
  FolderOpen,
  History,
  ListOrdered,
  Maximize,
  PictureInPicture2,
  Save,
  FileOutput,
  Search,
  Tags,
  X,
} from "lucide-react";
import { createRoot } from "react-dom/client";
import { startTransition, useEffect, useMemo, useRef, useState } from "react";
import { library, folderFilePath, type Entry, type FolderView } from "./ipc";
import { QuickSwitcher, DetailsDialog } from "./catalog-tools";
import { Sidebar } from "./sidebar";
import { Dialogs } from "./dialogs";
function WritingDesk({
  entry,
  openDetails,
  openSwitch,
  openFolder,
  scanning,
}: {
  entry: Entry | undefined;
  openDetails: () => void;
  openSwitch: () => void;
  openFolder: () => void;
  scanning: boolean;
}) {
  const [followText, setFollowText] = useState(() => localStorage.getItem("reference-follow-text") !== "off");
  return (
    <main>
      <header className="bar" data-tauri-drag-region>
        <button id="quick-new">
          <FilePenLine aria-hidden="true" />
          {t("新便笺")}
        </button>
        <details id="file-menu">
          <summary title={t("文件操作")}>
            <FolderOpen aria-hidden="true" />
            {t("文件")}
            <ChevronDown className="chevron" aria-hidden="true" />
          </summary>
          <div>
            <button id="save-file">
              <Save />
              {t("保存")}
              <kbd data-shortcut="save" />
            </button>
            <button id="open-file">
              <FolderOpen />
              {t("打开 TXT…")}
              <kbd data-shortcut="open" />
            </button>
            <button id="open-folder" disabled={scanning} onClick={openFolder}>
              <FolderOpen />{t("打开文件夹…")}
            </button>
            <button id="line-open" disabled={!entry}>
              <ListOrdered />{t("转到行…")}<kbd data-shortcut="goLine" />
            </button>
            <button id="save-as">
              <FileOutput />
              {t("另存为…")}
              <kbd data-shortcut="saveAs" />
            </button>
            <button id="remove">
              <ArchiveX />
              {t("移出稿本…")}
            </button>
          </div>
        </details>

        <button id="switch-open" className="switch-launch" onClick={openSwitch} title={t("快速切稿")}>
          <BookOpen aria-hidden="true" />
          {t("快速切稿")}
        </button>
        <span className="spacer" data-tauri-drag-region />
        <div className="tool-group" role="group" aria-label={t("查阅工具")}>
          <button className="icon-tool" id="find-open" aria-label={t("查找")}>
            <Search aria-hidden="true" />
          </button>
          <button className="icon-tool" id="history-open" title={t("版本历史")} aria-label={t("版本历史")}>
            <History aria-hidden="true" />
          </button>
          <button
            className="icon-tool"
            id="reference-open"
            aria-pressed="false"
            title={t("并排参考")}
            aria-label={t("并排参考")}
          >
            <Columns2 aria-hidden="true" />
          </button>
        </div>
        <button id="focus" aria-pressed="false">
          <Maximize aria-hidden="true" />
          <span id="focus-label"></span>
        </button>
        <button id="quick-toggle">
          <PictureInPicture2 aria-hidden="true" />
          <span id="quick-label"></span>
        </button>
        <button id="stow">{t("收起")}</button>
        <WindowControls />
      </header>
      <section id="findbar" aria-label={t("正文查找与替换")} hidden>
        <div>
          <button id="find-toggle-replace" aria-controls="replace-row" aria-expanded="false" aria-label={t("替换")} title={t("替换")}>
            <ChevronRight aria-hidden="true" />
          </button>
          <input id="needle" aria-label={t("查找内容")} placeholder={t("查找正文")} />
          <output id="matches" aria-live="polite"></output>
          <button id="prev" title={t("上一个（Shift+Enter）")}>
            {t("上一个")}
          </button>
          <button id="next" title={t("下一个（Enter）")}>
            {t("下一个")}
          </button>
          <button id="find-close" aria-label={t("关闭查找")}>
            <X aria-hidden="true" />
          </button>
        </div>
        <div id="replace-row" hidden>
          <input id="replacement" aria-label={t("替换内容")} placeholder={t("替换为")} />
          <button id="replace-one">{t("替换")}</button>
          <button id="replace-all">{t("全部替换")}</button>
        </div>
      </section>
      <div id="error" role="alert" hidden>
        <span id="error-text"></span>
        <button id="retry"></button>
      </div>
      <div id="desk-pages">
        <article>
          <div className="dateline">
            <span aria-hidden="true"></span>
            <time id="modified"></time>
            <button
              id="details-open"
              title={t("编辑标签和写作目标")}
              onClick={openDetails}
              disabled={!entry}
            >
              <Tags aria-hidden="true" />
              {t("手稿详情")}
            </button>
          </div>
          <input id="title" aria-label={t("手稿标题")} placeholder={t("未命名手稿")} autoComplete="off" disabled />

          <div id="body"></div>
        </article>
        <section id="reference" hidden aria-label={t("只读参考稿")} data-follow-text={followText}>
          <header>
            <label id="ref-label" htmlFor="ref-choice">{t("参考稿")}</label>
            <button id="ref-close" aria-label={t("关闭参考稿")}>
              <X aria-hidden="true" />
            </button>
          </header>
          <select id="ref-choice" aria-label={t("选择参考稿")}></select>
          <label className="reference-size">
            {t("跟随正文排版")}
            <input type="checkbox" role="switch" checked={followText} onChange={event => {
              const enabled = event.target.checked;
              setFollowText(enabled);
              localStorage.setItem("reference-follow-text", enabled ? "on" : "off");
            }} />
          </label>
          <div id="ref-body"></div>
        </section>
      </div>
      <footer>
        <span id="save" role="status"></span>
        <button id="filepath" aria-label={t("打开当前保存目录")}></button>
        <button id="stats-open" onClick={openDetails} disabled={!entry} title={t("字数统计与写作目标")}>
          <span id="count"></span>
          <progress id="goal-progress" aria-label={t("写作目标完成进度")} hidden />
        </button>
      </footer>
    </main>
  );
}
function Workspace() {
  const language = useLanguage();
  const [desk, setDesk] = useState<{ entries: Entry[]; current: number | null; path: string | null }>({
    entries: [],
    current: null,
    path: null,
  });
  const [folder, setFolder] = useState<FolderView | null>(null);
  const [scanning, setScanning] = useState(true);
  const [folderError, setFolderError] = useState("");
  const folderRevision = useRef(0);
  const workspaceRoot = folder?.root;
  const [search, setSearch] = useState(""),
    [filter, setFilter] = useState("");
  const [dialog, setDialog] = useState<"details" | "switch" | null>(null);
  // 先完成窗口挂载再绑定原生编辑器，切换导航不会重建正文或中断输入法。
  useEffect(() => {
    void import("./editor").then(({ startEditor }) =>
      startEditor((entries, current, clear, path) => {
        setDesk({ entries, current, path });
        if (clear) {
          setSearch("");
          setFilter("");
        }
      }, removed => {
        folderRevision.current++;
        setFolder(view => view && ({ ...view, files: view.files.filter(relative =>
          folderFilePath({root: view.root, relative}).toLowerCase() !== removed.toLowerCase()) }));
      }),
    );
  }, []);
  async function updateFolder(mode: "read" | "choose" | "close") {
    setScanning(true);
    setFolderError("");
    try {
      if (mode === "close") {
        await library.closeWorkspace();
        folderRevision.current++;
        setFolder(null);
      } else {
        const view = await (mode === "choose" ? library.chooseWorkspace() : library.readWorkspace());
        if (mode === "choose" && !view) return;
        folderRevision.current++;
        setFolder(view);
        if (mode === "choose" && document.body.classList.contains("focused")) document.getElementById("focus")!.click();
      }
      if (mode !== "read") {
        setSearch("");
        setFilter("");
      }
    } catch (error) {
      setFolderError(String(error));
    } finally {
      setScanning(false);
    }
  }
  useEffect(() => { void updateFolder("read"); }, []);
  useEffect(() => {
    if (!workspaceRoot) return;
    const root = workspaceRoot;
    let active = true;
    async function follow() {
      let after: number | null = null;
      while (active) {
        after = await library.waitWorkspaceChange(root, after);
        if (!active || after === null) return;
        const revision = folderRevision.current;
        const next = await library.readWorkspace();
        if (!active || next?.root !== root) return;
        // 手动刷新或移出稿件先完成时，丢弃扫描中的旧快照，再取一次当前目录。
        if (folderRevision.current !== revision) { after = null; continue; }
        startTransition(() => setFolder(current => {
          if (current?.root !== root || folderRevision.current !== revision) return current;
          const same = (a: string[], b: string[]) => a.length === b.length && a.every((s, i) => s === b[i]);
          return same(current.files, next.files) && same(current.errors, next.errors) ? current : next;
        }));
      }
    }
    void follow().catch(error => { if (active) setFolderError(String(error)); });
    return () => { active = false; };
  }, [workspaceRoot]);
  const tags = useMemo(
    () =>
      Array.from(new Set(desk.entries.flatMap((n) => n.tags))).sort((a, b) =>
        a.localeCompare(b, locale),
      ),
    [desk.entries, language],
  );
  const entry = desk.entries.find((n) => n.id === desk.current);
  const activeFilter = filter.startsWith("tag:") && !tags.includes(filter.slice(4)) ? "" : filter;
  return (
    <>
      <Sidebar
        {...desk}
        tags={tags}
        search={search}
        filter={activeFilter}
        onSearch={setSearch}
        onFilter={setFilter}
        folder={folder}
        scanning={scanning}
        folderError={folderError}
        refreshFolder={() => void updateFolder("read")}
        closeFolder={() => void updateFolder("close")}
      />
      <WritingDesk
        entry={entry}
        openDetails={() => setDialog("details")}
        openSwitch={() => setDialog("switch")}
        openFolder={() => void updateFolder("choose")}
        scanning={scanning}
      />
      {dialog === "details" && entry && (
        <DetailsDialog key={entry.id} entry={entry} tags={tags} close={() => setDialog(null)} />
      )}
      {dialog === "switch" && <QuickSwitcher entries={desk.entries} close={() => setDialog(null)} />}
      <Dialogs />
    </>
  );
}
createRoot(document.getElementById("root")!).render(<Workspace />);
