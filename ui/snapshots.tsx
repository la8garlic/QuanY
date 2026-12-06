
import { Plus, X } from "lucide-react";
import { useDeferredValue, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { errorText, locale, t } from "./i18n";
import { ipc, type DocId, type Revision } from "./ipc";
import type { ActiveBody } from "./tabs";

type DiffLine = { kind: "add" | "remove" | "same"; text: string; line: number };
const maxRows = 500;

function preview(previous: string, current: string) {
  const before = previous.split("\n"), after = current.split("\n");
  let start = 0, oldEnd = before.length, newEnd = after.length;
  while (start < oldEnd && start < newEnd && before[start] === after[start]) start++;
  while (oldEnd > start && newEnd > start && before[oldEnd - 1] === after[newEnd - 1]) { oldEnd--; newEnd--; }
  if (start === oldEnd && start === newEnd) return { rows: [], truncated: false };
  const old = before.slice(start, Math.min(oldEnd, start + maxRows / 2));
  const next = after.slice(start, Math.min(newEnd, start + maxRows / 2));
  const stride = next.length + 1;
  const lcs = new Uint16Array((old.length + 1) * stride);
  for (let y = old.length - 1; y >= 0; y--) {
    for (let x = next.length - 1; x >= 0; x--) {
      lcs[y * stride + x] = old[y] === next[x]
        ? 1 + lcs[(y + 1) * stride + x + 1]!
        : Math.max(lcs[(y + 1) * stride + x]!, lcs[y * stride + x + 1]!);
    }
  }
  const rows: DiffLine[] = [];
  let i = 0, j = 0;
  while (i < old.length || j < next.length) {
    if (i < old.length && j < next.length && old[i] === next[j]) {
      rows.push({ kind: "same", text: next[j]!, line: start + j + 1 });
      i++; j++;
    } else if (i < old.length && (j === next.length || lcs[(i + 1) * stride + j]! >= lcs[i * stride + j + 1]!)) {
      rows.push({ kind: "remove", text: old[i]!, line: start + i + 1 });
      i++;
    } else {
      rows.push({ kind: "add", text: next[j]!, line: start + j + 1 });
      j++;
    }
  }
  return { rows, truncated: start + old.length < oldEnd || start + next.length < newEnd };
}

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

  const diff = useMemo(() => snapshot === null || current === null ? null : preview(snapshot, current.toString()), [snapshot, current]);
  const date = useMemo(() => new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }), [locale]);

  function checkpoint() {
    setWriting(true);
    void mark().then(() => ipc.revisions(docId)).then(setList)
      .catch(error => setError(errorText(error))).finally(() => setWriting(false));
  }

  return (
    <section className="snapshots" aria-label={t("版本快照", "Snapshots")}>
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
