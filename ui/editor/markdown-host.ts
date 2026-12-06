/**
 * The Markdown live-preview engine, attached lazily.
 *
 * The engine (and everything it pulls in: marked, DOMPurify, KaTeX, Mermaid) must never be
 * downloaded by a window that only ever opens `.txt` files. This host loads it on the first
 * Markdown viewport, reconciles the compartment afterwards, and owns the clipboard-image path
 * that writes a pasted screenshot beside the document.
 */
import type { EditorView } from "@codemirror/view";
import type { DocumentExtension } from "../formats";
import type { DocId } from "../ipc";
import { noMarkdown, type TabSession } from "./session";

type MarkdownModule = typeof import("../markdown");

export interface MarkdownPort {
  readonly view: EditorView;
  format(docId: DocId): DocumentExtension;
  configure(session: TabSession): void;
  /** True while the session is still cached and the pool is alive. */
  alive(session: TabSession): boolean;
  /** True when a pasted image may be written beside the document. */
  writable(session: TabSession): boolean;
  report(error: unknown, docId: DocId | null): void;
}

export class MarkdownHost {
  private engine: MarkdownModule | null = null;
  private loading: Promise<MarkdownModule> | null = null;

  constructor(private readonly port: MarkdownPort) {}

  /** Reconcile the extension against the latest tab metadata after the lazy import. */
  refresh(session: TabSession) {
    const id = session.docId;
    if (this.port.format(id) !== "md") {
      if (session.markdownExt === noMarkdown) return;
      session.markdownExt = noMarkdown;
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
      if (assetId === session.markdownAssetId) return;
      session.markdownExt = module.markdownExtension(assetId);
      session.markdownAssetId = assetId;
      this.port.configure(session);
    }).catch(error => this.port.report(error, id));
  }

  /** A pasted screenshot is stored beside a linked, writable `.md` and inserted as `![](…)`. */
  paste(event: ClipboardEvent, session: TabSession) {
    const engine = this.engine;
    if (!engine || !event.clipboardData?.items.length) return;
    void engine.pasteClipboardImage(this.port.view, event, session.docId, this.port.writable(session),
      error => this.port.report(error, session.docId));
  }
}
