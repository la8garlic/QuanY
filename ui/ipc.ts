/** 所有跨进程交互集中在这里，编辑界面只依赖稿件和稿本的类型。 */
export interface Details { tags: string[]; goal: number }
export interface Entry extends Details { id: number; title: string; modified: number }
export interface Place { start: number; end: number; top: number }
export interface Snapshot {id:number;title:string;body:string;place:Place}
export interface DraftEdits {id:number;title:string;label:string;place:Place;token:string;length:number;edits:{from:number;to:number;insert:string}[]}
export interface Note extends Snapshot { modified:number; path: string | null; pending: boolean; notice: string | null }
export interface Desk { entries: Entry[]; note: Note; folder:string }
export interface FolderView { root: string; files: string[]; errors: string[] }
export interface FolderFile { root: string; relative: string }
export function folderFilePath(file: FolderFile) { return [file.root.replace(/[\\/]$/, ""), file.relative].join("\\"); }
export interface Written {title:string;body:string}
export interface Revision {seq:number;title:string;written:number}
export interface SearchHit { id:number;snippet:string}
export interface Saved { entry: Entry; path: string }

interface DesktopWindow {
  onCloseRequested(handler: (event: { preventDefault(): void }) => Promise<void>): Promise<() => void>;
  minimize(): Promise<void>;
  toggleMaximize(): Promise<void>;
  isMaximized(): Promise<boolean>;
  close(): Promise<void>;
  destroy(): Promise<void>;
  hide(): Promise<void>;
  listen<T>(name:string,handler:(event:{payload:T})=>void):Promise<()=>void>;
}
declare global {
  interface Window {
    __TAURI__: {
      core: { invoke<T>(name: string, args?: Record<string, unknown>): Promise<T> };
      window: { getCurrentWindow(): DesktopWindow };
    };
  }
}
const { invoke } = window.__TAURI__.core;
/** 读写成功的应答只在数据库提交之后返回。 */
export const library = {
  setDetails:(id:number, details:Details)=>invoke<Entry>("set_details",{id,details}),
  nextSearch:()=>invoke<number>("next_search"),
  search:(term:string,generation:number)=>invoke<SearchHit[]>("search_notes",{term,generation}),
  reference:(id:number)=>invoke<Written>("reference_note",{id}),
  revisions:(id:number)=>invoke<Revision[]>("revisions",{id}),
  version:(id:number,seq:number)=>invoke<Written>("revision_text",{id,seq}),
  mark:(id:number)=>invoke<void>("mark_version",{id}),
  memos:()=>invoke<{id:number;preview:string}[]>("memo_list"),
  openMemo:(id:number|null)=>invoke<void>("open_memo",{id}),
  readMemo:()=>invoke<string>("memo_read"),
  writeMemo:(body:string)=>invoke<void>("memo_write",{body}),
  deleteMemo:()=>invoke<void>("memo_delete"),
  closeMemos:()=>invoke<void>("exit_editor"),
  start: () => invoke<{desk: Desk; shell: boolean; errors: string[]}>("start"),
  select: (id: number) => invoke<Note>("select_note", { id }),
  create: (title: string, body: string) => invoke<Desk>("create_note", { title, body }),
  stage: (note: DraftEdits) => invoke<void>("stage_note", {note}),
  publish: (id: number) => invoke<Saved>("publish_note", {id}),
  followPath: (id: number) => invoke<string | null>("follow_note_path", {id}),
  bookmark: (id: number, place: Place) => invoke<void>("bookmark", { id, place }),
  removalTarget: (id: number) => invoke<{title: string; path: string | null}>("note_removal_target", {id}),
  remove: (id: number, operation: {kind: "hide"} | {kind: "delete"; path: string | null}) =>
    invoke<Desk | null>("remove_note", {id, operation}),
  hasShellFiles: () => invoke<boolean>("has_shell_files"),
  openShellFiles: () => invoke<{desk: Desk | null; errors: string[]}>("open_shell_files"),
  open: () => invoke<Desk|null>("open_text"),
  chooseWorkspace: () => invoke<FolderView|null>("choose_workspace"),
  readWorkspace: () => invoke<FolderView|null>("read_workspace"),
  waitWorkspaceChange: (folder: string, after: number | null) =>
    invoke<number | null>("wait_workspace_change", {folder, after}),
  closeWorkspace: () => invoke<void>("close_workspace"),
  openWorkspaceFile: (file: FolderFile) => invoke<Desk>("open_workspace_file", {file}),
  workspaceFileId: (file: FolderFile) => invoke<number>("workspace_file_id", {file}),
  saveAs: (id:number) => invoke<Saved|null>("save_as",{id}),
  chooseFolder: () => invoke<string|null>("choose_folder"),
  setFolder: (path:string) => invoke<string>("set_folder",{path}),
  openLocation: (id:number) => invoke<void>("open_location",{id}),
};
/** 宿主发出关闭请求后，编辑器可等最后一笔写入落盘再销毁窗口。 */
export const desktop = window.__TAURI__.window.getCurrentWindow();

export type GlobalTarget="quick"|"main";
export type Bindings=Record<GlobalTarget,Binding>;
export interface Binding {key:string;issue:string|null}
/** 桌面设置的应答反映实际系统注册结果。 */
export const standby = {
  registerTxt: () => invoke<void>("register_txt_handler"),
  openDefaultApps: () => invoke<void>("open_default_apps"),
  setLanguage: (english: boolean) => invoke<void>("set_language", { english }),
  read: () => invoke<{bindings:Bindings;autostart:boolean;compact:boolean}>("standby_settings"),
  startup: (enabled:boolean) => invoke<boolean>("set_autostart",{enabled}),
  bind: (key:string,target:GlobalTarget) => invoke<Binding>("bind_summon",{key,target}),
  display: (compact:boolean) => invoke<void>("display_editor",{compact}),
};

export type RuntimeMode = "dev" | "portable" | "installed" | "workspace";
export interface RuntimeInfo {
  mode: RuntimeMode;
  version: string;
  data_dir: string;
  default_folder: string;
  capabilities: { autostart: boolean; file_association: boolean; in_app_update: boolean };
}
export const runtimeInfo = () => invoke<RuntimeInfo>("runtime_info");

export type UpdateCheck =
  | { status: "up-to-date"; version: string }
  | { status: "available"; version: string; notes: string | null };
export const updater = {
  check: () => invoke<UpdateCheck>("check_update"),
  download: () => invoke<void>("download_update"),
  install: () => invoke<void>("install_update"),
  openReleases: () => invoke<void>("open_releases"),
};
