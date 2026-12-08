
import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { errorText, t } from "../i18n";
import type { ApplyDefaultAppResult, DefaultAppStatus, ExtensionDefaultStatus } from "../ipc";
import { Overlay } from "../overlay";

export interface DefaultAppDialogProps {
  status: DefaultAppStatus | null;
  loading?: boolean;
  suppressHint: boolean;
  onRefresh(): Promise<void>;
  onSetSuppressHint(suppress: boolean): Promise<void>;
  onApply(txt: boolean, md: boolean): Promise<ApplyDefaultAppResult>;
  close(): void;
}

/** The badge states what Windows does today, so a tick never has to be read as a promise. */
function stateBadge(entry: ExtensionDefaultStatus | null) {
  // One object per state: the text is the label *and* the tooltip, since the badge is elided.
  const badge = !entry
    ? { text: t("正在检测…", "Checking…"), tone: "is-none" }
    : entry.is_quany
      ? { text: t("已是默认", "Already default"), tone: "is-quany" }
      : entry.current_app
        ? { text: t("当前：", "Current: ") + entry.current_app, tone: "is-other" }
        : { text: t("未设置", "Not set"), tone: "is-none" };
  return <span className={`default-app-badge ${badge.tone}`} title={badge.text}>{badge.text}</span>;
}

/** What was sent, kept with the answer: "done" only means something for *those* extensions. */
interface Submission {
  txt: boolean;
  md: boolean;
  result: ApplyDefaultAppResult;
}

function doneNote({ txt, md }: Submission) {
  if (txt && md) return t("已完成：现在 .txt 与 .md 都由泉涌打开。", "Done: QuanY now opens both .txt and .md.");
  if (txt) return t("已完成：现在 .txt 由泉涌打开。", "Done: QuanY now opens .txt.");
  return t("已完成：现在 .md 由泉涌打开。", "Done: QuanY now opens .md.");
}

export function DefaultAppDialog(props: DefaultAppDialogProps) {
  const { status, loading = false, suppressHint, onRefresh, onSetSuppressHint, onApply, close } = props;
  // The parent mounts this dialog per open, so the ticks start from the status read at that moment
  // instead of being rewritten under the user while the registry is still being probed.
  const [txt, setTxt] = useState(() => !(status?.txt.is_quany ?? false));
  const [md, setMd] = useState(() => !(status?.md.is_quany ?? false));
  /** A manual tick wins from then on: a late read must never undo what the user chose. */
  const touched = useRef(false);
  /** The late-read sync below runs at most once per opening, not on every host update. */
  const synced = useRef(false);
  const [suppress, setSuppress] = useState(suppressHint);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [applied, setApplied] = useState<Submission | null>(null);
  const title = t("默认打开方式", "Default file associations");
  /**
   * The live read wins over the last answer: while the dialog is open the user may fix the binding
   * in Windows' own Settings page, and coming back must repaint the badges without reopening it.
   */
  const shown = status ?? applied?.result.status ?? null;
  /** Sent extensions Windows still does not open with QuanY — the only case that needs guidance. */
  const pending = applied !== null && (
    (applied.txt && !applied.result.status.txt.is_quany)
    || (applied.md && !applied.result.status.md.is_quany)
  );

  // A dialog opened straight from the title bar may have been handed `null` before the first read.
  useEffect(() => {
    if (status) return;
    void onRefresh().catch(failure => setError(errorText(failure)));
  }, [status]);

  // That first read can land after the dialog opened; until a tick is touched, the suggestions
  // follow it so exactly the extensions that are not ours arrive pre-selected.
  useEffect(() => {
    if (!status || touched.current || synced.current) return;
    synced.current = true;
    setTxt(!status.txt.is_quany);
    setMd(!status.md.is_quany);
  }, [status]);

  // Closing is the only place the hint preference is written on the way out; a failed write still
  // lets the dialog go, because the user never asked to keep it on screen.
  const dismiss = () => {
    if (busy) return;
    if (suppress === suppressHint) { close(); return; }
    setBusy(true);
    void onSetSuppressHint(suppress)
      .catch(failure => setError(errorText(failure)))
      .finally(close);
  };

  const apply = () => {
    if (busy || (!txt && !md)) return;
    setBusy(true);
    setError("");
    void onApply(txt, md)
      .then(async result => {
        setApplied({ txt, md, result });
        if (suppress !== suppressHint) await onSetSuppressHint(suppress);
      })
      .catch(failure => setError(errorText(failure)))
      .finally(() => setBusy(false));
  };

  const option = (extension: ".txt" | ".md", checked: boolean, toggle: (next: boolean) => void,
    entry: ExtensionDefaultStatus | null) => (
    <label className="default-app-option">
      <input type="checkbox" checked={checked} disabled={busy || loading}
        onChange={event => { touched.current = true; toggle(event.target.checked); }} />
      <span className="default-app-label">
        <strong>
          <span className="default-app-ext">{extension}</span>
          {extension === ".txt" ? t("纯文本文件", "Plain text files") : t("Markdown 文档", "Markdown documents")}
        </strong>
        <small>{extension === ".txt"
          ? t("双击 .txt 文件时的默认程序", "The program for .txt files")
          : t("双击 .md 文件时的默认程序", "The program for .md files")}</small>
      </span>
      {stateBadge(entry)}
    </label>
  );

  return (
    <Overlay label={title} variant="dialog" close={dismiss}>
      <form className="default-app-dialog"
        onKeyDown={event => { if (event.key === "Escape") event.stopPropagation(); }}
        onSubmit={event => { event.preventDefault(); apply(); }}>
        <header><h2>{title}</h2>
          <button className="icon-button" type="button" aria-label={t("关闭", "Close")} onClick={dismiss} disabled={busy}><X /></button>
        </header>
        <div className="default-app-body">
          <p>{t("泉涌可以成为 .txt 与 .md 的默认打开方式。只会为你勾选的项目注册 Windows 候选，未勾选的不会改动。",
            "QuanY can open .txt and .md by default. Only the extensions you tick are registered; the others stay untouched.")}</p>
          <div className="default-app-options">
            {option(".txt", txt, setTxt, shown?.txt ?? null)}
            {option(".md", md, setMd, shown?.md ?? null)}
          </div>
          {applied && pending && <p className="default-app-note">
            {t("已为你打开 Windows 默认应用，请在列表中选择「泉涌 QuanY」完成绑定；切回窗口后状态会自动刷新。",
              "Windows Default apps is open. Pick “QuanY” in the list; the status refreshes when you come back.")}
          </p>}
          {applied && !pending && <p className="default-app-note is-done">{doneNote(applied)}</p>}
          {error && <p className="overlay-error" role="alert">{error}</p>}
        </div>
        <footer>
          <label className="default-app-suppress">
            <input type="checkbox" checked={suppress} disabled={busy}
              onChange={event => setSuppress(event.target.checked)} />
            <span>{t("不再提示", "Don't remind me again")}</span>
            <small>{t("隐藏顶部栏的感叹号提醒；此处设置仍会保留。", "Hides the title-bar reminder; this setting stays available.")}</small>
          </label>
          <div className="default-app-actions">
            <button className="panel-button" type="button" onClick={dismiss} disabled={busy}>{t("关闭", "Close")}</button>
            <button className="panel-button accent" type="submit" disabled={busy || (!txt && !md)}>{t("确认", "Confirm")}</button>
          </div>
        </footer>
      </form>
    </Overlay>
  );
}
