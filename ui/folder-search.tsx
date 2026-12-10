
import { FolderOpen, Search, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { errorText, locale, t } from "./i18n";
import { ipc, type FolderReplaceReport, type SearchHit, type SearchOptions, type SearchResult } from "./ipc";
import { Overlay } from "./overlay";

function isAsciiWord(ch: string | undefined) {
  return ch !== undefined && /^[A-Za-z0-9_]$/.test(ch);
}

function Highlight({ snippet, expression }: { snippet: string; expression: RegExp | null }) {
  if (!expression) return snippet;
  expression.lastIndex = 0;
  const parts: ReactNode[] = [];
  let cursor = 0;
  let key = 0;
  for (let match = expression.exec(snippet); match !== null; match = expression.exec(snippet)) {
    const hit = match[0];
    if (hit.length === 0) {
      if (match.index >= snippet.length) break;
      const cp = snippet.codePointAt(match.index)!;
      expression.lastIndex = match.index + (cp > 0xffff ? 2 : 1);
      continue;
    }
    if (match.index > cursor) parts.push(snippet.slice(cursor, match.index));
    parts.push(<mark key={key++}>{hit}</mark>);
    cursor = match.index + hit.length;
  }
  if (cursor === 0) return snippet;
  if (cursor < snippet.length) parts.push(snippet.slice(cursor));
  return parts;
}

/** The extension filter the compact toolbar offers. `all` means every supported format. */
type ExtensionFilter = "all" | "md" | "txt";

const EXTENSIONS: ExtensionFilter[] = ["all", "md", "txt"];

function extensionLabel(value: ExtensionFilter) {
  return value === "all" ? t("全部", "All") : "." + value;
}

export function FolderSearch({ folder, choose, browse, open, close, initialQuery = "", flushBeforeReplace }: {
  folder: string | null;
  choose(): Promise<void>;
  /** Hand the same slot back to the folder browser. */
  browse(): void;
  open(hit: SearchHit): Promise<void>;
  close(): void;
  /** Seeded by "search the folder for this selection", so the search starts without typing. */
  initialQuery?: string;
  /** Flushes dirty editor buffers into SQLite before replacing across the folder. */
  flushBeforeReplace?: () => Promise<void>;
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
  const [excluded, setExcluded] = useState<Set<string>>(() => new Set());
  const [confirming, setConfirming] = useState(false);
  const [replacing, setReplacing] = useState(false);
  const [report, setReport] = useState<FolderReplaceReport | null>(null);
  /** Bumped after a replacement so the same query runs again against the new bodies. */
  const [revision, setRevision] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const hitBuffer = useRef<SearchHit[]>([]);
  const flushFrame = useRef<number | null>(null);
  const term = query.trim();
  const highlightExpression = useMemo(() => {
    if (!term) return null;
    const body = regex ? term : term.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const chars = Array.from(term);
    const startBoundary = wholeWord && (regex || isAsciiWord(chars[0])) ? "\\b" : "";
    const endBoundary = wholeWord && (regex || isAsciiWord(chars[chars.length - 1])) ? "\\b" : "";
    try { return new RegExp(`${startBoundary}(?:${body})${endBoundary}`, caseSensitive ? "gu" : "giu"); }
    catch { return null; }
  }, [term, regex, caseSensitive, wholeWord]);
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
    setExcluded(new Set());
    setConfirming(false);
    setReport(null);
  }, [folder, term, optionsKey]);
  useEffect(() => {
    if (!folder) return;
    let current = true;
    hitBuffer.current = [];
    if (flushFrame.current !== null) cancelAnimationFrame(flushFrame.current);
    flushFrame.current = null;
    const flushHits = () => {
      flushFrame.current = null;
      if (!current || !hitBuffer.current.length) return;
      const batch = hitBuffer.current;
      hitBuffer.current = [];
      setHits(previous => [...previous, ...batch]);
    };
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
          hit => {
            if (!current) return;
            hitBuffer.current.push(hit);
            if (flushFrame.current === null) flushFrame.current = requestAnimationFrame(flushHits);
          },
          options,
        );
        if (!current) return;
        if (flushFrame.current !== null) cancelAnimationFrame(flushFrame.current);
        flushFrame.current = null;
        hitBuffer.current = [];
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
      if (flushFrame.current !== null) cancelAnimationFrame(flushFrame.current);
      flushFrame.current = null;
      hitBuffer.current = [];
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
  const selected = [...groups.keys()].filter(relative => !excluded.has(relative));
  const reportIssues = report?.results.filter(entry => entry.error) ?? [];
  const title = t("文件夹正文全文搜索", "Search folder contents");

  function run(action: () => Promise<void>) {
    void action().catch(error => setError(errorText(error)));
  }

  function toggleFile(relative: string) {
    setExcluded(previous => {
      const next = new Set(previous);
      if (next.has(relative)) next.delete(relative);
      else next.add(relative);
      return next;
    });
  }

  function replaceSelected() {
    setReplacing(true);
    setError("");
    void (async () => {
      await flushBeforeReplace?.();
      const outcome = await ipc.replaceInFolder({ term, replacement, options, relative_paths: selected });
      setReport(outcome);
      setConfirming(false);
      setRevision(previous => previous + 1);
    })().catch(problem => setError(errorText(problem))).finally(() => setReplacing(false));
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
              <button type="button" className="panel-button" disabled={replacing || working || !term || !selected.length} onClick={replaceSelected}>
                {replacing ? t("正在替换…", "Replacing…") : t("确认替换", "Replace")}
              </button>
              <button type="button" className="search-chip" disabled={replacing} onClick={() => setConfirming(false)}>
                {t("取消", "Cancel")}
              </button>
            </div>
            : <button type="button" className="panel-button" disabled={working || !term || !selected.length}
              onClick={() => setConfirming(true)}>{t("替换已选文件", "Replace selected files")}</button>}
        </div>}
        {report && <div className="search-report" data-chrome>
          <span>{t(
            `已替换 ${report.files_changed} 个文件，共 ${report.total_replacements} 处匹配。`,
            `Replaced matches in ${report.files_changed} files (${report.total_replacements} total).`,
          )}</span>
          {reportIssues.length > 0 && <details className="search-report-issues">
            <summary title={reportIssues.map(entry => `${entry.relative}: ${entry.error}`).join("\n")}>
              {t("部分文件未替换", "Some files were skipped")} · {reportIssues.length}
            </summary>
            <ul>
              {reportIssues.map(entry => <li key={entry.relative}>{entry.relative}: {entry.error}</li>)}
            </ul>
          </details>}
        </div>}
        <div className="search-results" aria-busy={working}>
          {[...groups].map(([relative, rows]) => <section key={relative}>
            <header className="search-group">
              {showReplace && <input type="checkbox" checked={!excluded.has(relative)}
                aria-label={t(`替换 ${relative}`, `Replace in ${relative}`)}
                onChange={() => toggleFile(relative)} />}
              <h3 title={relative}>{relative}</h3>
            </header>
            {rows.map(hit => <button className="search-hit" type="button" key={hit.line} onClick={() => run(() => open(hit))}>
              <span className="search-line">{hit.line.toLocaleString(locale)}</span>
              <span className="search-snippet">
                <Highlight snippet={hit.snippet} expression={highlightExpression} />
              </span>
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
