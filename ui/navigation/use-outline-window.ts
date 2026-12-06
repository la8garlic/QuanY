/**
 * Whether the standalone outline window is on screen right now.
 *
 * The host owns the answer — it opens, focuses and destroys that window — so this only mirrors
 * `is_outline_window_open` once and then follows the broadcast. The editor uses it to decide
 * whether the paper-edge ruler has to step aside and whether the "outline window" row in the
 * overflow menu is ticked.
 */
import { useEffect, useState } from "react";
import { ipc, listen } from "../ipc";

export function useOutlineWindow(): boolean {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    let live = true;
    void ipc.isOutlineWindowOpen().then(next => { if (live) setOpen(next); }).catch(() => {});
    const stop = listen("outline-window-changed", next => { if (live) setOpen(next); });
    return () => {
      live = false;
      void stop.then(unlisten => unlisten(), () => {});
    };
  }, []);
  return open;
}
