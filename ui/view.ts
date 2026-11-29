import { locale, onLanguageChange, t, type Message } from "./i18n";
import { writing, mountWriting, wrapWriting } from "./writing";
import { characters } from "./statistics";
/** 固定模板中的控件在编译时约定类型，动态稿件标题始终作为文本显示。 */
export const el = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
export const title = el<HTMLInputElement>("title");
mountWriting(el("body"));
export const untitled = () => t("未命名手稿");
import { library } from "./ipc.js";
let goal = 0;
export function setGoal(target:number) { goal = target; }
export function count() {
  const n = writing.state.field(characters);
  el("count").textContent = n.toLocaleString(locale) + (goal ? " / " + goal.toLocaleString(locale) : "") + (locale === "zh-CN" ? " 字" : (goal || n) === 1 ? " character" : " characters");
  const bar = el<HTMLProgressElement>("goal-progress");
  bar.hidden = !goal;
  if (goal) { bar.max=goal; bar.value=n; }
}
let saveMessage: Message = "正在打开稿本";
export function status(text: Message, state = "saved") {
  saveMessage = text;
  el("save").textContent = t(text);
  el("save").dataset.state = state;
}

export function setFocusMode(on: boolean) {
  document.body.classList.toggle("focused", on);
  el("focus").setAttribute("aria-pressed", String(on));
  el("focus-label").textContent = t(on ? "退出专注" : "专注");
  writing.focus();
}

let directory = "";
export function setDirectory(value: string) {
  directory = value;
  el<HTMLInputElement>("folder").value = value;
}
export const saveDelay = () => Number(el<HTMLSelectElement>("delay").value);

export function settings(onDirectory: (value: string) => void) {
  const root = document.documentElement;
  const panel = el<HTMLDialogElement>("panel");
  const input = el<HTMLInputElement>("folder"), hint = el("folder-info");
  const note = () => t("新稿首次保存时在此创建 TXT；已有文件继续保存到原位置。");
  function preview() {
    // 只读取开头的小段文本，打开设置时不展开长稿。
    el("preview-title").textContent = title.value.slice(0, 80) || t("手稿标题");
    el("preview-body").textContent = writing.state.doc.sliceString(0, 180).trim() || t("在这里写下正文…");
  }
  const refresh = () => {
    if (panel.open) preview();
    hint.textContent = note();
    el("save").textContent = t(saveMessage);
    el("focus-label").textContent = t(document.body.classList.contains("focused") ? "退出专注" : "专注");
    count();
  };
  refresh();
  onLanguageChange(refresh);
  el("options").onclick = () => {
    preview();
    input.value = directory;
    hint.textContent = note();
    panel.showModal();
  };
  async function updateFolder(pick: boolean) {
    const buttons = [el<HTMLButtonElement>("browse"), el<HTMLButtonElement>("apply-folder")];
    buttons.forEach(b => b.disabled = true);
    try {
      const value = await (pick ? library.chooseFolder() : library.setFolder(input.value.trim()));
      if (value !== null) { setDirectory(value); onDirectory(value); hint.textContent = t("目录已保存，新稿将在此创建 TXT。"); }
    } catch (error) { hint.textContent = String(error); }
    finally { buttons.forEach(b => b.disabled = false); }
  }
  el("browse").onclick = () => updateFolder(true);
  el("apply-folder").onclick = () => updateFolder(false);
  input.onkeydown = e => { if (e.key === "Enter") el("apply-folder").click(); };
  const controls = ["font","delay"].map(id=>el<HTMLSelectElement>(id));
  for (const control of controls) {
    const value = localStorage.getItem(control.id);
    if (Array.from(control.options).some(o => o.value === value)) control.value = value!;
  }
  // 保留已保存的偏好键，原生单选框负责方向键导航。
  const choices = Array.from(panel.querySelectorAll<HTMLInputElement>('input[type="radio"]'));
  for (const choice of choices) {
    if (localStorage.getItem(choice.name) === choice.value) choice.checked = true;
  }
  const wrap = el<HTMLInputElement>("wrap");
  wrap.checked = localStorage.getItem("wrap") !== "off";
  function bindSize(prefix: string, property: string, initial: number, min: number, max: number) {
    const output = el(prefix + "size");
    const smaller = el<HTMLButtonElement>(prefix + "smaller"), larger = el<HTMLButtonElement>(prefix + "larger");
    const stored = Number(localStorage.getItem(output.id));
    let size = Number.isInteger(stored) && stored >= min && stored <= max ? stored : initial;
    function render() {
      root.style.setProperty(property, size + "px");
      output.textContent = String(size);
      smaller.disabled = size === min;
      larger.disabled = size === max;
    }
    function change(delta: number) {
      size = Math.max(min, Math.min(max, size + delta));
      render();
      localStorage.setItem(output.id, String(size));
      // 字号会改变可见行的高度，通知编辑器重新测量，保留原文档与撤销栈。
      writing.requestMeasure();
    }
    smaller.onclick = () => change(-2);
    larger.onclick = () => change(2);
    render();
  }
  bindSize("", "--text-size", 20, 12, 36);
  bindSize("title-", "--title-size", 26, 16, 40);
  function apply() {
    for (const control of controls) root.dataset[control.id] = control.value;
    for (const choice of choices) {
      if (choice.checked) {
        root.dataset[choice.name] = choice.value;
        if (choice.name === "leading") root.style.setProperty("--leading", choice.value);
      }
    }
    wrapWriting(wrap.checked);
  }
  function remember() {
    apply();
    for (const control of controls) localStorage.setItem(control.id,control.value);
    for (const choice of choices) if (choice.checked) localStorage.setItem(choice.name, choice.value);
    localStorage.setItem("wrap",wrap.checked ? "soft" : "off");
  }
  for (const control of [...controls, ...choices, wrap]) control.onchange = remember;
  el("focus").onclick = () => setFocusMode(!document.body.classList.contains("focused"));
  apply();
}
