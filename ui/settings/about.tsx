/**
 * About & updates: the runtime facts, the update channel and the license corpus.
 *
 * The update flow has two steps on purpose — download and verify, then install — because
 * installing closes every window, so the reader has to take it explicitly.
 */
import { FolderOpen } from "lucide-react";
import { runtimeName, t } from "../i18n";
import { ipc, type RuntimeInfo, type UpdateCheck } from "../ipc";
import { LicenseText, Row } from "./controls";
import { LegacyCleanup, type LegacyCleanupProps } from "./legacy-cleanup";

/** Where the update check got to: a verified package may be installed without asking again. */
export type ReleaseState = { phase: "available" | "verified"; release: Extract<UpdateCheck, { status: "available" }> } |
  { phase: "current"; version: string } | null;

export interface AboutProps {
  info: RuntimeInfo | null;
  busy: boolean;
  release: ReleaseState;
  setRelease(next: ReleaseState): void;
  showLicenses: boolean;
  licenses: string[] | null;
  notices(): void;
  run(action: () => Promise<unknown>, block?: boolean): void;
  /** The shell owns the scan report, so the sweep keeps its results across tab switches. */
  legacy: LegacyCleanupProps;
}

export function AboutSection({ info, busy, release, setRelease, showLicenses, licenses, notices, run, legacy }: AboutProps) {
  function check() {
    run(async () => {
      setRelease(null);
      const result = await ipc.checkUpdate();
      setRelease(result.status === "available" ? { phase: "available", release: result }
        : { phase: "current", version: result.version });
    });
  }

  return <>
    <div className="runtime-box" aria-busy={!info}>
      <strong>{info ? "v" + info.version + " · " + runtimeName(info.mode) : t("正在读取运行信息…", "Loading runtime information…")}</strong>
      <span className="settings-help">{t("数据目录", "Data folder")}</span>
      <code>{info?.data_dir ?? "…"}</code>
      <button className="panel-button" type="button" disabled={!info || busy} onClick={() => run(ipc.openDataDir)}>
        <FolderOpen />{t("打开数据目录", "Open data folder")}
      </button>
    </div>
    <Row label={t("软件更新", "Software update")} help={info?.capabilities.in_app_update
      ? t("下载后离线验签，安装前保存全部窗口。", "The package is verified offline and all windows are saved before installation.")
      : undefined}>
      <button className="panel-button" type="button" disabled={!info || busy}
        onClick={() => info!.capabilities.in_app_update ? check() : run(ipc.openReleases)}>
        {info?.capabilities.in_app_update ? t("检查更新", "Check for updates") : t("打开发行页", "Open releases")}
      </button>
    </Row>
    {release?.phase === "current" && <p className="settings-help">{t("已是最新版本", "You are up to date")} · v{release.version}</p>}
    {release && release.phase !== "current" && <div className="runtime-box">
      <strong>{t("可用版本", "Available version")} · v{release.release.version}</strong>
      {release.release.notes && <div className="release-notes">{release.release.notes}</div>}
      <button className="panel-button accent" type="button" disabled={busy}
        onClick={() => release.phase === "verified" ? run(ipc.installUpdate) : run(async () => {
          await ipc.downloadUpdate();
          setRelease({ phase: "verified", release: release.release });
        })}>
        {release.phase === "verified" ? t("保存全部窗口并安装", "Save all windows and install") : t("下载并验签", "Download and verify")}
      </button>
    </div>}
    <LegacyCleanup {...legacy} />
    <Row label={t("许可证与第三方声明", "Licenses and third-party notices")}>
      <button className="panel-button" type="button" aria-expanded={showLicenses} onClick={notices}>
        {showLicenses ? t("收起", "Hide") : t("查看许可证", "View licenses")}
      </button>
    </Row>
    {showLicenses && (licenses === null ? <p className="settings-help">{t("正在读取许可证…", "Loading licenses…")}</p>
      : <LicenseText lines={licenses} />)}
  </>;
}
