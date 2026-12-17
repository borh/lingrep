import { t, onLocaleChange, currentLocale } from "../i18n.js";

const MAX_HIGHLIGHT_BYTES = 65_536;
const SUBMIT_WAIT_MS = 3000;
const CHECK_DELAY_MS = 400;
const encoder = new TextEncoder();
const states = new WeakMap();
// A permalink can finish its search while the editor grammar is still loading.
const corpusRun = {};
const releasing = new WeakSet();
const assetUrl = (path) => new URL(path, import.meta.url).href;

function draftKey(textarea) {
  return `pattern-draft:${textarea.id || "pattern"}`;
}

function seedIdentity(seed) {
  let hash = 0x811c9dc5;
  for (let i = 0; i < seed.length; i++) hash = Math.imul(hash ^ seed.charCodeAt(i), 0x01000193);
  return `${seed.length}:${(hash >>> 0).toString(16)}`;
}

/** The value stored for `draft`, an edit of the server-rendered `seed`. */
export function storedDraft(seed, draft) {
  return JSON.stringify({ seed: seedIdentity(seed), draft });
}

function loadStored(key) {
  try {
    return localStorage.getItem(key);
  } catch (_error) {
    return null;
  }
}

/**
 * The draft in `stored` (a `storedDraft` value, or null) to show instead of
 * `seed`, or null to show the seed. `followedLink` is a first navigation to a
 * URL with a query string: the link's pattern is shown even when the draft was
 * edited from it.
 */
export function draftToRestore({ seed, stored, followedLink }) {
  if (stored === null || followedLink) return null;
  let entry;
  try {
    entry = JSON.parse(stored);
  } catch (_error) {
    return null;
  }
  return typeof entry?.draft === "string" && entry.draft && entry.seed === seedIdentity(seed) ? entry.draft : null;
}

function followedLink() {
  return location.search !== "" &&
    performance.getEntriesByType("navigation")[0]?.type === "navigate";
}

function attachDraftPersistence(textarea) {
  if (textarea.dataset.lxDraft === "attached") return;
  textarea.dataset.lxDraft = "attached";
  const draft = draftToRestore({
    seed: textarea.defaultValue,
    stored: loadStored(draftKey(textarea)),
    followedLink: followedLink(),
  });
  if (draft !== null) textarea.value = draft;
  textarea.addEventListener("input", () => {
    try {
      localStorage.setItem(draftKey(textarea), storedDraft(textarea.defaultValue, textarea.value));
    } catch (_error) {
    }
  });
}

export function applyCaptureKeyEdit(source, edit, attribute) {
  if (!edit?.attributes?.includes(attribute)) return null;
  const bytes = encoder.encode(source);
  const range = edit.byte_range;
  if (!Number.isInteger(range?.start) || !Number.isInteger(range?.end) ||
      range.start < 0 || range.end <= range.start || range.end > bytes.length) return null;
  const decoder = new TextDecoder("utf-8", { fatal: true });
  try {
    if (decoder.decode(bytes.slice(range.start, range.end)) !== edit.attribute) return null;
    return decoder.decode(bytes.slice(0, range.start)) + attribute + decoder.decode(bytes.slice(range.end));
  } catch (_error) {
    return null;
  }
}

function keyEditId(edit) {
  return `${edit.definition}#${edit.field}`;
}

export function summaryContext(request) {
  return request ? JSON.stringify([request.source, request.corpus, request.search_scope, request.overlaps]) : null;
}

function summaryRequest(state) {
  if (state.keyEditSource !== state.source()) return null;
  const selected = state.keyPicker?.querySelector("[data-key-definition]")?.value;
  const definition = state.keyEdits?.find((edit) => keyEditId(edit) === selected)?.definition;
  if (!definition) return null;
  const form = state.textarea.closest("form");
  return {
    source: state.source(), definition,
    corpus: form?.querySelector("input[name=corpus]")?.value || null,
    search_scope: form?.querySelector("[data-search-scope-value]")?.value || null,
    overlaps: form?.querySelector("select[name=overlaps]")?.value || null,
  };
}

export function summaryGroupText(group) {
  return Array.isArray(group.fields) ? group.fields.map((field) => typeof field.value === "string" ? field.value : JSON.stringify(field.kind === "list" ? field.values : field.value)).join(" / ") : JSON.stringify(group);
}

function renderLiveSummary(state) {
  if (!state.summaryPanel) return;
  const request = summaryRequest(state);
  const button = state.keyPicker.querySelector("[data-run-live-summary]");
  if (button) button.disabled = Boolean(state.summaryController) || !request;
  const panel = state.summaryPanel;
  panel.replaceChildren();
  if (state.summaryController || state.summaryFailure) {
    const status = document.createElement("p");
    status.setAttribute("role", "status");
    status.textContent = t(state.summaryController ? "editor.summary_loading" : state.summaryFailure);
    panel.append(status);
  }
  const result = state.summaryResult;
  if (!result) return;
  const heading = document.createElement("h3");
  const current = summaryContext(request) === summaryContext(result.request);
  const pattern = current ? state.keyEdits.find((edit) => edit.definition === request.definition)?.published_name : result.pattern;
  heading.textContent = t("editor.summary_title", { pattern });
  panel.append(heading);
  if (!current || state.summaryController || state.summaryFailure) {
    const stale = document.createElement("p");
    stale.dataset.summaryStale = "";
    stale.textContent = t("editor.grouping_stale");
    panel.append(stale);
  }
  const table = document.createElement("table");
  const caption = document.createElement("caption");
  caption.textContent = t("editor.summary_top");
  table.append(caption);
  const header = document.createElement("tr");
  for (const key of ["editor.summary_key", "editor.summary_count"]) {
    const cell = document.createElement("th"); cell.scope = "col"; cell.textContent = t(key); header.append(cell);
  }
  const head = document.createElement("thead"); head.append(header); table.append(head);
  const body = document.createElement("tbody");
  for (const record of result.records.filter((record) => record.type === "summary" && record.data.pattern === pattern)) {
    const row = document.createElement("tr");
    const group = document.createElement("td");
    group.textContent = summaryGroupText(record.data.group);
    const count = document.createElement("td"); count.textContent = String(record.data.count);
    row.append(group, count); body.append(row);
  }
  if (body.childElementCount) { table.append(body); panel.append(table); }
  else { const empty = document.createElement("p"); empty.textContent = t("editor.summary_empty"); panel.append(empty); }
  const complete = result.records.find((record) => record.type === "complete");
  const unkeyed = complete?.data?.counters?.records_unkeyed ?? 0;
  if (unkeyed) {
    const note = document.createElement("p"); note.textContent = t("editor.summary_unkeyed", { count: unkeyed }); panel.append(note);
  }
}

async function runLiveSummary(state) {
  const request = summaryRequest(state);
  if (!request) return;
  clearTimeout(state.summaryTimer);
  if (state.summaryController && summaryContext(state.summaryActiveRequest) === summaryContext(request)) return;
  state.summaryController?.abort();
  const controller = new AbortController();
  state.summaryController = controller;
  state.summaryActiveRequest = request;
  state.summaryFailure = false;
  renderLiveSummary(state);
  try {
    let response;
    do {
      if (controller.signal.aborted || summaryContext(request) !== summaryContext(summaryRequest(state))) return;
      response = await fetch("api/pattern/summary", {
        method: "POST", headers: { "content-type": "application/json" },
        body: JSON.stringify(request), signal: controller.signal,
      });
      if (response.status === 429) await new Promise((resolve) => setTimeout(resolve, 1000));
    } while (response.status === 429);
    if (!response.ok) {
      const failure = await response.json().catch(() => ({}));
      throw new Error(failure.error || "summary_failed");
    }
    const records = (await response.text()).trim().split("\n").map((line) => JSON.parse(line));
    if (controller !== state.summaryController || summaryContext(request) !== summaryContext(summaryRequest(state))) return;
    const edit = state.keyEdits.find((edit) => edit.definition === request.definition);
    state.summaryResult = { request, records, pattern: edit.published_name };
  } catch (error) {
    if (error.name !== "AbortError" && controller === state.summaryController) state.summaryFailure = error.message === "unsupported_scope" ? "editor.summary_scope_failed" : "editor.summary_failed";
  } finally {
    if (controller === state.summaryController) { state.summaryController = null; renderLiveSummary(state); }
  }
}

function runSettings(form) {
  const fields = new FormData(form);
  fields.delete("pattern");
  return new URLSearchParams(fields).toString();
}

function markDraftResults(state) {
  if (!state.keyPicker) return;
  const source = state.source();
  let settings;
  const matches = run => run?.source === source && run.settings === (settings ??= runSettings(state.textarea.form));
  document.getElementById("search-status")?.toggleAttribute(
    "data-draft", !!corpusRun.submitted && !matches(corpusRun.submitted),
  );
  const notice = document.getElementById("results-stale");
  if (!notice || !document.querySelector("#results:not(:empty)")) return;
  if (document.querySelector("#results [data-idle-start]")) return;
  if (matches(corpusRun.completed)) {
    notice.querySelector("[data-key-draft]")?.remove();
    return;
  }
  if (notice.firstElementChild) return;
  const message = document.createElement("p");
  message.className = "stale-notice";
  message.dataset.keyDraft = "";
  message.dataset.i18n = "editor.concordance_stale";
  message.textContent = t("editor.concordance_stale");
  notice.replaceChildren(message);
}

function captureKeyPicker(state, edits = [], checkedSource = null) {
  if (!state.keyPicker) return;
  const picker = state.keyPicker;
  if (checkedSource === null && picker.childElementCount) {
    for (const select of picker.querySelectorAll("select")) select.disabled = true;
    picker.querySelector("p").textContent = t("editor.grouping_text_only");
    return;
  }
  const selected = picker.querySelector("[data-key-definition]")?.value;
  picker.replaceChildren();
  const summary = document.createElement("summary");
  summary.textContent = t("editor.grouping");
  picker.append(summary);
  const message = document.createElement("p");
  message.textContent = edits.length ? t("editor.grouping_run") : t("editor.grouping_text_only");
  picker.append(message);
  // With no key to choose there is nothing to open the disclosure for.
  picker.hidden = !edits.length;
  if (!edits.length || checkedSource !== state.source()) return;
  const patternLabel = document.createElement("label");
  patternLabel.append(t("editor.grouping_pattern"));
  const patterns = document.createElement("select");
  patterns.dataset.keyDefinition = "";
  for (const edit of edits) {
    const option = document.createElement("option");
    option.value = keyEditId(edit);
    option.textContent = `${edit.definition} ($${edit.capture}.${edit.attribute})`;
    patterns.append(option);
  }
  if (edits.some((edit) => keyEditId(edit) === selected)) patterns.value = selected;
  patternLabel.append(patterns);
  const attributeLabel = document.createElement("label");
  attributeLabel.append(t("editor.grouping_attribute"));
  const attributes = document.createElement("select");
  attributes.dataset.keyAttribute = "";
  attributeLabel.append(attributes);
  function choosePattern() {
    const edit = edits.find((entry) => keyEditId(entry) === patterns.value);
    attributes.replaceChildren();
    for (const attribute of edit.attributes) {
      const option = document.createElement("option");
      option.value = attribute;
      option.textContent = attribute;
      attributes.append(option);
    }
    attributes.value = edit.attribute;
    renderLiveSummary(state);
  }
  patterns.addEventListener("change", choosePattern);
  attributes.addEventListener("change", () => {
    if (state.source() !== checkedSource) return;
    const edit = edits.find((entry) => keyEditId(entry) === patterns.value);
    const source = applyCaptureKeyEdit(checkedSource, edit, attributes.value);
    if (source === null) return;
    state.refreshSummary = true;
    state.textarea.value = source;
    state.textarea.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const run = document.createElement("button");
  run.type = "button"; run.dataset.runLiveSummary = ""; run.textContent = t("editor.summary_run");
  run.addEventListener("click", () => { void runLiveSummary(state); });
  picker.append(patternLabel, attributeLabel, run);
  choosePattern();
}

export function shouldPublish(requestSource, currentSource) {
  return requestSource === currentSource;
}

export function focusEditor(textarea) {
  const state = states.get(textarea);
  if (state?.view) {
    state.view.focus();
  } else {
    textarea.focus();
  }
}

export function jumpToDefinitionByName(textarea, name) {
  const state = states.get(textarea);
  if (!state?.view) {
    textarea?.focus();
    return false;
  }
  const index = navigationIndexFor(state);
  const definition = index?.definitions.get(name);
  if (!definition) {
    status(state, t("editor.nav_undefined", { name }), true);
    state.view.focus();
    return false;
  }
  const sites = index.references.get(name) ?? [];
  status(state, t("editor.nav_definition", { kind: definition.kind, name, references: countLabel("reference", sites.length) }), true);
  state.view.dispatch({
    selection: { anchor: definition.from, head: definition.to },
    scrollIntoView: true,
  });
  state.view.focus();
  return true;
}

export function jumpToPatternSource(textarea, checkedSource, byteRange) {
  const state = states.get(textarea);
  const source = state?.view ? state.source() : textarea.value;
  if (!shouldPublish(checkedSource, source)) return false;
  const range = state?.positions
    ? rangeOnIndex(state.positions, byteRange)
    : utf8RangeToUtf16(source, byteRange);
  if (!range || range.start >= range.end) return false;
  if (state?.view) {
    state.view.dispatch({
      selection: { anchor: range.start, head: range.end },
      scrollIntoView: true,
    });
    state.view.focus();
  } else {
    textarea.focus();
    textarea.setSelectionRange(range.start, range.end);
  }
  return true;
}

export function highlightingEnabled(source) {
  return encoder.encode(source).byteLength <= MAX_HIGHLIGHT_BYTES;
}

export function mapSelection(oldSource, newSource, offset) {
  let prefix = 0;
  const prefixLimit = Math.min(oldSource.length, newSource.length);
  while (prefix < prefixLimit && oldSource[prefix] === newSource[prefix]) prefix++;
  let suffix = 0;
  while (
    suffix < oldSource.length - prefix &&
    suffix < newSource.length - prefix &&
    oldSource[oldSource.length - suffix - 1] === newSource[newSource.length - suffix - 1]
  ) suffix++;
  if (offset <= prefix) return offset;
  if (offset >= oldSource.length - suffix) {
    return newSource.length - (oldSource.length - offset);
  }
  return prefix;
}

const captureClasses = new Map([
  ["comment", "pattern-comment"],
  ["comment.block.documentation", "pattern-comment"],
  ["comment.documentation", "pattern-comment"],
  ["constant", "pattern-constant"],
  ["constant.builtin", "pattern-constant"],
  ["number", "pattern-constant"],
  ["boolean", "pattern-constant"],
  ["type", "pattern-keyword"],
  ["keyword", "pattern-keyword"],
  ["keyword.operator.definition", "pattern-operator"],
  ["function.builtin", "pattern-keyword"],
  ["operator", "pattern-operator"],
  ["property", "pattern-property"],
  ["string", "pattern-string"],
  ["string.special", "pattern-string"],
  ["string.regex", "pattern-regex"],
  ["entity.name.function", "pattern-definition"],
  ["variable", "pattern-variable"],
  ["variable.member", "pattern-variable"],
  ["variable.parameter", "pattern-variable"],
  ["punctuation.bracket", "pattern-punctuation"],
  ["punctuation.delimiter", "pattern-punctuation"],
  ["punctuation.special", "pattern-punctuation"],
]);

// Definition and reference sites, read from the CST rather than matched out of
// the text: an `@name` can also appear in a comment or a metadata string,
// which a text scan would count as a reference. The CST places those inside
// `comment` and `metadata_string`, so the query never sees them.
//
// `@reference.site` wraps the whole `pattern_reference` so the `@` is part of
// the hit area; the inner `@reference` is the identifier we jump to.
//
// First-party, so it lives here rather than in vendor/ — the manifest pins
// vendored bytes only.
// `set` is captured as @kind rather than added as a new capture name: the
// builder's `pendingKind` mechanism already carries a declaration keyword
// to the name that follows it, and `set` is a third keyword in that same
// position — `kind` is just the captured node's text, so no builder change
// is needed to tell a set apart from a pattern or a fragment.
//
// `test` is the fourth such keyword and is captured the same way. A
// `test_reference` needs no special case for `test_negation`: the negation
// wraps the reference rather than replacing it, so `!@name` and `@name`
// present the identical inner node and both stay navigable.
export const PATTERN_NAVIGATION_QUERY = `
(pattern_definition (definition_kind)? @kind (identifier) @definition)
(lexicon_definition "lexicon" @kind (identifier) @definition)
(set_definition "set" @kind (identifier) @definition)
(test_definition "test" @kind (identifier) @definition)
(bundle_block "bundle" @kind name: (identifier) @definition)
(group_definition "group" @kind name: (identifier) @definition)
(bundle_use "@" @bundle.site name: (identifier) @bundle.reference)
(group_ref "%" @group.site name: (identifier) @group.reference)
((metadata_entry key: (_) @_group_key value: (metadata_list (metadata_string) @literal_group))
 (#eq? @_group_key "groups"))
(pattern_reference (identifier) @reference) @reference.site
(named_pattern_reference name: (identifier) @reference) @reference.site
(set_reference (identifier) @reference) @reference.site
(test_reference (identifier) @reference) @reference.site
(value_variable) @local
`;

// Build the index from query captures. Takes captures rather than a tree so it
// stays pure and testable without the grammar WASM; the WASM-backed
// characterization lives in js-tests/pattern-navigation.test.mjs.
function symbolKey(name, kind) {
  return kind === "bundle" || kind === "group" ? `${kind}:${name}` : name;
}

export function patternNavigationIndex(captures) {
  const definitions = new Map();
  const definitionSites = [];
  const references = new Map();
  let pendingKind = null;
  let pendingSite = null;
  for (const { name, node } of captures) {
    const span = { from: node.startIndex, to: node.endIndex };
    if (name === "kind") {
      pendingKind = node.text;
    } else if (name === "definition") {
      // A `pattern_definition` yields @kind before @definition when the
      // optional keyword is present; a bare `NAME :=` yields no @kind at all.
      const kind = pendingKind ?? "pattern";
      pendingKind = null;
      definitionSites.push({ ...span, name: node.text, kind });
      // First declaration wins as the jump target. Two declarations of one
      // name is a compile error, but the editor sees it while a declaration is
      // being copied or renamed, and both must stay addressable — which is
      // what definitionSites is for.
      const key = symbolKey(node.text, kind);
      if (!definitions.has(key)) definitions.set(key, { ...span, kind });
    } else if (name === "local") {
      let owner = node.parent;
      while (owner && owner.type !== "pattern_definition") owner = owner.parent;
      if (!owner) continue;
      const key = `local:${owner.startIndex}:${node.text}`;
      if (!references.has(key)) references.set(key, []);
      references.get(key).push({ ...span, hitFrom: span.from });
    } else if (name === "literal_group") {
      let group;
      try { group = JSON.parse(node.text); } catch { continue; }
      const key = symbolKey(group, "group");
      if (!definitions.has(key)) definitions.set(key, { ...span, kind: "group" });
      definitionSites.push({ ...span, name: group, kind: "group", quoted: true });
    } else if (name.endsWith(".site")) {
      pendingSite = span;
    } else if (name === "reference" || name.endsWith(".reference")) {
      // Jump to the identifier, hit-test from the `@`.
      const site = { ...span, hitFrom: pendingSite?.from ?? span.from };
      pendingSite = null;
      const key = symbolKey(node.text, name.split(".")[0]);
      const sites = references.get(key);
      if (sites) sites.push(site);
      else references.set(key, [site]);
    }
  }
  return { definitions, definitionSites, references };
}

// The definition or reference name the cursor sits in or against. Both edges
// count, so the cursor just after a name still resolves it.
export function symbolAtPosition(index, pos) {
  for (const site of index.definitionSites) {
    if (pos >= site.from && pos <= site.to) {
      const key = symbolKey(site.name, site.kind);
      return { name: site.name, role: "definition", ...(key === site.name ? {} : { key }) };
    }
  }
  for (const [key, sites] of index.references) {
    for (const site of sites) {
      if (pos >= site.hitFrom && pos <= site.to) {
        const name = key.startsWith("bundle:") || key.startsWith("group:") ? key.split(":")[1] : key;
        return { name, role: "reference", ...(key === name ? {} : { key }) };
      }
    }
  }
  return null;
}

export function planSymbolRename(index, position, name) {
  const symbol = symbolAtPosition(index, position);
  const definition = index.definitions.get(symbol?.key);
  if (!definition || !["bundle", "group"].includes(definition.kind)) {
    return { error: "editor.rename_symbol" };
  }
  if (!/^[A-Za-z_ぁ-ゟ゠-ヿ一-鿿][\wぁ-ゟ゠-ヿ一-鿿]*$/u.test(name) || name !== name.trim()) {
    return { error: "editor.rename_invalid" };
  }
  const nextKey = symbolKey(name, definition.kind);
  if (nextKey === symbol.key) return { changes: [] };
  if (index.definitions.has(nextKey) || index.references.has(nextKey)) {
    return { error: "editor.rename_conflict" };
  }
  const declarations = index.definitionSites.filter((site) =>
    site.kind === definition.kind && site.name === symbol.name);
  const quoted = declarations.some((site) => site.quoted);
  if (quoted && !/^[\p{Alphabetic}_][\p{Alphabetic}\p{Number}_]*$/u.test(name)) {
    return { error: "editor.rename_invalid" };
  }
  const explicitDeclarations = declarations.filter((site) => !site.quoted).length;
  if (explicitDeclarations > 1 || (quoted && explicitDeclarations > 0)) {
    return { error: "editor.rename_ambiguous" };
  }
  const sites = [...declarations, ...(index.references.get(symbol.key) ?? [])];
  return {
    changes: sites
      .map(({ from, to, quoted }) => ({ from, to, insert: quoted ? JSON.stringify(name) : name }))
      .sort((left, right) => left.from - right.from),
  };
}

// Resolve one navigation request into a destination, or into the reason there
// isn't one. Pure: the caller turns `{from, to}` into a transaction and
// `message` into status text. `action` is "definition", "next", or "previous".
export function navigationTarget(index, pos, action) {
  const symbol = symbolAtPosition(index, pos);
  if (!symbol) return { message: t("editor.nav_none") };
  const { name, key = name } = symbol;
  const sites = index.references.get(key) ?? [];

  if (action === "definition" && key.startsWith("local:")) {
    return { from: sites[0].from, to: sites[0].to, message: t("editor.nav_reference", { n: 1, total: sites.length }) };
  }
  if (action === "definition") {
    const definition = index.definitions.get(key);
    if (!definition) return { message: t("editor.nav_undefined", { name }) };
    const references = countLabel("reference", sites.length);
    // Say so rather than silently picking one: two declarations is a compile
    // error the author needs to see, and go-to-definition is where they meet
    // it.
    const declarations = definition.kind === "group" ? 1 :
      index.definitionSites.filter((site) => symbolKey(site.name, site.kind) === key).length;
    return {
      from: definition.from,
      to: definition.to,
      message: t(declarations > 1 ? "editor.nav_definition_duplicated" : "editor.nav_definition", {
        kind: definition.kind, name, references, declarations,
      }),
    };
  }

  if (!sites.length) return { message: t("editor.nav_no_references", { name }) };
  // Where in the cycle are we? On the definition (or anywhere that is not a
  // reference site) the first step lands on reference 1.
  const current = sites.findIndex((site) => pos >= site.hitFrom && pos <= site.to);
  const step = action === "previous" ? -1 : 1;
  const next =
    current === -1
      ? step === 1
        ? 0
        : sites.length - 1
      : (current + step + sites.length) % sites.length;
  const site = sites[next];
  return { from: site.from, to: site.to, message: t("editor.nav_reference", { n: next + 1, total: sites.length }) };
}

// Turn tree-sitter highlight captures into ordered, non-overlapping decoration
// spans. `captures` are `{ name, start, end }` where start/end are tree-sitter
// node indices — which are UTF-16 code-unit offsets into the very string
// CodeMirror holds, so they ARE CodeMirror positions and must be used as-is.
// (The byte<->UTF-16 position index is only for the server's UTF-8 byte ranges;
// running tree-sitter indices through it mis-scales every position the moment
// the document contains multi-byte text, so decorations drift earlier and
// earlier until captures near the end map before the visible tail and it goes
// completely unstyled.) Sort start-ascending, longest-first on ties, then keep a
// single monotonic cover so the longest capture on any span wins.
export function highlightRangesFromCaptures(captures) {
  const spans = captures
    .filter((capture) => captureClasses.has(capture.name))
    .map((capture) => ({
      cls: captureClasses.get(capture.name),
      start: capture.start,
      end: capture.end,
    }))
    .sort((left, right) => left.start - right.start || right.end - left.end);
  const ranges = [];
  let cursor = 0;
  for (const span of spans) {
    if (span.start < cursor || span.end <= span.start) continue;
    ranges.push(span);
    cursor = span.end;
  }
  return ranges;
}

let grammarPromise;
async function loadGrammar() {
  if (!grammarPromise) {
    grammarPromise = (async () => {
      const { Parser, Language, Query } = await import(assetUrl("./vendor/web-tree-sitter.js"));
      await Parser.init({
        locateFile: (name) => assetUrl(`./vendor/${name}`),
      });
      const [language, querySource] = await Promise.all([
        Language.load(assetUrl("./vendor/tree-sitter-lingrep.wasm")),
        fetch(assetUrl("./vendor/highlights.scm")).then((response) => response.text()),
      ]);
      const query = new Query(language, querySource);
      // Compiled once per page, not per keystroke.
      const navigationQuery = new Query(language, PATTERN_NAVIGATION_QUERY);
      return { Parser, language, query, navigationQuery };
    })();
  }
  return grammarPromise;
}

let codeMirrorPromise;
async function loadCodeMirror() {
  if (!codeMirrorPromise) {
    codeMirrorPromise = import(assetUrl("./vendor/codemirror.js"));
  }
  return codeMirrorPromise;
}

// UTF-8 byte length of one code point without encoding it. Lone surrogates
// take the U+FFFD replacement path, exactly like TextEncoder: 3 bytes.
function utf8ByteLength(character) {
  const codePoint = character.codePointAt(0);
  if (codePoint <= 0x7f) return 1;
  if (codePoint <= 0x7ff) return 2;
  if (codePoint <= 0xffff) return 3;
  return 4;
}

// One O(n) pass over `source` building cumulative UTF-8 byte / UTF-16 unit
// boundaries at every code point start. All byte-offset lookups for a render
// pass or diagnostic then share this index instead of re-walking and
// re-encoding the source per capture. CodeMirror document positions are
// UTF-16 code unit offsets, so the UTF-16 side maps 1:1.
export function createPositionIndex(source) {
  // Code point count never exceeds the UTF-16 length, so this capacity is exact.
  const byteBoundaries = new Uint32Array(source.length + 1);
  const utf16Boundaries = new Uint32Array(source.length + 1);
  let count = 0;
  let bytes = 0;
  let utf16 = 0;
  for (const character of source) {
    bytes += utf8ByteLength(character);
    utf16 += character.length;
    count += 1;
    byteBoundaries[count] = bytes;
    utf16Boundaries[count] = utf16;
  }
  return { byteBoundaries, utf16Boundaries, count, totalBytes: bytes };
}

// UTF-16 length of the longest prefix whose UTF-8 byte length is at most
// `byteOffset` (a mid-character offset resolves to the character's start).
function byteToUtf16(index, byteOffset) {
  if (byteOffset <= 0) return 0;
  let lo = 0;
  let hi = index.count;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (index.byteBoundaries[mid] <= byteOffset) lo = mid;
    else hi = mid - 1;
  }
  return index.utf16Boundaries[lo];
}

function rangeOnIndex(index, range) {
  if (!range || range.start < 0 || range.end < range.start || range.end > index.totalBytes) return null;
  return { start: byteToUtf16(index, range.start), end: byteToUtf16(index, range.end) };
}

export function utf8RangeToUtf16(source, range) {
  if (!range || range.start < 0 || range.end < range.start) return null;
  const index = createPositionIndex(source);
  return rangeOnIndex(index, range);
}

export function diagnosticReplacement(source, diagnostic, positions = createPositionIndex(source)) {
  if (typeof diagnostic?.replacement !== "string" || diagnostic.replacement.length !== 1) return null;
  const range = rangeOnIndex(positions, diagnostic.location?.byte_range);
  if (!range) return null;
  const expected = source.slice(range.start, range.end);
  if (expected !== diagnostic.args?.found) return null;
  return { from: range.start, to: range.end, expected, insert: diagnostic.replacement };
}

export function diagnosticExcerpt(source, location) {
  const range = utf8RangeToUtf16(source, location?.byte_range);
  let start = range?.start;
  let end = range?.end;
  if (start == null) {
    const lines = source.split("\n");
    if (!location?.line || location.line > lines.length) return null;
    start = lines.slice(0, location.line - 1).reduce((sum, line) => sum + line.length + 1, 0) + Math.max(0, location.column - 1);
    end = Math.min(source.length, start + 1);
  }
  const lineStart = source.lastIndexOf("\n", start - 1) + 1;
  const newline = source.indexOf("\n", end);
  const lineEnd = newline < 0 ? source.length : newline;
  return { text: source.slice(lineStart, lineEnd), caretStart: start - lineStart, caretWidth: Math.max(1, end - start), range: { start, end } };
}

export function shouldSelectDiagnostic(reason) { return reason === "blur" || reason === "submit"; }

// ---------------------------------------------------------------------------
// lingrep patterns vocabulary and completion logic (pure; exercised by the js-tests)
// ---------------------------------------------------------------------------

export const PATTERN_ATTRIBUTES = [
  ["text", "Text with variant spellings folded"],
  ["surface", "Exact source text"],
  ["lemma", "Dictionary lemma"],
  ["norm", "Normalized form"],
  ["upos", "Portable coarse POS tag (VERB, NOUN, …)"],
  ["xpos", "Provider-native POS tag"],
  ["unidic.pos1", "UniDic POS level 1 (major category)"],
  ["unidic.pos2", "UniDic POS level 2"],
  ["unidic.pos3", "UniDic POS level 3"],
  ["unidic.pos4", "UniDic POS level 4"],
  ["unidic.ctype", "UniDic conjugation type (カ行変格, 五段-カ行, …)"],
  ["unidic.cform", "UniDic conjugation form (終止形-一般, 連用形-一般, …)"],
  ["unidic.lform", "UniDic lexeme reading"],
  ["unidic.pron", "UniDic pronunciation"],
  ["unidic.orthbase", "UniDic base written form"],
  ["unidic.pronbase", "UniDic base pronunciation"],
  ["unidic.goshu", "UniDic word origin class (和, 漢, 外, …)"],
  ["unidic.itype", "UniDic initial variation type"],
  ["unidic.iform", "UniDic initial variation form"],
  ["unidic.ftype", "UniDic final variation type"],
  ["unidic.fform", "UniDic final variation form"],
  ["unidic.icontype", "UniDic initial connection type"],
  ["unidic.fcontype", "UniDic final connection type"],
  ["unidic.type", "UniDic lexeme class"],
  ["unidic.lemmaid", "UniDic lemma ID"],
  ["unidic.kana", "UniDic reading in kana"],
  ["unidic.kanabase", "UniDic base reading in kana"],
  ["unidic.form", "UniDic word form"],
  ["unidic.formbase", "UniDic base word form"],
  ["unidic.atype", "UniDic accent type"],
  ["unidic.acontype", "UniDic accent connection type"],
  ["unidic.amodtype", "UniDic accent modification type"],
  ["unidic.lextype", "UniDic dictionary source"],
];

const NODE_ATTRIBUTES = [
  ["node.kind", "Word or enhanced empty node"],
  ["node.id", "Sentence-local CoNLL-U ID"],
];

const SCHEMA_ATTRIBUTES = {
  "dep.head": "Number of the word this one attaches to (0 at the root)",
  "dep.rel": "Dependency relation to the head",
  "dep.enhanced": "Enhanced dependencies",
  "conllu.feats": "CoNLL-U FEATS column as written",
  "conllu.misc": "CoNLL-U MISC column as written",
};
/** The attributes to complete, as `[name, description]`: the bound corpus's `tokenKeys` when the page names them, known ones first, else every attribute the list above describes. */
export function patternAttributes(tokenKeys) {
  if (!tokenKeys?.length) return PATTERN_ATTRIBUTES;
  const known = PATTERN_ATTRIBUTES.filter(([name]) => tokenKeys.includes(name));
  const others = tokenKeys
    .filter((key) => !known.some(([name]) => name === key))
    .map((key) => [key, SCHEMA_ATTRIBUTES[key] ?? (key.startsWith("feat.") ? `UD feature ${key.slice(5)}` : "Attribute of this corpus")]);
  return [...known, ...others];
}

const HELP_JA = {
  "Text with variant spellings folded": "テキスト（表記をそろえた形）",
  "Exact source text": "表層形（原文のとおり）",
  "Dictionary lemma": "辞書形（見出し語）",
  "Normalized form": "正規化形",
  "Portable coarse POS tag (VERB, NOUN, …)": "共通の品詞タグ（VERB, NOUN, …）",
  "Provider-native POS tag": "解析器固有の品詞タグ",
  "UniDic POS level 1 (major category)": "UniDic 品詞大分類",
  "UniDic POS level 2": "UniDic 品詞中分類",
  "UniDic POS level 3": "UniDic 品詞小分類",
  "UniDic POS level 4": "UniDic 品詞細分類",
  "UniDic conjugation type (カ行変格, 五段-カ行, …)": "UniDic 活用型（カ行変格、五段-カ行など）",
  "UniDic conjugation form (終止形-一般, 連用形-一般, …)": "UniDic 活用形（終止形-一般、連用形-一般など）",
  "UniDic lexeme reading": "UniDic 語彙素読み",
  "UniDic pronunciation": "UniDic 発音形出現形",
  "UniDic base written form": "UniDic 書字形基本形",
  "UniDic base pronunciation": "UniDic 発音形基本形",
  "UniDic word origin class (和, 漢, 外, …)": "UniDic 語種（和、漢、外など）",
  "UniDic initial variation type": "UniDic 語頭変化型",
  "UniDic initial variation form": "UniDic 語頭変化形",
  "UniDic final variation type": "UniDic 語末変化型",
  "UniDic final variation form": "UniDic 語末変化形",
  "UniDic initial connection type": "UniDic 語頭変化結合型",
  "UniDic final connection type": "UniDic 語末変化結合型",
  "UniDic lexeme class": "UniDic 語彙素類",
  "UniDic lemma ID": "UniDic 語彙素ID",
  "UniDic reading in kana": "UniDic 仮名形出現形",
  "UniDic base reading in kana": "UniDic 仮名形基本形",
  "UniDic word form": "UniDic 語形出現形",
  "UniDic base word form": "UniDic 語形基本形",
  "UniDic accent type": "UniDic アクセント型",
  "UniDic accent connection type": "UniDic アクセント結合型",
  "UniDic accent modification type": "UniDic アクセント修飾型",
  "UniDic dictionary source": "UniDic 辞書種別",
  "Number of the word this one attaches to (0 at the root)": "係り先の語番号（文の中心は 0）",
  "Dependency relation to the head": "係り先との関係",
  "Enhanced dependencies": "拡張係り受け",
  "CoNLL-U FEATS column as written": "CoNLL-U の FEATS 欄そのまま",
  "CoNLL-U MISC column as written": "CoNLL-U の MISC 欄そのまま",
  "Attribute of this corpus": "このコーパスの属性",
  "Read the first token of a capture span": "キャプチャ範囲の最初のトークンの値",
  "Read the last token of a capture span": "キャプチャ範囲の最後のトークンの値",
  "Concatenate the attribute across the complete capture span": "キャプチャ範囲全体の値をつなげる",
  "Declared role (e.g. helper, research)": "定義の役割（helper, research など）",
  "Research category for the declaration": "定義の研究上の分類",
  "Provenance of the declaration": "定義の出典",
  "Example sentences, as a JSON-style list": "例文（JSON 形式のリスト）",
  "Sentences the declaration must NOT match": "一致してはならない文",
  "Analysis layer (e.g. S0, S1, S2, S3)": "分析の層（S0, S1, S2, S3 など）",
  "Pattern type (e.g. 文末尾から)": "パターンの種類（文末尾から など）",
  "命題: the propositional form covered": "命題: 対象とする命題の形",
  "Authoring status (TODO, FIXME, …)": "作成の状況（TODO, FIXME, …）",
  "How this maps to its upstream source": "元の資料との対応",
  "Compiler-owned: published name for this definition": "コンパイラが扱うキー: この定義の公開名",
  "Compiler-owned: %group membership, as a list": "コンパイラが扱うキー: 所属する %group のリスト",
  "Compiler-owned: rank used by `resolve … priority_order`": "コンパイラが扱うキー: `resolve … priority_order` の順位",
  "Compiler-owned: publication key": "コンパイラが扱うキー: 集計のキー",
  "Compiler-owned: published-value transform": "コンパイラが扱うキー: 公開する値の変換",
  "Compiler-owned: publication tags": "コンパイラが扱うキー: 公開のタグ",
  "Compiler-owned: rendering selector": "コンパイラが扱うキー: 表示の指定",
  "Compiler-owned: dictionary the catalog expects": "コンパイラが扱うキー: カタログが想定する辞書",
  "Compiler-owned: anchor an `admit` measures against": "コンパイラが扱うキー: `admit` が基準にする位置",
  "Compiler-owned: nesting ceiling for this catalog": "コンパイラが扱うキー: カタログの入れ子の上限",
  "Emitting pattern declaration": "一致を出力するパターンの定義",
  "Reusable definition; emits no matches": "再利用する部品の定義（一致は出力しない）",
  "Inline authored-term inventory": "語の一覧（レキシコン）の定義",
  "Named value list for `in` / `not in`": "`in` / `not in` で使う値の一覧",
  "File-level metadata values; precedes every declaration": "ファイル全体のメタデータの既定値（どの定義よりも前に書く）",
  "Closes the catalog's descriptive key set": "カタログで使う説明キーを宣言して閉じる",
  "Ordered publication program; one per catalog": "公開の手順（カタログに一つ）",
  "Zero-width: expression ends here": "直前にあることを確かめる（幅ゼロ）",
  "Zero-width: expression starts here": "直後に続くことを確かめる（幅ゼロ）",
  "Zero-width negated lookbehind": "直前にないことを確かめる（幅ゼロ）",
  "Zero-width negated lookahead": "直後に続かないことを確かめる（幅ゼロ）",
  "Repeat a captured span, compared by a canonical schema key": "キャプチャした範囲の繰り返し（スキーマのキーで比べる）",
  "Name a token condition for use as [@name].": "トークンの条件に名前を付け、[@名前] で参照します。",
  "Select definitions by metadata and refer to them as %name in a policy.": "メタデータで定義を選び、policy で %名前 として参照します。",
  "Reusable metadata for a definition": "定義に適用するメタデータのまとまり",
  "Apply a previously declared bundle to the next definition.": "宣言済みの bundle を次の定義に適用します。",
  "Replace a bundle value or remove it with none.": "bundle の値を上書きします。none で削除します。",
  "Match single-token captures in any order, allowing gaps.": "1 語ずつのキャプチャを任意の順で探します。間に別の語があっても一致します。",
  "Ignore tokens matching @test while matching this pattern.": "このパターンの照合中は @テスト に一致する語を読み飛ばします。",
  "Match values by cosine similarity to a word vector.": "単語ベクトルのコサイン類似度で値を照合します。",
  "Keep matches that satisfy the listed constraints.": "指定した条件をすべて満たす一致だけを残します。",
  "Calculate values for each match and name them with as $name.": "一致ごとに値を計算し、as $名前 で名前を付けます。",
  "test (token condition)": "テスト（トークンの条件）",
  "group (policy subject)": "グループ（公開規則の対象）",
  "bundle (shared metadata)": "バンドル（共通のメタデータ）",
  "Choose which values to use for grouping matches.": "一致を集計するための値を指定します。",
  "Name the analyzer and resource for this catalog.": "カタログで想定する解析器とリソースを指定します。",
  "Identify a word vector file by resource name and BLAKE3 digest.": "単語ベクトルファイルのリソース名と BLAKE3 ダイジェストを指定します。",
  "Declare the expected labels for attributes such as upos and dep.rel.": "upos や dep.rel などの属性で想定するラベルを宣言します。",
  "Assign a role and labels to a capture on each reading.": "解釈ごとにキャプチャの役割とラベルを指定します。",
  "Collect distinct label values by role for each reading.": "解釈ごとに役割別のラベル値を重複なく集めます。",
  "Select among overlapping matches by rank.": "重なる一致から順位に従って選びます。",
  "Drop a match if the specified relation holds.": "指定した関係が成り立つ一致を除きます。",
  "Keep a match only if the specified relation holds.": "指定した関係が成り立つ一致だけを残します。",
  "Remove matching material at the start or end of a match.": "一致の先頭または末尾から条件に合う部分を取り除きます。",
  "Keep matches that pass the publication conditions.": "公開条件を満たす一致だけを残します。",
  "Capture one token as $name.": "1 トークンを $name としてキャプチャします。",
  "The second word must immediately follow the first. Punctuation and skipped words count.": "2 番目の語が最初の語の直後にあること。句読点や読み飛ばした語も数えます。",
  "The first word.": "最初の語。",
  "The next word.": "直後の語。",
  "Named capture group": "名前付きキャプチャ",
  "Emitting pattern declaration: pattern NAME := expression.": "一致を出力するパターンの定義: pattern 名前 := 式.",
  "Reusable definition; reference it with @NAME. Emits no matches of its own.": "再利用する部品の定義。@名前 で参照します。それ自体は一致を出力しません。",
  "Authored-term inventory; use matches or summarize to inspect occurrences.": "語の一覧（レキシコン）。出現は matches か summarize で確かめます。",
  "Names a value list: set NAME := {a, b}. Reference it as [attr in @NAME].": "値の一覧に名前を付けます: set 名前 := {a, b}. [属性 in @名前] で参照します。",
  "File-level metadata values. Precedes the first annotation or declaration.": "ファイル全体のメタデータの既定値。最初の注記や定義より前に書きます。",
  "Declares — and closes — the catalog's descriptive key set.": "カタログで使う説明キーを宣言し、それ以外を使えなくします。",
  "Ordered publication program. Order is semantic.": "公開の手順。書いた順に意味があります。",
  "Closes a `defaults`, `schema`, `bundle`, or `policy` block.": "`defaults`、`schema`、`bundle`、`policy` のブロックを閉じます。",
  "Membership test: [text in {ある, 有る}]. Negate with `not in`.": "値の一覧に含まれるか: [text in {ある, 有る}]。否定は `not in`。",
  "Repeats a captured span: same_as($name, by=text). The projection is any canonical schema key.": "キャプチャした範囲を繰り返します: same_as($名前, by=text)。比べる属性はスキーマの任意のキーです。",
  "Zero-width lookbehind: the expression must end at this boundary without consuming input.": "後読み（幅ゼロ）: 式がこの位置で終わること。トークンは消費しません。",
  "Zero-width lookahead: the expression must start at this boundary without consuming input.": "先読み（幅ゼロ）: 式がこの位置から始まること。トークンは消費しません。",
  "Negated zero-width lookbehind: the expression must NOT end here.": "否定の後読み（幅ゼロ）: 式がここで終わらないこと。",
  "Negated zero-width lookahead: the expression must NOT start here.": "否定の先読み（幅ゼロ）: 式がここから始まらないこと。",
  "Compare surface forms after folding spelling variants.": "表記ゆれをまとめてから表層形を比べます。",
  "Compare the exact source text.": "原文の表記のまま比べます。",
  "Compare dictionary lemmas (inflection-insensitive).": "辞書形を比べます（活用の違いを無視）。",
  "Compare normalized forms.": "正規化形を比べます。",
  "Compare portable coarse POS tags.": "共通の品詞タグを比べます。",
  "Compare provider-native POS tags.": "解析器固有の品詞タグを比べます。",
  "Compare UniDic kana readings.": "UniDic の仮名の読みを比べます。",
  "Compare UniDic pronunciations.": "UniDic の発音を比べます。",
  "same_as comparison attribute": "same_as で比べる属性",
  "same_as comparison projection: any canonical schema key.": "same_as で比べる属性。スキーマの任意のキーを使えます。",
  "named capture": "名前付きキャプチャ",
  "captured span to repeat": "繰り返すキャプチャ範囲",
  "named capture, defined by name:[] or (?<name> …)": "名前付きキャプチャ（name:[] または (?<name> …) で定義）",
  "no capture with this name in this definition": "この定義にその名前のキャプチャはありません",
  "Find a head with a matching dependent": "条件に合う従属語を持つ主辞を検索",
  "Find a dependent with a matching head": "条件に合う主辞を持つ従属語を検索",
  "Any dependency label": "任意の依存関係ラベル",
  "Search enhanced dependencies": "拡張依存関係を検索",
  "Follow one or more edges": "1 本以上の辺をたどる",
  "Follow steps in order. Use ^ to go to a head and [test] to check the current node.": "順に辺をたどります。^ で主辞に移動し、[test] で現在のノードを調べます。",
  "Follow this step zero or more times": "この辺を 0 回以上たどります",
  "Follow this step one or more times": "この辺を 1 回以上たどります",
  "Follow this step at most once": "この辺を 0 回または 1 回たどります",
  "Follow an edge to its head": "辺を逆にたどって主辞に移動します",
  "Word or enhanced empty node": "語または拡張依存関係の空ノード",
  "Sentence-local CoNLL-U ID": "文内の CoNLL-U ID",
  "Return once per head with a matching dependent": "条件に合う従属語があれば主辞ごとに 1 件を返します",
  "Return the dependent and bind its head as $head": "従属語を返し、主辞を $head に束縛します",
  "Require no matching dependent": "条件に合う従属語がない場合に一致します",
  "Match a label and its subtypes on one edge": "1 本の辺で指定したラベルとその下位分類に一致します",
  "Match a relation with this deep feature": "この深層素性を持つ依存関係に一致します",
  "Match a relation without this deep feature": "この深層素性を持たない依存関係に一致します",
  "The left word must precede the right word. Other words may intervene.": "左の語が右の語より前にあれば、間に別の語があっても一致します。",
  "The left token of the focused search": "検索対象となる左側の語",
  "The head of the focused token": "検索対象の語の主辞",
  "Bind a word and return one match per assignment": "語を束縛し、割り当てごとに 1 件を返します",
  "Count matching dependents, including zero": "該当する従属語の数を 0 件も含めて記録します",
  "Bind the enhanced edge and its label": "拡張依存関係の辺とラベルを束縛します",
  "Measurement for this match": "この一致の測定値",
  "Use a captured token’s basic head": "キャプチャした語の基本依存関係の主辞を使います",
  "no such definition in this document": "この文書にその定義はありません",
  "fragment (reusable; emits no matches)": "部品（再利用する定義。一致は出力しない）",
  "fragment (emits nothing)": "部品（一致を出力しない）",
  "lexicon (authored-term inventory; emits occurrences)": "レキシコン（語の一覧。出現を出力する）",
  "lexicon": "レキシコン",
  "set (named values; emits no matches)": "値の一覧（一致は出力しない）",
  "set (named values)": "値の一覧",
  "pattern (emits matches)": "パターン（一致を出力する）",
  "pattern": "パターン",
};
const help = (text, locale) => (locale === "ja" ? HELP_JA[text] ?? text.replace(/^UD feature (.+)$/, "UD の素性 $1") : text);

let valueNames = null;
/** Sets the value names completions and hovers read: the `sets` object of label-names.json. */
export function setValueNames(sets) {
  valueNames = sets;
}
if (typeof document !== "undefined") {
  fetch(assetUrl("./label-names.json"))
    .then((response) => (response.ok ? response.json() : null))
    .then((names) => names && setValueNames(names.sets))
    .catch(() => {});
}
const VALUE_SETS = { upos: ["ud-v2", "spacy"], "dep.rel": ["ud-v2", "clearnlp"] };
const capitalized = (text) => text.charAt(0).toUpperCase() + text.slice(1);
/** The values of `attribute` the label sets name, as `[value, description]`: the name in `locale` (English where a value has no Japanese name), with the UniDic categories a upos tag covers, and the label set for a value only ClearNLP has. */
export function attributeValueNames(attribute, locale = "en") {
  const sets = VALUE_SETS[attribute] ?? (attribute.startsWith("unidic.") ? ["unidic"] : []);
  const seen = new Map();
  for (const set of sets) {
    for (const [value, name] of Object.entries(valueNames?.[set]?.[attribute] ?? {})) {
      if (seen.has(value)) continue;
      const ja = locale === "ja" && name.ja;
      const unidic = name.unidic && name.unidic !== (ja ? name.ja : name.en) ? (ja ? `（${name.unidic}）` : ` (${name.unidic})`) : "";
      const described = (ja ? name.ja : capitalized(name.en)) + unidic + (set === "clearnlp" ? " · ClearNLP" : "");
      seen.set(value, described);
    }
  }
  return [...seen].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
}

export const PATTERN_BY_VALUES = PATTERN_ATTRIBUTES.map(([name]) => name);
export const PATTERN_KEY_COMPONENTS = [
  ["first", "Read the first token of a capture span"],
  ["last", "Read the last token of a capture span"],
  ["span", "Concatenate the attribute across the complete capture span"],
];

// Descriptive keys a catalog declares, and the compiler-owned keys that are
// admitted without declaration. Counts are occurrences across the tracked
// catalogs, which is why `role` and `source` lead: the list was previously
// missing the four most-used keys entirely.
//
// A `schema` block CLOSES a catalog's descriptive key set, so this list is a
// starting point rather than a guarantee — an undeclared key is refused, and
// a compiler-owned key is an error to declare.
const DESCRIPTIVE_METADATA_KEYS = [
  ["role", "Declared role (e.g. helper, research)"],
  ["category", "Research category for the declaration"],
  ["source", "Provenance of the declaration"],
  ["examples", "Example sentences, as a JSON-style list"],
  ["counterexamples", "Sentences the declaration must NOT match"],
  ["layer", "Analysis layer (e.g. S0, S1, S2, S3)"],
  ["type", "Pattern type (e.g. 文末尾から)"],
  ["meidai", "命題: the propositional form covered"],
  ["status", "Authoring status (TODO, FIXME, …)"],
  ["mapping_note", "How this maps to its upstream source"],
];
export const PATTERN_METADATA_KEYS = [
  ...DESCRIPTIVE_METADATA_KEYS,
  // Compiler-owned: admitted without declaration, and an error to declare.
  ["output_name", "Compiler-owned: published name for this definition"],
  ["groups", "Compiler-owned: %group membership, as a list"],
  ["priority_order", "Compiler-owned: rank used by `resolve … priority_order`"],
  ["key", "Compiler-owned: publication key"],
  ["transform", "Compiler-owned: published-value transform"],
  ["tags", "Compiler-owned: publication tags"],
  ["render", "Compiler-owned: rendering selector"],
  ["dictionary", "Compiler-owned: dictionary the catalog expects"],
  ["anchor", "Compiler-owned: anchor an `admit` measures against"],
  ["max_nesting", "Compiler-owned: nesting ceiling for this catalog"],
];

export const PATTERN_TOP_LEVEL = [
  { label: "pattern", template: "pattern ${name} := ${}.", type: "keyword", info: "Emitting pattern declaration" },
  { label: "fragment", template: "fragment ${name} := ${}.", type: "keyword", info: "Reusable definition; emits no matches" },
  { label: "lexicon", template: "lexicon ${name} by [text, norm] := {\n  \"${term}\"\n}.", type: "keyword", info: "Inline authored-term inventory" },
  { label: "set", template: "set ${NAME} := {${}}.", type: "keyword", info: "Named value list for `in` / `not in`" },
  { label: "test", template: "test ${name} := ${upos}=${NOUN}.", type: "keyword", info: "Name a token condition for use as [@name]." },
  { label: "group", template: "group ${name} := ${layer} = \"${S1}\".", type: "keyword", info: "Select definitions by metadata and refer to them as %name in a policy." },
  { label: "use", template: "use @${name}", type: "keyword", info: "Apply a previously declared bundle to the next definition." },
  { label: "defaults", template: "defaults\n  ${}\nend", type: "keyword", info: "File-level metadata values; precedes every declaration" },
  { label: "schema", template: "schema\n  ${}\nend", type: "keyword", info: "Closes the catalog's descriptive key set" },
  { label: "bundle", template: "bundle ${name}\n  ${}\nend", type: "keyword", info: "Reusable metadata for a definition" },
  { label: "policy", template: "policy\n  ${}\nend", type: "keyword", info: "Ordered publication program; one per catalog" },
  { label: "any_order", template: "any_order(${a}:[], ${b}:[])", type: "function", info: "Match single-token captures in any order, allowing gaps." },
  { label: "preceded_by", template: "preceded_by(${})", type: "function", info: "Zero-width: expression ends here" },
  { label: "followed_by", template: "followed_by(${})", type: "function", info: "Zero-width: expression starts here" },
  { label: "!preceded_by", template: "!preceded_by(${[]})", type: "function", info: "Zero-width negated lookbehind" },
  { label: "!followed_by", template: "!followed_by(${[]})", type: "function", info: "Zero-width negated lookahead" },
  { label: "same_as", template: "same_as($${name}, by=${text})", type: "function", info: "Repeat a captured span, compared by a canonical schema key" },
  { label: "capture", detail: "name:[]", template: "${name}:[${}]", type: "function", info: "Capture one token as $name." },
  { label: "capture span", detail: "(?<name> …)", template: "(?<${name}> ${})", type: "function", info: "Named capture group" },
  { label: "dependency", detail: "[] -[obj]-> _", template: "[upos=${VERB}] -[${obj}]-> ${_}", type: "function", info: "Find a head with a matching dependent" },
  { label: "dependency (incoming)", detail: "[] <-[obj]- []", template: "[upos=${NOUN}] <-[${obj}]- [upos=${VERB}]", type: "function", info: "Find a dependent with a matching head" },
];

// Documentation shown on hover. Keyword entries double as operator docs.
const NEXT_WORD_HELP = "The second word must immediately follow the first. Punctuation and skipped words count.";
const PATH_HELP = "Follow steps in order. Use ^ to go to a head and [test] to check the current node.";

export const PATTERN_KEYWORD_DOCS = [
  ["next_word", NEXT_WORD_HELP],
  ["pattern", "Emitting pattern declaration: pattern NAME := expression."],
  ["fragment", "Reusable definition; reference it with @NAME. Emits no matches of its own."],
  ["lexicon", "Authored-term inventory; use matches or summarize to inspect occurrences."],
  ["set", "Names a value list: set NAME := {a, b}. Reference it as [attr in @NAME]."],
  ["test", "Name a token condition for use as [@name]."],
  ["group", "Select definitions by metadata and refer to them as %name in a policy."],
  ["bundle", "Reusable metadata for a definition"],
  ["use", "Apply a previously declared bundle to the next definition."],
  ["override", "Replace a bundle value or remove it with none."],
  ["any_order", "Match single-token captures in any order, allowing gaps."],
  ["skip", "Ignore tokens matching @test while matching this pattern."],
  ["near", "Match values by cosine similarity to a word vector."],
  ["where", "Keep matches that satisfy the listed constraints."],
  ["measure", "Calculate values for each match and name them with as $name."],
  ["defaults", "File-level metadata values. Precedes the first annotation or declaration."],
  ["schema", "Declares — and closes — the catalog's descriptive key set."],
  ["policy", "Ordered publication program. Order is semantic."],
  ["key", "Choose which values to use for grouping matches."],
  ["analyzer", "Name the analyzer and resource for this catalog."],
  ["vectors", "Identify a word vector file by resource name and BLAKE3 digest."],
  ["labels", "Declare the expected labels for attributes such as upos and dep.rel."],
  ["interpret", "Assign a role and labels to a capture on each reading."],
  ["classify", "Collect distinct label values by role for each reading."],
  ["resolve", "Select among overlapping matches by rank."],
  ["exclude", "Drop a match if the specified relation holds."],
  ["require", "Keep a match only if the specified relation holds."],
  ["detach", "Remove matching material at the start or end of a match."],
  ["admit", "Keep matches that pass the publication conditions."],
  ["end", "Closes a `defaults`, `schema`, `bundle`, or `policy` block."],
  ["in", "Membership test: [text in {ある, 有る}]. Negate with `not in`."],
  ["same_as", "Repeats a captured span: same_as($name, by=text). The projection is any canonical schema key."],
  ["preceded_by", "Zero-width lookbehind: the expression must end at this boundary without consuming input."],
  ["followed_by", "Zero-width lookahead: the expression must start at this boundary without consuming input."],
  ["not_preceded_by", "Negated zero-width lookbehind: the expression must NOT end here."],
  ["not_followed_by", "Negated zero-width lookahead: the expression must NOT start here."],
];

export const PATTERN_ATTRIBUTE_EXAMPLES = {
  text: "[text=走った]",
  lemma: "[lemma=走る]",
  upos: "[upos=VERB]",
  "unidic.pos1": "[unidic.pos1=動詞]",
  "unidic.ctype": "[unidic.ctype=五段-カ行]",
  "unidic.cform": "[unidic.cform=終止形]",
  "unidic.goshu": "[unidic.goshu=和]",
  "unidic.kana": "[unidic.kana=ハシ]",
  "unidic.pron": "[unidic.pron=はし]",
  "unidic.atype": "[unidic.atype=3]",
  "unidic.lemmaid": "[unidic.lemmaid=28806]",
};

export const PATTERN_BY_VALUE_DOCS = {
  text: "Compare surface forms after folding spelling variants.",
  surface: "Compare the exact source text.",
  lemma: "Compare dictionary lemmas (inflection-insensitive).",
  norm: "Compare normalized forms.",
  upos: "Compare portable coarse POS tags.",
  xpos: "Compare provider-native POS tags.",
  "unidic.kana": "Compare UniDic kana readings.",
  "unidic.pron": "Compare UniDic pronunciations.",
};

// Signature help for calls that take arguments. `params` render in order with
// the active one emphasized; `doc` explains the call itself.
export const PATTERN_SIGNATURES = {
  next_word: {
    name: "next_word",
    params: [
      { label: "$first", doc: "The first word." },
      { label: "$next", doc: "The next word." },
    ],
    doc: NEXT_WORD_HELP,
  },
  same_as: {
    name: "same_as",
    params: [
      { label: "$capture", doc: "Named capture whose span is repeated." },
      { label: "by=text", doc: "Comparison projection: any canonical schema key." },
    ],
    doc: "Consumes the next span when it compares equal to the captured span.",
  },
};

const WORD_CHAR = /[\p{L}\p{N}_]/u;

function* declarationHeaders(source) {
  const header = /(?:^[ \t]*|(?<=\.)[ \t]+)(?:bundle\s+([\p{L}\p{N}_]+)|(?:(pattern|fragment|test|set|lexicon|group)\s+)?([\p{L}\p{N}_]+)(?:\s*\(\s*([\p{L}\p{N}_]+)\s*\)|\s+by\s+\[[^\]]+\])?\s*:=)/gmu;
  for (const match of maskLiterals(source).matchAll(header)) {
    const [, bundle, kind, name, parameter] = match;
    yield { name: bundle ?? name, kind: bundle ? "bundle" : kind ?? "pattern", parameter, from: match.index };
  }
}

export function patternDefinitions(source, { includeDuplicates = false } = {}) {
  const definitions = [];
  const seen = new Set();
  for (const { name, kind, parameter } of declarationHeaders(source)) {
    const key = symbolKey(name, kind);
    if (!includeDuplicates && seen.has(key)) continue;
    seen.add(key);
    definitions.push(parameter ? { name, kind, parameter } : { name, kind });
  }
  return definitions;
}

export function definitionAtOffset(source, offset) {
  return definitionInHeaders(declarationHeaders(source), offset);
}

function definitionInHeaders(headers, offset) {
  let found = null;
  for (const declaration of headers) {
    if (declaration.from > offset && found !== null) break;
    found = declaration;
  }
  return found && ["pattern", "fragment"].includes(found.kind) ? found.name : null;
}

// The diagram panel named by `data-pattern-diagram="<textarea id>"`. It loads
// only while open. Returns the function to call when the source or the cursor
// changes.
/**
 * The Analysis tools panel that compares the editor's pattern with the pattern
 * of the last search over the selected corpus.
 */
function patternCompare(state, textarea) {
  const panel = document.querySelector(`[data-pattern-compare="${textarea.id}"]`);
  if (!panel) return;
  const body = panel.querySelector("[data-compare-body]");
  const note = panel.querySelector("[data-compare-note]");
  const say = (key) => {
    note.dataset.i18n = key;
    note.textContent = t(key);
  };
  panel.querySelector("[data-compare-run]").addEventListener("click", () => {
    const source = state.source();
    if (!corpusRun.submitted) return say("diff.no_search");
    if (corpusRun.submitted.source === source) return say("diff.same");
    const form = textarea.closest("form");
    const field = (name) => form?.querySelector(`[name="${name}"]`)?.value ?? "";
    say("diff.running");
    body.replaceChildren();
    void globalThis.htmx.ajax("POST", "api/pattern/compare", {
      target: body,
      swap: "innerHTML",
      values: {
        a: corpusRun.submitted.source,
        b: source,
        corpus: field("corpus"),
        level: panel.querySelector("[data-compare-level]").value,
        search_scope: field("search_scope"),
        overlaps: field("overlaps"),
      },
    }).then(() => say("diff.help"), () => say("diff.failed"));
  });
}

function patternDiagram(state, textarea) {
  const panel = document.querySelector(`[data-pattern-diagram="${textarea.id}"]`);
  if (!panel) return () => {};
  const body = panel.querySelector("[data-diagram-body]");
  const note = panel.querySelector("[data-diagram-note]");
  const nameNode = panel.querySelector("[data-diagram-name]");
  const expand = panel.querySelector("[data-diagram-expand]");
  let controller = null;
  let timer = null;
  let shown = null;
  const say = (key) => {
    if (key) note.dataset.i18n = key;
    else delete note.dataset.i18n;
    note.textContent = key ? t(key) : "";
  };
  const load = async () => {
    if (panel.matches("details:not([open]), [hidden]")) return;
    const source = state.source();
    const offset = state.view?.state.selection.main.head ?? textarea.selectionStart ?? 0;
    const definition = definitionAtOffset(source, offset);
    // A response to an earlier source must not replace the diagram.
    controller?.abort();
    if (definition === null) {
      if (!body.firstChild) say("editor.diagram_none");
      return;
    }
    const key = JSON.stringify([source, definition, expand.checked]);
    if (key === shown) {
      panel.removeAttribute("data-stale");
      say(null);
      return;
    }
    controller = new AbortController();
    try {
      const response = await fetch("api/pattern/diagram", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ source, definition, expand: expand.checked }),
        signal: controller.signal,
      });
      const result = await response.json();
      if (result.status === "rendered") {
        const svg = new DOMParser().parseFromString(result.svg, "image/svg+xml").documentElement;
        body.replaceChildren(document.importNode(svg, true));
        nameNode.textContent = definition;
        panel.removeAttribute("data-stale");
        shown = key;
        say(null);
      } else if (result.status === "invalid") {
        panel.toggleAttribute("data-stale", Boolean(body.firstChild));
        say(body.firstChild ? "editor.diagram_stale" : "editor.diagram_invalid");
      } else if (result.status === "unavailable") {
        body.replaceChildren();
        nameNode.textContent = definition;
        panel.removeAttribute("data-stale");
        delete note.dataset.i18n;
        note.textContent = result.reason;
      } else {
        say("editor.diagram_failed");
      }
    } catch (error) {
      if (error?.name !== "AbortError") say("editor.diagram_failed");
    }
  };
  panel.addEventListener("toggle", load);
  expand.addEventListener("change", load);
  return () => {
    clearTimeout(timer);
    timer = setTimeout(load, CHECK_DELAY_MS);
  };
}

/// One-line preview of a lingrep patterns source for folded UI chrome: the first actual
/// pattern name. Grammar-level statements everyone ships (`defaults`,
/// `set NAME := {…}`, `fragment NAME := …`) explain nothing to a researcher,
/// so the preview initially prefers kind === "pattern" (bare or explicit)
/// definitions over fragments and sets, falling back to the first definition
/// of any kind, then to the bare count, then to nothing.
///
/// Non-ASCII names are kept intact. Returns `null` when no definition exists,
/// letting the caller decide its static label.
export function patternPreview(source, label = "Pattern") {
  // Raw occurrences feed the pick: a name defined both as a fragment and as a
  // pattern picks its pattern site even though the navigation index dedupes
  // it away. The (+N more) count stays the distinct definition count.
  const occurrences = patternDefinitions(source, { includeDuplicates: true });
  if (occurrences.length === 0) return label;
  const picked =
    occurrences.find((definition) => definition.kind === "pattern") ??
    occurrences[0];
  const more = patternDefinitions(source).length - 1;
  return `${label}: ${picked.name}${more > 0 ? ` (+${more} more)` : ""}`;
}

function localDefinition(code, pos) {
  let start = 0;
  let assigned = false;
  let inPath = false;
  for (const stop of code.matchAll(/-\[\s*(?:enhanced\s+)?path\(|\]->|\.(?=\s|$)|:=/g)) {
    if (stop[0].startsWith("-[")) { inPath = true; continue; }
    if (stop[0] === "]->") { inPath = false; continue; }
    if (inPath && stop[0] === ".") continue;
    if (stop[0] === ":=") {
      inPath = false;
      if (assigned && stop.index >= pos) return code.slice(start, stop.index);
      if (assigned) start = stop.index;
      assigned = true;
    } else {
      if (stop.index >= pos) return code.slice(start, stop.index);
      start = stop.index + 1;
      assigned = false;
    }
  }
  return code.slice(start);
}

function maskLiterals(source) {
  return source.replace(/#[^\n]*|\/(?:\\.|[^/\\])*\/|"(?:\\.|[^"\\])*"/g, text => " ".repeat(text.length));
}

// Expand only masked declaration bodies for draft analysis. Metadata such as
// key: [...] precedes := and must never supply a binding.
function bindingBody(local) {
  const assignment = local.indexOf(":=");
  const body = assignment < 0 ? local : local.slice(assignment + 2);
  return body.replace(/(?<![\p{L}\p{N}_])([\p{L}\p{N}_]+)\s*:\s*(\[[^\]]*(?:\]|$))/gu, "(?<$1> $2)");
}

function captureBindings(source, pos, includeValues) {
  const code = maskLiterals(source);
  return scopedBindings(code, bindingBody(pos === undefined ? code : localDefinition(code, pos)), includeValues);
}

function scopedBindings(code, local, includeValues) {
  const names = new Map();
  const addCaptures = (body, prefix) => {
    for (const [, name] of body.matchAll(/\(\?<\s*([\p{L}\p{N}_]+)\s*>/gu)) {
      names.set(prefix + name, "named capture, defined by name:[] or (?<name> …)");
    }
  };
  addCaptures(local, "");
  const inclusions = [...local.matchAll(/@([\p{L}\p{N}_]+)::([\p{L}\p{N}_]+)/gu)];
  if (inclusions.length) {
    const starts = new Map();
    for (const declaration of code.matchAll(/(?:^|\s)([\p{L}\p{N}_]+)\s*:=/gu)) {
      starts.set(declaration[1], declaration.index + declaration[0].length);
    }
    for (const [, fragment, instance] of inclusions) {
      if (starts.has(fragment)) addCaptures(bindingBody(localDefinition(code, starts.get(fragment))), instance + "::");
    }
  }
  const compact = local.match(/\]\s*(\))?\s*(<)?-\[[^\]]+\]->?\s*(?:([\[_])|\(\?<)/u);
  if (compact) {
    const [, named, incoming, anonymous] = compact;
    if (!named) names.set("focus", "The left token of the focused search");
    if (incoming && anonymous) names.set("head", "The head of the focused token");
  }
  if (includeValues) {
    for (const binding of local.matchAll(/\bas\s+\$([\p{L}\p{N}_]+)\s*(\]->)?/gu)) {
      names.set(binding[1], binding[2] ? "Bind the enhanced edge and its label"
        : /\bmeasure\s/.test(local.slice(0, binding.index)) ? "Measurement for this match"
        : "Count matching dependents, including zero");
    }
  }
  return names;
}

export function patternCaptures(source, pos) {
  const inKey = pos !== undefined && /(?:^|\n)\s*key\s*:\s*\[[^\]]*$/.test(source.slice(0, pos));
  return [...captureBindings(source, pos, inKey).keys()];
}

export function inspectionAt(check, source, pos) {
  if (check?.source !== source || !check.inspections?.length) return null;
  // A key precedes the declaration whose results it projects.
  const line = source.slice(source.lastIndexOf("\n", pos - 1) + 1, pos);
  const headers = check.headers ?? [...declarationHeaders(source)];
  const name = /^\s*key\s*:/.test(line)
    ? headers.find(header => header.from > pos)?.name
    : definitionInHeaders(headers, pos);
  return check.inspections.find(item => item.name === name) ?? null;
}

function widthText({min, max}) {
  if (min === 1 && max === 1) return t("editor.one_token");
  const width = max == null ? min + "+" : min === max ? min : min + "–" + max;
  return t("editor.token_width", {width});
}

function bindingText(binding) {
  switch (binding.kind) {
    case "token":
    case "span": return widthText(binding);
    case "node": return t("editor.binding_node");
    case "edge": return t("editor.binding_edge");
    case "count": return t("editor.binding_count");
    case "measure": return t("editor.binding_measure");
  }
}

// Incomplete drafts have no compiler result. Only infer widths for simple
// sequences of token tests. Leave unresolved references and alternatives open.
function draftBindings(source, pos, inKey) {
  const code = maskLiterals(source);
  const local = bindingBody(localDefinition(code, pos));
  const facts = new Map();
  for (const match of local.matchAll(/\(\?<\s*([\p{L}\p{N}_]+)\s*>\s*((?:\[[^\]]*\]\s*)+)([+*?]|\{\s*(\d+)\s*(,\s*(\d*)\s*)?\})?\s*\)/gu)) {
    const [, name, tests, repeat, lower, range, upper] = match;
    // The quantifier applies only to the final token test.
    const fixed = tests.match(/\[/g).length - 1;
    const min = fixed + (lower ? Number(lower) : repeat === "*" || repeat === "?" ? 0 : 1);
    const max = range ? (upper ? fixed + Number(upper) : null)
      : lower ? min : repeat === "*" || repeat === "+" ? null : fixed + 1;
    facts.set(name, {name, kind: min === 1 && max === 1 ? "token" : "span", min, max});
  }
  const clause = local.search(/\bwhere\s/);
  for (const match of local.matchAll(/\(\?<\s*([\p{L}\p{N}_]+)\s*>/gu)) {
    if ((clause < 0 || match.index < clause) && !/(?:->|<-\[[^\]]*\]-)\s*$/.test(local.slice(0, match.index))) continue;
    facts.set(match[1], { name: match[1], kind: "node" });
  }
  return [...scopedBindings(code, local, inKey).keys()].map(name => facts.get(name) ?? {name});
}

export function captureChoices(source, pos, context, check) {
  const prefix = source.slice(0, context.from);
  const inKey = /(?:^|\n)\s*key\s*:\s*\[[^\]]*$/.test(prefix);
  const repeat = context.kind === "same-as-arg" || /\bsame_as\s*\(\s*\$$/.test(prefix);
  const interval = /\b(?:span|same_entity|relation)\s*\([^()]*$/.test(prefix);
  const surface = /\b(?:alternate|count|mean|max|depth|basic_head)\s*\(\s*\(?\s*\$$/.test(prefix);
  const bindings = inspectionAt(check, source, pos)?.bindings ?? draftBindings(source, pos, inKey);
  // next_word and included fragments allow forward references.
  let available;
  if (!inKey && context.kind !== "next-word-arg" && (repeat || bindings.some(b => b.kind === "node"))) {
    const code = maskLiterals(source);
    available = scopedBindings(code, bindingBody(localDefinition(code.slice(0, context.from), context.from)), false);
  }
  const choices = bindings.filter(b => {
    if (inKey) return true;
    if (available && (repeat || b.kind === "node") && !available.has(b.name)) return false;
    if (!b.kind || b.kind === "token") return true;
    if (interval) return b.kind === "span";
    if (repeat) return b.kind === "span" && b.min >= 1 && b.max != null && b.max <= 8;
    return !surface && b.kind === "node";
  });
  return {
    captures: choices.map(b => b.name),
    captureInfo: new Map(choices.map(b => [b.name, bindingText(b)])),
    countHead: choices.find(b => b.kind !== "node")?.name ?? null,
  };
}

const PATH_START = /^\s*(enhanced\s+)?path\(/;

function dependencyContext(source, start, close, pos, from, word) {
  const arrow = source.slice(start + 2, pos);
  const end = close - (start + 2);
  const regular = PATH_START.test(arrow);
  const prefix = source.slice(0, start).trimEnd();
  const binder = prefix.match(/(?:\(\?<\s*([\p{L}\p{N}_]+)\s*>\s*\[[^\]]*\]\s*\)|([\p{L}\p{N}_]+)\s*:\s*\[[^\]]*\])$/u);
  const compact = binder ? /(?:^|:=)\s*$/.test(prefix.slice(0, binder.index))
    : prefix.endsWith("]") || prefix.endsWith("<");
  const head = prefix.match(/\$([\p{L}\p{N}_:]+)$/u);
  const binding = !!binder && !compact;
  if (!compact && !head && !binding && !prefix.endsWith(")")) return null;
  const counted = /\b(?:count|mean|max)\s*\(\s*\(?\s*\$[\p{L}\p{N}_:]+$/u.test(prefix);
  if (end < 0) {
    if (/(?:^|[\s|+(^])family\([a-z0-9_]*$/.test(arrow)) return { kind: "relation", family: true, from, word };
    const term = arrow.match(/(?:^|[\s|+(^])([@\p{L}\p{N}_:*]*)$/u)?.[1];
    if (term === undefined || (!regular && /\bas\s/.test(arrow))) return { kind: "none", from, word };
    if (term.startsWith("@")) return { kind: "relation-set", from, word };
    const beforeTerm = arrow.slice(0, arrow.length - term.length).trim();
    const modifiers = !compact && !counted && !beforeTerm;
    return { kind: "relation", word: term, from: pos - term.length, regular, modifiers,
      inverse: beforeTerm.endsWith("^"), allowPath: modifiers || (!compact && !counted && beforeTerm === "enhanced"),
      alternative: arrow.includes("|") };
  }
  const tail = arrow.slice(end + 1);
  const incoming = prefix.endsWith("<");
  if (!tail || (!incoming && tail === "-")) return { kind: "none", from, word };
  if (!/^->?\s*\$?[\p{L}\p{N}_]*$/u.test(tail)) return null;
  const label = arrow.slice(0, end).trim();
  const enhanced = /^enhanced[\s*+]/.test(label);
  const path = regular || label.includes("+");
  const negative = /\bnot\s+(?:\$[\p{L}\p{N}_:]+|basic_head\([^)]*\))$/u.test(prefix);
  return { kind: "endpoint", from, word, compact, incoming, counted, enhanced, path, regular, negative, binding,
    head: head?.[1] ?? binder?.[1] ?? binder?.[2], dollar: source[from - 1] === "$" };
}

// Where is the cursor? Pure textual analysis (robust on the incomplete input
// typical while typing, where the parse tree is mostly ERROR nodes). The
// scanner skips `#` line comments and `/regex/` literals so brackets inside
// them do not disturb the nesting state.
export function patternCompletionContext(source, pos) {
  let from = pos;
  while (from > 0 && WORD_CHAR.test(source[from - 1])) from--;
  const word = source.slice(from, pos);
  const before = source[from - 1];

  const lineStart = source.lastIndexOf("\n", Math.max(0, from - 1)) + 1;
  const keyPrefix = source.slice(lineStart, from);
  const keyList = keyPrefix.match(/^\s*key\s*:\s*\[([^\]]*)$/u);
  if (keyList) {
    if (before === "$") return { kind: "capture", from, word };
    const current = keyList[1].split(",").at(-1).trimStart();
    if (/^\$[\p{L}\p{N}_]+\.[\p{L}\p{N}_]*$/u.test(current)) {
      return { kind: "key-capture-segment", from, word };
    }
    if (/^\$[\p{L}\p{N}_]+\.[\p{L}\p{N}_]+\.[\p{L}\p{N}_]*$/u.test(current)) {
      return { kind: "key-capture-attribute", from, word };
    }
    if (current === "" || /^[\p{L}\p{N}_]*$/u.test(current)) {
      return { kind: "key-match-attribute", from, word };
    }
    return { kind: "none", from, word };
  }

  let bracketDepth = 0;
  let parenDepth = 0;
  let lastBoundary = -1; // last of [ ( & | , { outside comments/regex
  let lastOpenParenOwner = null; // identifier directly before the innermost unmatched (
  let edgeStart = -1;
  let edgeEnd = -1;
  let i = 0;
  while (i < from) {
    const ch = source[i];
    if (ch === "#") {
      const newline = source.indexOf("\n", i);
      if (newline < 0 || newline >= from) return { kind: "none", from, word };
      i = newline + 1;
      continue;
    }
    if (ch === "/") {
      // Treat as a regex literal and skip to its unescaped closing slash.
      let j = i + 1;
      while (j < from && (source[j] !== "/" || source[j - 1] === "\\")) j++;
      if (j >= from) return { kind: "none", from, word }; // inside an open regex
      i = j + 1;
      continue;
    }
    if (ch === "[") {
      if (!bracketDepth) {
        edgeStart = source[i - 1] === "-" ? i - 1 : -1;
        edgeEnd = -1;
      }
      bracketDepth++;
      lastBoundary = i;
    }
    else if (ch === "]") {
      bracketDepth = Math.max(0, bracketDepth - 1);
      if (!bracketDepth) edgeEnd = i;
    }
    else if (ch === "(") {
      parenDepth++;
      lastBoundary = i;
      let k = i - 1;
      while (k >= 0 && WORD_CHAR.test(source[k])) k--;
      lastOpenParenOwner = source.slice(k + 1, i) || lastOpenParenOwner;
    } else if (ch === ")") {
      parenDepth = Math.max(0, parenDepth - 1);
      if (parenDepth === 0) lastOpenParenOwner = null;
    } else if (ch === "&" || ch === "|" || ch === "," || ch === "{") {
      lastBoundary = i;
    }
    i++;
  }

  if (edgeStart >= 0 && bracketDepth < 2) {
    const edge = dependencyContext(source, edgeStart, edgeEnd, pos, from, word);
    if (edge?.regular && bracketDepth && !parenDepth) return { kind: "none", from, word };
    if (edge) return edge;
  }
  if (before === "@") {
    if (/^\s*use\s+@$/.test(keyPrefix)) return { kind: "bundle", from, word };
    const prefix = source.slice(0, from - 1);
    const policyOperand = /\bwith\s*:\s*$/.test(prefix);
    let kinds;
    if (/\bin\s+$/.test(prefix)) kinds = ["set"];
    else if (bracketDepth || /^\s*skip\s*:\s*@$/.test(keyPrefix) || /^\s*test\s+[^:=]+:=/m.test(localDefinition(prefix, from))) kinds = ["test"];
    else if (/\b(resolve|detach)\s+$/.test(prefix)) kinds = ["pattern"];
    else if (/\b(exclude|require|admit)\s+$/.test(prefix)) kinds = ["pattern", "lexicon"];
    else if (policyOperand) kinds = ["pattern", "fragment", "lexicon"];
    else kinds = ["pattern", "fragment"];
    return { kind: "reference", kinds, from, word, policyOperand };
  }
  if (before === "%") return { kind: "group", from, word };
  if (parenDepth && lastOpenParenOwner === "next_word") {
    const args = source.slice(0, from).match(/\bnext_word\(\s*(?:\$([\p{L}\p{N}_:]+)\s*,\s*)?\$?$/u);
    if (args) return { kind: "next-word-arg", first: args[1], dollar: before === "$", from, word };
  }
  if (!bracketDepth && before === "!") return { kind: "negative-assertion", from: from - 1, word: "!" + word };
  if (before === "$") return { kind: /\bas\s+\$$/.test(keyPrefix) ? "none" : "capture", from, word };
  if (!bracketDepth && !parenDepth) {
    const prefix = source.slice(0, from);
    if (/\bwhere\s+$/.test(prefix)) return { kind: "where", from, word };
    if (/(?:,\s*|\bnot\s+)$/.test(prefix) && /\bwhere\s/.test(localDefinition(prefix, from))) {
      return { kind: "where", from, word, negative: /\bnot\s+$/.test(prefix) };
    }
  }
  const segment = source.slice(lastBoundary + 1, from);
  const guard = edgeStart >= 0 && bracketDepth === 2 && source.slice(edgeStart + 2, from).match(PATH_START);
  if (bracketDepth > 0 && (source[lastBoundary] === "{" || source[lastBoundary] === ",")) {
    const list = source.slice(0, lastBoundary + 1).match(/([\p{L}\p{N}_.]+)\s+(?:not\s+)?in\s*\{[^{}\]]*$/u);
    if (list) {
      const kind = list[1] === "upos" ? "pos-value" : list[1] === "dep.rel" ? "rel-value" : "none";
      return { kind, from, word };
    }
  }
  const assignment = segment.match(/^\s*([\p{L}\p{N}_.]+)\s*=\s*$/u);
  if (assignment && (bracketDepth > 0 || parenDepth > 0)) {
    const attribute = assignment[1].toLowerCase();
    if (guard && attribute === "node.kind") return { kind: "node-kind", enhanced: !!guard[1], from, word };
    if (attribute === "upos") return { kind: "pos-value", from, word };
    if (attribute === "dep.rel") return { kind: "rel-value", from, word };
    if (attribute === "by") return { kind: "by-value", from, word };
    return { kind: "none", from, word };
  }
  if (parenDepth > 0 && lastOpenParenOwner === "same_as" && segment.trim() === "") {
    return { kind: "same-as-arg", from, word };
  }
  if (bracketDepth > 0) {
    if (guard && segment.trim() === "") return { kind: "attribute", node: true, from, word };
    return segment.trim() === "" ? { kind: "attribute", from, word } : { kind: "none", from, word };
  }
  if (parenDepth > 0) return { kind: "none", from, word };

  let block;
  for (const match of source.slice(0, from).matchAll(/^[ \t]*(defaults|schema|bundle|end)\b(?!\s*:=)/gm)) {
    block = match[1];
  }
  if (block && block !== "end") return { kind: "metadata-key", block, from, word };

  return { kind: "top-level", from, word };
}

function describeKind(kind, verbose, locale = "en") {
  return help(describeKindText(kind, verbose), locale);
}
function describeKindText(kind, verbose) {
  switch (kind) {
    case "test":
      return "test (token condition)";
    case "group":
      return "group (policy subject)";
    case "bundle":
      return "bundle (shared metadata)";
    case "fragment":
      return verbose ? "fragment (reusable; emits no matches)" : "fragment (emits nothing)";
    case "lexicon":
      return verbose ? "lexicon (authored-term inventory; emits occurrences)" : "lexicon";
    case "set":
      return verbose ? "set (named values; emits no matches)" : "set (named values)";
    default:
      return verbose ? "pattern (emits matches)" : "pattern";
  }
}

function familyHelp(term, locale) {
  const base = term.replace(/:?\*$/, "");
  if (term.endsWith(":*")) return locale === "ja" ? `${base} の下位分類のみ` : `${base} subtypes only`;
  return locale === "ja" ? `${base} とその下位分類` : `${base} and its subtypes`;
}

function endpointHelp(context) {
  if (context.negative) return "Require no matching dependent";
  if (context.incoming) return "Return the dependent and bind its head as $head";
  return "Return once per head with a matching dependent";
}

export function patternCompletionOptions(context, env = { definitions: [], captures: [] }) {
  const locale = env.locale ?? currentLocale(), attributes = patternAttributes(env.tokenKeys);
  const say = (text) => help(text, locale);
  const projection = locale === "ja" ? "キーの値: " : "key projection: ";
  switch (context.kind) {
    case "relation-set":
      return env.definitions.filter(d => d.kind === "set")
        .map(d => ({ label: d.name, type: "variable", info: describeKind("set", false, locale) }));
    case "relation": {
      const options = attributeValueNames("dep.rel", locale)
        .filter(([name]) => name !== "ROOT" && name !== "root")
        .map(([label, info]) => ({ label, type: "enum", info }));
      if (context.family) return options.filter(o => /^[a-z][a-z0-9_]*$/.test(o.label))
        .map(o => ({ ...o, info: familyHelp(o.label, locale) }));
      const base = context.word.match(/^[a-z][a-z0-9_]*/)?.[0];
      if (base && options.some(o => o.label === base)) {
        options.push({ label: `family(${base})`, type: "function", info: familyHelp(base, locale) },
          { label: base + ":*", type: "enum", info: familyHelp(base + ":*", locale) });
      } else {
        options.push({ label: "family", template: "family(${obj})", type: "function",
          info: say("Match a label and its subtypes on one edge") });
      }
      if (context.regular || !context.alternative) {
        options.push({ label: context.regular ? "." : "*", type: "operator", info: say("Any dependency label") });
      }
      if (context.regular && !context.inverse) {
        options.push({ label: "^", type: "operator", info: say("Follow an edge to its head") });
      }
      if (context.allowPath) options.push({ label: "path", type: "function",
        template: "path(${xcomp}* ${obj})", info: say(PATH_HELP) });
      if (context.modifiers) options.push(
        { label: "enhanced", apply: "enhanced ", type: "keyword", info: say("Search enhanced dependencies") },
        { label: "+", apply: "+ ", type: "operator", info: say("Follow one or more edges") },
      );
      return options;
    }
    case "next-word-arg":
      return env.captures.filter(name => name !== context.first)
        .map(name => ({ label: context.dollar ? name : "$" + name, type: "variable", info: env.captureInfo?.get(name) ?? say(NEXT_WORD_HELP) }));
    case "where":
    case "endpoint": {
      const options = context.compact || context.counted ? [] : env.captures
        .filter(name => context.regular || name !== context.head)
        .map(name => ({ label: context.dollar ? name : "$" + name, type: "variable", info: env.captureInfo?.get(name) ?? say("named capture") }));
      if (context.dollar || (context.kind === "where" && context.negative)) return options;
      if (context.kind === "where") {
        const [first, next] = env.captures;
        if (next) options.push({ label: "next_word", template: "next_word($${" + first + "}, $${" + next + "})",
          type: "function", info: say(NEXT_WORD_HELP) });
        const head = env.countHead === undefined ? env.captures[0] : env.countHead;
        if (!head) return options;
        options.push({ label: "count", template: "count($${" + head + "} -[${obj}]-> []) as $${n}",
          type: "function", info: say("Count matching dependents, including zero") });
        return options;
      }
      if (!context.enhanced && !context.path && !context.binding) {
        if (!context.counted) options.push({ label: "_", type: "keyword", info: say(endpointHelp(context)) });
        options.push({ label: "[]", template: "[${}]", type: "function",
          info: say(context.counted ? "Count matching dependents, including zero" : endpointHelp(context)) });
      }
      if (!context.negative && !context.counted && (!context.binding || context.enhanced || context.path)) {
        options.push({ label: "name:[]", template: "${name}:[${}]", type: "function",
          info: say("Bind a word and return one match per assignment") });
      }
      if (context.enhanced) options.push({ label: "basic_head", template: "basic_head($${name})", type: "function",
        info: say("Use a captured token’s basic head") });
      return options;
    }
    case "key-match-attribute":
    case "key-capture-attribute":
      return attributes.map(([name, info]) => ({
        label: name,
        type: "property",
        info: `${projection}${say(info)}`,
      }));
    case "key-capture-segment":
      return [
        ...attributes.map(([name, info]) => ({
          label: name,
          type: "property",
          info: `${locale === "ja" ? "キャプチャのキーの値: " : "capture key projection: "}${say(info)}`,
        })),
        ...PATTERN_KEY_COMPONENTS.map(([name, info]) => ({
          label: name,
          type: "enum",
          info: say(info),
          apply: `${name}.`,
        })),
      ];
    case "node-kind":
      return (context.enhanced ? ["word", "empty"] : ["word"]).map(label => ({ label, type: "enum" }));
    case "attribute":
      return (context.node ? [...attributes, ...NODE_ATTRIBUTES] : attributes).map(([name, info]) => ({
        label: name,
        type: "property",
        info: say(info),
        apply: `${name}=`,
      }));
    case "pos-value":
    case "rel-value":
      return attributeValueNames(context.kind === "pos-value" ? "upos" : "dep.rel", locale).map(([value, info]) => ({ label: value, type: "enum", info }));
    case "by-value":
      return attributes.map(([value]) => ({
        label: value,
        type: "enum",
        info: say(PATTERN_BY_VALUE_DOCS[value] ?? "same_as comparison attribute"),
      }));
    case "bundle":
    case "group":
      return [...new Set([...(env.symbols ?? []), ...(env.definitions ?? [])]
        .filter((symbol) => symbol.kind === context.kind)
        .map((symbol) => symbol.name))]
        .map((label) => ({ label, type: "variable", info: describeKind(context.kind, false, locale) }));
    case "reference":
      return env.definitions
        .filter(({ kind, parameter }) => context.kinds.includes(kind) && !(context.policyOperand && parameter))
        .map(({ name, kind, parameter }) => ({
          label: name,
          type: "variable",
          info: describeKind(kind, false, locale),
          template: parameter ? name + "(=${" + parameter + "})" : undefined,
        }));
    case "capture":
      return env.captures.map((name) => ({
        label: name,
        type: "variable",
        info: env.captureInfo?.get(name) ?? say("named capture"),
      }));
    case "same-as-arg":
      return env.captures.map((name) => ({
        label: `$${name}`,
        type: "variable",
        info: env.captureInfo?.get(name) ?? say("captured span to repeat"),
      }));
    case "metadata-key":
      return (context.block === "defaults" ? PATTERN_METADATA_KEYS : DESCRIPTIVE_METADATA_KEYS).map(([name, info]) => ({
        label: name,
        type: "property",
        info: say(info),
        apply: `${name}: `,
      }));
    case "negative-assertion":
    case "top-level":
      return PATTERN_TOP_LEVEL
        .filter(entry => context.kind !== "negative-assertion" || entry.label.startsWith("!"))
        .map(entry => ({ ...entry, info: say(entry.info) }));
    default:
      return [];
  }
}

// Documentation for the token under `pos`, for hover tooltips. Pure textual
// analysis like patternCompletionContext: tolerant of incomplete input, and
// returns null inside `#` comments where no documentation applies.
export function patternHoverInfo(source, pos, locale = currentLocale()) {
  const say = (text) => help(text, locale);
  if (pos < 0 || pos > source.length) return null;
  const lineStart = source.lastIndexOf("\n", Math.max(0, pos - 1)) + 1;
  if (source.slice(lineStart, pos).includes("#")) return null;
  const lineEnd = source.indexOf("\n", pos);
  const line = source.slice(lineStart, lineEnd < 0 ? source.length : lineEnd);
  const offset = pos - lineStart;
  if (source[pos] === "<" && /\$[\p{L}\p{N}_:]+\s*$/u.test(source.slice(0, pos)) && /^<\s*\$/.test(source.slice(pos))) {
    return { from: pos, to: pos + 1, title: "<",
      detail: say("The left word must precede the right word. Other words may intervene.") };
  }
  const binder = line.slice(0, offset).match(/\(\?<\s*[\p{L}\p{N}_]*$/u);
  const start = binder ? lineStart + binder.index : pos;
  if (binder || source[pos] === "_" || source[pos] === "[") {
    const context = patternCompletionContext(source, start);
    if (context.kind === "endpoint" && !context.counted && !context.word) {
      const title = binder ? source.slice(start).match(/^\(\?<[^>]*>/)?.[0] : source[pos];
      if (title) return { from: start, to: start + title.length, title,
        detail: say(binder ? "Bind a word and return one match per assignment" : endpointHelp(context)) };
    }
  }
  const token = [...maskLiterals(line).matchAll(/!(?:preceded_by|followed_by)\b|(?:unidic\.|dep\.|conllu\.|feat\.|node\.)?[\p{L}\p{N}_]+(?:[:-][\p{L}\p{N}_]+)*/gu)]
    .find(({ 0: word, index }) => index <= offset && offset <= index + word.length);
  if (!token) return null;
  const [word] = token;
  const from = lineStart + token.index;
  const to = from + word.length;
  const inKeyProjection = /^\s*key\s*:\s*\[[^\]]*$/u.test(source.slice(lineStart, from));

  if (/^\s*:\s*\[/.test(source.slice(to))) {
    const prefix = maskLiterals(source.slice(0, from));
    const local = localDefinition(prefix, from);
    if (local.includes(":=")) {
      const endpoint = patternCompletionContext(source, from).kind === "endpoint" || /\bwhere\s/.test(local);
      return { from, to, title: word, detail: say(endpoint
        ? "Bind a word and return one match per assignment" : "Capture one token as $name.") };
    }
  }
  const marker = source[from - 1];
  const feature = source.slice(0, from).match(/[a-z0-9_*)](@!?)$/);
  if (feature) {
    const term = source.lastIndexOf("-[", from);
    if (term > source.lastIndexOf("]", from) && patternCompletionContext(source, term + 2).kind === "relation") {
      return { from: from - feature[1].length, to, title: feature[1] + word,
        detail: say(feature[1] === "@!" ? "Match a relation without this deep feature" : "Match a relation with this deep feature") };
    }
  }
  if (marker === "%") {
    return { from: from - 1, to, title: marker + word, detail: describeKind("group", true, locale) };
  }
  if (marker === "@") {
    const kind = patternCompletionContext(source, from).kind;
    const key = symbolKey(word, kind);
    const definition = patternDefinitions(source).find(entry => symbolKey(entry.name, entry.kind) === key);
    return {
      from: from - 1,
      to,
      title: marker + word,
      detail: definition
        ? describeKind(definition.kind, true, locale)
        : say("no such definition in this document"),
    };
  }
  if (marker === "$") {
    const names = captureBindings(source, from, true);
    return {
      from: from - 1,
      to,
      title: `$${word}`,
      detail: say(names.get(word) ?? "no capture with this name in this definition"),
    };
  }

  if (word === "count" && /^\s*\(\s*\$/.test(source.slice(to))) {
    return { from, to, title: word, detail: say("Count matching dependents, including zero") };
  }
  const familyStart = source.endsWith("family(", from) ? from - "family(".length : from;
  const family = source.slice(familyStart).match(/^family\(([a-z][a-z0-9_]*)\)/);
  const relation = patternCompletionContext(source, familyStart);
  const inRelation = relation.kind === "relation";
  if (family && (inRelation || /\bset\s+\S+\s*:=\s*\{[^}]*$/u.test(source.slice(0, familyStart)))) {
    return { from: familyStart, to: familyStart + family[0].length,
      title: family[0], detail: familyHelp(family[1], locale) };
  }
  if (inRelation) {
    if (word === "path" && source[to] === "(" && relation.allowPath) {
      return { from, to, title: word, detail: say(PATH_HELP) };
    }
    if (relation.regular) {
      const repeat = { "*": "Follow this step zero or more times", "+": "Follow this step one or more times",
        "?": "Follow this step at most once" }[source[to]];
      if (repeat) return { from, to: to + 1, title: word + source[to], detail: say(repeat) };
      if (marker === "^") return { from: from - 1, to, title: "^" + word, detail: say("Follow an edge to its head") };
    }
    const suffix = source.slice(to).match(/^:?\*/)?.[0];
    if (suffix) return { from, to: to + suffix.length, title: word + suffix, detail: familyHelp(word + suffix, locale) };
    const named = attributeValueNames("dep.rel", locale).find(([label]) => label === word);
    if (named) return { from, to, title: word, detail: named[1] };
  }

  if (inKeyProjection) {
    const component = PATTERN_KEY_COMPONENTS.find(([name]) => name === word);
    if (component) return { from, to, title: word, detail: say(component[1]) };
    const attribute = PATTERN_ATTRIBUTES.find(([name]) => name === word);
    if (attribute) {
      return { from, to, title: word, detail: `${locale === "ja" ? "キーの値: " : "Key projection: "}${say(attribute[1])}` };
    }
  }

  // Attribute value: the word directly follows `attr=`.
  const before = source.slice(Math.max(0, from - 40), from);
  const valueOf = before.match(/([\p{L}\p{N}_.]+)\s*=\s*$/u);
  if (valueOf) {
    const attribute = valueOf[1].toLowerCase();
    if (Object.hasOwn(VALUE_SETS, attribute) || attribute.startsWith("unidic.")) {
      const named = attributeValueNames(attribute, locale).find(([name]) => name === word);
      return named ? { from, to, title: `${attribute}=${word}`, detail: named[1] } : null;
    }
    if (attribute === "by") {
      const detail = PATTERN_BY_VALUE_DOCS[word];
      return detail ? { from, to, title: `by=${word}`, detail: say(detail) } : null;
    }
    return null;
  }

  // Attribute name: the word is directly followed by `=`.
  if (/^\s*=/.test(source.slice(to, to + 4))) {
    if (word === "by") {
      return { from, to, title: "by=", detail: say("same_as comparison projection: any canonical schema key.") };
    }
    const attribute = PATTERN_ATTRIBUTES.find(([name]) => name === word) ?? NODE_ATTRIBUTES.find(([name]) => name === word);
    if (!attribute) return null;
    const example = PATTERN_ATTRIBUTE_EXAMPLES[word];
    return {
      from,
      to,
      title: word,
      detail: example ? `${say(attribute[1])} — ${locale === "ja" ? "例" : "e.g."} ${example}` : say(attribute[1]),
    };
  }

  // Keywords and call names, but not definition names (`name :=`).
  if (!/^\s*:=/.test(source.slice(to, to + 4))) {
    const lookup = word.startsWith("!") ? "not_" + word.slice(1) : word;
    const keyword = PATTERN_KEYWORD_DOCS.find(([name]) => name === lookup);
    if (keyword) return { from, to, title: word, detail: say(keyword[1]) };
  }
  return null;
}

// Is the cursor inside a call's argument list? Returns the call and which
// argument is active (top-level commas before the cursor), skipping comments
// and /regex/ literals and ignoring commas nested in [], {}, or deeper ().
export function patternSignatureContext(source, pos) {
  let bracketDepth = 0;
  let braceDepth = 0;
  const parens = []; // stack of { owner, at, commas }
  let i = 0;
  while (i < pos) {
    const ch = source[i];
    if (ch === "#") {
      const newline = source.indexOf("\n", i);
      i = newline < 0 ? pos : newline + 1;
      continue;
    }
    if (ch === "/") {
      let j = i + 1;
      while (j < pos && (source[j] !== "/" || source[j - 1] === "\\")) j++;
      if (j >= pos) return null; // inside an open regex literal
      i = j + 1;
      continue;
    }
    if (ch === "[") bracketDepth++;
    else if (ch === "]") bracketDepth = Math.max(0, bracketDepth - 1);
    else if (ch === "{") braceDepth++;
    else if (ch === "}") braceDepth = Math.max(0, braceDepth - 1);
    else if (ch === "(") {
      let k = i - 1;
      while (k >= 0 && WORD_CHAR.test(source[k])) k--;
      parens.push({ owner: source.slice(k + 1, i), at: i, commas: 0 });
    } else if (ch === ")") {
      parens.pop();
    } else if (ch === "," && parens.length > 0 && bracketDepth === 0 && braceDepth === 0) {
      parens[parens.length - 1].commas++;
    }
    i++;
  }
  const open = parens[parens.length - 1];
  if (!open || !PATTERN_SIGNATURES[open.owner]) return null;
  const signature = PATTERN_SIGNATURES[open.owner];
  return {
    name: open.owner,
    parenPos: open.at,
    argIndex: Math.min(open.commas, signature.params.length - 1),
    signature,
  };
}

// ---------------------------------------------------------------------------
// Browser integration
// ---------------------------------------------------------------------------

// Compile facts for the status line. Returns null when the server sent none —
// a stubbed `{"status":"valid"}` (browser tests) must not break the editor.
export function statsSummary(stats) {
  if (!stats) return null;
  return t("editor.stats", {
    definitions: countLabel("definition", stats.definitions),
    references: countLabel("reference", stats.references),
    depth: stats.depth,
    states: stats.nfa_states,
  });
}

// What the status line says about a completed check. Null for anything that is
// not a successful compile — the invalid path has its own message, built from
// the blocking diagnostic.
export function checkStatusLine(result, localWarnings = []) {
  if (result?.status !== "valid") return null;
  const warnings = (result.diagnostics?.length ?? 0) + localWarnings.length;
  const headline = warnings
    ? t("editor.status_valid_warnings", { warnings: countLabel("warning", warnings) })
    : t("editor.status_valid");
  if (localWarnings.length > 0) return `${headline} ${localWarnings[0].summary}`;
  const summary = statsSummary(result.stats);
  return summary ? t("editor.status_with_stats", { headline, summary }) : headline;
}

// A warning is not an invalidity. Kept separate from the status text so the
// distinction is asserted rather than implied by where a DOM call sits.
export function ariaInvalidFor(result) {
  return result?.status === "valid" ? "false" : "true";
}

const COUNT_KEYS = {
  definition: ["editor.count_definition", "editor.count_definitions"],
  reference: ["editor.count_reference", "editor.count_references"],
  warning: ["editor.count_warning", "editor.count_warnings"],
};
function countLabel(noun, n) {
  return t(COUNT_KEYS[noun][n === 1 ? 0 : 1], { n });
}

function renderStatus(state) {
  const message = typeof state.statusMessage === "function" ? state.statusMessage() : state.statusMessage ?? "";
  if (state.submitNotice && state.submitNoticeSource !== state.source()) state.submitNotice = null;
  state.status.textContent = state.submitNotice ? `${t(state.submitNotice)} ${message}` : message;
}

function setValidity(state, invalid) {
  for (const field of [state.textarea, state.view.contentDOM]) {
    if (invalid == null) field.removeAttribute("aria-invalid");
    else field.setAttribute("aria-invalid", invalid);
  }
}

function status(state, message, terminal = false, invalid = false) {
  state.statusMessage = message;
  state.status.toggleAttribute("data-invalid", invalid);
  state.status.setAttribute("aria-live", terminal ? "polite" : "off");
  renderStatus(state);
}

function submitNotice(state, key) {
  state.submitNotice = key;
  state.submitNoticeSource = state.source();
  renderStatus(state);
  state.status.setAttribute("aria-live", "polite");
}

function diagnosticMessage(diagnostic) {
  return diagnostic?.message_key ? t(diagnostic.message_key, diagnostic.args ?? null) : diagnostic?.message || t("editor.diag_invalid");
}

// The navigation index for the current parse. Rebuilt per request rather than
// cached: `state.tree` is replaced on every edit, and a stale index would
// navigate to positions the document no longer has. Returns null when there is
// no tree at all.
function navigationIndexFor(state) {
  if (!state.tree || !state.navigationQuery) return null;
  return patternNavigationIndex(state.navigationQuery.captures(state.tree.rootNode));
}

// tree-sitter returns a tree for malformed text — with ERROR nodes in it — so
// "the pattern does not parse" is never why navigation is unavailable. The two
// real causes are the highlight cap (which nulls the tree and marks the
// wrapper) and a request that arrives before the first parse.
export function outlineEntries(index, filter = "") {
  const query = filter.trim().toLocaleLowerCase();
  return (index?.definitionSites ?? []).filter(({ name }) => name.toLocaleLowerCase().includes(query));
}

function navigationUnavailable(state) {
  return state.wrapper.classList.contains("pattern-editor-plain")
    ? t("editor.nav_unavailable_cap")
    : t("editor.nav_unavailable_parse");
}

function bindOutline(state) {
  const button = document.querySelector("[data-editor-outline-open]");
  const dialog = document.querySelector("[data-editor-outline]");
  if (!button || !dialog) return;
  const form = dialog.querySelector("form");
  const search = dialog.querySelector("[data-outline-search]");
  const choices = dialog.querySelector("[data-outline-choices]");
  const jump = dialog.querySelector("[data-outline-jump]");
  const check = dialog.querySelector("[data-outline-check-examples]");
  const rename = dialog.querySelector("[data-outline-rename]");
  const renameField = dialog.querySelector("[data-outline-rename-field]");
  const newName = dialog.querySelector("[data-outline-new-name]");
  const applyRename = dialog.querySelector("[data-outline-apply-rename]");
  const renameError = dialog.querySelector("[data-outline-rename-error]");
  let source;
  let index;
  let entries = [];
  const updateActions = () => {
    const entry = entries[choices.selectedIndex];
    jump.disabled = !entry;
    check.disabled = !entry || !["pattern", "fragment"].includes(entry.kind);
    rename.disabled = !entry || !["bundle", "group"].includes(entry.kind);
    renameField.hidden = true;
    renameError.textContent = "";
  };
  const render = () => {
    entries = outlineEntries(index, search.value);
    const options = document.createDocumentFragment();
    for (const { name, kind } of entries) {
      options.append(new Option(`${name} · ${kind}`));
    }
    choices.replaceChildren(options);
    choices.selectedIndex = entries.length ? 0 : -1;
    updateActions();
  };
  button.hidden = false;
  button.addEventListener("click", () => {
    index = navigationIndexFor(state);
    if (!index) {
      status(state, navigationUnavailable(state), true);
      return;
    }
    source = state.source();
    search.value = "";
    render();
    dialog.showModal();
    search.focus();
  });
  search.addEventListener("input", render);
  choices.addEventListener("change", updateActions);
  dialog.querySelector("[data-outline-close]").addEventListener("click", () => dialog.close());
  const beginRename = () => {
    renameField.hidden = false;
    const valid = state.tree && !state.tree.rootNode.hasError;
    newName.disabled = applyRename.disabled = !valid;
    if (!valid) {
      renameError.textContent = t("editor.rename_syntax");
      return;
    }
    newName.value = entries[choices.selectedIndex].name;
    newName.focus();
    newName.select();
  };
  rename.addEventListener("click", beginRename);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    if (choices.selectedIndex < 0) return;
    if (source !== state.source()) {
      source = state.source();
      index = navigationIndexFor(state);
      render();
      return;
    }
    const { name, kind, from: anchor, to: head } = entries[choices.selectedIndex];
    if (event.submitter === applyRename ||
        (document.activeElement === newName && !newName.disabled)) {
      if (applyRename.disabled) return;
      const result = planSymbolRename(index, anchor, newName.value.trim());
      if (result.error) {
        renameError.textContent = t(result.error);
        newName.focus();
        return;
      }
      dialog.close();
      state.view.dispatch({ changes: result.changes, userEvent: "input.rename" });
      state.view.focus();
      return;
    }
    dialog.close();
    if (event.submitter === check && ["pattern", "fragment"].includes(kind)) {
      state.textarea.dispatchEvent(new CustomEvent("pattern:check-examples", {
        bubbles: true,
        detail: { name },
      }));
      return;
    }
    state.view.dispatch({ selection: { anchor, head }, scrollIntoView: true });
    state.view.focus();
  });
}

function runNavigation(state, action) {
  const index = navigationIndexFor(state);
  if (!index) {
    status(state, navigationUnavailable(state), true);
    return true;
  }
  const target = navigationTarget(index, state.view.state.selection.main.head, action);
  if (!state.status.hasAttribute("data-invalid")) status(state, target.message, true);
  if (target.from === undefined) return true;
  state.view.dispatch({
    selection: { anchor: target.from, head: target.to },
    scrollIntoView: true,
  });
  return true;
}

// Tree-sitter powered syntax highlighting, kept outside @codemirror/language
// so the pinned lingrep patterns WASM grammar and highlights.scm stay the single source of
// truth. Reparses fully on each change; documents over the highlight cap fall
// back to plain text.
function patternTreeSitter(state, cm) {
  const { ViewPlugin, Decoration } = cm;
  const compute = (view) => {
    const source = view.state.doc.toString();
    const positions = createPositionIndex(source);
    state.positions = positions;
    if (positions.totalBytes > MAX_HIGHLIGHT_BYTES) {
      state.tree?.delete();
      state.tree = null;
      state.wrapper.classList.add("pattern-editor-plain");
      status(state, () => t("editor.highlight_paused"));
      return Decoration.none;
    }
    state.wrapper.classList.remove("pattern-editor-plain");
    const tree = state.parser.parse(source);
    state.tree?.delete();
    state.tree = tree;
    const spans = highlightRangesFromCaptures(
      state.query.captures(tree.rootNode).map(({ name, node }) => ({
        name,
        start: node.startIndex,
        end: node.endIndex,
      })),
    );
    const ranges = spans.map((span) =>
      Decoration.mark({ class: span.cls }).range(span.start, span.end),
    );
    return Decoration.set(ranges);
  };
  return ViewPlugin.fromClass(
    class {
      constructor(view) {
        this.decorations = compute(view);
      }
      update(update) {
        if (update.docChanged) this.decorations = compute(update.view);
      }
    },
    { decorations: (plugin) => plugin.decorations },
  );
}

// Marks `state.sampleSource`, the source ranges that consumed the sample token
// selected in the results. `sample:source` on the textarea sets them.
function sampleSourceMarks(state, cm) {
  const { ViewPlugin, Decoration } = cm;
  const compute = (view) => {
    const length = view.state.doc.length;
    const ranges = (state.sampleSource ?? [])
      .filter(([from, to]) => from < to && to <= length)
      .sort(([a], [b]) => a - b);
    return Decoration.set(
      ranges.map(([from, to]) => Decoration.mark({ class: "cm-sample-source" }).range(from, to)),
      true,
    );
  };
  return ViewPlugin.fromClass(
    class {
      constructor(view) {
        this.decorations = compute(view);
      }
      update(update) {
        if (update.docChanged) state.sampleSource = [];
        this.decorations = compute(update.view);
      }
    },
    { decorations: (plugin) => plugin.decorations },
  );
}

const PORTABLE_ATTRIBUTES = PATTERN_ATTRIBUTES.map(([key]) => key).filter((key) => !key.includes("."));

// `preceding` is the last non-space character before the error. An error is a
// token test only after `[` or a test operator, or when it begins with one.
export function localSyntaxMessage(errorText, preceding = "[") {
  if (errorText.includes("-[]")) return { key: "editor.diag_arrow_label", args: null };
  if (errorText.includes("<-[")) return { key: errorText.includes("]->") ? "editor.diag_arrow_direction" : "editor.diag_arrow_head", args: null };
  if (errorText.includes("count(") && errorText.includes("]->")) return { key: "editor.diag_arrow_count", args: null };
  const inTest = "[&|!(".includes(preceding || " ") || /^\s*[&|!(]/.test(errorText);
  const name = inTest && /^[\s&|!(]*([A-Za-z_][A-Za-z0-9_]*)\s*(?:!?[=~]|\s(?:not\s+)?in\b)/.exec(errorText)?.[1];
  if (!name || PORTABLE_ATTRIBUTES.includes(name)) return { key: "editor.diag_syntax_local", args: null };
  return {
    key: name === "orth" || name === "form" ? "editor.diag_unknown_attribute_written" : "editor.diag_unknown_attribute",
    args: { name, portable: PORTABLE_ATTRIBUTES.join(", ") },
  };
}

const CLOSERS = { "[": "]", "(": ")", "{": "}" };

/**
 * Returns the innermost unclosed bracket in `text`, or null. Skips brackets
 * in strings, regex operands, and comments.
 */
export function unclosedBracket(text) {
  const open = [];
  for (let index = 0; index < text.length; index += 1) {
    const char = text[index];
    if (char === "#") {
      const end = text.indexOf("\n", index);
      if (end === -1) break;
      index = end;
    } else if (char === '"' || (char === "/" && /~\s*$/.test(text.slice(0, index)))) {
      index += 1;
      while (index < text.length && text[index] !== char) index += text[index] === "\\" ? 2 : 1;
    } else if (char in CLOSERS) {
      open.push({ open: char, close: CLOSERS[char], index });
    } else if (open.length && char === open[open.length - 1].close) {
      open.pop();
    }
  }
  return open.pop() ?? null;
}

const UPOS_TAGS = ["ADJ", "ADP", "ADV", "AUX", "CCONJ", "DET", "INTJ", "NOUN", "NUM", "PART", "PRON", "PROPN", "PUNCT", "SCONJ", "SYM", "VERB", "X"];

/**
 * The literal `upos` operands under `root` that are not Universal POS tags
 * (https://universaldependencies.org/u/pos/), as tree-sitter nodes. Regex
 * operands are skipped.
 */
export function unknownUposValues(root) {
  const unknown = [];
  const visit = (node) => {
    if (node.type === "attribute" && node.childForFieldName("attribute")?.text === "upos") {
      const set = node.childForFieldName("values");
      for (const value of (set ?? node).namedChildren.filter((child) => child.type === "value")) {
        const text = value.text.replace(/^"(.*)"$/, "$1");
        if (!text.startsWith("/") && !UPOS_TAGS.includes(text)) unknown.push(value);
      }
      return;
    }
    for (const child of node.namedChildren) visit(child);
  };
  visit(root);
  return unknown;
}

function localValueWarnings(state) {
  if (!state.tree) return [];
  return unknownUposValues(state.tree.rootNode).map((node) => ({
    from: node.startIndex,
    to: node.endIndex,
    severity: "warning",
    summary: t("editor.diag_unknown_upos_summary", { value: node.text }),
    message: t("editor.diag_unknown_upos", { value: node.text, tags: UPOS_TAGS.join(", ") }),
    source: "pattern (local)",
  }));
}

// Instant local diagnostics from the latest tree-sitter parse: ERROR and
// MISSING nodes, mapped onto UTF-16 document positions.
function missingToken(token) {
  if (token === "anonymous_dependency_node") return t("editor.diag_arrow_endpoint");
  if (token === ".") return t("editor.missing_period");
  if (token === "]") return t("editor.missing_bracket");
  return t("editor.diag_missing", { node: token });
}

// The parser may absorb the next declaration as a bare word or read
// the colon in := as a compact capture. Only repair a top-level sequence.
function missingPeriodAfter(node) {
  const group = node.parent;
  const colon = node.previousSibling;
  const assignment = node.text.startsWith(":=");
  let header;
  if (group?.type === "named_group" && (assignment ||
      (node.text.startsWith("=") && colon?.type === ":" && colon.endIndex === node.startIndex))) {
    header = group;
  } else if (assignment) {
    header = group?.type === "pattern_definition" ? node.previousNamedSibling?.lastNamedChild
      : node.previousNamedSibling;
    if (header?.type !== "bare_element") return null;
  } else return null;
  const sequence = header.parent;
  if (sequence?.type !== "pattern_sequence" || sequence.parent?.type !== "pattern_definition") return null;
  let term = header.previousNamedSibling;
  const row = header.startPosition.row;
  if (term?.startPosition.row === row && term.type === "bare_element" &&
      ["pattern", "fragment"].includes(term.text)) term = term.previousNamedSibling;
  while (term?.type === "comment") term = term.previousNamedSibling;
  return term && term.endPosition.row < row ? term.endIndex : null;
}

export function localSyntaxDiagnostics(state) {
  const tree = state.tree;
  if (!tree || !tree.rootNode.hasError) return [];
  const docLength = state.view.state.doc.length;
  const diagnostics = [];
  const cursor = tree.walk();
  const visit = () => {
    do {
      if (cursor.nodeType === "ERROR" || cursor.nodeIsMissing) {
        const node = cursor.currentNode;
        // Tree-sitter node indices are already UTF-16 (CodeMirror) positions.
        const period = node.isError ? missingPeriodAfter(node) : null;
        if (period !== null) {
          diagnostics.push({ from: period, to: period, severity: "error",
            message: missingToken("."), source: "pattern (local)" });
          continue;
        }
        const unclosed = cursor.nodeIsMissing ? null : unclosedBracket(node.text);
        const start = node.startIndex + (unclosed?.index ?? 0);
        const end = unclosed ? start + 1 : Math.max(start + 1, node.endIndex);
        diagnostics.push({
          from: Math.min(start, docLength),
          to: Math.min(end, docLength),
          severity: "error",
          message: unclosed ? t("editor.diag_unclosed", unclosed) : cursor.nodeIsMissing ? missingToken(node.type) : (({ key, args }) => t(key, args))(localSyntaxMessage(node.text, state.view.state.doc.sliceString(Math.max(0, start - 64), start).trimEnd().slice(-1))),
          source: "pattern (local)",
        });
        continue; // do not descend into error subtrees
      }
      if (cursor.currentNode.hasError && cursor.gotoFirstChild()) {
        visit();
        cursor.gotoParent();
      }
    } while (cursor.gotoNextSibling());
  };
  if (cursor.gotoFirstChild()) visit();
  return diagnostics;
}

// Map server diagnostics onto CodeMirror lint diagnostics. Pure: `positions`
// is derived from `source` when the caller has no cached index.
export function mapServerDiagnostics(source, diagnostics, positions = createPositionIndex(source)) {
  const docLength = source.length;
  return diagnostics.map((diagnostic) => {
    const range = rangeOnIndex(positions, diagnostic.location?.byte_range);
    const start = Math.min(range?.start ?? 0, docLength);
    const end = Math.min(Math.max(range?.end ?? start + 1, start + 1), docLength);
    return {
      from: start,
      to: end,
      // Anything unrecognised stays an error: a severity we do not understand
      // must not be quietly demoted to a warning.
      severity: diagnostic.severity === "warning" ? "warning" : "error",
      message: diagnosticMessage(diagnostic),
      source: `pattern:${diagnostic.code}`,
    };
  });
}

function serverDiagnosticMapping(state, source, diagnostics) {
  return mapServerDiagnostics(source, diagnostics, state.positions ?? createPositionIndex(source));
}

/** The `api/pattern/check` request for `source`, naming `corpus` when there is one. */
export function checkRequest(source, corpus, lint = false) {
  const request = corpus ? { source, corpus } : { source };
  if (lint) request.lint = true;
  return request;
}

function renderInspection(state) {
  const panel = state.inspection;
  const item = state.lastCheck?.inspections?.length
    ? inspectionAt(state.lastCheck, state.source(), state.view.state.selection.main.head) : null;
  if (state.shownInspection === item) return;
  state.shownInspection = item;
  panel.hidden = !item;
  panel.replaceChildren();
  if (!item) return;
  const title = document.createElement(panel.matches("details") ? "summary" : "strong");
  title.textContent = t("editor.inspect", { name: item.name });
  const list = document.createElement("dl");
  const row = (label, value) => {
    const term = document.createElement("dt");
    const description = document.createElement("dd");
    term.textContent = label;
    description.textContent = value;
    list.append(term, description);
  };
  row(t("editor.inspect_span"), widthText(item));
  for (const binding of item.bindings) row("$" + binding.name, bindingText(binding));
  if (item.attributes.length) row(t("editor.inspect_attrs"), item.attributes.join(", "));
  panel.append(title, list);
  if (item.bindings.some(b => b.kind === "node" || b.kind === "edge")) {
    const note = document.createElement("p");
    note.textContent = t("editor.inspect_assignments");
    panel.append(note);
  }
}

function invalidateCheck(state) {
  state.checkController?.abort();
  state.lastCheck = null;
  renderInspection(state);
}

async function checkSource(state, source, reason = "input") {
  state.checkController?.abort();
  const controller = new AbortController();
  state.checkController = controller;
  status(state, () => t("editor.status_checking"));
  try {
    const response = await fetch("api/pattern/check", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(checkRequest(source, state.corpus(), state.lint)),
      signal: controller.signal,
    });
    const result = await response.json();
    if (controller.signal.aborted || !shouldPublish(source, state.source())) return [];
    if (result.status === "valid") {
      state.tokenKeys = result.token_keys ?? null;
      state.keyEdits = result.capture_key_edits ?? [];
      state.keyEditSource = source;
      captureKeyPicker(state, state.keyEdits, source);
      if (state.refreshSummary) { state.refreshSummary = false; void runLiveSummary(state); }
      setValidity(state, ariaInvalidFor(result));
      // Warnings arrive here, on the success path, and go through the same
      // mapping as errors so they reach the lint gutter. The caret excerpt
      // stays cleared: it is for the one diagnostic that blocked a compile,
      // and a warning blocked nothing.
      const diagnostics = serverDiagnosticMapping(state, source, result.diagnostics ?? []);
      status(state, () => (source.trim() ? checkStatusLine(result, localValueWarnings(state)) : t("editor.status_empty")), true);
      state.diagnosticNode.replaceChildren();
      state.lastCheck = { source, diagnostics, inspections: result.inspections, headers: [...declarationHeaders(source)] };
      renderInspection(state);
      state.textarea.dispatchEvent(
        new CustomEvent("pattern:valid", {
          bubbles: true,
          detail: { source, reason, stats: result.stats ?? null, tokenKeys: result.token_keys ?? null },
        }),
      );
      return diagnostics;
    }
    if (result.status === "invalid") {
      state.keyEdits = [];
      state.keyEditSource = null;
      captureKeyPicker(state);
      setValidity(state, "true");
      const diagnostic = result.diagnostics?.[0];
      const excerpt = diagnosticExcerpt(source, diagnostic?.location);
      status(state, () => diagnostic?.location
        ? t("editor.status_at", { message: diagnosticMessage(diagnostic), line: diagnostic.location.line, column: excerpt ? [...excerpt.text.slice(0, excerpt.caretStart)].length + 1 : diagnostic.location.column })
        : diagnosticMessage(diagnostic), true, true);
      state.diagnosticNode.replaceChildren();
      if (excerpt) {
        const code = document.createElement("code"); code.textContent = excerpt.text;
        const caret = document.createElement("span"); caret.className = "pattern-diagnostic-caret";
        caret.textContent = `${" ".repeat(excerpt.caretStart)}${"^".repeat(excerpt.caretWidth)}`;
        state.diagnosticNode.append(code, caret);
        state.diagnosticRange = excerpt.range;
        if (shouldSelectDiagnostic(reason) && shouldPublish(source, state.source())) {
          state.view.dispatch({
            selection: { anchor: excerpt.range.start, head: excerpt.range.end },
            scrollIntoView: true,
          });
          state.view.focus();
        }
      }
      const fix = diagnosticReplacement(source, diagnostic, state.positions ?? createPositionIndex(source));
      if (fix) {
        const apply = document.createElement("button");
        apply.type = "button";
        apply.className = "btn btn-secondary btn-compact";
        apply.dataset.applyDiagnosticFix = "";
        apply.textContent = t("editor.apply_fix");
        apply.addEventListener("click", () => {
          if (!shouldPublish(source, state.source()) ||
              state.view.state.doc.sliceString(fix.from, fix.to) !== fix.expected) return;
          const { from, to, insert } = fix;
          state.view.dispatch({ changes: { from, to, insert }, userEvent: "input.fix" });
          state.view.focus();
        });
        state.diagnosticNode.append(apply);
      }
      const diagnostics = serverDiagnosticMapping(state, source, result.diagnostics ?? []);
      state.lastCheck = { source, diagnostics };
      renderInspection(state);
      announceInvalid(state, state.diagnosticRange?.start ?? diagnostics[0]?.from ?? 0);
      return diagnostics;
    }
    status(state, () => t("editor.status_unavailable"), true);
    return [];
  } catch (error) {
    if (error.name !== "AbortError" && shouldPublish(source, state.source())) {
      status(state, () => t("editor.status_unavailable"), true);
    }
    return [];
  }
}

// Locally invalid input reaches the server only when it may have a punctuation fix.
function patternLintSource(state) {
  return async (view) => {
    const source = view.state.doc.toString();
    const local = localSyntaxDiagnostics(state);
    if (local.length > 0) {
      if (local.some(({ from, to }) => /[\u3000\uFF01-\uFF5E]/u.test(source.slice(from, to)))) {
        if (state.lastCheck?.source === source) return state.lastCheck.diagnostics;
        const diagnostics = await checkSource(state, source, "input");
        if (diagnostics.length || !shouldPublish(source, state.source())) return diagnostics;
      }
      setValidity(state, "true");
      const first = local[0];
      const line = view.state.doc.lineAt(first.from);
      status(state, () => t("editor.status_local_syntax", { line: line.number, column: [...line.text.slice(0, first.from - line.from)].length + 1, message: first.message }), true, true);
      announceInvalid(state, first.from);
      return local;
    }
    const warnings = localValueWarnings(state);
    if (state.lastCheck?.source === source) return [...state.lastCheck.diagnostics, ...warnings];
    return [...(await checkSource(state, source, "input")), ...warnings];
  };
}

function patternCompletionSource(state) {
  return (context) => {
    const source = context.state.doc.toString();
    const completionContext = patternCompletionContext(source, context.pos);
    if (completionContext.kind === "none") return null;
    if (!context.explicit && completionContext.word.length === 0 &&
        !["reference", "capture", "bundle", "group", "relation", "relation-set", "endpoint", "where", "next-word-arg"].includes(completionContext.kind)) {
      return null;
    }
    const options = patternCompletionOptions(completionContext, {
      definitions: patternDefinitions(completionContext.kind === "bundle" ? source.slice(0, context.pos) : source),
      ...(["capture", "same-as-arg", "endpoint", "where", "next-word-arg"].includes(completionContext.kind)
        ? captureChoices(source, context.pos, completionContext, state.lastCheck) : { captures: [] }),
      symbols: completionContext.kind === "group"
        ? outlineEntries(navigationIndexFor(state))
        : [],
      tokenKeys: state.tokenKeys ?? document.querySelector("[data-token-keys]")?.dataset.tokenKeys.split(" "),
    }).map((option) =>
      option.template ? state.cm.snippetCompletion(option.template, option) : option,
    );
    if (options.length === 0) return null;
    return { from: completionContext.from, options };
  };
}

// Hover tooltips with field documentation, fed by patternHoverInfo.
function patternHoverTooltip(cm, state) {
  return cm.hoverTooltip((view, pos) => {
    const source = view.state.doc.toString();
    const info = patternHoverInfo(source, pos);
    if (!info) return null;
    if (info.title.startsWith("$")) {
      const name = info.title.slice(1);
      const binding = inspectionAt(state.lastCheck, source, pos)?.bindings.find(b => b.name === name);
      if (binding) info.detail = bindingText(binding);
    }
    return {
      pos: info.from,
      end: info.to,
      above: true,
      create: () => {
        const dom = document.createElement("div");
        dom.className = "cm-pattern-hover";
        const title = document.createElement("strong");
        title.textContent = info.title;
        const detail = document.createElement("div");
        detail.textContent = info.detail;
        dom.append(title, detail);
        return { dom };
      },
    };
  });
}

// Signature help as a tooltip pinned to the call's open paren while the
// cursor is inside its argument list. The StateField keeps the same tooltip
// object across cursor moves that change nothing, so the DOM does not flicker;
// a new active argument swaps the object and re-renders.
function signatureTooltipFor(editorState) {
  const context = patternSignatureContext(
    editorState.doc.toString(),
    editorState.selection.main.head,
  );
  if (!context) return null;
  const { signature, argIndex } = context;
  const tooltip = {
    pos: context.parenPos,
    above: true,
    create: () => {
      const dom = document.createElement("div");
      dom.className = "cm-pattern-signature";
      const label = document.createElement("div");
      label.className = "cm-pattern-signature-label";
      label.append(`${signature.name}(`);
      signature.params.forEach((param, index) => {
        if (index > 0) label.append(", ");
        const part = document.createElement(index === argIndex ? "strong" : "span");
        part.textContent = param.label;
        label.append(part);
      });
      label.append(")");
      const active = signature.params[argIndex];
      const doc = document.createElement("div");
      doc.className = "cm-pattern-signature-doc";
      doc.textContent = `${help(signature.doc, currentLocale())} ${help(active.doc, currentLocale())}`;
      dom.append(label, doc);
      return { dom };
    },
  };
  tooltip.lxKey = `${context.name}:${context.parenPos}:${argIndex}`;
  return tooltip;
}

function patternSignatureHelp(cm) {
  const field = cm.StateField.define({
    create: (editorState) => signatureTooltipFor(editorState),
    update: (value, transaction) => {
      if (!transaction.docChanged && !transaction.selection) return value;
      const next = signatureTooltipFor(transaction.state);
      if (value && next && value.lxKey === next.lxKey) return value;
      return next;
    },
    provide: (field) => cm.showTooltip.from(field),
  });
  return field;
}

function patternTheme(cm) {
  return cm.EditorView.theme({
    "&": {
      backgroundColor: "transparent",
      color: "var(--pattern-mirror-text)",
      border: "1px solid var(--pattern-mirror-border)",
      borderRadius: "3px",
    },
    ".cm-scroller": {
      font: "0.9333rem/1.45 var(--pattern-font-mono)",
      overflow: "auto",
      maxHeight: "32rem",
    },
    ".cm-content": {
      caretColor: "var(--pattern-caret)",
      padding: "0.65rem 0",
    },
    "&.cm-focused": {
      outline: "2px solid var(--pattern-focus, #4b6cb7)",
      outlineOffset: "1px",
    },
    ".cm-selectionBackground, &.cm-focused .cm-selectionBackground": {
      backgroundColor: "var(--pattern-selection)",
    },
    ".cm-selectionMatch": {
      backgroundColor: "var(--pattern-selection)",
    },
    ".cm-matchingBracket": {
      backgroundColor: "var(--pattern-selection)",
      outline: "none",
    },
    ".cm-gutters": {
      backgroundColor: "transparent",
      color: "var(--pattern-status-text)",
      border: "none",
    },
  });
}

function rewriteHint(mode) {
  if (mode === "simplify") return t("editor.simplify_hint");
  if (mode === "normalize") return t("editor.normalize_hint");
  return t("editor.format_hint");
}

export function rewriteParts(source, proposed) {
  const tokenize = text => text.match(/[\p{L}\p{N}\p{M}_]+|[^\S\n]+|./gsu) ?? [];
  const a = tokenize(source), b = tokenize(proposed);
  const sides = [[], []];
  function add(parts, text, changed) {
    if (!text) return;
    if (parts.at(-1)?.changed === changed) parts.at(-1).text += text;
    else parts.push({ text, changed });
  }
  let i = 0, j = 0;
  while (i < a.length && j < b.length) {
    if (a[i] === b[j]) {
      add(sides[0], a[i++], false);
      add(sides[1], b[j++], false);
      continue;
    }
    // Bound the search for the next shared token even on large pasted catalogs.
    let left = 1, right = 1;
    if (a[i + 1] !== b[j + 1]) {
      for (let skip = 1; skip <= 32; skip++) {
        if (a[i + skip] === b[j]) { left = skip; right = 0; break; }
        if (b[j + skip] === a[i]) { left = 0; right = skip; break; }
        if (a[i + skip] === b[j + skip]) break;
      }
    }
    add(sides[0], a.slice(i, i + left).join(""), true);
    add(sides[1], b.slice(j, j + right).join(""), true);
    i += left;
    j += right;
  }
  add(sides[0], a.slice(i).join(""), true);
  add(sides[1], b.slice(j).join(""), true);
  return sides;
}

function previewRewrite(mode, source, proposed) {
  const dialog = document.createElement("dialog");
  dialog.className = "pattern-preview";
  const title = document.createElement("h2");
  title.textContent = t(`editor.${mode}`);
  dialog.setAttribute("aria-label", title.textContent);
  const description = document.createElement("p");
  description.textContent = rewriteHint(mode);
  dialog.append(title, description);
  for (const [side, parts] of rewriteParts(source, proposed).entries()) {
    const heading = document.createElement("strong");
    heading.textContent = t(side ? "editor.after" : "editor.before");
    const code = document.createElement("pre");
    code.tabIndex = 0;
    code.className = side ? "rewrite-after" : "rewrite-before";
    for (const { text, changed } of parts) {
      if (!changed) { code.append(text); continue; }
      const mark = document.createElement("mark");
      mark.textContent = text;
      code.append(mark);
    }
    dialog.append(heading, code);
  }
  const cancel = document.createElement("button");
  const apply = document.createElement("button");
  cancel.type = apply.type = "button";
  cancel.textContent = t("editor.cancel");
  apply.textContent = t("editor.apply");
  apply.dataset.apply = "";
  cancel.autofocus = true;
  cancel.onclick = () => dialog.close();
  apply.onclick = () => dialog.close("apply");
  dialog.append(cancel, apply);
  document.body.append(dialog);
  return new Promise((resolve) => {
    dialog.onclose = () => {
      dialog.remove();
      resolve(dialog.returnValue === "apply");
    };
    dialog.showModal();
    for (const code of dialog.querySelectorAll("pre")) {
      code.querySelector("mark")?.scrollIntoView({ block: "nearest" });
    }
  });
}

export async function formatCurrent(textarea, mode = "format") {
  const state = states.get(textarea);
  if (!state) return { status: "unavailable" };
  const source = state.source();
  if (state.formatKey?.source === source && state.formatKey.mode === mode) return state.formatPromise;
  const request = { source, mode };
  state.formatKey = request;
  state.formatPromise = fetch("api/pattern/format", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(request),
  })
    .then((response) => response.json())
    .catch(() => ({ status: "server_error" }))
    .then(async (result) => {
      if (state.formatKey !== request || !shouldPublish(source, state.source())) return result;
      if (result.status !== "formatted") {
        if (result.status !== "invalid") status(state, () => t("editor.format_failed"), true);
        return result;
      }
      if (mode !== "format") {
        if (result.source === source) {
          if (state.lastCheck?.source === source) status(state, () => t("editor.unchanged"), true);
          return result;
        }
        const apply = await previewRewrite(mode, source, result.source);
        if (!apply || state.formatKey !== request || state.source() !== source) return result;
      }
      if (result.source !== source) {
        const selection = state.view.state.selection.main;
        const anchor = mapSelection(source, result.source, selection.anchor);
        const head = mapSelection(source, result.source, selection.head);
        state.view.dispatch({
          changes: { from: 0, to: state.view.state.doc.length, insert: result.source },
          userEvent: "format",
          selection: { anchor, head },
        });
        textarea.dispatchEvent(new CustomEvent("pattern:formatted", { bubbles: true }));
        void checkSource(state, result.source);
      }
      return result;
    })
    .finally(() => {
      if (state.formatKey === request) {
        state.formatKey = undefined;
        state.formatPromise = undefined;
      }
    });
  return state.formatPromise;
}

function editorTools(state) {
  const { textarea } = state;
  const tools = document.createElement("div");
  tools.className = "pattern-editor-tools";
  const existing = textarea.id === "source" && document.getElementById("format-source");
  const buttons = [];
  if (existing) tools.append(existing);
  const labels = { format: "editor.format", simplify: "editor.simplify", normalize: "editor.normalize" };
  for (const [mode, key] of Object.entries(labels)) {
    if (mode === "format" && existing) continue;
    const button = document.createElement("button");
    button.type = "button";
    button.dataset.mode = mode;
    button.addEventListener("click", () => formatCurrent(textarea, mode));
    buttons.push([button, key]);
    tools.append(button);
  }
  if (textarea.id !== "corpus-pattern") {
    const jump = document.createElement("select");
    jump.dataset.definitionJump = "";
    const prompt = new Option();
    jump.append(prompt);
    jump.hidden = true;
    const translateJump = () => {
      prompt.text = t("editor.outline");
      jump.setAttribute("aria-label", prompt.text);
    };
    translateJump();
    onLocaleChange(translateJump);
    let entries = [];
    let indexedSource;
    textarea.addEventListener("input", () => { jump.disabled = true; });
    textarea.addEventListener("pattern:valid", (event) => {
      jump.disabled = false;
      if (indexedSource === event.detail.source) return;
      indexedSource = event.detail.source;
      entries = event.detail.stats?.definitions > 1 ? outlineEntries(navigationIndexFor(state)) : [];
      jump.hidden = entries.length < 2;
      jump.replaceChildren(prompt, ...entries.map(({ name, kind }) => new Option(`${name} · ${kind}`)));
    });
    jump.addEventListener("change", () => {
      const entry = entries[jump.selectedIndex - 1];
      jump.selectedIndex = 0;
      if (entry) selectSource(textarea, entry.from, entry.to);
    });
    tools.append(jump);
  }
  const hint = document.createElement("span");
  hint.className = "pattern-tool-hint";
  hint.hidden = true;
  for (const button of tools.querySelectorAll("button")) {
    const show = () => {
      hint.textContent = button.title;
      hint.hidden = false;
    };
    button.addEventListener("focus", show);
    button.addEventListener("blur", () => { hint.hidden = true; });
  }
  const label = document.createElement("label");
  const lint = document.createElement("input");
  lint.type = "checkbox";
  lint.addEventListener("change", () => {
    state.lint = lint.checked;
    state.checkController?.abort();
    recheck(textarea);
  });
  const caption = document.createElement("span");
  label.append(lint, caption);
  tools.append(label, hint);
  const translate = () => {
    for (const [button, key] of buttons) button.textContent = t(key);
    for (const button of tools.querySelectorAll("button")) {
      const description = rewriteHint(button.dataset.mode);
      if (button === document.activeElement) hint.textContent = description;
      button.title = description;
      button.setAttribute("aria-description", description);
    }
    caption.textContent = t("editor.lint");
  };
  translate();
  onLocaleChange(translate);
  const outline = textarea.form?.querySelector(".editor-surface [data-editor-outline-open]");
  if (outline) tools.insertBefore(outline, hint);
  state.status.before(tools);
  return tools;
}

async function enhance(textarea, grammar, cm, options = {}) {
  if (states.has(textarea)) return;
  const wrapper = document.createElement("div");
  wrapper.className = "pattern-editor";
  textarea.before(wrapper);
  wrapper.append(textarea);
  // The textarea stays in the form (htmx serializes it) but the CodeMirror
  // view is the editing surface; keep the two in sync below. `required` must
  // go: a hidden required control blocks form submission without a way to
  // focus it, and the submit gate validates emptiness instead.
  textarea.classList.add("pattern-editor-source");
  textarea.removeAttribute("required");
  textarea.setAttribute("tabindex", "-1");
  textarea.setAttribute("aria-hidden", "true");
  const statusAnchor = textarea.closest(".corpus-pattern-editor") ?? wrapper;
  const statusNode = document.createElement("p");
  statusNode.className = "pattern-editor-status";
  statusNode.id = `${textarea.id || "pattern"}-status`;
  statusAnchor.after(statusNode);
  const diagnosticNode = document.createElement("pre");
  diagnosticNode.className = "pattern-diagnostic-excerpt";
  diagnosticNode.id = `${textarea.id || "pattern"}-diagnostic`;
  const inspectTab = textarea.form?.querySelector("#tools-inspect");
  const inspection = document.createElement(inspectTab ? "div" : "details");
  inspection.className = "pattern-inspection";
  inspection.hidden = true;
  statusNode.after(diagnosticNode);
  if (inspectTab) inspectTab.append(inspection);
  else diagnosticNode.after(inspection);
  const parser = new grammar.Parser();
  parser.setLanguage(grammar.language);
  const state = {
    textarea,
    wrapper,
    status: statusNode,
    inspection,
    diagnosticNode,
    parser,
    query: grammar.query,
    navigationQuery: grammar.navigationQuery,
    cm,
    tree: null,
    positions: null,
    lastCheck: null,
    relint: false,
    tokenKeys: null,
    source: () => state.view.state.doc.toString(),
    corpus: options.corpus ?? (() => (textarea.dataset.patternCorpus ? document.querySelector(textarea.dataset.patternCorpus)?.value || null : null)),
  };
  if (textarea.id !== "corpus-pattern") onLocaleChange(() => {
    renderStatus(state);
    state.shownInspection = null;
    renderInspection(state);
    if (state.lint || state.tree?.rootNode.hasError || textarea.getAttribute("aria-invalid") === "true") recheck(textarea);
  });
  if (textarea.id === "corpus-pattern") {
    const picker = document.createElement("details");
    picker.className = "pattern-key-picker";
    picker.dataset.captureKeyPicker = "";
    diagnosticNode.after(picker);
    state.keyPicker = picker;
    const summaryPanel = document.createElement("section");
    summaryPanel.className = "pattern-live-summary"; summaryPanel.dataset.liveSummary = "";
    const results = document.getElementById("results");
    if (results) results.before(summaryPanel); else picker.after(summaryPanel);
    state.summaryPanel = summaryPanel;
    captureKeyPicker(state);
    onLocaleChange(() => {
      invalidateCheck(state);
      state.relint = true;
      state.view?.dispatch({});
      renderStatus(state);
      captureKeyPicker(state, state.keyEditSource === state.source() ? state.keyEdits ?? [] : [], state.keyEditSource);
      markDraftResults(state);
      renderLiveSummary(state);
    });
    const rerunSummaryOnChange = () => {
      const previous = state.summaryController ? state.summaryActiveRequest : state.summaryResult?.request;
      const changed = previous && summaryContext(previous) !== summaryContext(summaryRequest(state));
      if (changed) { state.summaryController?.abort(); state.summaryController = null; }
      renderLiveSummary(state);
      if (changed) {
        clearTimeout(state.summaryTimer);
        state.summaryTimer = setTimeout(() => { void runLiveSummary(state); }, 400);
      }
    };
    const form = textarea.closest("form");
    form?.addEventListener("scope:updated", () => {
      markDraftResults(state);
      rerunSummaryOnChange();
    });
    form?.querySelector("[data-run-options]")?.addEventListener("change", () => markDraftResults(state));
    form?.querySelector("select[name=overlaps]")?.addEventListener("change", rerunSummaryOnChange);
  }
  states.set(textarea, state);
  state.refreshDiagram = patternDiagram(state, textarea);
  patternCompare(state, textarea);
  textarea.addEventListener("sample:source", (event) => {
    state.sampleSource = event.detail?.ranges ?? [];
    if (!state.view) return;
    const [first] = state.sampleSource;
    state.view.dispatch({});
    if (!first) return;
    // Scroll the editor's own scroller, never the window: the selection was
    // made in the results, and the page must stay where the reader is.
    const scroller = state.view.scrollDOM;
    const line = state.view.lineBlockAt(Math.min(first[0], state.view.state.doc.length));
    if (line.top < scroller.scrollTop || line.bottom > scroller.scrollTop + scroller.clientHeight) {
      scroller.scrollTop = Math.max(0, line.top - scroller.clientHeight / 2);
    }
  });

  const view = new cm.EditorView({
    parent: wrapper,
    doc: textarea.value,
    extensions: [
      cm.EditorView.contentAttributes.of({ tabindex: "0" }),
      cm.history(),
      cm.closeBrackets(),
      cm.bracketMatching(),
      cm.highlightSelectionMatches(),
      cm.autocompletion({ override: [patternCompletionSource(state)] }),
      cm.linter(patternLintSource(state), {
        delay: CHECK_DELAY_MS,
        needsRefresh: () => {
          const due = state.relint;
          state.relint = false;
          return due;
        },
      }),
      cm.lineNumbers(),
      cm.lintGutter(),
      patternHoverTooltip(cm, state),
      sampleSourceMarks(state, cm),
      cm.EditorView.updateListener.of((update) => {
        if (!update.selectionSet && !update.docChanged) return;
        state.refreshDiagram();
        if (!update.docChanged) renderInspection(state);
        textarea.dispatchEvent(new CustomEvent("pattern:cursor", {
          bubbles: true,
          detail: { offset: update.docChanged ? null : update.state.selection.main.head },
        }));
      }),
      patternSignatureHelp(cm),
      patternTreeSitter(state, cm),
      patternTheme(cm),
      cm.EditorView.lineWrapping,
      cm.placeholder(textarea.getAttribute("placeholder") ?? ""),
      cm.keymap.of([
        { key: "Shift-F8", run: cm.previousDiagnostic, preventDefault: true },
        ...(options.formatOnBlur === false ? [{ key: "Mod-Enter", run: () => true }] : []),
        { key: "Shift-Alt-f", run: () => { void formatCurrent(textarea); return true; } },
        // `run` returns true on every path, including the failures: a
        // "nowhere to go" message is a handled key, not a fall-through.
        { key: "F12", run: () => runNavigation(state, "definition"), preventDefault: true },
        { key: "F4", run: () => runNavigation(state, "next"), preventDefault: true },
        { key: "Shift-F4", run: () => runNavigation(state, "previous"), preventDefault: true },
        ...cm.closeBracketsKeymap,
        ...cm.defaultKeymap,
        ...cm.historyKeymap,
        ...cm.completionKeymap,
        ...cm.lintKeymap,
        ...cm.searchKeymap,
      ]),
      cm.EditorView.updateListener.of((update) => {
        if (!update.docChanged) return;
        setValidity(state, null);
        if (state.tree) status(state, () => t("editor.status_checking"));
        if (!state.applyingTextareaInput) {
          textarea.value = update.state.doc.toString();
          textarea.dispatchEvent(new Event("input", { bubbles: true }));
        }
        state.keyEdits = [];
        state.keyEditSource = null;
        state.summaryController?.abort();
        state.summaryController = null;
        state.summaryFailure = false;
        captureKeyPicker(state);
        renderLiveSummary(state);
        markDraftResults(state);
        invalidateCheck(state);
        state.diagnosticRange = null;
        diagnosticNode.replaceChildren();
      }),
    ],
  });
  state.view = view;
  if (textarea.id === "corpus-pattern") bindOutline(state);
  textarea.setAttribute("aria-describedby", `${statusNode.id} ${diagnosticNode.id}`);
  const label = textarea.labels?.[0];
  if (label) {
    label.id ||= `${textarea.id}-label`;
    view.contentDOM.setAttribute("aria-labelledby", label.id);
    label.addEventListener("click", () => view.focus());
  }

  view.contentDOM.setAttribute("aria-describedby", [options.describedBy, statusNode.id, diagnosticNode.id].filter(Boolean).join(" "));
  const sync = () => {
    const value = textarea.value;
    if (value !== view.state.doc.toString()) {
      state.applyingTextareaInput = true;
      try {
        view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: value } });
      } finally {
        state.applyingTextareaInput = false;
      }
    }
  };
  textarea.addEventListener("input", sync);
  textarea.addEventListener("pattern:sync", sync);
  const tools = editorTools(state);
  view.contentDOM.addEventListener("blur", (event) => {
    if (tools.contains(event.relatedTarget)) return;
    if (options.formatOnBlur !== false && !textarea.form?.querySelector("[data-live-search]")) {
      void formatCurrent(textarea);
    }
    if (state.tree?.rootNode.hasError) { cm.forceLinting(view); return; }
    void checkSource(state, state.source(), "blur").then(() => cm.forceLinting(view));
  });
}

/** Tells the page the pattern does not compile; `from` is the UTF-16 offset of the first error. */
function announceInvalid(state, from) {
  state.textarea.dispatchEvent(new CustomEvent("pattern:invalid", { bubbles: true, detail: { from } }));
}

/** Replaces the selection in `textarea`'s editor, or in the textarea itself when it has none, with `text`, and focuses it. */
export function insertAtCursor(textarea, text) {
  const state = states.get(textarea);
  if (!state?.view) {
    textarea.setRangeText(text, textarea.selectionStart, textarea.selectionEnd, "end");
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
    textarea.focus();
    return;
  }
  state.view.dispatch(state.view.state.replaceSelection(text));
  state.view.focus();
}

/** Rechecks `textarea`'s source, as when the corpus it is checked against changes. */
export function recheck(textarea) {
  const state = states.get(textarea);
  if (!state?.view) return;
  invalidateCheck(state);
  state.relint = true;
  state.view.dispatch({});
}

/** Selects `from`–`to` (UTF-16 offsets) in `textarea`'s editor, or in the textarea itself when it has none, and focuses it. */
export function selectSource(textarea, from, to = from) {
  textarea.setSelectionRange?.(from, to);
  const state = states.get(textarea);
  if (!state?.view) {
    textarea.focus();
    return;
  }
  const length = state.view.state.doc.length;
  state.view.dispatch({ selection: { anchor: Math.min(from, length), head: Math.min(to, length) }, scrollIntoView: true });
  state.view.focus();
}

/**
 * Enhances one textarea that does not carry `data-pattern-editor`, for a page
 * that loads this module on demand: no draft persistence, and `options`
 * (`corpus`, a function returning the corpus key to check against;
 * `formatOnBlur: false`, which leaves Mod-Enter to the page and formats on
 * Shift-Alt-F instead; `describedBy`, ids that describe the editing surface).
 * Resolves true once the editor is mounted, false when it cannot load and the
 * textarea stays the editing surface.
 */
export async function mountPatternEditor(textarea, options = {}) {
  if (states.has(textarea)) return true;
  try {
    const [grammar, cm] = await Promise.all([loadGrammar(), loadCodeMirror()]);
    await enhance(textarea, grammar, cm, options);
    return true;
  } catch (error) {
    textarea.dataset.lxEnhancement = "unavailable";
    textarea.dataset.lxEnhancementError = String(error);
    return false;
  }
}

async function initializeEditors() {
  const editors = [...document.querySelectorAll("textarea[data-pattern-editor]")];
  if (!editors.length) return;
  // Draft restore must run before the editor reads its initial document, and
  // persistence must survive even if enhancement fails entirely.
  for (const editor of editors) attachDraftPersistence(editor);
  try {
    const [grammar, cm] = await Promise.all([loadGrammar(), loadCodeMirror()]);
    await Promise.all(editors.map((editor) => enhance(editor, grammar, cm)));
  } catch (error) {
    for (const editor of editors) {
      if (editor.dataset.lxEnhancement !== "unavailable") reportPlainEdits(editor);
      editor.dataset.lxEnhancement = "unavailable";
      editor.dataset.lxEnhancementError = String(error);
    }
  }
}

function reportPlainEdits(textarea) {
  let pause;
  textarea.addEventListener("input", () => {
    clearTimeout(pause);
    pause = setTimeout(async () => {
      if (textarea.form?.querySelector("[data-live-search]")) {
        const source = textarea.value;
        try {
          const response = await fetch("api/pattern/check", {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify(checkRequest(source, textarea.form.elements.corpus.value)),
          });
          if ((await response.json()).status !== "valid" || source !== textarea.value) return;
        } catch {
          return;
        }
      }
      textarea.dispatchEvent(
        new CustomEvent("pattern:valid", {
          bubbles: true,
          detail: { source: textarea.value, stats: null },
        }),
      );
    }, CHECK_DELAY_MS);
  });
}

if (typeof document !== "undefined") {
  for (const editor of document.querySelectorAll("textarea[data-pattern-editor]")) attachDraftPersistence(editor);
  document.addEventListener("DOMContentLoaded", initializeEditors);
  document.addEventListener("htmx:load", initializeEditors);
  document.addEventListener("htmx:beforeRequest", (event) => {
    const textarea = document.getElementById("corpus-pattern");
    if (!textarea || event.detail?.elt !== textarea.form) return;
    const state = states.get(textarea);
    corpusRun.submitted = { source: state?.source() ?? textarea.value, settings: runSettings(textarea.form) };
    if (state) markDraftResults(state);
  });
  document.addEventListener("htmx:oobAfterSwap", (event) => {
    const target = event.detail?.target?.id;
    if (target === "results") corpusRun.completed = corpusRun.submitted;
    const slot = event.detail?.target?.querySelector?.("[data-empty-run-cause]");
    const state = states.get(document.getElementById("corpus-pattern"));
    if (state && (target === "results" || target === "results-stale")) {
      markDraftResults(state);
    }
    const warning = slot && state?.view ? localValueWarnings(state)[0] : null;
    if (!warning) return;
    const show = Object.assign(document.createElement("button"), { type: "button", className: "btn btn-secondary", textContent: t("results.empty_show_warning") });
    show.addEventListener("click", () => {
      document.dispatchEvent(new CustomEvent("lingrep-web:query-restored"));
      state.view.dispatch({ selection: { anchor: warning.from, head: warning.to }, scrollIntoView: true });
      state.view.focus();
    });
    slot.replaceChildren(Object.assign(document.createElement("p"), { textContent: warning.summary }), show);
    slot.hidden = false;
  });
  document.addEventListener("htmx:confirm", async (event) => {
    const action = event.target.closest?.("[data-pattern-submit]");
    if (!action || action.hasAttribute("data-live-submitting") || releasing.has(action)) return;
    const textarea = document.getElementById(action.dataset.patternSubmit);
    if (!textarea) return;
    event.preventDefault();
    const state = states.get(textarea);
    if (state?.submitNotice) submitNotice(state, null);
    if (state && !state.source().trim()) {
      status(state, () => t("editor.status_empty"), true);
      return;
    }
    const local = state?.view ? localSyntaxDiagnostics(state) : [];
    if (local.length > 0) {
      state.view.dispatch({ selection: { anchor: local[0].from, head: local[0].to }, scrollIntoView: true });
      state.view.focus();
      submitNotice(state, "editor.status_fix_first");
      return;
    }
    const deadline = new Promise((resolve) => setTimeout(resolve, SUBMIT_WAIT_MS));
    const submitted = textarea.value;
    const result = await Promise.race([formatCurrent(textarea), deadline]);
    const posting = textarea.value;
    if (posting !== submitted && posting !== result?.source) {
      if (state) submitNotice(state, "editor.status_changed");
      return;
    }
    const checked = state ? await Promise.race([checkSource(state, posting, "submit"), deadline]) : null;
    if (checked?.some((diagnostic) => diagnostic.severity === "error")) {
      submitNotice(state, "editor.status_fix_first");
      return;
    }
    if (textarea.value !== posting) {
      if (state) submitNotice(state, "editor.status_changed");
      return;
    }
    releasing.add(action);
    try {
      // Query history observes htmx:beforeRequest as proof that this async
      // gate released a real request. Preserve that boundary when changing it.
      event.detail.issueRequest(true);
    } finally {
      queueMicrotask(() => releasing.delete(action));
    }
  });
}
