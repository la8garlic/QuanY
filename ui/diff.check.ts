/**
 * Acceptance checks for the remote synchronisation diff, runnable without a test framework:
 *
 *   node --test ui/diff.check.ts
 *
 * `snapshotDiff` promises the smallest `ChangeSet` that turns one snapshot into the next. The
 * contract that matters to the editor is the round trip: applying the change set to the old text
 * must reproduce the new text exactly, character for character, so the caret and the visual
 * locator survive. Every case below asserts that round trip rather than the internal shape.
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import { Text } from "@codemirror/state";
import { snapshotDiff } from "./diff.ts";

/** A CodeMirror document holding exactly `body`; `Text.of` joins the lines with "\n". */
function doc(body: string): Text {
  return Text.of(body.split("\n"));
}

/** Runs the real diff and applies it back to the original text, the way remote sync does. */
function roundTrip(before: string, after: string): string {
  const from = doc(before);
  return snapshotDiff(from, doc(after)).apply(from).toString();
}

/** Asserts the diff reproduces `after` exactly, and that the change set is not a no-op. */
function assertDiff(before: string, after: string): void {
  assert.equal(roundTrip(before, after), after);
  assert.equal(snapshotDiff(doc(before), doc(after)).empty, before === after);
}

/* ---------------------------------------------------------------- identical text */

test("identical text produces an empty change set", () => {
  const body = "第一行\n第二行\n第三行";
  const changes = snapshotDiff(doc(body), doc(body));
  assert.equal(changes.empty, true);
  assert.equal(roundTrip(body, body), body);
});

/* ---------------------------------------------------------------- single-line edits */

test("inserting one line round-trips", () => {
  assertDiff("a\nb\nc", "a\nX\nb\nc");
});

test("deleting one line round-trips", () => {
  assertDiff("a\nX\nb\nc", "a\nb\nc");
});

test("editing inside one line round-trips", () => {
  assertDiff("a\nb\nc", "a\nB!\nc");
});

test("appending and dropping the final line round-trips", () => {
  assertDiff("a\nb", "a\nb\nc");
  assertDiff("a\nb\nc", "a\nb");
});

test("prepending a line round-trips", () => {
  assertDiff("a\nb", "z\na\nb");
});

test("emptying and filling a document round-trips", () => {
  assertDiff("", "hello");
  assertDiff("hello", "");
});

/* ---------------------------------------------------------------- disjoint edits */

test("two edits far apart stay independent", () => {
  const before = ["l1", "l2", "l3", "l4", "l5", "l6", "l7", "l8"].join("\n");
  const after = ["l1", "CHANGED2", "l3", "l4", "l5", "CHANGED6", "l7", "l8"].join("\n");
  assertDiff(before, after);

  // The untouched middle lines must not be dragged into a single replacement block, which is
  // exactly the regression the line-level diff exists to prevent.
  const changes = snapshotDiff(doc(before), doc(after));
  let edits = 0;
  changes.iterChanges(() => { edits++; });
  assert.equal(edits, 2);
});

test("edits at both ends of a long document round-trip", () => {
  const before = Array.from({ length: 400 }, (_, i) => "line " + i).join("\n");
  const after = ["FIRST", ...Array.from({ length: 398 }, (_, i) => "line " + (i + 1)), "LAST"].join("\n");
  assertDiff(before, after);
});

test("a full rewrite round-trips", () => {
  assertDiff("a\nb\nc", "x\ny\nz");
});

/* ---------------------------------------------------------------- CJK and surrogate pairs */

test("Chinese text round-trips", () => {
  assertDiff("泉涌编辑器\n第二行", "泉涌编辑器改\n第二行");
});

test("replacing one emoji with another round-trips", () => {
  // Both are surrogate pairs, so a naive UTF-16 trim could split one in half.
  assertDiff("表情 😀 结束", "表情 😁 结束");
});

test("adding and removing an emoji round-trips", () => {
  assertDiff("行一 😀", "行一 😀😀");
  assertDiff("行一 😀😀", "行一 😀");
});

test("an emoji between ASCII characters round-trips", () => {
  assertDiff("a😀b", "a🤖b");
});

test("mixed CJK and emoji edits round-trip", () => {
  assertDiff(
    "第一行 😀\n第二行 泉涌\n第三行",
    "第一行 😁\n第二行 泉涌改\n第三行新增",
  );
});

test("an emoji edit never leaves a lone surrogate behind", () => {
  const before = "表情 😀 结束";
  const after = "表情 😁 结束";
  const result = roundTrip(before, after);
  assert.equal(result, after);
  for (let i = 0; i < result.length; i++) {
    const code = result.charCodeAt(i);
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = result.charCodeAt(i + 1);
      assert.ok(next >= 0xdc00 && next <= 0xdfff, "high surrogate at " + i + " has no low surrogate");
      i++;
    } else {
      assert.ok(!(code >= 0xdc00 && code <= 0xdfff), "unpaired low surrogate at " + i);
    }
  }
});

/* ---------------------------------------------------------------- larger documents */

test("a document large enough to split into tree nodes round-trips", () => {
  const before = Array.from({ length: 600 }, (_, i) => "row " + i + " 泉涌 😀").join("\n");
  const after = before.replace("row 0 泉涌 😀", "row 0 泉涌改 😁").replace("row 599 泉涌 😀", "row 599 泉涌改 😁");
  assert.notEqual(before, after);
  assertDiff(before, after);
});
