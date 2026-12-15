import test from "node:test";
import assert from "node:assert/strict";
import { startAt, visit, prune, pattern, freshName, fromExample } from "../assets/dependency-explorer.js";

const words = [
  { text: "I", upos: "PRON", head: 1, rel: "nsubj" },
  { text: "give", upos: "VERB", head: -1, rel: "root" },
  { text: "it", upos: "PRON", head: 1, rel: "obj" },
  { text: "to", upos: "ADP", head: 4, rel: "case" },
  { text: "Kim", upos: "PROPN", head: 1, rel: "obl" },
];

test("a distant word adds its path, revisiting a node preserves requirements and pruning preserves siblings", () => {
  const draft = startAt(words, 0);
  visit(draft, 3);
  draft.nodes.at(-1).filters.lemma = "to";
  visit(draft, 1);
  visit(draft, 2);
  assert.equal(pattern(draft, "trial"), [
    "trial := start:[upos=PRON]",
    "  where n1:[] -[nsubj]-> $start,",
    "        $n1 -[obl]-> n2:[],",
    "        $n2 -[case]-> n3:[lemma=to],",
    "        $n1 -[obj]-> n4:[].",
  ].join("\n"));
  visit(draft, 4);
  prune(draft);
  assert.equal(pattern(draft, "trial"), "trial := start:[upos=PRON]\n  where n1:[] -[nsubj]-> $start,\n        $n1 -[obj]-> n4:[].");
  visit(draft, 3);
  assert.match(pattern(draft,"trial"), /n6:/);
});

test("another example remaps every binding without mutating the previous draft", () => {
  const draft = startAt(words, 0);
  visit(draft, 1);
  const next = fromExample(draft, {tokens:words, bindings:{start:2,n1:1},next:4});
  assert.deepEqual(next.nodes.map(n=>n.id),[2,1,4]);
  assert.deepEqual(draft.nodes.map(n=>n.id),[0,1]);
});

test("draft names avoid collisions and values cannot inject LX", () => {
  assert.equal(freshName("explore := [].\nexplore2 := []."), "explore3");
  const draft = startAt(words, 0);
  draft.nodes[0].filters.surface = "a].";
  assert.match(pattern(draft, "trial"), /a\\u005d\\u002e/);
});

test("set annotations require each selected member and preserve literal punctuation", () => {
  const draft = startAt(words, 0);
  draft.nodes[0].filters["feat.Case"] = ["Nom"];
  draft.nodes[0].filters["conllu.misc"] = ["SpaceAfter=No", "Flag=A|B"];
  assert.equal(pattern(draft, "trial"),
    String.raw`trial := start:[upos=PRON & feat.Case has Nom & conllu.misc has SpaceAfter\u003dNo & conllu.misc has Flag\u003dA\u007cB].`);
});

test("every pair of words in small trees yields the unique path with each edge oriented correctly", () => {
  function check(tree) {
    if (tree.length < 6) {
      for (let head = 0; head < tree.length; head++) {
        check([...tree, { head, rel: "dep" + tree.length }]);
      }
      return;
    }
    function lineage(id) {
      const ids = [];
      for (; id >= 0; id = tree[id].head) ids.push(id);
      return ids;
    }
    for (const start of tree.keys()) {
      for (const end of tree.keys()) {
        const left = lineage(start), right = lineage(end);
        const ancestor = left.find(id => right.includes(id));
        const up = left.slice(0, left.indexOf(ancestor));
        const down = right.slice(0, right.indexOf(ancestor)).reverse();
        const draft = startAt(tree, start);
        assert.ok(visit(draft, end));
        assert.deepEqual(draft.nodes.map(n => n.id), [...up, ancestor, ...down]);
        assert.deepEqual(draft.nodes.slice(1).map(n => n.rel), [
          ...up.map(id => "^" + tree[id].rel),
          ...down.map(id => tree[id].rel),
        ]);
      }
    }
  }
  check([{ head: -1, rel: "root" }]);
});
