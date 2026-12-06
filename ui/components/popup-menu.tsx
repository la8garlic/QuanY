import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useFloatingPosition } from "../floating-position";
import { t } from "../i18n";

/** One leaf row of a popup menu. A `null` row is a separator. */
export interface MenuItem {
  label: string;
  run(): void;
  shortcut?: string;
  disabled?: boolean;
  /** Present on a toggle row: it renders as a checkbox item and shows a tick while on. */
  checked?: boolean;
}

/**
 * One row that opens a single level of children.
 *
 * There is deliberately no `children` field on `MenuItem`, so a second level of nesting is a
 * compile error rather than a code-review comment: the editor menu may fan out once and never
 * twice, which is what keeps a right-click readable. A `null` child is a separator, exactly as
 * in the top level.
 */
export interface SubMenuItem {
  label: string;
  items: readonly (MenuItem | null)[];
  disabled?: boolean;
}

/** A popup row: a leaf, a one-level submenu, or a separator. */
export type MenuRow = MenuItem | SubMenuItem | null;

export function isSubMenu(row: MenuRow): row is SubMenuItem {
  return row !== null && "items" in row;
}

/** A popup anchored at a point, or right-aligned under its trigger button. */
export interface Menu {
  x: number;
  y: number;
  items: MenuRow[];
  kind?: "more";
}

/** How long the pointer has to rest on a row before its submenu opens. */
const hoverOpenDelay = 80;
/** The grace period for crossing the gap into an open submenu before it closes again. */
const hoverCloseDelay = 180;
/** Gap between a row and the submenu it opens. */
const submenuGap = 4;
/** Smallest margin kept between a submenu and the edge of the window. */
const edgeMargin = 8;

interface SubMenuProps {
  item: SubMenuItem;
  /** The row the submenu hangs off, measured to decide which side it opens on. */
  anchor: HTMLElement;
  close(): void;
  /** Cancels a pending close while the pointer travels from the row into the submenu. */
  keepOpen(): void;
  /** Starts the close timer again once the pointer has left the submenu. */
  release(): void;
}

function SubMenu({ item, anchor, close, keepOpen, release }: SubMenuProps) {
  const node = useRef<HTMLDivElement>(null);
  const [side, setSide] = useState<"right" | "left">("right");

  // The submenu is portalled out of `.popup`, whose `backdrop-filter` would otherwise become
  // the containing block of a `position: fixed` child and pin it inside the panel's scroll box.
  useLayoutEffect(() => {
    const element = node.current;
    if (!element) return;
    const box = anchor.getBoundingClientRect();
    const width = element.offsetWidth, height = element.offsetHeight;
    // Flip to the left only when the right side genuinely cannot hold the whole panel.
    const fitsRight = window.innerWidth - box.right >= width + submenuGap + edgeMargin;
    const next: "right" | "left" = fitsRight ? "right" : "left";
    setSide(next);
    const left = next === "right"
      ? box.right + submenuGap
      : Math.max(edgeMargin, box.left - width - submenuGap);
    const top = Math.max(edgeMargin, Math.min(box.top, window.innerHeight - height - edgeMargin));
    element.style.left = `${left}px`;
    element.style.top = `${top}px`;
  }, [anchor, item]);

  useEffect(() => {
    node.current?.querySelector<HTMLButtonElement>("button[role^=\"menuitem\"]:not(:disabled)")?.focus({ preventScroll: true });
  }, [item]);

  return createPortal(
    <div className="popup popup-sub" ref={node} role="menu" aria-label={item.label} data-chrome data-side={side}
      onMouseEnter={keepOpen} onMouseLeave={release}
      onKeyDown={event => {
        if (event.key === "ArrowLeft") { event.preventDefault(); release(); anchor.focus({ preventScroll: true }); return; }
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
        const buttons = [...node.current!.querySelectorAll<HTMLButtonElement>("button[role^=\"menuitem\"]:not(:disabled)")];
        if (!buttons.length) return;
        event.preventDefault();
        const offset = buttons.indexOf(document.activeElement as HTMLButtonElement) + (event.key === "ArrowDown" ? 1 : -1);
        buttons[(offset + buttons.length) % buttons.length]!.focus();
      }}>
      {item.items.map((child, index) => child === null
        ? <div className="menu-rule" role="separator" key={"rule:" + index} />
        : (
          <button type="button" role={child.checked === undefined ? "menuitem" : "menuitemcheckbox"}
            aria-checked={child.checked === undefined ? undefined : child.checked}
            key={child.label + ":" + index} disabled={child.disabled}
            onClick={() => { close(); child.run(); }}>
            <span>{child.label}</span>
            {child.checked && <span className="menu-check" aria-hidden="true">✓</span>}
            {child.shortcut && <kbd>{child.shortcut}</kbd>}
          </button>
        ))}
    </div>,
    document.body,
  );
}

/**
 * The floating command menu. It is shared by the title-bar "more" button, the tab context menu
 * and the editor context menu; the `kind` only changes how it is positioned, never what it can
 * contain.
 */
export function Popup({ menu, close }: { menu: Menu; close(): void }) {
  const node = useFloatingPosition(menu.x, menu.y, menu.kind === "more" ? "right-aligned" : "pointer");
  const triggers = useRef<(HTMLButtonElement | null)[]>([]);
  const [open, setOpen] = useState<number | null>(null);
  const timer = useRef<number | undefined>(undefined);

  useEffect(() => {
    const first = node.current!.querySelector<HTMLButtonElement>("button:not(:disabled)");
    first?.focus({ preventScroll: true });
  }, [menu]);

  useEffect(() => () => clearTimeout(timer.current), []);

  /** Resting the pointer on a row opens its submenu; leaving one closes whatever is open. */
  function hover(index: number | null, delay = hoverOpenDelay) {
    clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setOpen(index), delay);
  }

  return (
    <div className="popup" ref={node} role="menu" aria-label={t("操作", "Actions")}
      data-chrome
      onKeyDown={event => {
        if ((event.target as Element).matches("input,select")) return;
        if (event.key === "ArrowLeft" && open !== null) {
          event.preventDefault();
          setOpen(null);
          return;
        }
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
        const buttons = [...node.current!.querySelectorAll<HTMLButtonElement>("button[role^=\"menuitem\"]:not(:disabled)")];
        if (!buttons.length) return;
        event.preventDefault();
        const offset = buttons.indexOf(document.activeElement as HTMLButtonElement) + (event.key === "ArrowDown" ? 1 : -1);
        buttons[(offset + buttons.length) % buttons.length]!.focus();
      }}>
      {menu.items.map((item, index) => {
        if (item === null) return <div className="menu-rule" role="separator" key={index} />;
        if (!isSubMenu(item)) {
          return (
            <button type="button" role={item.checked === undefined ? "menuitem" : "menuitemcheckbox"}
              aria-checked={item.checked === undefined ? undefined : item.checked}
              key={item.label + ":" + index} disabled={item.disabled}
              onMouseEnter={() => hover(null)}
              onClick={() => { close(); item.run(); }}>
              <span>{item.label}</span>
              {item.checked && <span className="menu-check" aria-hidden="true">✓</span>}
              {item.shortcut && <kbd>{item.shortcut}</kbd>}
            </button>
          );
        }
        const trigger = open === index;
        return (
          <div className="menu-entry" key={item.label + ":" + index}
            onMouseEnter={() => hover(item.disabled ? null : index)}
            onMouseLeave={() => hover(null, hoverCloseDelay)}>
            <button type="button" role="menuitem" aria-haspopup="menu" aria-expanded={trigger}
              ref={element => { triggers.current[index] = element; }}
              disabled={item.disabled}
              onClick={() => setOpen(current => current === index ? null : index)}
              onKeyDown={event => {
                if (event.key !== "ArrowRight") return;
                event.preventDefault();
                setOpen(index);
              }}>
              <span>{item.label}</span><span className="menu-caret" aria-hidden="true">▸</span>
            </button>
            {trigger && triggers.current[index] && (
              <SubMenu item={item} anchor={triggers.current[index]!} close={close}
                keepOpen={() => clearTimeout(timer.current)}
                release={() => hover(null, hoverCloseDelay)} />
            )}
          </div>
        );
      })}
    </div>
  );
}
