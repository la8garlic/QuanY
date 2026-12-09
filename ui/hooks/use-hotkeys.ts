/**
 * The window's key dispatcher.
 *
 * It is a priority chain, and the order is the behaviour: composition and default-prevented
 * events first, then the delete confirmation (which owns every key while it is up), then F11,
 * then the full-window panels that swallow input, then Escape unwinding the overlay stack, then
 * the rebindable shortcuts, then the fixed gestures that are not shortcuts at all (Alt+arrow,
 * Alt+digit for tabs, Ctrl+± and Ctrl+Shift+0 for text size, the page-key passthrough in the
 * read-only view).
 *
 * Keeping it in one function is deliberate: splitting it per surface is how two features end up
 * both claiming Escape.
 */
import { useCallback, useEffect, useRef } from "react";
import type { TabId, WindowSession } from "../ipc";
import type { Preferences } from "../preferences";
import { isBrowserFallback } from "../browser-accelerators";
import { chordKey, physicalChord, shortcutAction, type ShortcutAction } from "../shortcuts";
import { page } from "../writing";
import type { TabPool } from "../tabs";
import type { OverlayStack } from "./use-overlay-stack";

export interface HotkeyOptions {
  /** No shortcuts before the first snapshot arrives. */
  layout: WindowSession | null;
  /** Read during dispatch, never captured, so a rebind is live immediately. */
  currentPrefs: { readonly current: Preferences };
  overlays: OverlayStack;
  /** The shortcut-bound actions, already closed over the current window state. */
  actions: Record<ShortcutAction, () => void>;
  pool: { readonly current: TabPool | null };
  host: { readonly current: HTMLDivElement | null };
  /** Text zoom, driven by Ctrl+±/0 and the wheel. */
  zoom: { current: (delta: number | "reset") => void };
  toggleFocusMode(): void;
  openAdjacent(direction: number): void;
  activate(tabId: TabId): void;
  /** Optional override for Ctrl+P (falls back to `window.print()`). */
  print?: () => void;
}

export function useHotkeys(options: HotkeyOptions) {
  const committed = useRef(options);
  committed.current = options;

  const dispatch = useCallback((event: KeyboardEvent) => {
    const { layout, currentPrefs, overlays, actions, pool, host, zoom, toggleFocusMode, openAdjacent, activate, print } = committed.current;
    if (event.isComposing || event.defaultPrevented || !layout) return;
    const key = event.key.toLowerCase();
    if (overlays.deleteTarget || overlays.defaultAppOpen) {
      if (isBrowserFallback(physicalChord(event))) event.preventDefault();
      return;
    }
    const action = shortcutAction(event, currentPrefs.current.shortcuts);
    if (!action && key === "f11" && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey) {
      event.preventDefault();
      toggleFocusMode();
      return;
    }
    // The layout panel owns a text field, so it takes Esc itself and swallows everything else.
    if (overlays.control === "layouts") {
      if (key === "escape") { event.preventDefault(); overlays.closeControl(); }
      else if (isBrowserFallback(physicalChord(event))) event.preventDefault();
      return;
    }
    if (overlays.control && overlays.control !== "snapshots") {
      if (action) {
        event.preventDefault();
        // Ctrl+K closes the very hub it opened; the outline window and the settings window are
        // ordinary toggles that keep working while a full-window panel is up.
        if (action === "palette" || action === "settings" || action === "folderSearch" || action === "outlineWindow") actions[action]();
      } else if (isBrowserFallback(physicalChord(event))) {
        event.preventDefault();
      }
      return;
    }
    if (key === "escape") {
      overlays.escape();
      return;
    }
    if (action) { event.preventDefault(); actions[action](); return; }
    if (event.altKey && !event.ctrlKey && !event.shiftKey && !event.metaKey && !overlays.control && !overlays.menu && !overlays.find
      && overlays.renaming === null && (event.key === "ArrowLeft" || event.key === "ArrowRight")) {
      event.preventDefault();
      openAdjacent(event.key === "ArrowLeft" ? -1 : 1);
      return;
    }
    // Alt+1…9 switches tabs. Ctrl+1…6 / Ctrl+0 deliberately stay free for Markdown heading
    // levels, which the editor's own keymap consumes before this window handler sees them.
    // The key token rather than `key` or `code` is used so Shift/layout variations still address
    // the same slot, and a synthetic event with no `code` still resolves it.
    const token = chordKey(event);
    if (event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && /^[1-9]$/.test(token)
      && !overlays.control && !overlays.menu && !overlays.find && overlays.renaming === null) {
      event.preventDefault();
      const tab = layout.tabs[Number(token) - 1];
      if (tab) activate(tab.tab_id);
      return;
    }
    if (!event.ctrlKey || event.altKey || event.metaKey) {
      if (key === " " && host.current!.contains(event.target as Node) && page(pool.current!.view, event.shiftKey)) event.preventDefault();
      else if (isBrowserFallback(physicalChord(event))) event.preventDefault();
      return;
    }
    // Ctrl+P prints instead of opening WebView2's own preview, which no longer exists — see
    // `browser-accelerators.ts`. It stays out of `actions` because nothing else rebinds it.
    if (token === "P" && !event.shiftKey) {
      event.preventDefault();
      if (print) print();
      else window.print();
      return;
    }
    if (key === "+" || key === "=" || key === "-") {
      event.preventDefault();
      zoom.current(key === "-" ? -1 : 1);
    } else if (token === "0" && event.shiftKey) {
      // Reset moved off Ctrl+0, which now clears a Markdown heading in the editor.
      event.preventDefault();
      zoom.current("reset");
    } else if (isBrowserFallback(physicalChord(event))) {
      event.preventDefault();
    }
  }, []);

  useEffect(() => {
    const key = (event: KeyboardEvent) => dispatch(event);
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [dispatch]);
}

/** Zoom keeps the whole window in step: the editor, the title bar and the preferences store. */
export function useZoom(options: {
  currentPrefs: { readonly current: Preferences };
  receivePrefs(next: Preferences): void;
  changePreference<K extends keyof Preferences>(key: K, value: Preferences[K]): Promise<void>;
  defaultValue: number;
  run(action: () => Promise<unknown>): void;
}) {
  const { currentPrefs, receivePrefs, changePreference, defaultValue, run } = options;
  const timer = useRef<number | undefined>(undefined);
  const zoom = useRef<(delta: number | "reset") => void>(() => {});
  zoom.current = delta => {
    const current = currentPrefs.current.text_size;
    const size = delta === "reset" ? defaultValue : Math.max(12, Math.min(36, current + delta));
    if (current === size) return;
    receivePrefs({ ...currentPrefs.current, text_size: size });
    clearTimeout(timer.current);
    timer.current = window.setTimeout(() => run(() => changePreference("text_size", currentPrefs.current.text_size)), 140);
  };
  useEffect(() => {
    const wheel = (event: WheelEvent) => {
      if (!event.ctrlKey || !event.deltaY) return;
      event.preventDefault();
      zoom.current(event.deltaY > 0 ? -1 : 1);
    };
    window.addEventListener("wheel", wheel, { passive: false });
    return () => window.removeEventListener("wheel", wheel);
  }, []);
  useEffect(() => () => clearTimeout(timer.current), []);
  return zoom;
}
