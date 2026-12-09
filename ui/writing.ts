
import { Annotation, Compartment, EditorSelection, EditorState, StateEffect, StateField, type Extension, type Range, type Text, type TransactionSpec } from "@codemirror/state";
import { history, historyKeymap, insertNewline, standardKeymap } from "@codemirror/commands";
import { Decoration, EditorView, keymap, layer, placeholder, RectangleMarker, ViewPlugin, type DecorationSet, type ViewUpdate } from "@codemirror/view";
import { headingFoldExtension } from "./editor/heading-fold";
import { findRanges, type FindRange } from "./find";
import type { DocumentExtension } from "./formats";
import { t } from "./i18n";
import type { CaretGuide } from "./preferences";
import type { Place } from "./ipc";

export const remoteSync = Annotation.define<boolean>();
/**
 * A transaction the application issued to move the caret — an outline jump, a search hit, a
 * restored layout. It must not trigger the typewriter centring, which would fight the very scroll
 * the jump just asked for.
 */
export const programmaticJump = Annotation.define<boolean>();
const wrapping = new Compartment(), access = new Compartment(), labels = new Compartment(), spacing = new Compartment();
const typewriter = new Compartment(), caretGuide = new Compartment(), folding = new Compartment();
/** Holds the Markdown live preview for `.md` tabs and stays empty (`[]`) for `.txt`. */
export const markdown = new Compartment();
const readRules = (readOnly: boolean) => [EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly)];
const labelRules = () => [
  placeholder(t("在这里写下正文…", "Start writing…")),
  EditorView.contentAttributes.of({ "aria-label": t("正文", "Document body"), spellcheck: "false", tabindex: "0" }),
];

const spacedLine = Decoration.line({ class: "paragraph-start" });
function paragraphDecorations(view: EditorView) {
  const ranges = [];
  let previous = -1;
  for (const { from, to } of view.visibleRanges) {
    let line = view.state.doc.lineAt(from);
    while (line.from <= to) {
      if (line.number > 1 && line.from !== previous && line.text.trim() && !view.state.doc.line(line.number - 1).text.trim()) {
        ranges.push(spacedLine.range(line.from));
        previous = line.from;
      }
      if (line.number === view.state.doc.lines) break;
      line = view.state.doc.line(line.number + 1);
    }
  }
  return Decoration.set(ranges);
}

const paragraphSpacing = ViewPlugin.fromClass(class {
  decorations;
  constructor(view: EditorView) { this.decorations = paragraphDecorations(view); }
  update(update: ViewUpdate) {
    if (update.docChanged || update.viewportChanged) this.decorations = paragraphDecorations(update.view);
  }
}, { decorations: plugin => plugin.decorations });

export function page(view: EditorView, backwards: boolean) {
  if (!view.state.readOnly) return false;
  view.scrollDOM.scrollBy({ top: view.scrollDOM.clientHeight * (backwards ? -0.88 : 0.88), behavior: "smooth" });
  return true;
}

/**
 * Keep the caret near the 45% line while typing.
 *
 * Four things must never move the page: an unfocused window, an IME session in progress (the
 * candidate window is anchored to the caret), a transaction the app issued itself, and a pointer
 * selection — dragging to select or clicking to place the caret should not yank the document.
 * Wheel scrolling never produces an update at all, so reading stays free.
 */
function centerCaret(view: EditorView) {
  if (!view.hasFocus || view.composing) return;
  const main = view.state.selection.main;
  // A non-empty drag selection must not jump the page to its head.
  if (!main.empty) return;
  view.requestMeasure({
    read: current => {
      const head = current.state.selection.main;
      return current.coordsAtPos(head.head, head.assoc || 1);
    },
    write: (coords, current) => {
      if (!coords || !current.hasFocus || current.composing) return;
      const scroller = current.scrollDOM;
      const box = scroller.getBoundingClientRect();
      if (box.height <= 0) return;
      const targetY = box.top + box.height * 0.45;
      const offset = (coords.top + coords.bottom) / 2 - targetY;
      // Below a line's worth of drift the correction would be a visible twitch on every keystroke.
      if (Math.abs(offset) > 16) scroller.scrollTop = Math.max(0, scroller.scrollTop + offset);
    },
  });
}

const typewriterScroll: Extension = [
  EditorView.updateListener.of(update => {
    if (!update.selectionSet && !update.docChanged) return;
    if (!update.view.hasFocus || update.view.composing) return;
    if (update.transactions.length && update.transactions.every(transaction =>
      transaction.annotation(remoteSync) || transaction.annotation(programmaticJump))) return;
    // A click or a drag repositions the caret on purpose; centring it would move the page under
    // the pointer. Keyboard input, Enter and arrow keys still centre.
    if (!update.docChanged && update.transactions.some(transaction => transaction.isUserEvent("select.pointer"))) return;
    centerCaret(update.view);
  }),
  // An IME commits its text on `compositionend`, after `composing` has already gone false, so the
  // update listener skips it. Centring on the next frame is what actually follows a Chinese word.
  EditorView.domEventHandlers({
    compositionend: (_event, view) => {
      requestAnimationFrame(() => centerCaret(view));
      return false;
    },
  }),
];

const keys = keymap.of([
  { key: "Space", run: view => page(view, false), shift: view => page(view, true) },
  { key: "Enter", run: insertNewline, shift: insertNewline },
  ...historyKeymap,
  ...standardKeymap,
]);

/**
 * Geometry of the single visual wrapped line under the caret, expressed in the layer's own
 * coordinate space (the same one CodeMirror's built-in `getBase` uses, hence the scale division).
 */
interface GuideBox {
  top: number;
  height: number;
  bottom: number;
  /** Left edge of the writing sheet, so the gutters can be told apart from the text column. */
  contentLeft: number;
  contentRight: number;
  scrollerWidth: number;
}

function guideBox(view: EditorView): GuideBox | null {
  const main = view.state.selection.main;
  // A non-empty selection must never be crossed by a rule.
  if (!main.empty) return null;
  const coords = view.coordsAtPos(main.head, main.assoc || 1);
  if (!coords) return null;
  const scroller = view.scrollDOM;
  const scaleX = view.scaleX || 1, scaleY = view.scaleY || 1;
  const scrollRect = scroller.getBoundingClientRect();
  const baseTop = scrollRect.top - scroller.scrollTop * scaleY;
  const baseLeft = scrollRect.left - scroller.scrollLeft * scaleX;
  const contentRect = view.contentDOM.getBoundingClientRect();
  // CodeMirror's LayerView already applies `scale(1/scaleX, 1/scaleY)` to the layer wrapper,
  // so marker coordinates stay in un-divided screen-pixel offsets just like `RectangleMarker.forRange`.
  const top = coords.top - baseTop;
  const height = coords.bottom - coords.top;
  return {
    top, height, bottom: top + height,
    contentLeft: Math.max(0, contentRect.left - baseLeft),
    contentRight: contentRect.right - baseLeft,
    scrollerWidth: scroller.clientWidth * scaleX,
  };
}

/** Dashed rule 2px under the caret's visual line: bold in the gutters, restrained under the text. */
function ruleMarkers(view: EditorView): readonly RectangleMarker[] {
  const box = guideBox(view);
  if (!box) return [];
  const top = box.bottom + 2;
  const marks: RectangleMarker[] = [];
  if (box.contentLeft > 0) {
    marks.push(new RectangleMarker("cm-caretGuideRule cm-caretGuideSide cm-caretGuideLeft", 0, top, box.contentLeft, 1));
  }
  if (box.contentRight < box.scrollerWidth) {
    marks.push(new RectangleMarker("cm-caretGuideRule cm-caretGuideSide cm-caretGuideRight", box.contentRight, top, box.scrollerWidth - box.contentRight, 1));
  }
  if (box.contentRight > box.contentLeft) {
    marks.push(new RectangleMarker("cm-caretGuideRule cm-caretGuideBody", box.contentLeft, top, box.contentRight - box.contentLeft, 1));
  }
  return marks;
}

/** Short ticks in the gutters only; nothing is ever drawn over the text itself. */
function marginMarkers(view: EditorView): readonly RectangleMarker[] {
  const box = guideBox(view);
  if (!box) return [];
  const leftGutter = box.contentLeft;
  const rightGutter = Math.max(0, box.scrollerWidth - box.contentRight);
  // Full width or a narrow split leaves too little room for ticks, so fall back to a hairline at the edge.
  if (leftGutter < 22 || rightGutter < 22) {
    const height = box.height * 0.6;
    return [new RectangleMarker("cm-caretGuideEdge cm-caretGuideFallback",
      Math.max(0, box.contentLeft - 6), box.top + (box.height - height) / 2, 2, height)];
  }
  const middle = box.top + box.height / 2 - 1;
  const leftWidth = Math.min(18, leftGutter - 12), rightWidth = Math.min(18, rightGutter - 12);
  return [
    new RectangleMarker("cm-caretGuideTick", box.contentLeft - 8 - leftWidth, middle, leftWidth, 2),
    new RectangleMarker("cm-caretGuideTick", box.contentRight + 8, middle, rightWidth, 2),
  ];
}

/** A faint band over exactly one visual line plus a hairline at the sheet's left edge. */
function washMarkers(view: EditorView): readonly RectangleMarker[] {
  const box = guideBox(view);
  if (!box) return [];
  const fullWidth = Math.max(box.scrollerWidth, box.contentRight);
  return [
    new RectangleMarker("cm-caretGuideWash", 0, box.top, fullWidth, box.height),
    new RectangleMarker("cm-caretGuideEdge", Math.max(0, box.contentLeft - 6), box.top, 2, box.height),
  ];
}

function guideLayer(markers: (view: EditorView) => readonly RectangleMarker[]) {
  return layer({
    above: false,
    // CodeMirror passes `layer.class` directly to `classList.add(...)`, so it MUST be a single token with no spaces.
    class: "cm-caretGuideLayer",
    update: update => update.docChanged || update.selectionSet || update.viewportChanged
      || update.geometryChanged || update.focusChanged,
    markers,
  });
}

/** One extension per mode, built once so the compartment can compare them by identity. */
const caretGuideLayers: Record<CaretGuide, Extension> = {
  off: [],
  rule: guideLayer(ruleMarkers),
  margin: guideLayer(marginMarkers),
  line: guideLayer(washMarkers),
};

export function caretGuideExtension(mode: CaretGuide): Extension {
  return caretGuideLayers[mode] ?? caretGuideLayers.off;
}

/**
 * Feedback for text that arrived from another window or from an agent, as opposed to the local
 * caret guide above: a short wash over the lines that just changed, plus a hairline in the left
 * margin for the lines still waiting to be reviewed. Both are plain line decorations held in a
 * state field, so they scroll with the document, follow edits through `tr.changes`, and never
 * touch the caret or the selection.
 *
 * Two tones keep the two sources apart at a glance: `sync` is another human viewport (or a disk
 * reload) and borrows the "saved" hue; `agent` is an AI or external tool rewriting the draft and
 * uses the warm draft hue instead.
 */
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
      pulse = pulse.map(position => transaction.changes.mapPos(position, -1));
      marks = marks.map(position => transaction.changes.mapPos(position, -1));
      touched = true;
    }
    for (const effect of transaction.effects) {
      if (effect.is(setRemotePulse)) {
        pulse = [...effect.value.lines];
        token = effect.value.token;
        pulseTone = effect.value.tone;
        touched = true;
      } else if (effect.is(clearRemotePulse)) {
        if (effect.value === token) { pulse = []; token = 0; touched = true; }
      } else if (effect.is(setRemoteMarks)) {
        marks = [...effect.value.lines];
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
      positions = positions.map(position => transaction.changes.mapPos(position, -1));
      touched = true;
    }
    for (const effect of transaction.effects) {
      if (effect.is(setJumpFlash)) {
        positions = [...effect.value.positions];
        token = effect.value.token;
        touched = true;
      } else if (effect.is(clearJumpFlash)) {
        if (effect.value === token) { positions = []; token = 0; touched = true; }
      }
    }
    if (!touched) return value;
    return { positions, token, set: lineSet(flashLine, transaction.newDoc, positions) };
  },
  provide: field => EditorView.decorations.from(field, (value: JumpFlash) => value.set),
});

/** Registered once for every viewport: an empty field costs nothing until a jump happens. */
export const jumpFlashFeedback: Extension = jumpFlashField;

/* --------------------------------------------------------- find highlights */

/** Everything the find bar has switched on; `null` clears every highlight. */
export interface FindHighlight {
  query: string;
  regex: boolean;
  caseSensitive: boolean;
  wholeWord: boolean;
  scope: { from: number; to: number } | null;
}

export interface FindScope { from: number; to: number }

/** Sent by the find bar; `setFindHighlight.of(null)` drops every decoration in one transaction. */
export const setFindHighlight = StateEffect.define<FindHighlight | null>();
/** Convenience helper for callers (such as `TabPool.show`) clearing stale highlights on tab switch. */
export function clearFindHighlightEffect() { return setFindHighlight.of(null); }
/** Locked selection for the find bar; automatically maps across edits and undo. */
export const setFindScope = StateEffect.define<FindScope | null>();

export const findScopeField = StateField.define<FindScope | null>({
  create: () => null,
  update(value, transaction) {
    let next = value;
    if (next && transaction.docChanged) {
      const from = transaction.changes.mapPos(next.from, 1);
      const to = Math.max(from, transaction.changes.mapPos(next.to, -1));
      if (from !== next.from || to !== next.to) next = { from, to };
    }
    for (const effect of transaction.effects) {
      if (effect.is(setFindScope)) next = effect.value;
    }
    return next;
  },
});

const findMatch = Decoration.mark({ class: "cm-find-match" });
const findMatchActive = Decoration.mark({ class: "cm-find-match cm-find-match-active" });
const FIND_HIGHLIGHT_BUDGET_MS = 20;

function visibleRangesKey(visibleRanges: readonly { from: number; to: number }[]) {
  if (visibleRanges.length === 1) {
    const only = visibleRanges[0]!;
    return `${only.from}:${only.to}`;
  }
  return visibleRanges.map(range => `${range.from}:${range.to}`).join(",");
}

function sameHighlight(a: FindHighlight | null, b: FindHighlight | null) {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.query === b.query
    && a.regex === b.regex
    && a.caseSensitive === b.caseSensitive
    && a.wholeWord === b.wholeWord
    && a.scope?.from === b.scope?.from
    && a.scope?.to === b.scope?.to;
}

function scanVisibleMatches(view: EditorView, spec: FindHighlight | null): FindRange[] {
  if (!spec || !spec.query) return [];
  const matches: FindRange[] = [];
  let previous = -1;
  for (const visible of view.visibleRanges) {
    const found = findRanges(view.state.doc, spec.query, {
      regex: spec.regex, caseSensitive: spec.caseSensitive, wholeWord: spec.wholeWord, inSelection: spec.scope,
    }, visible.from, visible.to, FIND_HIGHLIGHT_BUDGET_MS);
    for (const range of found) {
      // A zero-width match has nothing to paint, and adjacent viewports can repeat one hit.
      if (range.from >= range.to || range.from <= previous) continue;
      previous = range.from;
      matches.push(range);
    }
  }
  return matches;
}

/**
 * Marks the matches the viewport shows, and only those: the set is rebuilt from `visibleRanges`
 * on every scroll, so a document with a hundred thousand hits still decorates a screenful. A
 * match that is exactly the current selection is marked active, which is how the find bar says
 * "you are here" without touching the selection itself.
 */
function markVisibleMatches(view: EditorView, matches: readonly FindRange[]): DecorationSet {
  if (!matches.length) return Decoration.none;
  const main = view.state.selection.main;
  const ranges: Range<Decoration>[] = [];
  for (const { from, to } of matches) {
    ranges.push((from === main.from && to === main.to ? findMatchActive : findMatch).range(from, to));
  }
  return Decoration.set(ranges, true);
}

const findHighlightField = StateField.define<FindHighlight | null>({
  create: () => null,
  update(value, transaction) {
    for (const effect of transaction.effects) if (effect.is(setFindHighlight)) value = effect.value;
    return value;
  },
});

const findHighlightPlugin = ViewPlugin.fromClass(class {
  decorations: DecorationSet;
  private lastDoc: Text | null = null;
  private lastSpec: FindHighlight | null = null;
  private lastRangesKey = "";
  private cachedMatches: FindRange[] = [];

  constructor(view: EditorView) {
    const spec = view.state.field(findHighlightField);
    this.lastDoc = view.state.doc;
    this.lastSpec = spec;
    this.lastRangesKey = visibleRangesKey(view.visibleRanges);
    this.cachedMatches = scanVisibleMatches(view, spec);
    this.decorations = markVisibleMatches(view, this.cachedMatches);
  }

  update(update: ViewUpdate) {
    const spec = update.state.field(findHighlightField);
    const doc = update.state.doc;
    const rangesKey = visibleRangesKey(update.view.visibleRanges);
    if (!spec || !spec.query) {
      if (this.cachedMatches.length || this.lastSpec !== spec) {
        this.lastDoc = doc;
        this.lastSpec = spec;
        this.lastRangesKey = rangesKey;
        this.cachedMatches = [];
        this.decorations = Decoration.none;
      }
      return;
    }
    if (doc !== this.lastDoc || !sameHighlight(spec, this.lastSpec) || rangesKey !== this.lastRangesKey) {
      this.lastDoc = doc;
      this.lastSpec = spec;
      this.lastRangesKey = rangesKey;
      this.cachedMatches = scanVisibleMatches(update.view, spec);
      this.decorations = markVisibleMatches(update.view, this.cachedMatches);
      return;
    }
    if (update.selectionSet) {
      this.decorations = markVisibleMatches(update.view, this.cachedMatches);
    }
  }
}, { decorations: plugin => plugin.decorations });

/** Registered once per editor: with no query set it holds no decorations and does no work. */
export const findHighlightFeedback: Extension = [findHighlightField, findScopeField, findHighlightPlugin];

let flashToken = 0;

/** Wash the given document positions for one pulse. A disposed view is simply ignored. */
export function flashLines(view: EditorView, positions: readonly number[]) {
  if (!positions.length) return;
  const token = ++flashToken;
  try {
    view.dispatch({ effects: setJumpFlash.of({ positions, token }) });
    window.setTimeout(() => {
      try {
        // The single editor view may already show another tab. Clearing a token this document
        // never carried would dispatch a pointless transaction into the wrong viewport, so the
        // clear is only sent while this flash is still the one on screen.
        if (view.state.field(jumpFlashField, false)?.token !== token) return;
        view.dispatch({ effects: clearJumpFlash.of(token) });
      } catch { /* the view is gone */ }
    }, 850);
  } catch { /* the view is gone */ }
}

/** One extension per format, built once so the compartment can compare them by identity. */
const foldExtensions: Partial<Record<DocumentExtension, Extension>> = {};
function foldExtensionFor(format: DocumentExtension): Extension {
  return (foldExtensions[format] ??= headingFoldExtension(format));
}

/**
 * Native browser selection (`::selection`) renders crisp, text-hugging highlights without
 * CodeMirror's `drawSelection()` full-width solid blocks, but Chromium hides native selection the
 * moment the editor loses focus (such as typing in the Find bar or opening a right-click menu).
 * This lightweight inline mark keeps the selection visible while unfocused — still hugging only
 * the selected characters on each line, never painting blank trailing space.
 */
const unfocusedMark = Decoration.mark({ class: "cm-unfocused-selection" });

function unfocusedDecorations(view: EditorView): DecorationSet {
  if (view.hasFocus) return Decoration.none;
  const { from, to } = view.state.selection.main;
  return from < to ? Decoration.set([unfocusedMark.range(from, to)]) : Decoration.none;
}

const unfocusedSelection = ViewPlugin.fromClass(class {
  decorations: DecorationSet;
  constructor(view: EditorView) { this.decorations = unfocusedDecorations(view); }
  update(update: ViewUpdate) {
    if (update.selectionSet || update.docChanged || update.focusChanged) {
      this.decorations = unfocusedDecorations(update.view);
    }
  }
}, { decorations: value => value.decorations });

export function writingState(doc: string | Text, place: Place, readOnly: boolean, wrap: boolean, spaced: boolean, typewriterMode: boolean, caretGuideMode: CaretGuide, updates: Extension, markdownExt: Extension, format: DocumentExtension = "txt") {
  return EditorState.create({
    doc,
    selection: EditorSelection.single(Math.min(doc.length, place.cursor_start), Math.min(doc.length, place.cursor_end)),
    extensions: [
      keys, history(), unfocusedSelection, spacing.of(spaced ? paragraphSpacing : []), updates,
      typewriter.of(typewriterMode ? typewriterScroll : []),
      caretGuide.of(caretGuideExtension(caretGuideMode)),
      folding.of(foldExtensionFor(format)),
      labels.of(labelRules()), access.of(readRules(readOnly)), wrapping.of(wrap ? EditorView.lineWrapping : []),
      markdown.of(markdownExt), remoteChangeFeedback, jumpFlashFeedback, findHighlightFeedback,
    ],
  });
}

export function writingConfiguration(state: EditorState, readOnly: boolean, wrap: boolean, spaced: boolean, typewriterMode: boolean, caretGuideMode: CaretGuide, relabel: boolean, markdownExt: Extension, format: DocumentExtension = "txt"): TransactionSpec | undefined {
  const effects = [];
  if (state.readOnly !== readOnly) effects.push(access.reconfigure(readRules(readOnly)));
  if ((wrapping.get(state) === EditorView.lineWrapping) !== wrap) {
    effects.push(wrapping.reconfigure(wrap ? EditorView.lineWrapping : []));
  }
  if ((spacing.get(state) === paragraphSpacing) !== spaced) {
    effects.push(spacing.reconfigure(spaced ? paragraphSpacing : []));
  }
  if ((typewriter.get(state) === typewriterScroll) !== typewriterMode) {
    effects.push(typewriter.reconfigure(typewriterMode ? typewriterScroll : []));
  }
  if (caretGuide.get(state) !== caretGuideExtension(caretGuideMode)) {
    effects.push(caretGuide.reconfigure(caretGuideExtension(caretGuideMode)));
  }
  if (markdown.get(state) !== markdownExt) {
    effects.push(markdown.reconfigure(markdownExt));
  }
  // A draft can be flipped between `.txt` and `.md`, and the two fold different headings.
  if (folding.get(state) !== foldExtensionFor(format)) {
    effects.push(folding.reconfigure(foldExtensionFor(format)));
  }
  if (relabel) effects.push(labels.reconfigure(labelRules()));
  return effects.length ? { effects } : undefined;
}

export function selectText(view: EditorView, from: number, to = from) {
  view.dispatch({ selection: { anchor: from, head: to }, effects: EditorView.scrollIntoView(from, { y: "center" }) });
}
