/**
 * The editor update pump: everything that happens when the view scrolls or its state changes.
 *
 * Keeping it out of the coordinator makes the typing path explicit: a local edit is staged, a
 * remote edit is not; the status bar and reader body are debounced; and the tab locator only
 * follows a caret that actually crossed a line.
 */
import type { ViewUpdate } from "@codemirror/view";
import { remoteSync } from "../writing";
import type { TabSession } from "./session";

/** Debounce for the reader's body text and the multi-view tab locator. */
const quietDelay = 130;

export interface PumpPort {
  visible(): TabSession | null;
  restoring(): boolean;
  capture(session: TabSession): void;
  /** Debounced reading-place bookmark. */
  bookmark(session: TabSession): void;
  /** Stage one local transaction into the sync protocol. */
  localEdit(session: TabSession, update: ViewUpdate): void;
  statsWanted(): void;
  bodyWanted(): void;
  bodySubscribed(): boolean;
  cursorWanted(): void;
  cursorSubscribed(): boolean;
}

export class EditorPump {
  private cursorLine = 0;
  private cursorTimer: number | undefined;
  private bodyTimer: number | undefined;

  constructor(private readonly port: PumpPort) {}

  readonly onScroll = () => {
    const session = this.port.visible();
    if (!session || this.port.restoring()) return;
    this.port.capture(session);
    this.port.bookmark(session);
    if (session.viewLine !== null) this.notifyCursor(session.viewLine);
  };

  onUpdate(update: ViewUpdate) {
    const session = this.port.visible();
    if (!session) return;
    session.editorState = update.state;
    if (update.docChanged && update.transactions.some(tr => tr.docChanged && !tr.annotation(remoteSync))) {
      this.port.localEdit(session, update);
    }
    if (update.selectionSet && !update.docChanged) this.port.bookmark(session);
    if (update.docChanged || update.selectionSet) {
      this.port.statsWanted();
      const local = update.transactions.some(tr => !tr.annotation(remoteSync));
      if (local) {
        const line = update.state.doc.lineAt(update.state.selection.main.head).number;
        session.viewLine = line;
        this.notifyCursor(line);
      } else if (!this.port.restoring()) {
        this.port.capture(session);
        if (session.viewLine !== null) this.notifyCursor(session.viewLine);
      }
    }
    if (update.docChanged && this.port.bodySubscribed()) {
      clearTimeout(this.bodyTimer);
      this.bodyTimer = window.setTimeout(() => this.port.bodyWanted(), quietDelay);
    }
  }

  /** The debounced line tick the tab locator listens to. */
  notifyCursor(line: number) {
    if (!line || !this.port.cursorSubscribed() || line === this.cursorLine) return;
    this.cursorLine = line;
    clearTimeout(this.cursorTimer);
    this.cursorTimer = window.setTimeout(() => {
      this.port.cursorWanted();
    }, quietDelay);
  }

  /** A viewport switch cancels any pending tick and lets the next one fire immediately. */
  reset() {
    clearTimeout(this.cursorTimer);
    this.cursorLine = 0;
  }

  /** After a restored scroll, tell the locator about the line the viewport landed on. */
  settled(session: TabSession, previousLine: number | null) {
    if (session.viewLine !== previousLine) this.port.cursorWanted();
  }

  dispose() {
    clearTimeout(this.bodyTimer);
    clearTimeout(this.cursorTimer);
  }
}
