
import { setLanguage, type Language } from "./i18n";
import type { Json } from "./ipc";

export interface Preferences {
  theme: "night" | "paper";
  font: "sans" | "serif" | "mono";
  text_size: number;
  leading: number;
  paragraph_spacing: "compact" | "comfortable" | "loose";
  width: "reading" | "full";
  wrap: boolean;
  autosave_ms: number;
  inherit_folder: boolean;
  language: Language;
}

export const defaultPrefs: Preferences = {
  theme: "night", font: "sans", text_size: 16, leading: 1.88,
  paragraph_spacing: "comfortable", width: "reading", wrap: true,
  autosave_ms: 650, inherit_folder: true, language: "zh",
};

export function updatePreference(prefs: Preferences, key: string, value: Json): Preferences {
  switch (key) {
    case "theme": return value === "night" || value === "paper" ? { ...prefs, theme: value } : prefs;
    case "font": return value === "sans" || value === "serif" || value === "mono" ? { ...prefs, font: value } : prefs;
    case "width": return value === "reading" || value === "full" ? { ...prefs, width: value } : prefs;
    case "paragraph_spacing":
      return value === "compact" || value === "comfortable" || value === "loose" ? { ...prefs, paragraph_spacing: value } : prefs;
    case "text_size":
      return typeof value === "number" && value >= 12 && value <= 36 ? { ...prefs, text_size: value } : prefs;
    case "leading":
      return typeof value === "number" && value >= 1.4 && value <= 2.5 ? { ...prefs, leading: value } : prefs;
    case "autosave_ms":
      return typeof value === "number" && value >= 150 && value <= 60000 ? { ...prefs, autosave_ms: value } : prefs;
    case "wrap": return typeof value === "boolean" ? { ...prefs, wrap: value } : prefs;
    case "inherit_folder": return typeof value === "boolean" ? { ...prefs, inherit_folder: value } : prefs;
    case "language": return value === "zh" || value === "en" ? { ...prefs, language: value } : prefs;
    default: return prefs;
  }
}

export function applyPreferences(prefs: Preferences) {
  const root = document.documentElement;
  root.dataset.theme = prefs.theme;
  root.dataset.font = prefs.font;
  root.dataset.width = prefs.width;
  root.dataset.paragraphs = prefs.paragraph_spacing;
  root.style.setProperty("--text-size", prefs.text_size + "px");
  root.style.setProperty("--leading", String(prefs.leading));
  setLanguage(prefs.language);
}
