/**
 * Sending a selection through a local command-line tool.
 *
 * The host owns the whole trust boundary: this module only ever names a `pipe_id` and hands over
 * the selected text, and it never learns the command line behind it. What it does own is the
 * reader's side of the bargain — a snapshot before the run so the rewrite can be compared and
 * reverted, a single undoable write-back computed as a minimal diff, and the review marks that
 * say a tool, not the author, changed those lines.
 */
import { ChangeSet, Text } from "@codemirror/state";
import type { EditorView } from "@codemirror/view";
import { snapshotDiff } from "../diff";
import type { DocumentExtension } from "../formats";
import { t } from "../i18n";
import { ipc, type DocId, type PipeSummary, type TabId } from "../ipc";
import type { TabPool } from "../tabs";

/** Pipes the host last reported; refreshed in the background, never waited on by a menu. */
let cache: PipeSummary[] = [];
let refreshing: Promise<PipeSummary[]> | null = null;

/** Re-read `pipes.json` through the host. A failure leaves the previous list in place. */
export function refreshPipes(): Promise<readonly PipeSummary[]> {
  refreshing ??= ipc.listExternalPipes()
    .then(pipes => { cache = pipes; return cache; })
    .catch(() => cache)
    .finally(() => { refreshing = null; });
  return refreshing;
}

/** The pipes that declared the format of the document in front of the reader. */
export function pipesForFormat(format: DocumentExtension): readonly PipeSummary[] {
  return cache.filter(pipe => pipe.formats.includes(format));
}

/**
 * The smallest change set that turns the selected text into what the pipe returned.
 *
 * `snapshotDiff` works on whole documents, so the selection is lifted into a text of its own and
 * the resulting offsets are shifted back onto the real document. That keeps a tool that only
 * touched one clause from rewriting the whole paragraph — and keeps the caret where it was.
 */
function selectionChanges(state: EditorView["state"], from: number, to: number, next: string): ChangeSet {
  const before = Text.of(state.doc.sliceString(from, to).split("\n"));
  // A tool on Windows answers with CRLF (and some with a lone CR); a `\r` left inside a
  // CodeMirror line would be invisible to the reader, so the output is normalised first.
  const after = Text.of(next.replace(/\r\n?/g, "\n").split("\n"));
  const edits: { from: number; to: number; insert: string }[] = [];
  snapshotDiff(before, after).iterChanges((start, end, _fromB, _toB, inserted) => {
    edits.push({ from: from + start, to: from + end, insert: inserted.toString() });
  });
  return edits.length ? ChangeSet.of(edits, state.doc.length) : ChangeSet.empty(state.doc.length);
}

export interface PipeRunOptions {
  editor: TabPool;
  view: EditorView;
  tabId: TabId;
  docId: DocId;
  pipe: PipeSummary;
  notify(message: string): void;
  report(error: unknown): void;
}

/**
 * True only when the document instance and the selected slice are identical to when the pipe started.
 *
 * Checking string equality at `[from, to]` alone is unsafe: prepending duplicate text shifts the
 * original target while leaving identical text at the old offsets.
 */
export function isSelectionUnchanged(
  docAtStart: Text,
  currentDoc: Text,
  from: number,
  to: number,
  selected: string,
): boolean {
  return currentDoc === docAtStart
    && to <= currentDoc.length
    && currentDoc.sliceString(from, to) === selected;
}

/**
 * Run one pipe over the selection and write back what it produced.
 *
 * Nothing happens to the document until the tool has answered: a selection that comes back
 * unchanged is reported as such and left alone, and a failure leaves the text exactly as it was.
 */
export async function runSelectionPipe(options: PipeRunOptions): Promise<void> {
  const { editor, view, tabId, docId, pipe, notify, report } = options;
  const { from, to } = view.state.selection.main;
  if (from === to || view.state.readOnly) return;
  const docAtStart = view.state.doc;
  const selected = docAtStart.sliceString(from, to);
  notify(t(`正在运行 ${pipe.name}…`, `Running ${pipe.name}…`));
  let snapshotSeq: number | null = null;
  try {
    // The snapshot has to contain what the reader can see, so unsent keystrokes are staged first.
    await editor.save(tabId, null, false);
    // The pre-run body is stamped with the pipe that is about to rewrite it, so the snapshot
    // list can say where it came from. It is an ordinary, trimmable snapshot, not a milestone.
    await ipc.createRevision(docId, null, `pipe:${pipe.id}`, false);
    snapshotSeq = (await ipc.revisions(docId))[0]?.seq ?? null;
  } catch (error) {
    // A document without snapshots still gets the tool run; it simply cannot be reverted in one click.
    report(error);
  }
  let output: string;
  try {
    output = await ipc.runExternalPipe(pipe.id, selected);
  } catch (error) {
    report(error);
    return;
  }
  if (output === selected) {
    notify(t("无改动", "No changes"));
    return;
  }
  // The tool may take up to a minute, and nothing held the viewport still meanwhile: the reader
  // may have switched tabs, typed over the selection, or the document may simply be shorter now.
  // Writing the old offsets back in that state would patch the wrong tab or throw a RangeError,
  // so the result is discarded unless the exact same text is still selected in the same viewport.
  if (editor.activeTabId !== tabId || editor.active?.docId !== docId || !editor.isTabEditable(tabId)
    || !isSelectionUnchanged(docAtStart, view.state.doc, from, to, selected)) {
    notify(t("原选区已变化，已取消写入外部管道结果", "Selection changed while the pipe was running; result discarded"));
    return;
  }
  const changes = selectionChanges(view.state, from, to, output);
  if (changes.empty) {
    notify(t("无改动", "No changes"));
    return;
  }
  const docBefore = view.state.doc;
  view.dispatch({ changes, userEvent: "input.format" });
  editor.trackToolChange(tabId, changes, pipe.id, snapshotSeq, docBefore);
  notify(t(`${pipe.name} 已改写选区，Ctrl+Z 可撤回`, `${pipe.name} rewrote the selection. Ctrl+Z undoes it`));
}
