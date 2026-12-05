
import { EditorState, RangeSet, StateEffect, StateField } from "@codemirror/state";
import type { DecorationSet } from "@codemirror/view";
import { Decoration, EditorView } from "@codemirror/view";
import { BookOpen, ChevronDown, ChevronRight, ExternalLink, EyeOff, PencilLine, X } from "lucide-react";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { stripExtension } from "./formats";
import { t } from "./i18n";
import { ipc, layerColorClass, listen, type DocumentSummary, type MarginNote, type WindowSession } from "./ipc";

// The Markdown reader pulls in marked and DOMPurify, so a deck card only fetches it on demand.
const MarkdownReader = lazy(() => import("./markdown").then(module => ({ default: module.MarkdownReader })));

/** A margin tab the user sent to the deck without lighting a whole layer. */
export interface DeckCard {
  key: string;
  note: MarginNote;
}

interface Props {
  layout: WindowSession;
  documents: ReadonlyMap<number, DocumentSummary>;
  side: "right" | "left";
  width: number;
  /** Cards from margin tabs, shown in their own group above the layer groups. */
  cards: DeckCard[];
  focusedCard: string | null;
  focusCard(key: string | null): void;
  resize(width: number): void;
  /** Fold a whole layer group away (its eye goes dark). */
  hideLayer(layerId: string): void;
  removeCard(key: string): void;
  /** Open the document on the main canvas, optionally at a line. */
  openInCanvas(docId: number, line: number | null): void;
  tearOff(docId: number): void;
  report(error: unknown): void;
}

const setTarget = StateEffect.define<number | null>();
const targetLine = Decoration.line({ class: "deck-target deck-flash" });
const targetField = StateField.define<DecorationSet>({
  create: () => RangeSet.empty,
  update(value, transaction) {
    let next = value.map(transaction.changes);
    for (const effect of transaction.effects) {
      if (!effect.is(setTarget)) continue;
      const at = effect.value;
      next = at === null || at < 1 ? RangeSet.empty
        : Decoration.set([targetLine.range(transaction.state.doc.line(Math.min(at, transaction.state.doc.lines)).from)]);
    }
    return next;
  },
  provide: field => EditorView.decorations.from(field),
});

function title(doc: DocumentSummary | undefined) {
  const name = doc?.name ?? (doc?.is_draft ? t("未命名草稿", "Untitled draft") : t("正在读取…", "Loading…"));
  return doc?.is_draft ? name : stripExtension(name);
}

/** Read-only reference card: scrolls, follows the backend document, never writes to it. */
function DocumentCard({ docId, line, summary, report }: {
  docId: number; line: number | null; summary: DocumentSummary | undefined; report(error: unknown): void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const scroll = useRef(0);
  const [body, setBody] = useState("");
  const [preview, setPreview] = useState(false);

  const load = useCallback(() => {
    void ipc.readReference(docId).then(data => {
      const text = data.body;
      setBody(text);
      const current = view.current;
      if (!current || current.state.doc.toString() === text) return;
      current.dispatch({ changes: { from: 0, to: current.state.doc.length, insert: text } });
    }).catch(report);
  }, [docId, report]);

  useEffect(() => {
    const node = host.current;
    if (!node) return;
    const instance = new EditorView({
      parent: node,
      state: EditorState.create({
        doc: "",
        extensions: [EditorState.readOnly.of(true), EditorView.editable.of(false), EditorView.lineWrapping, targetField],
      }),
    });
    instance.scrollDOM.addEventListener("scroll", () => { scroll.current = instance.scrollDOM.scrollTop; }, { passive: true });
    view.current = instance;
    load();
    return () => { view.current = null; instance.destroy(); };
  }, [load]);

  // The backend document is the single source of truth, so any patch or reload simply re-reads it.
  useEffect(() => {
    let timer: number | undefined;
    const again = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(load, 180);
    };
    const watches = [
      listen("doc-patched", patch => { if (patch.doc_id === docId) again(); }),
      listen("doc-reloaded", patch => { if (patch.doc_id === docId) again(); }),
      listen("doc-meta-changed", doc => { if (doc.id === docId) again(); }),
    ];
    return () => {
      window.clearTimeout(timer);
      for (const watch of watches) void watch.then(unlisten => unlisten(), () => {});
    };
  }, [docId, load]);

  // Reveal the bookmarked line once the text is there; re-adding the decoration restarts the flash.
  useEffect(() => {
    const instance = view.current;
    if (!instance || line === null || preview || !instance.state.doc.length) return;
    const at = instance.state.doc.line(Math.min(Math.max(line, 1), instance.state.doc.lines)).from;
    instance.dispatch({ effects: setTarget.of(null) });
    instance.dispatch({ effects: setTarget.of(line) });
    instance.scrollDOM.scrollTo({ top: Math.max(0, instance.lineBlockAt(at).top - instance.scrollDOM.clientHeight * 0.3), behavior: "smooth" });
  }, [line, body, preview]);

  useEffect(() => {
    const instance = view.current;
    if (instance && !preview) instance.scrollDOM.scrollTop = scroll.current;
  }, [preview]);

  const isMarkdown = summary?.path ? /\.md$/i.test(summary.path) : false;

  return (
    <>
      <div className="deck-doc" ref={host} hidden={preview} />
      {preview && (
        <Suspense fallback={null}>
          <div className="deck-doc"><MarkdownReader body={body} docId={summary?.is_draft ? null : docId} exit={() => setPreview(false)} /></div>
        </Suspense>
      )}
      {isMarkdown && (
        <button type="button" className="deck-preview-toggle"
          title={preview ? t("返回源码", "Back to source") : t("纯净 Markdown 预览", "Clean Markdown preview")}
          aria-label={preview ? t("返回源码", "Back to source") : t("纯净 Markdown 预览", "Clean Markdown preview")}
          aria-pressed={preview} onClick={() => setPreview(value => !value)}>
          {preview ? <PencilLine /> : <BookOpen />}
        </button>
      )}
    </>
  );
}

function StickyCard({ note, report }: { note: MarginNote; report(error: unknown): void }) {
  const [value, setValue] = useState(note.note_body);
  const timer = useRef<number | undefined>(undefined);
  const latest = useRef(note.note_body);
  useEffect(() => {
    if (note.note_body === latest.current) return;
    latest.current = note.note_body;
    setValue(note.note_body);
  }, [note.note_body]);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  return (
    <textarea className={"deck-sticky " + layerColorClass(note.color)} value={value} spellCheck={false}
      aria-label={t("旁白便签正文", "Narration note body")} placeholder={t("写下旁白…", "Write the narration…")}
      onChange={event => {
        const next = event.target.value;
        setValue(next);
        latest.current = next;
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => { void ipc.updateMarginNote(note.id, { note_body: next }).catch(report); }, 800);
      }} />
  );
}

export function ReferenceDeck({ layout, documents, side, width, cards, focusedCard, focusCard, resize, hideLayer, removeCard, openInCanvas, tearOff, report }: Props) {
  /** Only cards the user explicitly opened on top of the active one are remembered here. */
  const [extra, setExtra] = useState<Record<string, boolean>>({});
  const [folded, setFolded] = useState<Record<string, boolean>>({});
  const [narrow, setNarrow] = useState(() => window.innerWidth < 680);
  const dragging = useRef<{ start: number; width: number } | null>(null);
  const deck = useRef<HTMLElement>(null);

  useEffect(() => {
    const measure = () => setNarrow(window.innerWidth < 680);
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  }, []);

  useEffect(() => {
    const move = (event: PointerEvent) => {
      const drag = dragging.current;
      if (!drag) return;
      const span = deck.current?.parentElement?.clientWidth ?? window.innerWidth;
      const delta = (event.clientX - drag.start) * (side === "right" ? -1 : 1);
      resize(Math.round(Math.min(Math.max(drag.width + delta, 260), Math.max(260, span * 0.52))));
    };
    const end = () => { dragging.current = null; };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", end);
    window.addEventListener("pointercancel", end);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", end);
      window.removeEventListener("pointercancel", end);
    };
  }, [resize, side]);

  const groups = useMemo(() => layout.layers
    .filter(layer => layer.visible && !layer.is_primary)
    .map(layer => ({ layer, tabs: layout.tabs.filter(tab => tab.layer_id === layer.id) })), [layout]);

  // A strip letter only has to be distinct inside its own group.
  const hints = useMemo(() => groups.map(group => {
    const used = new Set<string>();
    return group.tabs.map(tab => {
      const letter = (title(documents.get(tab.doc_id)).normalize("NFKC").replace(/[^\p{L}\p{N}]/gu, "")[0] ?? "").toUpperCase();
      if (!letter || used.has(letter)) return "";
      used.add(letter);
      return letter;
    });
  }), [documents, groups]);

  function toggle(key: string, open: boolean) {
    setFolded(value => ({ ...value, [key]: !open }));
    setExtra(value => ({ ...value, [key]: open }));
  }

  function head(key: string, open: boolean, heading: string, detail: string, actions: ReactNode) {
    return (
      <div className="deck-card-head">
        <button type="button" aria-expanded={open}
          aria-label={open ? t("折叠对照卡", "Collapse the card") : t("展开对照卡", "Expand the card")}
          onClick={() => toggle(key, !open)}>
          {open ? <ChevronDown /> : <ChevronRight />}
        </button>
        <strong title={heading}>{heading}</strong>
        <small>{detail}</small>
        {actions}
      </div>
    );
  }

  return (
    <aside ref={deck} className={"reference-deck " + (side === "right" ? "dock-right" : "dock-left") + (narrow ? " floating" : "")}
      style={{ width: (narrow ? Math.min(width, 340) : width) + "px" }}
      aria-label={t("分层对照区", "Layer reference deck")}>
      {cards.length > 0 && (
        <div className="deck-group">
          <div className="deck-group-head"><strong className="layer-name">{t("对照便签", "Pinned references")}</strong></div>
          {cards.map(({ key, note }) => {
            const docId = note.kind === "pin" ? note.target_doc_id : note.doc_id;
            const doc = docId === null ? undefined : documents.get(docId);
            const open = folded[key] !== true;
            const detail = note.kind === "sticky" ? t("便签", "Sticky")
              : note.kind === "pin" ? (doc ? title(doc) : t("引用", "Pin"))
                : t("第 " + note.line_number + " 行", "Line " + note.line_number);
            return (
              <div className={"deck-card " + layerColorClass(note.color) + (open ? "" : " collapsed")} key={key}
                onPointerDown={() => focusCard(key)}>
                {head(key, open, note.title, detail, <>
                  {note.kind !== "sticky" && docId !== null && (
                    <button type="button" title={t("在主画布打开并定位", "Open on the main canvas and jump there")}
                      aria-label={t("跳入主画布", "Jump to the main canvas")}
                      onClick={() => openInCanvas(docId, note.kind === "anchor" ? note.line_number : null)}><ExternalLink /></button>
                  )}
                  {note.kind === "pin" && docId !== null && (
                    <button type="button" title={t("撕下独立成窗", "Tear off into its own window")}
                      aria-label={t("撕下独立成窗", "Tear off into its own window")}
                      onClick={() => tearOff(docId)}><PencilLine /></button>
                  )}
                  <button type="button" title={t("移出对照区", "Remove from the deck")} aria-label={t("移出对照区", "Remove from the deck")}
                    onClick={() => removeCard(key)}><X /></button>
                </>)}
                {open && (
                  <div className="deck-card-body">
                    {note.kind === "sticky"
                      ? <StickyCard note={note} report={report} />
                      : docId === null ? null
                        : <DocumentCard docId={docId} line={note.kind === "anchor" ? note.line_number : null} summary={doc} report={report} />}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
      {groups.map((group, index) => {
        const layerId = group.layer.id;
        const focused = layout.tabs.find(tab => tab.layer_id === layerId && "tab:" + tab.doc_id === focusedCard)?.doc_id;
        const activeTab = focused ?? group.tabs[0]?.doc_id ?? null;
        return (
          <div className={"deck-group " + layerColorClass(group.layer.color)} key={layerId}>
            <div className="deck-group-head">
              <i className="layer-swatch" />
              <strong className="layer-name">{group.layer.name}</strong>
              <button type="button" className="layer-eye" aria-pressed={true}
                title={t("熄灭此层，整组对照收起", "Hide this layer and fold the whole group away")}
                aria-label={t("隐藏图层", "Hide layer")} onClick={() => hideLayer(layerId)}><EyeOff /></button>
            </div>
            <div className="deck-strip" role="group" aria-label={group.layer.name} tabIndex={0}
              onKeyDown={event => {
                if (event.ctrlKey || event.altKey || event.metaKey || !event.key) return;
                const at = hints[index]?.indexOf(event.key.toUpperCase()) ?? -1;
                const tab = at < 0 ? undefined : group.tabs[at];
                if (!tab) return;
                event.preventDefault();
                focusCard("tab:" + tab.doc_id);
              }}>
              {group.tabs.map((tab, at) => {
                const doc = documents.get(tab.doc_id);
                return (
                  <button type="button" key={tab.doc_id} aria-pressed={tab.doc_id === activeTab}
                    title={title(doc)} onClick={() => focusCard("tab:" + tab.doc_id)}>
                    {hints[index]?.[at] && <kbd>{hints[index]![at]}</kbd>}
                    <span>{title(doc)}</span>
                  </button>
                );
              })}
              {group.tabs.length === 0 && <span className="deck-empty">{t("此层暂无文档", "No documents in this layer")}</span>}
            </div>
            {group.tabs.map(tab => {
              const key = "tab:" + tab.doc_id;
              const isActive = tab.doc_id === activeTab;
              // The active card is always open; any other card opens only when asked for.
              const open = folded[key] !== undefined ? folded[key]! : isActive || extra[key] === true;
              if (!isActive && !open) return null;
              const doc = documents.get(tab.doc_id);
              return (
                <div className={"deck-card" + (open ? "" : " collapsed")} key={key} onPointerDown={() => focusCard(key)}>
                  {head(key, open, title(doc), t("只读对照", "Read-only reference"), <>
                    <button type="button" title={t("在主画布打开", "Open on the main canvas")}
                      aria-label={t("跳入主画布", "Jump to the main canvas")}
                      onClick={() => openInCanvas(tab.doc_id, null)}><ExternalLink /></button>
                    <button type="button" title={t("撕下独立成窗", "Tear off into its own window")}
                      aria-label={t("撕下独立成窗", "Tear off into its own window")}
                      onClick={() => tearOff(tab.doc_id)}><PencilLine /></button>
                  </>)}
                  {open && (
                    <div className="deck-card-body">
                      <DocumentCard docId={tab.doc_id} line={null} summary={doc} report={report} />
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        );
      })}
      {!narrow && (
        <div className="deck-resizer" role="separator" aria-orientation="vertical"
          aria-label={t("拖动调整对照区宽度", "Drag to resize the reference deck")}
          onPointerDown={event => {
            event.preventDefault();
            dragging.current = { start: event.clientX, width };
          }} />
      )}
    </aside>
  );
}
