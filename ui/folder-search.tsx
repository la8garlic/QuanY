
import { FolderOpen, Search, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { errorText, locale, t } from "./i18n";
import { ipc, type SearchHit, type SearchResult } from "./ipc";
import { Overlay } from "./overlay";

function Highlight({ snippet, term }: { snippet: string; term: string }) {
  if (!term) return snippet;
  const literal = term.replace(/[.*+?^$(){}|[\]\\]/g, "\\$&");
  const parts = snippet.split(new RegExp("(" + literal + ")", "giu"));
  return parts.map((part, index) => index % 2 ? <mark key={index}>{part}</mark> : part);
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
  const input = useRef<HTMLInputElement>(null);
  const term = query.trim();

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
        const found = await ipc.searchFolder(term, hit => { if (current) setHits(previous => [...previous, hit]); });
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
  }, [folder, term]);

  const groups = new Map<string, SearchHit[]>();
  for (const hit of hits) {
    const group = groups.get(hit.relative);
    if (group) group.push(hit);
    else groups.set(hit.relative, [hit]);
  }
  const title = t("文件夹正文全文搜索", "Search folder contents");

  function run(action: () => Promise<void>) {
    void action().catch(error => setError(errorText(error)));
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
        <div className="search-results" aria-busy={working}>
          {[...groups].map(([relative, rows]) => <section key={relative}>
            <h3 title={relative}>{relative}</h3>
            {rows.map(hit => <button className="search-hit" type="button" key={hit.line} onClick={() => run(() => open(hit))}>
              <span className="search-line">{hit.line.toLocaleString(locale)}</span>
              <span className="search-snippet"><Highlight snippet={hit.snippet} term={term} /></span>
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
