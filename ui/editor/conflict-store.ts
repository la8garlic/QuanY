/**
 * Disk conflict bookkeeping, one entry per document.
 *
 * Three sets used to live inline on the tab pool: the conflicts themselves, the ones the
 * reader dismissed, and the documents whose disk copy must not be reloaded while a local
 * draft is being reconciled. Keeping them here gives React a snapshot-shaped subscription
 * (`subscribe` + `getConflict`) instead of forcing the whole window to re-render on every
 * external notification.
 */
import type { DocId, ExternalConflict } from "../ipc";

export class ConflictStore {
  private readonly conflicts = new Map<DocId, ExternalConflict>();
  private readonly dismissed = new Set<DocId>();
  /** Documents held against a disk reload while their local draft is saved first. */
  private readonly holds = new Set<DocId>();
  private readonly listeners = new Set<() => void>();

  /** `changed` lets the pool piggyback a structural notification when the banner moves. */
  constructor(private readonly changed: () => void = () => {}) {}

  readonly subscribe = (receive: () => void) => {
    this.listeners.add(receive);
    return () => { this.listeners.delete(receive); };
  };

  /** The conflict React should show, or `undefined` once the reader dismissed it. */
  getConflict(id: DocId): ExternalConflict | undefined {
    return this.dismissed.has(id) ? undefined : this.conflicts.get(id);
  }

  has(id: DocId) { return this.conflicts.has(id); }
  hasHold(id: DocId) { return this.holds.has(id); }
  addHold(id: DocId) { this.holds.add(id); }
  ids(): IterableIterator<DocId> { return this.conflicts.keys(); }

  /** A newer conflict replaces the old one and un-dismisses the banner if anything moved. */
  set(conflict: ExternalConflict) {
    const previous = this.conflicts.get(conflict.doc_id);
    this.conflicts.set(conflict.doc_id, conflict);
    if (previous?.path !== conflict.path || previous.disk_modified !== conflict.disk_modified
      || previous.missing !== conflict.missing) this.dismissed.delete(conflict.doc_id);
    this.emit();
  }

  show(id: DocId) {
    if (this.dismissed.delete(id)) this.emit();
  }

  dismiss(id: DocId) {
    this.dismissed.add(id);
    this.emit();
  }

  /** Forgets the conflict and its hold; only a real removal re-renders the banner. */
  clear(id: DocId) {
    this.holds.delete(id);
    this.dismissed.delete(id);
    if (this.conflicts.delete(id)) this.emit();
  }

  /** True when the banner state actually changed, so callers can skip a render. */
  private emit() {
    for (const receive of this.listeners) receive();
    this.changed();
  }
}
