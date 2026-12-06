import { useCallback, useLayoutEffect, useRef } from "react";

/**
 * A callback that always reads the latest closure without changing identity.
 *
 * Long-lived listeners (Tauri events, window keydown) are registered once; this keeps them
 * pointing at the newest handlers instead of re-subscribing on every render.
 */
export function useEvent<Args extends unknown[], Result>(handler: (...args: Args) => Result) {
  const committed = useRef(handler);
  useLayoutEffect(() => { committed.current = handler; });
  return useCallback((...args: Args) => committed.current(...args), []);
}
