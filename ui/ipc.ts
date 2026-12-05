
/** v2 wire types mirror the registered Rust commands and serde fields. */
export type Encoding = "utf-8" | "utf-8-bom" | "utf-16-le" | "utf-16-be" | "gb18030";
export interface Place { cursor_start: number; cursor_end: number; scroll_top: number }
export interface DocumentSummary {
  id: number;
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
export interface StageDocument {
  doc_id: number;
  base_version: number;
  token: string;
  utf16_length: number;
  edits: Edit[];
  place: Place;
}
export interface DocPatched {
  doc_id: number;
  doc_version: number;
  edits: Edit[];
  pending: boolean;
  modified: number;
}
export interface DocReloaded {
  doc_id: number;
  doc_version: number;
  summary: DocumentSummary;
}
export interface ExternalConflict {
  doc_id: number;
  path: string;
  disk_modified: number | null;
  missing: boolean;
}
export interface Point { x: number; y: number }
export interface Geometry extends Point { width: number; height: number; maximized: boolean }
export interface WindowTab { doc_id: number; read_only: boolean; layer_id: string | null }
/** The six semantic paper-and-ink colours shared by layers and margin tabs. */
export type LayerColor = "vermilion" | "cobalt" | "sage" | "amber" | "plum" | "slate";
export const LAYER_COLORS: readonly LayerColor[] = ["vermilion", "cobalt", "sage", "amber", "plum", "slate"];
/** The stylesheet class that binds a colour to the `--layer` / `--layer-soft` variables. */
export function layerColorClass(color: string) {
  return "layer-" + ((LAYER_COLORS as readonly string[]).includes(color) ? color : "slate");
}
export interface WindowLayer {
  id: string;
  name: string;
  color: LayerColor;
  visible: boolean;
  is_primary: boolean;
  active_doc: number | null;
}
export interface WindowSession {
  id: string;
  kind: "editor" | "quick";
  folder: string | null;
  geometry: Geometry | null;
  pinned: boolean;
  active_doc: number | null;
  z_order: number;
  tabs: WindowTab[];
  layers: WindowLayer[];
}
/** `anchor` bookmarks a line, `pin` references another document, `sticky` is a narration note. */
export type MarginKind = "anchor" | "pin" | "sticky";
export interface MarginNote {
  id: number;
  doc_id: number;
  kind: MarginKind;
  title: string;
  color: LayerColor;
  layer_id: string | null;
  target_doc_id: number | null;
  line_number: number;
  char_offset: number;
  excerpt: string;
  note_body: string;
  pinned_open: boolean;
  position: number;
  created: number;
  updated: number;
  target_doc_name: string | null;
  target_doc_path: string | null;
}
export interface CreateMarginNote {
  doc_id: number;
  kind: MarginKind;
  title: string;
  color?: LayerColor;
  layer_id?: string | null;
  target_doc_id?: number | null;
  line_number?: number;
  char_offset?: number;
  excerpt?: string;
  note_body?: string;
  pinned_open?: boolean;
  position?: number;
}
export interface UpdateMarginNote {
  title?: string;
  color?: LayerColor;
  /** Omit to keep the current binding; pass `null` to clear it. */
  layer_id?: string | null;
  note_body?: string;
  pinned_open?: boolean;
  line_number?: number;
  char_offset?: number;
  excerpt?: string;
}
export interface AnchorPosition { id: number; line_number: number; char_offset: number; excerpt?: string }
export type NewWindow = { kind: "empty" } | { kind: "document"; doc_id: number; read_only: boolean } |
  { kind: "path"; path: string };
export type TabDropTarget = { kind: "merge-into"; window_id: string } | ({ kind: "detach-at" } & Point);
export interface DroppedPath { path: string; kind: "directory" | "document" | "unsupported" }
export interface FolderView { root: string; directories: string[]; files: string[]; errors: string[] }
export interface SearchHit { relative: string; line: number; snippet: string; matches: number }
export interface SearchResult { hits: SearchHit[]; truncated: boolean; skipped_large: number; errors: string[]; cancelled: boolean }
export interface Revision { seq: number; written: number; created: number }
export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
export type FlushRequest = { request_id: number } & (
  { reason: "close-window" | "merge-windows" | "exit" | "update" } |
  { reason: "promote-quick-tab" | "agent-document"; doc_id: number }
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
  jump: { doc_id: number; line: number | null } | null;
}
interface Binding { key: string; issue: string | null }
export interface StandbySettings { bindings: { quick: Binding; main: Binding }; autostart: boolean }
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
interface Events {
  "doc-patched": DocPatched;
  "doc-reloaded": DocReloaded;
  "doc-external-conflict": ExternalConflict;
  "doc-external-cleared": number;
  "doc-jump": { doc_id: number; line: number | null };
  "doc-meta-changed": DocumentSummary;
  "document-deleted": number;
  "window-session-changed": WindowSession;
  "quick-refilled": [WindowSession, DocumentData];
  "windows-changed": null;
  "tab-merge-preview": { source_window: string; active: boolean };
  "prefs-changed": { key: string; value: Json };
  "standby-changed": null;
  "window-flush-request": FlushRequest;
  "window-flush-finished": number;
  "window-action-error": string;
  "themes-changed": ThemeListing;
  /** The layer stack or tab assignment of this window changed. */
  "layout-changed": WindowSession;
  /** The margin tabs of `doc_id` changed anywhere. */
  "margin-changed": { doc_id: number };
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
  windowFirstFrame: (doc_id: number | null = null) => invoke<void>("window_first_frame", { doc_id }),
  listWindows: () => invoke<WindowSession[]>("list_windows"),
  newWindow: (target: NewWindow) => invoke<WindowSession>("new_standalone_window", { target }),
  focusDocument: (window_id: string, doc_id: number) => invoke<void>("focus_window_document", { window_id, doc_id }),
  classifyDrop: (paths: string[]) => invoke<DroppedPath[]>("classify_dropped_paths", { paths }),
  createScratch: () => invoke<number>("create_scratch"),
  openDocument: (path: string, read_only = false) => invoke<number>("open_document", { path, read_only }),
  openExisting: (doc_id: number, read_only = false) => invoke<WindowSession>("open_existing_document", { doc_id, read_only }),
  setFolder: (folder: string | null) => invoke<WindowSession>("set_workspace_folder", { folder }),
  activateTab: (doc_id: number) => invoke<WindowSession>("activate_tab", { doc_id }),
  moveTab: (doc_id: number, position: number) => invoke<WindowSession>("move_tab", { doc_id, position }),
  closeTab: (doc_id: number) => invoke<WindowSession>("close_tab", { doc_id }),
  closeWindow: () => invoke<void>("close_editor_window"),
  setReadOnly: (doc_id: number, read_only: boolean) => invoke<WindowSession>("set_tab_read_only", { doc_id, read_only }),
  pin: (pinned: boolean) => invoke<WindowSession>("set_window_pinned", { pinned }),
  probeTabDrop: () => invoke<TabDropTarget>("probe_tab_drop", { source_window: desktop.label }),
  cancelTabDrop: () => invoke<void>("cancel_tab_drop"),
  detachTab: (doc_id: number, point: Point, inherit_folder: boolean) =>
    invoke<WindowSession>("detach_tab", { source_window: desktop.label, doc_id, screen_x: point.x, screen_y: point.y, inherit_folder }),
  transferTab: (doc_id: number, target_window: string, position: number) =>
    invoke<WindowSession>("transfer_tab", { source_window: desktop.label, target_window, doc_id, position }),
  mergeWindows: () => invoke<WindowSession>("merge_all_windows", { target_window: desktop.label }),
  reopenClosed: () => invoke<WindowSession | null>("reopen_last_closed"),
  summonQuick: () => invoke<void>("summon_quick"),
  summonMain: () => invoke<void>("summon_main"),
  promoteQuickTab: (doc_id: number) => invoke<void>("promote_quick_tab", { doc_id }),
  openSettings: () => invoke<void>("open_settings"),
  flushDone: (result: FlushResult) => invoke<void>("acknowledge_window_flush", { result }),
  exit: () => invoke<void>("request_app_exit"),
  listDocuments: () => invoke<DocumentSummary[]>("list_documents"),
  readDocument: (doc_id: number) => invoke<DocumentData>("read_document", { doc_id }),
  stage: (patch: StageDocument, external_hold: boolean) =>
    invoke<{ doc_version: number }>("stage_document", { patch, external_hold }),
  reloadDisk: (doc_id: number) => invoke<void>("reload_document_from_disk", { doc_id }),
  overwriteDisk: (doc_id: number) => invoke<DocumentSummary>("overwrite_document_to_disk", { doc_id }),
  publish: (doc_id: number, destination: string | null, automatic: boolean) =>
    invoke<DocumentSummary>("publish_document", { doc_id, destination, automatic }),
  nameDraft: (doc_id: number, name: string) => invoke<DocumentSummary>("publish_named_draft", { doc_id, name }),
  rename: (doc_id: number, new_name: string) => invoke<DocumentSummary>("rename_document_file", { doc_id, new_name }),
  toUtf8: (doc_id: number) => invoke<DocumentSummary>("convert_document_utf8", { doc_id }),
  followPath: (doc_id: number) => invoke<string | null>("follow_document_path", { doc_id }),
  adjacentDocument: (doc_id: number, direction: number) => invoke<string | null>("adjacent_document", { doc_id, direction }),
  reveal: (doc_id: number) => invoke<void>("open_document_location", { doc_id }),
  deleteDocument: (doc_id: number, expected_path: string) => invoke<void>("delete_document_permanently", { doc_id, expected_path }),
  bookmark: (doc_id: number, place: Place) => invoke<void>("bookmark_document", { doc_id, place }),
  chooseFolder: (directory: string | null = null) => invoke<string | null>("choose_folder", { directory }),
  choosePath: (save: boolean, name: string | null = null, preferred_format: import("./formats").DocumentExtension | null = null) =>
    invoke<string | null>("choose_document_path", { save, name, preferred_format }),
  createFile: (name: string, relative_dir: string | null) => invoke<number>("create_file_in_folder", { name, relative_dir }),
  openWorkspaceDocument: (relative: string, read_only = false) => invoke<number>("open_workspace_document", { relative, read_only }),
  scanFolder: () => invoke<FolderView>("scan_folder"),
  waitFolderChange: (after: number | null) => invoke<number | null>("wait_folder_change", { after }),
  searchFolder: (term: string, onHit: (hit: SearchHit) => void) =>
    invoke<SearchResult>("search_folder_contents", { term, on_hit: new Channel(onHit) }),
  cancelSearch: () => invoke<void>("cancel_folder_search"),
  revisions: (doc_id: number) => invoke<Revision[]>("list_revisions", { doc_id }),
  readRevision: (doc_id: number, seq: number) => invoke<string>("read_revision", { doc_id, seq }),
  createRevision: (doc_id: number) => invoke<void>("create_revision", { doc_id }),
  recordRecent: (doc_id: number) => invoke<void>("record_recent_document", { doc_id }),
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
  readDocumentAsset: (doc_id: number, relative_path: string) => invoke<string>("read_document_asset", { doc_id, relative_path }),
  /** Store a pasted screenshot beside the document and return its `assets/<name>` reference. */
  saveDocumentImage: (doc_id: number, bytes: number[]) => invoke<string>("save_document_image", { doc_id, bytes }),
  /** Enumerate installed font families. Cached by the host unless `refresh` is set. */
  listSystemFonts: (refresh = false) => invoke<SystemFont[]>("list_system_fonts", { refresh }),
  listThemes: () => invoke<ThemeListing>("list_themes"),
  openThemesDir: () => invoke<void>("open_themes_dir"),
  /** Write a ready-to-edit template modelled on `base_id`; never overwrites an existing file. */
  exportThemeTemplate: (base_id: string) => invoke<string>("export_theme_template", { base_id }),
  /** Rescan the theme folder and broadcast the result to every open window. */
  reloadThemes: () => invoke<ThemeListing>("reload_themes"),
  createLayer: (name: string, color: LayerColor | null = null, move_doc_id: number | null = null) =>
    invoke<WindowSession>("create_layer", { name, color, move_doc_id }),
  updateLayer: (layer_id: string, patch: {
    name?: string; color?: LayerColor; visible?: boolean; is_primary?: boolean;
  }) => invoke<WindowSession>("update_layer", { layer_id, ...patch }),
  focusOnlyLayer: (layer_id: string) => invoke<WindowSession>("focus_only_layer", { layer_id }),
  deleteLayer: (layer_id: string) => invoke<WindowSession>("delete_layer", { layer_id }),
  assignTabLayer: (doc_id: number, layer_id: string | null) =>
    invoke<WindowSession>("assign_tab_layer", { doc_id, layer_id }),
  reorderLayers: (layer_ids: string[]) => invoke<WindowSession>("reorder_layers", { layer_ids }),
  listMarginNotes: (doc_id: number) => invoke<MarginNote[]>("list_margin_notes", { doc_id }),
  createMarginNote: (input: CreateMarginNote) => invoke<MarginNote>("create_margin_note", { input }),
  updateMarginNote: (id: number, patch: UpdateMarginNote) =>
    invoke<MarginNote>("update_margin_note", { id, patch }),
  syncMarginAnchors: (doc_id: number, updates: AnchorPosition[]) =>
    invoke<void>("sync_margin_anchors", { doc_id, updates }),
  deleteMarginNote: (id: number) => invoke<void>("delete_margin_note", { id }),
  /** Read a document for the reference deck. The host confines it to this window's tabs and pins. */
  readReference: (doc_id: number) => invoke<DocumentData>("read_document_for_reference", { doc_id }),
};
