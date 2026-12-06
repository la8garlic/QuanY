
import { Plus, X } from "lucide-react";
import { useDeferredValue, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { lineDiff } from "./diff";
import { errorText, locale, t } from "./i18n";
import { ipc, type DocId, type Revision } from "./ipc";
import type { ActiveBody } from "./tabs";

export function Snapshots({ docId, body, readOnly, mark, restore, close }: {
  docId: DocId;
  body: ActiveBody;
  readOnly: boolean;
  mark(): Promise<void>;
  restore(body: string): void;
  close(): void;
}) {
  const [list, setList] = useState<Revision[] | null>(null);
  const [selected, select] = useState<number | null>(null);
  const [snapshot, setSnapshot] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [writing, setWriting] = useState(false);
  const current = useDeferredValue(useSyncExternalStore(body.subscribeBody, body.getBody));

  useEffect(() => {
    let live = true;
    void ipc.revisions(docId).then(entries => { if (live) setList(entries); })
      .catch(error => { if (live) setError(errorText(error)); });
    return () => { live = false; };
  }, [docId]);

  useEffect(() => {
    if (selected === null) return;
    let live = true;
    void ipc.readRevision(docId, selected).then(text => { if (live) setSnapshot(text); })
      .catch(error => { if (live) setError(errorText(error)); });
    return () => { live = false; };
  }, [docId, selected]);

  const diff = useMemo(() => snapshot === null || current === null ? null : lineDiff(snapshot, current.toString()), [snapshot, current]);
  const date = useMemo(() => new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }), [locale]);

  function checkpoint() {
    setWriting(true);
    void mark().then(() => ipc.revisions(docId)).then(setList)
      .catch(error => setError(errorText(error))).finally(() => setWriting(false));
  }

  return (
    <section className="snapshots" aria-label={t("版本快照", "Snapshots")} data-chrome>
      <header><strong>{t("版本快照", "Snapshots")}</strong>
        <button className="icon-button" type="button" aria-label={t("关闭", "Close")} onClick={close}><X /></button>
      </header>
      <div className="snapshot-body">
        {list?.length ? <div className="snapshot-list">
          {list.map(item => <button key={item.seq} type="button" aria-pressed={item.seq === selected}
            onClick={() => { if (item.seq !== selected) { setSnapshot(null); select(item.seq); } }}>
            {date.format(item.created * 1000)}
          </button>)}
        </div> : <p className="overlay-empty">{list ? t("还没有版本快照", "No snapshots yet") : t("正在读取快照…", "Loading snapshots…")}</p>}
        {selected !== null && diff === null && !error && <p className="overlay-empty">{t("正在读取正文…", "Loading snapshot text…")}</p>}
        {diff && (diff.rows.length ? <>
          <div className="diff-legend"><span>{t("所选快照 → 当前稿件", "Selected snapshot → current draft")}</span></div>
          <div className="snapshot-diff">
            {diff.rows.map((row, index) => <div className={"diff-" + row.kind} key={index}>
              <span>{row.kind === "add" ? "+" : row.kind === "remove" ? "−" : " "}</span><span>{row.line}</span><code>{row.text}</code>
            </div>)}
          </div>
          {diff.truncated && <p className="overlay-empty">{t("仅预览最前面的差异，恢复时使用完整快照。", "Preview is limited. Restore uses the complete snapshot.")}</p>}
        </> : <p className="overlay-empty">{t("正文与快照一致", "The text matches this snapshot")}</p>)}
        {error && <p className="overlay-error" role="alert">{error}</p>}
      </div>
      <footer className="snapshot-actions">
        <button type="button" className="panel-button" disabled={writing} onClick={checkpoint}><Plus />{t("保存当前快照", "Save snapshot")}</button>
        {snapshot !== null && <button type="button" className="panel-button accent" disabled={readOnly}
          title={readOnly ? t("请先退出只读阅读", "Resume editing to restore") : undefined}
          onClick={() => { restore(snapshot); close(); }}>{t("恢复此版本", "Restore this version")}</button>}
      </footer>
    </section>
  );
}
