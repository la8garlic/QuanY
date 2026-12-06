/**
 * Windows & files: what the app does when a window closes, where new files land, and how the
 * file association is set up.
 */
import { FolderOpen } from "lucide-react";
import { t } from "../i18n";
import { ipc, type RuntimeInfo } from "../ipc";
import { Options, Row, Switch, type SectionProps } from "./controls";

export interface WindowsProps extends SectionProps {
  info: RuntimeInfo | null;
  /** The folder field is local until it is applied, so a half-typed path is never saved. */
  folder: string;
  setFolder(value: string): void;
  run(action: () => Promise<unknown>, block?: boolean): void;
}

export function WindowsSection({ prefs, change, busy, info, folder, setFolder, run }: WindowsProps) {
  const restore = t("启动时恢复窗口会话", "Restore window sessions at startup");
  const tray = t("关闭最后一个编辑窗时在托盘待命", "Keep the app in the tray when closing the last editor");
  const scratch = t("空草稿关闭后无痕消失", "Discard empty drafts when closed");
  const inherit = t("拆窗继承当前文件夹", "Inherit the current folder when detaching");
  const autosave = t("停笔自动保存间隔", "Autosave delay");
  const needsInstall = t("仅安装版可用。", "Available in the installed edition.");

  return <>
    <Row label={restore}><Switch label={restore} checked={prefs.restore_session} select={value => change("restore_session", value)} /></Row>
    <Row label={tray}><Switch label={tray} checked={prefs.close_to_tray} select={value => change("close_to_tray", value)} /></Row>
    <Row label={scratch}><Switch label={scratch} checked={prefs.silent_empty_draft} select={value => change("silent_empty_draft", value)} /></Row>
    <Row label={inherit}><Switch label={inherit} checked={prefs.inherit_folder} select={value => change("inherit_folder", value)} /></Row>
    <Row label={t("新稿默认保存目录", "Default folder for new files")}>
      <form className="folder-setting" onSubmit={event => {
        event.preventDefault();
        if (folder.trim()) change("default_folder", folder);
      }}>
        <input aria-label={t("新稿默认保存目录", "Default folder for new files")} value={folder} onChange={event => setFolder(event.target.value)} />
        <button className="panel-button" type="button" disabled={busy} onClick={() => run(async () => {
          const chosen = await ipc.chooseFolder(folder || null);
          if (chosen) setFolder(chosen);
        })}><FolderOpen />{t("浏览", "Browse")}</button>
        <button className="panel-button accent" disabled={busy || !folder.trim() || folder === prefs.default_folder}>{t("应用", "Apply")}</button>
      </form>
    </Row>
    <Row label={autosave}><Options label={autosave} value={prefs.autosave_ms}
      choices={[[650, t("0.65 秒", "0.65 s")], [2000, t("2 秒", "2 s")], [5000, t("5 秒", "5 s")]]}
      select={value => change("autosave_ms", value)} /></Row>
    <Row label={t("自动识别文本编码", "Automatic text encoding")}
      help={t("支持 GB18030、GBK、UTF-8 和带 BOM 的 UTF-16，写盘保留原编码与换行。", "Supports GB18030, GBK, UTF-8 and BOM-marked UTF-16, preserving encoding and line endings when saving.")}><span /></Row>
    <Row label={t("默认打开方式（TXT / MD）", "Default app (TXT / MD)")}
      help={info && !info.capabilities.file_association ? needsInstall
        : t("在 Windows 默认应用中可分别将 .txt 和 .md 设为由泉涌打开。", "Choose QuanY separately for .txt and .md in Windows Default apps.")}>
      <button className="panel-button" type="button" disabled={!info?.capabilities.file_association || busy}
        onClick={() => run(ipc.openDefaultApps)}>{t("在 Windows 中设置", "Choose in Windows")}</button>
    </Row>
  </>;
}
