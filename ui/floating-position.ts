import { useLayoutEffect, useRef } from "react";

type Placement = "pointer" | "right-aligned" | "drag";

export function useFloatingPosition(x: number, y: number, placement: Placement) {
  const node = useRef<HTMLDivElement>(null);
  const anchor = useRef({ x, y, placement });
  anchor.current = { x, y, placement };

  function place(element: HTMLDivElement) {
    const { x, y, placement } = anchor.current;
    const { width, height } = element.getBoundingClientRect();
    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
    const margin = rem / 2;
    const offset = placement === "drag" ? rem * 0.875 : 0;
    const left = placement === "right-aligned" ? x - width : x + offset;
    const top = y + (placement === "right-aligned" ? rem * 0.375 : offset);
    element.style.left = `${Math.max(margin, Math.min(left, window.innerWidth - width - margin))}px`;
    element.style.top = `${Math.max(margin, Math.min(top, window.innerHeight - height - margin))}px`;
  }

  useLayoutEffect(() => { place(node.current!); });
  useLayoutEffect(() => {
    const element = node.current!;
    const update = () => place(element);
    const observer = new ResizeObserver(update);
    observer.observe(element);
    window.addEventListener("resize", update);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", update);
    };
  }, []);

  return node;
}
