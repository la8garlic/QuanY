/**
 * Acceptance checks for the literal find index, runnable without a test framework:
 *
 *   node --test --experimental-transform-types ui/literal-index.check.ts
 *
 * `LiteralIndex` backs the find bar: it counts literal matches and walks forwards and backwards
 * from a caret position, wrapping once at the end of the document. The tests below pin the
 * positions it reports against positions computed the slow, obvious way with `indexOf`, so a
 * green run means the index really agrees with a plain scan — including on documents large
 * enough to be split into several tree nodes.
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import { Text } from "@codemirror/state";
import { LiteralIndex } from "./literal-index.ts";

/** A CodeMirror document holding exactly `body`; `Text.of` joins the lines with "\n". */
function doc(body: string): Text {
  return Text.of(body.split("\n"));
}

/** Every non-overlapping literal match offset, the obvious way. */
function offsets(body: string, query: string): number[] {
  const found: number[] = [];
  for (let at = body.indexOf(query); at >= 0; at = body.indexOf(query, at + query.length)) found.push(at);
  return found;
}

/** Applies index edits to a plain string, so a replacement can be checked without CodeMirror. */
function apply(body: string, edits: { from: number; to: number; insert: string }[]): string {
  let out = "", at = 0;
  for (const edit of edits) {
    out += body.slice(at, edit.from) + edit.insert;
    at = edit.to;
  }
  return out + body.slice(at);
}

/**
 * Asserts `nearest` in both directions against a plain scan, for every interesting edge:
 * the document bounds, each match and the gaps around it.
 */
function assertNavigation(body: string, query: string): void {
  const text = doc(body);
  const index = new LiteralIndex(query);
  const all = offsets(body, query);
  assert.equal(index.count(text), all.length, "count disagrees with a plain scan");

  // With nothing to find there is no position to wrap to, so both directions report -1.
  if (!all.length) {
    for (const edge of [0, body.length, Math.max(0, body.length - 1)]) {
      assert.equal(index.nearest(text, edge, false), -1, "forward from " + edge);
      assert.equal(index.nearest(text, edge, true), -1, "backward from " + edge);
    }
    return;
  }

  const edges = new Set<number>([0, body.length, Math.max(0, body.length - 1)]);
  for (const at of all) for (const edge of [at - 1, at, at + 1]) if (edge >= 0 && edge <= body.length) edges.add(edge);

  for (const edge of edges) {
    const ahead = all.find(at => at >= edge) ?? all[0]!;
    const behind = all.filter(at => at < edge).pop() ?? all[all.length - 1]!;
    assert.equal(index.nearest(text, edge, false), ahead, "forward from " + edge);
    assert.equal(index.nearest(text, edge, true), behind, "backward from " + edge);
  }
}

/* ---------------------------------------------------------------- counting */

test("counts literal matches on one line", () => {
  assert.equal(new LiteralIndex("abc").count(doc("abc abc abc")), 3);
});

test("counts across multiple lines", () => {
  assert.equal(new LiteralIndex("abc").count(doc("abc\nxx\nabc")), 2);
});

test("a query that is absent counts zero", () => {
  const text = doc("zzz");
  const index = new LiteralIndex("abc");
  assert.equal(index.count(text), 0);
  assert.equal(index.nearest(text, 0, false), -1);
  assert.equal(index.nearest(text, 0, true), -1);
});

test("counting is literal, not a regular expression", () => {
  // A regex engine would treat these as metacharacters and match far more.
  assert.equal(new LiteralIndex("a.c").count(doc("abc a.c axc")), 1);
  assert.equal(new LiteralIndex(".*").count(doc("abc .* def")), 1);
  assert.equal(new LiteralIndex("[x]").count(doc("[x] x")), 1);
});

test("an empty query is rejected", () => {
  assert.throws(() => new LiteralIndex(""), RangeError);
});

test("overlapping matches are counted once per non-overlapping step", () => {
  // "aaa" contains "aa" at 0 and at 1; the index advances by the query length, so it sees one.
  const text = doc("aaa");
  const index = new LiteralIndex("aa");
  assert.equal(index.count(text), 1);
  assert.equal(index.nearest(text, 0, false), 0);
  assert.equal(index.nearest(text, 0, true), 0);
});

/* ---------------------------------------------------------------- navigation */

test("walks forwards and backwards through one line", () => {
  const text = doc("abc abc abc");
  const index = new LiteralIndex("abc");
  assert.equal(index.nearest(text, 0, false), 0);
  assert.equal(index.nearest(text, 1, false), 4);
  assert.equal(index.nearest(text, 4, false), 4);
  assert.equal(index.nearest(text, 8, false), 8);
  // Past the last match the scan wraps to the first one.
  assert.equal(index.nearest(text, 11, false), 0);
  assert.equal(index.nearest(text, 1, true), 0);
  assert.equal(index.nearest(text, 8, true), 4);
  assert.equal(index.nearest(text, 11, true), 8);
  // Before the first match the backward scan wraps to the last one.
  assert.equal(index.nearest(text, 0, true), 8);
});

test("a match never crosses the newline between two tree nodes", () => {
  // The find bar only accepts single-line queries, and the index counts per node: a newline that
  // separates two tree nodes is not part of either child's text, so a query cannot span it.
  const body = Array.from({ length: 400 }, () => "abc").join("\n");
  const text = doc(body);
  const nodes = text.children?.length ?? 0;
  assert.ok(nodes > 1, "expected the document to be split into several nodes");

  // Every line matches on its own.
  assert.equal(new LiteralIndex("abc").count(text), 400);

  // "c\na" needs the newline between two lines. It is found everywhere except across the
  // `nodes - 1` boundaries between tree nodes.
  assert.equal(new LiteralIndex("c\na").count(text), 399 - (nodes - 1));
});

test("boundary positions report the neighbouring match", () => {
  const body = "abc\nxx\nabc";
  const text = doc(body);
  const index = new LiteralIndex("abc");
  // Offsets 0 and 7. An edge sitting exactly on a match reports that match going forward,
  // and the previous one going backward.
  assert.equal(index.nearest(text, 0, false), 0);
  assert.equal(index.nearest(text, 0, true), 7);
  assert.equal(index.nearest(text, 7, false), 7);
  assert.equal(index.nearest(text, 7, true), 0);
  // Just inside the first match the forward scan skips to the second.
  assert.equal(index.nearest(text, 1, false), 7);
  assert.equal(index.nearest(text, 1, true), 0);
  // The very end of the document wraps forwards, and reports the last match backwards.
  assert.equal(index.nearest(text, body.length, false), 0);
  assert.equal(index.nearest(text, body.length, true), 7);
});

test("every edge agrees with a plain scan", () => {
  assertNavigation("abc abc abc", "abc");
  assertNavigation("abc\nxx\nabc", "abc");
  assertNavigation("泉涌 泉涌\n泉涌", "泉涌");
  assertNavigation("no match at all", "zzz");
});

/* ---------------------------------------------------------------- documents with several tree nodes */

test("navigation across tree nodes agrees with a plain scan", () => {
  // Long enough that CodeMirror splits the document into several nodes, which is what the
  // per-node anchors and the tree walk in `seek` exist for.
  const body = Array.from({ length: 400 }, (_, i) => (i % 3 === 0 ? "row " + i + " abc tail" : "row " + i + " filler")).join("\n");
  const text = doc(body);
  assert.ok((text.children?.length ?? 0) > 1, "expected the document to be split into several nodes");

  const index = new LiteralIndex("abc");
  const all = offsets(body, "abc");
  assert.equal(index.count(text), all.length);
  assert.equal(all.length, 134);

  // Spot-check the ends plus a few interior positions rather than all 134 matches.
  assert.equal(index.nearest(text, 0, false), all[0]);
  assert.equal(index.nearest(text, 0, true), all[all.length - 1]);
  assert.equal(index.nearest(text, all[1]!, false), all[1]);
  assert.equal(index.nearest(text, all[1]!, true), all[0]);
  assert.equal(index.nearest(text, all[50]!, false), all[50]);
  assert.equal(index.nearest(text, all[50]!, true), all[49]);
  assert.equal(index.nearest(text, all[all.length - 1]!, false), all[all.length - 1]);
  assert.equal(index.nearest(text, body.length, false), all[0]);
  assert.equal(index.nearest(text, body.length, true), all[all.length - 1]);
});

test("a sparse document exercises the anchor replay", () => {
  // Matches more than `stride` apart, so `seek` has to replay forwards from the nearest anchor.
  const body = Array.from({ length: 700 }, (_, i) => (i % 150 === 0 ? "needle " + i : "filler " + i)).join("\n");
  const text = doc(body);
  const index = new LiteralIndex("needle");
  const all = offsets(body, "needle");
  assert.equal(index.count(text), all.length);
  assert.ok(all.length > 1);
  for (const at of all) {
    assert.equal(index.nearest(text, at, false), at);
    assert.equal(index.nearest(text, at + 1, true), at);
  }
});

/* ---------------------------------------------------------------- case folding */

test("case is ignored by default and respected on request", () => {
  const text = doc("ABC abc AbC\nabc");
  assert.equal(new LiteralIndex("abc").count(text), 4);
  assert.equal(new LiteralIndex("abc", false).count(text), 4);
  assert.equal(new LiteralIndex("abc", true).count(text), 2);

  // Offsets are those of the document, not of a lowercased copy.
  assert.deepEqual(new LiteralIndex("abc").matchesIn(text, 0, text.length), [0, 4, 8, 12]);
  assert.deepEqual(new LiteralIndex("abc", true).matchesIn(text, 0, text.length), [4, 12]);
  assert.equal(new LiteralIndex("abc").nearest(text, 1, false), 4);
  assert.equal(new LiteralIndex("abc").nearest(text, 1, true), 0);
});

test("a leaf whose lowercase changes length still reports document offsets", () => {
  // "İ" lowercases to two UTF-16 units, so the folded copy of this leaf cannot be searched by
  // offset; the index has to fall back to a case-insensitive regex on the original text.
  const body = "İİİ abc ABC";
  assert.notEqual(body.toLowerCase().length, body.length);
  const text = doc(body);
  const index = new LiteralIndex("abc");
  assert.equal(index.count(text), 2);
  assert.equal(index.nearest(text, 0, false), 4);
  assert.equal(index.nearest(text, 5, true), 4);
  assert.equal(index.nearest(text, 9, true), 8);
  assert.equal(index.nearest(text, 9, false), 4);
  assert.equal(apply(body, index.replacements(text, "x")), "İİİ x x");
});

test("a query whose own lowercase changes length is searched literally", () => {
  const body = "İstanbul İzmir";
  const index = new LiteralIndex("İ");
  assert.equal(index.count(doc(body)), 2);
  assert.deepEqual(index.matchesIn(doc(body), 0, body.length), [0, 9]);
  assert.equal(index.nearest(doc(body), 1, false), 9);
});

/* ---------------------------------------------------------------- replacement */

test("replace all rewrites every match of a case-insensitive query", () => {
  const body = "Abc abc ABC";
  const text = doc(body);
  assert.equal(apply(body, new LiteralIndex("abc").replacements(text, "X")), "X X X");
  assert.equal(apply(body, new LiteralIndex("abc", true).replacements(text, "X")), "Abc X ABC");
  // Replacing a match with itself is a no-op only when the search is exact.
  assert.deepEqual(new LiteralIndex("abc", true).replacements(text, "abc"), []);
  assert.equal(apply(body, new LiteralIndex("abc").replacements(text, "abc")), "abc abc abc");
});

test("replace all keeps untouched text between far-apart matches", () => {
  const body = "abc " + "x".repeat(600) + " abc";
  const edits = new LiteralIndex("abc").replacements(doc(body), "Y");
  assert.ok(edits.length >= 2, "far-apart matches must not be merged into one edit");
  assert.equal(apply(body, edits), "Y " + "x".repeat(600) + " Y");
});

/* ---------------------------------------------------------------- ranges */

test("matchesIn and rank only look at the requested range", () => {
  const body = "abc\nxx abc\nabc";
  const text = doc(body);
  const index = new LiteralIndex("abc");
  assert.deepEqual(index.matchesIn(text, 0, body.length), [0, 7, 11]);
  assert.deepEqual(index.matchesIn(text, 4, body.length), [7, 11]);
  assert.deepEqual(index.matchesIn(text, 0, 7), [0]);
  // rank counts the matches that start before a position.
  assert.equal(index.rank(text, 0), 0);
  assert.equal(index.rank(text, 1), 1);
  assert.equal(index.rank(text, 7), 1);
  assert.equal(index.rank(text, 8), 2);
  assert.equal(index.rank(text, body.length), 3);
});
