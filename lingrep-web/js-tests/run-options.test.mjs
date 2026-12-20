import assert from "node:assert/strict";
import test from "node:test";
import { runOptionsSummary, matchTotal } from "../assets/app.js";

const translate = (key, params) => (params ? `${key}(${params.n})` : key);

test("the summary only lists changes from the default run", () => {
  assert.equal(runOptionsSummary({ retained: "0", documentReach: true }, translate), "");
  assert.equal(
    runOptionsSummary({ retained: "1000", deriveCompounds: false, documentReach: true, overlaps: "catalog" }, translate),
    "editor.run_options_retained(1000)",
  );
  assert.equal(
    runOptionsSummary({ retained: "50", deriveCompounds: true, compoundLength: "2", documentReach: false, policyDrops: true, overlaps: "longest" }, translate),
    "editor.run_options_retained(50) · editor.compound_pairs · editor.no_document_reach · editor.policy_drops · editor.overlaps_longest",
  );
  assert.equal(
    runOptionsSummary({ retained: "50", deriveCompounds: false, documentReach: true, overlaps: "keep" }, translate),
    "editor.run_options_retained(50) · editor.overlaps_keep",
  );
});

test("the results link sums exact per-pattern counts before formatting", () => {
  assert.equal(matchTotal([]), 0n);
  assert.equal(matchTotal(["813", "4895"]), 5708n);
  assert.equal(matchTotal(["9007199254740992", "1"]), 9007199254740993n);
});
