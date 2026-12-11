/**
 * The document outline, derived once for every surface that shows it.
 *
 * The margin ruler, the floating card and the standalone outline window all need the same two
 * facts — the headings and which one the caret is inside — so they are computed here from the
 * body and the caret rather than in three places. Publishing to the torn-out outline panel is
 * part of the same hook, and costs nothing at all while that panel is closed.
 */
import { useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from "react";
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

export function useOutline(body: ActiveBody | null, format: DocumentExtension, enabled = true): OutlineState {
  // A closed surface must not listen to the pump at all: every keystroke (debounced to 130ms)
  // and every cross-line caret move would otherwise re-render the whole shell. Passing `null`
  // down hands both subscriptions the stable no-ops below, so nothing is registered and the
  // snapshots stay referentially stable. Flipping `enabled` back on swaps the subscribe
  // functions, which makes `useSyncExternalStore` resubscribe and re-read the store before the
  // first effect runs — the current document and caret are picked up immediately.
  const source = enabled ? body : null;
  const doc = useSyncExternalStore(source?.subscribeBody ?? noSubscription, source?.getBody ?? noBody);
  const cursor = useSyncExternalStore(source?.subscribeCursor ?? noSubscription, source?.getCursorPos ?? noCursor);
  const items = useMemo(() => doc ? parseOutline(doc, format) : empty.items, [doc, format]);
  const currentIndex = useMemo(() => {
    if (!items.length) return -1;
    let low = 0, high = items.length;
    while (low < high) {
      const middle = (low + high) >>> 1;
      if (items[middle]!.pos <= cursor) low = middle + 1;
      else high = middle;
    }
    return low - 1;
  }, [items, cursor]);
  return items.length ? { items, currentIndex } : empty;
}

/**
 * Mirror the outline into the host's cache while the standalone outline window exists.
 *
 * The window is a separate WebView and cannot read this DOM, so the newest headings are pushed
 * to the host and broadcast from there. With no outline window open nothing is sent at all.
 *
 * Every editor window hears `outline-window-changed`, so a background window with an empty draft
 * would happily publish its blank outline over the focused window's one. Two rules close that
 * hole: the debounced push only runs while this document actually has the focus, and regaining
 * focus publishes at once with `force`, which also tells the host who the active editor is.
 *
 * `publishNow` is stable and works even while the panel is closed, so the caller can seed the
 * cache synchronously right before opening the panel and its very first frame already shows the
 * document title and every heading.
 */
export function usePublishOutline(
  outline: OutlineState,
  docId: DocId | null,
  docTitle: string,
  enabled: boolean,
) {
  const { items, currentIndex } = outline;
  const itemsSignature = useMemo(() => JSON.stringify(items.map(item => [item.level, item.pos, item.title])), [items]);
  const latest = useRef({ items, currentIndex, docId, docTitle, itemsSignature });
  latest.current = { items, currentIndex, docId, docTitle, itemsSignature };
  const lastPublished = useRef("");

  const publishNow = useCallback((force = false) => {
    const snapshot = latest.current;
    if (snapshot.docId === null) return;
    const signature = JSON.stringify([snapshot.docId, snapshot.docTitle, snapshot.currentIndex, snapshot.itemsSignature]);
    if (!force && signature === lastPublished.current) return;
    lastPublished.current = signature;
    void ipc.publishOutline(
      snapshot.docId,
      snapshot.docTitle,
      snapshot.items.map(item => ({ level: item.level, title: item.title, line: item.line })),
      snapshot.currentIndex,
      force,
    ).catch(() => { /* the window went away between the call and the answer */ });
  }, []);

  useEffect(() => {
    if (!enabled || docId === null) return;
    const onFocus = () => publishNow(true);
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [docId, enabled, publishNow]);

  useEffect(() => {
    if (!enabled || docId === null) return;
    // The host already rejects non-active editors when `force` is false, so we do NOT gate on
    // `document.hasFocus()` here: clicking an item inside the standalone outline window moves the
    // editor's caret while the outline window itself holds OS focus, and that active heading still
    // needs to publish back immediately.
    const timer = window.setTimeout(() => publishNow(false), 120);
    return () => {
      clearTimeout(timer);
    };
  }, [itemsSignature, currentIndex, docId, docTitle, enabled, publishNow]);

  return publishNow;
}
