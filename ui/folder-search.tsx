
import { FolderOpen, Search, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { errorText, locale, t } from "./i18n";
import { ipc, type FolderReplaceReport, type SearchHit, type SearchOptions, type SearchResult } from "./ipc";
import { Overlay } from "./overlay";

function Highlight({ snippet, term }: { snippet: string; term: string }) {
  if (!term) return snippet;
  const literal = term.replace(/[.*+?^$(){}|[\]\\]/g, "\\$&");
  const parts = snippet.split(new RegExp("(" + literal + ")", "giu"));
  return parts.map((part, index) => index % 2 ? <mark key={index}>{part}</mark> : part);
}

/** The extension filter the compact toolbar offers. `all` means every supported format. */
type ExtensionFilter = "all" | "md" | "txt";

const EXTENSIONS: ExtensionFilter[] = ["all", "md", "txt"];

function extensionLabel(value: ExtensionFilter) {
  return value === "all" ? t("全部", "All") : "." + value;
}

export function FolderSearch({ folder, choose, browse, open, close, initialQuery = "" }: {
  folder: string | null;
  choose(): Promise<void>;
  /** Hand the same slot back to the folder browser. */
  browse(): void;
  open(hit: SearchHit): Promise<void>;
  close(): void;
  /** Seeded by "search the folder for this selection", so the search starts without typing. */
  initialQuery?: string;
}) {
  const [query, setQuery] = useState(initialQuery);
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [result, setResult] = useState<SearchResult | null>(null);
  const [error, setError] = useState("");
  const [working, setWorking] = useState(false);
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [regex, setRegex] = useState(false);
  const [wholeWord, setWholeWord] = useState(false);
  const [extension, setExtension] = useState<ExtensionFilter>("all");
  const [showReplace, setShowReplace] = useState(false);
  const [replacement, setReplacement] = useState("");
  /** Files the reader unticked; everything else counts as selected by default. */
  const [excluded, setExcluded] = useState<string[]>([]);
  const [confirming, setConfirming] = useState(false);
  const [replacing, setReplacing] = useState(false);
  const [report, setReport] = useState<FolderReplaceReport | null>(null);
  /** Bumped after a replacement so the same query runs again against the new bodies. */
  const [revision, setRevision] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const term = query.trim();
  const options: SearchOptions = {
    case_sensitive: caseSensitive,
    regex,
    whole_word: wholeWord,
    extensions: extension === "all" ? null : [extension],
  };
  // A plain string keeps the effect stable while `options` itself is rebuilt every render.
  const optionsKey = JSON.stringify(options);

  useEffect(() => { input.current?.focus(); }, [folder]);
  useEffect(() => {
    if (!folder) return;
    let current = true;
    setHits([]);
    setResult(null);
    setError("");
    setWorking(Boolean(term));
    const cancelled = ipc.cancelSearch();
    void cancelled.catch(error => { if (current) { setError(errorText(error)); setWorking(false); } });
    const timer = window.setTimeout(() => {
      if (!term) return;
      void (async () => {
        await cancelled;
        if (!current) return;
        const found = await ipc.searchFolder(
          term,
          hit => { if (current) setHits(previous => [...previous, hit]); },
          options,
        );
        if (!current) return;
        setHits(found.hits);
        setResult(found);
        setWorking(false);
      })().catch(error => {
        if (current) { setError(errorText(error)); setWorking(false); }
      });
    }, 220);
    return () => {
      current = false;
      clearTimeout(timer);
      void ipc.cancelSearch().catch(error => console.error(error));
    };
    // `optionsKey` stands in for `options`, which is a fresh object on every render.
  }, [folder, term, optionsKey, revision]);

  const groups = new Map<string, SearchHit[]>();
  for (const hit of hits) {
    const group = groups.get(hit.relative);
    if (group) group.push(hit);
    else groups.set(hit.relative, [hit]);
  }
  const selected = [...groups.keys()].filter(relative => !excluded.includes(relative));
  const title = t("文件夹正文全文搜索", "Search folder contents");

  function run(action: () => Promise<void>) {
    void action().catch(error => setError(errorText(error)));
  }

  function toggleFile(relative: string) {
    setExcluded(previous =>
      previous.includes(relative) ? previous.filter(entry => entry !== relative) : [...previous, relative]);
  }

  function replaceSelected() {
    setReplacing(true);
    setError("");
    void ipc.replaceInFolder({ term, replacement, options, relative_paths: selected }).then(outcome => {
      setReport(outcome);
      setConfirming(false);
      setRevision(previous => previous + 1);
    }).catch(problem => setError(errorText(problem))).finally(() => setReplacing(false));
  }

  return (
    <Overlay label={title} variant="spotlight" close={close}>
      {folder ? <>
        <div className="spotlight-input"><Search />
          <input ref={input} value={query} onChange={event => setQuery(event.target.value)}
            aria-label={title} placeholder={t("在文件夹内查找正文…", "Find text across this folder…")} />
          <button type="button" className="search-browse-btn" title={t("切回目录浏览", "Back to browsing the folder")} onClick={browse}>{t("目录浏览", "Browse")}</button>
          <button type="button" className="icon-button" aria-label={t("关闭", "Close")} onClick={close}><X /></button>
        </div>
        <div className="search-options" data-chrome>
          <button type="button" aria-pressed={caseSensitive} title={t("区分大小写", "Match case")}
            className={"search-toggle" + (caseSensitive ? " active" : "")}
            onClick={() => setCaseSensitive(value => !value)}>Aa</button>
          <button type="button" aria-pressed={regex} title={t("正则表达式", "Regular expression")}
            className={"search-toggle" + (regex ? " active" : "")}
            onClick={() => setRegex(value => !value)}>.*</button>
          <button type="button" aria-pressed={wholeWord} title={t("全词匹配", "Whole word")}
            className={"search-toggle" + (wholeWord ? " active" : "")}
            onClick={() => setWholeWord(value => !value)}>ab</button>
          <div className="search-ext" role="group" aria-label={t("文件格式", "File format")}>
            {EXTENSIONS.map(value => <button type="button" key={value} aria-pressed={extension === value}
              className={"search-chip" + (extension === value ? " active" : "")}
              onClick={() => setExtension(value)}>{extensionLabel(value)}</button>)}
          </div>
          <button type="button" aria-expanded={showReplace}
            className={"search-chip" + (showReplace ? " active" : "")}
            onClick={() => { setShowReplace(value => !value); setConfirming(false); }}>
            {t("展开替换", "Replace")}
          </button>
        </div>
        {showReplace && <div className="search-replace" data-chrome>
          <input value={replacement} onChange={event => setReplacement(event.target.value)}
            aria-label={t("替换为", "Replace with")} placeholder={t("替换为…", "Replace with…")} />
          {confirming
            ? <div className="search-confirm" data-chrome>
              <p>{t(
                `将替换 ${selected.length} 个文件中的全部匹配；已打开的文档会先自动保存前置快照。`,
                `Replace every match in ${selected.length} files. Open documents are snapshotted first.`,
              )}</p>
              <button type="button" className="panel-button" disabled={replacing} onClick={replaceSelected}>
                {replacing ? t("正在替换…", "Replacing…") : t("确认替换", "Replace")}
              </button>
              <button type="button" className="search-chip" disabled={replacing} onClick={() => setConfirming(false)}>
                {t("取消", "Cancel")}
              </button>
            </div>
            : <button type="button" className="panel-button" disabled={!term || !selected.length}
              onClick={() => setConfirming(true)}>{t("替换已选文件", "Replace selected files")}</button>}
        </div>}
        {report && <p className="search-report" data-chrome>
          {t(
            `已替换 ${report.files_changed} 个文件，共 ${report.total_replacements} 处匹配。`,
            `Replaced matches in ${report.files_changed} files (${report.total_replacements} total).`,
          )}
          {report.results.some(entry => entry.error) && <span className="search-report-issues">
            {t("部分文件未替换", "Some files were skipped")} · {report.results.filter(entry => entry.error).length}
          </span>}
        </p>}
        <div className="search-results" aria-busy={working}>
          {[...groups].map(([relative, rows]) => <section key={relative}>
            <header className="search-group">
              {showReplace && <input type="checkbox" checked={!excluded.includes(relative)}
                aria-label={t(`替换 ${relative}`, `Replace in ${relative}`)}
                onChange={() => toggleFile(relative)} />}
              <h3 title={relative}>{relative}</h3>
            </header>
            {rows.map(hit => <button className="search-hit" type="button" key={hit.line} onClick={() => run(() => open(hit))}>
              <span className="search-line">{hit.line.toLocaleString(locale)}</span>
              <span className="search-snippet"><Highlight snippet={hit.snippet} term={regex ? "" : term} /></span>
              <small>{hit.matches.toLocaleString(locale)}{t(" 处", " hits")}</small>
            </button>)}
          </section>)}
          {working && !hits.length && <p className="overlay-empty">{t("正在搜索…", "Searching…")}</p>}
          {result && !result.hits.length && <p className="overlay-empty">{t("没有匹配的正文", "No matching text")}</p>}
          {result && <footer className="spotlight-footer search-footer">
            <span>{result.truncated ? t("仅显示前 200 条", "Showing the first 200 matching lines") : t("匹配行", "Matching lines") + " · " + result.hits.length}</span>
            {result.skipped_large > 0 && <span>{t("跳过超过 20 MB 的文件", "Files over 20 MB skipped")} · {result.skipped_large}</span>}
            {result.errors.length > 0 && <span title={result.errors.join("\n")}>{t("部分文件无法读取", "Some files could not be read")} · {result.errors.length}</span>}
          </footer>}
        </div>
      </> : <>
        <div className="spotlight-input"><strong>{title}</strong>
          <button type="button" className="icon-button" aria-label={t("关闭", "Close")} onClick={close}><X /></button>
        </div>
        <div className="search-no-folder">
          <p>{t("当前为单文件窗口，请先打开文件夹以进行跨文件搜索。", "Open a folder to search across files from this window.")}</p>
          <button type="button" className="panel-button" onClick={() => run(choose)}><FolderOpen />{t("打开文件夹", "Open folder")}</button>
        </div>
      </>}
      {error && <p className="overlay-error" role="alert">{error}</p>}
    </Overlay>
  );
}
