import { useLayoutEffect, useRef, useState, type PointerEvent } from "react";
import { t } from "./i18n";

const storageKey = "sidebar-width";
const minimum = 145;

function rememberedWidth() {
  const value = Number(localStorage.getItem(storageKey));
  return Number.isFinite(value) && value >= minimum ? value : null;
}

export function SidebarDivider() {
  const [preferred, setPreferred] = useState(rememberedWidth);
  const [viewport, setViewport] = useState(() => window.innerWidth);
  const drag = useRef<{ id: number; x: number; width: number; previous: number | null } | null>(null);
  const maximum = Math.max(minimum, Math.min(520, viewport - 360));
  const clamp = (value: number) => Math.round(Math.max(minimum, Math.min(maximum, value)));
  const automatic = viewport <= 680 ? minimum : Math.max(190, Math.min(265, viewport * 0.22));
  const width = clamp(preferred ?? automatic);

  useLayoutEffect(() => {
    const resize = () => setViewport(window.innerWidth);
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);
  useLayoutEffect(() => {
    document.body.style.setProperty("--sidebar-width", width + "px");
    return () => { document.body.style.removeProperty("--sidebar-width"); };
  }, [width]);

  function remember(value: number | null) {
    setPreferred(value);
    if (value === null) localStorage.removeItem(storageKey);
    else localStorage.setItem(storageKey, String(value));
  }
  function moved(event: PointerEvent<HTMLDivElement>) {
    const start = drag.current;
    if (start?.id === event.pointerId) return clamp(start.width + event.clientX - start.x);
  }
  function cancel(event: PointerEvent<HTMLDivElement>) {
    const start = drag.current;
    if (start?.id !== event.pointerId) return;
    drag.current = null;
    setPreferred(start.previous);
  }

  return <div className="sidebar-divider" role="separator" tabIndex={0} aria-orientation="vertical"
    aria-label={t("侧边栏宽度")} aria-controls="library-sidebar"
    aria-valuemin={minimum} aria-valuemax={maximum} aria-valuenow={width}
    title={t("拖动调整侧边栏，双击恢复默认宽度")}
    onPointerDown={event => {
      if (!event.isPrimary || event.button !== 0) return;
      // 保留编辑器焦点和选区，指针移出分隔条后也能完成拖动。
      event.preventDefault();
      event.currentTarget.setPointerCapture(event.pointerId);
      drag.current = {id: event.pointerId, x: event.clientX, width, previous: preferred};
    }}
    onPointerMove={event => {
      const value = moved(event);
      if (value !== undefined) setPreferred(value);
    }}
    onPointerUp={event => {
      const value = moved(event);
      if (value === undefined) return;
      const start = drag.current!;
      drag.current = null;
      remember(value === start.width ? start.previous : value);
      event.currentTarget.releasePointerCapture(event.pointerId);
    }}
    onLostPointerCapture={cancel} onPointerCancel={cancel} onDoubleClick={() => remember(null)}
    onKeyDown={event => {
      if (event.key === "ArrowLeft") remember(clamp(width - 8));
      else if (event.key === "ArrowRight") remember(clamp(width + 8));
      else if (event.key === "Home") remember(minimum);
      else if (event.key === "End") remember(maximum);
      else if (event.key === "Enter") remember(null);
      else return;
      event.preventDefault();
    }}
  />;
}
