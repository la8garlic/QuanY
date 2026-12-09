/**
 * Printing needs the whole document laid out.
 *
 * CodeMirror only renders the viewport, so a print of a long draft would otherwise stop at the
 * fold. The editor is told its full content height for the duration of the print job and put
 * back exactly as it was afterwards; the scroll position never moves because the height is
 * restored before the next paint.
 *
 * A Markdown page prints as a page, not as source: `App` renders it into `#md-print-sheet`
 * before the dialog opens (and `print.css` shows that sheet instead of `.writing`), so this hook
 * only has to empty the sheet again once the job is over.
 */
import { useEffect, type RefObject } from "react";
import type { TabPool } from "../tabs";

export function usePrintExpand(pool: RefObject<TabPool | null>) {
  useEffect(() => {
    let savedScrollTop: number | null = null;
    const expand = () => {
      const current = pool.current;
      const view = current?.view;
      if (!current || !view) return;
      savedScrollTop = view.scrollDOM.scrollTop;
      current.clearBookmarkTimer();
      view.scrollDOM.dataset.printHeight = String(view.contentHeight);
      view.scrollDOM.style.height = view.contentHeight + "px";
      view.requestMeasure();
    };
    const restore = () => {
      const view = pool.current?.view;
      // The rendered sheet is only valid for the job that just finished.
      document.getElementById("md-print-sheet")?.replaceChildren();
      if (!view) return;
      const top = savedScrollTop;
      savedScrollTop = null;
      view.scrollDOM.style.height = "";
      if (top !== null) view.scrollDOM.scrollTop = top;
      view.requestMeasure();
      requestAnimationFrame(() => {
        if (top !== null) view.scrollDOM.scrollTop = top;
        delete view.scrollDOM.dataset.printHeight;
      });
    };
    window.addEventListener("beforeprint", expand);
    window.addEventListener("afterprint", restore);
    return () => {
      window.removeEventListener("beforeprint", expand);
      window.removeEventListener("afterprint", restore);
    };
  }, [pool]);
}
