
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
