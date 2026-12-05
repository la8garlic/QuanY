
import { ChevronDown, ChevronRight, ChevronUp, Eye, EyeOff, Layers, Pin, PinOff, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { t } from "./i18n";
import { ipc, LAYER_COLORS, layerColorClass, type DocumentSummary, type LayerColor, type WindowLayer, type WindowSession } from "./ipc";
import { stripExtension } from "./formats";

interface Props {
  layout: WindowSession;
  documents: ReadonlyMap<number, DocumentSummary>;
  /** Which side the reference deck docks to; the pinned panel takes the other one. */
  side: "right" | "left";
  pinned: boolean;
  togglePin(): void;
  close(): void;
  /** Focus a document in the main canvas (its layer becomes the main one). */
  openInCanvas(docId: number): void;
  /** Light the layer and focus its card in the reference deck. */
  openInDeck(layerId: string, docId: number): void;
  report(error: unknown): void;
}

function countDocs(layout: WindowSession, layerId: string) {
  return layout.tabs.filter(tab => tab.layer_id === layerId).length;
}

export function LayersPanel({ layout, documents, side, pinned, togglePin, close, openInCanvas, openInDeck, report }: Props) {
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [editing, setEditing] = useState<string | null>(null);
  const [draftName, setDraftName] = useState("");
  const [draftColor, setDraftColor] = useState<LayerColor>("vermilion");
  const [newName, setNewName] = useState("");
  const [newColor, setNewColor] = useState<LayerColor>("cobalt");
  const [busy, setBusy] = useState(false);
  const panel = useRef<HTMLDivElement>(null);

  // The panel shows the stack the way a layer tool does: the topmost layer first.
  const stack = useMemo(() => [...layout.layers].reverse(), [layout.layers]);

  useEffect(() => {
    if (pinned) return;
    const dismiss = (event: PointerEvent) => {
      const target = event.target as Node;
      if (panel.current?.contains(target) || (target as Element).closest?.(".layers-button")) return;
      close();
    };
    const escape = (event: KeyboardEvent) => { if (event.key === "Escape") close(); };
    window.addEventListener("pointerdown", dismiss);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("pointerdown", dismiss);
      window.removeEventListener("keydown", escape);
    };
  }, [close, pinned]);

  function run(action: () => Promise<unknown>) {
    setBusy(true);
    void action().catch(report).finally(() => setBusy(false));
  }

  function beginEdit(layer: WindowLayer) {
    setEditing(layer.id);
    setDraftName(layer.name);
    setDraftColor(layer.color);
  }

  function move(layerId: string, direction: -1 | 1) {
    const order = layout.layers.map(layer => layer.id);
    const at = order.indexOf(layerId);
    const to = at + direction;
    if (at < 0 || to < 0 || to >= order.length) return;
    order.splice(to, 0, order.splice(at, 1)[0]!);
    run(() => ipc.reorderLayers(order));
  }

  function create() {
    const name = newName.trim();
    if (!name || busy) return;
    run(async () => {
      await ipc.createLayer(name, newColor, null);
      setNewName("");
    });
  }

  return (
    <div ref={panel} className={"layers-panel " + (pinned ? "pinned" : side === "right" ? "dock-left" : "dock-right")}
      role="dialog" aria-label={t("图层", "Layers")}>
      <div className="layers-head">
        <Layers />
        <strong>{t("图层", "Layers")}</strong>
        <button type="button" className="layer-eye" title={pinned ? t("取消固定", "Unpin") : t("固定为侧条", "Pin as a side column")}
          aria-label={pinned ? t("取消固定", "Unpin") : t("固定为侧条", "Pin as a side column")} aria-pressed={pinned}
          onClick={togglePin}>{pinned ? <Pin /> : <PinOff />}</button>
        {!pinned && <button type="button" className="layer-eye" aria-label={t("关闭", "Close")} onClick={close}><X /></button>}
      </div>
      <div className="layers-list">
        {stack.length === 0 && <p className="layer-empty">
          {t("还没有图层。创建第一个图层后，正文会归入默认层，其余图层可叠加到对照区。",
            "No layers yet. Creating the first one files your documents under the default layer; the others overlay as a reference deck.")}
        </p>}
        {stack.map((layer, index) => {
          const tabs = layout.tabs.filter(tab => tab.layer_id === layer.id);
          const open = expanded[layer.id] === true;
          const isEditing = editing === layer.id;
          return (
            <div key={layer.id} className={"layer-" + layer.color}>
              <div className={"layer-row" + (layer.is_primary ? " is-primary" : "") + (layer.visible ? "" : " is-hidden")}>
                <button type="button" className="layer-expand" aria-expanded={open}
                  aria-label={t("展开图层内的文档", "Show the documents in this layer")}
                  onClick={() => setExpanded(value => ({ ...value, [layer.id]: !open }))}>
                  {open ? <ChevronDown /> : <ChevronRight />}
                </button>
                <button type="button" className="layer-eye" aria-pressed={layer.visible} disabled={busy}
                  title={layer.visible ? t("熄灭此层（从对照区收起）", "Hide this layer (fold it out of the deck)")
                    : t("点亮此层（叠加到对照区）", "Light this layer (overlay it in the deck)")}
                  aria-label={layer.visible ? t("隐藏图层", "Hide layer") : t("显示图层", "Show layer")}
                  onClick={() => run(() => ipc.updateLayer(layer.id, { visible: !layer.visible }))}>
                  {layer.visible ? <Eye /> : <EyeOff />}
                </button>
                <button type="button" className="layer-main" disabled={busy}
                  title={layer.is_primary ? t("当前主画布层", "Current main canvas layer") : t("设为主画布层", "Make this the main canvas")}
                  onClick={() => { if (!layer.is_primary) run(() => ipc.updateLayer(layer.id, { is_primary: true })); }}
                  onDoubleClick={() => beginEdit(layer)}
                  onContextMenu={event => { event.preventDefault(); beginEdit(layer); }}>
                  <i className="layer-swatch" />
                  <span className="layer-name">{layer.name}</span>
                  <span className="layer-count">{tabs.length}</span>
                </button>
                <button type="button" className="layer-move" disabled={busy || index === 0}
                  aria-label={t("上移一层", "Move up")} onClick={() => move(layer.id, 1)}><ChevronUp /></button>
                <button type="button" className="layer-move" disabled={busy || index === stack.length - 1}
                  aria-label={t("下移一层", "Move down")} onClick={() => move(layer.id, -1)}><ChevronDown /></button>
              </div>
              {isEditing && (
                <div className="layer-edit">
                  <input value={draftName} aria-label={t("图层名称", "Layer name")} autoFocus
                    onChange={event => setDraftName(event.target.value)}
                    onKeyDown={event => {
                      if (event.key === "Escape") setEditing(null);
                      if (event.key !== "Enter") return;
                      event.preventDefault();
                      const name = draftName.trim();
                      if (!name) return;
                      run(async () => { await ipc.updateLayer(layer.id, { name, color: draftColor }); setEditing(null); });
                    }} />
                  <div className="layer-colors" role="group" aria-label={t("图层颜色", "Layer colour")}>
                    {LAYER_COLORS.map(color => (
                      <button type="button" key={color} className={"layer-" + color} aria-pressed={draftColor === color}
                        aria-label={color} onClick={() => setDraftColor(color)} />
                    ))}
                  </div>
                  <div className="layer-actions">
                    <button type="button" disabled={busy} onClick={() => {
                      const name = draftName.trim();
                      if (!name) return;
                      run(async () => { await ipc.updateLayer(layer.id, { name, color: draftColor }); setEditing(null); });
                    }}>{t("保存", "Save")}</button>
                    <button type="button" disabled={busy} onClick={() => run(async () => {
                      await ipc.focusOnlyLayer(layer.id); setEditing(null);
                    })}>{t("仅显示此层", "Show this layer only")}</button>
                    <button type="button" className="danger" disabled={busy} onClick={() => run(async () => {
                      await ipc.deleteLayer(layer.id); setEditing(null);
                    })}>{layout.layers.length === 1 ? t("取消分层", "Remove layering") : t("删除图层", "Delete layer")}</button>
                    <button type="button" onClick={() => setEditing(null)}>{t("取消", "Cancel")}</button>
                  </div>
                </div>
              )}
              {open && (
                <div className="layer-tabs">
                  {tabs.length === 0 && <span className="layer-empty">{t("此层暂无文档", "No documents in this layer")}</span>}
                  {tabs.map(tab => {
                    const doc = documents.get(tab.doc_id);
                    const name = doc?.name ?? (doc?.is_draft ? t("未命名草稿", "Untitled draft") : t("正在读取…", "Loading…"));
                    return (
                      <button type="button" className="layer-tab" key={tab.doc_id}
                        title={layer.is_primary ? t("在主画布打开", "Open on the main canvas") : t("在对照区聚焦", "Focus in the reference deck")}
                        onClick={() => layer.is_primary ? openInCanvas(tab.doc_id) : openInDeck(layer.id, tab.doc_id)}>
                        <span>{doc?.is_draft ? name : stripExtension(name)}</span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          );
        })}
      </div>
      <div className={"layer-create layer-" + newColor}>
        <input value={newName} aria-label={t("新图层名称", "New layer name")} placeholder={t("+ 新建图层", "+ New layer")}
          onChange={event => setNewName(event.target.value)}
          onKeyDown={event => { if (event.key === "Enter") { event.preventDefault(); create(); } }} />
        <div className="layer-colors" role="group" aria-label={t("新图层颜色", "New layer colour")}>
          {LAYER_COLORS.map(color => (
            <button type="button" key={color} className={"layer-" + color} aria-pressed={newColor === color}
              aria-label={color} onClick={() => setNewColor(color)} />
          ))}
        </div>
        <button type="button" disabled={busy || !newName.trim()} onClick={create}>{t("创建", "Create")}</button>
      </div>
    </div>
  );
}
