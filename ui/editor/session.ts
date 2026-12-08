/**
 * Shared state and ports for the editor layer.
 *
 * `TabPool` is the coordinator; `ConflictStore`, `RemoteReviewTracker` and
 * `DocumentSyncController` each own one slice of behaviour. They never import each other's
 * runtime code — only these types — so the four modules stay acyclic while the pool composes
 * them. A `TabSession` stays a plain mutable struct: a viewport's editor state and chrome
 * metadata, with no protocol queue of its own.
 */
import { ChangeDesc, ChangeSet, type EditorState, type Extension, type StateEffect, type Text } from "@codemirror/state";
import type { EditorView, ViewUpdate } from "@codemirror/view";
import type {
  ChangeOrigin, DocId, DocPatched, DocReloaded, DocumentData, DocumentSummary, ExternalConflict,
  Place, TabId, WindowSession,
} from "../ipc";
import type { Preferences, MarkdownEditMode } from "../preferences";

/** Live EditorView sessions kept in memory at once. */
export const capacity = 8;
/** Total characters allowed across background viewports before the LRU evicts another one. */
export const maxCachedChars = 6_000_000;
/** Shared identity so a `.txt` compartment is never reconfigured by accident. */
export const noMarkdown: Extension = [];
export const emptyPlace: Place = { cursor_start: 0, cursor_end: 0, scroll_top: 0, scroll_pos: null };

/** A queued host notification: either an incremental patch or a full reload. */
export type Remote = { kind: "patch"; record: DocPatched } | { kind: "reload"; record: DocReloaded };
/** Everything the review pill needs to know about who caused a batch of remote changes. */
export interface RemoteMeta { origin: ChangeOrigin; source: string | null; snapshotSeq: number | null }
export const localMeta: RemoteMeta = { origin: "viewport", source: null, snapshotSeq: null };

/** Older hosts may omit the new fields, so a missing origin still reads as the obvious cause. */
export function remoteMeta(remote: Remote): RemoteMeta {
  const { origin, source, snapshot_seq } = remote.record;
  return {
    origin: origin ?? (remote.kind === "reload" ? "disk" : "viewport"),
    source: source ?? null,
    snapshotSeq: snapshot_seq ?? null,
  };
}

/** One optimistic in-flight stage batch, kept until the host confirms it or reports a conflict. */
export interface StageBatch {
  baseVersion: number;
  token: string;
  changes: ChangeSet;
  tail: ChangeSet;
}

/** One viewport onto a document. Several sessions may share a `docId` and differ by `tabId`. */
export interface TabSession {
  tabId: TabId;
  docId: DocId;
  editorState: EditorState;
  summary: DocumentSummary;
  readOnly: boolean;
  scrollTop: number;
  /** Document offset of the line at the top of the viewport, resilient to CM6 heightMap resets. */
  scrollPos: number | null;
  /** Exact CM6 scroll snapshot for pixel-accurate in-memory tab switches. */
  scrollSnapshot: ReturnType<EditorView["scrollSnapshot"]> | null;
  /** 1-based line shown in the multi-view tab locator: caret line when visible, else top visible line. */
  viewLine: number | null;
  lastUsedAt: number;
  /** The Markdown live preview extension for this document, or `noMarkdown` for `.txt`. */
  markdownExt: Extension;
  markdownAssetId?: DocId | null;
  /** Which Markdown editing mode `markdownExt` was built for; `undefined` for plain text. */
  markdownMode?: MarkdownEditMode;
}

/** Local refresh that landed before its `doc-patched` / `doc-reloaded` notification arrived. */
export interface MissedRefresh {
  fromVersion: number;
  toVersion: number;
  savedBody: Text;
  localPending: ChangeSet;
  tail: ChangeSet;
  patches: { display: ChangeSet; docBefore: Text; meta: RemoteMeta }[];
}

/** The document-synchronisation state of one viewport, owned by `DocumentSyncController`. */
export interface SyncState {
  docVersion: number;
  savedBody: Text;
  pending: ChangeSet;
  sending: StageBatch | null;
  /** Host notifications waiting to be reconciled, in arrival order. */
  incoming: Remote[];
  /** Serialises every stage/save/reconcile task of one viewport. */
  work: Promise<void>;
  timer: number | undefined;
  missedRefresh: MissedRefresh | null;
}

export function createSyncState(data: DocumentData, doc: Text, remote: Remote[]): SyncState {
  return {
    docVersion: data.doc_version,
    savedBody: doc,
    pending: ChangeSet.empty(doc.length),
    sending: null,
    incoming: [...remote],
    work: Promise.resolve(),
    timer: undefined,
    missedRefresh: null,
  };
}

/**
 * What the three collaborating modules may ask of the pool.
 *
 * It is deliberately a narrow surface: the pool keeps the EditorView, the session cache and
 * the React-facing channels, and each module drives the editor only through these calls.
 */
export interface EditorPort {
  readonly view: EditorView;
  readonly prefs: Preferences;
  shown(): TabSession | null;
  layout(): WindowSession | null;
  activeId(): DocId | null;
  sessionOf(tabId: TabId): TabSession | undefined;
  sessions(): Iterable<TabSession>;
  docIdOf(tabId: TabId): DocId | null;
  summaryOf(docId: DocId): DocumentSummary | undefined;
  /** The live reading position of a viewport, ready to be persisted. */
  place(session: TabSession): Place;
  configure(session: TabSession, relabel?: boolean): void;
  dispatchEffects(session: TabSession, effects: readonly StateEffect<unknown>[]): void;
  structureChanged(): void;
  report(error: unknown, docId: DocId | null): void;
  updateMetadata(summary: DocumentSummary): void;
  /** True while `session` is still the live session of its tab and the pool is alive. */
  exists(session: TabSession): boolean;
  disposed(): boolean;
  isLocked(tabId: TabId): boolean;
  isFrozenTab(tabId: TabId): boolean;
  hasConflict(docId: DocId): boolean;
  hasHold(docId: DocId): boolean;
  addHold(docId: DocId): void;
  externalConflict(conflict: ExternalConflict): void;
  clearConflict(docId: DocId): void;
  trackRemote(session: TabSession, changes: ChangeSet, doc: Text, meta?: RemoteMeta, docBefore?: Text): void;
  promoteRemoteMeta(session: TabSession, meta: RemoteMeta): void;
  replayMissedRemote(
    session: TabSession,
    patches: readonly { display: ChangeSet; docBefore: Text; meta: RemoteMeta }[],
    tail: ChangeSet,
  ): void;
  shiftRemote(session: TabSession, update: ViewUpdate): void;
  stopRemoteTimers(session: TabSession): void;
  /** Cancel a pending reading-place bookmark; the exit freeze replaces it with a flush. */
  clearBookmarkTimer(): void;
}

/** The text a viewport would show right now, whether or not it is the visible one. */
export function documentOf(port: EditorPort, session: TabSession): Text {
  return port.shown() === session ? port.view.state.doc : session.editorState.doc;
}

