/**
 * Acceptance checks for shortcut parsing, runnable without a test framework:
 *
 *   node --test --experimental-transform-types ui/shortcuts.check.ts
 *
 * The bug these pin down: `physicalChord` used to read `event.code` only. Computer Use, RDP and
 * virtual keyboards send `SendInput` with `wScan = 0`, so the event arrives with `code: ""` while
 * `key` is correct — the chord came back empty, `preventDefault()` was never called, and
 * `Ctrl+F` / `Ctrl+H` / `F2` fell through to WebView2's own find bar. Every case below therefore
 * exists twice where it matters: once with a physical `code` and once as a synthetic event with
 * no `code` at all.
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  chordKey, defaultShortcuts, isAssignable, physicalChord, readShortcuts, shortcutAction,
  shortcutActions, type KeyEventLike, type ShortcutAction,
} from "./shortcut-chords.ts";

/** A key event with every modifier released unless the case sets it. */
function press(init: Partial<KeyEventLike> & { code: string; key: string }): KeyEventLike {
  return { ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...init };
}

/** An event from a synthetic keyboard: correct `key`, no physical `code`. */
function synthetic(init: Omit<Partial<KeyEventLike>, "code"> & { key: string }, code = ""): KeyEventLike {
  return press({ code, ...init });
}

/* ------------------------------------------------------- physical keyboards use `code` */

test("physical keys resolve from their code", () => {
  assert.equal(chordKey(press({ code: "KeyF", key: "f" })), "F");
  assert.equal(chordKey(press({ code: "KeyF", key: "F", shiftKey: true })), "F");
  assert.equal(chordKey(press({ code: "KeyH", key: "h" })), "H");
  assert.equal(chordKey(press({ code: "F2", key: "F2" })), "F2");
  assert.equal(chordKey(press({ code: "Comma", key: "," })), ",");
  assert.equal(chordKey(press({ code: "Slash", key: "/" })), "/");
  assert.equal(chordKey(press({ code: "Space", key: " " })), "Space");
  for (let digit = 0; digit <= 9; digit++) {
    assert.equal(chordKey(press({ code: "Digit" + digit, key: String(digit) })), String(digit));
  }
  for (let level = 1; level <= 24; level++) {
    assert.equal(chordKey(press({ code: "F" + level, key: "F" + level })), "F" + level);
  }
});

test("a physical chord carries its modifiers in a fixed order", () => {
  assert.equal(physicalChord(press({ code: "KeyF", key: "f", ctrlKey: true })), "Ctrl+F");
  assert.equal(physicalChord(press({ code: "KeyH", key: "h", ctrlKey: true, shiftKey: true })), "Ctrl+Shift+H");
  assert.equal(physicalChord(press({ code: "F2", key: "F2" })), "F2");
  assert.equal(physicalChord(press({ code: "Digit1", key: "1", altKey: true })), "Alt+1");
  assert.equal(physicalChord(press({ code: "KeyK", key: "k", ctrlKey: true, altKey: true, shiftKey: true, metaKey: true })), "Ctrl+Alt+Shift+Super+K");
});

test("a non-Latin or IME key never overrides the physical code", () => {
  // The code is what the physical key is; `key` is what the active layout made of it.
  assert.equal(chordKey(press({ code: "KeyF", key: "а" })), "F");
  assert.equal(chordKey(press({ code: "KeyF", key: "Process" })), "F");
  assert.equal(chordKey(press({ code: "KeyH", key: "х" })), "H");
  assert.equal(chordKey(press({ code: "Comma", key: "，" })), ",");
  assert.equal(chordKey(press({ code: "KeyK", key: "κ" })), "K");
  assert.equal(physicalChord(press({ code: "KeyW", key: "ц", ctrlKey: true })), "Ctrl+W");
});

test("codes that are not bindable never fall back to the key", () => {
  // Falling back here would invent shortcuts out of `Numpad0`, `Enter` and a bare modifier.
  assert.equal(chordKey(press({ code: "Numpad0", key: "0" })), "");
  assert.equal(chordKey(press({ code: "Enter", key: "Enter" })), "");
  assert.equal(chordKey(press({ code: "ControlLeft", key: "Control" })), "");
  assert.equal(chordKey(press({ code: "ArrowDown", key: "ArrowDown" })), "");
  assert.equal(physicalChord(press({ code: "Numpad0", key: "0", ctrlKey: true })), "");
  assert.equal(shortcutAction(press({ code: "Numpad0", key: "0", ctrlKey: true }), defaultShortcuts), undefined);
});

/* ------------------------------------------------------- synthetic events fall back to `key` */

test("a synthetic event resolves from its key", () => {
  for (const code of ["", "Unidentified"]) {
    assert.equal(chordKey(synthetic({ key: "f" }, code)), "F", code);
    assert.equal(chordKey(synthetic({ key: "F" }, code)), "F", code);
    assert.equal(chordKey(synthetic({ key: "2" }, code)), "2", code);
    assert.equal(chordKey(synthetic({ key: "F2" }, code)), "F2", code);
    assert.equal(chordKey(synthetic({ key: "," }, code)), ",", code);
    assert.equal(chordKey(synthetic({ key: "/" }, code)), "/", code);
    assert.equal(chordKey(synthetic({ key: " " }, code)), "Space", code);
    assert.equal(chordKey(synthetic({ key: "Spacebar" }, code)), "Space", code);
  }
});

test("every rebindable action fires from a synthetic event", () => {
  const cases: Array<[Partial<KeyEventLike> & { key: string }, ShortcutAction]> = [
    [{ ctrlKey: true, key: "k" }, "palette"],
    [{ ctrlKey: true, key: "," }, "settings"],
    [{ ctrlKey: true, key: "b" }, "outlineWindow"],
    [{ ctrlKey: true, key: "t" }, "scratch"],
    [{ ctrlKey: true, key: "n" }, "window"],
    [{ ctrlKey: true, key: "w" }, "close"],
    [{ ctrlKey: true, shiftKey: true, key: "T" }, "reopen"],
    [{ ctrlKey: true, key: "o" }, "open"],
    [{ ctrlKey: true, key: "f" }, "find"],
    [{ ctrlKey: true, key: "F" }, "find"],
    [{ ctrlKey: true, key: "h" }, "replace"],
    [{ ctrlKey: true, key: "H" }, "replace"],
    [{ ctrlKey: true, shiftKey: true, key: "f" }, "folderSearch"],
    [{ ctrlKey: true, key: "s" }, "save"],
    [{ ctrlKey: true, shiftKey: true, key: "s" }, "saveAs"],
    [{ key: "F2" }, "rename"],
    [{ ctrlKey: true, key: "e" }, "toggleReading"],
  ];
  for (const code of ["", "Unidentified"]) {
    for (const [init, action] of cases) {
      assert.equal(shortcutAction(synthetic(init, code), defaultShortcuts), action, code + " " + JSON.stringify(init));
    }
  }
});

test("shifted digits resolve back to the digit they sit on", () => {
  const shifted: Record<string, string> = { ")": "0", "!": "1", "@": "2", "#": "3", "$": "4", "%": "5", "^": "6", "&": "7", "*": "8", "(": "9" };
  for (const [character, digit] of Object.entries(shifted)) {
    assert.equal(chordKey(synthetic({ key: character, shiftKey: true })), digit, character);
  }
  // Ctrl+Shift+0 arrives either as the shifted character or as a plain digit.
  assert.equal(physicalChord(synthetic({ ctrlKey: true, shiftKey: true, key: ")" })), "Ctrl+Shift+0");
  assert.equal(physicalChord(synthetic({ ctrlKey: true, shiftKey: true, key: "0" })), "Ctrl+Shift+0");
  // Without the shift the character is unrelated to any digit.
  assert.equal(chordKey(synthetic({ key: ")" })), "");
});

test("tabs, space and the shifted punctuation resolve without a code", () => {
  for (let slot = 1; slot <= 9; slot++) {
    assert.equal(chordKey(synthetic({ key: String(slot) })), String(slot));
    assert.equal(physicalChord(synthetic({ altKey: true, key: String(slot) })), "Alt+" + slot);
  }
  assert.equal(physicalChord(synthetic({ ctrlKey: true, key: " " })), "Ctrl+Space");
  assert.equal(physicalChord(synthetic({ ctrlKey: true, key: "Spacebar" })), "Ctrl+Space");
  assert.equal(physicalChord(synthetic({ ctrlKey: true, shiftKey: true, key: "<" })), "Ctrl+Shift+,");
  assert.equal(physicalChord(synthetic({ ctrlKey: true, shiftKey: true, key: "?" })), "Ctrl+Shift+/");
});

test("function keys are bounded to F1…F24", () => {
  for (const code of ["", "Unidentified"]) {
    assert.equal(chordKey(synthetic({ key: "F1" }, code)), "F1", code);
    assert.equal(chordKey(synthetic({ key: "F24" }, code)), "F24", code);
    assert.equal(chordKey(synthetic({ key: "f24" }, code)), "F24", code);
    assert.equal(chordKey(synthetic({ key: "F0" }, code)), "", code);
    assert.equal(chordKey(synthetic({ key: "F25" }, code)), "", code);
    assert.equal(chordKey(synthetic({ key: "F100" }, code)), "", code);
  }
});

test("keys that identify nothing resolve to no chord", () => {
  for (const key of ["", "Unidentified", "Process", "Dead", "Control", "Shift", "Alt", "Meta", "Escape", "Enter", "ArrowDown", "Tab", "CapsLock"]) {
    assert.equal(chordKey(synthetic({ key })), "", key);
    assert.equal(physicalChord(synthetic({ key, ctrlKey: true })), "", key);
    assert.equal(shortcutAction(synthetic({ key }), defaultShortcuts), undefined, key);
    assert.equal(shortcutAction(synthetic({ key, ctrlKey: true }), defaultShortcuts), undefined, key);
  }
});

/* ------------------------------------------------------- unbound actions must never fire */

test("an unbound action cannot be hit by a key nobody bound", () => {
  // This stored value makes `save` lose both its preferred chord and its fallback, so it is left
  // unbound (""). Before the `if (!chord) return` guard, any key without a chord — Escape, Enter,
  // a bare Ctrl — matched that empty string and ran the unbound action.
  const bindings = readShortcuts({ settings: "Ctrl+S" });
  assert.equal(bindings.save, "");
  assert.equal(bindings.settings, "Ctrl+S");
  for (const key of ["Escape", "Enter", "Control", "Shift", "ArrowDown", ""]) {
    assert.equal(shortcutAction(synthetic({ key }), bindings), undefined, key);
  }
  assert.equal(shortcutAction(synthetic({ key: "", ctrlKey: true }, ""), bindings), undefined);
  assert.equal(shortcutAction(press({ code: "ControlLeft", key: "Control", ctrlKey: true }), bindings), undefined);
});

test("a configuration where every action is unbound matches nothing", () => {
  const empty = Object.fromEntries(shortcutActions.map(action => [action, ""])) as Record<ShortcutAction, string>;
  for (const key of ["Escape", "Enter", "f", "F2", "1", " "]) {
    assert.equal(shortcutAction(synthetic({ key, ctrlKey: true }), empty), undefined, key);
    assert.equal(shortcutAction(synthetic({ key }), empty), undefined, key);
  }
});

test("a stored binding is still honoured once it parses", () => {
  const bindings = readShortcuts({ find: "Ctrl+Shift+M" });
  assert.equal(bindings.find, "Ctrl+Shift+M");
  assert.equal(shortcutAction(synthetic({ ctrlKey: true, shiftKey: true, key: "m" }), bindings), "find");
  assert.equal(shortcutAction(synthetic({ ctrlKey: true, key: "f" }), bindings), undefined);
});

test("readings of the default table agree with what the parser produces", () => {
  // Every default must be parseable by `isAssignable`, otherwise it could never be restored.
  for (const [action, chord] of Object.entries(defaultShortcuts)) {
    assert.ok(isAssignable(chord), action + " default is not assignable: " + chord);
  }
  assert.equal(isAssignable("F7"), false);
  assert.equal(readShortcuts(null).find, defaultShortcuts.find);
  assert.equal(readShortcuts({}).rename, defaultShortcuts.rename);
});
