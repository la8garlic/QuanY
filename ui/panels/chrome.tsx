/**
 * What the standalone outline window shares with the editor window.
 *
 * It is a full WebView with none of the editor's session, so it has to bring its own theme, its
 * own preferences and its own first-frame handshake — otherwise it would paint unstyled, or stay
 * hidden forever waiting for a signal nobody sends. Both live here, together with the 34px
 * draggable title bar.
 */
import { Pin, X } from "lucide-react";
import { useEffect, useState, type ReactNode } from "react";
import { t } from "../i18n";
import { desktop, ipc, listen } from "../ipc";
import { parsePreferences, usePreferences } from "../preferences";
import { loadThemes, watchThemes } from "../themes";

/** Preferences, themes and the first-frame signal, for a window that has no session bootstrap. */
export function usePanelChrome() {
  const preferences = usePreferences();
  const { receivePrefs, syncPref } = preferences;
  useEffect(() => {
    let live = true;
    void loadThemes().catch(() => {});
    const stopThemes = watchThemes();
    const stopPrefs = listen("prefs-changed", pref => { if (live) syncPref(pref); });
    void ipc.listPrefs().then(stored => { if (live) receivePrefs(parsePreferences(stored)); }).catch(() => {});
    // The host keeps the window hidden until this arrives, so it must be sent even on failure.
    void ipc.windowFirstFrame().catch(() => {});
    return () => {
      live = false;
      stopThemes();
      void stopPrefs.then(unlisten => unlisten(), () => {});
    };
  }, [receivePrefs, syncPref]);
  return preferences;
}

export interface PanelTitlebarProps {
  title: string;
  /** Extra buttons, placed before the pin and close buttons. */
  children?: ReactNode;
  close(): void;
}

/**
 * The minimal draggable title bar of the standalone outline window.
 *
 * Pinning is deliberately local: the host's own pin command is reserved for editor windows, so
 * this window pins itself through the window API and simply stays unpinned on a host that lacks it.
 */
export function PanelTitlebar({ title, children, close }: PanelTitlebarProps) {
  const [pinned, setPinned] = useState(false);
  const toggle = () => {
    const next = !pinned;
    try {
      void desktop.setAlwaysOnTop(next).then(() => setPinned(next)).catch(() => {});
    } catch { /* an older host cannot pin a panel; the button simply does nothing */ }
  };
  return (
    <header className="panel-titlebar" data-tauri-drag-region data-chrome>
      <span className="panel-title" title={title}>{title}</span>
      <span className="panel-actions">
        {children}
        <button type="button" className={"icon-button" + (pinned ? " selected" : "")}
          aria-pressed={pinned} title={pinned ? t("取消置顶", "Unpin") : t("置顶", "Pin")}
          aria-label={pinned ? t("取消置顶", "Unpin") : t("置顶", "Pin")} onClick={toggle}><Pin /></button>
        <button type="button" className="icon-button" title={t("关闭", "Close")} aria-label={t("关闭", "Close")}
          onClick={close}><X /></button>
      </span>
    </header>
  );
}

/** The shell the standalone outline window renders inside. */
export function PanelShell({ children }: { children: ReactNode }) {
  return <div className="panel-shell">{children}</div>;
}
