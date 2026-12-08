import assert from "node:assert/strict";
import { test } from "node:test";
import "../test-hooks.mjs";

(globalThis as Record<string, unknown>).window = {
  __TAURI__: {
    core: { invoke: async () => null, Channel: class {} },
    webviewWindow: { getCurrentWebviewWindow: () => ({ label: "main", listen: async () => () => {} }) },
  },
};
(globalThis as Record<string, unknown>).document = {
  documentElement: { dataset: {} },
};
(globalThis as Record<string, unknown>).getComputedStyle = () => ({
  getPropertyValue: () => "",
});

const { sanitizeEChartsOption, simpleChartToOption } = await import("./renderers.ts");

test("sanitizeEChartsOption strips all unsafe DOM/redirect/base/media keys recursively", () => {
  const malicious = JSON.parse(`{
    "title": { "text": "Safe", "link": "https://evil.example", "sublink": "javascript:alert(1)" },
    "tooltip": {
      "trigger": "axis",
      "formatter": "<img src=x onerror=alert(1)>",
      "extraCssText": "position:fixed;inset:0",
      "renderMode": "html",
      "className": "evil-overlay",
      "appendTo": "body",
      "appendToBody": true
    },
    "graphic": [{ "type": "text", "content": "<div>xss</div>" }],
    "media": [{ "query": {}, "option": { "tooltip": { "formatter": "xss" } } }],
    "baseOption": { "tooltip": { "formatter": "xss" } },
    "series": [{ "type": "bar", "data": [{ "value": 1, "tooltip": { "formatter": "xss" } }] }],
    "__proto__": { "polluted": true }
  }`);

  const clean = sanitizeEChartsOption(malicious) as Record<string, unknown>;
  assert.equal(Object.prototype.hasOwnProperty.call(clean, "__proto__"), false);
  assert.equal(Object.prototype.hasOwnProperty.call(clean, "media"), false);
  assert.equal(Object.prototype.hasOwnProperty.call(clean, "baseOption"), false);

  const title = clean.title as Record<string, unknown>;
  assert.equal(title.text, "Safe");
  assert.equal("link" in title, false);
  assert.equal("sublink" in title, false);

  const tooltip = clean.tooltip as Record<string, unknown>;
  assert.equal(tooltip.trigger, "axis");
  for (const key of ["formatter", "extraCssText", "renderMode", "className", "appendTo", "appendToBody"]) {
    assert.equal(key in tooltip, false, `${key} should be stripped`);
  }

  const graphic = clean.graphic as Record<string, unknown>[];
  assert.equal("content" in graphic[0]!, false);

  const series = clean.series as { data: { value: number; tooltip: Record<string, unknown> }[] }[];
  assert.equal(series[0]!.data[0]!.value, 1);
  assert.equal("formatter" in series[0]!.data[0]!.tooltip, false);
});

test("simpleChartToOption sanitizes nested untrusted properties while keeping richText tooltip", () => {
  const option = simpleChartToOption({
    type: "bar",
    title: "Sales",
    labels: ["Q1", "Q2"],
    series: [{
      name: "Revenue",
      data: [{ value: 10, tooltip: { formatter: "<img onerror=alert(1)>", renderMode: "html" } }],
    }],
  } as never, "paper|light|1");

  const tooltip = option.tooltip as Record<string, unknown>;
  assert.equal(tooltip.renderMode, "richText");

  const series = option.series as { data: { value: number; tooltip: Record<string, unknown> }[] }[];
  assert.equal("formatter" in series[0]!.data[0]!.tooltip, false);
  assert.equal("renderMode" in series[0]!.data[0]!.tooltip, false);
});
