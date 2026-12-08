/**
 * WebView2's own browser shortcuts, claimed before the window's dispatcher sees them.
 *
 * Chromium keeps these alive in a WebView2 host — `F5`/`Ctrl+R` reload the page (discarding every
 * unsaved edit), `F3` opens the native find bar, `F7` turns on caret browsing — and the only way
 * to stop one is for the page's `keydown` to call `preventDefault()`. wry does expose
 * `AreBrowserAcceleratorKeysEnabled` (`WebViewBuilderExtWindows::with_browser_accelerator_keys`),
 * but tauri 2.12's `WebviewWindowBuilder` never forwards it, so on this dependency set the guard
 * has to live in the page.
 *
 * The listener runs in the capture phase so it is evaluated before `useHotkeys`, and it only ever
 * claims chords the window would not otherwise use: the editor window binds find, replace and
 * print itself, so those stay untouched there and are only blocked in the tool windows, which run
 * no shortcut dispatcher at all.
 */
import { physicalChord } from "./shortcut-chords";

/** Dangerous or useless in every window, safe to claim in the capture phase. */
const always = ["F3", "F5", "F7", "Ctrl+R", "Ctrl+Shift+R"];

/**
 * Browser find/history/print gestures that must never fall through to WebView2's native UI.
 *
 * Tool panels claim these upfront in the capture phase (they have no hotkey dispatcher, and the
 * settings shortcut recorder ignores `defaultPrevented`). The editor window instead calls
 * `isBrowserFallback` after its own dispatcher so user bindings (such as `Ctrl+F`, or a custom
 * binding on `Ctrl+G`) run first, while modal overlays and unbound chords still suppress Edge UI.
 */
const panels = ["Shift+F3", "Ctrl+F", "Ctrl+H", "Ctrl+G", "Ctrl+Shift+G", "Ctrl+P"];
const fallbackSet = new Set(panels);

/** True when an unhandled chord in the editor window would otherwise trigger native WebView2 UI. */
export function isBrowserFallback(chord: string): boolean {
  return fallbackSet.has(chord);
}

/** Claim the native browser gestures for this window; `panel` selects the stricter set. */
export function suppressBrowserAccelerators(panel: boolean): void {
  const blocked = new Set(panel ? [...always, ...panels] : always);
  window.addEventListener("keydown", event => {
    if (event.defaultPrevented || event.isComposing) return;
    if (blocked.has(physicalChord(event))) event.preventDefault();
  }, true);
}
