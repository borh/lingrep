import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import { EditorState } from "../assets/editor/vendor/codemirror.js";
import { unknownUposValues, updatePatternTree, highlightRangesFromCaptures } from "../assets/editor/pattern-editor.js";

const vendor = `${process.cwd()}/lingrep-web/assets/editor/vendor`;
const { Parser, Language, Query } = await import(`${vendor}/web-tree-sitter.js`);
await Parser.init({ locateFile: (name) => `${vendor}/${name}` });
const parser = new Parser();
const language = await Language.load(`${vendor}/tree-sitter-lingrep.wasm`);
parser.setLanguage(language);
const query = new Query(language, readFileSync(`${vendor}/highlights.scm`, "utf8"));

function highlights(source) {
  const tree = parser.parse(source);
  try {
    assert.equal(tree.rootNode.hasError, false, "fixture must parse without recovery");
    return highlightRangesFromCaptures(query.captures(tree.rootNode));
  } finally {
    tree.delete();
  }
}

const capture = (name, startIndex, endIndex) => ({name, node: {startIndex, endIndex}});

test("every grammar highlight maps to a styled editor class", () => {
  const css = readFileSync("lingrep-web/assets/editor/pattern-editor.css", "utf8");
  const classes = new Set(["pattern-diagnostic-excerpt", "pattern-diagnostic-caret"]);
  for (const name of query.captureNames) {
    const [range] = highlightRangesFromCaptures([capture(name, 0, 1)]);
    assert.ok(range, `unmapped query capture @${name}`);
    classes.add(range.cls);
  }
  for (const cls of classes) {
    assert.match(css, new RegExp(`\\.${cls}(?![\\w-])`), cls);
  }
});

test("highlight spans use tree-sitter (UTF-16) indices verbatim", () => {
  const ranges = highlightRangesFromCaptures([
    capture("entity.name.function", 0, 2), // 猫犬
    capture("keyword", 10, 15),
    capture("not-a-highlight-name", 16, 20), // filtered out
    capture("entity.name.function", 24_000, 24_002),
  ]);
  assert.deepEqual(ranges, [
    { cls: "pattern-definition", start: 0, end: 2 },
    { cls: "pattern-keyword", start: 10, end: 15 },
    { cls: "pattern-definition", start: 24_000, end: 24_002 },
  ]);
});

test("overlapping captures collapse to a single longest-wins cover", () => {
  const ranges = highlightRangesFromCaptures([
    capture("comment", 5, 40), // outer, wins its span
    capture("keyword", 10, 15), // inside the comment, dropped
    capture("operator", 40, 45), // abuts, kept
    capture("property", 42, 43), // inside operator, dropped
  ]);
  assert.deepEqual(ranges, [
    { cls: "pattern-comment", start: 5, end: 40 },
    { cls: "pattern-operator", start: 40, end: 45 },
  ]);
});

test("the seeded grammar file highlights all the way to EOF", () => {
  const source = readFileSync("patterns/discourse/sentence-final-experimental.lx", "utf8");
  const spans = highlights(source);

  const lastEnd = spans.at(-1).end;
  const trailing = source.slice(lastEnd).trim();
  assert.equal(
    trailing,
    "",
    `highlighting stops at position ${lastEnd} of ${source.length}; ` +
      `${trailing.length} chars of the document tail are left unstyled`,
  );

  const identifier = "させる";
  const at = source.indexOf(`${identifier} := `);
  assert.ok(at > 0, "fixture must contain the させる definition");
  const nameSpan = spans.find((span) => span.start === at && span.end === at + identifier.length);
  assert.ok(
    nameSpan && nameSpan.cls === "pattern-definition",
    "a definition name takes priority over a generic identifier",
  );
});

test("token-test syntax is highlighted in the catalog that uses it", () => {
  const source = readFileSync("patterns/argument-structure/double-wo.lx", "utf8");
  const spans = highlights(source);
  // Union coverage, not a single containing span: a reference is captured as
  // two abutting spans, the `@` and the identifier, and demanding one span
  // cover both would fail on a query that is correct.
  const covers = (at, length) =>
    [...Array(length).keys()].every((offset) =>
      spans.some((span) => span.start <= at + offset && span.end > at + offset),
    );

  const negated = source.indexOf("!@double_wo_boundary\n");
  assert.ok(negated > 0, "fixture must negate a test reference");
  assert.ok(covers(negated, 1), "the complement operator `!` is unhighlighted");
  assert.ok(
    covers(negated + 1, "@double_wo_boundary".length),
    "a negated test reference is unhighlighted",
  );

  const bare = source.indexOf("[@double_wo_boundary]");
  assert.ok(bare > 0, "fixture must reference a test bare");
  assert.ok(
    covers(bare + 1, "@double_wo_boundary".length),
    "a bare test reference is unhighlighted",
  );
});

test("grouping parentheses inside a token test are highlighted", () => {
  const source = "pattern grouped := [(upos=NOUN | upos=VERB) & surface=猫].\n";
  const spans = highlights(source);

  for (const bracket of ["(", ")"]) {
    const at = source.indexOf(bracket);
    assert.ok(
      spans.some((span) => span.start <= at && span.end > at),
      `the \`${bracket}\` grouping a token test is unhighlighted`,
    );
  }
});

test("span constraints and tree measurements highlight named layers", () => {
  const source = 'p := (?<a> []) (?<b> []) where span(sudachi.c, $a.head@"P-X" -> $b.whole) measure count(tree(custom.layer).nodes) as $n, tree("custom layer").depth($b) as $d.';
  const ranges = highlights(source);
  for (const [word, cls] of [
    ["span", "pattern-keyword"], ["sudachi.c", "pattern-property"], ["head", "pattern-property"],
    ['"P-X"', "pattern-string"], ["->", "pattern-operator"], ["whole", "pattern-property"],
    ["custom.layer", "pattern-property"], ['"custom layer"', "pattern-string"],
  ]) {
    const start = source.indexOf(word);
    assert.ok(ranges.some(range => range.start === start && range.end === start + word.length && range.cls === cls), word);
  }
});

test("SUD edge terms and deep key projections are highlighted", () => {
  const source = "key: [deep($d.dep.rel)]\np := (?<h> []) (?<d> []) where $h -[comp:aux@!pass]-> $d.";
  const ranges = highlights(source);
  for (const [text, cls] of [["deep", "pattern-keyword"], ["comp:aux@!pass", "pattern-string"]]) {
    const start = source.indexOf(text);
    assert.ok(ranges.some((range) => range.start === start && range.end === start + text.length && range.cls === cls), text);
  }
});

test("annotation bundles and analytical roles highlight their names and keywords", () => {
  const source = 'bundle Light\n slot: "noun"\nend\nuse @Light\noverride slot: none\ninterpret $x as ending {tense: "past"}\nclassify by ending\np := (?<x> []).';
  const ranges = highlights(source);
  const expected = [
    ["bundle", "pattern-keyword"], ["Light", "pattern-definition"], ["slot", "pattern-property"],
    ["end", "pattern-keyword"], ["use", "pattern-keyword"], ["@", "pattern-operator"],
    ["Light", "pattern-variable"], ["override", "pattern-keyword"], ["slot", "pattern-property"],
    ["interpret", "pattern-keyword"], ["$", "pattern-operator"], ["x", "pattern-variable"],
    ["as", "pattern-keyword"], ["ending", "pattern-variable"], ["tense", "pattern-property"],
    ["classify", "pattern-keyword"], ["by", "pattern-keyword"], ["ending", "pattern-variable"],
  ];
  let offset = 0;
  for (const [word, cls] of expected) {
    const start = source.indexOf(word, offset);
    offset = start + word.length;
    assert.ok(ranges.some(range => range.start === start && range.end === offset && range.cls === cls), word);
  }
});

test("constants, numbers, booleans and metadata types are highlighted", () => {
  const source = [
    "defaults\n  skip: none\n  done: true\nend",
    "schema\n  pattern layer: string\nend",
    "policy\n  resolve all by: longest.\nend",
    "rank: 3",
    "p := (?<v> []) where not $v -[*]-> _ measure tree(word).depth($v) as $d.",
  ].join("\n");
  const ranges = highlights(source);
  for (const [text, cls] of [
    ["none", "pattern-constant"], ["true", "pattern-constant"], ["string", "pattern-keyword"],
    ["longest", "pattern-constant"], ["3", "pattern-constant"], ["*", "pattern-constant"],
    ["_", "pattern-constant"], ["word", "pattern-constant"],
  ]) {
    const start = source.indexOf(text);
    assert.ok(ranges.some((range) => range.start === start && range.end === start + text.length && range.cls === cls), text);
  }
});

test("incremental trees and highlights agree with fresh parses after edits", () => {
  let state = EditorState.create({doc: "一 := [lemma ~ /猫/].\n二 := [upos=VERB].\n三 := []."});
  let tree = parser.parse(state.doc.toString());
  let ranges = highlights(state.doc.toString());
  const check = () => {
    const fresh = parser.parse(state.doc.toString());
    assert.equal(tree.rootNode.toString(), fresh.rootNode.toString());
    assert.deepEqual(ranges, highlightRangesFromCaptures(query.captures(fresh.rootNode)));
    fresh.delete();
  };
  check();
  for (const change of [
    s => [{from: 0, insert: "# 🐈\n"}, {from: s.indexOf("VERB"), to: s.indexOf("VERB")+4, insert: "NOUN"}],
    s => ({from: s.indexOf("猫"), to: s.indexOf("猫")+1, insert: "🐈猫"}),
    s => ({from: s.indexOf("/]"), to: s.indexOf("/]")+1}),
    s => ({from: s.indexOf("]"), insert: "/"}),
    s => ({from: 0, to: s.indexOf("二")}),
    s => ({from: s.length, insert: "\n四 := x:[] where span(c, $x[feature in {one,two}])."}),
  ]) {
    const tr = state.update({changes: change(state.doc.toString())});
    state = tr.state;
    const next = updatePatternTree(parser, query, tree, ranges, tr, state.doc.toString());
    tree.delete();
    tree = next.tree;
    ranges = next.spans;
    check();
  }
  tree.delete();
});

test("UPOS lint reads literal set members and skips regex operands", () => {
  const tree = parser.parse("p := [upos=VERBB] [upos=VERB] [upos in {NOUN, Noun}] [upos ~ /V.*/] [lemma=VERBB].");
  assert.equal(tree.rootNode.hasError, false);
  assert.deepEqual(unknownUposValues(tree.rootNode).map(node => node.text), ["VERBB", "Noun"]);
  tree.delete();
});
