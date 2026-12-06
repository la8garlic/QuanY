/**
 * Shortcuts & tray: the global summon key, autostart, and every rebindable editor action.
 *
 * Recording is owned by the shell because the same `onKeyDown` that captures a new chord has to
 * decide whether Escape closes the window instead, so this section only renders the current
 * state and asks for a recorder.
 */
import { t } from "../i18n";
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
}

export function ShortcutsSection(props: ShortcutsProps) {
  const { prefs, busy, info, standby, setStandby, recording, record, clearError, resetKeys, run } = props;
  const autostart = t("登录 Windows 后在托盘启动", "Start in the tray at Windows sign-in");
  const needsInstall = t("仅安装版可用。", "Available in the installed edition.");
  const globalKeys = [
    ["hotkey_main", t("全局唤起主窗口", "Summon main window"), standby?.bindings.main],
  ] as const;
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
    <Row label={autostart} help={info && !info.capabilities.autostart ? needsInstall : undefined}>
      <Switch label={autostart} checked={standby?.autostart ?? false} disabled={!info?.capabilities.autostart || !standby || busy}
        select={value => run(async () => {
          const autostart = await ipc.setAutostart(value);
          setStandby(previous => previous && { ...previous, autostart });
        })} />
    </Row>
    {globalKeys.map(([key, label, binding]) => <Row key={key} label={label} help={binding?.issue ?? undefined}>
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
