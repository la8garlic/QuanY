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
import { inlineLineDiff, snapshotDiff, type InlineSegment } from "./diff.ts";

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

/* ---------------------------------------------------------------- inline character diff */

/** Both segment lists must concatenate back to the exact inputs, whatever the diff decided. */
function assertInline(before: string, after: string) {
  const diff = inlineLineDiff(before, after);
  assert.equal(diff.before.map((segment: InlineSegment) => segment.text).join(""), before);
  assert.equal(diff.after.map((segment: InlineSegment) => segment.text).join(""), after);
  // A removed run only ever appears on the left, an added run only on the right.
  assert.ok(diff.before.every(segment => segment.kind !== "add"), "before carries no additions");
  assert.ok(diff.after.every(segment => segment.kind !== "remove"), "after carries no removals");
  for (const segments of [diff.before, diff.after]) {
    assert.ok(segments.every(segment => segment.text.length > 0), "no empty runs");
    for (let index = 1; index < segments.length; index++) {
      assert.notEqual(segments[index]!.kind, segments[index - 1]!.kind, "runs of one kind are merged");
    }
  }
  return diff;
}

test("a one-character edit inside a long Chinese paragraph stays a single run", () => {
  const before = "泉涌编辑器把一段很长的中文段落保存下来，然后在第二天的清晨重新打开它，继续往下写。";
  const after = "泉涌编辑器把一段很长的中文段落保存下来，然后在第三天的清晨重新打开它，继续往下写。";
  const diff = assertInline(before, after);
  // Only "二" -> "三" moved, so each side carries exactly one changed run of one character.
  assert.deepEqual(diff.before.filter(segment => segment.kind === "remove").map(segment => segment.text), ["二"]);
  assert.deepEqual(diff.after.filter(segment => segment.kind === "add").map(segment => segment.text), ["三"]);
  assert.ok(diff.before.some(segment => segment.kind === "same" && segment.text.length > 20));
});

test("an emoji replaced by another never splits a surrogate pair", () => {
  for (const [before, after] of [
    ["表情 😀 结束", "表情 😁 结束"],
    ["a😀b", "a🤖b"],
    ["行一 😀整段文字保持不变，只有表情不同", "行一 😁整段文字保持不变，只有表情不同"],
  ] as const) {
    const diff = assertInline(before, after);
    for (const segments of [diff.before, diff.after]) {
      for (const segment of segments) {
        const text = segment.text;
        for (let index = 0; index < text.length; index++) {
          const code = text.charCodeAt(index);
          if (code >= 0xd800 && code <= 0xdbff) {
            const next = text.charCodeAt(index + 1);
            assert.ok(next >= 0xdc00 && next <= 0xdfff, "high surrogate keeps its partner");
            index++;
          } else {
            assert.ok(!(code >= 0xdc00 && code <= 0xdfff), "no lone low surrogate");
          }
        }
      }
    }
    // The changed emoji is isolated, so the surrounding text is one unchanged run on each side.
    assert.ok(diff.before.filter(segment => segment.kind === "remove").length <= 1);
  }
});

test("pure insertions and pure deletions keep the untouched side whole", () => {
  const added = assertInline("第一行正文", "第一行正文，插入的一句话");
  assert.deepEqual(added.before.map(segment => segment.kind), ["same"]);
  assert.deepEqual(added.after, [
    { kind: "same", text: "第一行正文" },
    { kind: "add", text: "，插入的一句话" },
  ]);

  const removed = assertInline("第一行正文，删掉的一句话", "第一行正文");
  assert.deepEqual(removed.after.map(segment => segment.kind), ["same"]);
  assert.deepEqual(removed.before, [
    { kind: "same", text: "第一行正文" },
    { kind: "remove", text: "，删掉的一句话" },
  ]);

  // Empty side, and identical text.
  assert.deepEqual(inlineLineDiff("", ""), { before: [], after: [] });
  assert.deepEqual(inlineLineDiff("", "新"), {
    before: [], after: [{ kind: "add", text: "新" }],
  });
  const identical = assertInline("一字不改", "一字不改");
  assert.deepEqual(identical.before, [{ kind: "same", text: "一字不改" }]);
});

test("an over-long line pair falls back to one replaced middle without stalling", () => {
  // The trimmed middles are 1200 characters together, past the 1024 budget, so no Myers runs.
  const before = "甲".repeat(600) + "乙".repeat(600) + "尾";
  const after = "甲".repeat(600) + "丙".repeat(600) + "尾";
  const started = Date.now();
  const diff = assertInline(before, after);
  assert.ok(Date.now() - started < 500, "the fallback stays fast");
  assert.deepEqual(diff.before, [
    { kind: "same", text: "甲".repeat(600) },
    { kind: "remove", text: "乙".repeat(600) },
    { kind: "same", text: "尾" },
  ]);
  assert.deepEqual(diff.after, [
    { kind: "same", text: "甲".repeat(600) },
    { kind: "add", text: "丙".repeat(600) },
    { kind: "same", text: "尾" },
  ]);
});
