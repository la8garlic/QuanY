import assert from "node:assert/strict";
import test from "node:test";
import { errorText, rawErrorText, setLanguage } from "./i18n.ts";

// Provide a minimal `window` / `document` stub so `setLanguage` works under Node's test runner.
if (typeof globalThis.document === "undefined") {
  (globalThis as unknown as { document: { documentElement: { lang: string }; title: string } }).document = {
    documentElement: { lang: "zh-CN" },
    title: "",
  };
}
if (typeof globalThis.window === "undefined") {
  (globalThis as unknown as { window: { location: { hash: string } } }).window = {
    location: { hash: "" },
  };
}

test("errorText translates raw global hotkey errors in zh and en", () => {
  const raw = "HotKey already registered: HotKey { mods: Modifiers(ALT | CONTROL), key: KeyM, id: 589855 }";
  setLanguage("zh");
  assert.equal(errorText(raw), "该全局快捷键已被其他程序占用，请更换组合键。");
  setLanguage("en");
  assert.equal(errorText(raw), "This global shortcut is already in use by another app. Choose a different shortcut.");
});

test("errorText translates lifecycle, file, and OS errors without losing rawErrorText", () => {
  const conflict = new Error("文档版本冲突 / Document version conflict: base=1, current=2");
  assert.ok(rawErrorText(conflict).includes("Document version conflict"));

  setLanguage("zh");
  assert.equal(
    errorText("Window changes are paused while QuanY saves its session"),
    "泉涌正在保存当前会话，请稍后再试。",
  );
  assert.equal(
    errorText("The process cannot access the file because it is being used by another process. (os error 32)"),
    "文件正被其他程序占用，请稍后重试。",
  );
  assert.equal(
    errorText("Access is denied. (os error 5)"),
    "没有权限访问该文件或路径。",
  );

  setLanguage("en");
  assert.equal(
    errorText("Window changes are paused while QuanY saves its session"),
    "QuanY is saving your session. Please try again in a moment.",
  );
  assert.equal(
    errorText("The process cannot access the file because it is being used by another process. (os error 32)"),
    "The file is in use by another program. Please try again.",
  );
  // Unknown messages pass through unchanged.
  assert.equal(errorText("Custom diagnostic message"), "Custom diagnostic message");

  setLanguage("zh");
});
