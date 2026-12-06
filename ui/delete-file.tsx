
import { X } from "lucide-react";
import { useState } from "react";
import { errorText, t } from "./i18n";
import type { DocId } from "./ipc";
import { Overlay } from "./overlay";

/** `id` is `null` for a path that is not an open document, such as an empty workspace folder. */
export interface DeleteFileTarget { id: DocId | null; path: string }

export function DeleteFile({ target, confirm, close }: {
  target: DeleteFileTarget;
  confirm(): Promise<void>;
  close(): void;
}) {
  const [checked, setChecked] = useState(false);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const title = t("永久删除文件", "Permanently delete file");
  const cancel = () => { if (!busy) close(); };

  return (
    <Overlay label={title} variant="danger" close={cancel}>
      <form className="delete-file" onSubmit={event => {
        event.preventDefault();
        if (!checked) { setChecked(true); return; }
        if (text !== "DELETE" || busy) return;
        setBusy(true);
        setError("");
        void confirm().then(close).catch(error => setError(errorText(error))).finally(() => setBusy(false));
      }}>
        <header><h2>{title}</h2>
          <button className="icon-button" type="button" aria-label={t("关闭", "Close")} onClick={cancel} disabled={busy}><X /></button>
        </header>
        <div className="delete-file-body">
          <p>{t("请核对路径，删除后该文件、恢复稿和版本快照都无法找回。", "Verify the path. This permanently removes the file, recovery text, and snapshots.")}</p>
          <code>{target.path}</code>
          {checked && <label>{t("输入 DELETE 确认", "Type DELETE to confirm")}
            <input value={text} onChange={event => setText(event.target.value)} autoFocus autoComplete="off" spellCheck={false} disabled={busy} />
          </label>}
          {error && <p className="overlay-error" role="alert">{error}</p>}
        </div>
        <footer>
          <button className="panel-button" type="button" onClick={cancel} disabled={busy}>{t("取消", "Cancel")}</button>
          <button className={"panel-button " + (checked ? "danger-button" : "accent")} disabled={busy || (checked && text !== "DELETE")}>
            {checked ? title : t("继续删除", "Continue")}
          </button>
        </footer>
      </form>
    </Overlay>
  );
}
