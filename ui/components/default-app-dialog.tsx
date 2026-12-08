
import { X } from "lucide-react";
import { useEffect, useState } from "react";
import { errorText, t } from "../i18n";
import type { ApplyDefaultAppResult, DefaultAppStatus, ExtensionDefaultStatus } from "../ipc";
import { Overlay } from "../overlay";

export interface DefaultAppDialogProps {
  status: DefaultAppStatus | null;
  loading?: boolean;
  suppressHint: boolean;
  /** "topbar" 表示从顶部感叹号打开；"settings" 表示从设置界面打开 */
  source: "topbar" | "settings";
  onRefresh(): Promise<void>;
  onSetSuppressHint(suppress: boolean): Promise<void>;
  onApply(txt: boolean, md: boolean): Promise<ApplyDefaultAppResult>;
  close(): void;
}

/** The badge states what Windows does today, so a tick never has to be read as a promise. */
function stateBadge(entry: ExtensionDefaultStatus | null) {
  if (!entry) return <span className="default-app-badge is-none">{t("正在检测…", "Checking…")}</span>;
  if (entry.is_quany) return <span className="default-app-badge is-quany">{t("已是默认", "Already default")}</span>;
  if (entry.current_app) return <span className="default-app-badge is-other">{t("当前：", "Current: ") + entry.current_app}</span>;
  return <span className="default-app-badge is-none">{t("未设置", "Not set")}</span>;
}

export function DefaultAppDialog(props: DefaultAppDialogProps) {
  const { status, loading = false, suppressHint, onRefresh, onSetSuppressHint, onApply, close } = props;
  // The parent mounts this dialog per open, so the ticks start from the status read at that moment
  // instead of being rewritten under the user while the registry is still being probed.
  const [txt, setTxt] = useState(() => !(status?.txt.is_quany ?? false));
  const [md, setMd] = useState(() => !(status?.md.is_quany ?? false));
  const [suppress, setSuppress] = useState(suppressHint);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  /** What the host answered last: the dialog stays open and re-renders against this. */
  const [applied, setApplied] = useState<ApplyDefaultAppResult | null>(null);
  const title = t("默认打开方式", "Default file associations");
  /**
   * The live read wins over the last answer: while the dialog is open the user may fix the binding
   * in Windows' own Settings page, and coming back must repaint the badges without reopening it.
   */
  const shown = status ?? applied?.status ?? null;

  // A dialog opened straight from the title bar may have been handed `null` before the first read.
  useEffect(() => {
    if (status) return;
    void onRefresh().catch(failure => setError(errorText(failure)));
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
        setApplied(result);
        if (suppress !== suppressHint) await onSetSuppressHint(suppress);
      })
      .catch(failure => setError(errorText(failure)))
      .finally(() => setBusy(false));
  };

  const option = (extension: ".txt" | ".md", checked: boolean, toggle: (next: boolean) => void,
    entry: ExtensionDefaultStatus | null) => (
    <label className="default-app-option">
      <input type="checkbox" checked={checked} disabled={busy || loading}
        onChange={event => toggle(event.target.checked)} />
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
          {applied?.opened_windows_settings && <p className="default-app-note">
            {t("已为你打开 Windows 默认应用，请在列表中选择「泉涌 QuanY」完成绑定；切回窗口后状态会自动刷新。",
              "Windows Default apps is open. Pick “QuanY” in the list; the status refreshes when you come back.")}
          </p>}
          {applied && shown?.all_default && <p className="default-app-note is-done">
            {t("已完成：现在 .txt 与 .md 都由泉涌打开。", "Done: QuanY now opens both .txt and .md.")}
          </p>}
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
