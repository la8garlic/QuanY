
import { FolderOpen, Info, Keyboard, Palette, PanelTop, RefreshCw, X } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useState, type KeyboardEvent, type ReactNode } from "react";
import { FontPicker, type FontGroup } from "./font-picker";
import { errorText, interfaceSizeName, runtimeName, t, trayActionName } from "./i18n";
import { desktop, ipc, listen, type ResolvedTheme, type RuntimeInfo, type StandbySettings, type SystemFont, type ThemeListing, type UpdateCheck } from "./ipc";
import { defaultPrefs, loadPreferences, usePreferences, type CaretGuide, type Preferences, type UiScale } from "./preferences";
import { defaultShortcuts, isAssignable, physicalChord, shortcutActions, shortcutLabel, type ShortcutAction } from "./shortcuts";
import { loadThemes, reloadThemes, watchThemes } from "./themes";

type Section = "appearance" | "windows" | "shortcuts" | "about";
const interfaceSizes: readonly UiScale[] = ["compact", "standard", "comfortable", "large"];
type GlobalKey = "hotkey_main" | "hotkey_quick";
type RecordKey = ShortcutAction | GlobalKey;
type ReleaseState = { phase: "available" | "verified"; release: Extract<UpdateCheck, { status: "available" }> } |
  { phase: "current"; version: string } | null;

function Row({ label, help, children }: { label: string; help?: string; children: ReactNode }) {
  return <div className="settings-row">
    <span><strong>{label}</strong>{help && <small>{help}</small>}</span><div>{children}</div>
  </div>;
}

/** Three dots that preview a theme's paper, text and accent colours. */
function ThemeSwatch({ theme }: { theme: ResolvedTheme }) {
  return <span className="theme-dots" aria-hidden="true">
    {["canvas", "ink", "accent"].map(token => <i key={token} style={{ background: theme.colors[token] ?? "transparent" }} />)}
  </span>;
}

function ThemeGrid({ themes, value, select }: {
  themes: ResolvedTheme[];
  value: string;
  select(id: string): void;
}) {
  return <div className="theme-grid" role="group" aria-label={t("纸张主题", "Paper theme")}>
    {themes.map(theme => <button type="button" key={theme.id} aria-pressed={theme.id === value}
      className={theme.builtin ? "theme-card" : "theme-card custom"} onClick={() => select(theme.id)}>
      <ThemeSwatch theme={theme} />
      <span>{t(theme.name.zh, theme.name.en)}</span>
      {!theme.builtin && <small>{t("自定义", "Custom")}</small>}
    </button>)}
  </div>;
}

function Options<T extends string | number>({ choices, value, select, label }: {
  choices: readonly (readonly [T, string])[];
  value: T;
  select(value: T): void;
  label: string;
}) {
  return <div className="settings-options" role="group" aria-label={label}>
    {choices.map(([option, name]) => <button type="button" key={option} aria-pressed={value === option}
      onClick={() => select(option)}>{name}</button>)}
  </div>;
}

function Switch({ checked, select, label, disabled }: {
  checked: boolean;
  select(value: boolean): void;
  label: string;
  disabled?: boolean;
}) {
  return <input className="settings-switch" type="checkbox" role="switch" checked={checked} aria-label={label}
    disabled={disabled} onChange={event => select(event.target.checked)} />;
}

function Keycaps({ chord, recording, select, label, disabled }: {
  chord: string; recording: boolean; select(): void; label: string; disabled: boolean;
}) {
  return <button type="button" className={"keycaps" + (recording ? " recording" : "")}
    aria-label={label} disabled={disabled} onClick={select}>
    {recording ? t("按下组合键…", "Press shortcut…") :
      chord ? chord.split("+").map(key => <kbd key={key}>{key}</kbd>) : t("未分配", "Unassigned")}
  </button>;
}


function LicenseText({ lines }: { lines: string[] }) {
  const pageSize = 180;
  const pageCount = Math.ceil(lines.length / pageSize);
  const [page, setPage] = useState(0);
  const [query, setQuery] = useState("");
  const [missing, setMissing] = useState(false);
  const label = t("查找许可证文本", "Find in licenses");

  return <div className="license-view">
    <form onSubmit={event => {
      event.preventDefault();
      const needle = query.trim().toLowerCase();
      if (!needle) return;
      const found = lines.findIndex(line => line.toLowerCase().includes(needle));
      setMissing(found < 0);
      if (found >= 0) setPage(Math.floor(found / pageSize));
    }}>
      <input value={query} aria-label={label} placeholder={label} onChange={event => { setQuery(event.target.value); setMissing(false); }} />
      <button type="submit" className="panel-button" disabled={!query.trim()}>{t("查找", "Find")}</button>
    </form>
    {missing && <p className="settings-help" role="status">{t("没有匹配的许可证文本", "No matching license text")}</p>}
    <pre key={page} className="license-text" tabIndex={0}>{lines.slice(page * pageSize, (page + 1) * pageSize).join("\n")}</pre>
    <div className="license-pages">
      <button className="panel-button" type="button" disabled={page === 0} onClick={() => setPage(page - 1)}>{t("上一页", "Previous page")}</button>
      <span>{page + 1} / {pageCount}</span>
      <button className="panel-button" type="button" disabled={page + 1 === pageCount} onClick={() => setPage(page + 1)}>{t("下一页", "Next page")}</button>
    </div>
  </div>;
}

function closeSettings(report: (message: string) => void) {
  void desktop.close().catch(error => report(errorText(error)));
}

export function Settings() {
  const { prefs, changePreference: change, receivePrefs, syncPref } = usePreferences();
  const [loaded, setLoaded] = useState(false);
  const [section, setSection] = useState<Section>("appearance");
  const [info, setInfo] = useState<RuntimeInfo | null>(null);
  const [standby, setStandby] = useState<StandbySettings | null>(null);
  const [folder, setFolder] = useState(prefs.default_folder ?? "");
  const [recording, record] = useState<RecordKey | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [release, setRelease] = useState<ReleaseState>(null);
  const [licenses, setLicenses] = useState<string[] | null>(null);
  const [showLicenses, setShowLicenses] = useState(false);
  const [themes, setThemes] = useState<ThemeListing | null>(null);
  const [fonts, setFonts] = useState<SystemFont[]>([]);
  const [fontsLoading, setFontsLoading] = useState(false);
  const [themeNotice, setThemeNotice] = useState("");

  const readFonts = (refresh = false) => {
    setFontsLoading(true);
    void ipc.listSystemFonts(refresh)
      .then(list => { setFonts(list); setFontsLoading(false); })
      .catch(error => { setFontsLoading(false); setError(errorText(error)); });
  };

  useEffect(() => {
    let active = true;
    void loadThemes().then(listing => { if (active) setThemes(listing); }).catch(error => { if (active) setError(errorText(error)); });
    const stop = watchThemes(listing => { if (active) setThemes(listing); });
    return () => { active = false; stop(); };
  }, []);

  // Font enumeration walks the whole machine, so it only starts once this section is open.
  useEffect(() => {
    if (section !== "appearance" || fonts.length || fontsLoading) return;
    readFonts();
  }, [section]);

  useEffect(() => { setFolder(prefs.default_folder ?? ""); }, [prefs.default_folder]);
  useEffect(() => {
    let active = true;
    const report = (error: unknown) => { if (active) setError(errorText(error)); };
    const refresh = () => { void ipc.standbySettings().then(value => { if (active) setStandby(value); }).catch(report); };
    const watches = [
      listen("standby-changed", refresh),
      listen("prefs-changed", change => {
        syncPref(change);
        if (change.key === "hotkey_main" || change.key === "hotkey_quick") refresh();
      }),
    ];
    void Promise.all(watches).then(async () => {
      const stored = await loadPreferences();
      if (!active) return;
      receivePrefs(stored);
      setLoaded(true);
      refresh();
    }).catch(report);
    void ipc.runtimeInfo().then(value => { if (active) setInfo(value); }).catch(report);
    return () => { active = false; for (const watch of watches) void watch.then(unlisten => unlisten(), () => {}); };
  }, [receivePrefs, syncPref]);

  useLayoutEffect(() => {
    if (!loaded) return;
    const frame = window.setTimeout(() => {
      void ipc.windowFirstFrame().catch(error => setError(errorText(error)));
    }, 0);
    return () => clearTimeout(frame);
  }, [loaded]);

  useEffect(() => {
    const escape = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing || event.defaultPrevented) return;
      event.preventDefault();
      if (recording === null) closeSettings(setError);
      else if (!busy) record(null);
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [recording, busy]);

  function run(action: () => Promise<unknown>, block = true) {
    setError("");
    if (block) setBusy(true);
    void action().catch(error => setError(errorText(error))).finally(() => { if (block) setBusy(false); });
  }

  function changeTo<K extends keyof Preferences>(key: K, value: Preferences[K]) {
    run(() => change(key, value), false);
  }

  function shortcutKey(event: KeyboardEvent) {
    if (recording === null || event.nativeEvent.isComposing) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.key === "Escape") { if (!busy) record(null); return; }
    if (busy || ["Control", "Alt", "Shift", "Meta"].includes(event.key)) return;
    const chord = physicalChord(event.nativeEvent);
    const global = recording === "hotkey_main" || recording === "hotkey_quick";
    if (!isAssignable(chord, global)) {
      setError(t("请选择带修饰键的组合键或可用功能键，避开系统和编辑保留键。", "Choose a modified shortcut or an available function key. System and editing keys are reserved."));
      return;
    }
    if (shortcutActions.some(action => action !== recording && prefs.shortcuts[action] === chord)
      || (recording !== "hotkey_main" && standby?.bindings.main.key === chord)
      || (recording !== "hotkey_quick" && standby?.bindings.quick.key === chord)) {
      setError(t("该组合键已分配给其他操作。", "That shortcut is already assigned."));
      return;
    }
    run(async () => {
      if (recording === "hotkey_main" || recording === "hotkey_quick") await ipc.setPref(recording, chord);
      else await change("shortcuts", { ...prefs.shortcuts, [recording]: chord });
      record(null);
    });
  }

  function resetKeys() {
    const defaults = Object.values(defaultShortcuts);
    if (standby && Object.values(standby.bindings).some(binding => defaults.includes(binding.key))) {
      setError(t("默认编辑键位被全局快捷键占用，请先更换全局键。", "A global shortcut uses a default editor binding. Change the global shortcut first."));
      return;
    }
    record(null);
    changeTo("shortcuts", defaultShortcuts);
  }

  function check() {
    run(async () => {
      setRelease(null);
      const result = await ipc.checkUpdate();
      setRelease(result.status === "available" ? { phase: "available", release: result }
        : { phase: "current", version: result.version });
    });
  }

  function notices() {
    setShowLicenses(!showLicenses);
    if (licenses !== null || showLicenses) return;
    run(async () => {
      const response = await fetch("./licenses.txt", { cache: "no-store" });
      if (!response.ok) throw new Error(t("无法读取许可证", "Could not load licenses") + " (" + response.status + ")");
      setLicenses((await response.text()).split("\n"));
    }, false);
  }

  const sections = {
    appearance: { label: t("外观与排版", "Appearance & layout"), icon: Palette },
    windows: { label: t("窗口与文件", "Windows & files"), icon: PanelTop },
    shortcuts: { label: t("快捷键与待命", "Shortcuts & tray"), icon: Keyboard },
    about: { label: t("关于与更新", "About & updates"), icon: Info },
  };
  const skin = t("纸张主题", "Paper theme"), font = t("正文默认预设", "Default writing preset");
  const fontHelp = t("未指定本机正文字体时使用；点击会切回该预设。", "Used when no installed writing font is chosen; clicking switches back to this preset.");
  const size = t("正文字号", "Text size"), wrap = t("自动换行", "Wrap lines"), width = t("正文宽度", "Text width");
  const typewriter = t("打字机居中滚动", "Typewriter scrolling");
  const caretGuide = t("光标行提示", "Caret line guide");
  const interfaceSize = t("界面尺寸", "Interface size");
  const leading = t("行距", "Line spacing"), paragraphs = t("视觉段间距", "Paragraph spacing");
  const uiFontLabel = t("界面字体", "Interface font");
  const writingFontLabel = t("正文字体", "Writing font");
  const codeFontLabel = t("代码字体", "Code font");
  const followSystem = t("跟随系统默认", "Follow the system default");
  const followPreset = t("跟随预设", "Follow the preset");
  const smartDefault = t("智能默认", "Smart default");
  const fontGroups = useMemo<FontGroup[]>(() => {
    const sorted = [...fonts].sort((left, right) => left.family.localeCompare(right.family, "zh-Hans-CN"));
    const mono = sorted.filter(font => font.monospace);
    const rest = sorted.filter(font => !font.monospace);
    return [
      { label: t("等宽字体（推荐）", "Monospace (recommended)"), fonts: mono },
      { label: t("其他本机字体", "Other installed fonts"), fonts: rest },
    ];
  }, [fonts, prefs.language]);
  const flatFontGroups = useMemo<FontGroup[]>(() => [{ label: t("本机字体", "Installed fonts"), fonts: fontGroups.flatMap(group => group.fonts) }], [fontGroups, prefs.language]);
  const tight = t("紧凑", "Compact"), loose = t("宽松", "Loose");
  const restore = t("启动时恢复窗口会话", "Restore window sessions at startup");
  const tray = t("关闭最后一个编辑窗时在托盘待命", "Keep the app in the tray when closing the last editor");
  const scratch = t("空草稿关闭后无痕消失", "Discard empty drafts when closed");
  const inherit = t("拆窗继承当前文件夹", "Inherit the current folder when detaching");
  const autosave = t("停笔自动保存间隔", "Autosave delay");
  const needsInstall = t("仅安装版可用。", "Available in the installed edition.");
  const settingsTitle = t("设置中心", "Settings");

  let contents: ReactNode;
  switch (section) {
    case "appearance":
      contents = <>
        <Row label={t("界面语言", "Interface language")}>
          <Options label={t("界面语言", "Interface language")} value={prefs.language}
            choices={[["zh", "简体中文"], ["en", "English"]]} select={value => changeTo("language", value)} />
        </Row>
        <Row label={interfaceSize}><Options label={interfaceSize} value={prefs.ui_scale}
          choices={interfaceSizes.map(value => [value, interfaceSizeName(value)])} select={value => changeTo("ui_scale", value)} /></Row>
        <Row label={skin} help={t("内置主题之外，可把 JSON 主题文件放进主题目录后重新加载。", "Beyond the built-ins, drop JSON theme files into the theme folder and reload.")}>
          <div className="theme-actions">
            <button type="button" className="panel-button" disabled={busy} onClick={() => run(ipc.openThemesDir)}>
              <FolderOpen />{t("打开主题目录", "Open theme folder")}
            </button>
            <button type="button" className="panel-button" disabled={busy} onClick={() => run(async () => {
              const path = await ipc.exportThemeTemplate(prefs.theme);
              setThemeNotice(t("已生成模板：", "Template written to: ") + path);
            })}>{t("导出当前主题模板", "Export current theme as template")}</button>
            <button type="button" className="panel-button" disabled={busy} onClick={() => run(async () => {
              setThemeNotice("");
              setThemes(await reloadThemes());
            })}><RefreshCw />{t("重新加载", "Reload")}</button>
          </div>
        </Row>
        <div className="settings-block">
          <ThemeGrid themes={themes?.themes ?? []} value={prefs.theme} select={value => changeTo("theme", value)} />
          {themeNotice && <p className="settings-help" role="status">{themeNotice}</p>}
          {themes?.issues.map(issue => <p className="settings-help theme-issue" role="status" key={issue.file}>
            <strong>{issue.file}</strong>{issue.message}
          </p>)}
          {themes && <p className="settings-help">{themes.dir}</p>}
        </div>
        <h3 className="settings-heading">{t("字体", "Fonts")}</h3>
        <Row label={uiFontLabel} help={t("软件界面与按钮、标签栏等全部文字。", "Every label in the app chrome, tabs and buttons.")}>
          <FontPicker label={uiFontLabel} value={prefs.ui_font} fallbackLabel={followSystem}
            groups={flatFontGroups} loading={fontsLoading}
            select={value => changeTo("ui_font", value)} refresh={() => readFonts(true)} />
        </Row>
        <Row label={writingFontLabel} help={t("非空时优先使用该本机字体，否则沿用下方预设。", "When set, this family wins over the preset below.")}>
          <FontPicker label={writingFontLabel} value={prefs.writing_font} fallbackLabel={followPreset}
            groups={flatFontGroups} loading={fontsLoading}
            select={value => changeTo("writing_font", value)} refresh={() => readFonts(true)} />
        </Row>
        <Row label={font} help={fontHelp}><Options label={font} value={prefs.font}
          choices={[["sans", t("无衬线", "Sans")], ["serif", t("宋体", "Serif")], ["mono", t("等宽", "Mono")]]}
          select={value => {
            if (prefs.writing_font) changeTo("writing_font", "");
            changeTo("font", value);
          }} /></Row>
        <Row label={codeFontLabel} help={t("代码块与行内代码；推荐等宽字体。", "Code blocks and inline code; a monospace family is recommended.")}>
          <FontPicker label={codeFontLabel} value={prefs.code_font} fallbackLabel={smartDefault}
            groups={fontGroups} loading={fontsLoading}
            select={value => changeTo("code_font", value)} refresh={() => readFonts(true)} />
        </Row>
        <h3 className="settings-heading">{t("排版与阅读", "Typography & reading")}</h3>
        <Row label={size}><div className="size-control">
          <input type="range" min={12} max={36} step={1} value={prefs.text_size} aria-label={size}
            onChange={event => changeTo("text_size", event.currentTarget.valueAsNumber)} />
          <output>{prefs.text_size} px</output>
          <button type="button" className="panel-button" onClick={() => changeTo("text_size", defaultPrefs.text_size)}>{t("重置", "Reset")}</button>
        </div></Row>
        <Row label={leading}><Options label={leading} value={prefs.leading}
          choices={[[1.6, tight], [1.88, t("标准", "Standard")], [2.15, loose]]} select={value => changeTo("leading", value)} /></Row>
        <Row label={paragraphs}><Options label={paragraphs} value={prefs.paragraph_spacing}
          choices={[["compact", tight], ["comfortable", t("舒适", "Comfortable")], ["loose", loose]]}
          select={value => changeTo("paragraph_spacing", value)} /></Row>
        <Row label={width}><Options label={width} value={prefs.width}
          choices={[["reading", t("阅读宽度", "Reading")], ["full", t("铺满", "Full width")]]} select={value => changeTo("width", value)} /></Row>
        <Row label={wrap}><Switch label={wrap} checked={prefs.wrap} select={value => changeTo("wrap", value)} /></Row>
        <Row label={typewriter} help={t("光标保持在正文区域中部附近，鼠标滚轮翻看不受影响。", "Keep the caret near the middle of the page. Mouse wheel scrolling stays untouched.")}>
          <Switch label={typewriter} checked={prefs.typewriter} select={value => changeTo("typewriter", value)} /></Row>
        <Row label={caretGuide} help={t("仅标示光标所在的当前视觉折行，双窗对照时失焦窗口保留淡态。", "Marks only the visual wrapped line of the caret; stays faintly visible when unfocused for side-by-side reference.")}>
          <Options<CaretGuide> label={caretGuide} value={prefs.caret_guide}
            choices={[["off", t("关闭", "Off")], ["rule", t("虚线标尺", "Dashed rule")], ["margin", t("两侧刻度", "Margin ticks")], ["line", t("行微光", "Line wash")]]}
            select={value => changeTo("caret_guide", value)} /></Row>
      </>;
      break;
    case "windows":
      contents = <>
        <Row label={restore}><Switch label={restore} checked={prefs.restore_session} select={value => changeTo("restore_session", value)} /></Row>
        <Row label={tray}><Switch label={tray} checked={prefs.close_to_tray} select={value => changeTo("close_to_tray", value)} /></Row>
        <Row label={scratch}><Switch label={scratch} checked={prefs.silent_empty_draft} select={value => changeTo("silent_empty_draft", value)} /></Row>
        <Row label={inherit}><Switch label={inherit} checked={prefs.inherit_folder} select={value => changeTo("inherit_folder", value)} /></Row>
        <Row label={t("新稿默认保存目录", "Default folder for new files")}>
          <form className="folder-setting" onSubmit={event => {
            event.preventDefault();
            if (folder.trim()) run(() => change("default_folder", folder));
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
          select={value => changeTo("autosave_ms", value)} /></Row>
        <Row label={t("自动识别文本编码", "Automatic text encoding")}
          help={t("支持 GB18030、GBK、UTF-8 和带 BOM 的 UTF-16，写盘保留原编码与换行。", "Supports GB18030, GBK, UTF-8 and BOM-marked UTF-16, preserving encoding and line endings when saving.")}><span /></Row>
        <Row label={t("默认打开方式（TXT / MD）", "Default app (TXT / MD)")}
          help={info && !info.capabilities.file_association ? needsInstall
            : t("在 Windows 默认应用中可分别将 .txt 和 .md 设为由泉涌打开。", "Choose QuanY separately for .txt and .md in Windows Default apps.")}>
          <button className="panel-button" type="button" disabled={!info?.capabilities.file_association || busy}
            onClick={() => run(ipc.openDefaultApps)}>{t("在 Windows 中设置", "Choose in Windows")}</button>
        </Row>
      </>;
      break;
    case "shortcuts": {
      const autostart = t("登录 Windows 后在托盘启动", "Start in the tray at Windows sign-in");
      const trayClick = t("单击托盘图标", "Tray icon click");
      const globalKeys = [
        ["hotkey_main", t("全局唤起主窗口", "Summon main window"), standby?.bindings.main],
        ["hotkey_quick", t("全局唤起置顶速记窗", "Summon quick capture"), standby?.bindings.quick],
      ] as const;
      contents = <>
        <Row label={trayClick}>
          <Options label={trayClick} value={prefs.tray_click_action}
            choices={[["main", trayActionName("main")], ["quick", trayActionName("quick")]]}
            select={value => changeTo("tray_click_action", value)} />
        </Row>
        <Row label={autostart} help={info && !info.capabilities.autostart ? needsInstall : undefined}>
          <Switch label={autostart} checked={standby?.autostart ?? false} disabled={!info?.capabilities.autostart || !standby || busy}
            select={value => run(async () => {
              const autostart = await ipc.setAutostart(value);
              setStandby(previous => previous && { ...previous, autostart });
            })} />
        </Row>
        {globalKeys.map(([key, label, binding]) => <Row key={key} label={label} help={binding?.issue ?? undefined}>
          <Keycaps label={label} chord={binding?.key ?? "…"} disabled={!standby || busy} recording={key === recording}
            select={() => { setError(""); record(key); }} />
        </Row>)}
        {recording && <p className="settings-help">{t("按下新组合键，Esc 取消录制。", "Press the new shortcut. Esc cancels recording.")}</p>}
        <Row label={t("编辑器快捷键", "Editor shortcuts")}>
          <button className="panel-button" type="button" disabled={!standby || busy} onClick={resetKeys}>{t("恢复默认键位", "Restore defaults")}</button>
        </Row>
        <div className="settings-keys">
          {shortcutActions.map(action => <Row key={action} label={shortcutLabel(action)}>
            <Keycaps label={shortcutLabel(action)} chord={prefs.shortcuts[action]} disabled={!standby || busy}
              recording={recording === action} select={() => { setError(""); record(action); }} />
          </Row>)}
        </div>
      </>;
      break;
    }
    case "about":
      contents = <>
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
        <Row label={t("许可证与第三方声明", "Licenses and third-party notices")}>
          <button className="panel-button" type="button" aria-expanded={showLicenses} onClick={notices}>
            {showLicenses ? t("收起", "Hide") : t("查看许可证", "View licenses")}
          </button>
        </Row>
        {showLicenses && (licenses === null ? <p className="settings-help">{t("正在读取许可证…", "Loading licenses…")}</p>
          : <LicenseText lines={licenses} />)}
      </>;
      break;
  }

  return (
    <main className="settings-window" aria-label={settingsTitle} onKeyDown={shortcutKey}>
      <header className="settings-titlebar" data-tauri-drag-region>
        <h1 data-tauri-drag-region>{settingsTitle}</h1>
        <button type="button" className="icon-button" onClick={() => closeSettings(setError)} aria-label={t("关闭窗口", "Close window")}><X /></button>
      </header>
      <div className="settings-card">
        <nav aria-label={settingsTitle}>
          {(Object.keys(sections) as Section[]).map(key => {
            const { label, icon: Icon } = sections[key];
            return <button key={key} type="button" aria-current={key === section}
              onClick={() => { setSection(key); record(null); setError(""); }}><Icon />{label}</button>;
          })}
        </nav>
        <section className="settings-content">
          <header><h2>{sections[section].label}</h2></header>
          <div className="settings-body" key={section} aria-busy={!loaded}>
            {loaded ? contents : <p className="settings-help">{t("正在读取设置…", "Loading settings…")}</p>}
          </div>
          {error && <p className="overlay-error" role="alert">{error}</p>}
        </section>
      </div>
    </main>
  );
}
