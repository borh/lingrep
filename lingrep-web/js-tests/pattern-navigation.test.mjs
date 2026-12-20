import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { PATTERN_NAVIGATION_QUERY, navigationTarget, outlineEntries, patternCompletionContext, patternCompletionOptions, patternNavigationIndex } from "../assets/editor/pattern-editor.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const vendor = path.join(here, "../assets/editor/vendor");
const repo = path.join(here, "../..");

async function navigateSource(source) {
  const { Parser, Language, Query } = await import(path.join(vendor, "web-tree-sitter.js"));
  await Parser.init({ locateFile: () => path.join(vendor, "web-tree-sitter.wasm") });
  const language = await Language.load(path.join(vendor, "tree-sitter-lingrep.wasm"));
  const parser = new Parser();
  parser.setLanguage(language);
  const tree = parser.parse(source);
  const query = new Query(language, PATTERN_NAVIGATION_QUERY);
  return { index: patternNavigationIndex(query.captures(tree.rootNode)), tree, source };
}

async function navigate(file) {
  return navigateSource(await fs.readFile(path.join(repo, file), "utf8"));
}

const referenceSites = (index) =>
  [...index.references.values()].reduce((total, sites) => total + sites.length, 0);

// The navigation index includes policy operands, which add no compiler
// expansion edges.
test("the navigation index includes sf-experimental declarations and references", async () => {
  const { index, tree } = await navigate("patterns/discourse/sentence-final-experimental.lx");

  assert.equal(tree.rootNode.hasError, false);
  const definitionKinds = ({ kind }) => kind !== "group" && kind !== "bundle";
  assert.equal([...index.definitions.values()].filter(definitionKinds).length, 108);
  assert.equal([...index.references].filter(([key]) => !key.includes(":"))
    .reduce((total, [, sites]) => total + sites.length, 0), 107);

  const fragments = [...index.definitions.values()].filter((d) => d.kind === "fragment");
  assert.equal(fragments.length, 20);
  assert.equal(index.references.get("KOTO").length, 19);

  // No name is declared twice in a catalog that compiles.
  assert.equal(index.definitionSites.filter(definitionKinds).length, 108);
});

// Task 10 named patterns/discourse/sentence-final-expressions.lx's one repeated lexicon as a set (VERBAL), which is
// why this catalog carries 1 more definition and 4 more reference sites than
// the inline-literal form did.
test("a second catalog matches too", async () => {
  const { index } = await navigate("patterns/discourse/sentence-final-expressions.lx");

  assert.equal(index.definitions.size, 28);
  assert.equal(referenceSites(index), 21);
});

// Task 9 named double-wo's two repeated lexicons as sets
// (DOUBLE_WO_NON_CONTENT and DOUBLE_WO_ADVERBIAL_ANCHORS), which is why this
// catalog carries 2 more definitions than the inline-literal form did.
//
// The reference count then fell from 81 to 62 when `double_wo_fragment_
// boundary_body` collapsed its eight-branch expansion onto one `&`. The 19
// it lost are countable: the branches held 22 reference sites (2 in the
// first, which has no leading gap; 3 in each of the middle six; 2 in the
// last, which has no trailing gap), and the intersection holds 3. The
// definition count is unchanged, because the rewrite added and removed no
// name. `repository_catalog_fingerprints` independently records the same
// -19 as `reference_edges: 71 -> 52`, which is what makes this number a
// cross-check rather than a transcription.
//
// S3 then moved both numbers again, and this time they move *apart*.
// Definitions 27 -> 28: one `test double_wo_boundary`. Reference sites
// 62 -> 64: two `@double_wo_boundary`, one negated in
// `double_wo_non_boundary_gap` and one plain in
// `double_wo_fragment_boundary`. Nothing was removed — the exclusion it
// replaced was the attribute `orthBase!=\u3000`, which is not a reference.
//
// `reference_edges` stays 52, so unlike the intersection collapse the delta
// here is +2 against +0 rather than matching. That is the same exemption the
// policy operands take above: a `test_reference` is resolved into the token
// predicate and never becomes a definition-graph edge to expand, so the
// compiler's preflight budget does not count it while this index must,
// because clicking it has to navigate. The gap between the two numbers is
// therefore exactly the non-edge references, and it stays checkable:
// 62 - 52 = 10 set references (@DOUBLE_WO_NON_CONTENT nine times,
// @DOUBLE_WO_ADVERBIAL_ANCHORS once), and 64 - 52 = 12 once the two test
// references join them.
test("a third catalog matches too", async () => {
  const { index } = await navigate("patterns/argument-structure/double-wo.lx");

  assert.equal(index.definitions.size, 28);
  assert.equal(referenceSites(index), 64);

  // The declaration is navigable and carries its keyword as the kind, and
  // both references resolve — including the negated one, since `!` wraps the
  // reference rather than replacing it.
  assert.equal(index.definitions.get("double_wo_boundary").kind, "test");
  assert.equal(index.references.get("double_wo_boundary").length, 2);
});

// The editor must navigate a document the compiler rejects — that is the state
// a catalog is in for most of an editing session.
//
// The source is inline, not a catalog file. This test previously read
// patterns/discourse/sentence-final-expressions.lx because that catalog happened not to compile, which made a
// checked-in file's brokenness load-bearing: fixing the catalog would have
// falsified the test's premise while leaving it green, and the test stood in
// the way of the fix. What is under test is the query's behavior on a rejected
// document, so the rejected document belongs here.
//
// `[orth~/(/]` is an unterminated regex group: the grammar parses the
// definition, the compiler rejects it with InvalidRegex. That is the
// interesting case — a tree good enough to navigate, a program that will not
// build.
const DOES_NOT_COMPILE = `
FIRST := [orth~/(/].
SECOND := @FIRST @FIRST.
THIRD := @SECOND | @FIRST.
`;

test("a named inclusion links its definition name", async () => {
  const { index, source, tree } = await navigateSource(
    "fragment F := (?<v> []).\np := @F::left same_as($left::v).",
  );
  assert.equal(tree.rootNode.hasError, false);
  const [site] = index.references.get("F");
  assert.equal(source.slice(site.hitFrom, site.to), "@F");
  assert.equal(index.references.has("left"), false);
});

test("the browser grammar accepts the dependency snippets with their default fields", async () => {
  for (const [prefix, label, suffix = ""] of [
    ["p := ", "dependency"],
    ["p := ", "dependency (incoming)"],
    ["p := (?<v> []) where ", "count"],
    ["p := v:[] where $v -[obj]-> ", "name:[]"],
    ["p := ", "capture"],
    ["p := ", "any_order"],
    ["p := [] ", "!followed_by"],
    ["p := [] ", "!preceded_by"],
    ["p := v:[] o:[] where ", "next_word"],
    ["p := v:[] where $v -[", "path", "]-> o:[]"],
    ["p := v:[] where $v -[enhanced ", "path", "]-> o:[]"],
  ]) {
    const context = patternCompletionContext(prefix, prefix.length);
    const options = patternCompletionOptions(context, { captures: ["v", "o"] });
    const snippet = options.find(option => option.label === label).template;
    const example = prefix + snippet.replace(/\$\{([^}]*)\}/g, "$1") + suffix + ".";
    const { tree } = await navigateSource(example);
    assert.equal(tree.rootNode.hasError, false, example);
  }
});

test("navigation survives a document that does not compile", async () => {
  const { index } = await navigateSource(DOES_NOT_COMPILE);

  assert.equal(index.definitions.size, 3);
  assert.equal(referenceSites(index), 4);
  assert.equal(index.references.get("FIRST").length, 3);
});

// The `@` is part of the hit area, which the pure tests assert on synthetic
// captures. This proves the query actually produces the outer capture, in the
// order the index assumes.
test("a real reference carries a hit span that starts at the @", async () => {
  const { index, source } = await navigate("patterns/discourse/sentence-final-experimental.lx");
  const [first] = index.references.get("KOTO");

  assert.equal(source.slice(first.hitFrom, first.to), "@KOTO");
  assert.equal(source.slice(first.from, first.to), "KOTO");
});

// A set is a declaration the editor navigates to, and its references resolve
// to it — the same affordance a fragment gets, because they share a sigil and
// a reader should not have to know which kind they clicked before clicking.
test("a set declaration is indexed and its references resolve", async () => {
  const { index } = await navigateSource(
    "set CONTENT := {動詞, 助動詞}.\npattern p := [pos1 in @CONTENT].\n",
  );
  const declaration = index.definitions.get("CONTENT");
  assert.ok(declaration, "the set is indexed as a declaration");
  assert.equal(declaration.kind, "set", "and is told apart from a fragment");
  // `references` is a Map from name to sites, not an array.
  assert.equal(index.references.get("CONTENT").length, 1);
  assert.equal(referenceSites(index), 1);
});

test("a lexicon declaration is indexed without reserving the name lexicon", async () => {
  const { index } = await navigateSource(
    'lexicon words by [text, norm] := {"大学院"}.\npattern lexicon := lexicon.\n',
  );
  assert.equal(index.definitions.get("words").kind, "lexicon");
  assert.equal(index.definitions.get("lexicon").kind, "pattern");
});

test("bundle, group and pattern references use separate namespaces", async () => {
  const { index, source } = await navigateSource(`
bundle shared
  layer: "S1"
end
use @shared
groups: ["literal"]
shared := x.
another := @shared.
group shared := layer = "S1".
policy
  exclude %shared with: %literal, relation: before, evidence: raw.
end
`);
  const jump = (prefix) => navigationTarget(index, source.indexOf(prefix) + prefix.length - 1, "definition").from;
  assert.equal(jump("use @shared"), source.indexOf("bundle shared") + 7);
  assert.equal(jump(":= @shared"), source.indexOf("shared :="));
  assert.equal(jump("%shared"), source.indexOf("group shared") + 6);
  assert.equal(jump("%literal"), source.indexOf('"literal"'));

  const symbols = outlineEntries(index, "SHARED");
  assert.deepEqual(symbols.map(({ kind }) => kind), ["bundle", "pattern", "group"]);
  for (const [draft, kind] of [["use @sha", "bundle"], ["  exclude %sha", "group"]]) {
    const context = patternCompletionContext(draft, draft.length);
    assert.equal(context.kind, kind);
    assert.deepEqual(patternCompletionOptions(context, { symbols }).map(({ label }) => label), ["shared"]);
  }
});

test("a rename changes group declarations and references within their namespace", async () => {
  const { planSymbolRename } = await import("../assets/editor/pattern-editor.js");
  const { source, index } = await navigateSource(`
bundle shared
  groups: ["literal"]
end
use @shared
shared := x.
group shared := layer = "S1".
policy
  exclude %shared with: %literal, relation: before, evidence: raw.
end
`);
  const group = (name) => planSymbolRename(index, source.indexOf("%shared") + 1, name);
  assert.equal(group("literal").changes, undefined);
  const { changes } = group("共通");
  assert.deepEqual(changes.map(({ from, to, insert }) => [source.slice(from, to), insert]), [
    ["shared", "共通"],
    ["shared", "共通"],
  ]);
  const literalAt = source.indexOf("%literal") + 1;
  assert.equal(planSymbolRename(index, literalAt, "・").changes, undefined);
  const literal = planSymbolRename(index, literalAt, "別");
  assert.deepEqual(literal.changes.map(({ from, to, insert }) => [source.slice(from, to), insert]), [
    ['"literal"', '"別"'],
    ["literal", "別"],
  ]);
  const bundle = planSymbolRename(index, source.indexOf("@shared") + 1, "renamed");
  assert.equal(bundle.changes.length, 2);
  assert.equal(planSymbolRename(index, source.indexOf("shared :="), "renamed").changes, undefined);
  assert.equal(planSymbolRename(index, source.indexOf("@shared") + 1, "bad-name").changes, undefined);
  const dangling = await navigateSource(source.replace("%literal, relation", "%missing, relation"));
  assert.equal(planSymbolRename(dangling.index, source.indexOf("@shared") + 1, "missing").changes.length, 2);
  assert.equal(planSymbolRename(dangling.index, source.indexOf("%shared") + 1, "missing").changes, undefined);
});

test("local value navigation stays in one emitting definition", async () => {
  const variable = "${?word}";
  const body = "[lemma=" + variable + "] と [lemma=" + variable + "].";
  const { index, source } = await navigateSource("猫 := " + body + "\n犬 := " + body);
  const first = source.indexOf(variable);
  const last = source.lastIndexOf(variable);
  const second = source.indexOf(variable, first + 1);
  assert.equal(navigationTarget(index, first, "next").from, second);
  assert.equal(navigationTarget(index, second, "next").from, first);
  assert.equal(navigationTarget(index, last, "definition").from, source.indexOf(variable, second + 1));
});

test("syntax recovery locates the missing period before a compact capture or comment", async () => {
  const { localSyntaxDiagnostics } = await import("../assets/editor/pattern-editor.js");
  async function first(source) {
    const { tree } = await navigateSource(source);
    const doc = { length: source.length, sliceString: (a, b) => source.slice(a, b) };
    return localSyntaxDiagnostics({ tree, view: { state: { doc } } })[0];
  }
  const body = "p := 語:[text=猫]";
  for (const tail of ["q := [].", "pattern q := v:[].", "q := 猫.", "q := @a."]) {
    const problem = await first(body + " # note\n" + tail);
    assert.equal(problem.from, body.length, tail);
    assert.match(problem.message, /period/i);
  }
  for (const source of ["p := (n:[]\nb := []).", "p := a:[] b := [].", "p := n:[]\nb : = []."]) {
    assert.doesNotMatch((await first(source)).message, /period/i, source);
  }
});

test("a split token test flags the attribute once and leaves real bracket errors intact", async () => {
  const { localSyntaxDiagnostics } = await import("../assets/editor/pattern-editor.js");
  const source = "と考える := と [lemm=考える].\np := [lemma=猫.";
  const { tree } = await navigateSource(source);
  const doc = { length: source.length, sliceString: (a, b) => source.slice(a, b) };
  const problems = localSyntaxDiagnostics({ tree, view: { state: { doc } } });
  assert.equal(problems.length, 2, JSON.stringify(problems));
  assert.equal(source.slice(problems[0].from, problems[0].to), "lemm");
  assert.match(problems[0].message, /Unknown attribute “lemm”.*“lemma”/);
  assert.match(problems[1].message, /\]/);
});
