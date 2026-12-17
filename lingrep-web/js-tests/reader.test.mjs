import test from "node:test";
import assert from "node:assert/strict";
import { readerHistory, readingTarget } from "../assets/reader.js";

function fixture() {
  const calls = [];
  const history = {
    state: { pattern: "noun" },
    pushState(state, _, url) { calls.push(["push", url, state]); },
    replaceState(state, _, url) { calls.push(["replace", url, state]); },
    back() { calls.push(["back"]); },
  };
  return { calls, history };
}

test("opening another hit reuses the reader entry and closing consumes one Back", () => {
  const { history, calls } = fixture();
  const reader = readerHistory(history);
  reader.open("#first");
  reader.open("#second");
  reader.close("/workbench");
  assert.equal(reader.pop(), true);
  assert.equal(reader.pop(), false);
  assert.deepEqual(calls, [
    ["push", "#first", history.state],
    ["replace", "#second", history.state],
    ["back"],
  ]);
});

test("closing a deep link or a reader reopened by Forward stays on the current page", () => {
  const { history, calls } = fixture();
  const reader = readerHistory(history);
  reader.close("#table");
  reader.open("#hit");
  assert.equal(reader.pop(), false);
  assert.equal(reader.pop(), false);
  reader.close("#table");
  assert.deepEqual(calls, [
    ["replace", "#table", history.state],
    ["push", "#hit", history.state],
    ["replace", "#table", history.state],
  ]);
});

test("only the latest frequency line opens after the outstanding Back arrives", () => {
  const { history, calls } = fixture();
  const reader = readerHistory(history, line => {
    calls.push(["select", line]);
    return "#read=" + line;
  }, () => calls.push(["show"]));
  reader.open(1, null);
  reader.close("#table");
  reader.open(2, null);
  reader.open(3, null);
  assert.deepEqual(calls, [["select", 1], ["push", "#read=1", null], ["show"], ["back"]]);
  assert.equal(reader.pop(), true);
  assert.deepEqual(calls.slice(4), [["select", 3], ["push", "#read=3", null], ["show"]]);
});

test("reader addresses preserve decimal identifiers and restrict the request scope", () => {
  for (const invalid of [null, "", "2.3", "2.3.-1", "1.2.3/4", "a.2.3"]) {
    assert.equal(readingTarget(invalid), null);
  }
  const read = "9007199254740993.0.5";
  const hit = { read, sentence:"9007199254740993", start:"0", end:"5" };
  assert.deepEqual(readingTarget(read,"paragraph"), {...hit, scope:"paragraph"});
  assert.deepEqual(readingTarget(read,"other"), {...hit, scope:"document"});
});
