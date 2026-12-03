
export type Language = "zh" | "en";
export let locale: "zh-CN" | "en-US" = "zh-CN";

export function setLanguage(language: Language) {
  locale = language === "en" ? "en-US" : "zh-CN";
  document.documentElement.lang = locale;
}

export function t(chinese: string, english: string) {
  return locale === "en-US" ? english : chinese;
}

export function errorText(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}
