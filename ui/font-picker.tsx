
import { Check, RefreshCw, RotateCcw, Search } from "lucide-react";
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { createPortal } from "react-dom";
import { t } from "./i18n";
import type { SystemFont } from "./ipc";

export interface FontGroup { label: string; fonts: SystemFont[] }

interface Entry { key: string; font: SystemFont | null; heading: string | null }

interface Props {
  label: string;
  /** Empty string means "use this zone's default stack". */
  value: string;
  /** Label of the first row, which clears the zone back to its default. */
  fallbackLabel: string;
  groups: FontGroup[];
  loading: boolean;
  select(value: string): void;
  refresh(): void;
}

/** Family names come from the host already validated; the quotes are belt and braces. */
function cssFamily(name: string) {
  return `"${name.replace(/["\\]/g, "")}"`;
}

function displayName(font: SystemFont) {
  return font.label === font.family ? font.family : `${font.label} · ${font.family}`;
}

/**
 * A searchable font dropdown in the `.popup` glass style. Every row previews itself in the
 * font it names, so the user sees the result before committing to it.
 */
export function FontPicker({ label, value, fallbackLabel, groups, loading, select, refresh }: Props) {
  const trigger = useRef<HTMLButtonElement>(null);
  const popup = useRef<HTMLDivElement>(null);
  const active = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState(0);

  const entries = useMemo<Entry[]>(() => {
    const needle = query.trim().toLowerCase();
    const rows: Entry[] = [{ key: "", font: null, heading: null }];
    for (const group of groups) {
      const matched = group.fonts.filter(font => !needle
        || font.family.toLowerCase().includes(needle)
        || font.label.toLowerCase().includes(needle));
      matched.forEach((font, index) => {
        rows.push({ key: font.family, font, heading: index === 0 ? group.label : null });
      });
    }
    return rows;
  }, [groups, query]);

  const current = useMemo(
    () => groups.flatMap(group => group.fonts).find(font => font.family === value) ?? null,
    [groups, value],
  );

  const hasQuery = query.trim().length > 0;
  const activeCursor = Math.min(cursor, Math.max(0, entries.length - 1));

  useEffect(() => {
    setCursor(hasQuery && entries.length > 1 ? 1 : 0);
  }, [query, hasQuery, entries.length]);

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const anchor = trigger.current?.getBoundingClientRect();
      const node = popup.current;
      if (!anchor || !node) return;
      const margin = 8;
      const { width, height } = node.getBoundingClientRect();
      const left = Math.max(margin, Math.min(anchor.right - width, window.innerWidth - width - margin));
      const below = anchor.bottom + 4;
      const top = below + height > window.innerHeight - margin
        ? Math.max(margin, anchor.top - height - 4) : below;
      node.style.left = `${left}px`;
      node.style.top = `${top}px`;
    };
    place();
    window.addEventListener("resize", place);
    return () => window.removeEventListener("resize", place);
  }, [open, entries.length]);

  useEffect(() => { if (open) active.current?.scrollIntoView({ block: "nearest" }); }, [open, activeCursor]);

  useEffect(() => {
    if (!open) return;
    const away = (event: MouseEvent) => {
      const target = event.target as Node;
      if (popup.current?.contains(target) || trigger.current?.contains(target)) return;
      setOpen(false);
      setQuery("");
    };
    document.addEventListener("mousedown", away);
    return () => document.removeEventListener("mousedown", away);
  }, [open]);

  function choose(next: string) {
    select(next);
    setOpen(false);
    setQuery("");
    trigger.current?.focus();
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      setQuery("");
      trigger.current?.focus();
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      setCursor(Math.min(entries.length - 1, activeCursor + 1));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      const minCursor = hasQuery && entries.length > 1 ? 1 : 0;
      setCursor(Math.max(minCursor, activeCursor - 1));
    } else if (event.key === "Enter") {
      event.preventDefault();
      const entry = entries[activeCursor];
      if (entry && !(hasQuery && entry.key === "")) choose(entry.key);
    }
  }

  return <>
    <button type="button" ref={trigger} className="panel-button font-picker-trigger" aria-haspopup="listbox"
      aria-expanded={open} aria-label={label} onClick={() => setOpen(shown => {
        if (shown) setQuery("");
        return !shown;
      })}>
      <span style={value ? { fontFamily: cssFamily(value) } : undefined}>
        {current ? displayName(current) : value || fallbackLabel}
      </span>
    </button>
    {open && createPortal(
      <div className="popup font-picker-popup" role="dialog" aria-label={label} ref={popup} onKeyDown={onKeyDown}>
        <div className="font-picker-search">
          <Search />
          <input value={query} autoFocus aria-label={t("搜索字体", "Search fonts")}
            placeholder={t("搜索中文或英文族名…", "Search family names…")}
            onChange={event => setQuery(event.currentTarget.value)} />
        </div>
        <div className="font-picker-list" role="listbox" aria-label={label}>
          {entries.map((entry, index) => {
            const isActive = index === activeCursor && !(hasQuery && entry.key === "");
            return <Fragment key={entry.key + "|" + index}>
            {entry.heading && <div className="font-picker-group">{entry.heading}</div>}
            <button type="button" role="option" aria-selected={entry.key === value}
              className={isActive ? "font-picker-row active" : "font-picker-row"}
              ref={isActive ? active : undefined}
              onMouseEnter={() => setCursor(index)} onClick={() => choose(entry.key)}>
              <span style={entry.font ? { fontFamily: cssFamily(entry.font.family) } : undefined}>
                {entry.font ? entry.font.label : fallbackLabel}
              </span>
              {entry.font && entry.font.label !== entry.font.family && <small>{entry.font.family}</small>}
              {entry.key === value && <Check />}
            </button>
          </Fragment>;
          })}
          {entries.length <= 1 && <p className="overlay-empty">{loading
            ? t("正在读取本机字体…", "Reading installed fonts…")
            : t("没有匹配的字体", "No matching fonts")}</p>}
        </div>
        <div className="font-picker-footer">
          <button type="button" className="panel-button" disabled={!value} onClick={() => choose("")}>
            <RotateCcw />{t("恢复默认", "Reset")}
          </button>
          <button type="button" className="panel-button" disabled={loading} onClick={refresh}>
            <RefreshCw />{t("刷新列表", "Refresh list")}
          </button>
        </div>
      </div>,
      document.body,
    )}
  </>;
}
