/**
 * The pure reading view.
 *
 * The reader is an overlay over the same text, so switching into it and back is one scroll
 * position that has to survive the swap: the fraction of the way down the page, measured in
 * whichever surface is on screen, and re-applied to the other one on the next frame. That is
 * all this hook is — the reader component itself is lazy-loaded by `App`.
 */
import { useCallback, useRef } from "react";
import type { TabPool } from "../tabs";

export interface ReadingViewOptions {
  pool: { readonly current: TabPool | null };
  /** True while the reader is on screen. */
  reading: boolean;
  setReading(value: boolean): void;
  /** The reader has no find bar, so entering or leaving it closes one that is open. */
  setFind(value: null): void;
  /** Only a `.md` document has a reading view. */
  markdownActive: boolean;
}

export function useReadingView({ pool, reading, setReading, setFind, markdownActive }: ReadingViewOptions) {
  /** Fraction scrolled, kept across the swap so both surfaces land in the same place. */
  const scroll = useRef(0);

  /** Swap the hybrid editor for the pure reading view and back. */
  const toggle = useCallback(() => {
    const editor = pool.current;
    if (!editor || !markdownActive) return;
    if (!reading) {
      const scroller = editor.view.scrollDOM;
      const span = scroller.scrollHeight - scroller.clientHeight;
      scroll.current = span > 0 ? scroller.scrollTop / span : 0;
      setFind(null);
      setReading(true);
      return;
    }
    const reader = document.querySelector<HTMLElement>(".md-reader");
    if (reader) {
      const span = reader.scrollHeight - reader.clientHeight;
      scroll.current = span > 0 ? reader.scrollTop / span : 0;
    }
    setReading(false);
    requestAnimationFrame(() => {
      const scroller = editor.view.scrollDOM;
      scroller.scrollTop = scroll.current * Math.max(0, scroller.scrollHeight - scroller.clientHeight);
      editor.view.focus();
    });
  }, [markdownActive, pool, reading, setFind, setReading]);

  return { toggle, scroll };
}
