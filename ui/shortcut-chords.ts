/**
 * Shortcut parsing and binding, kept free of every runtime import.
 *
 * `ui/shortcuts.check.ts` loads this module directly under
 * `node --test --experimental-transform-types`, so a single relative runtime import here (even
 * the translation helper `./i18n`) would make the check fail to resolve. Labels live in
 * `./shortcuts`, which re-exports everything below unchanged for the rest of the UI.
 *
 * The one rule that matters: a chord is read from `event.code` whenever the browser reports a
 * real physical code, and only falls back to `event.key` when it does not. Computer Use, RDP and
 * synthetic keyboards send `SendInput` with `wScan = 0`, which yields `code: ""` (or
 * `"Unidentified"`) while `key` is still correct — the previous code-only parser returned an
 * empty chord there, so `Ctrl+F`/`Ctrl+H`/`F2` never called `preventDefault()` and fell through
 * to WebView2's own find bar. The code-first branch also keeps physical keys honest: `Numpad0`,
 * `Enter` and `ControlLeft` can never be mistaken for `0`, and a Chinese IME or a Cyrillic/Greek
 * layout cannot change which shortcut fires.
 */

export const defaultShortcuts = {
  palette: "Ctrl+K", settings: "Ctrl+,", outlineWindow: "Ctrl+B", scratch: "Ctrl+T",
  window: "Ctrl+N", close: "Ctrl+W", reopen: "Ctrl+Shift+T", open: "Ctrl+O",
  find: "Ctrl+F", replace: "Ctrl+H", folderSearch: "Ctrl+Shift+F",
  save: "Ctrl+S", saveAs: "Ctrl+Shift+S", rename: "F2",
  toggleReading: "Ctrl+E",
};

export type ShortcutAction = keyof typeof defaultShortcuts;
export type Shortcuts = Record<ShortcutAction, string>;
export const shortcutActions = Object.keys(defaultShortcuts) as ShortcutAction[];

/** The slice of a `KeyboardEvent` a chord is derived from. */
export type KeyEventLike = Pick<KeyboardEvent, "code" | "key" | "ctrlKey" | "altKey" | "shiftKey" | "metaKey">;

/**
 * Chords the window consumes as fixed gestures, so a user binding can never break them.
 *
 * `Ctrl+1…6` and `Ctrl+0` belong to a focused Markdown viewport (heading levels and back to
 * body); `Alt+1…9` switch tabs and `Ctrl+Shift+0` resets the text size. `Ctrl+Shift+V` pastes
 * without the source's formatting, which the editor claims in the capture phase. `Ctrl+P` is the
 * print command, which the window claims because WebView2's own print preview is suppressed.
 */
const reserved = new Set([
  "F3", "F5", "F7", "F12", "Alt+F4", "Ctrl+R", "Ctrl+Shift+R", "Ctrl+A", "Ctrl+C", "Ctrl+V", "Ctrl+X",
  "Ctrl+Z", "Ctrl+Shift+Z", "Ctrl+Y", "Ctrl+Backspace", "Ctrl+Delete", "Ctrl+Shift+V", "Ctrl+P",
  ...Array.from({ length: 7 }, (_, n) => "Ctrl+" + n),
  "Ctrl+Shift+0",
  ...Array.from({ length: 9 }, (_, n) => "Alt+" + (n + 1)),
]);

/** Tokens a chord may end with, after `Key`/`Digit` is stripped from the physical code. */
const TOKEN = /^(?:[A-Z0-9]|F(?:[1-9]|1[0-9]|2[0-4])|Comma|Slash|Space)$/;

/**
 * US-layout characters a shift produces on the digit row. Synthetic events often report only
 * `key`, so `Ctrl+Shift+0` arrives as `key: ")"` and has to map back to the digit it sits on.
 */
const SHIFTED_DIGITS: Record<string, string> = {
  ")": "0", "!": "1", "@": "2", "#": "3", "$": "4",
  "%": "5", "^": "6", "&": "7", "*": "8", "(": "9",
};

/** Keys that mean "this event carries no usable key" rather than a character. */
const UNUSABLE = new Set(["", "Unidentified", "Process", "Dead"]);

/**
 * The normalised key token of an event (`"F"`, `"2"`, `","`, `"Space"`, `"F2"`), or `""` when the
 * event does not identify a key the window can bind.
 */
export function chordKey(event: KeyEventLike): string {
  if (event.code && event.code !== "Unidentified") {
    const code = event.code.replace(/^Key(?=[A-Z]$)|^Digit(?=\d$)/, "");
    if (!TOKEN.test(code)) return "";
    return code === "Comma" ? "," : code === "Slash" ? "/" : code;
  }
  const { key } = event;
  if (UNUSABLE.has(key)) return "";
  if (/^[a-zA-Z]$/.test(key)) return key.toUpperCase();
  if (/^[0-9]$/.test(key)) return key;
  if (event.shiftKey) {
    const digit = SHIFTED_DIGITS[key];
    if (digit) return digit;
  }
  if (/^F(?:[1-9]|1[0-9]|2[0-4])$/i.test(key)) return key.toUpperCase();
  if (key === "," || (event.shiftKey && key === "<")) return ",";
  if (key === "/" || (event.shiftKey && key === "?")) return "/";
  if (key === " " || key === "Spacebar") return "Space";
  // Modifier names, Escape, Enter, arrows and the rest are not bindable on their own.
  return "";
}

export function physicalChord(event: KeyEventLike): string {
  const key = chordKey(event);
  if (!key) return "";
  return [
    event.ctrlKey && "Ctrl", event.altKey && "Alt", event.shiftKey && "Shift",
    event.metaKey && "Super", key,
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
export function readShortcuts(value: unknown): Shortcuts {
  if (!value || typeof value !== "object" || Array.isArray(value)) return defaultShortcuts;
  const stored = value as Record<string, unknown>;
  const bindings = {} as Shortcuts;
  const taken = new Set<string>();
  for (const action of shortcutActions) {
    const saved = stored[action];
    const preferred = typeof saved === "string" && isAssignable(saved) ? saved : defaultShortcuts[action];
    if (!taken.has(preferred)) { bindings[action] = preferred; taken.add(preferred); continue; }
    const fallback = defaultShortcuts[action];
    if (!taken.has(fallback)) { bindings[action] = fallback; taken.add(fallback); continue; }
    bindings[action] = "";
  }
  return bindings;
}

/**
 * The action a key event is bound to, if any.
 *
 * The empty chord is rejected first: an unbound action stores `""`, and without this guard every
 * key the user has not bound — `Escape`, `Enter`, an arrow, a bare `Ctrl` — would match the first
 * unbound action in the list and run it.
 */
export function shortcutAction(event: KeyEventLike, bindings: Shortcuts): ShortcutAction | undefined {
  const chord = physicalChord(event);
  if (!chord) return undefined;
  return shortcutActions.find(action => bindings[action] === chord);
}
