/**
 * The status bar and its word-count popover.
 *
 * The bottom strip is the only surface that changes on every keystroke, so it subscribes to the
 * statistics slice of the pool by itself instead of re-rendering the shell. The popover is here
 * too: it is opened from that strip and shares its metric, and splitting them would mean passing
 * the same five props through `App` for no gain.
 */
import { AlignVerticalJustifyCenter, BookOpen, Columns2, LockKeyhole, PencilLine, X } from "lucide-react";
import { Fragment, memo, useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { DocumentExtension } from "../formats";
import { encodingName, locale, t } from "../i18n";
import { ExternalStatus } from "../external-status";
import type { DocId, TabId } from "../ipc";
import type { MarkdownEditMode, StatusMetric } from "../preferences";
import { detailedStats, type DetailedStats } from "../statistics";
import type { TabPool } from "../tabs";
import type { TabSession } from "../editor/session";

/* ------------------------------------------------------------ daily progress */

/**
 * Words written today, kept in memory and mirrored into `localStorage` under the local date.
 *
 * The counter is a pure frontend convenience: it is never stored in the library, so no command,
 * no schema and no database write is involved. Writes are coalesced, and a record from an earlier
 * day is discarded the first time it is read, which is what makes the number reset at midnight.
 */
const DAILY_KEY = "quany.daily-words";
/** How long a burst of typing may run before the record is written once. */
const DAILY_WRITE_MS = 900;

interface DailyRecord { date: string; words: number }

function todayStamp(): string {
  const now = new Date();
  return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, "0")}-${String(now.getDate()).padStart(2, "0")}`;
}

function readDaily(): DailyRecord {
  const today = todayStamp();
  try {
    const raw = window.localStorage.getItem(DAILY_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as { date?: unknown; words?: unknown };
      if (parsed.date === today && typeof parsed.words === "number" && Number.isFinite(parsed.words)) {
        return { date: today, words: Math.max(0, Math.round(parsed.words)) };
      }
    }
  } catch {
    // Private mode, or a record this build cannot read: start the day from zero.
  }
  return { date: today, words: 0 };
}

let daily = readDaily();
let storedBase = daily;
let pendingDelta = 0;
let dailyWriteDirty = false;
let dailyWriteTimer: number | undefined;
let externalDeltaSource = false;
const dailyListeners = new Set<() => void>();
const MAX_INFERRED_DELTA = 200;

function flushDaily() {
  window.clearTimeout(dailyWriteTimer);
  dailyWriteTimer = undefined;
  if (!pendingDelta && !dailyWriteDirty) return;
  const today = todayStamp();
  const stored = readDaily();
  storedBase = stored;
  const base = stored.date === today ? stored.words : 0;
  const words = Math.max(0, base + pendingDelta);
  daily = { date: today, words };
  pendingDelta = 0;
  dailyWriteDirty = false;
  storedBase = daily;
  try {
    window.localStorage.setItem(DAILY_KEY, JSON.stringify(daily));
  } catch {
    /* private mode */
  }
}

function persistDailySoon() {
  window.clearTimeout(dailyWriteTimer);
  dailyWriteTimer = window.setTimeout(flushDaily, DAILY_WRITE_MS);
}

if (typeof window !== "undefined") {
  window.addEventListener("storage", event => {
    if (event.key !== DAILY_KEY && event.key !== null) return;
    const stored = readDaily();
    storedBase = stored;
    const localPending = daily.date === stored.date ? pendingDelta : 0;
    daily = { date: stored.date, words: Math.max(0, stored.words + localPending) };
    for (const listener of dailyListeners) listener();
  });
  window.addEventListener("pagehide", flushDaily);
}

/** The words written today; a stale record is dropped the moment the date changes. */
function dailyWords(): number {
  const today = todayStamp();
  if (daily.date !== today) {
    storedBase = readDaily();
    daily = { date: today, words: storedBase.date === today ? storedBase.words : 0 };
    pendingDelta = 0;
    dailyWriteDirty = false;
  }
  return daily.words;
}

/** Record a net change of this session's own typing, merging with any newer `localStorage` state. */
function recordDailyWords(delta: number) {
  if (!delta || !Number.isFinite(delta)) return;
  const rounded = Math.round(delta);
  if (!rounded) return;
  const today = todayStamp();
  if (daily.date !== today) {
    pendingDelta = 0;
    storedBase = readDaily();
  }
  const base = storedBase.date === today ? storedBase.words : 0;
  pendingDelta += rounded;
  const words = Math.max(0, base + pendingDelta);
  if (words === 0) pendingDelta = -base;
  daily = { date: today, words };
  dailyWriteDirty = true;
  for (const listener of dailyListeners) listener();
  persistDailySoon();
}

/**
 * Record a writing-word delta directly from local editor edits.
 *
 * Once called by the editor pump, inferred `stats` diffing in `WordCount` is disabled so disk
 * reloads, agent patches, snapshot restores and cloned-window sync never inflate daily progress.
 */
export function recordDailyDelta(delta: number) {
  externalDeltaSource = true;
  recordDailyWords(delta);
}

function subscribeDaily(listener: () => void) {
  dailyListeners.add(listener);
  return () => { dailyListeners.delete(listener); };
}

function useDailyWords() {
  return useSyncExternalStore(subscribeDaily, dailyWords);
}

/** 0–100, never past a full bar, and only meaningful once a goal exists. */
function goalPercent(words: number, goal: number) {
  return goal > 0 ? Math.min(100, Math.round((words / goal) * 100)) : 0;
}

/** The live figure in the strip: words or non-space characters, depending on the preference. */
function WordCount({ editor, metric, goal, open, toggle }: {
  editor: TabPool; metric: StatusMetric; goal: number; open: boolean; toggle(): void;
}) {
  const stats = useSyncExternalStore(editor.subscribeStats, editor.getStats);
  const today = useDailyWords();
  /**
   * The figure the previous render saw, with the document it came from. Only a change *within*
   * one document is writing; switching tabs, loading a document or opening a window must never
   * be mistaken for a thousand new words.
   */
  const seen = useRef<{ docId: DocId | null; count: number } | null>(null);
  useEffect(() => {
    if (!stats) return;
    const docId = editor.activeDocId;
    const previous = seen.current;
    seen.current = { docId, count: stats.词数 };
    if (externalDeltaSource || !previous || previous.docId !== docId) return;
    const delta = stats.词数 - previous.count;
    if (Math.abs(delta) <= MAX_INFERRED_DELTA) recordDailyWords(delta);
  }, [editor, stats]);
  if (!stats) return null;
  const words = metric === "words";
  const selected = words ? stats.选区词数 : stats.选区;
  const total = words ? stats.词数 : stats.字数;
  const percent = goalPercent(today, goal);
  return <>
    <button type="button" className="word-count" aria-expanded={open} aria-haspopup="dialog"
      aria-label={t("字数统计", "Word count")} onClick={toggle}>
      {selected > 0 ? selected.toLocaleString(locale) + " / " : ""}{total.toLocaleString(locale)}
      {words ? t(" 字", " words") : t(" 字符", " chars")}
    </button>
    {goal > 0 && <span className="goal-chip" title={t("今日写作目标进度", "Today's progress toward your daily goal")}>
      · {t("今日", "today")} {percent}%
    </span>}
  </>;
}

/** The full breakdown, computed only while the popover is open. */
export function StatsPopup({ editor, metric, chooseMetric, goal, setGoal, close }: {
  editor: TabPool; metric: StatusMetric; chooseMetric(next: StatusMetric): void;
  goal: number; setGoal(next: number): void; close(): void;
}) {
  const stats = useSyncExternalStore(editor.subscribeStats, editor.getStats);
  const today = useDailyWords();
  const [draft, setDraft] = useState(String(goal));
  useEffect(() => { setDraft(String(goal)); }, [goal]);
  /** Commit on blur or Enter: a number between 0 and 500 000, exactly like the host's guard. */
  const commitGoal = () => {
    const parsed = Number(draft.trim());
    if (!Number.isFinite(parsed)) { setDraft(String(goal)); return; }
    const next = Math.max(0, Math.min(500_000, Math.round(parsed)));
    setDraft(String(next));
    if (next !== goal) setGoal(next);
  };
  const percent = goalPercent(today, goal);
  // The breakdown walks the whole document, so it is computed when the popover opens and then
  // refreshed on a short delay — never on the typing path.
  const [detail, setDetail] = useState(() => {
    const state = editor.active?.editorState ?? null;
    return state ? detailedStats(state) : null;
  });
  const seen = useRef(stats);
  useEffect(() => {
    if (seen.current === stats) return;
    seen.current = stats;
    const state = editor.active?.editorState ?? null;
    if (!state) return;
    const timer = window.setTimeout(() => setDetail(detailedStats(state)), 300);
    return () => clearTimeout(timer);
  }, [editor, stats]);

  const rows: [string, (entry: DetailedStats) => number][] = [
    [t("写作字数", "Writing words"), entry => entry.words],
    [t("中文 / CJK", "Chinese / CJK"), entry => entry.cjk],
    [t("英文 / 数字词", "Latin / digit words"), entry => entry.latinWords],
    [t("字符（不含空白）", "Characters (no spaces)"), entry => entry.charsNoSpace],
    [t("字符（含空白）", "Characters (with spaces)"), entry => entry.charsWithSpace],
    [t("行数", "Lines"), entry => entry.lines],
    [t("段落", "Paragraphs"), entry => entry.paragraphs],
  ];
  const number = (value: number) => value.toLocaleString(locale);

  return (
    <div className="popup stats-popup" role="dialog" aria-label={t("字数统计", "Word count")}>
      {!detail ? <p className="stats-empty">{t("暂无内容", "Nothing to count")}</p> : <>
        <div className={"stats-grid" + (detail.selection ? " has-selection" : "")}>
          <span className="stats-head" />
          {detail.selection && <span className="stats-head selection">{t("选区", "Selection")}</span>}
          <span className="stats-head">{t("全文", "Document")}</span>
          {rows.map(([label, read]) => <Fragment key={label}>
            <span className="stats-label">{label}</span>
            {detail.selection && <span className="stats-value selection">{number(read(detail.selection))}</span>}
            <span className="stats-value">{number(read(detail.document))}</span>
          </Fragment>)}
        </div>
        <p className="stats-note">
          {t("预计阅读", "About")} {detail.document.readingMinutes} {t("分钟", "min read")}
          {detail.selection ? ` · ${t("选区约", "selection about")} ${detail.selection.readingMinutes} ${t("分钟", "min")}` : ""}
        </p>
      </>}
      {/* One quiet row: the goal is opt-in, so it never takes more space than a single line. */}
      <div className="goal-row" role="group" aria-label={t("今日写作目标", "Daily writing goal")}>
        <span className="goal-label">{t("今日写作目标", "Daily writing goal")}</span>
        <input className="goal-input" type="number" inputMode="numeric" min={0} max={500000} step={100}
          value={draft} aria-label={t("今日写作目标（字）", "Daily word goal")}
          onChange={event => setDraft(event.target.value)}
          onBlur={commitGoal}
          onKeyDown={event => {
            if (event.key !== "Enter") return;
            event.preventDefault();
            commitGoal();
          }} />
        {[0, 1000, 2000, 5000].map(preset => (
          <button type="button" key={preset} aria-pressed={goal === preset}
            onClick={() => { setDraft(String(preset)); if (preset !== goal) setGoal(preset); }}>
            {preset === 0 ? t("关闭", "Off") : preset.toLocaleString(locale)}
          </button>
        ))}
      </div>
      {goal > 0 && <>
        <div className="goal-progress" role="progressbar" aria-valuemin={0} aria-valuemax={goal}
          aria-valuenow={Math.min(today, goal)} aria-label={t("今日进度", "Today's progress")}>
          <span style={{ width: percent + "%" }} />
        </div>
        <p className="goal-note">{today.toLocaleString(locale)} / {goal.toLocaleString(locale)} · {percent}%</p>
      </>}
      <div className="stats-footer" role="group" aria-label={t("状态栏显示口径", "Status bar metric")}>
        <span>{t("状态栏显示", "Status bar shows")}</span>
        <button type="button" aria-pressed={metric === "words"} onClick={() => chooseMetric("words")}>{t("写作字数", "Words")}</button>
        <button type="button" aria-pressed={metric === "characters"} onClick={() => chooseMetric("characters")}>{t("非空字符", "Characters")}</button>
        <button type="button" className="stats-close" aria-label={t("关闭", "Close")} onClick={close}><X /></button>
      </div>
    </div>
  );
}

export interface StatusBarProps {
  editor: TabPool;
  /** The visible viewport, or `null` while it is still loading. */
  active: TabSession | null;
  metric: StatusMetric;
  /** Today's writing goal in words; `0` means no goal and no extra chrome at all. */
  goal: number;
  activeFormat: DocumentExtension;
  markdownActive: boolean;
  /** Live preview (Typora) or source beside a live preview. */
  mdEditMode: MarkdownEditMode;
  reading: boolean;
  /** Whether the typewriter keeps the caret near the middle of the page. */
  typewriter: boolean;
  dirty: boolean;
  /** How many viewports show the same document, across every window. */
  syncCount: number;
  pathLabel: string;
  /** The current binding, so the reading-view tooltip names the key that really works. */
  toggleReadingHint: string;
  statsOpen: boolean;
  onToggleReading(): void;
  onToggleMdMode(): void;
  onToggleTypewriter(): void;
  onResumeEditing(tabId: TabId): void;
  onConvert(docId: DocId): void;
  onToggleDraftFormat(docId: DocId): void;
  onToggleStats(): void;
}

/** Compact display label: show `parent / filename` while keeping the full disk path in the tooltip. */
function compactPath(path: string): { dir: string; file: string } | null {
  const normalized = path.replaceAll("\\", "/");
  const slash = normalized.lastIndexOf("/");
  if (slash < 0) return null;
  const file = normalized.slice(slash + 1);
  if (!file) return null;
  const rest = normalized.slice(0, slash);
  const parentSlash = rest.lastIndexOf("/");
  const parent = parentSlash >= 0 ? rest.slice(parentSlash + 1) : rest;
  return { dir: parent && !parent.endsWith(":") ? parent + " / " : "", file };
}

export const StatusBar = memo(function StatusBar(props: StatusBarProps) {
  const { editor, active, metric, activeFormat, markdownActive, reading, dirty, syncCount, pathLabel } = props;
  const showEncoding = active !== null && active.summary.encoding !== "utf-8";
  // Typewriter centring is a writing aid, so it only earns a slot while writing: the reading view
  // has no caret to centre and no document needs the chip before one is open.
  const showTypewriter = !reading && active !== null;
  const compact = pathLabel ? compactPath(pathLabel) : null;
  return (
    <footer className="statusbar" data-chrome>
      <div className="status-left">
        {active && <i className={"status-dot" + (active.summary.is_draft ? " draft" : dirty ? " dirty" : "")} />}
        {pathLabel && <span className="status-path" title={pathLabel}>
          {compact ? <>{compact.dir && <span className="status-dir">{compact.dir}</span>}{compact.file}</> : pathLabel}
        </span>}
        {active?.summary.is_draft && <button type="button" className={"status-chip draft-format format-" + activeFormat}
          aria-pressed={markdownActive} title={t("切换草稿 TXT / Markdown 模式", "Toggle draft TXT / Markdown mode")}
          onClick={() => editor.toggleDraftFormat(active.docId)}>{activeFormat.toUpperCase()}</button>}
        {markdownActive && <button type="button" className={"status-chip md-kind" + (props.mdEditMode === "split" ? " split" : "")}
          aria-pressed={props.mdEditMode === "split"}
          title={t("切换 Markdown 编辑方式：所见即所得 / 左右对照", "Switch Markdown editing: live preview / split view")}
          onClick={props.onToggleMdMode}><Columns2 />
          {props.mdEditMode === "split" ? t("左右对照", "Split") : t("所见即所得", "Live")}</button>}
        {markdownActive && <button type="button" className={"status-chip md-mode" + (reading ? " on" : "")}
          title={t(`切换阅读视图与源码编辑（${props.toggleReadingHint}）`, `Toggle the reading view and source editing (${props.toggleReadingHint})`)}
          onClick={props.onToggleReading}>{reading ? <PencilLine /> : <BookOpen />}
          {reading ? t("编辑源码", "Edit source") : t("阅读视图", "Reading view")}</button>}
        {showTypewriter && <button type="button" className={"status-chip typewriter" + (props.typewriter ? " on" : "")}
          aria-pressed={props.typewriter}
          title={t("切换打字机居中滚动（滚轮翻看自由）", "Toggle typewriter centring (the wheel still scrolls freely)")}
          onClick={props.onToggleTypewriter}><AlignVerticalJustifyCenter />{t("打字机", "Typewriter")}</button>}
        {active?.readOnly && <button type="button" className="status-chip locked" title={t("点击恢复编辑", "Click to resume editing")}
          onClick={() => props.onResumeEditing(active.tabId)}><LockKeyhole />{t("只读阅读", "Read only")}</button>}
        {syncCount > 1 && <span className="sync-chip">· {syncCount}{t(" 视口同步", " views synced")}</span>}
        {showEncoding && <button type="button" className="status-chip encoding" title={t("转换为 UTF-8", "Convert to UTF-8")}
          onClick={() => props.onConvert(active!.docId)}>{encodingName(active!.summary.encoding)}</button>}
      </div>
      <ExternalStatus />
      <WordCount editor={editor} metric={metric} goal={props.goal} open={props.statsOpen} toggle={props.onToggleStats} />
    </footer>
  );
});
