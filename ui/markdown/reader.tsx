/**
 * The pure reading view (Ctrl+E): a thin shell around `MarkdownPreview`.
 *
 * All rendering, sanitising and hydration lives in `./preview`; what is left here is the reader
 * chrome — the return-to-editing toolbar, the outline-window toggle and the double-click-to-leave
 * gesture — plus the one thing only the reader can report: which heading the page is scrolled to.
 */
import { ArrowLeft, ListTree } from "lucide-react";
import { useEffect, useRef } from "react";
import type { DocId } from "../ipc";
import { t } from "../i18n";
import { MarkdownPreview } from "./preview";
import { activeReaderHeadingLine } from "./reader-nav";

export interface MarkdownReaderProps {
  body: string;
  docId: DocId | null;
  /** Scroll fraction (0..1) to restore when the reader opens. */
  scrollFraction?: number;
  /** Chord shown next to the exit button, so the way back is discoverable. */
  shortcut?: string;
  /** Whether the standalone outline window is on screen, reflected by the toolbar toggle. */
  outlineOpen?: boolean;
  onToggleOutline?(): void;
  /** The source line of the heading currently being read, so the outline can follow. */
  onActiveLineChange?(line: number | null): void;
  exit(): void;
}

/**
 * Double-clicking prose or blank paper returns to the editor. Anything the reader makes
 * interactive keeps its own behaviour: links, buttons, images (which open the lightbox), the
 * code-block copy button and the chart/diagram bodies.
 */
const INTERACTIVE = "a,button,input,label,img,.md-copy,.md-icon-button,.md-lightbox,"
  + ".md-echarts-body,.md-mermaid-body,.md-figure-actions,.md-reader-toolbar";

export function MarkdownReader(props: MarkdownReaderProps) {
  const { body, docId, scrollFraction = 0, shortcut, outlineOpen = false, onToggleOutline, onActiveLineChange, exit } = props;
  const scroller = useRef<HTMLDivElement | null>(null);
  /** One pending frame, so a fast flick of the wheel cannot queue a measurement per event. */
  const pending = useRef(0);

  useEffect(() => () => { if (pending.current) cancelAnimationFrame(pending.current); }, []);

  const report = () => {
    const node = scroller.current;
    if (!node || !onActiveLineChange || pending.current) return;
    pending.current = requestAnimationFrame(() => {
      pending.current = 0;
      onActiveLineChange(activeReaderHeadingLine(node));
    });
  };

  return (
    <MarkdownPreview className="md-reader" body={body} docId={docId} initialFraction={scrollFraction}
      scrollerRef={scroller} onScroll={report} onRendered={report}
      onDoubleClick={event => { if (!(event.target as Element).closest(INTERACTIVE)) exit(); }}>
      <div className="md-reader-toolbar" data-chrome>
        {onToggleOutline && (
          <button type="button" className={"md-reader-outline" + (outlineOpen ? " on" : "")}
            aria-pressed={outlineOpen} title={t("大纲窗口", "Outline")} onClick={onToggleOutline}>
            <ListTree />{t("大纲窗口", "Outline")}
          </button>
        )}
        <button type="button" className="md-reader-exit" onClick={exit}>
          <ArrowLeft />{t("返回编辑", "Back to editing")}{shortcut && <kbd>{shortcut}</kbd>}
        </button>
      </div>
    </MarkdownPreview>
  );
}
