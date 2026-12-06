import { Fragment, useEffect, useState } from "react";

/**
 * External status bar slot. External processes write a short plain-text string through the
 * agent bridge and it appears here, to the left of the word count.
 *
 * This talks to Tauri directly instead of going through `./ipc` so the shared IPC module
 * stays untouched. Text is rendered as ordinary React children, so it is escaped by default;
 * no markup, styling or DOM can be injected from outside.
 */

interface StatusSlotItem {
  source: string;
  text: string;
}

const { invoke } = window.__TAURI__.core;
const desktop = window.__TAURI__.webviewWindow.getCurrentWebviewWindow();

export function ExternalStatus() {
  const [slots, setSlots] = useState<StatusSlotItem[]>([]);

  useEffect(() => {
    let live = true;
    // A failed read just leaves the slot empty; it must never disturb the editor.
    invoke<StatusSlotItem[]>("list_external_status")
      .then(items => { if (live) setSlots(items); })
      .catch(() => undefined);
    const unlisten = desktop.listen<StatusSlotItem[]>("external-status-changed", ({ payload }) => {
      if (live) setSlots(payload);
    });
    return () => {
      live = false;
      unlisten.then(stop => stop()).catch(() => undefined);
    };
  }, []);

  // No slots means no DOM at all, so the status bar looks exactly as it always did.
  if (slots.length === 0) return null;
  return (
    <span className="external-status">
      {slots.map((slot, index) => (
        <Fragment key={slot.source}>
          {index > 0 && <span className="external-status-sep">·</span>}
          <span className="external-status-item">{slot.text}</span>
        </Fragment>
      ))}
    </span>
  );
}
