import type { DocId, DocumentSummary, DocPatched, DocReloaded, ExternalConflict, Point, WindowSession, CachedOutline, Json, FlushRequest, ThemeListing, StatusSlotItem } from "./types";

interface Events {
  "doc-patched": DocPatched;
  "doc-reloaded": DocReloaded;
  "doc-external-conflict": ExternalConflict;
  "doc-external-cleared": DocId;
  "doc-jump": { doc_id: DocId; line: number | null };
  "doc-meta-changed": DocumentSummary;
  "document-deleted": DocId;
  "window-session-changed": WindowSession;
  "windows-changed": null;
  "tab-merge-preview": { source_window: string; active: boolean };
  "prefs-changed": { key: string; value: Json };
  "standby-changed": null;
  "window-flush-request": FlushRequest;
  "window-flush-finished": number;
  "window-action-error": string;
  "themes-changed": ThemeListing;
  "external-status-changed": StatusSlotItem[];
  /** Whether the standalone outline window is on screen, broadcast whenever that changes. */
  "outline-window-changed": boolean;
  /** The newest outline a main editor published, for the standalone outline panel. */
  "outline-changed": CachedOutline;
}

type DropEvent = { type: "enter" | "drop"; paths: string[]; position: Point } |
  { type: "over"; position: Point } | { type: "leave" };
interface DesktopWindow {
  label: string;
  close(): Promise<void>;
  minimize(): Promise<void>;
  toggleMaximize(): Promise<void>;
  isMaximized(): Promise<boolean>;
  setFullscreen(fullscreen: boolean): Promise<void>;
  isFullscreen(): Promise<boolean>;
  /** Only the window itself can pin itself; the host command is reserved for main editors. */
  setAlwaysOnTop(value: boolean): Promise<void>;
  outerPosition(): Promise<Point>;
  listen<T>(name: string, handler: (event: { payload: T }) => void): Promise<() => void>;
  onDragDropEvent(handler: (event: { payload: DropEvent }) => void): Promise<() => void>;
}
declare global {
  interface Window {
    __TAURI__: {
      core: {
        invoke<T>(name: string, args?: Record<string, unknown>): Promise<T>;
        Channel: new <T>(onMessage: (data: T) => void) => unknown;
      };
      webviewWindow: { getCurrentWebviewWindow(): DesktopWindow };
    };
  }
}
export const desktop = window.__TAURI__.webviewWindow.getCurrentWebviewWindow();

/**
 * The document images resolve against when the caller was not given one.
 *
 * A scratch draft has no folder on disk, so the Markdown engine is built without a document id;
 * the screenshots it pasted live in the host's per-document sandbox instead, and the editor shell
 * keeps this pointer on the visible document so those images can still be read back.
 */
let activeAssetDocument: DocId | null = null;

export function setAssetDocument(docId: DocId | null) {
  activeAssetDocument = docId;
}

export function assetDocument(): DocId | null {
  return activeAssetDocument;
}

/**
 * Window event a rendered page raises when the reader clicks a relative document link.
 *
 * The page cannot open a tab itself, and the shell must never import the Markdown engine just to
 * listen, so the two meet on this one DOM event carrying `{ path, anchor }`.
 */
export const OPEN_DOCUMENT_EVENT = "quany:open-document";

export function listen<K extends keyof Events>(event: K, receive: (payload: Events[K]) => void) {
  return desktop.listen<Events[K]>(event, ({ payload }) => receive(payload));
}
