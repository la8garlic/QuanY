/**
 * Shortcuts & tray: the global summon key, autostart, and every rebindable editor action.
 *
 * Recording is owned by the shell because the same `onKeyDown` that captures a new chord has to
 * decide whether Escape closes the window instead, so this section only renders the current
 * state and asks for a recorder.
 */
import { errorText, t } from "../i18n";
import { ipc, type RuntimeInfo, type StandbySettings } from "../ipc";
import { shortcutActions, shortcutLabel, type ShortcutAction } from "../shortcuts";
import { Keycaps, Row, Switch, type SectionProps } from "./controls";

/** The one binding that is global to the whole desktop rather than to the editor window. */
export type GlobalKey = "hotkey_main";

export interface ShortcutsProps extends SectionProps {
  info: RuntimeInfo | null;
  standby: StandbySettings | null;
  setStandby(update: (previous: StandbySettings | null) => StandbySettings | null): void;
  recording: ShortcutAction | GlobalKey | null;
  record(next: ShortcutAction | GlobalKey | null): void;
  /** Clears the error bar; recording always starts from a clean slate. */
  clearError(): void;
  resetKeys(): void;
  run(action: () => Promise<unknown>, block?: boolean): void;
  /** Jump to the About tab, where the manual legacy / portable sweep lives. */
  goToLegacyCleanup(): void;
}

export function ShortcutsSection(props: ShortcutsProps) {
  const { prefs, busy, info, standby, setStandby, recording, record, clearError, resetKeys, run, goToLegacyCleanup } = props;
  const autostart = t("登录 Windows 后在托盘启动", "Start in the tray at Windows sign-in");
  const globalKeys = [
    ["hotkey_main", t("全局唤起主窗口", "Summon main window"), standby?.bindings.main],
  ] as const;
  /** The exact reason the switch is off or pointed at the wrong file, when there is one. */
  const status = standby?.autostart_status;
  const autostartHint = info && !info.capabilities.autostart
    ? t("仅安装版可用（已停止支持便携版）。", "Available in the installed edition only (portable support has ended).")
    : status?.state === "disabled_by_task_manager"
      ? t("当前在 Windows 任务管理器中被禁用；重新开启此开关即可恢复。", "Windows Task Manager has it disabled; turn this switch back on to restore it.")
      : status?.state === "broken_path"
        ? t("检测到的启动项指向的文件已不存在。", "The detected startup entry points at a file that no longer exists.")
        : status?.state === "other_executable"
          ? t("启动项指向另一份泉涌，而不是当前安装版。", "The startup entry points at another copy of QuanY, not this installed edition.")
          : undefined;
  /** Gestures the window claims for itself; they are shown for reference and never recorded. */
  const fixedKeys: readonly (readonly [string, string])[] = [
    ["Alt+1 ~ 9", t("切换标签页", "Switch tabs")],
    ["Alt+← / →", t("同目录上一篇 / 下一篇", "Previous / next file in the folder")],
    ["F11", t("专注全屏", "Focus fullscreen")],
    ["Ctrl+Shift+0", t("重置正文字号", "Reset text size")],
    ["Ctrl+Shift+V", t("纯净粘贴", "Paste without formatting")],
    ["Ctrl+1 ~ 6 / Ctrl+0", t("Markdown：设置标题级别 / 还原正文", "Markdown: set heading level / back to body")],
    ["Ctrl+Enter", t("Markdown：切换待办勾选状态", "Markdown: toggle the task checkbox")],
  ];

  return <>
    <Row label={autostart}>
      <Switch label={autostart} checked={standby?.autostart ?? false} disabled={!info?.capabilities.autostart || !standby || busy}
        select={value => run(async () => {
          const next = await ipc.setAutostart(value);
          setStandby(previous => previous && { ...previous, autostart: next.enabled, autostart_status: next });
        })} />
    </Row>
    {autostartHint && <p className="settings-help">{autostartHint}</p>}
    {status && status.legacy_entries.length > 0 && <div className="legacy-alert">
      <strong>{t("检测到旧启动项", "Older startup entries found")}</strong>
      <p className="settings-help">{t("这些项会在登录时启动旧版或已失效的泉涌。", "These start an older or missing copy of QuanY at sign-in.")}</p>
      <ul className="legacy-list">
        {status.legacy_entries.map(entry => {
          const target = entry.executable ?? entry.command;
          return <li key={`${entry.source}:${entry.location}:${entry.name}`}>
            <div className="legacy-tags">
              <span>{entry.source === "registry_run" ? t("注册表启动项", "Registry Run") : t("启动文件夹", "Startup folder")}</span>
              <span>{entry.name}</span>
              <span className={entry.executable_exists ? "ok" : "stale"}>
                {entry.executable_exists ? t("文件仍存在", "File still exists") : t("路径已失效", "Path is missing")}
              </span>
            </div>
            {target && <code title={target}>{target}</code>}
            {entry.source === "startup_folder" && <small className="settings-help" title={entry.location}>{entry.location}</small>}
          </li>;
        })}
      </ul>
      <div className="legacy-actions">
        <button className="panel-button" type="button" disabled={!info?.capabilities.autostart || busy}
          onClick={() => run(async () => {
            const next = await ipc.setAutostart(true);
            setStandby(previous => previous && { ...previous, autostart: next.enabled, autostart_status: next });
          })}>{t("接管为当前安装版自启", "Switch to this installed edition")}</button>
        <button className="panel-button" type="button" disabled={busy}
          onClick={() => run(async () => {
            const next = await ipc.clearLegacyAutostart();
            setStandby(previous => previous && { ...previous, autostart: next.enabled, autostart_status: next });
          })}>{t("清除旧自启项", "Remove old startup entries")}</button>
      </div>
      <button className="legacy-link" type="button" onClick={goToLegacyCleanup}>{t("前往旧版清理 →", "Open legacy cleanup →")}</button>
    </div>}
    {globalKeys.map(([key, label, binding]) => <Row key={key} label={label} help={binding?.issue ? errorText(binding.issue) : undefined}>
      <Keycaps label={label} chord={binding?.key ?? "…"} disabled={!standby || busy} recording={key === recording}
        select={() => { clearError(); record(key); }} />
    </Row>)}
    {recording && <p className="settings-help">{t("按下新组合键，Esc 取消录制。", "Press the new shortcut. Esc cancels recording.")}</p>}
    <Row label={t("编辑器快捷键", "Editor shortcuts")}>
      <button className="panel-button" type="button" disabled={!standby || busy} onClick={resetKeys}>{t("恢复默认键位", "Restore defaults")}</button>
    </Row>
    <div className="settings-keys">
      {shortcutActions.map(action => <Row key={action} label={shortcutLabel(action)}>
        <Keycaps label={shortcutLabel(action)} chord={prefs.shortcuts[action]} disabled={!standby || busy}
          recording={recording === action} select={() => { clearError(); record(action); }} />
      </Row>)}
    </div>
    <h3 className="settings-heading">{t("内置固定快捷键", "Built-in fixed shortcuts")}</h3>
    <div className="settings-keys fixed-keys">
      {fixedKeys.map(([chord, label]) => <Row key={chord} label={label}>
        <span className="keycaps static" aria-label={chord}>{chord.split(" ").map((part, index) => part === "~" || part === "/" || part === "+"
          ? <i key={index} aria-hidden="true">{part}</i>
          : <kbd key={index}>{part}</kbd>)}</span>
      </Row>)}
    </div>
  </>;
}
