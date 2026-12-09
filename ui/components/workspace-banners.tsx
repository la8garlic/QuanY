/**
 * The banners and notes that sit over the workspace.
 *
 * Four unrelated surfaces share this corner of the window and each of them is a status message
 * with a couple of buttons: a disk conflict that needs a decision, a failed save that can be
 * retried, the one-off "converted" toast, the UTF-8 confirmation and the remote-review pill.
 * They are grouped here because they all read the same three things — the visible viewport, the
 * pool that can act on it and the window's error reporter.
 */
import { Diff, X } from "lucide-react";
import type { DocId, ExternalConflict, TabId } from "../ipc";
import { ipc } from "../ipc";
import { t } from "../i18n";
import type { TabPool, RemoteChangesSummary } from "../tabs";

/** An error shown in the save bar, tagged with the document that caused it. */
export interface Failure { message: string; docId: DocId | null }

/** The two callbacks every banner needs: report a failure, and the normal save path. */
export interface BannerActions {
  run(action: () => Promise<unknown>, docId?: DocId | null): void;
  save(docId: DocId, as?: boolean): void;
}

/**
 * One line of review text for the sync pill.
 *
 * The wording names the cause, because "3 changes" alone leaves the reader guessing whether a
 * sibling window, the file on disk or an agent touched their draft. A single off-screen change
 * says so outright, since otherwise nothing would explain why the screen did not move.
 */
function remoteChangeLabel(summary: RemoteChangesSummary) {
  const lines = summary.lines.map(line => "L" + line);
  const first = lines[0] ?? "";
  // Past three places the numbers stop being useful, so the pill keeps only the first two.
  const brief = lines.length > 3 ? `${lines.slice(0, 2).join(", ")} …` : lines.join(", ");
  if (summary.origin === "agent") {
    const agent = summary.source ? `AI (${summary.source})` : "AI";
    const places = summary.total === 1 ? "place" : "places";
    return t(`${agent} 修改 ${summary.total} 处 · ${brief}`,
      `${agent} edited ${summary.total} ${places} · ${brief}`);
  }
  if (summary.origin === "disk") {
    const places = summary.total === 1 ? "place" : "places";
    return t(`磁盘热重载 ${summary.total} 处 · ${brief}`,
      `Disk reload ${summary.total} ${places} · ${brief}`);
  }
  if (summary.total === 1) {
    return summary.offscreen > 0
      ? t(`视口外更新 · ${first}`, `Offscreen change · ${first}`)
      : t(`同步更新 1 处 · ${first}`, `Synced 1 change · ${first}`);
  }
  return t(`同步更新 ${summary.total} 处 · ${brief}`, `Synced ${summary.total} changes · ${brief}`);
}

/** "Save this file as UTF-8?" — offered before a lossy round trip, never done silently. */
export function ConvertCard({ docId, editor, run, close }: { docId: DocId; editor: TabPool } & BannerActions & { close(): void }) {
  return (
    <section className="confirm-card" data-chrome role="dialog" aria-label={t("转换为 UTF-8", "Convert to UTF-8")}>
      <span>{t("转换为 UTF-8 保存？", "Save this file as UTF-8?")}</span>
      <div><button type="button" onClick={close}>{t("取消", "Cancel")}</button>
        <button type="button" className="accent" onClick={() => {
          close();
          run(async () => {
            await editor.withLockedDoc(docId, async () => {
              await editor.saveDoc(docId, null, false);
              editor.updateMetadata(await ipc.toUtf8(docId));
            });
          }, docId);
        }}>{t("转换", "Convert")}</button></div>
    </section>
  );
}

/** The original file changed underneath an unsaved draft: load it, overwrite it, or save beside it. */
export function DiskConflictBanner({ conflict, editor, run, save, dismiss, compare }: {
  conflict: ExternalConflict;
  editor: TabPool;
  dismiss(): void;
  /** Open the diff panel on the disk body versus what this editor holds. */
  compare(): void;
} & Pick<BannerActions, "run" | "save">) {
  return (
    <div className="save-error disk-conflict" data-chrome role="status">
      <span>{conflict.missing
        ? t("磁盘上的原文件已找不到，你的本地内容已安全保留。", "The original file is missing. Your local copy is safe.")
        : t("磁盘上的原文件已被外部程序修改，你的本地改动已安全保留。", "Another application changed the original file. Your local edits are safe.")}</span>
      <div>
        <button type="button" disabled={conflict.missing} title={t("对比磁盘文件与当前稿件", "Compare the disk file with your draft")}
          onClick={compare}>{t("查看差异", "Compare")}</button>
        <button type="button" disabled={conflict.missing} onClick={() =>
          run(() => editor.resolveConflict(conflict.doc_id, false), conflict.doc_id)
        }>{t("载入磁盘新版", "Load disk version")}</button>
        <button type="button" disabled={conflict.missing} onClick={() =>
          run(() => editor.resolveConflict(conflict.doc_id, true), conflict.doc_id)
        }>{t("保留我的并覆盖磁盘", "Keep mine and overwrite")}</button>
        <button type="button" onClick={() => save(conflict.doc_id, true)}>{t("另存为", "Save as")}</button>
      </div>
      <button type="button" className="icon-button" aria-label={t("关闭提示", "Dismiss message")}
        onClick={dismiss}><X /></button>
    </div>
  );
}

/** A failed save. Retry is only offered when the document is still known. */
export function NoticeBanner({ notice, editor, run, save, close }: {
  notice: Failure;
  editor: TabPool;
  close(): void;
} & Pick<BannerActions, "run" | "save">) {
  const docId = notice.docId;
  return (
    <div className="save-error" data-chrome role="alert">
      <span>{notice.message}</span>
      {docId !== null && <div>
        <button type="button" onClick={() => {
          run(async () => { await editor.saveDoc(docId); close(); }, docId);
        }}>{t("重试", "Retry")}</button>
        <button type="button" onClick={() => save(docId, true)}>{t("另存为", "Save as")}</button>
      </div>}
      <button type="button" className="icon-button" aria-label={t("关闭提示", "Dismiss message")} onClick={close}><X /></button>
    </div>
  );
}

/** A short-lived confirmation: "already the first file in this folder", "formatted", and so on. */
export function ToastNote({ message }: { message: string }) {
  return <aside className="toast" data-chrome role="status">{message}</aside>;
}

/**
 * Unreviewed changes on the visible viewport.
 *
 * Everything the reader can do about them lives on the pill: step through the changed lines,
 * compare against the snapshot the host kept, and — for an agent edit only — accept or revert one
 * hunk at a time, revert the whole rewrite, or keep all of it. An agent rewrite never times out,
 * so the pill stays until the reader decides.
 */
export function RemotePill({ changes, editor, tabId, docId, readOnly, compare, run }: {
  changes: RemoteChangesSummary;
  editor: TabPool;
  tabId: TabId;
  docId: DocId | null;
  readOnly: boolean;
  compare(): void;
} & Pick<BannerActions, "run">) {
  const agent = changes.origin === "agent";
  const hunk = changes.activeHunk;
  /** One representative line of the hunk, only when an agent hunk is still cleanly revertable. */
  const preview = agent && hunk?.canRevert && (hunk.originalPreview || hunk.insertedPreview) ? hunk : null;
  return (
    <aside className={"remote-changes-pill" + (agent ? " is-agent" : "")} data-chrome role="status">
      <span className="remote-changes-text">{remoteChangeLabel(changes)}</span>
      {preview && <span className="remote-hunk-preview"
        title={t("原文 → 改后", "Original → revised")}>
        <del>{preview.originalPreview || t("（空）", "(empty)")}</del>
        <span aria-hidden="true">→</span>
        <ins>{preview.insertedPreview || t("（空）", "(empty)")}</ins>
      </span>}
      {agent && <>
        {!readOnly && (
          <button type="button" className="remote-step"
            title={t("接受此处理", "Accept this change")} aria-label={t("接受此处理", "Accept this change")}
            onClick={() => { editor.acceptCurrentRemoteChange(tabId); }}>{t("接受", "Accept")}</button>
        )}
        {!readOnly && (
          <button type="button" className="remote-step" disabled={!hunk?.canRevert}
            title={t("撤回当前处理", "Revert this change")} aria-label={t("撤回当前处理", "Revert this change")}
            onClick={() => run(() => editor.revertCurrentRemoteChange(tabId), docId)}>{t("撤回", "Revert")}</button>
        )}
        {!readOnly && changes.canRevert && (
          <button type="button" className="remote-step" title={t("全部撤回这次修改", "Revert every change")}
            aria-label={t("全部撤回这次修改", "Revert every change")}
            onClick={() => run(() => editor.revertRemoteChanges(tabId), docId)}>{t("全部撤回", "Revert all")}</button>
        )}
        <button type="button" className="remote-step" title={t("全部确认，保留全部改动", "Keep every change")}
          aria-label={t("全部确认，保留全部改动", "Keep every change")}
          onClick={() => editor.clearRemoteChanges(tabId)}>{t("全部确认", "Keep all")}</button>
        <button type="button" className="remote-step" title={t("对比改动", "Compare changes")}
          aria-label={t("对比改动", "Compare changes")}
          onClick={compare}><Diff /></button>
      </>}
      {changes.total > 1 ? <>
        <button type="button" className="remote-step" title={t("上一处", "Previous change")}
          aria-label={t("上一处", "Previous change")}
          onClick={() => editor.jumpRemoteChange(tabId, -1)}>↑</button>
        <button type="button" className="remote-step" title={t("下一处", "Next change")}
          aria-label={t("下一处", "Next change")}
          onClick={() => editor.jumpRemoteChange(tabId, 1)}>↓</button>
      </> : <button type="button" className="remote-step" title={t("跳转到这一处", "Jump to the change")}
        aria-label={t("跳转到这一处", "Jump to the change")}
        onClick={() => editor.jumpRemoteChange(tabId, 1)}>
        {t("跳转", "Jump")}
      </button>}
      <button type="button" className="icon-button" aria-label={t("关闭提示", "Dismiss message")}
        onClick={() => editor.clearRemoteChanges(tabId)}><X /></button>
    </aside>
  );
}
