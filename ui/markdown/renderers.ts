/**
 * Rich content block renderers.
 *
 * Every heavy library (KaTeX, Mermaid, ECharts) is reached through a dynamic import() so a
 * plain .txt tab, or a prose-only .md with no formulas or charts, downloads none of them.
 * Results are cached by content hash so unrelated edits elsewhere in the document never
 * trigger a redraw.
 */

type Dark = boolean;

/* ------------------------------------------------------------------ theme */

function isDark(): Dark {
  return document.documentElement.dataset.theme === "night";
}

function cssVar(name: string, fallback: string) {
  const value = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return value || fallback;
}

function palette(dark: Dark) {
  return {
    ink: cssVar("--ink", dark ? "#e7e3db" : "#292620"),
    muted: cssVar("--muted", dark ? "#aaa299" : "#70685d"),
    line: cssVar("--line", dark ? "#ffffff13" : "#4136241a"),
    accent: cssVar("--accent", dark ? "#e0a686" : "#9e4c33"),
    canvas: cssVar("--canvas", dark ? "#1f1f1f" : "#fffdf9"),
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

async function loadKatex() {
  katexPromise ??= Promise.all([
    import("katex"),
    import("katex/dist/katex.min.css"),
  ]).then(([module]) => module);
  return katexPromise;
}
function escapeHtml(text: string) {
  return text.replace(/[&<>"']/g, ch => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[ch]!));
}

/** Render TeX to HTML. Never throws: a bad formula becomes a readable error chip. */
export async function renderMath(tex: string, displayMode: boolean): Promise<string> {
  const key = (displayMode ? "d:" : "i:") + tex;
  const cached = mathCache.get(key);
  if (cached !== undefined) return cached;
  let html: string;
  try {
    const katex = await loadKatex();
    html = katex.renderToString(tex, {
      displayMode,
      throwOnError: false,
      strict: "ignore",
      trust: false,
      output: "htmlAndMathml",
    });
  } catch (error) {
    html = `<span class="md-render-error">${escapeHtml(String((error as Error)?.message ?? error))}</span>`;
  }
  if (mathCache.size > 400) mathCache.clear();
  mathCache.set(key, html);
  return html;
}

/* ------------------------------------------------------------------ Mermaid */

let mermaidPromise: Promise<MermaidApi> | null = null;
let mermaidTheme: Dark | null = null;
let mermaidSerial = 0;
const mermaidCache = new Map<string, string>();

/** The slice of the Mermaid surface this module uses, so the lazy import stays typed. */
interface MermaidApi {
  initialize(config: Record<string, unknown>): void;
  render(id: string, code: string): Promise<{ svg: string }>;
}

async function loadMermaid(dark: Dark) {
  mermaidPromise ??= import("mermaid").then(module => (module.default ?? module) as unknown as MermaidApi);
  const mermaid = await mermaidPromise;
  if (mermaidTheme !== dark) {
    mermaid.initialize({
      startOnLoad: false,
      // Never let diagram text become script. Links and HTML labels are neutralised.
      securityLevel: "strict",
      theme: dark ? "dark" : "neutral",
      fontFamily: cssVar("--writing-font", "Segoe UI Variable Text, sans-serif"),
      flowchart: { htmlLabels: false, useMaxWidth: true },
      sequence: { useMaxWidth: true },
    });
    mermaidTheme = dark;
  }
  return mermaid;
}

/** Render a Mermaid diagram to an SVG string, cached by (code, theme). */
export async function renderMermaid(code: string, dark: Dark = isDark()): Promise<string> {
  const key = (dark ? "d:" : "l:") + code;
  const cached = mermaidCache.get(key);
  if (cached !== undefined) return cached;
  let svg: string;
  try {
    const mermaid = await loadMermaid(dark);
    const id = "md-mermaid-" + (++mermaidSerial);
    const { svg: rendered } = await mermaid.render(id, code);
    svg = rendered;
  } catch (error) {
    svg = `<span class="md-render-error">${escapeHtml(String((error as Error)?.message ?? error).split("\n")[0] ?? "Mermaid error")}</span>`;
  }
  if (mermaidCache.size > 200) mermaidCache.clear();
  mermaidCache.set(key, svg);
  return svg;
}

/* ------------------------------------------------------------------ ECharts */

type EChartsModule = typeof import("echarts/core");
let echartsPromise: Promise<EChartsModule> | null = null;

async function loadECharts() {
  echartsPromise ??= (async () => {
    const [
      core,
      { LineChart, BarChart, PieChart, ScatterChart },
      { GridComponent, TooltipComponent, LegendComponent, TitleComponent },
      { CanvasRenderer },
    ] = await Promise.all([
      import("echarts/core"),
      import("echarts/charts"),
      import("echarts/components"),
      import("echarts/renderers"),
    ]);
    core.use([
      LineChart, BarChart, PieChart, ScatterChart,
      GridComponent, TooltipComponent, LegendComponent, TitleComponent,
      CanvasRenderer,
    ]);
    return core;
  })();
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

const CHART_COLORS = ["#9e4c33", "#4e9061", "#3f7cac", "#ae6e1c", "#7a5ea8", "#b5495b", "#2f8f83", "#8a6d3b"];

function asArray(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

/**
 * Translate the simplified `{ type, title, labels/x, series|datasets }` shape that AI tools
 * tend to emit into a full ECharts option with smooth curves and a hover tooltip.
 */
export function simpleChartToOption(input: SimpleChart, dark: Dark): Record<string, unknown> {
  const colors = palette(dark);
  const type = input.type === "bar" || input.type === "pie" || input.type === "scatter" ? input.type : "line";
  const raw = asArray(input.series).length ? asArray(input.series) : asArray(input.datasets);
  const categories = asArray(input.labels).length ? asArray(input.labels) : asArray(input.x);
  const unit = typeof input.unit === "string" ? input.unit : "";
  const series = raw.map((entry, index) => {
    const item = (entry ?? {}) as SimpleSeries;
    const name = item.label ?? item.name ?? "系列 " + (index + 1);
    const data = asArray(item.data);
    const color = CHART_COLORS[index % CHART_COLORS.length]!;
    if (type === "pie") {
      return { name, type: "pie", radius: ["42%", "68%"], center: ["50%", "54%"], itemStyle: { borderColor: colors.canvas, borderWidth: 2 }, label: { color: colors.ink }, data };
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
    color: CHART_COLORS,
    title: input.title
      ? { text: input.title, left: "center", textStyle: { color: colors.ink, fontSize: 14, fontWeight: 600 } }
      : undefined,
    tooltip: {
      trigger: type === "pie" ? "item" : "axis",
      backgroundColor: colors.canvas,
      borderColor: colors.line,
      textStyle: { color: colors.ink, fontSize: 12 },
      valueFormatter: unit ? (value: unknown) => `${value}${unit}` : undefined,
    },
    legend: { top: input.title ? 30 : 6, textStyle: { color: colors.muted, fontSize: 12 }, type: "scroll" },
    grid: { left: 12, right: 16, top: input.title ? 62 : 38, bottom: 12, containLabel: true },
    xAxis: type === "pie" ? undefined : {
      type: "category", data: categories, boundaryGap: type === "bar",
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
function themeEChartsOption(option: Record<string, unknown>, dark: Dark) {
  const colors = palette(dark);
  return {
    backgroundColor: "transparent",
    color: CHART_COLORS,
    textStyle: { color: colors.ink },
    ...option,
    tooltip: {
      backgroundColor: colors.canvas,
      borderColor: colors.line,
      textStyle: { color: colors.ink, fontSize: 12 },
      ...(option.tooltip as object | undefined),
    },
  };
}

export interface ChartHandle {
  /** Re-render when the code or theme changes. */
  update(code: string, dark: Dark): void;
  dispose(): void;
}

/**
 * Mount a chart into `container`. Returns a handle that owns the instance, the ResizeObserver
 * and the pending render, so callers can dispose everything in one call.
 */
export function mountChart(container: HTMLElement, lang: ChartLang, code: string, dark: Dark = isDark()): ChartHandle {
  let instance: { setOption(option: unknown, notMerge?: boolean): void; resize(): void; dispose(): void } | null = null;
  let disposed = false;
  let generation = 0;
  const observer = new ResizeObserver(() => instance?.resize());
  observer.observe(container);

  const fail = (message: string) => {
    container.textContent = "";
    const box = document.createElement("span");
    box.className = "md-render-error";
    box.textContent = message;
    container.append(box);
  };

  const update = (next: string, nextDark: Dark) => {
    const ticket = ++generation;
    let option: Record<string, unknown>;
    try {
      const parsed: unknown = JSON.parse(next);
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error("expected a JSON object");
      option = lang === "chart"
        ? simpleChartToOption(parsed as SimpleChart, nextDark)
        : themeEChartsOption(parsed as Record<string, unknown>, nextDark);
    } catch (error) {
      fail("图表配置解析失败：" + String((error as Error)?.message ?? error));
      return;
    }
    void loadECharts().then(echarts => {
      if (disposed || ticket !== generation) return;
      instance ??= echarts.init(container, undefined, { renderer: "canvas" });
      instance.setOption(option, true);
      instance.resize();
    }).catch(error => {
      if (!disposed && ticket === generation) fail("图表库加载失败：" + String((error as Error)?.message ?? error));
    });
  };

  update(code, dark);

  return {
    update(next: string, nextDark: Dark) {
      if (disposed) return;
      update(next, nextDark);
    },
    dispose() {
      disposed = true;
      observer.disconnect();
      instance?.dispose();
      instance = null;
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
