import test from "node:test";
import assert from "node:assert/strict";
import { captureChoices, patternCompletionContext, patternCompletionOptions, inspectionAt } from "../assets/editor/pattern-editor.js";

const bindings = [
  { name: "phrase", kind: "span", min: 2, max: 3 },
  { name: "v", kind: "token", min: 1, max: 1 },
  { name: "arg", kind: "node" },
  { name: "n", kind: "count" },
];
const body = "p := (?<phrase> []{2,3}) (?<v> [])";
const source = body + " where $v -[obj]-> (?<arg> []), count($v -[obj]-> []) as $n.";
const check = { source, inspections: [{ name: "p", bindings }] };
function options(draft, pos = draft.length) {
  const context = patternCompletionContext(draft, pos);
  const choices = captureChoices(draft, pos, context, check);
  return patternCompletionOptions(context, { definitions: [], ...choices });
}
test("compiled bindings guide endpoint and count choices", () => {
  const choices = options(source, source.indexOf("$v"));
  assert.deepEqual(choices.map(o => o.label), ["$v", "count"]);
  assert.match(choices[0].info, /token/);
  assert.match(choices[1].template, /\{v\}/);
  assert.deepEqual(options(source, source.lastIndexOf("$v")+1).map(o => o.label), ["v"]);
});
test("draft completions exclude known wide endpoints and never reuse obsolete bindings", () => {
  assert.equal(inspectionAt(check, body, 0), null);
  const draft = body + " (?<long> []+) where $";
  assert.deepEqual(options(draft).map(o => o.label), ["v"]);
  assert.deepEqual(options(body + " (?<long> []+) same_as($").map(o => o.label), ["phrase", "v"]);
  assert.deepEqual(options("p := (?<phrase> [] []) where ").map(o => o.label), []);
  assert.deepEqual(options("p := (?<v> []) where $v -[obj]-> (?<o> []), count($").map(o => o.label), ["v"]);
});
test("inspection follows the current declaration", () => {
  const text = source + "\nq := [].";
  const both = { source: text, inspections: [...check.inspections, { name: "q", bindings: [] }] };
  assert.equal(inspectionAt(both, text, 2).name, "p");
  assert.equal(inspectionAt(both, text, text.length).name, "q");
});

test("references use bindings available here, while keys can refer to later results", () => {
  const draft = "p := (?<first> []) same_as($) (?<later> []).";
  assert.deepEqual(options(draft, draft.indexOf("$") + 1).map(o => o.label), ["first"]);
  const text = "a := [].\nkey: [$n]\n" + source;
  const pos = text.indexOf("$") + 1;
  const checked = { source: text, inspections: [{ name: "a", bindings: [] }, ...check.inspections] };
  const choices = captureChoices(text, pos, patternCompletionContext(text, pos), checked);
  assert.deepEqual(choices.captures, ["phrase", "v", "arg", "n"]);
  assert.match(choices.captureInfo.get("n"), /count/i);
});

test("annotation intervals accept spans and alternate readings require a word", () => {
  assert.deepEqual(options(body + " where span(bunsetsu, $").map(o => o.label), ["phrase", "v"]);
  assert.deepEqual(options(body + " where alternate($").map(o => o.label), ["v"]);
});

test("an included fragment may be declared after the search that uses it", () => {
  const draft = "p := @F::left same_as($).\nfragment F := (?<x> []).";
  assert.deepEqual(options(draft, draft.indexOf("$") + 1).map(o => o.label), ["left::x"]);
});

test("next_word offers distinct token and node operands even before the dollar sign", () => {
  const head = "p := v:[] (?<phrase> []+) where $v -[obj]-> arg:[], ";
  const next = options(head).find(o => o.label === "next_word");
  assert.equal(next.template, "next_word($${v}, $${arg})");
  assert.deepEqual(options(head + "next_word(").map(o => o.label), ["$v", "$arg"]);
  assert.deepEqual(options(head + "next_word($v, ").map(o => o.label), ["$arg"]);
  assert.deepEqual(options(head + "next_word($arg, $").map(o => o.label), ["v"]);
  assert.deepEqual(options(head + "count($").map(o => o.label), ["v"]);
  assert.deepEqual(options("p := v:[] where v2:[] -[obj]-> $v, count($").map(o => o.label), ["v"]);
  assert.equal(options("p := v:[] where ").some(o => o.label === "next_word"), false);
  assert.match(options(head + "next_word($")[0].info, /1 token/);
});

test("next_word can name a later graph binding and any_order operands remain tokens", () => {
  const source = "p := v:[] where next_word($v, $), $v -[obj]-> o:[].";
  assert.deepEqual(options(source, source.indexOf("$)") + 1).map(o => o.label), ["o"]);
  assert.deepEqual(options("p := any_order(a:[], b:[]) where count($").map(o => o.label), ["a", "b"]);
});
