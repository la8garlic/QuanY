import { useEffect } from "react";
import { useFloatingPosition } from "../floating-position";
import { t } from "../i18n";

/** One row of a popup menu. A `null` row is a separator. */
export interface MenuItem {
  label: string;
  run(): void;
  shortcut?: string;
  disabled?: boolean;
}

/** A popup anchored at a point, or right-aligned under its trigger button. */
export interface Menu {
  x: number;
  y: number;
  items: (MenuItem | null)[];
  kind?: "more";
}

/**
 * The floating command menu. It is shared by the title-bar "more" button and the tab context
 * menu; the `kind` only changes how it is positioned, never what it can contain.
 */
export function Popup({ menu, close }: { menu: Menu; close(): void }) {
  const node = useFloatingPosition(menu.x, menu.y, menu.kind === "more" ? "right-aligned" : "pointer");
  useEffect(() => {
    const first = node.current!.querySelector<HTMLButtonElement>("button:not(:disabled)");
    first?.focus({ preventScroll: true });
  }, [menu]);
  return (
    <div className="popup" ref={node} role="menu" aria-label={t("操作", "Actions")}
      data-chrome
      onKeyDown={event => {
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
        if ((event.target as Element).matches("input,select")) return;
        const buttons = [...node.current!.querySelectorAll<HTMLButtonElement>("button[role=menuitem]:not(:disabled)")];
        if (!buttons.length) return;
        event.preventDefault();
        const offset = buttons.indexOf(document.activeElement as HTMLButtonElement) + (event.key === "ArrowDown" ? 1 : -1);
        buttons[(offset + buttons.length) % buttons.length]!.focus();
      }}>
      {menu.items.map((item, index) => item
        ? <button type="button" role="menuitem" key={item.label} disabled={item.disabled} onClick={() => { close(); item.run(); }}>
          <span>{item.label}</span>{item.shortcut && <kbd>{item.shortcut}</kbd>}
        </button>
        : <div className="menu-rule" role="separator" key={index} />)}
    </div>
  );
}
