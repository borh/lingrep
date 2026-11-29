import assert from "node:assert/strict";
import test from "node:test";
import { isFinishedSseEvent } from "../assets/results-explorer.js";

// A terminal SSE frame must suppress app.js's "connection lost" notice so a
// failed/finished scan shows one message, not two stacked contradictions.
test("terminal SSE event names finish the stream guard", () => {
  assert.equal(isFinishedSseEvent("result"), true);
  assert.equal(isFinishedSseEvent("error"), true);
  assert.equal(isFinishedSseEvent("cancelled"), true);
  assert.equal(isFinishedSseEvent("progress"), false);
  assert.equal(isFinishedSseEvent(undefined), false);
  assert.equal(isFinishedSseEvent(""), false);
});

test("a whole-corpus scan reports a fraction of the corpus", async () => {
  const { scanProgressView } = await import("../assets/app.js");
  const all = JSON.stringify({ included_sections: null, include_unlabelled: true });
  assert.deepEqual(
    scanProgressView({ activeRevision: "7", sentencesScanned: "250" }, false, "1000", all),
    { busy: true, revision: "7", value: 250, max: 1000 },
  );
});

test("a scoped, queued or uncounted scan is busy without a fraction", async () => {
  const { scanProgressView } = await import("../assets/app.js");
  const all = JSON.stringify({ included_sections: null, include_unlabelled: true });
  const scoped = JSON.stringify({ included_sections: ["Methods"], include_unlabelled: false });
  const indeterminate = { busy: true, revision: "7", value: null, max: null };
  assert.deepEqual(scanProgressView({ activeRevision: "7", sentencesScanned: "250" }, false, "1000", scoped), indeterminate);
  assert.deepEqual(scanProgressView({ activeRevision: "7" }, false, "1000", all), indeterminate);
  assert.deepEqual(scanProgressView({ activeRevision: "7", sentencesScanned: "250" }, false, undefined, all), indeterminate);
});

test("a finished search shows neither the bar nor Stop", async () => {
  const { scanProgressView } = await import("../assets/app.js");
  assert.deepEqual(scanProgressView(null, false, "1000", ""), { busy: false, revision: null, value: null, max: null });
  assert.deepEqual(scanProgressView(null, true, "1000", ""), { busy: true, revision: null, value: null, max: null });
});
