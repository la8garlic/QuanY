import type { Encoding, RuntimeInfo } from "./ipc";
import type { UiScale } from "./preferences";


export type Language = "zh" | "en";
export let locale: "zh-CN" | "en-US" = "zh-CN";

export function setLanguage(language: Language) {
  locale = language === "en" ? "en-US" : "zh-CN";
  document.documentElement.lang = locale;
  document.title = window.location.hash === "#settings"
    ? t("泉涌 · 设置", "QuanY · Settings") : t("泉涌", "QuanY");
}

export function t(chinese: string, english: string) {
  return locale === "en-US" ? english : chinese;
}

export function rawErrorText(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}

interface ErrorPattern {
  match: RegExp;
  zh: string;
  en: string;
}

/**
 * Friendly bilingual mappings for raw backend, plugin, SQLite, and Windows OS error strings.
 * Order matters: more specific rules come before broader OS/database fallbacks.
 */
const FRIENDLY_ERROR_PATTERNS: readonly ErrorPattern[] = [
  // Global shortcut plugin errors
  {
    match: /hotkey already registered|already registered|os error 1409/i,
    zh: "该全局快捷键已被其他程序占用，请更换组合键。",
    en: "This global shortcut is already in use by another app. Choose a different shortcut.",
  },
  {
    match: /failed to unregister hotkey/i,
    zh: "无法注销原全局快捷键，请重启泉涌后再试。",
    en: "Could not unregister the previous global shortcut. Restart QuanY and try again.",
  },
  {
    match: /unable to register hotkey/i,
    zh: "无法注册该全局快捷键，可能已被系统或其他程序占用。",
    en: "Could not register this global shortcut. It may be reserved by Windows or another app.",
  },
  {
    match: /couldn't recognize .*hotkey|unexpected empty token.*hotkey|unexpected hotkey string format/i,
    zh: "不支持该快捷键组合，请重新录入。",
    en: "This shortcut combination is not supported. Please record another one.",
  },
  {
    match: /failed to watch media key event/i,
    zh: "无法监听媒体键事件，请换用其他组合键。",
    en: "Could not watch media key events. Please choose another shortcut.",
  },

  // Window, flush, and session lifecycle
  {
    match: /^window changes are paused while quany saves its session$/i,
    zh: "泉涌正在保存当前会话，请稍后再试。",
    en: "QuanY is saving your session. Please try again in a moment.",
  },
  {
    match: /^this editor has finished flushing and is temporarily frozen$/i,
    zh: "当前窗口正在保存并暂停编辑，请稍候。",
    en: "This editor is finishing a save and is temporarily paused.",
  },
  {
    match: /^timed out waiting for editor windows to flush$/i,
    zh: "等待编辑窗口完成保存超时。",
    en: "Timed out waiting for editor windows to finish saving.",
  },
  {
    match: /^editor flush channel closed$/i,
    zh: "编辑窗口保存通道已中断。",
    en: "The editor save channel was interrupted.",
  },
  {
    match: /^flush request is no longer active$|^window was not awaiting a flush acknowledgement$/i,
    zh: "保存请求已过期。",
    en: "The save request is no longer active.",
  },
  {
    match: /^window .+ has closed$/i,
    zh: "目标窗口已关闭。",
    en: "That window has already closed.",
  },
  {
    match: /^a layout snapshot needs a name$/i,
    zh: "请先为布局快照输入名称。",
    en: "Please enter a name for the layout snapshot.",
  },
  {
    match: /^no editor window is (open|available)$/i,
    zh: "当前没有打开的编辑窗口。",
    en: "No editor window is currently open.",
  },
  {
    match: /^that layout snapshot no longer exists$/i,
    zh: "该布局快照已不存在。",
    en: "That layout snapshot no longer exists.",
  },
  {
    match: /^nothing in that layout snapshot can be restored$/i,
    zh: "该布局快照中没有可恢复的窗口。",
    en: "Nothing in that layout snapshot can be restored.",
  },
  {
    match: /^(tab|document) is not open in this window$/i,
    zh: "当前窗口中未打开该标签或文档。",
    en: "That tab or document is not open in this window.",
  },
  {
    match: /^source and target windows must differ$/i,
    zh: "目标窗口不能与当前窗口相同。",
    en: "Choose a different target window.",
  },
  {
    match: /^(no available display|application window has no display|editor window has no display)$/i,
    zh: "未能检测到可用显示器。",
    en: "No available display was found.",
  },

  // Document, editor, workspace, and export errors
  {
    match: /document version conflict/i,
    zh: "文档已被其他窗口或外部修改，请稍后重试。",
    en: "The document was modified elsewhere. Please try again.",
  },
  {
    match: /^cannot edit a read-only tab$/i,
    zh: "当前标签处于只读模式，请先恢复编辑。",
    en: "This tab is read-only. Resume editing to make changes.",
  },
  {
    match: /^draft length changed\. reopen the recovery copy\.$/i,
    zh: "草稿内容长度不一致，请重新打开恢复稿。",
    en: "Draft length changed. Please reopen the recovery copy.",
  },
  {
    match: /^invalid edit range$|^edit offset is outside the text or splits a surrogate pair$/i,
    zh: "编辑位置超出文本范围，请重试。",
    en: "The edit range is out of bounds. Please try again.",
  },
  {
    match: /^document has no disk path$/i,
    zh: "该文档尚未保存到磁盘。",
    en: "This document has not been saved to disk yet.",
  },
  {
    match: /^only a linked file can be permanently deleted here$/i,
    zh: "此处仅支持永久删除已关联本地文件的文档。",
    en: "Only files linked to disk can be permanently deleted here.",
  },
  {
    match: /^filename is not unicode$/i,
    zh: "文件名包含不支持的字符。",
    en: "The filename contains unsupported characters.",
  },
  {
    match: /^expected a relative path inside the workspace folder$|^path is outside the workspace folder$/i,
    zh: "目标路径必须在当前工作区文件夹内。",
    en: "The path must stay inside the current workspace folder.",
  },
  {
    match: /^workspace path must be a directory$|^expected a workspace directory$/i,
    zh: "工作区路径必须是一个文件夹。",
    en: "The workspace path must be a folder.",
  },
  {
    match: /^bind a workspace folder first$/i,
    zh: "请先绑定一个工作区文件夹。",
    en: "Please open a workspace folder first.",
  },
  {
    match: /^save this scratch document first$/i,
    zh: "请先保存这篇临时草稿。",
    en: "Please save this draft first.",
  },
  {
    match: /^no document was given$/i,
    zh: "未指定目标文档。",
    en: "No document was selected.",
  },
  {
    match: /^the exported page exceeds the 32 mib limit$/i,
    zh: "导出的页面超过 32 MiB 上限。",
    en: "The exported page exceeds the 32 MiB limit.",
  },
  {
    match: /^the chosen path has no parent directory$/i,
    zh: "所选保存路径无效，缺少上级目录。",
    en: "The chosen path has no valid parent folder.",
  },

  // Theme validation errors
  {
    match: /^name must be 1–64 characters without control characters$/i,
    zh: "主题名称需为 1–64 个有效字符。",
    en: "Theme name must be 1–64 valid characters.",
  },
  {
    match: /^id must match \^\[a-z0-9\]/i,
    zh: "主题 ID 只能包含小写字母、数字、下划线或连字符（最长 48 位）。",
    en: "Theme ID must use lowercase letters, digits, underscores, or hyphens (up to 48 characters).",
  },
  {
    match: /^mode must be "light" or "dark"$/i,
    zh: "主题模式必须是亮色（light）或暗色（dark）。",
    en: "Theme mode must be \"light\" or \"dark\".",
  },
  {
    match: /^name is required$/i,
    zh: "请填写主题名称。",
    en: "Theme name is required.",
  },

  // SQLite & Windows OS I/O errors
  {
    match: /sqlite could not finish the wal checkpoint|sqlite could not switch journal mode|database is locked|database is busy/i,
    zh: "本地稿本数据库正忙，请稍后重试。",
    en: "The local library database is busy. Please try again.",
  },
  {
    match: /\(os error (32|33)\)|being used by another process/i,
    zh: "文件正被其他程序占用，请稍后重试。",
    en: "The file is in use by another program. Please try again.",
  },
  {
    match: /\(os error 5\)|access is denied/i,
    zh: "没有权限访问该文件或路径。",
    en: "Permission denied while accessing the file or path.",
  },
  {
    match: /\(os error [23]\)|cannot find the (file|path) specified/i,
    zh: "找不到指定的文件或路径。",
    en: "The specified file or path could not be found.",
  },
  {
    match: /\(os error 112\)|not enough space on the disk/i,
    zh: "磁盘空间不足，无法完成写入。",
    en: "There is not enough disk space to save.",
  },
  {
    match: /\(os error 123\)|filename, directory name, or volume label syntax is incorrect/i,
    zh: "文件名或路径格式无效。",
    en: "The filename or path syntax is invalid.",
  },
  {
    match: /\(os error 183\)|cannot create a file when that file already exists/i,
    zh: "目标文件或文件夹已存在。",
    en: "A file or folder with that name already exists.",
  },
  {
    match: /\(os error 206\)|filename or extension is too long/i,
    zh: "文件路径过长。",
    en: "The file path is too long.",
  },
];

export function errorText(error: unknown) {
  const raw = rawErrorText(error).trim();
  if (!raw) return t("发生未知错误，请重试。", "An unexpected error occurred. Please try again.");
  for (const entry of FRIENDLY_ERROR_PATTERNS) {
    if (entry.match.test(raw)) return t(entry.zh, entry.en);
  }
  return raw;
}

export function interfaceSizeName(size: UiScale) {
  return {
    compact: t("紧凑", "Compact"), standard: t("标准", "Standard"),
    comfortable: t("舒适", "Comfortable"), large: t("偏大", "Large"),
  }[size];
}

export function runtimeName(mode: RuntimeInfo["mode"]) {
  return {
    dev: t("开发版", "Development"),
    installed: t("安装版", "Installed"), workspace: t("独立稿本", "Workspace"),
  }[mode];
}

export function encodingName(encoding: Encoding) {
  return {
    "utf-8": "UTF-8", "utf-8-bom": "UTF-8 BOM", "utf-16-le": "UTF-16 LE", "utf-16-be": "UTF-16 BE",
    gb18030: "GB18030",
  }[encoding];
}
