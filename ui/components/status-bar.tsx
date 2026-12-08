/**
 * The status bar and its word-count popover.
 *
 * The bottom strip is the only surface that changes on every keystroke, so it subscribes to the
 * statistics slice of the pool by itself instead of re-rendering the shell. The popover is here
 * too: it is opened from that strip and shares its metric, and splitting them would mean passing
 * the same five props through `App` for no gain.
 */
import { AlignVerticalJustifyCenter, BookOpen, Columns2, LockKeyhole, PencilLine, X } from "lucide-react";
import { Fragment, useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { DocumentExtension } from "../formats";
import { encodingName, locale, t } from "../i18n";
import { ExternalStatus } from "../external-status";
import type { DocId, TabId } from "../ipc";
import type { MarkdownEditMode, StatusMetric } from "../preferences";
import { detailedStats, type DetailedStats } from "../statistics";
import type { TabPool } from "../tabs";
import type { TabSession } from "../editor/session";

/** The live figure in the strip: words or non-space characters, depending on the preference. */
function WordCount({ editor, metric, open, toggle }: {
  editor: TabPool; metric: StatusMetric; open: boolean; toggle(): void;
}) {
  const stats = useSyncExternalStore(editor.subscribeStats, editor.getStats);
  if (!stats) return null;
  const words = metric === "words";
  const selected = words ? stats.选区词数 : stats.选区;
  const total = words ? stats.词数 : stats.字数;
  return <button type="button" className="word-count" aria-expanded={open} aria-haspopup="dialog"
    aria-label={t("字数统计", "Word count")} onClick={toggle}>
    {selected > 0 ? selected.toLocaleString(locale) + " / " : ""}{total.toLocaleString(locale)}
    {words ? t(" 字", " words") : t(" 字符", " chars")}
  </button>;
}

/** The full breakdown, computed only while the popover is open. */
export function StatsPopup({ editor, metric, chooseMetric, close }: {
  editor: TabPool; metric: StatusMetric; chooseMetric(next: StatusMetric): void; close(): void;
}) {
  const stats = useSyncExternalStore(editor.subscribeStats, editor.getStats);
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

export function StatusBar(props: StatusBarProps) {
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
      <WordCount editor={editor} metric={metric} open={props.statsOpen} toggle={props.onToggleStats} />
    </footer>
  );
}
