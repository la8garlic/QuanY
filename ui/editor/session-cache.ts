/**
 * The rendered-viewport cache: the LRU of live `TabSession`s and the load pipeline.
 *
 * Only a handful of documents may stay rendered at once. This cache enforces both limits —
 * the count and the total background character budget — and flushes a victim to the host
 * before dropping it. It also serialises loads so two quick tab switches cannot both build a
 * session for the same tab.
 */
import { t } from "../i18n";
import { ipc, type DocId, type DocumentData, type TabId, type WindowSession } from "../ipc";
import { capacity, maxCachedChars, type Remote, type TabSession } from "./session";

interface LoadingTab { promise: Promise<TabSession>; remote: Remote[]; generation: { value: number } }

/** What the cache may ask of the pool while it loads or evicts a viewport. */
export interface CachePort {
  layout(): WindowSession | null;
  visible(): TabSession | null;
  dead(): boolean;
  build(tabId: TabId, data: DocumentData, readOnly: boolean): TabSession;
  /** Hand the freshly built session its protocol state and queued notifications. */
  attach(session: TabSession, data: DocumentData, remote: Remote[]): void;
  /** Publish metadata, attach Markdown and reconcile once the body has arrived. */
  loaded(session: TabSession, data: DocumentData): Promise<void>;
  /** Stage and publish a viewport that is about to be dropped from memory. */
  evict(session: TabSession): Promise<void>;
  /** Drop the sync and review state of a viewport that left the cache. */
  forget(tabId: TabId): void;
  pending(tabId: TabId): boolean;
  docIdOf(tabId: TabId): DocId | null;
}

export class SessionCache {
  private readonly views = new Map<TabId, TabSession>();
  private readonly loading = new Map<TabId, LoadingTab>();
  private tail = Promise.resolve();
  private activation = 0;

  constructor(private readonly port: CachePort) {}

  get(tabId: TabId) { return this.views.get(tabId); }
  all() { return this.views.values(); }
  entries() { return this.views.entries(); }
  size() { return this.views.size; }
  push(session: TabSession) { this.views.set(session.tabId, session); }
  remove(tabId: TabId) { this.views.delete(tabId); }

  /** Queue a notification for a viewport whose body is still in flight. */
  pendingLoads(docId: DocId, sourceTabId: TabId | null, remote: Remote) {
    for (const [tabId, pending] of this.loading) {
      if (tabId !== sourceTabId && this.port.docIdOf(tabId) === docId) pending.remote.push(remote);
    }
  }

  load(tabId: TabId) {
    const generation = ++this.activation;
    const cached = this.views.get(tabId);
    if (cached) return Promise.resolve(cached);
    const current = this.loading.get(tabId);
    if (current) {
      current.generation.value = generation;
      return current.promise;
    }
    const remote: Remote[] = [];
    const activation = { value: generation };
    const makeRoom = this.tail.then(async () => {
      if (activation.value !== this.activation) return;
      await this.makeRoom();
    });
    this.tail = makeRoom.then(() => {}, () => {});
    const promise = (async () => {
      await makeRoom;
      if (activation.value !== this.activation) return undefined as unknown as TabSession;
      const already = this.views.get(tabId);
      if (already) return already;
      const tab = this.port.layout()?.tabs.find(entry => entry.tab_id === tabId);
      if (!tab) throw new Error(t("标签已关闭。", "That tab is no longer open."));
      const data = await ipc.readDocument(tab.doc_id);
      if (activation.value !== this.activation) return undefined as unknown as TabSession;
      const loadedDuringRead = this.views.get(tabId);
      if (loadedDuringRead) return loadedDuringRead;
      // A clone or a read-only toggle may have landed while the body was in flight.
      const latest = this.port.layout()?.tabs.find(entry => entry.tab_id === tabId) ?? tab;
      // Each viewport opens at its own remembered place, not at the document default.
      const place = { ...data, place: latest.place };
      const session = this.port.build(tabId, place, latest.read_only);
      if (this.port.layout()?.tabs.some(entry => entry.tab_id === tabId) && !this.port.dead()) {
        // Leave `loading` before entering `views` and drain `remote` so concurrent `patched`
        // notifications cannot enqueue the same patch into both lists during `loaded()`.
        this.loading.delete(tabId);
        const queued = remote.splice(0);
        this.views.set(tabId, session);
        this.port.attach(session, place, queued);
        await this.port.loaded(session, data);
      }
      return session;
    })().finally(() => {
      if (this.loading.get(tabId) === loading) this.loading.delete(tabId);
    });
    const loading = { promise, remote, generation: activation };
    this.loading.set(tabId, loading);
    return promise;
  }

  private backgroundChars() {
    const visible = this.port.visible();
    let total = 0;
    for (const session of this.views.values()) {
      if (session !== visible) total += session.editorState.doc.length;
    }
    return total;
  }

  /** Evict the least recently used background viewport until both limits are satisfied. */
  private async makeRoom() {
    for (;;) {
      const visible = this.port.visible();
      const victims = [...this.views.values()]
        .filter(session => session !== visible)
        .sort((a, b) => a.lastUsedAt - b.lastUsedAt);
      if (!victims.length) return;
      const overCount = this.views.size >= capacity;
      const overBudget = victims.length > 1 && this.backgroundChars() > maxCachedChars;
      if (!overCount && !overBudget) return;
      // A candidate that became visible or still holds unsent edits cannot be dropped, but that
      // must not end the whole pass: the next oldest viewport may well be flushable.
      let evicted = false;
      for (const victim of victims) {
        await this.port.evict(victim);
        if (victim === this.port.visible() || this.port.pending(victim.tabId)) continue;
        this.views.delete(victim.tabId);
        this.port.forget(victim.tabId);
        evicted = true;
        break;
      }
      // Every candidate was kept, so trying again would only repeat the same flushes.
      if (!evicted) return;
    }
  }
}
