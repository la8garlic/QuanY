import assert from "node:assert/strict";
import { test } from "node:test";
import { EditorState } from "@codemirror/state";
import "./test-hooks.mjs";

const { FindSession, expandReplacement, findRanges } = await import("./find.ts");

function makeFindView(doc: string, budgetMs = 150) {
  let state = EditorState.create({ doc });
  const view = {
    get state() { return state; },
    dispatch(spec: Record<string, unknown>) {
      state = state.update(spec as never).state;
    },
  };
  const find = new FindSession(view as never, budgetMs);
  return {
    find,
    state: () => state,
    text: () => state.doc.toString(),
    selection: () => [state.selection.main.from, state.selection.main.to],
    select: (from: number, to = from) => view.dispatch({ selection: { anchor: from, head: to } }),
  };
}

test("expandReplacement follows standard JS replacement semantics", () => {
  const { state } = makeFindView("prefix alpha123 suffix");
  const doc = state().doc;
  const m = {
    from: 7,
    to: 15,
    text: "alpha123",
    groups: ["alpha", undefined],
    named: { word: "alpha", opt: undefined },
    hasNamed: true,
  };
  assert.equal(expandReplacement(m, "$$", doc), "$");
  assert.equal(expandReplacement(m, "$&", doc), "alpha123");
  assert.equal(expandReplacement(m, "$`", doc), "prefix ");
  assert.equal(expandReplacement(m, "$'", doc), " suffix");
  assert.equal(expandReplacement(m, "$1", doc), "alpha");
  assert.equal(expandReplacement(m, "$2", doc), "");
  assert.equal(expandReplacement(m, "$12", doc), "alpha2");
  assert.equal(expandReplacement(m, "$0", doc), "$0");
  assert.equal(expandReplacement(m, "$9", doc), "$9");
  assert.equal(expandReplacement(m, "$<word>-$<opt>-$<missing>", doc), "alpha--");

  const noNamed = { ...m, named: {}, hasNamed: false };
  assert.equal(expandReplacement(noNamed, "$<word>", doc), "$<word>");
});

test("regex mode supports multiline ^ and $ and replace all", () => {
  const h = makeFindView("one\ntwo\nthree");
  assert.equal(h.find.count("^\\w+$", true), 3);
  h.find.replace("^(\\w+)$", "[$1]", true, true);
  assert.equal(h.text(), "[one]\n[two]\n[three]");
});

test("zero-width matches advance safely without infinite loops or splitting surrogate pairs", () => {
  const h = makeFindView("😀\n😀");
  assert.equal(h.find.count("^", true), 2);

  // Move forward and backward across zero-width matches without getting stuck
  h.find.move("^", false, true);
  assert.deepEqual(h.selection(), [3, 3]);
  h.find.move("^", false, true);
  assert.deepEqual(h.selection(), [0, 0]);
  h.find.move("^", true, true);
  assert.deepEqual(h.selection(), [3, 3]);

  // Replace all zero-width ^ markers without corrupting UTF-16 surrogate pairs
  h.find.replace("^", "> ", true, true);
  assert.equal(h.text(), "> 😀\n> 😀");
});

test("time-budget guard sets regexTimedOut and refuses partial replace all", () => {
  const lines = Array.from({ length: 200 }, (_, i) => `line ${i}`).join("\n");
  // Zero-ms budget triggers timeout cleanly across lines without freezing
  const h = makeFindView(lines, -1);
  h.find.count("\\w+", true);
  assert.equal(h.find.regexTimedOut, true);
  h.find.replace("\\w+", "X", true, true);
  assert.equal(h.text(), lines);
});

test("100k match cap sets regexTruncated only at 100,001+ and refuses silent wrap-around replace", () => {
  const exact99999 = "a".repeat(99_999);
  const h99999 = makeFindView(exact99999, 5000);
  assert.equal(h99999.find.count("a", true), 99_999);
  assert.equal(h99999.find.regexTruncated, false);

  const exact100k = "a".repeat(100_000);
  const h100k = makeFindView(exact100k, 5000);
  assert.equal(h100k.find.count("a", true), 100_000);
  assert.equal(h100k.find.regexTruncated, false);
  h100k.find.replace("a", "b", true, true);
  assert.equal(h100k.text(), "b".repeat(100_000));

  const many = "a".repeat(100_005);
  const h = makeFindView(many, 5000);
  const count = h.find.count("a", true);
  assert.equal(count, 100_000);
  assert.equal(h.find.regexTruncated, true);
  h.find.replace("a", "b", true, true);
  assert.equal(h.text(), many);

  // Single-step replace when cursor is past the 100,000th match must not wrap to matches[0].
  const pastView = {
    state: EditorState.create({ doc: many, selection: { anchor: 100_002 } }),
    dispatch(spec: Record<string, unknown>) {
      this.state = this.state.update(spec as never).state;
    },
  };
  const pastFind = new FindSession(pastView as never, 5000);
  assert.equal(pastFind.count("a", true), 100_000);
  assert.equal(pastFind.regexTruncated, true);
  pastFind.replace("a", "X", false, true);
  assert.equal(pastView.state.doc.toString().slice(0, 5), "aaaaa");
});

test("multiline regex forms and inline (?m) modifiers match native RegExp gum semantics", () => {
  const doc = "foo\nbar";
  const multilineMatches = [
    "foo\\nbar",
    "foo\\u000Abar",
    "foo\\u000abar",
    "foo\\u{a}bar",
    "foo\\x0Abar",
    "foo\\x0abar",
    "foo\\cJbar",
    "foo\nbar",
    "foo[\\t-\\v]bar",
    "foo[\\x00-\\x1f]bar",
    "foo(?=\\x0Abar)",
    "(?<=foo\\u000A)bar",
  ];
  for (const pat of multilineMatches) {
    const h = makeFindView(doc);
    assert.equal(h.find.count(pat, true), 1, `expected 1 match for ${JSON.stringify(pat)}`);
  }

  const nonMultilineZero = [
    "(?-m:^bar)",
    "(?-m:foo$)",
    "(?i-m:^BAR)",
  ];
  for (const pat of nonMultilineZero) {
    const h = makeFindView(doc);
    assert.equal(h.find.count(pat, true), 0, `expected 0 matches for ${JSON.stringify(pat)}`);
  }
});

test("the case switch applies to literal and regex searches alike", () => {
  const h = makeFindView("Abc abc ABC");
  assert.equal(h.find.count("abc"), 3);
  assert.equal(h.find.count("abc", { caseSensitive: true }), 1);
  assert.equal(h.find.count("abc", { regex: true }), 3);
  assert.equal(h.find.count("abc", { regex: true, caseSensitive: true }), 1);
  assert.equal(h.find.count("ABC", { regex: true, caseSensitive: true }), 1);
  // The old boolean argument still means "regex", case-insensitively.
  assert.equal(h.find.count("abc", true), 3);
});

test("whole-word matching guards Latin edges and leaves CJK runs alone", () => {
  const h = makeFindView("abc abcd xabc abc_def abc");
  assert.equal(h.find.count("abc"), 5);
  assert.equal(h.find.count("abc", { wholeWord: true }), 2);

  // A CJK neighbour is a boundary for a Latin word…
  const mixed = makeFindView("中文abc中文 abc");
  assert.equal(mixed.find.count("abc", { wholeWord: true }), 2);
  // …while a CJK query inside a CJK run is still found, because Chinese prose has no spaces.
  const cjk = makeFindView("泉涌泉涌 a泉涌泉涌");
  assert.equal(cjk.find.count("泉涌", { wholeWord: true }), 4);

  // Regex mode applies the same guard.
  const re = makeFindView("abc abcd xabc");
  assert.equal(re.find.count("abc", { regex: true, wholeWord: true }), 1);

  // Whole-word hits are navigable: the rejected ones must not become targets.
  const nav = makeFindView("abcd abc");
  nav.find.move("abc", false, { wholeWord: true });
  assert.deepEqual(nav.selection(), [5, 8]);
  nav.find.move("abc", false, { wholeWord: true });
  assert.deepEqual(nav.selection(), [5, 8]);
});

test("a locked selection limits counting, jumping and replacing", () => {
  // "one abc two abc three abc" — the scope covers the first two hits only.
  const body = "one abc two abc three abc";
  const scope = { from: 4, to: 15 };
  const h = makeFindView(body);
  assert.equal(h.find.count("abc", { inSelection: scope }), 2);
  assert.equal(h.find.count("abc"), 3);

  h.find.move("abc", false, { inSelection: scope });
  assert.deepEqual(h.selection(), [4, 7]);
  assert.deepEqual(h.find.currentIndex("abc", { inSelection: scope }), { current: 1, total: 2 });
  h.find.move("abc", false, { inSelection: scope });
  assert.deepEqual(h.selection(), [12, 15]);
  // Wrapping stays inside the scope.
  h.find.move("abc", false, { inSelection: scope });
  assert.deepEqual(h.selection(), [4, 7]);

  h.find.replace("abc", "X", false, { inSelection: scope });
  assert.equal(h.text(), "one X two abc three abc");

  const all = makeFindView(body);
  all.find.replace("abc", "X", true, { inSelection: scope });
  assert.equal(all.text(), "one X two X three abc");
});

test("currentIndex reports the 1-based position of the selection", () => {
  const h = makeFindView("abc x abc y abc");
  assert.deepEqual(h.find.currentIndex("abc"), { current: 0, total: 3 });
  h.find.move("abc", false);
  assert.deepEqual(h.selection(), [0, 3]);
  assert.deepEqual(h.find.currentIndex("abc"), { current: 1, total: 3 });
  h.find.move("abc", false);
  assert.deepEqual(h.find.currentIndex("abc"), { current: 2, total: 3 });
  // A selection that is not exactly one of the matches counts as none.
  h.select(1, 4);
  assert.deepEqual(h.find.currentIndex("abc"), { current: 0, total: 3 });
  // Scoped searches answer through the match list instead of the index.
  h.select(6, 9);
  assert.deepEqual(h.find.currentIndex("abc", { inSelection: { from: 0, to: 20 } }), { current: 2, total: 3 });
});

test("visibleMatches clips to the viewport and caps the list", () => {
  const body = "abc abc\nxx abc\nabc";
  const h = makeFindView(body);
  assert.deepEqual(h.find.visibleMatches("abc", {}, 0, 7), [{ from: 0, to: 3 }, { from: 4, to: 7 }]);
  assert.deepEqual(h.find.visibleMatches("abc", {}, 8, 14), [{ from: 11, to: 14 }]);
  assert.deepEqual(h.find.visibleMatches("abc", {}, 0, 7), [{ from: 0, to: 3 }, { from: 4, to: 7 }]);
  // The scope narrows the viewport further.
  assert.deepEqual(h.find.visibleMatches("abc", { inSelection: { from: 4, to: 20 } }, 0, 7), [{ from: 4, to: 7 }]);
  assert.deepEqual(h.find.visibleMatches("", {}, 0, 20), []);

  const dense = "abc ".repeat(2500);
  const many = makeFindView(dense);
  assert.equal(many.find.visibleMatches("abc", {}, 0, dense.length).length, 2000);
});

test("findRanges enforces its time budget on regex scans", () => {
  const doc = makeFindView("abc ".repeat(200)).state().doc;
  assert.deepEqual(findRanges(doc, "\\w+", { regex: true }, 0, doc.length, -1), []);
  assert.equal(findRanges(doc, "\\w+", { regex: true }, 0, doc.length, 500).length, 200);
});

test("single-step replace adjusts locked selection scope before advancing", () => {
  // Growing replacement shifts the second in-scope hit beyond the original scope.to (15).
  const growLit = makeFindView("one abc two abc three abc");
  growLit.select(4, 7);
  growLit.find.replace("abc", "LONGWORD", false, { inSelection: { from: 4, to: 15 } });
  assert.equal(growLit.text(), "one LONGWORD two abc three abc");
  // Cursor should advance to the second hit ("abc" at [17, 20]), not skip past it.
  assert.deepEqual(growLit.selection(), [17, 20]);

  const growRe = makeFindView("one abc two abc three abc");
  growRe.select(4, 7);
  growRe.find.replace("a..", "LONGWORD", false, { regex: true, inSelection: { from: 4, to: 15 } });
  assert.equal(growRe.text(), "one LONGWORD two abc three abc");
  assert.deepEqual(growRe.selection(), [17, 20]);

  // Shrinking replacement pulls an out-of-scope hit into the original scope.to (16);
  // adjusted scope.to must exclude it.
  const shrinkLit = makeFindView("one abcdef two abcdef");
  shrinkLit.select(4, 10);
  shrinkLit.find.replace("abcdef", "X", false, { inSelection: { from: 4, to: 14 } });
  assert.equal(shrinkLit.text(), "one X two abcdef");
  assert.deepEqual(shrinkLit.selection(), [5, 5]);

  const shrinkRe = makeFindView("one abcdef two abcdef");
  shrinkRe.select(4, 10);
  shrinkRe.find.replace("a\\w+", "X", false, { regex: true, inSelection: { from: 4, to: 14 } });
  assert.equal(shrinkRe.text(), "one X two abcdef");
  assert.deepEqual(shrinkRe.selection(), [5, 5]);
});

test("literal backward search wraps to the last match when wholeWord or inSelection is active", () => {
  const whole = makeFindView("abc mid abc tail xabc");
  whole.find.move("abc", false, { wholeWord: true });
  assert.deepEqual(whole.selection(), [0, 3]);
  // Moving backwards from the first match must wrap to the last whole-word hit (8..11), not stay at 0..3.
  whole.find.move("abc", true, { wholeWord: true });
  assert.deepEqual(whole.selection(), [8, 11]);
  whole.find.move("abc", true, { wholeWord: true });
  assert.deepEqual(whole.selection(), [0, 3]);

  const scoped = makeFindView("abc one abc two abc three abc");
  const scope = { from: 4, to: 20 };
  scoped.find.move("abc", false, { inSelection: scope });
  assert.deepEqual(scoped.selection(), [8, 11]);
  scoped.find.move("abc", true, { inSelection: scope });
  assert.deepEqual(scoped.selection(), [16, 19]);
});

test("regex whole-word matches literal whole-word semantics for CJK and punctuation", () => {
  const cjk = makeFindView("泉涌泉涌 a泉涌泉涌");
  assert.equal(cjk.find.count("泉涌", { regex: true, wholeWord: true }), 4);

  const mixed = makeFindView("中文abc中文 abc xabc");
  assert.equal(mixed.find.count("abc", { regex: true, wholeWord: true }), 2);

  const punct = makeFindView("foo!bar xfoo!bar");
  assert.equal(punct.find.count("foo!", { wholeWord: true }), 1);
  assert.equal(punct.find.count("foo!", { regex: true, wholeWord: true }), 1);

  assert.equal(findRanges(cjk.state().doc, "泉涌", { regex: true, wholeWord: true }, 0, 20).length, 4);
});

test("currentIndex supports zero-width regex matches", () => {
  const h = makeFindView("alpha\nbeta");
  h.select(0, 0);
  assert.deepEqual(h.find.currentIndex("^", { regex: true }), { current: 1, total: 2 });
  h.select(6, 6);
  assert.deepEqual(h.find.currentIndex("^", { regex: true }), { current: 2, total: 2 });
  h.select(2, 2);
  assert.deepEqual(h.find.currentIndex("^", { regex: true }), { current: 0, total: 2 });
});
