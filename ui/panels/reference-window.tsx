/**
 * The light read-only comparison window (`ref-N`, or `#ref`).
 *
 * It is a full window with a real session, so it bootstraps like an editor and mounts the very
 * same `TabPool` — in passive mode, because the host reserves staging, publishing and
 * bookmarking to main editors. Everything a reader needs still works: patches and reloads arrive
 * live, the scroll position is this window's own, Space pages, Ctrl+wheel changes the type size,
 * and a Markdown file can be flipped between its source and its rendered page.
 */
import { BookOpen, Code2 } from "lucide-react";
import { lazy, Suspense, useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { moveToLine } from "../editor/reveal";
import { errorText, t } from "../i18n";
import { desktop, ipc, listen, type DocId } from "../ipc";
import { parsePreferences } from "../preferences";
import { TabPool } from "../tabs";
import { page } from "../writing";
import { AuxShell, AuxTitlebar, useAuxChrome } from "./chrome";

const MarkdownPreview = lazy(() => import("../markdown/preview").then(module => ({ default: module.MarkdownPreview })));

export function ReferenceWindow() {
  const host = useRef<HTMLDivElement>(null);
  const pool = useRef<TabPool | null>(null);
  const [editor, setEditor] = useState<TabPool | null>(null);
  const [rendered, setRendered] = useState(false);
  const [failure, setFailure] = useState("");
  const { prefs, currentPrefs, receivePrefs, syncPref } = useAuxChrome();
  const prefsRef = useRef(currentPrefs);
  prefsRef.current = currentPrefs;

  useEffect(() => {
    let alive = true;
    let bootstrapping = true;
    const queued: (() => void)[] = [];
    const after = (apply: () => void) => { if (bootstrapping) queued.push(apply); else apply(); };
    const mounted = new TabPool(host.current!, prefsRef.current.current, () => {},
      error => { if (alive) setFailure(errorText(error)); }, true);
    pool.current = mounted;
    setEditor(mounted);
    const listening = [
      listen("window-session-changed", next => after(() => mounted.setLayout(next))),
      listen("doc-patched", patch => after(() => mounted.patched(patch))),
      listen("doc-reloaded", record => after(() => mounted.reloaded(record))),
      listen("doc-meta-changed", doc => after(() => mounted.updateMetadata(doc))),
      listen("doc-external-conflict", conflict => after(() => mounted.externalConflict(conflict))),
      listen("doc-external-cleared", id => after(() => mounted.clearConflict(id))),
      listen("document-deleted", id => after(() => {
        // The document this window exists to mirror is gone, so the window goes with it.
        if (id === mounted.activeDocId) void ipc.closeAuxWindow(desktop.label).catch(() => {});
      })),
      listen("prefs-changed", pref => after(() => syncPref(pref))),
      listen("doc-jump", ({ doc_id, line }) => after(() => {
        const tabId = mounted.tabIdForDoc(doc_id);
        if (tabId === null || line === null) return;
        requestAnimationFrame(() => { if (alive) moveToLine(mounted, tabId, line); });
      })),
      listen("window-action-error", message => { if (alive) setFailure(message); }),
    ];
    void (async () => {
      await Promise.all(listening);
      if (!alive) return;
      const snapshot = await ipc.windowBootstrap();
      if (!alive) return;
      receivePrefs(parsePreferences(snapshot.prefs));
      mounted.setLayout(snapshot.layout, snapshot.active_document);
      bootstrapping = false;
      for (const apply of queued.splice(0)) apply();
    })().catch(error => { if (alive) setFailure(errorText(error)); });
    return () => {
      alive = false;
      for (const pending of listening) void pending.then(unlisten => unlisten(), () => {});
      mounted.dispose();
      pool.current = null;
      setEditor(null);
    };
  }, [receivePrefs, syncPref]);

  // Preferences are applied to this window only; a comparison window never writes them back.
  useEffect(() => { pool.current?.setPreferences(prefs); }, [prefs]);

  // Coming back from the rendered page, CodeMirror has to measure a surface it could not see.
  useEffect(() => {
    if (rendered) return;
    const frame = requestAnimationFrame(() => pool.current?.view.requestMeasure());
    return () => cancelAnimationFrame(frame);
  }, [rendered]);

  // Space and Shift+Space page through a read-only document, exactly as the editor does.
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (event.key !== " " || event.ctrlKey || event.altKey || event.metaKey) return;
      const current = pool.current;
      if (!current || !host.current?.contains(event.target as Node)) return;
      if (page(current.view, event.shiftKey)) event.preventDefault();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);

  // Ctrl+wheel changes the type size for this window alone, so a side-by-side comparison can be
  // read at a comfortable size without touching the editor's preference.
  useEffect(() => {
    const wheel = (event: WheelEvent) => {
      if (!event.ctrlKey || !event.deltaY) return;
      event.preventDefault();
      const current = currentPrefs.current;
      const size = Math.max(12, Math.min(36, current.text_size + (event.deltaY > 0 ? -1 : 1)));
      if (size !== current.text_size) receivePrefs({ ...current, text_size: size });
    };
    window.addEventListener("wheel", wheel, { passive: false });
    return () => window.removeEventListener("wheel", wheel);
  }, [currentPrefs, receivePrefs]);

  const metaRevision = useSyncExternalStore(
    useCallback((receive: () => void) => (editor ? editor.subscribeMeta(receive) : () => {}), [editor]),
    useCallback(() => (editor ? editor.getMetaRevision() : 0), [editor]),
  );
  const active = editor?.active ?? null;
  const summary = active?.summary ?? null;
  const format = active ? editor!.getFormat(active.docId) : "txt";
  const markdown = format === "md";
  const body = useSyncExternalStore(
    useCallback((receive: () => void) => (editor ? editor.subscribeBody(receive) : () => {}), [editor]),
    useCallback(() => (editor && rendered ? editor.getBody() : null), [editor, rendered]),
  );
  const bodyText = body ? String(body) : "";
  const name = summary?.name ?? t("正在读取…", "Loading…");
  const docId: DocId | null = active?.docId ?? null;
  // `metaRevision` is read so the title follows a rename or a format change.
  void metaRevision;

  return (
    <AuxShell>
      <AuxTitlebar title={name} badge={<span className="readonly-badge">{t("只读对照", "Read-only")}</span>}
        close={() => void ipc.closeAuxWindow(desktop.label).catch(error => setFailure(errorText(error)))}>
        {markdown && (
          <button type="button" className="icon-button" aria-pressed={rendered}
            title={rendered ? t("查看源码", "Show source") : t("渲染阅读", "Read rendered")}
            aria-label={rendered ? t("查看源码", "Show source") : t("渲染阅读", "Read rendered")}
            onClick={() => setRendered(value => !value)}>{rendered ? <Code2 /> : <BookOpen />}</button>
        )}
      </AuxTitlebar>
      <div className={"aux-body reference" + (rendered && markdown ? " rendered" : "")}>
        <div className="writing" ref={host} hidden={rendered && markdown} />
        {rendered && markdown && (
          <Suspense fallback={null}>
            <MarkdownPreview className="md-reader" body={bodyText} docId={summary?.is_draft ? null : docId} />
          </Suspense>
        )}
        {failure && <p className="aux-error" role="alert">{failure}</p>}
      </div>
    </AuxShell>
  );
}
