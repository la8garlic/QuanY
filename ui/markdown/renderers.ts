/**
 * Rich content block renderers.
 *
 * Every heavy library (KaTeX, Mermaid, ECharts) is reached through a dynamic import() so a
 * plain .txt tab, or a prose-only .md with no formulas or charts, downloads none of them.
 * Results are cached by content hash so unrelated edits elsewhere in the document never
 * trigger a redraw.
 */

import { subscribeThemeChange } from "../themes";

/**
 * A cache key that changes whenever the palette does: the theme id, the light/dark mode
 * and the hot-reload revision. `data-theme-rev` is what lets an edited JSON file of the
 * same id invalidate cached Mermaid and ECharts output.
 */
export function currentTheme() {
  const root = document.documentElement;
  return [root.dataset.theme ?? "sky", root.dataset.themeMode ?? "", root.dataset.themeRev ?? ""].join("|");
}

/** Dark is a mode, not a theme name, so a custom dark JSON theme renders correctly. */
export function isDarkMode() {
  const root = document.documentElement;
  return root.dataset.themeMode ? root.dataset.themeMode === "dark" : root.dataset.theme === "night";
}

/**
 * Follow palette changes through the theme engine's own subscription instead of a
 * `MutationObserver`. The delivery already happens after every token is written, so a chart
 * re-render only has to look up the CSS variables it needs.
 */
export function watchTheme(receive: (theme: string) => void) {
  let theme = currentTheme();
  return subscribeThemeChange(() => {
    const next = currentTheme();
    if (next === theme) return;
    theme = next;
    receive(next);
  });
}

function cssVar(name: string, fallback: string) {
  const value = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return value || fallback;
}

function palette(_theme: string) {
  const dark = isDarkMode();
  return {
    ink: cssVar("--ink", dark ? "#e3e3e3" : "#1f1f1f"),
    muted: cssVar("--muted", dark ? "#c4c7c5" : "#444746"),
    line: cssVar("--line", dark ? "#ffffff14" : "#1f1f1f14"),
    accent: cssVar("--accent", dark ? "#a8c7fa" : "#0b57d0"),
    canvas: cssVar("--canvas", dark ? "#25262a" : "#ffffff"),
  };
}

/* ------------------------------------------------------------------ hashing */

/** Cheap, stable content key. Collisions only cost a redraw, never correctness. */
export function contentKey(input: string) {
  let h1 = 0x811c9dc5, h2 = 0x01000193;
  for (let i = 0; i < input.length; i++) {
    const code = input.charCodeAt(i);
    h1 = Math.imul(h1 ^ code, 0x01000193);
    h2 = Math.imul(h2 + code, 0x85ebca6b) ^ (h2 >>> 13);
  }
  return (h1 >>> 0).toString(36) + "-" + (h2 >>> 0).toString(36) + "-" + input.length.toString(36);
}

/* ------------------------------------------------------------------ KaTeX */

let katexPromise: Promise<typeof import("katex")> | null = null;
const mathCache = new Map<string, string>();
const RENDER_CACHE_LIMIT = 400;

function rememberLru(cache: Map<string, string>, key: string, value: string, limit: number) {
  cache.delete(key);
  cache.set(key, value);
  if (cache.size > limit) cache.delete(cache.keys().next().value!);
}

async function sanitizeMermaidSvg(svg: string) {
  const DOMPurify = (await import("dompurify")).default;
  return DOMPurify(window).sanitize(svg, {
    USE_PROFILES: { svg: true, svgFilters: true },
    FORBID_TAGS: ["script", "foreignobject", "style", "iframe", "object", "embed", "form"],
    FORBID_ATTR: ["srcset", "formaction", "srcdoc"],
  });
}

async function loadKatex() {
  katexPromise ??= Promise.all([
    import("katex"),
    import("katex/dist/katex.min.css"),
  ]).then(([module]) => module)
    // A failed download must not poison the module forever: let the next formula retry.
    .catch(error => { katexPromise = null; throw error; });
  return katexPromise;
}
function escapeHtml(text: string) {
  return text.replace(/[&<>"']/g, ch => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[ch]!));
}

/** Render TeX to HTML. Never throws: a bad formula becomes a readable error chip. */
export async function renderMath(tex: string, displayMode: boolean): Promise<string> {
  const key = (displayMode ? "d:" : "i:") + tex;
  const cached = mathCache.get(key);
  if (cached !== undefined) {
    mathCache.delete(key);
    mathCache.set(key, cached);
    return cached;
  }
  try {
    const katex = await loadKatex();
    const html = katex.renderToString(tex, {
      displayMode,
      throwOnError: false,
      strict: "ignore",
      trust: false,
      output: "html",
    });
    rememberLru(mathCache, key, html, RENDER_CACHE_LIMIT);
    return html;
  } catch (error) {
    return `<span class="md-render-error">${escapeHtml(String((error as Error)?.message ?? error))}</span>`;
  }
}

/* ------------------------------------------------------------------ Mermaid */

let mermaidPromise: Promise<MermaidApi> | null = null;
let mermaidTheme: string | null = null;
let mermaidQueue: Promise<unknown> = Promise.resolve();
let mermaidSerial = 0;
const mermaidCache = new Map<string, string>();

/** The slice of the Mermaid surface this module uses, so the lazy import stays typed. */
interface MermaidApi {
  initialize(config: Record<string, unknown>): void;
  render(id: string, code: string): Promise<{ svg: string }>;
}

async function loadMermaid(theme: string, colors: ReturnType<typeof palette>) {
  mermaidPromise ??= import("mermaid").then(module => (module.default ?? module) as unknown as MermaidApi)
    // A failed download must not poison the module forever: let the next diagram retry.
    .catch(error => { mermaidPromise = null; throw error; });
  const mermaid = await mermaidPromise;
  if (mermaidTheme !== theme) {
    mermaid.initialize({
      startOnLoad: false,
      // Never let diagram text become script. Links and HTML labels are neutralised.
      securityLevel: "strict",
      theme: "base",
      themeVariables: {
        darkMode: isDarkMode(), background: colors.canvas, primaryColor: colors.canvas,
        primaryTextColor: colors.ink, primaryBorderColor: colors.muted, lineColor: colors.muted,
        secondaryColor: colors.canvas, tertiaryColor: colors.canvas, textColor: colors.ink,
        edgeLabelBackground: colors.canvas, noteBkgColor: colors.canvas, noteTextColor: colors.ink,
      },
      fontFamily: cssVar("--writing-font", "Segoe UI Variable Text, sans-serif"),
      flowchart: { htmlLabels: false, useMaxWidth: true },
      sequence: { useMaxWidth: true },
    });
    mermaidTheme = theme;
  }
  return mermaid;
}

/** Render a Mermaid diagram to an SVG string, cached by (code, theme). */
export function renderMermaid(code: string, theme = currentTheme()): Promise<string> {
  const key = theme + "\0" + code;
  const colors = palette(theme);
  const render = mermaidQueue.then(async () => {
    const cached = mermaidCache.get(key);
    if (cached !== undefined) {
      mermaidCache.delete(key);
      mermaidCache.set(key, cached);
      return cached;
    }
    const id = "md-mermaid-" + (++mermaidSerial);
    let svg: string;
    try {
      const mermaid = await loadMermaid(theme, colors);
      svg = await sanitizeMermaidSvg((await mermaid.render(id, code)).svg);
      rememberLru(mermaidCache, key, svg, 200);
    } catch (error) {
      const message = String(error instanceof Error ? error.message : error).split("\n")[0]!;
      svg = '<span class="md-render-error">' + escapeHtml(message) + "</span>";
    } finally {
      for (const temporaryId of [id, "d" + id, "i" + id]) document.getElementById(temporaryId)?.remove();
    }
    return svg;
  });
  mermaidQueue = render.then(() => undefined, () => undefined);
  return render;
}

/* ------------------------------------------------------------------ ECharts */

type EChartsModule = typeof import("echarts/core");
let echartsPromise: Promise<EChartsModule> | null = null;

async function loadECharts() {
  echartsPromise ??= import("./echarts-bundle").then(module => module.default)
    // A failed download must not poison the module forever: let the next chart retry.
    .catch(error => { echartsPromise = null; throw error; });
  return echartsPromise;
}

export type ChartLang = "echarts" | "chart";

interface SimpleSeries { label?: string; name?: string; data?: unknown; smooth?: boolean; type?: string }
interface SimpleChart {
  type?: string;
  title?: string;
  labels?: unknown[];
  x?: (string | number)[];
  series?: SimpleSeries[];
  datasets?: SimpleSeries[];
  unit?: string;
}

const DEFAULT_CHART_COLORS = ["#0b57d0", "#146c2e", "#b06000", "#9334e6", "#007b83", "#c5221f", "#1a73e8", "#e37400"];

/** The theme injects `--chart-1..8`; the built-in eight are the fallback. */
function chartColors(): string[] {
  return DEFAULT_CHART_COLORS.map((fallback, index) => cssVar("--chart-" + (index + 1), fallback));
}

function asArray(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

/** Option keys that turn a chart into an HTML/CSS injection, DOM mount or clickable redirect. */
const UNSAFE_OPTION_KEYS = new Set([
  "formatter", "extraCssText", "link", "sublink", "content", "renderMode",
  "className", "appendTo", "appendToBody", "media", "baseOption",
]);
/** Keys that must never be copied: walking them is how prototype pollution gets in. */
const PROTOTYPE_KEYS = new Set(["__proto__", "constructor", "prototype"]);

/**
 * Deep-copy an option parsed from an untrusted `.md` block, dropping every key that can reach
 * the DOM or rewrite the base/media tree. ECharts renders `tooltip.formatter` / `content`
 * through `innerHTML`, `extraCssText` / `className` / `appendTo` into the DOM, and
 * `title.link` / `sublink` into redirects, so a crafted document could otherwise escape the canvas.
 */
export function sanitizeEChartsOption(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(sanitizeEChartsOption);
  if (value === null || typeof value !== "object") return value;
  const clean: Record<string, unknown> = {};
  for (const [key, entry] of Object.entries(value as Record<string, unknown>)) {
    if (PROTOTYPE_KEYS.has(key) || UNSAFE_OPTION_KEYS.has(key)) continue;
    clean[key] = sanitizeEChartsOption(entry);
  }
  return clean;
}

/**
 * Translate the simplified `{ type, title, labels/x, series|datasets }` shape that AI tools
 * tend to emit into a full ECharts option with smooth curves and a hover tooltip.
 */
export function simpleChartToOption(rawInput: SimpleChart, theme: string): Record<string, unknown> {
  const input = sanitizeEChartsOption(rawInput) as SimpleChart;
  const colors = palette(theme);
  const palette8 = chartColors();
  const type = input.type === "bar" || input.type === "pie" || input.type === "scatter" ? input.type : "line";
  const raw = asArray(input.series).length ? asArray(input.series) : asArray(input.datasets);
  const categories = asArray(input.labels).length ? asArray(input.labels) : asArray(input.x);
  const unit = typeof input.unit === "string" ? input.unit : "";
  const series = raw.map((entry, index) => {
    const item = (entry ?? {}) as SimpleSeries;
    const name = item.label ?? item.name ?? "系列 " + (index + 1);
    const data = asArray(item.data);
    const color = palette8[index % palette8.length]!;
    if (type === "pie") {
      return { name, type: "pie", radius: ["34%", "58%"], center: ["50%", input.title ? "60%" : "55%"], itemStyle: { borderColor: colors.canvas, borderWidth: 2 }, label: { color: colors.ink }, data };
    }
    if (type === "scatter") {
      return { name, type: "scatter", symbolSize: 9, itemStyle: { color, opacity: .85 }, data };
    }
    return {
      name, type,
      smooth: item.smooth ?? (type === "line"),
      showSymbol: data.length <= 24,
      symbolSize: 6,
      lineStyle: type === "line" ? { width: 2.2, color } : undefined,
      itemStyle: { color, borderRadius: type === "bar" ? [4, 4, 0, 0] : 0 },
      areaStyle: type === "line" && raw.length === 1 ? { color, opacity: .12 } : undefined,
      data,
    };
  });
  return {
    backgroundColor: "transparent",
    color: palette8,
    title: input.title
      ? { text: input.title, left: "center", textStyle: { color: colors.ink, fontSize: 14, fontWeight: 600 } }
      : undefined,
    tooltip: {
      trigger: type === "pie" ? "item" : "axis",
      backgroundColor: colors.canvas,
      borderColor: colors.line,
      textStyle: { color: colors.ink, fontSize: 12 },
      valueFormatter: unit ? (value: unknown) => `${value}${unit}` : undefined,
      // Canvas-only tooltip: never let ECharts build an HTML layer.
      renderMode: "richText",
    },
    legend: { top: input.title ? 36 : 8, textStyle: { color: colors.muted, fontSize: 12 }, type: "scroll" },
    grid: { left: 12, right: 16, top: input.title ? 62 : 38, bottom: 12, containLabel: true },
    xAxis: type === "pie" ? undefined : {
      type: type === "scatter" && !categories.length ? "value" : "category",
      data: categories.length ? categories : undefined, boundaryGap: type === "bar",
      splitLine: { lineStyle: { color: colors.line } },
      axisLine: { lineStyle: { color: colors.line } },
      axisLabel: { color: colors.muted, fontSize: 11 },
      axisTick: { show: false },
    },
    yAxis: type === "pie" ? undefined : {
      type: "value",
      axisLabel: { color: colors.muted, fontSize: 11 },
      splitLine: { lineStyle: { color: colors.line } },
    },
    series,
  };
}

/** Merge the theme into a raw `echarts` block so it blends with the paper background. */
function themeEChartsOption(input: Record<string, unknown>, theme: string) {
  const colors = palette(theme);
  // Strip every DOM-reaching key before anything is read, so the theme merge below can never
  // reintroduce one through a spread.
  const option = sanitizeEChartsOption(input) as Record<string, unknown>;
  const record = (value: unknown): Record<string, unknown> =>
    value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
  const each = (value: unknown, apply: (entry: Record<string, unknown>) => unknown) =>
    Array.isArray(value) ? value.map(item => apply(record(item))) : value == null ? value : apply(record(value));
  const style = (value: unknown, color: string) => ({ color, ...record(value) });
  const line = (value: unknown) => ({ ...record(value), lineStyle: style(record(value).lineStyle, colors.line) });
  const axis = (entry: Record<string, unknown>) => ({
    ...entry, nameTextStyle: style(entry.nameTextStyle, colors.muted),
    axisLabel: style(entry.axisLabel, colors.muted), axisLine: line(entry.axisLine), splitLine: line(entry.splitLine),
  });
  return {
    backgroundColor: "transparent", color: chartColors(), ...option,
    textStyle: style(option.textStyle, colors.ink),
    title: each(option.title, entry => ({
      padding: 3, ...entry, textStyle: { fontSize: 14, ...style(entry.textStyle, colors.ink) },
      subtextStyle: style(entry.subtextStyle, colors.muted),
    })),
    legend: each(option.legend, entry => ({ ...entry, textStyle: style(entry.textStyle, colors.muted),
      pageTextStyle: style(entry.pageTextStyle, colors.muted) })),
    xAxis: each(option.xAxis, axis), yAxis: each(option.yAxis, axis),
    // `renderMode` is written after the spread on purpose: a document cannot override it.
    tooltip: { backgroundColor: colors.canvas, borderColor: colors.line, ...record(option.tooltip),
      textStyle: style(record(option.tooltip).textStyle, colors.ink), renderMode: "richText" },
  };
}

export interface ChartHandle {
  /** Re-render when the code or theme changes. */
  update(code: string, theme: string): void;
  dispose(): void;
}

/**
 * Mount a chart into `container`. Returns a handle that owns the instance, the ResizeObserver
 * and the pending render, so callers can dispose everything in one call.
 */
export function mountChart(container: HTMLElement, lang: ChartLang, code: string,
  theme = currentTheme(), measure = () => {}): ChartHandle {
  let instance: ReturnType<EChartsModule["init"]> | undefined;
  let disposed = false;
  let generation = 0;
  let pending: (() => void) | undefined;
  const fit = () => {
    if (disposed || !container.clientWidth || !container.clientHeight) return;
    if (pending) {
      const draw = pending;
      pending = undefined;
      draw();
    } else instance?.resize();
  };
  const observer = new ResizeObserver(fit);
  observer.observe(container);

  const fail = (message: string) => {
    instance?.dispose();
    instance = undefined;
    const box = document.createElement("span");
    box.className = "md-render-error";
    box.textContent = message;
    container.replaceChildren(box);
    measure();
  };

  const update = (next: string, nextTheme: string) => {
    pending = undefined;
    const ticket = ++generation;
    let option: Record<string, unknown>;
    try {
      const parsed: unknown = JSON.parse(next);
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error("expected a JSON object");
      if (lang === "chart") {
        const built = simpleChartToOption(parsed as SimpleChart, nextTheme);
        if (built.tooltip && typeof built.tooltip === "object" && !Array.isArray(built.tooltip)) {
          (built.tooltip as Record<string, unknown>).renderMode = "richText";
        }
        option = built;
      } else {
        option = themeEChartsOption(parsed as Record<string, unknown>, nextTheme);
      }
    } catch (error) {
      fail("图表配置解析失败：" + String(error instanceof Error ? error.message : error));
      return;
    }
    void loadECharts().then(echarts => {
      if (disposed || ticket !== generation) return;
      pending = () => {
        try {
          if (!instance) {
            container.replaceChildren();
            instance = echarts.init(container, undefined, { renderer: "canvas" });
          }
          instance.setOption(option, true);
          measure();
        } catch (error) {
          fail("图表渲染失败：" + String(error instanceof Error ? error.message : error));
        }
      };
      fit();
    }).catch(error => {
      if (!disposed && ticket === generation) fail("图表库加载失败：" + String(error instanceof Error ? error.message : error));
    });
  };

  update(code, theme);
  return {
    update,
    dispose() {
      disposed = true;
      observer.disconnect();
      pending = undefined;
      instance?.dispose();
      instance = undefined;
    },
  };
}

/* ------------------------------------------------------------------ shared bits */

/** Copy text with the async clipboard API, falling back to a hidden textarea. */
export async function copyText(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const area = document.createElement("textarea");
    area.value = text;
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.append(area);
    area.select();
    const ok = document.execCommand("copy");
    area.remove();
    return ok;
  }
}

/** Build a small button with an inline SVG glyph. No icon library is pulled in. */
export function iconButton(label: string, path: string, onClick: () => void) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "md-icon-button";
  button.title = label;
  button.setAttribute("aria-label", label);
  button.innerHTML = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"><path d="${path}"/></svg>`;
  button.addEventListener("click", event => {
    event.preventDefault();
    event.stopPropagation();
    onClick();
  });
  return button;
}

export const ICONS = {
  copy: "M9 9h10v10H9zM5 15V5h10",
  check: "M4 12l5 5L20 6",
  code: "M8 6l-6 6 6 6M16 6l6 6-6 6",
  expand: "M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5",
} as const;
