
import { ChevronDown, ChevronUp, Replace, Search, X } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { EditorView } from "@codemirror/view";
import { FindSession } from "./find";
import { locale, t } from "./i18n";

export interface FindRequest { replace: boolean; sequence: number }

export function FindBar({ view, request, close }: { view: EditorView; request: FindRequest; close: () => void }) {
  const find = useMemo(() => new FindSession(view), [view]);
  const [query, setQuery] = useState("");
  const [value, setValue] = useState("");
  const [expanded, setExpanded] = useState(request.replace);
  const [count, setCount] = useState<number | null>(0);
  const field = useRef<HTMLInputElement>(null);
  const replacement = useRef<HTMLInputElement>(null);
  const document = view.state.doc;

  useLayoutEffect(() => {
    setExpanded(request.replace);
    const { from, to } = view.state.selection.main;
    if (to > from && to <= view.state.doc.lineAt(from).to) setQuery(view.state.doc.sliceString(from, to));
    field.current!.focus();
    field.current!.select();
  }, [request, view]);

  useEffect(() => {
    if (!query) { setCount(0); return; }
    setCount(null);
    const timer = window.setTimeout(() => setCount(find.count(query)), 150);
    return () => clearTimeout(timer);
  }, [query, find, document]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "F3" || event.isComposing) return;
      event.preventDefault();
      find.move(query, event.shiftKey);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [find, query]);

  return (
    <section className="findbar" aria-label={t("查找和替换", "Find and replace")}>
      <div className="find-row">
        <Search className="find-glyph" />
        <input ref={field} value={query} placeholder={t("查找正文…", "Find in document…")} aria-label={t("查找", "Find")}
          onChange={event => setQuery(event.target.value)}
          onKeyDown={event => {
            if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
            event.preventDefault();
            find.move(query, event.shiftKey);
          }} />
        <span className="find-count" aria-live="polite">{query ? count === null ? "…" : count.toLocaleString(locale) + t(" 处", " matches") : ""}</span>
        <button type="button" className="icon-button" title={t("上一处", "Previous match")} aria-label={t("上一处", "Previous match")} disabled={!query} onClick={() => find.move(query, true)}><ChevronUp /></button>
        <button type="button" className="icon-button" title={t("下一处", "Next match")} aria-label={t("下一处", "Next match")} disabled={!query} onClick={() => find.move(query, false)}><ChevronDown /></button>
        <button type="button" className={"icon-button" + (expanded ? " selected" : "")} title={t("替换", "Replace")} aria-label={t("替换", "Replace")} aria-expanded={expanded}
          onClick={() => { setExpanded(!expanded); requestAnimationFrame(() => (expanded ? field : replacement).current?.focus()); }}><Replace /></button>
        <button type="button" className="icon-button" title={t("关闭查找", "Close find")} aria-label={t("关闭查找", "Close find")} onClick={close}><X /></button>
      </div>
      {expanded && <div className="find-row replace-row">
        <input ref={replacement} value={value} placeholder={t("替换为…", "Replace with…")} aria-label={t("替换为", "Replace with")}
          disabled={view.state.readOnly} onChange={event => setValue(event.target.value)}
          onKeyDown={event => {
            if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
            event.preventDefault();
            find.replace(query, value, false);
          }} />
        <button type="button" disabled={view.state.readOnly || !query} onClick={() => find.replace(query, value, false)}>{t("替换", "Replace")}</button>
        <button type="button" disabled={view.state.readOnly || !query} onClick={() => find.replace(query, value, true)}>{t("全部替换", "Replace all")}</button>
      </div>}
    </section>
  );
}
