
/** v2 wire types mirror the registered Rust commands and serde fields. */
export type Encoding = "utf-8" | "utf-8-bom" | "utf-16-le" | "utf-16-be" | "gb18030";

/**
 * A viewport (tab) id and a document id are both plain numbers on the wire, but they address
 * different things: one document can back several viewports. Branding them makes the compiler
 * reject any mixing, which is exactly the class of bug PR #35 introduced by hand.
 */
export type TabId = number & { readonly __brand: "TabId" };
export type DocId = number & { readonly __brand: "DocId" };
export const asTabId = (id: number) => id as TabId;
export const asDocId = (id: number) => id as DocId;

export interface Place { cursor_start: number; cursor_end: number; scroll_top: number; scroll_pos?: number | null }
export interface DocumentSummary {
  id: DocId;
  name: string | null;
  path: string | null;
  is_draft: boolean;
  encoding: Encoding;
  pending: boolean;
  modified: number;
}
export interface DocumentData {
  summary: DocumentSummary;
  body: string;
  place: Place;
  doc_version: number;
  external_version: number | null;
  encoding_label: string | null;
}
export interface Edit { from: number; to: number; insert: string }
/** Who produced a change reaching this window. */
export type ChangeOrigin = "viewport" | "agent" | "disk";
export interface StageDocument {
  doc_id: DocId;
  /** The viewport that produced the edit; the host moves only this tab's reading place. */
  tab_id: TabId;
  base_version: number;
  token: string;
  utf16_length: number;
  edits: Edit[];
  place: Place;
}
export interface DocPatched {
  doc_id: DocId;
  doc_version: number;
  edits: Edit[];
  pending: boolean;
  modified: number;
  /** Every window holding the document receives this; only the originating viewport skips it. */
  source_tab_id: TabId | null;
  /** Missing on older hosts: treat as a plain multi-window sync. */
  origin?: ChangeOrigin;
  /** The agent that authored the edit, when it declared one. */
  source?: string | null;
  /** Snapshot of the body as it was before this patch, for compare and one-click revert. */
  snapshot_seq?: number | null;
}
export interface DocReloaded {
  doc_id: DocId;
  doc_version: number;
  summary: DocumentSummary;
  origin?: ChangeOrigin;
  source?: string | null;
  snapshot_seq?: number | null;
}
export interface ExternalConflict {
  doc_id: DocId;
  path: string;
  disk_modified: number | null;
  missing: boolean;
}
export interface Point { x: number; y: number }
export interface Geometry extends Point { width: number; height: number; maximized: boolean }
export interface WindowTab { tab_id: TabId; doc_id: DocId; read_only: boolean; place: Place }
export interface WindowSession {
  id: string;
  /** `editor-N` is a main editor; `ref-N` is a light read-only comparison window. */
  kind: "editor" | "reference";
  folder: string | null;
  geometry: Geometry | null;
  pinned: boolean;
  /** Stable viewport id; `active_doc` is derived from it for read-only consumers. */
  active_tab: TabId | null;
  active_doc: DocId | null;
  z_order: number;
  tabs: WindowTab[];
}
export type NewWindow = { kind: "empty" } | { kind: "document"; doc_id: DocId; read_only: boolean; place?: Place | null } |
  { kind: "path"; path: string };
/** One saved multi-window layout. `kind` is `"named"` or `"auto"` (Close-Burst protection). */
export interface LayoutSnapshotSummary { id: number; name: string; kind: string; created: number; windows: number }
export type TabDropTarget = { kind: "merge-into"; window_id: string } | ({ kind: "detach-at" } & Point);
export interface DroppedPath { path: string; kind: "directory" | "document" | "unsupported" }
/** Stat data the host reads once per scan, keyed by the same relative path that appears in `files`. */
export interface FileMeta { modified: number; size_bytes: number }
export interface FolderView {
  root: string;
  directories: string[];
  files: string[];
  errors: string[];
  /** Keyed by relative path; the host always sends a map, even when it is empty. */
  file_meta: Record<string, FileMeta>;
}
/** Which torn-out panels a main editor currently owns. Broadcast as `aux-windows-changed`. */
export interface AuxWindowsState { directory: boolean; outline: boolean; reference_count: number }
/** The main editor a panel should follow, resolved by the host on request. */
export interface ActiveEditorContext {
  window_id: string;
  folder: string | null;
  active_doc: DocId | null;
  active_tab: TabId | null;
}
/**
 * One heading of the published outline. Mirrors `src/windows/outline.rs` exactly: the host keeps
 * the depth, the title and the 1-based line. `pos` and `ratio` are derived in the UI only, so the
 * wire shape stays `{ level, title, line }` and `publishOutline` strips everything else.
 */
export interface OutlineEntry { level: number; title: string; line: number }
export interface CachedOutline { doc_id: DocId | null; items: OutlineEntry[]; active_index: number }
/** The two singleton panels the title bar can tear out; the host names them in lowercase. */
export type ToolWindowKind = "directory" | "outline";
/** A document a comparison window can be asked to mirror. */
export interface ReferenceTarget {
  doc_id?: DocId | null;
  path?: string | null;
  relative?: string | null;
  /** 1-based line to land on once the comparison window is up. */
  line?: number | null;
  /** An exact reading position; it wins over `line`, so a caller that already knows the offset keeps it. */
  place?: Place | null;
  /** The main editor the window docks beside; `null` follows whichever editor last had focus. */
  target_window?: string | null;
}
/** A file a tool panel can open in a main editor. */
export interface FileTarget {
  target_window?: string | null;
  path?: string | null;
  relative?: string | null;
  doc_id?: DocId | null;
}
export interface SearchHit { relative: string; line: number; snippet: string; matches: number }
/**
 * One excerpt torn out of a selection into an always-on-top note. It lives in the host's memory
 * only, so closing the card's window is what releases it.
 */
export interface ReferenceCard {
  id: string;
  title: string;
  excerpt: string;
  /** The document the excerpt came from, exactly as the editor labelled it. */
  source_doc: string;
  /** 1-based line the excerpt starts on. */
  line: number;
}
/**
 * What the front end may know about an external pipe: enough to build a menu row, and nothing
 * about the local command line behind it.
 */
export interface PipeSummary { id: string; name: string; formats: string[] }
export interface SearchResult { hits: SearchHit[]; truncated: boolean; skipped_large: number; errors: string[]; cancelled: boolean }
export interface Revision { seq: number; written: number; created: number }
export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
export type FlushRequest = { request_id: number } & (
  { reason: "close-window" | "merge-windows" | "exit" | "update" | "restore-layout" } |
  { reason: "agent-document"; doc_id: DocId }
);
export interface FlushResult { request_id: number; error: string | null }
export interface RuntimeInfo {
  mode: "dev" | "portable" | "installed" | "workspace";
  version: string;
  data_dir: string;
  default_folder: string;
  capabilities: { autostart: boolean; file_association: boolean; in_app_update: boolean };
}
export interface WindowBootstrap {
  layout: WindowSession;
  prefs: Record<string, Json>;
  active_document: DocumentData | null;
  windows: WindowSession[];
  documents: DocumentSummary[];
  capabilities: RuntimeInfo["capabilities"];
  conflicts: ExternalConflict[];
  jump: { doc_id: DocId; line: number | null } | null;
}
interface Binding { key: string; issue: string | null }
export interface StandbySettings { bindings: { main: Binding }; autostart: boolean }
export type UpdateCheck = { status: "up-to-date"; version: string } |
  { status: "available"; version: string; notes: string | null };
/** One installed font family, as reported by the host's safe sfnt reader. */
export interface SystemFont { family: string; label: string; monospace: boolean; path: string }
export interface ThemeName { zh: string; en: string }
/** A theme with every colour, syntax and chart token already merged from its base. */
export interface ResolvedTheme {
  id: string;
  name: ThemeName;
  mode: "light" | "dark";
  colors: Record<string, string>;
  syntax: Record<string, string>;
  chart: string[];
  builtin: boolean;
  path: string | null;
}
export interface ThemeIssue { file: string; message: string }
export interface ThemeListing { themes: ResolvedTheme[]; issues: ThemeIssue[]; dir: string }
/** One plain-text slot an out-of-process plugin owns in the status bar. */
export interface StatusSlotItem { source: string; text: string }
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
  /** Which main editor the tool panels follow, broadcast whenever it changes. */
  "active-editor-changed": ActiveEditorContext;
  /** The torn-out panels currently docked to a host. */
  "aux-windows-changed": AuxWindowsState;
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
const { invoke, Channel } = window.__TAURI__.core;
export const desktop = window.__TAURI__.webviewWindow.getCurrentWebviewWindow();

export function listen<K extends keyof Events>(event: K, receive: (payload: Events[K]) => void) {
  return desktop.listen<Events[K]>(event, ({ payload }) => receive(payload));
}

export const ipc = {
  windowBootstrap: () => invoke<WindowBootstrap>("window_bootstrap"),
  windowFirstFrame: (doc_id: DocId | null = null) => invoke<void>("window_first_frame", { doc_id }),
  listWindows: () => invoke<WindowSession[]>("list_windows"),
  newWindow: (target: NewWindow) => invoke<WindowSession>("new_standalone_window", { target }),
  focusDocument: (window_id: string, doc_id: DocId) => invoke<void>("focus_window_document", { window_id, doc_id }),
  classifyDrop: (paths: string[]) => invoke<DroppedPath[]>("classify_dropped_paths", { paths }),
  createScratch: () => invoke<TabId>("create_scratch"),
  openDocument: (path: string, read_only = false) => invoke<TabId>("open_document", { path, read_only }),
  openExisting: (doc_id: DocId, read_only = false) => invoke<WindowSession>("open_existing_document", { doc_id, read_only }),
  setFolder: (folder: string | null) => invoke<WindowSession>("set_workspace_folder", { folder }),
  activateTab: (tab_id: TabId) => invoke<WindowSession>("activate_tab", { tab_id }),
  moveTab: (tab_id: TabId, position: number) => invoke<WindowSession>("move_tab", { tab_id, position }),
  closeTab: (tab_id: TabId) => invoke<WindowSession>("close_tab", { tab_id }),
  /** Open a second viewport of the same document right next to this one. */
  cloneTab: (tab_id: TabId, place: Place | null = null) => invoke<WindowSession>("clone_tab", { tab_id, place }),
  closeWindow: () => invoke<void>("close_editor_window"),
  setReadOnly: (tab_id: TabId, read_only: boolean) => invoke<WindowSession>("set_tab_read_only", { tab_id, read_only }),
  pin: (pinned: boolean) => invoke<WindowSession>("set_window_pinned", { pinned }),
  probeTabDrop: () => invoke<TabDropTarget>("probe_tab_drop", { source_window: desktop.label }),
  cancelTabDrop: () => invoke<void>("cancel_tab_drop"),
  detachTab: (tab_id: TabId, point: Point, inherit_folder: boolean) =>
    invoke<WindowSession>("detach_tab", { source_window: desktop.label, tab_id, screen_x: point.x, screen_y: point.y, inherit_folder }),
  transferTab: (tab_id: TabId, target_window: string, position: number) =>
    invoke<WindowSession>("transfer_tab", { source_window: desktop.label, target_window, tab_id, position }),
  mergeWindows: () => invoke<WindowSession>("merge_all_windows", { target_window: desktop.label }),
  reopenClosed: () => invoke<WindowSession | null>("reopen_last_closed"),
  summonMain: () => invoke<void>("summon_main"),
  /** Lift every open main editor to the front at once, ending on the most recent one. */
  summonAllEditors: () => invoke<void>("summon_all_editors"),
  saveLayoutSnapshot: (name: string) => invoke<LayoutSnapshotSummary>("save_layout_snapshot", { name }),
  listLayoutSnapshots: () => invoke<LayoutSnapshotSummary[]>("list_layout_snapshots"),
  restoreLayoutSnapshot: (snapshot_id: number) => invoke<void>("restore_layout_snapshot", { snapshot_id }),
  deleteLayoutSnapshot: (snapshot_id: number) => invoke<void>("delete_layout_snapshot", { snapshot_id }),
  openSettings: () => invoke<void>("open_settings"),
  flushDone: (result: FlushResult) => invoke<void>("acknowledge_window_flush", { result }),
  exit: () => invoke<void>("request_app_exit"),
  listDocuments: () => invoke<DocumentSummary[]>("list_documents"),
  readDocument: (doc_id: DocId) => invoke<DocumentData>("read_document", { doc_id }),
  stage: (patch: StageDocument, external_hold: boolean) =>
    invoke<{ doc_version: number }>("stage_document", { patch, external_hold }),
  reloadDisk: (doc_id: DocId) => invoke<void>("reload_document_from_disk", { doc_id }),
  overwriteDisk: (doc_id: DocId) => invoke<DocumentSummary>("overwrite_document_to_disk", { doc_id }),
  publish: (doc_id: DocId, destination: string | null, automatic: boolean) =>
    invoke<DocumentSummary>("publish_document", { doc_id, destination, automatic }),
  nameDraft: (doc_id: DocId, name: string) => invoke<DocumentSummary>("publish_named_draft", { doc_id, name }),
  rename: (doc_id: DocId, new_name: string) => invoke<DocumentSummary>("rename_document_file", { doc_id, new_name }),
  toUtf8: (doc_id: DocId) => invoke<DocumentSummary>("convert_document_utf8", { doc_id }),
  followPath: (doc_id: DocId) => invoke<string | null>("follow_document_path", { doc_id }),
  adjacentDocument: (doc_id: DocId, direction: number) => invoke<string | null>("adjacent_document", { doc_id, direction }),
  reveal: (doc_id: DocId | null = null, relative: string | null = null, target_window: string | null = null) =>
    invoke<void>("open_document_location", { doc_id, relative, target_window }),
  deleteDocument: (doc_id: DocId, expected_path: string) => invoke<void>("delete_document_permanently", { doc_id, expected_path }),
  bookmarkTab: (tab_id: TabId, place: Place) => invoke<void>("bookmark_tab", { tab_id, place }),
  chooseFolder: (directory: string | null = null) => invoke<string | null>("choose_folder", { directory }),
  choosePath: (save: boolean, name: string | null = null, preferred_format: import("./formats").DocumentExtension | null = null) =>
    invoke<string | null>("choose_document_path", { save, name, preferred_format }),
  createFile: (name: string, relative_dir: string | null, target_window: string | null = null) =>
    invoke<TabId>("create_file_in_folder", { name, relative_dir, target_window }),
  openWorkspaceDocument: (relative: string, read_only = false) => invoke<TabId>("open_workspace_document", { relative, read_only }),
  scanFolder: () => invoke<FolderView>("scan_folder"),
  waitFolderChange: (after: number | null) => invoke<number | null>("wait_folder_change", { after }),
  searchFolder: (term: string, onHit: (hit: SearchHit) => void) =>
    invoke<SearchResult>("search_folder_contents", { term, on_hit: new Channel(onHit) }),
  cancelSearch: () => invoke<void>("cancel_folder_search"),
  revisions: (doc_id: DocId) => invoke<Revision[]>("list_revisions", { doc_id }),
  readRevision: (doc_id: DocId, seq: number) => invoke<string>("read_revision", { doc_id, seq }),
  createRevision: (doc_id: DocId) => invoke<void>("create_revision", { doc_id }),
  recordRecent: (doc_id: DocId) => invoke<void>("record_recent_document", { doc_id }),
  listPrefs: () => invoke<Record<string, Json>>("list_prefs"),
  setPref: (key: string, value: Json) => invoke<void>("set_pref", { key, value }),
  runtimeInfo: () => invoke<RuntimeInfo>("runtime_info"),
  openDataDir: () => invoke<void>("open_data_dir"),
  standbySettings: () => invoke<StandbySettings>("standby_settings"),
  setAutostart: (enabled: boolean) => invoke<boolean>("set_autostart", { enabled }),
  checkUpdate: () => invoke<UpdateCheck>("check_update"),
  downloadUpdate: () => invoke<void>("download_update"),
  installUpdate: () => invoke<void>("install_update"),
  openReleases: () => invoke<void>("open_releases"),
  registerTxtHandler: () => invoke<void>("register_txt_handler"),
  openDefaultApps: () => invoke<void>("open_default_apps"),
  /** Read a document-relative image as a `data:` URL. The host confines it to the document folder. */
  readDocumentAsset: (doc_id: DocId, relative_path: string) => invoke<string>("read_document_asset", { doc_id, relative_path }),
  /** Store a pasted screenshot beside the document and return its `assets/<name>` reference. */
  saveDocumentImage: (doc_id: DocId, bytes: number[]) => invoke<string>("save_document_image", { doc_id, bytes }),
  /** Enumerate installed font families. Cached by the host unless `refresh` is set. */
  listSystemFonts: (refresh = false) => invoke<SystemFont[]>("list_system_fonts", { refresh }),
  listThemes: () => invoke<ThemeListing>("list_themes"),
  openThemesDir: () => invoke<void>("open_themes_dir"),
  /** Write a ready-to-edit template modelled on `base_id`; never overwrites an existing file. */
  exportThemeTemplate: (base_id: string) => invoke<string>("export_theme_template", { base_id }),
  /** Rescan the theme folder and broadcast the result to every open window. */
  reloadThemes: () => invoke<ThemeListing>("reload_themes"),
  /** Plain-text status bar slots owned by out-of-process plugins. Read-only. */
  listExternalStatus: () => invoke<StatusSlotItem[]>("list_external_status"),

  /* ------------------------------------------------ torn-out panels & workspace CRUD */

  /** Open (or focus) one of the two singleton tool panels beside this editor. */
  openToolWindow: (kind: ToolWindowKind) => invoke<void>("open_tool_window", { kind }),
  /** Tear out a light read-only comparison window; resolves with its `ref-N` label. */
  openReferenceWindow: (target: ReferenceTarget) => invoke<string>("open_reference_window", {
    doc_id: target.doc_id ?? null,
    path: target.path ?? null,
    relative: target.relative ?? null,
    line: target.line ?? null,
    place: target.place ?? null,
    target_window: target.target_window ?? null,
  }),
  /** Tear a selection out into a small always-on-top note; resolves with its `ref-card-N` id. */
  openReferenceCard: (title: string, excerpt: string, source_doc: string, line: number) =>
    invoke<string>("open_reference_card", { title, excerpt, source_doc, line }),
  /** The excerpt a card window renders on its first frame. */
  getReferenceCard: (card_id: string) => invoke<ReferenceCard>("get_reference_card", { card_id }),
  closeAuxWindow: (label: string) => invoke<void>("close_aux_window", { label }),
  /** Destroy every auxiliary window and put each host back into its solo geometry. */
  resetPureLayout: () => invoke<void>("reset_pure_layout"),
  listAuxWindows: () => invoke<AuxWindowsState>("list_aux_windows"),
  /** The main editor a panel follows; the host resolves it, so a panel never guesses. */
  getActiveEditorContext: () => invoke<ActiveEditorContext>("get_active_editor_context"),
  /** Push the headings of the visible document to the standalone outline panel. */
  publishOutline: (doc_id: DocId, items: readonly OutlineEntry[], active_index: number) =>
    invoke<void>("publish_outline", { doc_id, items, active_index }),
  getCachedOutline: () => invoke<CachedOutline>("get_cached_outline"),
  /** Ask a main editor to scroll to a line; `null` follows whichever editor is active. */
  jumpWindowLine: (target_window: string | null, doc_id: DocId, line: number) =>
    invoke<void>("jump_window_line", { target_window, doc_id, line }),
  scanFolderForWindow: (window_id: string | null) => invoke<FolderView>("scan_folder_for_window", { window_id }),
  waitFolderChangeForWindow: (window_id: string | null, after: number | null) =>
    invoke<number | null>("wait_folder_change_for_window", { window_id, after }),
  /** Open a file a panel found in a main editor and focus it; resolves with the new viewport id. */
  openFileInEditor: (target: FileTarget) =>
    invoke<number>("open_file_in_editor", {
      target_window: target.target_window ?? null,
      path: target.path ?? null,
      relative: target.relative ?? null,
      doc_id: target.doc_id ?? null,
    }).then(asTabId),
  createDirectoryInFolder: (name: string, relative_parent: string | null, target_window: string | null) =>
    invoke<string>("create_directory_in_folder", { name, relative_parent, target_window }),
  /** `new_name` is the bare name: the host keeps the source extension of a file. */
  renameWorkspacePath: (relative: string, new_name: string, target_window: string | null) =>
    invoke<string>("rename_workspace_path", { relative, new_name, target_window }),
  moveWorkspacePath: (relative: string, target_dir: string | null, target_window: string | null) =>
    invoke<string>("move_workspace_path", { relative, target_dir, target_window }),
  /** `expected_path` is the absolute path the confirmation showed, re-checked by the host. */
  deleteWorkspacePath: (relative: string, expected_path: string, target_window: string | null) =>
    invoke<void>("delete_workspace_path", { relative, expected_path, target_window }),

  /* ------------------------------------------------ links, cards and external pipes */

  /** Hand an `http(s)` link to the default browser; the host validates the URL before spawning. */
  openExternalUrl: (url: string) => invoke<void>("open_external_url", { url }),
  /** The configured command-line tools a selection can be sent through. Read-only. */
  listExternalPipes: () => invoke<PipeSummary[]>("list_external_pipes"),
  /** Feed a selection to one pipe on stdin and take back what it wrote on stdout. */
  runExternalPipe: (pipe_id: string, input: string) => invoke<string>("run_external_pipe", { pipe_id, input }),
};
