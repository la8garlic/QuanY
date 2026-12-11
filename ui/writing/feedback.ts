import { StateEffect, StateField, type Extension, type Text } from "@codemirror/state";
import { Decoration, EditorView, ViewPlugin, type DecorationSet } from "@codemirror/view";

const EMPTY_POSITIONS: number[] = [];
export type RemoteTone = "sync" | "agent";
/** Washes the given line positions for one pulse; `token` identifies this round. */
export const setRemotePulse = StateEffect.define<{ lines: number[]; token: number; tone: RemoteTone }>();
/** Ignored unless `token` still matches, so a stale timer can never clear a newer pulse. */
export const clearRemotePulse = StateEffect.define<number>();
export const setRemoteMarks = StateEffect.define<{ lines: number[]; tone: RemoteTone }>();

const pulseLine = Decoration.line({ class: "cm-remote-pulse" });
const pulseLineAgent = Decoration.line({ class: "cm-remote-pulse cm-remote-pulse-agent" });
const markLine = Decoration.line({ class: "cm-remote-mark" });
const markLineAgent = Decoration.line({ class: "cm-remote-mark cm-remote-mark-agent" });

interface RemoteFeedback {
  /** Line-start positions, kept alongside the sets so every update can re-snap them to real lines. */
  pulse: number[];
  marks: number[];
  pulseSet: DecorationSet;
  markSet: DecorationSet;
  token: number;
  pulseTone: RemoteTone;
  markTone: RemoteTone;
}

function lineSet(deco: Decoration, doc: Text, positions: readonly number[]): DecorationSet {
  if (!positions.length) return Decoration.none;
  const starts: number[] = [];
  for (const position of positions) {
    const from = doc.lineAt(Math.max(0, Math.min(position, doc.length))).from;
    if (!starts.includes(from)) starts.push(from);
  }
  if (!starts.length) return Decoration.none;
  starts.sort((a, b) => a - b);
  return Decoration.set(starts.map(from => deco.range(from)), true);
}

const remoteFeedback = StateField.define<RemoteFeedback>({
  create: () => ({
    pulse: [], marks: [], pulseSet: Decoration.none, markSet: Decoration.none, token: 0,
    pulseTone: "sync", markTone: "sync",
  }),
  update(value, transaction) {
    let pulse = value.pulse, marks = value.marks, token = value.token, touched = false;
    let pulseTone = value.pulseTone, markTone = value.markTone;
    if (transaction.docChanged) {
      // `-1` keeps a mark on the line it started on instead of drifting into inserted text.
      if (pulse.length) pulse = pulse.map(position => transaction.changes.mapPos(position, -1));
      if (marks.length) marks = marks.map(position => transaction.changes.mapPos(position, -1));
      touched = true;
    }
    for (const effect of transaction.effects) {
      if (effect.is(setRemotePulse)) {
        pulse = effect.value.lines.length ? [...effect.value.lines] : EMPTY_POSITIONS;
        token = effect.value.token;
        pulseTone = effect.value.tone;
        touched = true;
      } else if (effect.is(clearRemotePulse)) {
        if (effect.value === token) { pulse = EMPTY_POSITIONS; token = 0; touched = true; }
      } else if (effect.is(setRemoteMarks)) {
        marks = effect.value.lines.length ? [...effect.value.lines] : EMPTY_POSITIONS;
        markTone = effect.value.tone;
        touched = true;
      }
    }
    if (!touched) return value;
    const doc = transaction.newDoc;
    return {
      pulse, marks, token, pulseTone, markTone,
      pulseSet: lineSet(pulseTone === "agent" ? pulseLineAgent : pulseLine, doc, pulse),
      markSet: lineSet(markTone === "agent" ? markLineAgent : markLine, doc, marks),
    };
  },
  provide: field => [
    EditorView.decorations.from(field, (value: RemoteFeedback) => value.pulseSet),
    EditorView.decorations.from(field, (value: RemoteFeedback) => value.markSet),
  ],
});

/** Registered once for every viewport: empty decoration sets cost nothing while no sync happens. */
export const remoteChangeFeedback: Extension = remoteFeedback;

/* ------------------------------------------------------------- jump flash */

/**
 * The line a jump landed on gets one soft accent wash, the way the prototype flashes the section
 * block it scrolled to. It is a plain line decoration in a state field, so it scrolls with the
 * document, survives an edit made while it fades, and never touches the selection.
 */
export const setJumpFlash = StateEffect.define<{ positions: readonly number[]; token: number }>();
/** Ignored unless `token` still matches, so a stale timer can never clear a newer flash. */
export const clearJumpFlash = StateEffect.define<number>();
const flashLine = Decoration.line({ class: "cm-jump-flash" });

interface JumpFlash { positions: number[]; set: DecorationSet; token: number }

const jumpFlashField = StateField.define<JumpFlash>({
  create: () => ({ positions: [], set: Decoration.none, token: 0 }),
  update(value, transaction) {
    let positions = value.positions, token = value.token, touched = false;
    if (transaction.docChanged) {
      if (positions.length) positions = positions.map(position => transaction.changes.mapPos(position, -1));
      touched = true;
    }
    for (const effect of transaction.effects) {
      if (effect.is(setJumpFlash)) {
        positions = effect.value.positions.length ? [...effect.value.positions] : EMPTY_POSITIONS;
        token = effect.value.token;
        touched = true;
      } else if (effect.is(clearJumpFlash)) {
        if (effect.value === token) { positions = EMPTY_POSITIONS; token = 0; touched = true; }
      }
    }
    if (!touched) return value;
    return { positions, token, set: lineSet(flashLine, transaction.newDoc, positions) };
  },
  provide: field => EditorView.decorations.from(field, (value: JumpFlash) => value.set),
});

/** Registered once for every viewport: an empty field costs nothing until a jump happens. */
const flashTimers = new WeakMap<EditorView, Set<number>>();
const flashTimerPlugin = ViewPlugin.fromClass(class {
  private readonly timers = new Set<number>();
  constructor(view: EditorView) { flashTimers.set(view, this.timers); }
  destroy() {
    for (const timer of this.timers) window.clearTimeout(timer);
    this.timers.clear();
  }
});

export const jumpFlashFeedback: Extension = [jumpFlashField, flashTimerPlugin];

let flashToken = 0;

/** Wash the given document positions for one pulse; the view plugin owns timer cleanup. */
export function flashLines(view: EditorView, positions: readonly number[]) {
  if (!positions.length) return;
  const token = ++flashToken;
  try {
    view.dispatch({ effects: setJumpFlash.of({ positions, token }) });
    const timers = flashTimers.get(view)!;
    let timer: number;
    timer = window.setTimeout(() => {
      timers.delete(timer);
      try {
        if (view.state.field(jumpFlashField, false)?.token !== token) return;
        view.dispatch({ effects: clearJumpFlash.of(token) });
      } catch { /* the view is gone */ }
    }, 850);
    timers.add(timer);
  } catch { /* the view is gone */ }
}
