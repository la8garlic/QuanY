/**
 * The settings window's controls.
 *
 * Five shapes cover the whole window: a labelled row, an option strip, a switch, a keycap
 * recorder and a theme card. They are here rather than in each section so every section reads
 * as data instead of markup.
 */
import { useState, type ReactNode } from "react";
import type { ResolvedTheme } from "../ipc";
import { t } from "../i18n";
import type { Preferences, UiScale } from "../preferences";

/** The four interface sizes, in the order they are offered. */
export const interfaceSizes: readonly UiScale[] = ["compact", "standard", "comfortable", "large"];

/** What every section is handed: the preferences and a way to write one of them. */
export interface SectionProps {
  prefs: Preferences;
  /** Write one preference; a failure lands in the window's error bar. */
  change<K extends keyof Preferences>(key: K, value: Preferences[K]): void;
  busy: boolean;
}

export function Row({ label, help, children }: { label: string; help?: string; children: ReactNode }) {
  return <div className="settings-row">
    <span><strong>{label}</strong>{help && <small>{help}</small>}</span><div>{children}</div>
  </div>;
}

/** Three dots that preview a theme's paper, text and accent colours. */
function ThemeSwatch({ theme }: { theme: ResolvedTheme }) {
  return <span className="theme-dots" aria-hidden="true">
    {["canvas", "ink", "accent"].map(token => <i key={token} style={{ background: theme.colors[token] ?? "transparent" }} />)}
  </span>;
}

export function ThemeGrid({ themes, value, select }: {
  themes: ResolvedTheme[];
  value: string;
  select(id: string): void;
}) {
  return <div className="theme-grid" role="group" aria-label={t("纸张主题", "Paper theme")}>
    {themes.map(theme => <button type="button" key={theme.id} aria-pressed={theme.id === value}
      className={theme.builtin ? "theme-card" : "theme-card custom"} onClick={() => select(theme.id)}>
      <ThemeSwatch theme={theme} />
      <span>{t(theme.name.zh, theme.name.en)}</span>
      {!theme.builtin && <small>{t("自定义", "Custom")}</small>}
    </button>)}
  </div>;
}

export function Options<T extends string | number>({ choices, value, select, label }: {
  choices: readonly (readonly [T, string])[];
  value: T;
  select(value: T): void;
  label: string;
}) {
  return <div className="settings-options" role="group" aria-label={label}>
    {choices.map(([option, name]) => <button type="button" key={option} aria-pressed={value === option}
      onClick={() => select(option)}>{name}</button>)}
  </div>;
}

export function Switch({ checked, select, label, disabled }: {
  checked: boolean;
  select(value: boolean): void;
  label: string;
  disabled?: boolean;
}) {
  return <input className="settings-switch" type="checkbox" role="switch" checked={checked} aria-label={label}
    disabled={disabled} onChange={event => select(event.target.checked)} />;
}

export function Keycaps({ chord, recording, select, label, disabled }: {
  chord: string; recording: boolean; select(): void; label: string; disabled: boolean;
}) {
  return <button type="button" className={"keycaps" + (recording ? " recording" : "")}
    aria-label={label} disabled={disabled} onClick={select}>
    {recording ? t("按下组合键…", "Press shortcut…") :
      chord ? chord.split("+").map(key => <kbd key={key}>{key}</kbd>) : t("未分配", "Unassigned")}
  </button>;
}

/** The license corpus, paged and searchable: it is far too long to render in one go. */
export function LicenseText({ lines }: { lines: string[] }) {
  const pageSize = 180;
  const pageCount = Math.ceil(lines.length / pageSize);
  const [page, setPage] = useState(0);
  const [query, setQuery] = useState("");
  const [missing, setMissing] = useState(false);
  const label = t("查找许可证文本", "Find in licenses");

  return <div className="license-view">
    <form onSubmit={event => {
      event.preventDefault();
      const needle = query.trim().toLowerCase();
      if (!needle) return;
      const found = lines.findIndex(line => line.toLowerCase().includes(needle));
      setMissing(found < 0);
      if (found >= 0) setPage(Math.floor(found / pageSize));
    }}>
      <input value={query} aria-label={label} placeholder={label} onChange={event => { setQuery(event.target.value); setMissing(false); }} />
      <button type="submit" className="panel-button" disabled={!query.trim()}>{t("查找", "Find")}</button>
    </form>
    {missing && <p className="settings-help" role="status">{t("没有匹配的许可证文本", "No matching license text")}</p>}
    <pre key={page} className="license-text" tabIndex={0}>{lines.slice(page * pageSize, (page + 1) * pageSize).join("\n")}</pre>
    <div className="license-pages">
      <button className="panel-button" type="button" disabled={page === 0} onClick={() => setPage(page - 1)}>{t("上一页", "Previous page")}</button>
      <span>{page + 1} / {pageCount}</span>
      <button className="panel-button" type="button" disabled={page + 1 === pageCount} onClick={() => setPage(page + 1)}>{t("下一页", "Next page")}</button>
    </div>
  </div>;
}
