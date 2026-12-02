import { ChangeSet, type Text } from "@codemirror/state";
import { locale, onLanguageChange, t } from "./i18n";
import { initResearch } from "./research.js";
import { literalSearch } from "./search";
import { initKeys, localAction } from "./shortcuts.js";
import { desktop, standby, library, folderFilePath, type FolderFile, type DraftEdits, type Details, type Desk, type Entry, type Note, type Place, type Saved } from "./ipc.js";
import { initFind, openFind, resetFind } from "./find.js";
import { writing, loadWriting, selectText, lockWriting, onTextChange } from "./writing";
import { count, el, setGoal, setFocusMode, settings, setDirectory, saveDelay, status, title, untitled } from "./view.js";

let entries: Entry[] = [];
let current: number;
type Publish = (entries: Entry[], current: number, clearSearch: boolean) => void;
let publish: Publish;
let removedPath: (path: string) => void;
let lastPlace: Place;
let revision = 0, committed = 0;
let pending: Promise<void> | undefined;
let quiet: number, deadline: number | undefined;
let ready = false, busy = false;
let path: string | null;
let savedTitle: string, savedBody: Text, txtPending: boolean;
let staged = 0, changes = ChangeSet.empty(0);
let sending: {version: number; doc: Text; note: DraftEdits} | undefined;
let folder: string;
const confirm = el<HTMLDialogElement>("confirm");

function errorMessage(error: unknown, retry?: () => void) {
  el("error-text").textContent = String(error);
  el("error").hidden = false;
  el("retry").dataset.retry = String(!!retry);
  el("retry").textContent = t(retry ? "重试" : "知道了");
  el("retry").onclick = () => { el("error").hidden = true; waitForStartupNotice = false; if (retry) retry(); else void drainShellFiles(); };
}

function open(note: Note, clearSearch = false) {
  current = note.id;
  title.value = note.title;
  lastPlace = note.place;
  loadWriting(note.body, lastPlace);
  path = note.path;
  savedTitle = note.title;
  savedBody = writing.state.doc;
  changes = ChangeSet.empty(savedBody.length);
  sending = undefined;
  txtPending = note.pending;
  committed = 0;
  staged = revision = note.pending ? 1 : 0;
  displayPath();
  resetFind();
  el("error").hidden = true;
  setGoal(entries.find(entry=>entry.id===current)!.goal);
  count();
  setModified(note.modified);
  updateReference();
  status(note.pending ? "TXT 待写入" : path ? "已保存" : "本地草稿", note.pending ? "dirty" : "saved");
  if (note.notice) { status("本地恢复稿"); errorMessage(note.notice); }
  publish(entries, current, clearSearch);
}

function show(desk: Desk, clearSearch = true) {
  folder = desk.folder;
  setDirectory(folder);
  entries = desk.entries;
  open(desk.note, clearSearch);
}

function stopTimers() {
  clearTimeout(quiet);
  clearTimeout(deadline);
  deadline = undefined;
}

function setModified(value:number) {
  el("modified").textContent=new Date(value).toLocaleDateString(locale,{year:"numeric",month:"long",day:"numeric",weekday:"long"});
}
function displayPath() {
  const label = el("filepath");
  label.textContent = path ?? folder;
  label.title = (path ?? folder) + t("（点击打开所在目录）");
}

async function followPath() {
  const id = current, previous = path;
  if (!previous) return;
  const located = await library.followPath(id);
  if (!located || current !== id || path !== previous || located === previous) return;
  path = located;
  displayPath();
  publish(entries, current, false);
  if (revision !== committed && el("save").dataset.state === "error" && !composing && !busy && !pending) autoSave();
}

function saved(result: Saved) {
  setModified(result.entry.modified);
  path = result.path;
  displayPath();
  entries = [result.entry, ...entries.filter(item => item.id !== current)];
  publish(entries, current, false);
}

function draftLabel(doc: Text, name: string) {
  let first = name.trim();
  if (!first) {
    const lines = doc.iterLines();
    for (let line = lines.next(); !line.done; line = lines.next()) {
      first = line.value.trimStart();
      if (first) break;
    }
  }
  // 目录预览最多 80 个码点，无需展开长段的剩余文字。
  return Array.from(first.slice(0, 160)).slice(0, 80).join("");
}

function encodeEdits(batch: ChangeSet, before: Text, after: Text): DraftEdits["edits"] {
  const ranges: {from: number; to: number; start: number; end: number}[] = [];
  const splitsPair = (doc: Text, pos: number) =>
    pos > 0 && pos < doc.length && /[\uD800-\uDBFF][\uDC00-\uDFFF]/.test(doc.sliceString(pos - 1, pos + 1));
  // DOM 差分可以只改变一个代理码元。跨进程传输时两侧都扩到完整字符。
  batch.iterChangedRanges((from,to,start,end) => {
    if (splitsPair(before,from) || splitsPair(after,start)) { from--; start--; }
    if (splitsPair(before,to) || splitsPair(after,end)) { to++; end++; }
    const previous = ranges.at(-1);
    if (previous && from <= previous.to) { previous.to = Math.max(previous.to,to); previous.end = Math.max(previous.end,end); }
    else ranges.push({from,to,start,end});
  });
  return ranges.map(({from,to,start,end}) => ({from,to,insert:after.sliceString(start,end)}));
}

async function stage() {
  if (staged < revision) {
    if (!sending) {
      const doc = writing.state.doc, name = title.value;
      if (path && !txtPending && doc.eq(savedBody) && name === savedTitle) {
        changes = ChangeSet.empty(doc.length);
        committed = staged = revision;
        return;
      }
      sending = {version: revision, doc, note: {id:current, title:name, label:draftLabel(doc,name),
        place:position(), token:crypto.randomUUID(), length:changes.length, edits:encodeEdits(changes,savedBody,doc)}};
      changes = ChangeSet.empty(doc.length);
    }
    // 等待应答时新的编辑进入下一批；失败保留原收据，按同一批次重试。
    await library.stage(sending.note);
    savedBody = sending.doc;
    savedTitle = sending.note.title;
    lastPlace = sending.note.place;
    staged = sending.version;
    txtPending = true;
    sending = undefined;
  }
}

async function write() {
  while (committed < revision) {
    if (composing && !busy) return;
    status("正在保存", "dirty");
    await stage();
    if (committed === revision) break;
    const version = staged;
    const result = await library.publish(current);
    txtPending = false;
    committed = version;
    saved(result);
  }
  status("已保存");
}

function position(): Place {
  return { start: writing.state.selection.main.from, end: writing.state.selection.main.to, top: writing.scrollDOM.scrollTop };
}

async function flush() {
  stopTimers();
  if (committed === revision) return true;
  pending ??= write().finally(() => { pending = undefined; });
  try {
    await pending;
    if (el("error").dataset.kind === "save") el("error").hidden = true;
    return true;
  } catch (error) {
    status("尚未保存", "error");
    el("error").dataset.kind = "save";
    errorMessage(error, autoSave);
    return false;
  }
}

function autoSave() {
  if (composing) return;
  void flush().then(saved => { if (saved) void drainShellFiles(); });
}

function scheduleSave() {
  clearTimeout(quiet);
  quiet = window.setTimeout(autoSave, saveDelay());
  deadline ??= window.setTimeout(autoSave, Math.max(saveDelay(), 4000));
}
function changed() {
  revision++;
  status("等待保存", "dirty");
  scheduleSave();
}
title.oninput = changed;
onTextChange(update => {
  changes = changes.compose(update.changes);
  changed();
  count();
});
window.addEventListener("blur", () => { if (!busy) autoSave(); });

async function action(task: () => Promise<void>, saveFirst = true) {
  if (busy || !ready) return;
  busy = true;
  title.readOnly = true;
  lockWriting(true);
  try {
    if (saveFirst) {
      if (!await flush()) return;
      const place = position();
      if (place.start !== lastPlace.start || place.end !== lastPlace.end || place.top !== lastPlace.top) {
        await library.bookmark(current, place);
        lastPlace = place;
      }
    }
    await task();
    return true;
  } catch (error) {
    el("error").dataset.kind = "action";
    errorMessage(error);
  } finally {
    title.readOnly = busy = false;
    lockWriting(false);
    void drainShellFiles();
  }
}

let shellPending = false, draining = false, composing = false, waitForStartupNotice = false;
// An Explorer launch may arrive during IME input, a modal dialog, or an in-flight save.
async function drainShellFiles() {
  if (!shellPending || !ready || busy || draining || composing || document.querySelector("dialog[open]")) return;
  if (waitForStartupNotice && !el("error").hidden) return;
  waitForStartupNotice = false;
  draining = true;
  shellPending = false;
  const opened = await action(async () => {
    await standby.display(false);
    quickLayout(false);
    const batch = await library.openShellFiles();
    if (batch.desk) show(batch.desk);
    if (batch.errors.length) errorMessage(batch.errors.join("\n"));
    writing.focus();
  });
  draining = false;
  if (!opened) { shellPending = true; return; }
  if (shellPending) void drainShellFiles();
}
function requestShellOpen() { shellPending = true; void drainShellFiles(); }
document.addEventListener("compositionstart", () => { composing = true; });
document.addEventListener("compositionend", () => {
  composing = false;
  if (revision !== committed) { stopTimers(); scheduleSave(); }
  setTimeout(drainShellFiles, 0);
});
document.addEventListener("close", () => { queueMicrotask(drainShellFiles); }, true);

export function createManuscript(name: string) {
  return action(async () => {
    show(await library.create(name, ""));
    writing.focus();
  });
}
el("new").onclick = () => createManuscript("");

export function openManuscript(id: number, term = "") {
  return action(async () => {
    if (id !== current) open(await library.select(id));
    writing.focus();
    if (term) {
      const match = literalSearch(term).exec(writing.state.doc.toString());
      if (match) selectText(match.index, match.index + match[0].length);
    }
  });
}

export function openFolderFile(file: FolderFile) {
  return action(async () => {
    await followPath();
    if (folderFilePath(file).toLowerCase() !== path?.toLowerCase()) {
      show(await library.openWorkspaceFile(file), false);
    }
    writing.focus();
  });
}

export function editDetails(id:number, details:Details) {
  return action(async()=>{
    const entry=await library.setDetails(id,details);
    entries=entries.map(item=>item.id===id?entry:item);
    setGoal(entry.goal);
    count();
    publish(entries,current,false);
  });
}

el("filepath").onclick = () => action(() => library.openLocation(current), false);
el("open-file").onclick = () => action(async () => {
  const desk = await library.open();
  if (desk) show(desk);
  writing.focus();
});
el("save-file").onclick = () => action(async () => {
  if (!path && revision === committed) revision++;
  await flush();
  writing.focus();
}, false);
el("save-as").onclick = () => action(async () => {
  stopTimers();
  // 切换目标前先等在途写入结束；原路径报错时仍可将恢复稿另存到可用目录。
  if (pending) await flush();
  try {
    const place = position();
    while (staged < revision) await stage();
    await library.bookmark(current, place);
    lastPlace = place;
    const result = await library.saveAs(current);
    if (result) {
      txtPending = false;
      committed = revision;
      lastPlace = place;
      saved(result);
      count();
      status("已保存");
      el("error").hidden = true;
    }
  } finally {
    if (revision !== committed) autoSave();
  }
  writing.focus();
}, false);
type Source = number | FolderFile;
type RemovalKind = "hide" | "delete";
type RemovalTarget = { source: Source; title: string; path: string | null };

function confirmRemoval(targets: RemovalTarget[], kind: RemovalKind, final = false) {
  const deleting = kind === "delete", batch = targets.length > 1;
  const first = targets[0]!;
  const heading = batch ? deleting ? "删除选中的 {n} 项？" : "移出选中的 {n} 项？"
    : deleting ? "删除这篇手稿？" : "从稿本移除这篇手稿？";
  el("confirm-heading").textContent = t(final ? "确认永久删除？" : heading).replace("{n}", String(targets.length));
  const message = batch
    ? deleting ? "将永久删除下列手稿、关联的 TXT 和版本历史。" : "已保存的 TXT 会保留，有内容的本地稿会先保存为 TXT。"
    : deleting
      ? first.path ? "将永久删除“{title}”的 TXT 文件、恢复稿及版本历史。" : "“{title}”没有关联 TXT，将永久删除本地手稿和版本历史。"
      : first.path ? "“{title}” 将从稿本移除。已保存的 TXT 文件会保留。" : "移除“{title}”？有内容的本地稿会先保存为 TXT。";
  el("confirm-text").textContent = t(message).replace("{title}", () => first.title) + (final ? " " + t("此操作无法撤销，请核对手稿和路径。") : "");
  el("confirm-path").textContent = batch ? targets.map(item => item.path ?? item.title).join("\n") : first.path;
  el("confirm-proof").hidden = !final;
  const word = el<HTMLInputElement>("confirm-word"), accept = el<HTMLButtonElement>("confirm-accept");
  word.value = "";
  accept.textContent = t(final ? "永久删除" : deleting ? "继续删除" : "移除手稿");
  accept.classList.toggle("danger", deleting);
  accept.disabled = final;
  word.oninput = () => { accept.disabled = word.value.trim() !== t("删除"); };
  confirm.returnValue = "cancel";
  const answer = new Promise<boolean>(resolve => confirm.addEventListener("close",
    () => resolve(confirm.returnValue === "accept" && (!final || word.value.trim() === t("删除"))), {once: true}));
  confirm.showModal();
  if (final) word.focus();
  return answer;
}
export async function removeManuscripts(sources: Source[], kind: RemovalKind) {
  let completed = false;
  await action(async () => {
    const targets: RemovalTarget[] = [];
    for (const source of sources) {
      const target = typeof source === "number" ? await library.removalTarget(source)
        : { title: source.relative.split("\\").pop()!, path: folderFilePath(source) };
      targets.push({...target, source, title: target.title || untitled()});
    }
    if (!await confirmRemoval(targets, kind)) return;
    if (kind === "delete" && !await confirmRemoval(targets, kind, true)) return;
    // 最后处理当前稿，整批只切换一次正文；每次成功都同步侧栏，失败时可以继续处理剩余项。
    const isCurrent = (target: RemovalTarget) => typeof target.source === "number" ? target.source === current
      : target.path!.toLowerCase() === path?.toLowerCase();
    targets.sort((a, b) => Number(isCurrent(a)) - Number(isCurrent(b)));
    for (const target of targets) {
      const id = typeof target.source === "number" ? target.source : await library.workspaceFileId(target.source);
      const next = await library.remove(id, kind === "hide" ? {kind} : {kind, path: target.path});
      if (next) show(next, false);
      else {
        entries = entries.filter(entry => entry.id !== id);
        publish(entries, current, false);
        updateReference();
      }
      if (target.path) removedPath(target.path);
    }
    completed = true;
    writing.focus();
  }, sources.some(source => typeof source !== "number" || source === current));
  return completed;
}
el("remove").onclick = () => removeManuscripts([current], "hide");

function isQuick() { return document.body.classList.contains("quick"); }
function quickLayout(on:boolean) {
  document.body.classList.toggle("quick",on);
  el("quick-label").textContent=t(on ? "展开主窗口" : "速记窗");
}
export function installPreparedUpdate(runInstall: () => Promise<void>) {
  // 安装更新前走与退出相同的保存门槛，确保当前手稿与便笺落盘后再交由 NSIS 覆盖重启。
  writing.contentDOM.blur();
  title.blur();
  return action(async () => {
    await followPath();
    await library.closeMemos();
    await runInstall();
  });
}

type Intent="quick"|"full"|"quit"|"hide";
function dispatch(intent:Intent) {
  // 所有隐藏和退出都走保存门槛，写盘失败时用户仍能看到错误并另存为。
  if(intent==="hide" || intent==="quit"){
    writing.contentDOM.blur();title.blur();
    return action(async()=>{
      await followPath();
      if(intent==="hide")await desktop.hide();else{await library.closeMemos();await desktop.destroy();}
    });
  }
  return action(async()=>{
    if(intent==="quick" && !confirm.open){
      for(const dialog of document.querySelectorAll<HTMLDialogElement>("dialog[open]"))dialog.close();
      resetFind();
    }
    const quick=intent==="quick";
    await standby.display(quick);
    quickLayout(quick);
    writing.focus();
  },false);
}
el("quick-toggle").onclick=()=>dispatch(isQuick()?"full":"quick");
el("quick-new").onclick=()=>el("new").click();
el("stow").onclick=()=>dispatch("hide");
document.addEventListener("keydown", e => {
  const key=e.key.toLowerCase();
  if(key==="f5" || (e.ctrlKey && key==="r"))e.preventDefault();
  if(e.isComposing || !ready || document.querySelector("dialog[open]")) return;
  if(key==="enter" && e.target===title){e.preventDefault();writing.focus();}
  const command=localAction(e);
  if(command){
    e.preventDefault();
    if(e.repeat)return;
    if(command==="find" || command==="replace") openFind(command==="replace");
    else {
      const target={new:"new",open:"open-file",save:"save-file",saveAs:"save-as",settings:"options",focus:"focus",quick:"quick-toggle",switcher:"switch-open",goLine:"line-open"}[command];
      el(target).click();
    }
  } else if(key==="escape" && isQuick()){e.preventDefault();void dispatch("hide");}
  else if(key==="escape" && document.body.classList.contains("focused"))setFocusMode(false);
});

async function boot() {
  try {
    await standby.setLanguage(locale === "en");
    const initial = await library.start();
    show(initial.desk, false);
    const prefs=await standby.read();
    initKeys(prefs.bindings,prefs.autostart);
    if (initial.shell) await standby.display(false);
    quickLayout(!initial.shell && prefs.compact);
    const notices = [initial.desk.note.notice, ...initial.errors, ...Object.values(prefs.bindings).map(b => b.issue)].filter(Boolean);
    waitForStartupNotice = !!initial.desk.note.notice;
    if (notices.length) errorMessage(notices.join("\n"));
    await desktop.listen<Intent | "open-files">("standby-action", e => {
      if (e.payload === "open-files") requestShellOpen();
      else void dispatch(e.payload);
    });
    await desktop.onCloseRequested(async e => {
      e.preventDefault();
      await dispatch(el<HTMLInputElement>("resident").checked ? "hide":"quit");
    });
    title.disabled = false;
    lockWriting(false);
    ready = true;
    writing.focus();
    if (await library.hasShellFiles() || shellPending) requestShellOpen();
    void standby.registerTxt().catch(e => errorMessage(e));
  } catch (error) {
    status("稿本未打开", "error");
    errorMessage(error, boot);
  }
}
const fileMenu=el<HTMLDetailsElement>("file-menu");
fileMenu.addEventListener("click",e=>{if((e.target as Element).closest("button"))fileMenu.open=false;});
document.addEventListener("pointerdown",e=>{if(!fileMenu.contains(e.target as Node))fileMenu.open=false;});
const updateReference=initResearch(()=>current,()=>entries,action,async version=>{
  title.value=version.title;
  writing.dispatch({changes: {from: 0, to: writing.state.doc.length, insert: version.body}, selection: {anchor: 0}});
  changed();await flush();writing.focus();
},e=>errorMessage(e));
settings(value => { folder = value; displayPath(); });
initFind();
export function startEditor(onLibraryChange: (entries: Entry[], current: number, clear: boolean, path: string | null) => void,
  onRemove: (path: string) => void) {
  publish = (entries, current, clear) => onLibraryChange(entries, current, clear, path);
  removedPath = onRemove;
  // 独立于工作区目录，移出侧边栏范围后仍跟踪；轮询不会重建编辑器或修改选区。
  async function locate() {
    try {
      if (ready && path && !document.hidden) await followPath();
    } finally {
      window.setTimeout(locate, 1000);
    }
  }
  void locate();
  onLanguageChange(() => {
    if (!ready) return;
    quickLayout(isQuick());
    displayPath();
    setModified(entries.find(entry => entry.id === current)!.modified);
    el("retry").textContent = t(el("retry").dataset.retry === "true" ? "重试" : "知道了");
    updateReference();
  });
  void boot();
}
