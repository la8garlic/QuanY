/**
 * Legacy & portable cleanup: the one manual, on-demand sweep for older QuanY copies.
 *
 * Nothing here runs on its own — a scan is always the reader's click, and every removal goes to
 * the Windows Recycle Bin, so an accidental tick stays undoable. The report lives in the settings
 * shell so switching tabs does not throw the last scan away.
 */
import { CheckCircle2, CircleAlert, FolderOpen, X } from "lucide-react";
import { useState } from "react";
import { t } from "../i18n";
import {
  ipc, type LegacyCleanupItemResult, type LegacyCleanupTarget, type LegacyKind, type LegacyScanReport, type RuntimeInfo,
} from "../ipc";

export interface LegacyCleanupProps {
  info: RuntimeInfo | null;
  busy: boolean;
  run(action: () => Promise<unknown>, block?: boolean): void;
  /** 由 Settings 顶层持有，切换分页不丢扫描结果。 */
  report: LegacyScanReport | null;
  setReport(report: LegacyScanReport | null): void;
  dirs: string[];
  setDirs(dirs: string[]): void;
  /** 清理/修复后刷新其他设置区块（自启动、默认应用）。 */
  onChanged(): void;
}

/** `824 B`, `12.4 KB`, `1.2 GB` — one decimal, never scientific notation. */
function formatSize(bytes: number) {
  if (bytes < 1024) return bytes + " B";
  const units = ["KB", "MB", "GB"] as const;
  let value = bytes / 1024;
  let index = 0;
  while (value >= 1024 && index < units.length - 1) { value /= 1024; index += 1; }
  return value.toFixed(1) + " " + (units[index] ?? "GB");
}

function kindLabel(kind: LegacyKind) {
  if (kind === "portable") return t("便携版", "Portable");
  if (kind === "other_install") return t("其他安装版", "Other install");
  if (kind === "orphan_data") return t("遗留数据目录", "Orphan data");
  return t("失效注册表引用", "Broken reference");
}

export function LegacyCleanup(props: LegacyCleanupProps) {
  const { info, busy, run, report, setReport, dirs, setDirs, onChanged } = props;
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [deleteData, setDeleteData] = useState<Set<string>>(new Set());
  const [confirming, setConfirming] = useState(false);
  const [results, setResults] = useState<LegacyCleanupItemResult[]>([]);
  /** The folder list changed after a scan, so the shown report no longer covers it. */
  const [stale, setStale] = useState(false);
  const request = { include_common_dirs: true, extra_dirs: dirs, max_depth: 4 };

  function toggleIn(set: Set<string>, update: (next: Set<string>) => void, id: string) {
    const next = new Set(set);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    update(next);
    setConfirming(false);
  }

  function resetSelection() {
    setSelected(new Set());
    setDeleteData(new Set());
    setConfirming(false);
  }

  function scan() {
    run(async () => {
      const next = await ipc.scanLegacyInstallations(request);
      setReport(next);
      setStale(false);
      resetSelection();
    });
  }

  function addFolder() {
    run(async () => {
      const chosen = await ipc.chooseFolder(null);
      if (!chosen) return;
      if (dirs.some(dir => dir.toLowerCase() === chosen.toLowerCase())) return;
      setDirs([...dirs, chosen]);
      if (report) setStale(true);
    });
  }

  function removeFolder(dir: string) {
    setDirs(dirs.filter(entry => entry !== dir));
    if (report) setStale(true);
  }

  function clearStartup() {
    run(async () => {
      await ipc.clearLegacyAutostart();
      onChanged();
      setReport(await ipc.scanLegacyInstallations(request));
    });
  }

  function repairAssociations() {
    run(async () => {
      await ipc.repairStaleAssociations();
      onChanged();
      setReport(await ipc.scanLegacyInstallations(request));
    });
  }

  function cleanup() {
    const items = report ? report.items.filter(item => selected.has(item.id)) : [];
    const targets: LegacyCleanupTarget[] = items.map(item => ({
      id: item.id,
      exe_path: item.exe_path,
      data_dir_path: item.data_dir?.path ?? null,
      delete_data_dir: item.kind === "orphan_data" || deleteData.has(item.id),
      stop_running: item.running_pids.length > 0,
    }));
    run(async () => {
      const outcome = await ipc.cleanupLegacyInstallations(targets);
      setResults(outcome.results);
      resetSelection();
      onChanged();
      setReport(await ipc.scanLegacyInstallations(request));
    });
  }

  const items = report?.items ?? [];
  const selectedItems = items.filter(item => selected.has(item.id));
  const runningCount = new Set(selectedItems.flatMap(item => item.running_pids)).size;
  const exeCount = selectedItems.filter(item => item.exe_path && item.kind !== "broken_reference").length;
  const brokenRefCount = selectedItems.filter(item => item.kind === "broken_reference").length;
  const dataCount = selectedItems.filter(item => item.kind === "orphan_data" || deleteData.has(item.id)).length;
  const failures = results.filter(result => !result.ok).length;

  return <section className="legacy-cleanup" aria-busy={busy}>
    <div className="legacy-heading">
      <strong>{t("旧版与便携版清理", "Legacy & portable cleanup")}</strong>
      <p className="settings-help">{t("泉涌已统一为安装版。这里可以手动扫描旧版、便携版与遗留数据，并将所选项目移入 Windows 回收站（随时可恢复）。",
        "QuanY now ships as an installed edition only. Scan for old copies, portable builds and leftover data here; whatever you pick moves to the Windows Recycle Bin and can be restored.")}</p>
    </div>
    <div className="legacy-actions">
      <button className="panel-button accent" type="button" disabled={busy} onClick={scan}>
        {t("扫描常用位置", "Scan common locations")}
      </button>
      <button className="panel-button" type="button" disabled={busy} onClick={addFolder}>
        <FolderOpen />{t("添加自定义目录…", "Add folder…")}
      </button>
    </div>
    {dirs.length > 0 && <div className="legacy-chips">
      {dirs.map(dir => <span className="legacy-chip" key={dir}>
        <span title={dir}>{dir}</span>
        <button type="button" aria-label={t("移除该目录", "Remove this folder")} onClick={() => removeFolder(dir)}><X /></button>
      </span>)}
    </div>}
    {stale && <p className="settings-help">{t("目录已变更，请重新扫描以更新结果。", "The folder list changed; scan again to refresh the results.")}</p>}
    {report && (report.autostart.legacy_entries.length > 0 || report.association_stale_refs.length > 0) && <div className="legacy-alert">
      <strong>{t("注册表中的旧引用", "Stale registry references")}</strong>
      {report.autostart.legacy_entries.length > 0 && <ul className="legacy-list">
        {report.autostart.legacy_entries.map(entry => {
          const target = entry.executable ?? entry.command;
          return <li key={`${entry.source}:${entry.location}:${entry.name}`}>
            <div className="legacy-tags">
              <span>{t("旧自启项", "Old startup entry")}</span>
              <span>{entry.name}</span>
              <span className={entry.executable_exists ? "ok" : "stale"}>
                {entry.executable_exists ? t("文件仍存在", "File still exists") : t("路径已失效", "Path is missing")}
              </span>
            </div>
            {target && <code title={target}>{target}</code>}
          </li>;
        })}
      </ul>}
      {report.association_stale_refs.length > 0 && <ul className="legacy-list">
        {report.association_stale_refs.map(ref => <li key={ref.registry_key}>
          <code title={ref.registry_key}>{ref.registry_key}</code>
          <code title={ref.command}>{ref.command}</code>
        </li>)}
      </ul>}
      <div className="legacy-actions">
        {report.autostart.legacy_entries.length > 0 && <button className="panel-button" type="button" disabled={busy} onClick={clearStartup}>
          {t("清理旧自启项", "Remove old startup entries")}
        </button>}
        {report.association_stale_refs.length > 0 && <button className="panel-button" type="button" disabled={busy} onClick={repairAssociations}>
          {t("修复文件关联", "Repair file associations")}
        </button>}
      </div>
      {info && !info.capabilities.file_association && <p className="settings-help">
        {t("非安装版只会移除失效注册项。", "A non-installed copy only removes the broken registry keys.")}
      </p>}
    </div>}
    {report && report.warnings.length > 0 && <div className="legacy-alert">
      <strong>{t("扫描提示", "Scan notes")}</strong>
      <ul className="legacy-list">
        {report.warnings.map(warning => <li key={warning}><span className="settings-help">{warning}</span></li>)}
      </ul>
    </div>}
    {!report ? <p className="settings-help">{t("尚未扫描。", "Nothing scanned yet.")}</p>
      : items.length === 0 ? <p className="settings-help">{t("未发现旧版或便携版残留。", "No legacy or portable leftovers found.")}</p>
        : <>
          <div className="legacy-toolbar">
            <div className="legacy-actions">
              <button className="panel-button" type="button"
                onClick={() => setSelected(new Set(items.map(item => item.id)))}>{t("全选", "Select all")}</button>
              <button className="panel-button" type="button" onClick={resetSelection}>{t("取消全选", "Clear")}</button>
              <span className="settings-help">{t("已选", "Selected")} {selectedItems.length} / {items.length}</span>
            </div>
            <button className="panel-button danger-button" type="button" disabled={!selectedItems.length || busy}
              onClick={() => setConfirming(true)}>
              {t("将所选项移入回收站", "Move selected to Recycle Bin") + " (" + selectedItems.length + ")"}
            </button>
          </div>
          <div className="legacy-list">
            {items.map(item => {
              const path = item.exe_path ?? item.data_dir?.path ?? null;
              const data = item.data_dir;
              return <div className="legacy-card" key={item.id}>
                <input type="checkbox" checked={selected.has(item.id)}
                  aria-label={path ?? item.id}
                  onChange={() => toggleIn(selected, setSelected, item.id)} />
                <div className="legacy-tags">
                  <span>{kindLabel(item.kind)}</span>
                  {item.version && <span>v{item.version}</span>}
                  {item.exe_size_bytes !== null && <span>{formatSize(item.exe_size_bytes)}</span>}
                  {item.running_pids.length > 0 && <span className="running">
                    {t("运行中", "Running") + " · PID " + item.running_pids.join(", ")}
                  </span>}
                </div>
                {path && <div className="legacy-path">
                  <code title={path}>{path}</code>
                  {item.kind !== "broken_reference" && <button className="panel-button" type="button" disabled={busy}
                    onClick={() => run(() => ipc.revealLegacyPath(path))}>{t("查看位置", "Show in Explorer")}</button>}
                </div>}
                {(item.sources.length > 0 || item.registry_refs.length > 0) && <div className="legacy-tags">
                  {item.sources.map(source => <small key={source}>{source}</small>)}
                  {item.registry_refs.map(ref => <small key={ref} title={ref}>{ref}</small>)}
                </div>}
                {data && <div className="legacy-data-box">
                  <code title={data.path}>{data.path}</code>
                  <div className="legacy-tags">
                    <span>{formatSize(data.size_bytes)}</span>
                    <span>{t(".txt/.md 草稿", ".txt/.md drafts")} {data.drafts_file_count}</span>
                    <span>{t("SQLite 稿件", "SQLite documents")} {data.document_count ?? "—"}</span>
                    <span>{t("未保存草稿", "Unsaved drafts")} {data.unsaved_draft_count ?? "—"}</span>
                  </div>
                  <div className="legacy-actions">
                    <button className="panel-button" type="button" disabled={busy}
                      onClick={() => run(() => ipc.revealLegacyPath(data.path))}>{t("打开数据目录", "Open data folder")}</button>
                  </div>
                  {item.exe_path && item.kind !== "orphan_data" && <label className="legacy-check">
                    <input type="checkbox" checked={deleteData.has(item.id)}
                      onChange={() => toggleIn(deleteData, setDeleteData, item.id)} />
                    <span>{t("同时将同级 QuanY-Data 移入回收站（请先确认稿件已迁移）",
                      "Also move the sibling QuanY-Data to the Recycle Bin (make sure drafts are migrated first)")}</span>
                  </label>}
                </div>}
              </div>;
            })}
          </div>
          {confirming && <div className="legacy-confirm">
            <strong>{t("确认移入 Windows 回收站（可随时还原）", "Confirm moving to the Windows Recycle Bin (restorable)")}</strong>
            <ul>
              <li>{t("将关闭的旧进程：", "Old processes to close: ")}{runningCount}</li>
              <li>{t("将移入回收站的程序：", "Programs to move: ")}{exeCount}</li>
              <li>{t("QuanY-Data 目录：", "QuanY-Data folders: ")}{dataCount}</li>
              {brokenRefCount > 0 && <li>{t("将清理的失效注册表引用：", "Broken registry references to remove: ")}{brokenRefCount}</li>}
            </ul>
            <div className="legacy-actions">
              <button className="panel-button" type="button" onClick={() => setConfirming(false)}>{t("取消", "Cancel")}</button>
              <button className="panel-button danger-button" type="button" disabled={busy} onClick={cleanup}>
                {t("确认移入回收站", "Move to Recycle Bin")}
              </button>
            </div>
          </div>}
        </>}
    {results.length > 0 && <div className="legacy-results">
      {results.map(result => <div className="legacy-result" key={result.id}>
        <span className={result.ok ? "ok" : "failed"}>{result.ok ? <CheckCircle2 /> : <CircleAlert />}</span>
        <div>
          <strong>{result.trashed_paths[0] ?? result.cleaned_registry_refs[0] ?? result.id}</strong>
          {result.ok ? <>
            {result.trashed_paths.length > 0 && <span>{t("已移入回收站：", "Moved to the Recycle Bin: ")}{result.trashed_paths.join("、")}</span>}
            {result.cleaned_registry_refs.length > 0 && <span>{t("已清理注册表项：", "Cleaned registry entries: ")}{result.cleaned_registry_refs.join("、")}</span>}
            {result.trashed_paths.length === 0 && result.cleaned_registry_refs.length === 0 && <span>{t("已完成（无残留文件）。", "Done (nothing left on disk).")}</span>}
          </> : <span className="failed">{result.error ?? t("操作失败", "Failed")}</span>}
          {result.stopped_pids.length > 0 && <small>{t("已结束进程：", "Stopped processes: ")}{result.stopped_pids.join("、")}</small>}
        </div>
      </div>)}
      {failures === 0 && <p className="settings-help">
        {t("已清理 " + results.length + " 项，全部可在 Windows 回收站中还原。",
          "Cleaned " + results.length + " item(s); all of them can be restored from the Windows Recycle Bin.")}
      </p>}
    </div>}
  </section>;
}
