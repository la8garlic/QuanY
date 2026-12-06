
/**
 * Dynamic theme engine.
 *
 * The four built-in themes are still declared in `style.css`, so the very first frame is
 * painted without waiting for the host. As soon as the resolved list arrives, `applyTheme`
 * writes every token as a CSS custom property, which makes an arbitrary JSON theme look
 * exactly like a built-in one.
 *
 * `data-theme-mode` replaces every hard-coded `theme === "night"` check, and `data-theme-rev`
 * lets Mermaid / ECharts notice that the JSON behind the same id was edited and reloaded.
 */
import { ipc, listen, type ResolvedTheme, type ThemeListing } from "./ipc";

/** Theme token → CSS custom property. The host validates every value against a whitelist. */
const COLOR_VARS: Record<string, string> = {
  canvas: "--canvas", chrome: "--chrome", ink: "--ink", muted: "--muted", subtle: "--subtle",
  line: "--line", border: "--border", hover: "--hover", tab: "--tab", panel: "--panel",
  accent: "--accent", accent_soft: "--accent-soft", draft: "--draft", saved: "--saved",
  error: "--error", format_md_ink: "--format-md-ink", format_md_bg: "--format-md-bg",
  format_txt_ink: "--format-txt-ink", format_txt_bg: "--format-txt-bg",
};

const SYNTAX_VARS: Record<string, string> = {
  keyword: "--hl-keyword", keyword_decl: "--hl-keyword-decl", string: "--hl-string",
  number: "--hl-number", function: "--hl-function", type: "--hl-type", variable: "--hl-variable",
  tag: "--hl-tag", meta: "--hl-meta", comment: "--hl-comment", addition: "--hl-addition",
  deletion: "--hl-deletion",
};

const CHART_VARS = ["--chart-1", "--chart-2", "--chart-3", "--chart-4", "--chart-5", "--chart-6", "--chart-7", "--chart-8"];

/** Fallbacks for a preference that points at a theme the user has since deleted. */
const FALLBACK_LIGHT = "paper";
const FALLBACK_DARK = "night";

let registry: ResolvedTheme[] = [];
let listing: ThemeListing | null = null;
let revision = 0;
let activeId = "";
let loading: Promise<ThemeListing> | null = null;
/** Renderer surfaces (charts, diagrams) that must repaint when the palette is rewritten. */
const themeListeners = new Set<(themeId: string) => void>();

/**
 * Follow palette changes without observing DOM attributes.
 *
 * Every write goes through [`applyThemeById`], which rewrites all tokens and then bumps the
 * revision, so this fires only after the new palette is fully readable — a listener may call
 * `getComputedStyle` and see the new values. Callers that need the mode or the revision should
 * re-read them rather than trusting the id alone.
 */
export function subscribeThemeChange(receive: (themeId: string) => void) {
  themeListeners.add(receive);
  return () => { themeListeners.delete(receive); };
}

function announce(themeId: string) {
  for (const receive of themeListeners) receive(themeId);
}

export function installedThemes(): ResolvedTheme[] { return registry; }
export function themeListing(): ThemeListing | null { return listing; }
export function themeRevision(): number { return revision; }
export function currentMode(): "light" | "dark" {
  return document.documentElement.dataset.themeMode === "dark" ? "dark" : "light";
}

export function findTheme(id: string): ResolvedTheme | undefined {
  return registry.find(theme => theme.id === id);
}

/** Write one resolved theme onto the document. Safe to call repeatedly. */
export function applyTheme(theme: ResolvedTheme) {
  const root = document.documentElement;
  root.dataset.theme = theme.id;
  root.dataset.themeMode = theme.mode;
  root.style.colorScheme = theme.mode;
  for (const [token, variable] of Object.entries(COLOR_VARS)) {
    const value = theme.colors[token];
    if (value) root.style.setProperty(variable, value);
  }
  for (const [token, variable] of Object.entries(SYNTAX_VARS)) {
    const value = theme.syntax[token];
    if (value) root.style.setProperty(variable, value);
  }
  CHART_VARS.forEach((variable, index) => {
    const value = theme.chart[index];
    if (value) root.style.setProperty(variable, value);
  });
  activeId = theme.id;
  // Bumped last so a listener that reads the variables already sees the new palette.
  revision += 1;
  root.dataset.themeRev = String(revision);
}

/**
 * Apply the theme a preference names. Before the host answers, the stylesheet's own
 * `[data-theme]` block is the zero-flicker fallback, so nothing is written here.
 * A theme that disappeared from disk falls back to a built-in of the same mode.
 */
export function applyThemeById(id: string): ResolvedTheme | null {
  if (!registry.length) {
    document.documentElement.dataset.theme = id;
    announce(id);
    return null;
  }
  const wanted = findTheme(id);
  if (wanted) {
    applyTheme(wanted);
    announce(wanted.id);
    return wanted;
  }
  const fallback = findTheme(currentMode() === "dark" ? FALLBACK_DARK : FALLBACK_LIGHT) ?? registry[0];
  if (!fallback) return null;
  applyTheme(fallback);
  announce(fallback.id);
  return fallback;
}

/** The id currently painted, which may differ from the preference after a fallback. */
export function activeThemeId(): string { return activeId; }

function adopt(next: ThemeListing): ThemeListing {
  listing = next;
  registry = next.themes;
  applyThemeById(activeId || document.documentElement.dataset.theme || FALLBACK_LIGHT);
  return next;
}

/** Load the theme list once. Repeat calls share the first request. */
export function loadThemes(force = false): Promise<ThemeListing> {
  if (force || !loading) loading = ipc.listThemes().then(adopt);
  return loading;
}

/** Rescan on the host, which also broadcasts `themes-changed` to every window. */
export async function reloadThemes(): Promise<ThemeListing> {
  const next = await ipc.reloadThemes();
  loading = Promise.resolve(next);
  return adopt(next);
}

/**
 * Follow hot reloads. The listener re-applies the active theme, so a JSON edit shows up
 * in every window without touching preferences.
 */
export function watchThemes(receive?: (next: ThemeListing) => void) {
  const stop = listen("themes-changed", next => {
    loading = Promise.resolve(next);
    adopt(next);
    receive?.(next);
  });
  return () => { void stop.then(unlisten => unlisten(), () => {}); };
}
