/**
 * Printing needs the whole document laid out.
 *
 * CodeMirror only renders the viewport, so a print of a long draft would otherwise stop at the
 * fold. The editor is told its full content height for the duration of the print job and put
 * back exactly as it was afterwards; the scroll position never moves because the height is
 * restored before the next paint.
 */
import { useEffect, type RefObject } from "react";
import type { TabPool } from "../tabs";

export function usePrintExpand(pool: RefObject<TabPool | null>) {
  useEffect(() => {
    const expand = () => {
      const view = pool.current?.view;
      if (!view) return;
      view.scrollDOM.dataset.printHeight = String(view.contentHeight);
      view.scrollDOM.style.height = view.contentHeight + "px";
      view.requestMeasure();
    };
    const restore = () => {
      const view = pool.current?.view;
      if (!view) return;
      delete view.scrollDOM.dataset.printHeight;
      view.scrollDOM.style.height = "";
      view.requestMeasure();
    };
    window.addEventListener("beforeprint", expand);
    window.addEventListener("afterprint", restore);
    return () => {
      window.removeEventListener("beforeprint", expand);
      window.removeEventListener("afterprint", restore);
    };
  }, [pool]);
}
