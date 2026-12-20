import assert from "node:assert/strict";
import test from "node:test";
import {
  shouldAutoRunInlineSample,
  shouldRunOnReady,
  stickyOffset,
} from "../assets/app.js";

const form = (attrs = {}) => ({
  hasAttribute: (name) => name in attrs,
  removeAttribute: () => {},
});
const context = (digest) => ({
  getAttribute: (name) => (name === "data-corpus-digest" ? digest : null),
});

test("deferred submission requires both a pending form and a ready corpus", () => {
  for (const [name, input, corpus, expected] of [
    ["pending and ready", form({ "data-run-when-ready": "" }), context("abcdef"), true],
    ["preparing", form({ "data-run-when-ready": "" }), context(null), false],
    ["no pending submission", form({}), context("abcdef"), false],
    ["missing form", null, context("abcdef"), false],
    ["missing context", form({ "data-run-when-ready": "" }), null, false],
  ]) assert.equal(shouldRunOnReady(input, corpus), expected, name);
});

test("the sticky offset is the band's height only while the band is pinned", () => {
  assert.equal(stickyOffset(148, false), 0);
  assert.equal(stickyOffset(148.4, true), 148);
  assert.equal(stickyOffset(0, true), 0);
  assert.equal(stickyOffset(Number.NaN, true), 0);
});

test("inline sample auto-run fires only while the drawer is open and sample text is non-empty", () => {
  assert.equal(shouldAutoRunInlineSample(false, "猫が走る。"), true);
  assert.equal(shouldAutoRunInlineSample(true, "猫が走る。"), false);
  assert.equal(shouldAutoRunInlineSample(false, "   "), false);
  assert.equal(shouldAutoRunInlineSample(false, ""), false);
  assert.equal(shouldAutoRunInlineSample(false, null), false);
});
