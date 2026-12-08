import assert from "node:assert/strict";
import { test } from "node:test";
import { EditorState } from "@codemirror/state";
import "./test-hooks.mjs";

const { FindSession, expandReplacement } = await import("./find.ts");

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
  h.state();
  const hPast = makeFindView(many, 5000);
  // Move cursor to offset 100_002 (past the 100,000th match).
  (hPast as { find: InstanceType<typeof FindSession> }).find.count("a", true);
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
