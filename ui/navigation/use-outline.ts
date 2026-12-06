/**
 * The document outline, derived once for every surface that shows it.
 *
 * The margin ruler, the floating card and the standalone outline window all need the same two
 * facts — the headings and which one the caret is inside — so they are computed here from the
 * body and the caret rather than in three places. Publishing to the torn-out outline panel is
 * part of the same hook, and costs nothing at all while that panel is closed.
 */
import { useEffect, useMemo, useSyncExternalStore } from "react";
import { parseOutline, type DocumentExtension, type OutlineItem } from "../formats";
import { ipc, type DocId } from "../ipc";
import type { ActiveBody } from "../tabs";

export interface OutlineState {
  items: readonly OutlineItem[];
  /** Index of the heading the caret sits under, or `-1` above the first one. */
  currentIndex: number;
}

const empty: OutlineState = { items: [], currentIndex: -1 };
/** Stable fallbacks: a new closure on every render would resubscribe on every render. */
const noSubscription = () => () => {};
const noBody = () => null;
const noCursor = () => 0;

export function useOutline(body: ActiveBody | null, format: DocumentExtension): OutlineState {
  const doc = useSyncExternalStore(body?.subscribeBody ?? noSubscription, body?.getBody ?? noBody);
  const cursor = useSyncExternalStore(body?.subscribeCursor ?? noSubscription, body?.getCursorPos ?? noCursor);
  return useMemo(() => {
    if (!doc) return empty;
    const items = parseOutline(doc, format);
    if (!items.length) return empty;
    // Binary search for the last heading at or before the caret.
    let low = 0, high = items.length;
    while (low < high) {
      const middle = (low + high) >>> 1;
      if (items[middle]!.pos <= cursor) low = middle + 1;
      else high = middle;
    }
    return { items, currentIndex: low - 1 };
  }, [doc, format, cursor]);
}

/**
 * Mirror the outline into the host's cache while the standalone outline window exists.
 *
 * The window is a separate WebView and cannot read this DOM, so the newest headings are pushed
 * to the host and broadcast from there. With no outline window open nothing is sent at all.
 */
export function usePublishOutline(outline: OutlineState, docId: DocId | null, enabled: boolean) {
  const { items, currentIndex } = outline;
  useEffect(() => {
    if (!enabled || docId === null) return;
    const timer = window.setTimeout(() => {
      void ipc.publishOutline(docId, items.map(item => ({ level: item.level, title: item.title, line: item.line })), currentIndex)
        .catch(() => { /* the panel went away between the debounce and the call */ });
    }, 150);
    return () => clearTimeout(timer);
  }, [items, currentIndex, docId, enabled]);
}
