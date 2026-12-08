/**
 * The standalone outline window (`#tool-outline`).
 *
 * The host keeps the newest outline an editor window published, so this window starts from that
 * snapshot and then follows `outline-changed`. Clicking a heading asks the active editor to jump;
 * the editor scrolls and flashes the line itself, which keeps one implementation of "go there".
 */
import { FileText } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { errorText, t } from "../i18n";
import { ipc, listen, type CachedOutline } from "../ipc";
import { plainOutlineTitle } from "../navigation/outline-markdown";
import { OutlineTitle } from "../navigation/outline-title";
import { PanelShell, PanelTitlebar, usePanelChrome } from "./chrome";

const VIRTUAL_AFTER = 120;
const empty: CachedOutline = { doc_id: null, doc_title: "", items: [], active_index: -1 };

export function OutlineWindow() {
  usePanelChrome();
  const [cached, setCached] = useState<CachedOutline>(empty);
  const [failure, setFailure] = useState("");
  const list = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewport, setViewport] = useState(0);

  useEffect(() => {
    let live = true;
    void ipc.getCachedOutline().then(next => { if (live) setCached(next); })
      .catch(error => { if (live) setFailure(errorText(error)); });
    const stop = listen("outline-changed", next => { if (live) setCached(next); });
    return () => {
      live = false;
      void stop.then(unlisten => unlisten(), () => {});
    };
  }, []);

  const rowHeight = useMemo(() => Math.round(parseFloat(getComputedStyle(document.documentElement).fontSize) * 2), []);
  const items = cached.items;
  const virtual = items.length > VIRTUAL_AFTER;

  useEffect(() => {
    const element = list.current;
    if (!element || !virtual) return;
    const sync = () => { setScrollTop(element.scrollTop); setViewport(element.clientHeight); };
    sync();
    element.addEventListener("scroll", sync, { passive: true });
    const observer = new ResizeObserver(sync);
    observer.observe(element);
    return () => {
      element.removeEventListener("scroll", sync);
      observer.disconnect();
    };
  }, [virtual]);

  // Follow the chapter being edited, the way the margin card lands on it when it unfolds.
  useEffect(() => {
    const element = list.current;
    if (!element || cached.active_index < 0) return;
    const row = element.querySelector<HTMLElement>(".toc-item.current");
    if (!row) return;
    const top = row.offsetTop;
    if (top < element.scrollTop || top > element.scrollTop + element.clientHeight - rowHeight) {
      element.scrollTop = Math.max(0, top - element.clientHeight * 0.35);
    }
  }, [cached.active_index, items.length, rowHeight]);

  const jump = (index: number, line: number) => {
    if (cached.doc_id === null) return;
    // Reflect the clicked heading immediately while the editor scrolls and confirms via event.
    setCached(previous => ({ ...previous, active_index: index }));
    // `null` lets the host pick the editor that last had the focus, which is the one publishing.
    void ipc.jumpWindowLine(null, cached.doc_id, line).catch(error => setFailure(errorText(error)));
  };

  const start = virtual ? Math.max(0, Math.floor(scrollTop / rowHeight) - 15) : 0;
  const end = virtual ? Math.min(items.length, Math.ceil((scrollTop + viewport) / rowHeight) + 15) : items.length;
  const row = (index: number) => {
    const item = items[index]!;
    return (
      <button type="button" key={index} title={plainOutlineTitle(item.title)}
        className={"toc-item level-" + item.level + (index === cached.active_index ? " current" : "")}
        aria-current={index === cached.active_index ? "true" : undefined}
        onClick={() => jump(index, item.line)}><OutlineTitle text={item.title} /></button>
    );
  };

  return (
    <PanelShell>
      <PanelTitlebar title={t("大纲", "Outline")}
        close={() => void ipc.closeOutlineWindow().catch(error => setFailure(errorText(error)))} />
      {cached.doc_title
        ? <div className="outline-doc-bar" data-chrome><FileText /><span title={cached.doc_title}>{cached.doc_title}</span></div>
        : <div className="outline-doc-bar empty" data-chrome>{t("跟随当前文档", "Following active document")}</div>}
      <div className="panel-body">
        <div className="panel-list" ref={list} data-chrome>
          {virtual
            ? <div style={{ position: "relative", height: items.length * rowHeight }}>
              {items.slice(start, end).map((_, offset) => (
                <div key={start + offset} style={{ position: "absolute", top: (start + offset) * rowHeight, left: 0, right: 0, height: rowHeight }}>
                  {row(start + offset)}
                </div>
              ))}
            </div>
            : items.map((_, index) => row(index))}
          {!items.length && <p className="tree-empty">{t("章节标题会出现在这里。", "Chapter headings will appear here.")}</p>}
        </div>
        {failure && <p className="panel-error" role="alert">{failure}</p>}
      </div>
      <footer className="panel-foot">{t("共", "Total")} {items.length} {t("节", "sections")}</footer>
    </PanelShell>
  );
}
