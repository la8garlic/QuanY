import { Fragment, useEffect, useState } from "react";
import { ipc, listen, type StatusSlotItem } from "./ipc";

/**
 * External status bar slot. External processes write a short plain-text string through the
 * agent bridge and it appears here, to the left of the word count.
 *
 * The read and the change event both go through `./ipc`, so every backend call in the renderer
 * passes the same validated boundary. Text is rendered as ordinary React children, so it is
 * escaped by default; no markup, styling or DOM can be injected from outside.
 */
export function ExternalStatus() {
  const [slots, setSlots] = useState<StatusSlotItem[]>([]);

  useEffect(() => {
    let live = true;
    // A failed read just leaves the slot empty; it must never disturb the editor.
    ipc.listExternalStatus()
      .then(items => { if (live) setSlots(items); })
      .catch(() => undefined);
    const unlisten = listen("external-status-changed", payload => {
      if (live) setSlots(payload);
    });
    return () => {
      live = false;
      void unlisten.then(stop => stop(), () => undefined);
    };
  }, []);

  // No slots means no DOM at all, so the status bar looks exactly as it always did.
  if (slots.length === 0) return null;
  return (
    <span className="external-status">
      {slots.map((slot, index) => (
        <Fragment key={slot.source}>
          {index > 0 && <span className="external-status-sep">·</span>}
          <span className="external-status-item" title={slot.text}>{slot.text}</span>
        </Fragment>
      ))}
    </span>
  );
}
