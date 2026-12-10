
import { ChevronDown, ChevronUp, Replace, Search, TextSelect, X } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { EditorView } from "@codemirror/view";
import { FindSession, type FindOptions } from "./find";
import { locale, t } from "./i18n";
import { clearFindHighlightEffect, findScopeField, setFindHighlight, setFindScope, type FindScope } from "./writing";

export interface FindRequest { replace: boolean; sequence: number }

/** The document never shrinks a locked selection below the text that is still there. */
function clampScope(scope: { from: number; to: number } | null, length: number) {
  if (!scope) return null;
  const from = Math.min(scope.from, length);
  const to = Math.max(from, Math.min(scope.to, length));
  // Keeping the identity when nothing moved stops the count effect from re-triggering itself.
  return from === scope.from && to === scope.to ? scope : { from, to };
}

export function FindBar({ view, request, close, subscribeBody, subscribeMeta, tabId }: {
  view: EditorView;
  request: FindRequest;
  close: () => void;
  /** Body listener of the editor, so the match count follows the document without re-rendering `App`. */
  subscribeBody: (listener: () => void) => () => void;
  /** Meta listener of the editor, so toggling read-only updates Replace controls immediately. */
  subscribeMeta?: (listener: () => void) => () => void;
  /** Active tab identifier; switching tabs resets locked scope and re-applies highlights. */
  tabId?: number | string | null;
}) {
  const find = useMemo(() => new FindSession(view), [view]);
  const [query, setQuery] = useState("");
  const [value, setValue] = useState("");
  const [regex, setRegex] = useState(false);
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [wholeWord, setWholeWord] = useState(false);
  /** A locked selection tied to the active tab: every count, jump and replacement stays inside it. */
  const [scopeState, setScopeState] = useState<{ tabId: typeof tabId; range: FindScope } | null>(null);
  const scope = scopeState && scopeState.tabId === tabId ? scopeState.range : null;
  const setScope = (next: FindScope | null) => {
    setScopeState(next ? { tabId, range: next } : null);
  };
  const [expanded, setExpanded] = useState(request.replace);
  /** `null` while the debounced recount is still running. */
  const [stats, setStats] = useState<{ current: number; total: number } | null>(null);
  const [invalid, setInvalid] = useState(false);
  const [timedOut, setTimedOut] = useState(false);
  const [truncated, setTruncated] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  const replacement = useRef<HTMLInputElement>(null);
  const skipNextCount = useRef(false);
  /**
   * The shell does not re-render while typing or while a replacement lands, so the document is
   * not a fresh object here. Counting is driven by this tick instead: the body listener bumps it
   * for edits made anywhere, and a replace bumps it right away so the number never lags behind
   * the text the user just changed.
   */
  const [docTick, setDocTick] = useState(0);
  const [, setMetaTick] = useState(0);
  const [hasSelection, setHasSelection] = useState(() => view.state.selection.main.to > view.state.selection.main.from);
  const bumpDoc = () => {
    const mapped = view.state.field(findScopeField, false);
    if (mapped !== undefined) {
      setScopeState(previous => {
        const current = previous && previous.tabId === tabId ? previous.range : null;
        if (current?.from === mapped?.from && current?.to === mapped?.to) return previous;
        return mapped ? { tabId, range: mapped } : null;
      });
    }
    setDocTick(tick => tick + 1);
  };
  useEffect(() => subscribeBody(bumpDoc), [subscribeBody, view, tabId]);
  useEffect(() => subscribeMeta?.(() => setMetaTick(tick => tick + 1)), [subscribeMeta]);
  useEffect(() => {
    setInvalid(false);
    setTimedOut(false);
    setTruncated(false);
    try {
      view.dispatch({ effects: setFindScope.of(null) });
    } catch { /* the view may be disposed */ }
  }, [tabId, view]);
  /**
   * The selection is not part of the body subscription, but the "find in selection" switch has to
   * wake up the moment the user drags over a passage, so the bar follows the native selection.
   */
  useEffect(() => {
    const onSelectionChange = () => {
      const selection = view.state.selection.main;
      setHasSelection(selection.to > selection.from);
    };
    document.addEventListener("selectionchange", onSelectionChange);
    return () => document.removeEventListener("selectionchange", onSelectionChange);
  }, [view]);

  const options = useMemo<FindOptions>(() => ({ regex, caseSensitive, wholeWord, inSelection: scope }),
    [regex, caseSensitive, wholeWord, scope]);

  useLayoutEffect(() => {
    setExpanded(request.replace);
    const { from, to } = view.state.selection.main;
    if (to > from && to <= view.state.doc.lineAt(from).to) setQuery(view.state.doc.sliceString(from, to));
    field.current!.focus();
    field.current!.select();
  }, [request, view]);

  useEffect(() => {
    if (skipNextCount.current) { skipNextCount.current = false; return; }
    if (!query) { setStats({ current: 0, total: 0 }); setInvalid(false); setTimedOut(false); setTruncated(false); return; }
    setStats(null);
    const timer = window.setTimeout(() => {
      // An edit can move the end of the locked selection; read the mapped field or clamp as fallback.
      const fieldScope = view.state.field(findScopeField, false);
      const locked = fieldScope !== undefined ? fieldScope : clampScope(scope, view.state.doc.length);
      if (locked?.from !== scope?.from || locked?.to !== scope?.to) setScope(locked);
      setStats(find.currentIndex(query, { ...options, inSelection: locked }));
      setInvalid(regex && find.regexInvalid);
      setTimedOut(regex && find.regexTimedOut);
      setTruncated(regex && find.regexTruncated);
    }, 150);
    return () => clearTimeout(timer);
  }, [query, options, scope, find, view, docTick, tabId]);

  // The highlight follows the query, the switches, the locked selection, and tab switches.
  useEffect(() => {
    const dispatchHighlight = (spec: Parameters<typeof setFindHighlight.of>[0]) => {
      try {
        view.dispatch({ effects: setFindHighlight.of(spec) });
      } catch { /* the view was disposed while the bar was closing */ }
    };
    if (!query || invalid || timedOut) {
      dispatchHighlight(null);
      return;
    }
    const spec = { query, regex, caseSensitive, wholeWord, scope };
    if (!regex) {
      dispatchHighlight(spec);
      return;
    }
    const timer = window.setTimeout(() => dispatchHighlight(spec), 120);
    return () => clearTimeout(timer);
  }, [view, tabId, query, regex, caseSensitive, wholeWord, scope, invalid, timedOut]);

  // Closing the bar — or unmounting with it — must never leave highlights or scope behind.
  useEffect(() => () => {
    try { view.dispatch({ effects: [clearFindHighlightEffect(), setFindScope.of(null)] }); } catch { /* the view is gone */ }
  }, [view]);

  const jump = (backwards: boolean) => {
    find.move(query, backwards, options);
    setStats(find.currentIndex(query, options));
  };

  const runReplace = (all: boolean) => {
    const before = view.state.doc.length;
    find.replace(query, value, all, options);
    const fieldScope = view.state.field(findScopeField, false);
    const length = view.state.doc.length;
    // Replacements never leave the locked selection, so the mapped field (or document growth) tracks it.
    const next = fieldScope !== undefined
      ? fieldScope
      : clampScope(scope && { from: scope.from, to: scope.to + (length - before) }, length);
    setScope(next);
    setStats(find.currentIndex(query, { ...options, inSelection: next }));
    skipNextCount.current = true;
    bumpDoc();
  };

  const toggleScope = () => {
    if (scope) {
      try { view.dispatch({ effects: setFindScope.of(null) }); } catch { /* the view is gone */ }
      setScope(null);
      return;
    }
    const { from, to } = view.state.selection.main;
    if (to > from) {
      const next = { from, to };
      try { view.dispatch({ effects: setFindScope.of(next) }); } catch { /* the view is gone */ }
      setScope(next);
    }
  };

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "F3" || event.isComposing) return;
      event.preventDefault();
      find.move(query, event.shiftKey, options);
      setStats(find.currentIndex(query, options));
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [find, query, options]);

  const total = stats?.total ?? 0;
  const current = stats?.current ?? 0;
  const countLabel = !query ? ""
    : invalid ? t("正则无效", "Invalid regex")
    : timedOut ? t("匹配超时", "Regex timed out")
    : truncated ? t("超过 100,000 处", "100,000+ matches")
    : stats === null ? "…"
    : !total ? t("无结果", "No results")
    : current > 0
      ? t(`第 ${current} / ${total} 处`, `${current} / ${total}`)
      : t(`${total.toLocaleString(locale)} 处`, `${total.toLocaleString(locale)} matches`);

  const selection = view.state.selection.main;
  const canScope = scope !== null || hasSelection;

  return (
    <section className="findbar" aria-label={t("查找和替换", "Find and replace")} data-chrome>
      <div className="find-row">
        <Search className="find-glyph" />
        <input ref={field} value={query} placeholder={t("查找正文…", "Find in document…")} aria-label={t("查找", "Find")}
          onChange={event => setQuery(event.target.value)}
          onKeyDown={event => {
            if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
            event.preventDefault();
            jump(event.shiftKey);
          }} />
        <span className="find-count" aria-live="polite">{countLabel}</span>
        <button type="button" className={"icon-button regex-toggle" + (regex ? " selected" : "")} aria-pressed={regex}
          title={t("使用正则表达式（.*）", "Use regular expression (.*)")}
          aria-label={t("使用正则表达式", "Use regular expression")}
          onClick={() => setRegex(!regex)}>.*</button>
        <button type="button" className={"icon-button find-option" + (caseSensitive ? " selected" : "")} aria-pressed={caseSensitive}
          data-chrome title={t("区分大小写", "Match case")} aria-label={t("区分大小写", "Match case")}
          onClick={() => setCaseSensitive(!caseSensitive)}>Aa</button>
        <button type="button" className={"icon-button find-option" + (wholeWord ? " selected" : "")} aria-pressed={wholeWord}
          data-chrome title={t("全词匹配", "Match whole word")} aria-label={t("全词匹配", "Match whole word")}
          onClick={() => setWholeWord(!wholeWord)}>ab</button>
        <button type="button" className={"icon-button find-option" + (scope ? " selected" : "")} aria-pressed={scope !== null}
          data-chrome disabled={!canScope} title={t("在选区内查找", "Find in selection")} aria-label={t("在选区内查找", "Find in selection")}
          onClick={toggleScope}><TextSelect /></button>
        <button type="button" className="icon-button" title={t("上一处", "Previous match")} aria-label={t("上一处", "Previous match")} disabled={!query} onClick={() => jump(true)}><ChevronUp /></button>
        <button type="button" className="icon-button" title={t("下一处", "Next match")} aria-label={t("下一处", "Next match")} disabled={!query} onClick={() => jump(false)}><ChevronDown /></button>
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
            runReplace(false);
          }} />
        <button type="button" disabled={view.state.readOnly || !query || invalid || timedOut} onClick={() => runReplace(false)}>{t("替换", "Replace")}</button>
        <button type="button" disabled={view.state.readOnly || !query || invalid || timedOut || truncated} onClick={() => runReplace(true)}>{t("全部替换", "Replace all")}</button>
      </div>}
    </section>
  );
}
