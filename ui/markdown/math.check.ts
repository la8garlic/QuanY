import assert from "node:assert/strict";
import { test } from "node:test";
import { mathSpans } from "./math.ts";

test("mathSpans parses inline and display math and respects escapes", () => {
  const src = String.raw`Inline $x + y$ and escaped \$not\$ and display $$a^2 + b^2$$ end.`;
  const spans = [...mathSpans(src)];
  assert.deepEqual(spans, [
    { from: 7, to: 14, tex: "x + y", display: false },
    { from: 47, to: 60, tex: "a^2 + b^2", display: true },
  ]);
});

test("mathSpans handles currency signs and unmatched $ before digits in linear time", () => {
  const manyDollars = Array.from({ length: 10_000 }, (_, i) => `$${i + 1}`).join(" ");
  const start = performance.now();
  const spans = [...mathSpans(manyDollars + " and $x$")];
  const elapsed = performance.now() - start;
  assert.equal(spans.length, 1);
  assert.equal(spans[0]!.tex, "x");
  assert.ok(elapsed < 100, `expected linear scan (<100ms), took ${elapsed}ms`);
});

test("mathSpans handles unclosed $$ without skipping later inline math", () => {
  const spans = [...mathSpans("$$ unclosed\ninline $a+b$ here")];
  assert.deepEqual(spans, [{ from: 19, to: 24, tex: "a+b", display: false }]);
});
