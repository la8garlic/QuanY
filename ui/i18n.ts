import type { Encoding, RuntimeInfo } from "./ipc";


export type Language = "zh" | "en";
export let locale: "zh-CN" | "en-US" = "zh-CN";

export function setLanguage(language: Language) {
  locale = language === "en" ? "en-US" : "zh-CN";
  document.documentElement.lang = locale;
  document.title = language === "en" ? "QuanY" : "泉涌";
}

export function t(chinese: string, english: string) {
  return locale === "en-US" ? english : chinese;
}

export function errorText(error: unknown) {
  return error instanceof Error ? error.message : String(error);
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
