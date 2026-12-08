/**
 * The paper-edge ruler and its floating table of contents.
 *
 * A 40px sensing band sits on the right edge of the workspace. It is invisible until the pointer
 * rests on it for 120ms, which unfolds a frosted card with every heading; leaving for 140ms folds
 * it again, and moving from the ticks into the card cancels that fold. While the outline has its
 * own standalone window the whole band steps aside, because that window already shows what the
 * card would.
 */
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import type { OutlineItem } from "../formats";
import { t } from "../i18n";
import { plainOutlineTitle } from "./outline-markdown";
import { OutlineTitle } from "./outline-title";
import type { OutlineState } from "./use-outline";

/** More ticks than this cannot be told apart, so a long document is sampled. */
const MAX_TICKS = 36;
/** Past this many headings the card virtualises instead of rendering every row. */
const VIRTUAL_AFTER = 120;

export interface MarginOutlineProps {
  outline: OutlineState;
  /** The standalone outline window owns the outline now. */
  suppressed: boolean;
  /** Step below the find bar, which lives in the same corner. */
  avoidTop: boolean;
  /** Step above the review pill and the save bar. */
  avoidBottom: boolean;
  jump(item: OutlineItem): void;
  /** Open the standalone outline window. */
  openOutline(): void;
}

interface Tick { item: OutlineItem; index: number }

export function MarginOutline({ outline, suppressed, avoidTop, avoidBottom, jump, openOutline }: MarginOutlineProps) {
  const { items, currentIndex } = outline;
  const [open, setOpen] = useState(false);
  const [anchorY, setAnchorY] = useState<number | null>(null);
  const [cardTop, setCardTop] = useState<number | null>(null);
  const openTimer = useRef<number | undefined>(undefined);
  const closeTimer = useRef<number | undefined>(undefined);
  const zone = useRef<HTMLDivElement>(null);
  const card = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const positioned = useRef(false);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewport, setViewport] = useState(0);

  const ticks = useMemo<Tick[]>(() => {
    if (items.length <= MAX_TICKS) return items.map((item, index) => ({ item, index }));
    const step = (items.length - 1) / (MAX_TICKS - 1);
    const picked = new Map<number, OutlineItem>();
    for (let n = 0; n < MAX_TICKS; n++) {
      const index = Math.round(n * step);
      picked.set(index, items[index]!);
    }
    // The chapter being read must never be one of the ones that was sampled away.
    if (currentIndex >= 0) picked.set(currentIndex, items[currentIndex]!);
    return [...picked].sort(([a], [b]) => a - b).map(([index, item]) => ({ item, index }));
  }, [items, currentIndex]);

  useEffect(() => () => {
    clearTimeout(openTimer.current);
    clearTimeout(closeTimer.current);
  }, []);

  // The standalone panel took over, or the document lost its headings: fold immediately.
  useEffect(() => { if (suppressed || !items.length) setOpen(false); }, [suppressed, items.length]);

  // The root font size carries `--ui-scale`, so a row measured once at mount is wrong after the
  // user changes the interface size. Re-measure every time the card unfolds.
  const rowHeight = useMemo(
    () => Math.round(parseFloat(getComputedStyle(document.documentElement).fontSize) * 2),
    [open],
  );

  // Land on the chapter being read the first time the card unfolds, never on a stale offset.
  useEffect(() => {
    // Folding the card arms the next unfold, so every hover lands on the chapter being read.
    if (!open) { positioned.current = false; return; }
    if (positioned.current || !items.length) return;
    const element = list.current;
    if (!element) return;
    positioned.current = true;
    const row = element.querySelector<HTMLElement>(".toc-item.current");
    const top = row ? row.offsetTop : Math.max(0, currentIndex) * rowHeight;
    element.scrollTop = Math.max(0, top - element.clientHeight * 0.35);
  }, [open, items.length, currentIndex, rowHeight]);

  useEffect(() => {
    const element = list.current;
    if (!open || !element || items.length <= VIRTUAL_AFTER) return;
    const sync = () => { setScrollTop(element.scrollTop); setViewport(element.clientHeight); };
    sync();
    element.addEventListener("scroll", sync, { passive: true });
    const observer = new ResizeObserver(sync);
    observer.observe(element);
    return () => {
      element.removeEventListener("scroll", sync);
      observer.disconnect();
    };
  }, [open, items.length]);

  // Align the floating card horizontally with the hovered tick so the pointer never has to travel
  // across half the window to reach it, clamping cleanly inside the sensing band.
  useLayoutEffect(() => {
    if (!open || anchorY === null) return;
    const z = zone.current, c = card.current;
    if (!z || !c) return;
    const zoneHeight = z.clientHeight;
    const cardHeight = c.offsetHeight;
    const desired = anchorY - Math.min(cardHeight * 0.35, 56);
    setCardTop(Math.max(4, Math.min(desired, Math.max(4, zoneHeight - cardHeight - 4))));
  }, [open, anchorY, items.length]);

  if (!items.length) return null;

  const trackAnchor = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (open) return;
    const z = zone.current;
    if (!z) return;
    setAnchorY(event.clientY - z.getBoundingClientRect().top);
  };
  const enter = (event: ReactPointerEvent<HTMLDivElement>) => {
    trackAnchor(event);
    clearTimeout(closeTimer.current);
    clearTimeout(openTimer.current);
    openTimer.current = window.setTimeout(() => setOpen(true), 120);
  };
  const leave = () => {
    clearTimeout(openTimer.current);
    clearTimeout(closeTimer.current);
    closeTimer.current = window.setTimeout(() => setOpen(false), 220);
  };
  const cancelClose = () => clearTimeout(closeTimer.current);

  const virtual = items.length > VIRTUAL_AFTER;
  const start = virtual ? Math.max(0, Math.floor(scrollTop / rowHeight) - 15) : 0;
  const end = virtual ? Math.min(items.length, Math.ceil((scrollTop + viewport) / rowHeight) + 15) : items.length;
  const row = (item: OutlineItem, index: number) => (
    <button type="button" key={item.pos} title={plainOutlineTitle(item.title)}
      className={"toc-item level-" + item.level + (index === currentIndex ? " current" : "")}
      aria-current={index === currentIndex ? "true" : undefined}
      onClick={() => { setOpen(false); jump(item); }}><OutlineTitle text={item.title} /></button>
  );

  return (
    <div ref={zone} className={"tick-rail-zone" + (open ? " open" : "") + (suppressed ? " suppressed" : "")
      + (avoidTop ? " avoid-top" : "") + (avoidBottom ? " avoid-bottom" : "")}
      data-chrome aria-hidden={suppressed}
      onPointerEnter={enter} onPointerMove={trackAnchor} onPointerLeave={leave}>
      <div className="tick-stack">
        {ticks.map(tick => (
          <button type="button" key={tick.item.pos} className={"tick-line" + (tick.index === currentIndex ? " active" : "")}
            style={{ top: `calc(${Math.min(1, Math.max(0, tick.item.ratio)) * 100}% - 1px)` }}
            title={plainOutlineTitle(tick.item.title)}
            aria-label={t("跳到", "Jump to") + " " + plainOutlineTitle(tick.item.title)}
            onClick={() => jump(tick.item)} />
        ))}
      </div>
      <div ref={card} className="floating-toc" style={cardTop !== null ? { top: cardTop + "px" } : undefined} onPointerEnter={cancelClose}>
        <div className="card-head">
          <span>{t("章节目录", "Outline")} · {items.length} {t("节", "sections")}</span>
          <button type="button" className="outline-pop-btn" title={t("在独立窗口中打开大纲", "Open outline in a standalone window")}
            onClick={() => { setOpen(false); openOutline(); }}>{t("独立大纲窗口", "Outline window")}</button>
        </div>
        <div className="toc-list" ref={list}>
          {virtual
            ? <div style={{ position: "relative", height: items.length * rowHeight }}>
              {items.slice(start, end).map((item, offset) => (
                <div key={item.pos} style={{ position: "absolute", top: (start + offset) * rowHeight, left: 0, right: 0, height: rowHeight }}>
                  {row(item, start + offset)}
                </div>
              ))}
            </div>
            : items.map(row)}
        </div>
      </div>
    </div>
  );
}
