
import { Pencil, Plus, Trash2 } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { t } from "./i18n";
import { ipc, layerColorClass, listen, type MarginKind, type MarginNote, type WindowLayer } from "./ipc";
import type { TabPool } from "./tabs";

interface Props {
  notes: MarginNote[];
  side: "right" | "left";
  layers: WindowLayer[];
  /** Lines currently visible in the main canvas, used for the "active" nudge. */
  viewport: { from: number; to: number } | null;
  /** Keys of the cards currently expanded in the reference deck. */
  openKeys: ReadonlySet<string>;
  jump(note: MarginNote): void;
  compare(note: MarginNote): void;
  edit(note: MarginNote): void;
  remove(note: MarginNote): void;
  create(kind: MarginKind): void;
}

/** A margin tab key shared with the reference deck. */
export function noteKey(note: MarginNote) {
  return "note:" + note.id;
}

function detail(note: MarginNote) {
  if (note.kind === "sticky") return t("便签", "Sticky");
  if (note.kind === "pin") return note.target_doc_name ?? t("引用", "Pin");
  return t("第 " + note.line_number + " 行", "Line " + note.line_number);
}

export function MarginTabs({ notes, side, layers, viewport, openKeys, jump, compare, edit, remove, create }: Props) {
  const [hovered, setHovered] = useState<number | null>(null);
  const [adding, setAdding] = useState(false);
  const [anchor, setAnchor] = useState<{ id: number; top: number; edge: number } | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const edges = useRef(new Map<number, HTMLButtonElement>());

  useEffect(() => () => window.clearTimeout(timer.current), []);

  // A layer that is switched off takes its bound tabs with it.
  const visible = useMemo(() => {
    const lit = new Set(layers.filter(layer => layer.visible).map(layer => layer.id));
    return notes.filter(note => !note.layer_id || lit.has(note.layer_id));
  }, [layers, notes]);

  // The card floats over the canvas so a long strip can still scroll without clipping it.
  useLayoutEffect(() => {
    const node = hovered === null ? null : edges.current.get(hovered) ?? null;
    if (!node) { setAnchor(null); return; }
    const rect = node.getBoundingClientRect();
    setAnchor({ id: hovered!, top: rect.top + rect.height / 2, edge: side === "right" ? rect.left : rect.right });
  }, [hovered, side, visible.length]);

  function enter(id: number) {
    window.clearTimeout(timer.current);
    // A short debounce keeps a passing pointer from flashing every tab open.
    timer.current = window.setTimeout(() => setHovered(id), 80);
  }

  function leave() {
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setHovered(null), 80);
  }

  const dock = side === "right" ? "dock-right" : "dock-left";

  return (
    <div className={"margin-tabs " + dock} role="group" aria-label={t("纸边书签", "Margin tabs")}>
      {visible.map(note => {
        const key = noteKey(note);
        const open = hovered === note.id || openKeys.has(key);
        const inView = note.kind === "anchor" && viewport !== null
          && note.line_number >= viewport.from && note.line_number <= viewport.to;
        const placed = anchor && anchor.id === note.id ? anchor : null;
        return (
          <div className={"margin-tab " + layerColorClass(note.color) + (inView ? " active" : "") + (open ? " open" : "")}
            key={note.id} onPointerEnter={() => enter(note.id)} onPointerLeave={leave}>
            <button type="button" className="margin-edge" aria-label={note.title} aria-expanded={open}
              ref={node => { if (node) edges.current.set(note.id, node); else edges.current.delete(note.id); }}
              onFocus={() => setHovered(note.id)} onBlur={leave}
              onClick={() => setHovered(open ? null : note.id)} />
            {open && placed && (
              <div className="margin-card" role="group" aria-label={note.title}
                style={side === "right"
                  ? { top: placed.top + "px", right: (window.innerWidth - placed.edge + 6) + "px" }
                  : { top: placed.top + "px", left: (placed.edge + 6) + "px" }}>
                <div className="margin-card-head">
                  <i className="margin-swatch" />
                  <strong title={note.title}>{note.title}</strong>
                  <small>{detail(note)}</small>
                  <button type="button" aria-label={t("删除纸边签", "Delete this margin tab")} title={t("删除", "Delete")}
                    onClick={() => remove(note)}><Trash2 /></button>
                </div>
                <p>{note.kind === "sticky" ? note.note_body || t("（空白便签）", "(Empty note)") : note.excerpt || t("（无上下文）", "(No context)")}</p>
                <div className="margin-card-actions">
                  {note.kind === "sticky" ? (
                    <button type="button" onClick={() => edit(note)}><Pencil />{t("编辑", "Edit")}</button>
                  ) : (
                    <button type="button" onClick={() => jump(note)}>{t("跳转", "Jump")}</button>
                  )}
                  <button type="button" className="accent" onClick={() => compare(note)}>{t("对照", "Compare")}</button>
                </div>
              </div>
            )}
          </div>
        );
      })}
      {adding && (
        <div className="margin-add-menu">
          <button type="button" onClick={() => { setAdding(false); create("anchor"); }}>{t("在当前行插书签", "Bookmark the current line")}</button>
          <button type="button" onClick={() => { setAdding(false); create("sticky"); }}>{t("新建旁白便签", "New narration note")}</button>
          <button type="button" onClick={() => setAdding(false)}>{t("取消", "Cancel")}</button>
        </div>
      )}
      {!adding && (
        <button type="button" className="margin-add" aria-label={t("添加纸边签", "Add a margin tab")}
          title={t("添加纸边签", "Add a margin tab")} onClick={() => setAdding(true)}><Plus /></button>
      )}
    </div>
  );
}

/**
 * Margin tabs for one document, kept in step with the editor: an anchor's offset is mapped
 * through every local change, and the new positions are written back once typing stops.
 */
export function useMarginNotes(editor: TabPool | null, docId: number | null, report: (error: unknown) => void) {
  const [notes, setNotes] = useState<MarginNote[]>([]);
  const pending = useRef(new Map<number, { line_number: number; char_offset: number }>());
  const timer = useRef<number | undefined>(undefined);

  const reload = useCallback((id: number) => {
    void ipc.listMarginNotes(id).then(setNotes).catch(report);
  }, [report]);

  useEffect(() => {
    setNotes([]);
    pending.current.clear();
    window.clearTimeout(timer.current);
    if (docId === null) return;
    reload(docId);
    const watches = [
      listen("margin-changed", payload => { if (payload.doc_id === docId) reload(docId); }),
      listen("document-deleted", id => { if (id === docId) setNotes([]); }),
    ];
    return () => {
      window.clearTimeout(timer.current);
      for (const watch of watches) void watch.then(unlisten => unlisten(), () => {});
    };
  }, [docId, reload]);

  // Follow the text: map every anchor through the change, then persist once typing stops.
  useEffect(() => {
    if (!editor || docId === null) return;
    return editor.subscribeChanges((changed, changes, state) => {
      if (changed !== docId) return;
      const length = state.doc.length;
      setNotes(current => {
        let moved = false;
        const next = current.map(note => {
          if (note.kind !== "anchor") return note;
          const offset = Math.min(Math.max(changes.mapPos(Math.min(note.char_offset, length)), 0), length);
          const line = state.doc.lineAt(offset).number;
          if (offset === note.char_offset && line === note.line_number) return note;
          moved = true;
          pending.current.set(note.id, { line_number: line, char_offset: offset });
          return { ...note, char_offset: offset, line_number: line };
        });
        return moved ? next : current;
      });
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => {
        const doc = state.doc;
        const updates = [...pending.current.entries()].map(([id, place]) => {
          const line = doc.lineAt(Math.min(place.char_offset, doc.length));
          return {
            id,
            line_number: line.number,
            char_offset: place.char_offset,
            excerpt: doc.sliceString(line.from, Math.min(line.to, line.from + 160)),
          };
        });
        pending.current.clear();
        if (updates.length) void ipc.syncMarginAnchors(docId, updates).catch(report);
      }, 800);
    });
  }, [docId, editor, report]);

  return { notes, setNotes, reload: () => { if (docId !== null) reload(docId); } };
}
