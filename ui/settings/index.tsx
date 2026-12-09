
import { Info, Keyboard, Palette, PanelTop, Plug, X } from "lucide-react";
import { useEffect, useLayoutEffect, useCallback, useRef, useState, type KeyboardEvent } from "react";
import "../styles/settings.css";
import { errorText, t } from "../i18n";
import { desktop, ipc, listen, type DefaultAppStatus, type LegacyScanReport, type RuntimeInfo, type StandbySettings, type SystemFont, type ThemeListing } from "../ipc";
import { loadPreferences, usePreferences, type Preferences } from "../preferences";
import { defaultShortcuts, isAssignable, physicalChord, shortcutActions, type ShortcutAction } from "../shortcuts";
import { loadThemes, watchThemes } from "../themes";
import { DefaultAppDialog } from "../components/default-app-dialog";
import { AboutSection, type ReleaseState } from "./about";
import { AppearanceSection } from "./appearance";
import { IntegrationsSection } from "./integrations";
import { ShortcutsSection, type GlobalKey } from "./shortcuts";
import { WindowsSection } from "./windows";

export type Section = "appearance" | "windows" | "shortcuts" | "integrations" | "about";
type RecordKey = ShortcutAction | GlobalKey;

/** The settings window is its own entry, so closing it is a window call, not a route change. */
function closeSettings(report: (message: string) => void) {
  void desktop.close().catch(error => report(errorText(error)));
}

/**
 * The settings window.
 *
 * This shell owns the window's state — the runtime facts, the standby bindings, the theme list,
 * the font list, the update state, the license corpus and the one active recorder — and the five
 * sections below only render it. Splitting the state from the panels is what keeps a theme
 * reload from touching the shortcut list. The integrations panel loads its own external facts
 * when it is first opened, so nothing about pipes or MCP runs while the other tabs are shown.
 */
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
  const [association, setAssociation] = useState<DefaultAppStatus | null>(null);
  const [defaultAppOpen, setDefaultAppOpen] = useState(false);
  /** The legacy sweep's result and its extra folders live here so a tab switch keeps them. */
  const [legacyReport, setLegacyReport] = useState<LegacyScanReport | null>(null);
  const [legacyDirs, setLegacyDirs] = useState<string[]>([]);
  /** Mirrors the editor window: one in-flight read, and a mount flag so a late answer is dropped. */
  const associationReading = useRef(false);
  const associationAlive = useRef(true);

  /** Read-only, exactly like the editor window: only the dialog's confirm writes the registry. */
  const refreshAssociation = useCallback(async () => {
    if (associationReading.current) return;
    associationReading.current = true;
    try {
      const value = await ipc.getDefaultAppStatus();
      // The window may be gone by the time the registry answers; writing state then warns React.
      if (associationAlive.current) setAssociation(value);
    } catch {
      // A failed read keeps the last answer so the row's summary never flickers.
    } finally {
      associationReading.current = false;
    }
  }, []);

  // The settings window is often left open while the user fixes the binding in Windows, so it
  // refreshes on focus exactly like the editor does.
  useEffect(() => {
    associationAlive.current = true;
    const read = () => { void refreshAssociation(); };
    read();
    window.addEventListener("focus", read);
    return () => {
      associationAlive.current = false;
      window.removeEventListener("focus", read);
    };
  }, [refreshAssociation]);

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
        if (change.key === "hotkey_main") refresh();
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
      // A modal surface owns Escape while it is up: the dialog closes itself, never this window.
      if (defaultAppOpen || document.querySelector("dialog[open]")) return;
      event.preventDefault();
      if (recording === null) closeSettings(setError);
      else if (!busy) record(null);
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [recording, busy, defaultAppOpen]);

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
    const global = recording === "hotkey_main";
    if (!isAssignable(chord, global)) {
      setError(t("请选择带修饰键的组合键或可用功能键，避开系统和编辑保留键。", "Choose a modified shortcut or an available function key. System and editing keys are reserved."));
      return;
    }
    if (shortcutActions.some(action => action !== recording && prefs.shortcuts[action] === chord)
      || (recording !== "hotkey_main" && standby?.bindings.main.key === chord)) {
      setError(t("该组合键已分配给其他操作。", "That shortcut is already assigned."));
      return;
    }
    run(async () => {
      if (recording === "hotkey_main") await ipc.setPref(recording, chord);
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
    integrations: { label: t("集成与扩展", "Integrations"), icon: Plug },
    about: { label: t("关于与更新", "About & updates"), icon: Info },
  };
  const settingsTitle = t("设置中心", "Settings");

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
            {!loaded ? <p className="settings-help">{t("正在读取设置…", "Loading settings…")}</p>
              : section === "appearance" ? <AppearanceSection prefs={prefs} change={changeTo} busy={busy} run={run}
                themes={themes} setThemes={setThemes} themeNotice={themeNotice} setThemeNotice={setThemeNotice}
                fonts={fonts} fontsLoading={fontsLoading} readFonts={readFonts} />
              : section === "windows" ? <WindowsSection prefs={prefs} change={changeTo} busy={busy} run={run}
                info={info} folder={folder} setFolder={setFolder}
                association={association} openDefaultApp={() => setDefaultAppOpen(true)} />
              : section === "shortcuts" ? <ShortcutsSection prefs={prefs} change={changeTo} busy={busy} run={run}
                info={info} standby={standby} setStandby={setStandby} recording={recording} record={record}
                clearError={() => setError("")} resetKeys={resetKeys} goToLegacyCleanup={() => setSection("about")} />
              : section === "integrations" ? <IntegrationsSection busy={busy} run={run} />
              : <AboutSection info={info} busy={busy} release={release} setRelease={setRelease}
                showLicenses={showLicenses} licenses={licenses} notices={notices} run={run}
                legacy={{
                  info, busy, run, report: legacyReport, setReport: setLegacyReport,
                  dirs: legacyDirs, setDirs: setLegacyDirs,
                  onChanged: () => {
                    void ipc.standbySettings().then(setStandby).catch(() => {});
                    void refreshAssociation();
                  },
                }} />}
          </div>
          {error && <p className="overlay-error" role="alert">{error}</p>}
        </section>
      </div>
      {defaultAppOpen && <DefaultAppDialog
        status={association}
        suppressHint={prefs.suppress_default_app_hint}
        onRefresh={refreshAssociation}
        onSetSuppressHint={suppress => change("suppress_default_app_hint", suppress)}
        onApply={async (txt, md) => {
          const result = await ipc.applyDefaultApps(txt, md);
          setAssociation(result.status);
          return result;
        }}
        close={() => setDefaultAppOpen(false)} />}
    </main>
  );
}
