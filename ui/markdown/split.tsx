/**
 * The right half of 左右对照: a live preview pinned beside the honest source.
 *
 * The pane subscribes to the body itself, so typing never re-renders the whole window; it also
 * owns the 4px divider (drag or arrow keys, clamped to 30%–70%, remembered across sessions) and
 * the two-way scroll bridge.
 *
 * The bridge is deliberately dumb and guarded: it maps scroll *fraction*, never line numbers,
 * and a 120ms mutex stops the two scroll events from chasing each other.
 */
import {
  useCallback, useEffect, useRef, useState, useSyncExternalStore,
  type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent,
} from "react";
import { t } from "../i18n";
import type { DocId } from "../ipc";
import type { TabPool } from "../tabs";
import { MarkdownPreview } from "./preview";

const RATIO_KEY = "quany.md-split-ratio";
const MIN_RATIO = 0.3;
const MAX_RATIO = 0.7;
const DEFAULT_RATIO = 0.5;
/** Long enough to swallow the programmatic scroll our own sync just caused. */
const SYNC_LOCK_MS = 120;
const KEY_STEP = 0.02;

const clampRatio = (value: number) => Math.min(MAX_RATIO, Math.max(MIN_RATIO, value));

/** The remembered split, 30%–70%; anything else falls back to an even split. */
export function readSplitRatio(): number {
  try {
    const stored = Number(window.localStorage.getItem(RATIO_KEY));
    return Number.isFinite(stored) && stored >= MIN_RATIO && stored <= MAX_RATIO ? stored : DEFAULT_RATIO;
  } catch {
    return DEFAULT_RATIO;
  }
}

export function writeSplitRatio(value: number) {
  try { window.localStorage.setItem(RATIO_KEY, String(clampRatio(value))); } catch { /* private mode */ }
}

function scrollSpan(node: HTMLElement) {
  return Math.max(0, node.scrollHeight - node.clientHeight);
}

function fractionOf(node: HTMLElement) {
  const span = scrollSpan(node);
  return span > 0 ? node.scrollTop / span : 0;
}

export interface MarkdownSplitProps {
  editor: TabPool;
  docId: DocId | null;
}

export function MarkdownSplit({ editor, docId }: MarkdownSplitProps) {
  const divider = useRef<HTMLDivElement | null>(null);
  const pane = useRef<HTMLDivElement | null>(null);
  const workspace = useRef<HTMLElement | null>(null);
  const ratio = useRef(readSplitRatio());
  const [dragging, setDragging] = useState(false);
  /** Which side moved last; the other side ignores the echo for a moment. */
  const lock = useRef<"editor" | "preview" | null>(null);
  const lockTimer = useRef<number | undefined>(undefined);
  const aligned = useRef(false);
  const bodyCache = useRef<{ source: unknown; text: string }>({ source: null, text: "" });

  const body = useSyncExternalStore(editor.subscribeBody, () => {
    const source = editor.getBody();
    if (bodyCache.current.source !== source) {
      bodyCache.current = { source, text: source ? String(source) : "" };
    }
    return bodyCache.current.text;
  });

  const take = (side: "editor" | "preview") => {
    lock.current = side;
    window.clearTimeout(lockTimer.current);
    lockTimer.current = window.setTimeout(() => { lock.current = null; }, SYNC_LOCK_MS);
  };

  useEffect(() => () => window.clearTimeout(lockTimer.current), []);

  // The divider owns the remembered width; it writes the CSS variable the flex row reads.
  useEffect(() => {
    const host = divider.current?.parentElement;
    if (!host) return;
    workspace.current = host;
    host.style.setProperty("--split-ratio", String(ratio.current));
  }, []);

  /** Editor → preview: follows the source pane's reading position. */
  useEffect(() => {
    const scroller = editor.view.scrollDOM;
    const onScroll = () => {
      const preview = pane.current;
      if (!preview || lock.current === "preview") return;
      const target = fractionOf(scroller) * scrollSpan(preview);
      // An echo of our own write is not a user scroll; never take the lock for it.
      if (Math.abs(preview.scrollTop - target) < 1) return;
      take("editor");
      preview.scrollTop = target;
    };
    scroller.addEventListener("scroll", onScroll, { passive: true });
    return () => scroller.removeEventListener("scroll", onScroll);
  }, [editor]);

  /** Preview → editor: dragging the right pane moves the source under the same anchor. */
  const onPreviewScroll = () => {
    const preview = pane.current;
    if (!preview || lock.current === "editor") return;
    const scroller = editor.view.scrollDOM;
    const target = fractionOf(preview) * scrollSpan(scroller);
    if (Math.abs(scroller.scrollTop - target) < 1) return;
    take("preview");
    scroller.scrollTop = target;
  };

  // The first paint happens after the 180ms debounce, so alignment waits for it.
  const alignFromEditor = useCallback(() => {
    const preview = pane.current;
    if (!preview) return;
    const target = Math.max(0, Math.min(1, fractionOf(editor.view.scrollDOM))) * scrollSpan(preview);
    if (Math.abs(preview.scrollTop - target) < 1) return;
    take("editor");
    preview.scrollTop = target;
  }, [editor]);

  const handleRendered = useCallback(() => {
    if (aligned.current) return;
    aligned.current = true;
    alignFromEditor();
  }, [alignFromEditor]);

  const applyRatio = (next: number) => {
    ratio.current = clampRatio(next);
    workspace.current?.style.setProperty("--split-ratio", String(ratio.current));
  };

  const startDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    const handle = event.currentTarget;
    const host = handle.parentElement;
    if (!host) return;
    workspace.current = host;
    handle.setPointerCapture(event.pointerId);
    setDragging(true);
    const move = (moveEvent: PointerEvent) => {
      const rect = host.getBoundingClientRect();
      if (!rect.width) return;
      applyRatio((moveEvent.clientX - rect.left) / rect.width);
    };
    const finish = () => {
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", finish);
      handle.removeEventListener("pointercancel", finish);
      if (handle.hasPointerCapture(event.pointerId)) handle.releasePointerCapture(event.pointerId);
      setDragging(false);
      writeSplitRatio(ratio.current);
      editor.view.requestMeasure();
      // Both columns just changed width, so the same reading fraction maps to new pixels.
      alignFromEditor();
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", finish);
    handle.addEventListener("pointercancel", finish);
  };

  const onDividerKey = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    applyRatio(ratio.current + (event.key === "ArrowRight" ? KEY_STEP : -KEY_STEP));
    writeSplitRatio(ratio.current);
    editor.view.requestMeasure();
    alignFromEditor();
  };

  return (
    <>
      <div ref={divider} className={"md-split-divider" + (dragging ? " dragging" : "")}
        role="separator" aria-orientation="vertical" aria-label={t("调整左右宽度", "Resize panes")}
        tabIndex={0} onPointerDown={startDrag} onKeyDown={onDividerKey} />
      <div className="md-split-pane">
        <MarkdownPreview className="md-split-preview" body={body} docId={docId} debounceMs={180}
          scrollerRef={pane} onScroll={onPreviewScroll} onRendered={handleRendered} />
      </div>
    </>
  );
}
