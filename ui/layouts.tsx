import { Plus, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { errorText, locale, t } from "./i18n";
import { ipc, type LayoutSnapshotSummary } from "./ipc";

/**
 * Window layout snapshots. Named snapshots are saved by hand; `auto` ones are written by the
 * close-burst guard so a burst of closes never costs the arrangement that came before it.
 */
export function Layouts({ close }: { close(): void }) {
  const [list, setList] = useState<LayoutSnapshotSummary[] | null>(null);
  const [name, setName] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const live = useRef(true);
  const date = useMemo(() => new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }), [locale]);

  const reload = useCallback(() => {
    void ipc.listLayoutSnapshots().then(entries => { if (live.current) setList(entries); })
      .catch(failure => { if (live.current) setError(errorText(failure)); });
  }, []);

  useEffect(() => {
    live.current = true;
    reload();
    return () => { live.current = false; };
  }, [reload]);

  function attempt(action: () => Promise<unknown>, after: () => void) {
    setBusy(true);
    setError("");
    void action().then(() => { if (live.current) after(); })
      .catch(failure => { if (live.current) setError(errorText(failure)); })
      .finally(() => { if (live.current) setBusy(false); });
  }

  const label = (entry: LayoutSnapshotSummary) => entry.kind === "auto"
    ? t("自动防误关", "Automatic safety net")
    : entry.name;
  const stamp = (entry: LayoutSnapshotSummary) => entry.created > 0 ? date.format(entry.created * 1000) : "";

  return (
    <section className="layouts" aria-label={t("窗口布局快照", "Window layout snapshots")} data-chrome>
      <header><strong>{t("窗口布局快照", "Window layout snapshots")}</strong>
        <button className="icon-button" type="button" aria-label={t("关闭", "Close")} onClick={close}><X /></button>
      </header>
      <div className="layout-list">
        {list?.length ? list.map(entry => <div className="layout-row" key={entry.id}>
          <button type="button" className="layout-restore" disabled={busy} title={t("恢复这个布局", "Restore this layout")}
            onClick={() => attempt(() => ipc.restoreLayoutSnapshot(entry.id), close)}>
            <span className="layout-name">{label(entry)}</span>
            <span className="layout-meta">
              {entry.windows}{t(" 个窗口", entry.windows === 1 ? " window" : " windows")}{stamp(entry) ? " · " + stamp(entry) : ""}
            </span>
          </button>
          {entry.kind !== "auto" && <button type="button" className="icon-button" disabled={busy}
            aria-label={t("删除快照", "Delete snapshot")} title={t("删除这个命名快照", "Delete this named snapshot")}
            onClick={() => attempt(() => ipc.deleteLayoutSnapshot(entry.id), reload)}><Trash2 /></button>}
        </div>) : <p className="overlay-empty">{list
          ? t("还没有布局快照", "No layout snapshots yet")
          : t("正在读取快照…", "Loading snapshots…")}</p>}
      </div>
      {error && <p className="overlay-error" role="alert">{error}</p>}
      <footer className="layout-actions">
        <input className="layout-input" value={name} maxLength={60} autoFocus
          placeholder={t("布局名称", "Layout name")}
          aria-label={t("布局名称", "Layout name")}
          onChange={event => setName(event.target.value)}
          onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing && name.trim()) save(); }} />
        <button type="button" className="panel-button accent" disabled={busy || !name.trim()}
          onClick={save}><Plus />{t("保存当前布局", "Save current layout")}</button>
      </footer>
    </section>
  );

  function save() {
    const chosen = name.trim();
    if (!chosen) return;
    attempt(() => ipc.saveLayoutSnapshot(chosen), () => { setName(""); reload(); });
  }
}
