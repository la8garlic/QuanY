/**
 * Which panels are torn out right now.
 *
 * The host owns the answer — it docks and undocks panels as windows come and go — so this only
 * mirrors `list_aux_windows` and then follows the broadcast. The main editor uses it to decide
 * whether the paper-edge ruler has to step aside and whether the "back to one window" button has
 * any reason to exist.
 */
import { useEffect, useState } from "react";
import { ipc, listen, type AuxWindowsState } from "../ipc";

const none: AuxWindowsState = { directory: false, outline: false, reference_count: 0 };

export function useAuxWindows(): AuxWindowsState {
  const [state, setState] = useState<AuxWindowsState>(none);
  useEffect(() => {
    let live = true;
    void ipc.listAuxWindows().then(next => { if (live) setState(next); }).catch(() => {});
    const stop = listen("aux-windows-changed", next => { if (live) setState(next); });
    return () => {
      live = false;
      void stop.then(unlisten => unlisten(), () => {});
    };
  }, []);
  return state;
}

/** True while any panel at all is torn out, so the single-window reset is worth offering. */
export function hasAuxWindows(state: AuxWindowsState) {
  return state.directory || state.outline || state.reference_count > 0;
}
