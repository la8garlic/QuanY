/**
 * The Markdown live-preview engine, attached lazily.
 *
 * The engine (and everything it pulls in: marked, DOMPurify, KaTeX, Mermaid) must never be
 * downloaded by a window that only ever opens `.txt` files. This host loads it on the first
 * Markdown viewport, reconciles the compartment afterwards, and owns the clipboard paths that
 * write a pasted screenshot beside the document or turn a URL paste into a link.
 *
 * `.txt` viewports are not left out: they receive the light `pair-wrap` extension only, which
 * wraps a selection in the matching quote or bracket and nothing else.
 */
import type { EditorView } from "@codemirror/view";
import type { DocumentExtension } from "../formats";
import type { DocId } from "../ipc";
import type { MarkdownEditMode } from "../preferences";
import { pairWrapExtension } from "./pair-wrap";
import type { TabSession } from "./session";

type MarkdownModule = typeof import("../markdown");

/** The only extension a `.txt` viewport carries: bracket/quote wrapping around a selection. */
const plainTextExtension = pairWrapExtension("txt");

export interface MarkdownPort {
  readonly view: EditorView;
  format(docId: DocId): DocumentExtension;
  /** The Markdown editing mode the window is currently in (`live` or `split`). */
  editMode(): MarkdownEditMode;
  configure(session: TabSession): void;
  /** True while the session is still cached and the pool is alive. */
  alive(session: TabSession): boolean;
  /** True when a pasted image may be written beside the document. */
  writable(session: TabSession): boolean;
  /** True while `session` is still the visible, writable viewport for an async paste. */
  canPaste(session: TabSession): boolean;
  report(error: unknown, docId: DocId | null): void;
}

export class MarkdownHost {
  private engine: MarkdownModule | null = null;
  private loading: Promise<MarkdownModule> | null = null;

  constructor(private readonly port: MarkdownPort) {}

  /** Reconcile the extension against the latest tab metadata, format and editing mode. */
  refresh(session: TabSession) {
    const id = session.docId;
    if (this.port.format(id) !== "md") {
      if (session.markdownExt === plainTextExtension && session.markdownMode === undefined) return;
      session.markdownExt = plainTextExtension;
      session.markdownMode = undefined;
      session.markdownAssetId = undefined;
      this.port.configure(session);
      return;
    }
    this.loading ??= import("../markdown").then(module => this.engine = module).catch(error => {
      this.loading = null;
      throw error;
    });
    void this.loading.then(module => {
      if (!this.port.alive(session) || this.port.format(id) !== "md") return;
      const assetId = session.summary.is_draft ? null : id;
      const mode = this.port.editMode();
      if (assetId === session.markdownAssetId && mode === session.markdownMode) return;
      session.markdownExt = module.markdownExtension(assetId, mode);
      session.markdownAssetId = assetId;
      session.markdownMode = mode;
      this.port.configure(session);
    }).catch(error => this.port.report(error, id));
  }

  /**
   * The clipboard bridge for a `.md` viewport.
   *
   * Images keep priority: they are detected synchronously so `preventDefault` still happens
   * inside the paste event. Only when there is no image does a bare URL become
   * `[selection](url)`; anything else is left to the browser.
   */
  paste(event: ClipboardEvent, session: TabSession) {
    const engine = this.engine;
    if (!engine || !event.clipboardData) return;
    if (engine.clipboardImageFiles(event).length) {
      void engine.pasteClipboardImage(this.port.view, event, session.docId, this.port.writable(session),
        error => this.port.report(error, session.docId), () => this.port.canPaste(session));
      return;
    }
    engine.pasteClipboardLink(this.port.view, event);
  }
}
