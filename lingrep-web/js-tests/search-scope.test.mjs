import assert from "node:assert/strict";
import test from "node:test";
import { defaultScope, readScope, scopeWithPreset } from "../assets/search-scope.js";

const preferred = ["introduction", "methods", "results", "discussion"];
test("IMRAD default uses only labels the destination corpus carries", () => {
    assert.deepEqual(defaultScope(["abstract", "Introduction", "methods", "title"], preferred), {
        included_sections: ["Introduction", "methods"], include_unlabelled: false,
    });
    for (const labels of [[], ["news", "fiction"]]) {
        assert.deepEqual(defaultScope(labels, preferred), { included_sections: null, include_unlabelled: true });
    }
});

test("section presets keep document conditions and clearing resets the whole scope", () => {
    const labels = ["abstract", "methods"];
    const scope = { included_sections: ["methods"], include_unlabelled: false, clause: "@document.year >= 2015" };
    assert.deepEqual(scopeWithPreset(scope, "all", labels, preferred), { ...scope, included_sections: null });
    assert.deepEqual(scopeWithPreset(scope, "main", labels, preferred), scope);
    assert.deepEqual(scopeWithPreset(scope, "clear", labels, preferred), { included_sections: null, include_unlabelled: true });
});

test("unchecked sections mean no labelled text, rather than all text", () => {
    const inputs = [{ value: "abstract", checked: false }, { value: "methods", checked: false }];
    const clause = { value: "" };
    const control = {
        querySelectorAll: () => inputs,
        querySelector: selector => selector === "[data-scope-clause]" ? clause : { checked: false },
    };
    assert.deepEqual(readScope(control), { included_sections: [], include_unlabelled: false });
    inputs[1].checked = true;
    assert.deepEqual(readScope(control), { included_sections: ["methods"], include_unlabelled: false });
    inputs[0].checked = true;
    assert.deepEqual(readScope(control), { included_sections: null, include_unlabelled: false });
    clause.value = "  @document.year >= 2010 ";
    assert.deepEqual(readScope(control), {
        included_sections: null, include_unlabelled: false, clause: "@document.year >= 2010",
    });
});

test("a linked document stays selected until its scope is cleared, including document zero", () => {
    for (const id of [0, 19]) {
        const scope = readScope({ dataset: { document: String(id) } });
        assert.deepEqual(scope, { included_sections: null, include_unlabelled: true, document: id });
        assert.deepEqual(scopeWithPreset(scope, "clear", [], preferred), {
            included_sections: null, include_unlabelled: true,
        });
    }
});
