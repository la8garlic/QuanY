import type { TabId, DocId, Place, DocumentSummary, DocumentData, StageDocument, Point, WindowSession, NewWindow, LayoutSnapshotSummary, TabDropTarget, DroppedPath, FolderView, OutlineEntry, CachedOutline, SearchHit, SearchOptions, FolderReplaceRequest, FolderReplaceReport, PipeSummary, PipeListing, McpSetupInfo, SearchResult, Revision, Json, FlushResult, RuntimeInfo, DefaultAppStatus, ApplyDefaultAppResult, WindowBootstrap, AutostartStatus, StandbySettings, AssociationResidual, LegacyScanRequest, LegacyScanReport, LegacyCleanupTarget, LegacyCleanupReport, UpdateCheck, SystemFont, ThemeListing, StatusSlotItem } from "./types";
import { desktop } from "./events";
const { invoke, Channel } = window.__TAURI__.core;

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
  choosePath: (save: boolean, name: string | null = null, preferred_format: import("../formats").DocumentExtension | null = null) =>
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
