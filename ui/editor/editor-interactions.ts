import { cleanPastedText } from "../text-tools";
import { chordKey } from "../shortcut-chords";
import { t } from "../i18n";
import { desktop, ipc, type DocId } from "../ipc";
import type { EditorView } from "@codemirror/view";
import { findAnchorLine, detectLinkTargetAt, type LinkTarget } from "./context-detect";
import { moveToLine } from "./reveal";
import type { TabSession } from "./session";

interface InteractionPort {
  readonly view: EditorView;
  readonly active: TabSession | null;
  getFormat(docId: DocId): string;
  pasteMarkdown(event: ClipboardEvent, session: TabSession): void;
  bodyFor(docId: DocId): { toString(): string } | undefined;
  jumpError(error: unknown, docId: DocId | null): void;
  insertAllowed(session: TabSession): boolean;
  visibleSession(): TabSession | null;
  exists(session: TabSession): boolean;
  disposed(): boolean;
}

export class EditorInteractions {
  constructor(private readonly port: InteractionPort) {}

  readonly onPaste = (event: ClipboardEvent) => {
    const session = this.port.visibleSession();
    if (!session || this.port.getFormat(session.docId) !== "md") return;
    this.port.pasteMarkdown(event, session);
  };

  readonly onLinkClick = (event: MouseEvent) => {
    if (!event.ctrlKey || event.button !== 0) return;
    const session = this.port.visibleSession();
    if (!session || this.port.getFormat(session.docId) !== "md") return;
    const pos = this.port.view.posAtCoords({ x: event.clientX, y: event.clientY });
    if (pos === null) return;
    const target = detectLinkTargetAt(this.port.view.state, pos, "md");
    if (!target) return;
    event.preventDefault();
    event.stopPropagation();
    this.openLinkTarget(target, session.docId);
  };

  openLinkTarget(target: LinkTarget, docId: DocId) {
    if (target.kind === "external") {
      void ipc.openExternalUrl(target.url).catch(error => this.port.jumpError(error, docId));
      return;
    }
    if (target.kind === "anchor") {
      this.jumpToHeading(target.heading);
      return;
    }
    void (async () => {
      const opened = await ipc.openRelativeDocument(docId, target.path);
      if (!target.anchor) return;
      const body = this.port.bodyFor(opened)?.toString() ?? (await ipc.readDocument(opened)).body;
      const line = findAnchorLine(body, target.anchor);
      if (line === null) return;
      await ipc.jumpWindowLine(desktop.label, opened, line);
    })().catch(error => this.port.jumpError(error, docId));
  }

  private jumpToHeading(heading: string) {
    const session = this.port.visibleSession();
    if (!session) return;
    const line = findAnchorLine(this.port.view.state.doc.toString(), heading);
    if (line === null) {
      this.port.jumpError(new Error(t("本文没有该标题。", "This document has no such heading.")), session.docId);
      return;
    }
    moveToLine(this.port, session.tabId, line);
  }

  readonly onKeyDown = (event: KeyboardEvent) => {
    if (!event.ctrlKey || !event.shiftKey || event.altKey || event.metaKey) return;
    if (chordKey(event) !== "V") return;
    const view = this.port.view;
    const session = this.port.visibleSession();
    if (!session || view.state.readOnly) return;
    const docId = session.docId;
    event.preventDefault();
    event.stopPropagation();
    void navigator.clipboard.readText().then(raw => {
      if (this.port.disposed() || this.port.visibleSession() !== session || session.docId !== docId
        || !this.port.exists(session) || !this.port.insertAllowed(session) || view.state.readOnly) return;
      const text = cleanPastedText(raw);
      if (!text) return;
      const { from, to } = view.state.selection.main;
      view.dispatch({ changes: { from, to, insert: text }, userEvent: "input.paste" });
    }).catch(error => { if (!this.port.disposed()) this.port.jumpError(error, docId); });
  };
}
