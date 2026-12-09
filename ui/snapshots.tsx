
import { Pin, PinOff, Plus, X } from "lucide-react";
import { useCallback, useDeferredValue, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { inlineLineDiff, lineDiff, type DiffRow, type InlineSegment } from "./diff";
import { errorText, locale, t } from "./i18n";
import { ipc, type DocId, type Revision } from "./ipc";
import type { ActiveBody } from "./tabs";

/**
 * A body the panel should compare the current draft against, supplied by whoever opened it.
 *
 * The disk-conflict banner uses this so "compare" lands on the same read-only surface a snapshot
 * uses, without the panel having to know about external changes at all.
 */
export interface ExternalCompare {
  title: string;
  load: () => Promise<string>;
}

/** Pairs the removals and additions of one changed block so each line can highlight its own edit. */
function pairInline(rows: readonly DiffRow[]): (InlineSegment[] | null)[] {
  const paired: (InlineSegment[] | null)[] = rows.map(() => null);
  let index = 0;
  while (index < rows.length) {
    if (rows[index]!.kind !== "remove") { index++; continue; }
    const removeStart = index;
    while (index < rows.length && rows[index]!.kind === "remove") index++;
    const addStart = index;
    while (index < rows.length && rows[index]!.kind === "add") index++;
    const pairs = Math.min(addStart - removeStart, index - addStart);
    for (let offset = 0; offset < pairs; offset++) {
      const inline = inlineLineDiff(rows[removeStart + offset]!.text, rows[addStart + offset]!.text);
      paired[removeStart + offset] = inline.before;
      paired[addStart + offset] = inline.after;
    }
  }
  return paired;
}

/** A snapshot's origin, as a short badge: manual, AI, external pipe, or automatic. */
function sourceBadge(source: string) {
  if (source === "manual") return t("手动", "Manual");
  if (source === "auto") return t("自动", "Auto");
  if (source.startsWith("agent")) {
    const name = source.includes(":") ? source.slice(source.indexOf(":") + 1) : "";
    return name ? `AI · ${name}` : "AI";
  }
  if (source.startsWith("pipe:")) return t("外部管道", "Pipe");
  return source;
}

export function Snapshots({ docId, body, readOnly, mark, restore, close, externalCompare }: {
  docId: DocId;
  body: ActiveBody;
  readOnly: boolean;
  mark(label: string | null): Promise<void>;
  restore(body: string): void;
  close(): void;
  externalCompare?: ExternalCompare;
}) {
  const [list, setList] = useState<Revision[] | null>(null);
  const [selected, select] = useState<number | null>(null);
  const [snapshot, setSnapshot] = useState<string | null>(null);
  const [disk, setDisk] = useState<string | null>(null);
  const [label, setLabel] = useState("");
  const [error, setError] = useState("");
  const [writing, setWriting] = useState(false);
  const aliveRef = useRef(true);
  const diskReqRef = useRef(0);
  const current = useDeferredValue(useSyncExternalStore(body.subscribeBody, body.getBody));

  useEffect(() => {
    aliveRef.current = true;
    return () => { aliveRef.current = false; };
  }, []);

  useEffect(() => {
    let live = true;
    void ipc.revisions(docId).then(entries => { if (live) setList(entries); })
      .catch(error => { if (live) setError(errorText(error)); });
    return () => { live = false; };
  }, [docId]);

  /** Reads the disk body again; it is never written, only shown beside the draft. */
  const loadDisk = useCallback(() => {
    const req = ++diskReqRef.current;
    if (!externalCompare) return;
    setError("");
    void externalCompare.load().then(text => {
      if (aliveRef.current && req === diskReqRef.current) setDisk(text);
    }).catch(error => {
      if (aliveRef.current && req === diskReqRef.current) setError(errorText(error));
    });
  }, [externalCompare]);

  // The disk body is only read when the caller asked for a comparison.
  useEffect(() => {
    setDisk(null);
    loadDisk();
    return () => { diskReqRef.current++; };
  }, [loadDisk]);

  useEffect(() => {
    if (selected === null) return;
    let live = true;
    void ipc.readRevision(docId, selected).then(text => { if (live) setSnapshot(text); })
      .catch(error => { if (live) setError(errorText(error)); });
    return () => { live = false; };
  }, [docId, selected]);

  /** What the diff reads as "before": a chosen snapshot wins over the disk body. */
  const before = snapshot ?? disk;
  const diff = useMemo(() => before === null || current === null ? null : lineDiff(before, current.toString()), [before, current]);
  const inline = useMemo(() => diff ? pairInline(diff.rows) : [], [diff]);
  const date = useMemo(() => new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }), [locale]);

  function checkpoint() {
    setWriting(true);
    // An empty remark is the ordinary "just save it" path, so the host keeps its manual defaults.
    const remark = label.trim();
    void mark(remark ? remark : null).then(() => ipc.revisions(docId)).then(entries => {
      setList(entries);
      setLabel("");
    }).catch(error => setError(errorText(error))).finally(() => setWriting(false));
  }

  function togglePin(item: Revision) {
    void ipc.updateRevisionMeta(docId, item.seq, null, !item.pinned)
      .then(updated => setList(entries => entries?.map(entry => entry.seq === updated.seq ? updated : entry) ?? null))
      .catch(error => setError(errorText(error)));
  }

  return (
    <section className="snapshots" aria-label={t("版本快照", "Snapshots")} data-chrome>
      <header><strong>{t("版本快照", "Snapshots")}</strong>
        {externalCompare && <button type="button" className="panel-button snapshot-disk-toggle"
          title={t(`${externalCompare.title} → 当前稿件`, `${externalCompare.title} → current draft`)}
          onClick={() => { setError(""); select(null); setSnapshot(null); setDisk(null); loadDisk(); }}>
          {t("与磁盘文件对比", "Compare with disk")}
        </button>}
        <button className="icon-button" type="button" aria-label={t("关闭", "Close")} onClick={close}><X /></button>
      </header>
      <div className="snapshot-body">
        {list?.length ? <div className="snapshot-list">
          {list.map(item => <span key={item.seq} className="snapshot-chip">
            <button type="button" aria-pressed={item.seq === selected}
              onClick={() => {
                if (item.seq !== selected) {
                  diskReqRef.current++;
                  setError("");
                  setSnapshot(null);
                  setDisk(null);
                  select(item.seq);
                }
              }}>
              <span className="snapshot-time">{date.format(item.created * 1000)}</span>
              <span className="snapshot-source">{sourceBadge(item.source)}</span>
              {item.label && <span className="snapshot-label">{item.label}</span>}
            </button>
            <button type="button" className={"snapshot-pin" + (item.pinned ? " is-pinned" : "")}
              title={item.pinned ? t("取消置顶", "Unpin") : t("置顶，不再自动淘汰", "Pin (never trimmed)")}
              aria-label={item.pinned ? t("取消置顶", "Unpin") : t("置顶，不再自动淘汰", "Pin (never trimmed)")}
              aria-pressed={item.pinned} onClick={() => togglePin(item)}>
              {item.pinned ? <Pin /> : <PinOff />}
            </button>
          </span>)}
        </div> : <p className="overlay-empty">{list ? t("还没有版本快照", "No snapshots yet") : t("正在读取快照…", "Loading snapshots…")}</p>}
        {(selected !== null || Boolean(externalCompare)) && before === null && !error && <p className="overlay-empty">{t("正在读取正文…", "Loading snapshot text…")}</p>}
        {diff && (diff.rows.length ? <>
          <div className="diff-legend"><span>{snapshot !== null
            ? t("所选快照 → 当前稿件", "Selected snapshot → current draft")
            : t(`${externalCompare?.title ?? "磁盘文件"} → 当前稿件`, `${externalCompare?.title ?? "Disk file"} → current draft`)}</span></div>
          <div className="snapshot-diff">
            {diff.rows.map((row, index) => <div className={"diff-" + row.kind} key={index}>
              <span>{row.kind === "add" ? "+" : row.kind === "remove" ? "−" : " "}</span><span>{row.line}</span>
              <code>{inline[index]
                ? inline[index]!.map((segment, position) => segment.kind === "same"
                  ? segment.text
                  : segment.kind === "remove"
                    ? <del className="diff-inline-del" key={position}>{segment.text}</del>
                    : <ins className="diff-inline-add" key={position}>{segment.text}</ins>)
                : row.text}</code>
            </div>)}
          </div>
          {diff.truncated && <p className="overlay-empty">{t("仅预览最前面的差异，恢复时使用完整快照。", "Preview is limited. Restore uses the complete snapshot.")}</p>}
        </> : <p className="overlay-empty">{t("正文与快照一致", "The text matches this snapshot")}</p>)}
        {error && <p className="overlay-error" role="alert">{error}</p>}
      </div>
      <footer className="snapshot-actions">
        <input className="snapshot-remark" value={label} onChange={event => setLabel(event.target.value)}
          placeholder={t("备注名（可选）", "Name this snapshot (optional)")}
          aria-label={t("备注名（可选）", "Name this snapshot (optional)")}
          onKeyDown={event => { if (event.key === "Enter" && !writing) checkpoint(); }} />
        <button type="button" className="panel-button" disabled={writing} onClick={checkpoint}><Plus />{t("保存当前快照", "Save snapshot")}</button>
        {snapshot !== null && <button type="button" className="panel-button accent" disabled={readOnly}
          title={readOnly ? t("请先退出只读阅读", "Resume editing to restore") : undefined}
          onClick={() => { restore(snapshot); close(); }}>{t("恢复此版本", "Restore this version")}</button>}
      </footer>
    </section>
  );
}
