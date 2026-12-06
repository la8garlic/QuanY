/**
 * The pure reading view (Ctrl+E): a thin shell around `MarkdownPreview`.
 *
 * All rendering, sanitising and hydration lives in `./preview`; what is left here is the reader
 * chrome — the return-to-editing toolbar and the double-click-to-leave gesture.
 */
import { ArrowLeft } from "lucide-react";
import type { DocId } from "../ipc";
import { t } from "../i18n";
import { MarkdownPreview } from "./preview";

export interface MarkdownReaderProps {
  body: string;
  docId: DocId | null;
  /** Scroll fraction (0..1) to restore when the reader opens. */
  scrollFraction?: number;
  /** Chord shown next to the exit button, so the way back is discoverable. */
  shortcut?: string;
  exit(): void;
}

/**
 * Double-clicking prose or blank paper returns to the editor. Anything the reader makes
 * interactive keeps its own behaviour: links, buttons, images (which open the lightbox), the
 * code-block copy button and the chart/diagram bodies.
 */
const INTERACTIVE = "a,button,input,label,img,.md-copy,.md-icon-button,.md-lightbox,"
  + ".md-echarts-body,.md-mermaid-body,.md-figure-actions,.md-reader-toolbar";

export function MarkdownReader({ body, docId, scrollFraction = 0, shortcut, exit }: MarkdownReaderProps) {
  return (
    <MarkdownPreview className="md-reader" body={body} docId={docId} initialFraction={scrollFraction}
      onDoubleClick={event => { if (!(event.target as Element).closest(INTERACTIVE)) exit(); }}>
      <div className="md-reader-toolbar">
        <button type="button" className="md-reader-exit" onClick={exit}>
          <ArrowLeft />{t("返回编辑", "Back to editing")}{shortcut && <kbd>{shortcut}</kbd>}
        </button>
      </div>
    </MarkdownPreview>
  );
}
