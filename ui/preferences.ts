
import { useCallback, useRef, useState } from "react";
import { setLanguage, type Language } from "./i18n";
import { ipc, type Json } from "./ipc";
import { defaultShortcuts, readShortcuts, type Shortcuts } from "./shortcuts";

const uiScaleFactors = { compact: 0.9, standard: 1, comfortable: 1.15, large: 1.3 } as const;
export type UiScale = keyof typeof uiScaleFactors;
export type TrayClickAction = "main" | "quick";

export interface Preferences {
  theme: "night" | "paper" | "mist" | "sage";
  font: "sans" | "serif" | "mono";
  ui_scale: UiScale;
  text_size: number;
  leading: number;
  paragraph_spacing: "compact" | "comfortable" | "loose";
  width: "reading" | "full";
  wrap: boolean;
  typewriter: boolean;
  autosave_ms: number;
  inherit_folder: boolean;
  language: Language;
  restore_session: boolean;
  close_to_tray: boolean;
  tray_click_action: TrayClickAction;
  silent_empty_draft: boolean;
  default_folder: string | null;
  recent_documents: number[];
  shortcuts: Shortcuts;
}

export const defaultPrefs: Preferences = {
  theme: "night", font: "sans", ui_scale: "standard", text_size: 16, leading: 1.88,
  paragraph_spacing: "comfortable", width: "reading", wrap: true, typewriter: false,
  autosave_ms: 650, inherit_folder: true, language: "zh",
  restore_session: true, close_to_tray: true, tray_click_action: "main", silent_empty_draft: true,
  default_folder: null, recent_documents: [], shortcuts: defaultShortcuts,
};

export function updatePreference(prefs: Preferences, key: string, value: Json): Preferences {
  switch (key) {
    case "theme":
      return value === "night" || value === "paper" || value === "mist" || value === "sage"
        ? { ...prefs, theme: value } : prefs;
    case "font": return value === "sans" || value === "serif" || value === "mono" ? { ...prefs, font: value } : prefs;
    case "width": return value === "reading" || value === "full" ? { ...prefs, width: value } : prefs;
    case "ui_scale":
      return value === "compact" || value === "standard" || value === "comfortable" || value === "large"
        ? { ...prefs, ui_scale: value } : prefs;
    case "paragraph_spacing":
      return value === "compact" || value === "comfortable" || value === "loose" ? { ...prefs, paragraph_spacing: value } : prefs;
    case "text_size":
      return typeof value === "number" && value >= 12 && value <= 36 ? { ...prefs, text_size: value } : prefs;
    case "leading":
      return typeof value === "number" && value >= 1.4 && value <= 2.5 ? { ...prefs, leading: value } : prefs;
    case "autosave_ms":
      return typeof value === "number" && value >= 150 && value <= 60000 ? { ...prefs, autosave_ms: value } : prefs;
    case "wrap": return typeof value === "boolean" ? { ...prefs, wrap: value } : prefs;
    case "typewriter": return typeof value === "boolean" ? { ...prefs, typewriter: value } : prefs;
    case "inherit_folder": return typeof value === "boolean" ? { ...prefs, inherit_folder: value } : prefs;
    case "language": return value === "zh" || value === "en" ? { ...prefs, language: value } : prefs;
    case "tray_click_action": return value === "main" || value === "quick" ? { ...prefs, tray_click_action: value } : prefs;
    case "restore_session":
    case "close_to_tray":
    case "silent_empty_draft":
      return typeof value === "boolean" ? { ...prefs, [key]: value } : prefs;
    case "default_folder": return typeof value === "string" ? { ...prefs, default_folder: value } : prefs;
    case "shortcuts": return { ...prefs, shortcuts: readShortcuts(value) };
    case "recent_documents":
      return Array.isArray(value) ? { ...prefs, recent_documents: value.filter(
        (id): id is number => typeof id === "number" && Number.isSafeInteger(id) && id > 0,
      ) } : prefs;
    default: return prefs;
  }
}

export function applyPreferences(prefs: Preferences) {
  const root = document.documentElement;
  root.dataset.theme = prefs.theme;
  root.dataset.font = prefs.font;
  root.dataset.width = prefs.width;
  root.dataset.paragraphs = prefs.paragraph_spacing;
  root.style.setProperty("--ui-scale", String(uiScaleFactors[prefs.ui_scale]));
  root.style.setProperty("--text-size", prefs.text_size + "px");
  root.style.setProperty("--leading", String(prefs.leading));
  setLanguage(prefs.language);
}

export function parsePreferences(stored: Record<string, Json>) {
  return Object.entries(stored).reduce((prefs, [key, value]) => updatePreference(prefs, key, value), defaultPrefs);
}

export async function loadPreferences() {
  return parsePreferences(await ipc.listPrefs());
}

export function usePreferences(onReceive?: (next: Preferences) => void) {
  const [prefs, setPrefs] = useState(defaultPrefs);
  const currentPrefs = useRef(defaultPrefs);
  const writes = useRef(Promise.resolve());
  const pending = useRef(new Map<string, { value: Json }>());

  const receivePrefs = useCallback((next: Preferences) => {
    currentPrefs.current = next;
    applyPreferences(next);
    onReceive?.(next);
    setPrefs(next);
  }, [onReceive]);

  const syncPref = useCallback(({ key, value }: { key: string; value: Json }) => {
    const write = pending.current.get(key);
    if (!write || JSON.stringify(value) === JSON.stringify(write.value)) {
      receivePrefs(updatePreference(currentPrefs.current, key, value));
    }
  }, [receivePrefs]);

  async function changePreference<K extends keyof Preferences>(key: K, value: Preferences[K]) {
    const write = { value };
    pending.current.set(key, write);
    receivePrefs({ ...currentPrefs.current, [key]: value });
    const request = writes.current.then(() => ipc.setPref(key, value));
    writes.current = request.then(() => {}, () => {});
    try { await request; }
    catch (error) {
      if (pending.current.get(key) === write) {
        const stored = await loadPreferences();
        if (pending.current.get(key) === write) receivePrefs({ ...currentPrefs.current, [key]: stored[key] });
      }
      throw error;
    } finally {
      if (pending.current.get(key) === write) pending.current.delete(key);
    }
  }

  return { prefs, currentPrefs, receivePrefs, syncPref, changePreference };
}
