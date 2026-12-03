import type { Encoding, RuntimeInfo } from "./ipc";
import type { TrayClickAction, UiScale } from "./preferences";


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

export function errorText(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}

export function interfaceSizeName(size: UiScale) {
  return {
    compact: t("紧凑", "Compact"), standard: t("标准", "Standard"),
    comfortable: t("舒适", "Comfortable"), large: t("偏大", "Large"),
  }[size];
}

export function trayActionName(action: TrayClickAction) {
  return action === "main" ? t("打开主窗口", "Open main window") : t("呼出速记窗", "Open quick capture");
}

export function promoteQuickTabName() {
  return t("移入主窗口继续写", "Move to main window and keep writing");
}

export function runtimeName(mode: RuntimeInfo["mode"]) {
  return {
    dev: t("开发版", "Development"), portable: t("便携版", "Portable"),
    installed: t("安装版", "Installed"), workspace: t("独立稿本", "Workspace"),
  }[mode];
}

export function encodingName(encoding: Encoding) {
  return {
    "utf-8": "UTF-8", "utf-8-bom": "UTF-8 BOM", "utf-16-le": "UTF-16 LE", "utf-16-be": "UTF-16 BE",
    gb18030: "GB18030",
  }[encoding];
}
