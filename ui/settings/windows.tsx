/**
 * Windows & files: what the app does when a window closes, where new files land, and the current
 * default app for each extension.
 */
import { FolderOpen } from "lucide-react";
import { t } from "../i18n";
import { ipc, type DefaultAppStatus, type ExtensionDefaultStatus, type RuntimeInfo } from "../ipc";
import { Options, Row, Switch, type SectionProps } from "./controls";

export interface WindowsProps extends SectionProps {
  info: RuntimeInfo | null;
  /** The folder field is local until it is applied, so a half-typed path is never saved. */
  folder: string;
  setFolder(value: string): void;
  run(action: () => Promise<unknown>, block?: boolean): void;
  /** What Windows opens `.txt` and `.md` with today, or `null` while the first read runs. */
  association: DefaultAppStatus | null;
  /** Open the default-app dialog; the settings window owns its own copy of that state. */
  openDefaultApp(): void;
}

/** `.txt：已是泉涌 · .md：未设置` — one line the row can carry without opening the dialog. */
function associationSummary(status: DefaultAppStatus | null) {
  const one = (entry: ExtensionDefaultStatus | undefined) => {
    if (!entry) return t("检测中", "Checking");
    if (entry.is_quany) return t("已是泉涌", "QuanY");
    return entry.current_app ? t("当前：", "Currently ") + entry.current_app : t("未设置", "Not set");
  };
  return status
    ? t(".txt：", ".txt: ") + one(status.txt) + " · " + t(".md：", ".md: ") + one(status.md)
    : t("正在读取…", "Reading…");
}

export function WindowsSection({ prefs, change, busy, info, folder, setFolder, run, association, openDefaultApp }: WindowsProps) {
  const restore = t("启动时恢复窗口会话", "Restore window sessions at startup");
  const tray = t("关闭最后一个编辑窗时在托盘待命", "Keep the app in the tray when closing the last editor");
  const scratch = t("空草稿关闭后无痕消失", "Discard empty drafts when closed");
  const inherit = t("拆窗继承当前文件夹", "Inherit the current folder when detaching");
  const autosave = t("停笔自动保存间隔", "Autosave delay");
  const summary = associationSummary(association);
  /** Only the per-user installer may write `HKCU` registration; a dev or workspace copy never can. */
  const canAssociate = info?.capabilities.file_association ?? false;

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
    <Row label={t("默认打开方式（TXT / MD）", "Default app (TXT / MD)")}
      help={info && !canAssociate
        ? t("仅安装版支持写入系统默认打开方式。", "Only the installed edition can register Windows file associations.")
        : t("在 Windows 默认应用中可分别将 .txt 和 .md 设为由泉涌打开。",
          "Choose QuanY separately for .txt and .md in Windows Default apps.")}>
      <span className="default-app-summary">{summary}</span>
      <button className="panel-button" type="button" disabled={busy || !canAssociate} onClick={openDefaultApp}>
        {t("设置默认打开方式", "Choose default app")}
      </button>
    </Row>
  </>;
}
