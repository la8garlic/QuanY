/**
 * Scrolling the pure reading view by source line.
 *
 * The reader renders one long page whose headings carry `data-source-line`, written by
 * `renderMarkdown` from the very lines the outline counts. That is the only thing that ties the
 * two surfaces together, so this module is deliberately free of React, `marked` and DOMPurify: the
 * editor hooks may import it synchronously without pulling the preview engine into a `.txt`
 * window's bundle.
 */

import type { DocId } from "../ipc";

const HEADINGS = ".md-reader-sheet [data-source-line]";
export const READER_RENDERED_EVENT = "quany-reader-rendered";

/** Heading elements of the reading sheet, in document order (which is source order). */
function headings(reader: HTMLElement) {
  return [...reader.querySelectorAll<HTMLElement>(HEADINGS)]
    .map(element => ({ element, line: Number(element.dataset.sourceLine) }))
    .filter(entry => Number.isFinite(entry.line));
}

const flashTimers = new WeakMap<HTMLElement, number>();

function flash(target: HTMLElement) {
  const previous = flashTimers.get(target);
  if (previous !== undefined) window.clearTimeout(previous);
  // Re-adding the class without dropping it first would not restart the animation.
  target.classList.remove("md-jump-flash");
  void target.offsetWidth;
  target.classList.add("md-jump-flash");
  const timer = window.setTimeout(() => {
    target.classList.remove("md-jump-flash");
    if (flashTimers.get(target) === timer) flashTimers.delete(target);
  }, 850);
  flashTimers.set(target, timer);
}

/** True once `.md-reader` has painted the body of `docId`. */
export function isReaderRenderedFor(docId: DocId | null): boolean {
  const reader = document.querySelector<HTMLElement>(".md-reader");
  if (!reader) return false;
  return reader.dataset.renderedDoc === (docId === null ? "" : String(docId));
}

/**
 * Scroll `.md-reader` so the heading on `line` lands in the upper quarter of the page.
 *
 * `false` means the reader is not on screen, or this page has no heading to land on — callers use
 * it to fall back to the editor instead of scrolling a hidden element.
 */
export function jumpReaderToLine(line: number, smooth = true, docId?: DocId | null): boolean {
  const reader = document.querySelector<HTMLElement>(".md-reader");
  if (!reader) return false;
  if (docId !== undefined && reader.dataset.renderedDoc !== (docId === null ? "" : String(docId))) {
    return false;
  }
  const entries = headings(reader);
  if (!entries.length) return false;
  // An exact heading wins; otherwise the last one above the requested line is the closest.
  let target = entries[0]!;
  for (const entry of entries) {
    if (entry.line === line) { target = entry; break; }
    if (entry.line > line) break;
    target = entry;
  }
  const headingTop = target.element.getBoundingClientRect().top
    - reader.getBoundingClientRect().top + reader.scrollTop;
  // A fifth of the page down: comfortably above centre and clear of the sticky toolbar.
  const offset = Math.max(56, Math.round(reader.clientHeight * 0.22));
  reader.scrollTo({ top: Math.max(0, headingTop - offset), behavior: smooth ? "smooth" : "auto" });
  flash(target.element);
  return true;
}

/**
 * The source line of the heading being read, or `null` above the first one.
 *
 * The reference is 35% down the viewport rather than its top, because a heading the reader has
 * already passed but that is still just above the fold no longer describes where they are. This
 * runs on every scroll frame, so it walks the headings in document order and stops at the first
 * one below the reference instead of measuring the whole page.
 */
export function activeReaderHeadingLine(reader: HTMLElement): number | null {
  const box = reader.getBoundingClientRect();
  const threshold = box.top + box.height * 0.35;
  let active: number | null = null;
  for (const element of reader.querySelectorAll<HTMLElement>(HEADINGS)) {
    const line = Number(element.dataset.sourceLine);
    if (!Number.isFinite(line)) continue;
    if (element.getBoundingClientRect().top > threshold) break;
    active = line;
  }
  return active;
}
