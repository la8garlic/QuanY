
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
  { kind: "path"; path: string; read_only?: boolean };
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
/**
 * One heading of the published outline. Mirrors `src/windows/outline.rs` exactly: the host keeps
 * the depth, the title and the 1-based line. `pos` and `ratio` are derived in the UI only, so the
 * wire shape stays `{ level, title, line }` and `publishOutline` strips everything else.
 */
export interface OutlineEntry { level: number; title: string; line: number }
export interface CachedOutline { doc_id: DocId | null; doc_title: string; items: OutlineEntry[]; active_index: number }
export interface SearchHit { relative: string; line: number; snippet: string; matches: number }
/**
 * How a folder search matches. Every field is optional on the wire; an older host ignores them
 * and an omitted option keeps the plain case-insensitive literal scan.
 */
export interface SearchOptions {
  case_sensitive?: boolean;
  regex?: boolean;
  whole_word?: boolean;
  /** Lowercase extensions without the dot; `null` or empty means every supported format. */
  extensions?: string[] | null;
}
export interface FolderReplaceRequest {
  term: string;
  replacement: string;
  options: SearchOptions;
  /** Exactly the files the reader ticked; the host refuses to touch anything else. */
  relative_paths: string[];
}
export interface FolderReplaceFileResult {
  relative: string;
  replacements: number;
  doc_id: DocId | null;
  error: string | null;
}
export interface FolderReplaceReport {
  files_changed: number;
  total_replacements: number;
  results: FolderReplaceFileResult[];
}
/**
 * What the front end may know about an external pipe: enough to build a menu row, and nothing
 * about the local command line behind it.
 */
export interface PipeSummary { id: string; name: string; formats: string[] }
/** One skipped row of `pipes.json`: where it was, and why it did not load. */
export interface PipeIssue { index: number | null; id: string | null; message: string }
/** What the settings panel may know about `pipes.json`; never a command or an argument. */
export interface PipeListing { pipes: PipeSummary[]; issues: PipeIssue[]; path: string; exists: boolean }
/** The facts an MCP client configuration needs: the CLI to start and the folder to open. */
export interface McpSetupInfo {
  cli_command: string;
  cli_found: boolean;
  workspace_dir: string;
  mode: RuntimeInfo["mode"];
}
export interface SearchResult { hits: SearchHit[]; truncated: boolean; skipped_large: number; errors: string[]; cancelled: boolean }
/** One saved snapshot. `label` is a milestone name, `pinned` keeps it out of the rolling window. */
export interface Revision {
  seq: number;
  written: number;
  created: number;
  label: string;
  /** `manual`, `auto`, `agent:<name>` or `pipe:<id>`. */
  source: string;
  pinned: boolean;
}
export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
export type FlushRequest = { request_id: number } & (
  { reason: "close-window" | "merge-windows" | "exit" | "update" | "restore-layout" } |
  { reason: "agent-document"; doc_id: DocId }
);
export interface FlushResult { request_id: number; error: string | null }
export interface RuntimeInfo {
  /** `portable` is gone: QuanY ships as a per-user installer, a dev build or a `--workspace` copy. */
  mode: "dev" | "installed" | "workspace";
  version: string;
  data_dir: string;
  default_folder: string;
  capabilities: { autostart: boolean; file_association: boolean; in_app_update: boolean };
}
/**
 * What the host read back from the shell for one extension. `current_app` is the friendly name
 * Windows shows, so the UI can say who owns the extension today without touching the registry.
 */
export interface ExtensionDefaultStatus {
  extension: ".txt" | ".md";
  is_quany: boolean;
  has_user_choice: boolean;
  prog_id: string | null;
  current_app: string | null;
}
export interface DefaultAppStatus {
  txt: ExtensionDefaultStatus;
  md: ExtensionDefaultStatus;
  all_default: boolean;
}
export interface ApplyDefaultAppResult {
  status: DefaultAppStatus;
  opened_windows_settings: boolean;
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
/** One value that starts QuanY (or an older copy of it) when the user signs in. */
export interface AutostartEntry {
  source: "registry_run" | "startup_folder";
  /** The full registry key, or the `.lnk` path inside the Startup folder. */
  location: string;
  name: string;
  command: string;
  executable: string | null;
  executable_exists: boolean;
  points_to_current: boolean;
  task_manager_disabled: boolean;
}
export type AutostartState =
  | "enabled"
  | "disabled"
  | "disabled_by_task_manager"
  | "other_executable"
  | "broken_path";
export interface AutostartStatus {
  enabled: boolean;
  state: AutostartState;
  current_executable: string;
  current_entry: AutostartEntry | null;
  /** Entries left by an older portable copy, a stale path, `Jianji`, or a Startup shortcut. */
  legacy_entries: AutostartEntry[];
}
export interface StandbySettings {
  bindings: { main: Binding };
  autostart: boolean;
  autostart_status: AutostartStatus;
}
/** A `.txt` / `.md` registration that still points at an older or missing executable. */
export interface AssociationResidual {
  registry_key: string;
  command: string;
  executable: string | null;
  executable_exists: boolean;
}
export type LegacyKind = "portable" | "other_install" | "orphan_data" | "broken_reference";
export interface LegacyDataInfo {
  path: string;
  size_bytes: number;
  has_database: boolean;
  document_count: number | null;
  unsaved_draft_count: number | null;
  drafts_file_count: number;
}
/** One old QuanY copy, an orphaned `QuanY-Data`, or a registry reference to a missing one. */
export interface LegacyCandidate {
  id: string;
  kind: LegacyKind;
  exe_path: string | null;
  version: string | null;
  exe_size_bytes: number | null;
  modified_secs: number | null;
  data_dir: LegacyDataInfo | null;
  running_pids: number[];
  sources: string[];
  registry_refs: string[];
}
export interface LegacyScanRequest {
  include_common_dirs: boolean;
  extra_dirs: string[];
  max_depth?: number | null;
}
export interface LegacyScanReport {
  current_exe: string;
  current_version: string;
  scanned_roots: string[];
  items: LegacyCandidate[];
  autostart: AutostartStatus;
  association_stale_refs: AssociationResidual[];
  warnings: string[];
}
export interface LegacyCleanupTarget {
  id: string;
  exe_path: string | null;
  data_dir_path: string | null;
  delete_data_dir: boolean;
  stop_running: boolean;
}
export interface LegacyCleanupItemResult {
  id: string;
  ok: boolean;
  trashed_paths: string[];
  stopped_pids: number[];
  cleaned_registry_refs: string[];
  error: string | null;
}
export interface LegacyCleanupReport {
  results: LegacyCleanupItemResult[];
  autostart: AutostartStatus;
  association_stale_refs: AssociationResidual[];
}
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
const { invoke, Channel } = window.__TAURI__.core;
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
  reportWindowCrash: (message: string) => invoke<void>("report_window_crash", { message }),
  logWindowError: (message: string) => invoke<void>("log_window_error", { message }),
  forceCloseWindow: () => invoke<void>("force_close_window"),
  exit: () => invoke<void>("request_app_exit"),
  requestForceExit: () => invoke<void>("request_force_exit"),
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
  reveal: (doc_id: DocId | null = null, relative: string | null = null) =>
    invoke<void>("open_document_location", { doc_id, relative }),
  deleteDocument: (doc_id: DocId, expected_path: string) => invoke<void>("delete_document_permanently", { doc_id, expected_path }),
  bookmarkTab: (tab_id: TabId, place: Place) => invoke<void>("bookmark_tab", { tab_id, place }),
  chooseFolder: (directory: string | null = null) => invoke<string | null>("choose_folder", { directory }),
  choosePath: (save: boolean, name: string | null = null, preferred_format: import("./formats").DocumentExtension | null = null) =>
    invoke<string | null>("choose_document_path", { save, name, preferred_format }),
  createFile: (name: string, relative_dir: string | null) =>
    invoke<TabId>("create_file_in_folder", { name, relative_dir }),
  openWorkspaceDocument: (relative: string, read_only = false) => invoke<TabId>("open_workspace_document", { relative, read_only }),
  scanFolder: () => invoke<FolderView>("scan_folder"),
  waitFolderChange: (after: number | null) => invoke<number | null>("wait_folder_change", { after }),
  searchFolder: (term: string, onHit: (hit: SearchHit) => void, options: SearchOptions | null = null) =>
    invoke<SearchResult>("search_folder_contents", { term, options, on_hit: new Channel(onHit) }),
  cancelSearch: () => invoke<void>("cancel_folder_search"),
  /** Replace across the ticked files only, snapshotting every open document first. */
  replaceInFolder: (request: FolderReplaceRequest) =>
    invoke<FolderReplaceReport>("replace_in_folder", { request }),
  revisions: (doc_id: DocId) => invoke<Revision[]>("list_revisions", { doc_id }),
  readRevision: (doc_id: DocId, seq: number) => invoke<string>("read_revision", { doc_id, seq }),
  /** Read-only: the body of the linked file as it is on disk right now, decoded with its own encoding. */
  readDocumentDiskBody: (doc_id: DocId) => invoke<string>("read_document_disk_body", { doc_id }),
  createRevision: (doc_id: DocId, label: string | null = null, source: string | null = null, pinned: boolean | null = null) =>
    invoke<void>("create_revision", { doc_id, label, source, pinned }),
  /** Rename a snapshot and/or pin it; omitted fields keep their current value. */
  updateRevisionMeta: (doc_id: DocId, seq: number, label: string | null = null, pinned: boolean | null = null) =>
    invoke<Revision>("update_revision_meta", { doc_id, seq, label, pinned }),
  recordRecent: (doc_id: DocId) => invoke<void>("record_recent_document", { doc_id }),
  listPrefs: () => invoke<Record<string, Json>>("list_prefs"),
  setPref: (key: string, value: Json) => invoke<void>("set_pref", { key, value }),
  runtimeInfo: () => invoke<RuntimeInfo>("runtime_info"),
  openDataDir: () => invoke<void>("open_data_dir"),
  standbySettings: () => invoke<StandbySettings>("standby_settings"),
  setAutostart: (enabled: boolean) => invoke<AutostartStatus>("set_autostart", { enabled }),
  /** Remove every startup entry that does not point at this build, leaving a valid one alone. */
  clearLegacyAutostart: () => invoke<AutostartStatus>("clear_legacy_autostart"),
  /** Re-point QuanY's own `.txt` / `.md` registrations at this build; returns what is left. */
  repairStaleAssociations: () => invoke<AssociationResidual[]>("repair_stale_associations"),
  /** Manual, on-demand sweep for old copies, orphaned libraries and dead references. */
  scanLegacyInstallations: (request: LegacyScanRequest) => invoke<LegacyScanReport>("scan_legacy_installations", { request }),
  /** Move the selected items to the Recycle Bin (never a hard delete) and clean their registry refs. */
  cleanupLegacyInstallations: (targets: LegacyCleanupTarget[]) => invoke<LegacyCleanupReport>("cleanup_legacy_installations", { targets }),
  revealLegacyPath: (path: string) => invoke<void>("reveal_legacy_path", { path }),
  checkUpdate: () => invoke<UpdateCheck>("check_update"),
  downloadUpdate: () => invoke<void>("download_update"),
  installUpdate: () => invoke<void>("install_update"),
  openReleases: () => invoke<void>("open_releases"),
  /** 只读：当前 `.txt` / `.md` 的系统默认打开方式。绝不写注册表。 */
  getDefaultAppStatus: () => invoke<DefaultAppStatus>("get_default_app_status"),
  /** 只为 `true` 的扩展名注册用户级候选，并在受 UserChoice 保护时打开 Windows 设置页。 */
  applyDefaultApps: (txt: boolean, md: boolean) => invoke<ApplyDefaultAppResult>("apply_default_apps", { txt, md }),
  /** Legacy entry: offers both extensions, then lets Windows ask. The dialog supersedes it. */
  openDefaultApps: () => invoke<void>("open_default_apps"),
  /** Read a document-relative image as a `data:` URL. The host confines it to the document folder. */
  readDocumentAsset: (doc_id: DocId, relative_path: string) => invoke<string>("read_document_asset", { doc_id, relative_path }),
  /** Store a pasted screenshot beside the document and return its `assets/<name>` reference. */
  saveDocumentImage: (doc_id: DocId, bytes: number[]) => invoke<string>("save_document_image", { doc_id, bytes }),
  /** Open a document an in-text relative link points at; the answer is its document id. */
  openRelativeDocument: (doc_id: DocId, relative_path: string) =>
    invoke<DocId>("open_relative_document", {
      doc_id,
      // `./ch02.md` is how a sibling link is usually written; the host wants the bare path.
      relative_path: relative_path.replace(/^\.[\\/]/, ""),
    }),
  /** Images in the document's `assets/` folder that no Markdown body there mentions. */
  listUnusedAssets: (doc_id: DocId) => invoke<string[]>("list_unused_assets", { doc_id }),
  /** Delete the given unused images; every name must be a bare file name. */
  deleteUnusedAssets: (doc_id: DocId, names: string[]) =>
    invoke<number>("delete_unused_assets", { doc_id, names }),
  /** Ask for a path and write a standalone HTML page there; `null` when the dialog was cancelled. */
  exportHtmlFile: (suggested_name: string, html: string) =>
    invoke<string | null>("export_html_file", { suggested_name, html }),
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
  /** Release one external status slot; every window is told, so the status bar updates at once. */
  clearExternalStatusSlot: (source: string) => invoke<void>("clear_external_status_slot", { source }),
  /** Where the MCP server binary is and which folder to open, for the config generator. */
  mcpSetupInfo: () => invoke<McpSetupInfo>("mcp_setup_info"),
  /** The external pipes that loaded, plus one readable reason per skipped row. */
  inspectExternalPipes: () => invoke<PipeListing>("inspect_external_pipes"),
  /** Reveal `pipes.json` in Explorer, or its folder when the file does not exist yet. */
  openPipesConfigDir: () => invoke<void>("open_pipes_config_dir"),
  /** Write an example `pipes.json`; never over a non-empty file the reader already has. */
  createPipesTemplate: () => invoke<string>("create_pipes_template"),

  /* ------------------------------------------------ the standalone outline window & workspace CRUD */

  /** Open the standalone outline window beside this editor, or focus the one already open. */
  openOutlineWindow: () => invoke<boolean>("open_outline_window"),
  /** Destroy the standalone outline window; the answer is always `false` — it is not open. */
  closeOutlineWindow: () => invoke<boolean>("close_outline_window"),
  toggleOutlineWindow: () => invoke<boolean>("toggle_outline_window"),
  isOutlineWindowOpen: () => invoke<boolean>("is_outline_window_open"),
  /** Push the headings of the visible document to the standalone outline panel. */
  publishOutline: (
    doc_id: DocId,
    doc_title: string,
    items: readonly OutlineEntry[],
    active_index: number,
    force = false,
  ) => invoke<void>("publish_outline", { doc_id, doc_title, items, active_index, force }),
  getCachedOutline: () => invoke<CachedOutline>("get_cached_outline"),
  /** Ask a main editor to scroll to a line; `null` follows whichever editor is active. */
  jumpWindowLine: (target_window: string | null, doc_id: DocId, line: number) =>
    invoke<void>("jump_window_line", { target_window, doc_id, line }),
  createDirectoryInFolder: (name: string, relative_parent: string | null) =>
    invoke<string>("create_directory_in_folder", { name, relative_parent }),
  /** `new_name` is the bare name: the host keeps the source extension of a file. */
  renameWorkspacePath: (relative: string, new_name: string) =>
    invoke<string>("rename_workspace_path", { relative, new_name }),
  moveWorkspacePath: (relative: string, target_dir: string | null) =>
    invoke<string>("move_workspace_path", { relative, target_dir }),
  /** `expected_path` is the absolute path the confirmation showed, re-checked by the host. */
  deleteWorkspacePath: (relative: string, expected_path: string) =>
    invoke<void>("delete_workspace_path", { relative, expected_path }),

  /* ------------------------------------------------ links, cards and external pipes */

  /** Hand an `http(s)` link to the default browser; the host validates the URL before spawning. */
  openExternalUrl: (url: string) => invoke<void>("open_external_url", { url }),
  /** The configured command-line tools a selection can be sent through. Read-only. */
  listExternalPipes: () => invoke<PipeSummary[]>("list_external_pipes"),
  /** Feed a selection to one pipe on stdin and take back what it wrote on stdout. */
  runExternalPipe: (pipe_id: string, input: string) => invoke<string>("run_external_pipe", { pipe_id, input }),
};
