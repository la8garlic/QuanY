
import { t } from "./i18n";
import type { Json } from "./ipc";

export const defaultShortcuts = {
  palette: "Ctrl+K", settings: "Ctrl+,", drawer: "Ctrl+B", scratch: "Ctrl+T",
  window: "Ctrl+N", close: "Ctrl+W", reopen: "Ctrl+Shift+T", open: "Ctrl+O",
  find: "Ctrl+F", replace: "Ctrl+H", folderSearch: "Ctrl+Shift+F",
  save: "Ctrl+S", saveAs: "Ctrl+Shift+S", rename: "F2",
  toggleReading: "Ctrl+E",
};

export type ShortcutAction = keyof typeof defaultShortcuts;
export type Shortcuts = Record<ShortcutAction, string>;
export const shortcutActions = Object.keys(defaultShortcuts) as ShortcutAction[];

export function shortcutLabel(action: ShortcutAction) {
  return {
    palette: t("目录与命令", "Folders and commands"), settings: t("设置中心", "Settings"),
    drawer: t("打开目录浮层", "Open the folder hub"), scratch: t("新建空白草稿", "New blank draft"),
    window: t("新建独立窗口", "New window"), close: t("关闭标签", "Close tab"),
    reopen: t("恢复最近关闭", "Reopen last closed"), open: t("打开文件", "Open file"),
    find: t("在当前稿件中查找", "Find in document"), replace: t("查找替换", "Find and replace"),
    folderSearch: t("文件夹正文全文搜索", "Search folder contents"),
    save: t("保存", "Save"), saveAs: t("另存为", "Save as"), rename: t("重命名当前文件", "Rename current file"),
    toggleReading: t("切换阅读视图与源码编辑", "Toggle reading view and source editing"),
  }[action];
}

/**
 * Chords the window consumes as fixed gestures, so a user binding can never break them.
 *
 * `Ctrl+1…6` and `Ctrl+0` now belong to a focused Markdown viewport (heading levels and back to
 * body); `Alt+1…9` switch tabs and `Ctrl+Shift+0` resets the text size. `Ctrl+Shift+V` pastes
 * without the source's formatting, which the editor claims in the capture phase. `Ctrl+7…9` no
 * longer switch tabs but stay reserved so old habits cannot collide with a fresh binding.
 */
const reserved = new Set([
  "F3", "F5", "F12", "Alt+F4", "Ctrl+R", "Ctrl+Shift+R", "Ctrl+A", "Ctrl+C", "Ctrl+V", "Ctrl+X",
  "Ctrl+Z", "Ctrl+Shift+Z", "Ctrl+Y", "Ctrl+Backspace", "Ctrl+Delete", "Ctrl+Shift+V",
  ...Array.from({ length: 7 }, (_, n) => "Ctrl+" + n),
  "Ctrl+7", "Ctrl+8", "Ctrl+9", "Ctrl+Shift+0",
  ...Array.from({ length: 9 }, (_, n) => "Alt+" + (n + 1)),
]);

export function physicalChord(event: KeyboardEvent) {
  const code = event.code.replace(/^Key(?=[A-Z]$)|^Digit(?=\d$)/, "");
  if (!/^(?:[A-Z0-9]|F(?:[1-9]|1[0-9]|2[0-4])|Comma|Slash|Space)$/.test(code)) return "";
  return [
    event.ctrlKey && "Ctrl", event.altKey && "Alt", event.shiftKey && "Shift",
    event.metaKey && "Super", code === "Comma" ? "," : code === "Slash" ? "/" : code,
  ].filter(Boolean).join("+");
}

export function isAssignable(chord: string, global = false) {
  const match = /^(Ctrl\+)?(Alt\+)?(Shift\+)?([A-Z0-9]|,|\/|Space|F(?:[1-9]|1[0-9]|2[0-4]))$/.exec(chord);
  if (!match || reserved.has(chord)) return false;
  const commandModifier = Boolean(match[1] || match[2]);
  const functionKey = /^F\d+$/.test(match[4]!);
  return commandModifier || (functionKey && (!global || Boolean(match[3])));
}

/**
 * Merge stored bindings over the defaults one action at a time.
 *
 * A stored configuration written before an action existed simply lacks that key, so it falls
 * back to its default instead of invalidating the whole set. When two actions want the same
 * chord the earlier one keeps it — a freshly added default must never steal a key the user
 * already assigned — and the loser takes its own default if that is still free, or stays
 * unbound (an empty chord never matches a physical key) rather than resetting everything.
 */
export function readShortcuts(value: Json): Shortcuts {
  if (!value || typeof value !== "object" || Array.isArray(value)) return defaultShortcuts;
  const bindings = {} as Shortcuts;
  const taken = new Set<string>();
  for (const action of shortcutActions) {
    const saved = value[action];
    const preferred = typeof saved === "string" && isAssignable(saved) ? saved : defaultShortcuts[action];
    if (!taken.has(preferred)) { bindings[action] = preferred; taken.add(preferred); continue; }
    const fallback = defaultShortcuts[action];
    if (!taken.has(fallback)) { bindings[action] = fallback; taken.add(fallback); continue; }
    bindings[action] = "";
  }
  return bindings;
}

export function shortcutAction(event: KeyboardEvent, bindings: Shortcuts) {
  const chord = physicalChord(event);
  return shortcutActions.find(action => bindings[action] === chord);
}
