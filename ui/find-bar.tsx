
import { ChevronDown, ChevronUp, Replace, Search, X } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { EditorView } from "@codemirror/view";
import { FindSession } from "./find";
import { locale, t } from "./i18n";

export interface FindRequest { replace: boolean; sequence: number }

export function FindBar({ view, request, close, subscribeBody, subscribeMeta }: {
  view: EditorView;
  request: FindRequest;
  close: () => void;
  /** Body listener of the editor, so the match count follows the document without re-rendering `App`. */
  subscribeBody: (listener: () => void) => () => void;
  /** Meta listener of the editor, so toggling read-only updates Replace controls immediately. */
  subscribeMeta?: (listener: () => void) => () => void;
}) {
  const find = useMemo(() => new FindSession(view), [view]);
  const [query, setQuery] = useState("");
  const [value, setValue] = useState("");
  const [regex, setRegex] = useState(false);
  const [expanded, setExpanded] = useState(request.replace);
  const [count, setCount] = useState<number | null>(0);
  const [invalid, setInvalid] = useState(false);
  const [timedOut, setTimedOut] = useState(false);
  const [truncated, setTruncated] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  const replacement = useRef<HTMLInputElement>(null);
  /**
   * The shell does not re-render while typing or while a replacement lands, so the document is
   * not a fresh object here. Counting is driven by this tick instead: the body listener bumps it
   * for edits made anywhere, and a replace bumps it right away so the number never lags behind
   * the text the user just changed.
   */
  const [docTick, setDocTick] = useState(0);
  const [, setMetaTick] = useState(0);
  const bumpDoc = () => setDocTick(tick => tick + 1);
  useEffect(() => subscribeBody(bumpDoc), [subscribeBody]);
  useEffect(() => subscribeMeta?.(() => setMetaTick(tick => tick + 1)), [subscribeMeta]);

  useLayoutEffect(() => {
    setExpanded(request.replace);
    const { from, to } = view.state.selection.main;
    if (to > from && to <= view.state.doc.lineAt(from).to) setQuery(view.state.doc.sliceString(from, to));
    field.current!.focus();
    field.current!.select();
  }, [request, view]);

  useEffect(() => {
    if (!query) { setCount(0); setInvalid(false); setTimedOut(false); setTruncated(false); return; }
    setCount(null);
    const timer = window.setTimeout(() => {
      setCount(find.count(query, regex));
      setInvalid(regex && find.regexInvalid);
      setTimedOut(regex && find.regexTimedOut);
      setTruncated(regex && find.regexTruncated);
    }, 150);
    return () => clearTimeout(timer);
  }, [query, regex, find, docTick]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "F3" || event.isComposing) return;
      event.preventDefault();
      find.move(query, event.shiftKey, regex);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [find, query, regex]);

  const countLabel = !query ? ""
    : invalid ? t("正则无效", "Invalid regex")
    : timedOut ? t("匹配超时", "Regex timed out")
    : truncated ? t("超过 100,000 处", "100,000+ matches")
    : count === null ? "…"
    : count.toLocaleString(locale) + t(" 处", " matches");

  return (
    <section className="findbar" aria-label={t("查找和替换", "Find and replace")} data-chrome>
      <div className="find-row">
        <Search className="find-glyph" />
        <input ref={field} value={query} placeholder={t("查找正文…", "Find in document…")} aria-label={t("查找", "Find")}
          onChange={event => setQuery(event.target.value)}
          onKeyDown={event => {
            if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
            event.preventDefault();
            find.move(query, event.shiftKey, regex);
          }} />
        <span className="find-count" aria-live="polite">{countLabel}</span>
        <button type="button" className={"icon-button regex-toggle" + (regex ? " selected" : "")} aria-pressed={regex}
          title={t("使用正则表达式（.*）", "Use regular expression (.*)")}
          aria-label={t("使用正则表达式", "Use regular expression")}
          onClick={() => setRegex(!regex)}>.*</button>
        <button type="button" className="icon-button" title={t("上一处", "Previous match")} aria-label={t("上一处", "Previous match")} disabled={!query} onClick={() => find.move(query, true, regex)}><ChevronUp /></button>
        <button type="button" className="icon-button" title={t("下一处", "Next match")} aria-label={t("下一处", "Next match")} disabled={!query} onClick={() => find.move(query, false, regex)}><ChevronDown /></button>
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
            find.replace(query, value, false, regex);
            bumpDoc();
          }} />
        <button type="button" disabled={view.state.readOnly || !query || invalid || timedOut} onClick={() => { find.replace(query, value, false, regex); bumpDoc(); }}>{t("替换", "Replace")}</button>
        <button type="button" disabled={view.state.readOnly || !query || invalid || timedOut || truncated} onClick={() => { find.replace(query, value, true, regex); bumpDoc(); }}>{t("全部替换", "Replace all")}</button>
      </div>}
    </section>
  );
}
