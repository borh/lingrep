import { preferences } from "../preferences.js";
import { t, onLocaleChange, currentLocale } from "../i18n.js";
import {
  PATTERN_ATTRIBUTES, setValueNames, patternDefinitions, definitionAtOffset,
  inspectionAt, captureChoices, patternCompletionContext, patternCompletionOptions,
  patternHoverInfo, patternSignatureContext, symbolKey, help,
  declarationHeaders, widthText, bindingText,
} from "./language.js";
export {
  PATTERN_ATTRIBUTES, patternAttributes, setValueNames, attributeValueNames,
  PATTERN_BY_VALUES, PATTERN_KEY_COMPONENTS, PATTERN_METADATA_KEYS, PATTERN_TOP_LEVEL,
  PATTERN_KEYWORD_DOCS, PATTERN_ATTRIBUTE_EXAMPLES, PATTERN_BY_VALUE_DOCS, PATTERN_SIGNATURES,
  patternDefinitions, definitionAtOffset, patternPreview, patternCaptures,
  inspectionAt, captureChoices, patternCompletionContext, patternCompletionOptions,
  patternHoverInfo, patternSignatureContext,
} from "./language.js";

import type { CheckedSource, Inspection } from "./language.js";
import type { Capture, CodeMirror, CompletionContext, EditorState, Lint, SyntaxNode, Tree, TreeSitter, Update, View } from "./vendor.js";

type Grammar = Awaited<ReturnType<typeof initializeGrammar>>;
type Options = {corpus?: () => string | null; formatOnBlur?: boolean; describedBy?: string};
type ByteRange = {start: number; end: number};
type EditorLocation = {line: number; column: number; byte_range: ByteRange | null};
type Diagnostic = {
  code: string;
  severity: string;
  message_key?: string;
  args?: Record<string, unknown>;
  message: string;
  location?: EditorLocation | null;
  replacement?: string;
};
type Stats = {definitions: number; references: number; depth: number; nfa_states: number};
type KeyEdit = {
  definition: string; published_name: string; field: number; capture: string;
  attribute: string; attributes: string[]; byte_range: ByteRange;
};
type CheckResult =
  | {status: "valid"; diagnostics: Diagnostic[]; stats: Stats; token_keys?: string[];
     inspections: Inspection[]; capture_key_edits: KeyEdit[]}
  | {status: "invalid"; diagnostics: Diagnostic[]}
  | {status: "bad_request"};
type FormatResult =
  | {status: "formatted"; source: string; changed: boolean}
  | {status: "invalid" | "bad_request" | "server_error" | "unavailable"; source?: never};
type Run = {source: string; settings: string};
type SummaryRequest = NonNullable<ReturnType<typeof summaryRequest>>;
type Group = {fields?: {value: unknown; kind: string; values?: unknown[]}[]};
type SummaryRecord =
  | {type: "summary"; data: {pattern: string; count: number; group: Group}}
  | {type: "complete"; data: {counters: {records_unkeyed: number}}};
type Positions = ReturnType<typeof createPositionIndex>;
type Span = {from: number; to: number; quoted?: boolean};
type Navigation = ReturnType<typeof patternNavigationIndex>;
type NavigationAction = "definition" | "previous" | "next";
type StatusMessage = string | (() => string | null);
interface Editor {
  textarea: HTMLTextAreaElement;
  wrapper: HTMLElement;
  status: HTMLElement;
  inspection: HTMLElement;
  diagnosticNode: HTMLElement;
  parser: InstanceType<TreeSitter["Parser"]>;
  query: Grammar["query"];
  navigationQuery: Grammar["navigationQuery"];
  cm: CodeMirror;
  tree: Tree | null;
  positions: Positions | null;
  view: View;
  source(): string;
  corpus(): string | null;
  lastCheck: (CheckedSource & {diagnostics: Lint[]}) | null;
  shownInspection?: Inspection | null;
  diagnosticRange?: {start: number; end: number} | null;
  tokenKeys: string[] | null;
  checkController?: AbortController | null;
  lint?: boolean;
  relint: boolean;
  applyingTextareaInput?: boolean;
  sampleSource?: [number, number][];
  submitNotice?: string | null;
  submitNoticeSource?: string;
  statusMessage?: StatusMessage;
  keyPicker?: HTMLDetailsElement;
  keyEdits: KeyEdit[];
  keyEditSource?: string | null;
  summaryPanel?: HTMLElement;
  summaryController?: AbortController | null;
  summaryActiveRequest?: SummaryRequest;
  summaryFailure?: string | false;
  summaryTimer?: number;
  summaryResult?: {request: SummaryRequest; records: SummaryRecord[]; pattern: string};
  refreshSummary?: boolean;
  formatKey?: {source: string; mode: string};
  formatPromise?: Promise<FormatResult>;
}

const MAX_HIGHLIGHT_BYTES = 65_536;
const SUBMIT_WAIT_MS = 3000;
const CHECK_DELAY_MS = 400;
const encoder = new TextEncoder();
const states = new WeakMap<HTMLTextAreaElement, Editor>();
// A permalink can finish its search while the editor grammar is still loading.
const corpusRun: {submitted?: Run; completed?: Run} = {};
const releasing = new WeakSet<HTMLElement>();
const assetUrl = (path: string) => new URL(path, import.meta.url).href;

function draftKey(textarea: HTMLTextAreaElement) {
  return `pattern-draft:${textarea.id || "pattern"}`;
}

function seedIdentity(seed: string) {
  let hash = 0x811c9dc5;
  for (let i = 0; i < seed.length; i++) hash = Math.imul(hash ^ seed.charCodeAt(i), 0x01000193);
  return `${seed.length}:${(hash >>> 0).toString(16)}`;
}

/** The value stored for `draft`, an edit of the server-rendered `seed`. */
export function storedDraft(seed: string, draft: string) {
  return JSON.stringify({ seed: seedIdentity(seed), draft });
}

/**
 * The draft in `stored` (a `storedDraft` value, or null) to show instead of
 * `seed`, or null to show the seed. `followedLink` is a first navigation to a
 * URL with a query string: the link's pattern is shown even when the draft was
 * edited from it.
 */
export function draftToRestore({seed, stored, followedLink}: {seed: string; stored: string | null; followedLink: boolean}) {
  if (stored === null || followedLink) return null;
  let entry: {draft?: unknown; seed?: unknown} | null;
  try {
    entry = JSON.parse(stored);
  } catch (_error) {
    return null;
  }
  return typeof entry?.draft === "string" && entry.draft && entry.seed === seedIdentity(seed) ? entry.draft : null;
}

function followedLink() {
  return location.search !== "" &&
    (performance.getEntriesByType("navigation")[0] as PerformanceNavigationTiming | undefined)?.type === "navigate";
}

function attachDraftPersistence(textarea: HTMLTextAreaElement) {
  if (textarea.dataset.lxDraft === "attached") return;
  textarea.dataset.lxDraft = "attached";
  const draft = draftToRestore({
    seed: textarea.defaultValue,
    stored: preferences.getItem(draftKey(textarea)),
    followedLink: followedLink(),
  });
  if (draft !== null) textarea.value = draft;
  textarea.addEventListener("input", () => {
    preferences.setItem(draftKey(textarea), storedDraft(textarea.defaultValue, textarea.value));
  });
}

export function applyCaptureKeyEdit(source: string, edit: KeyEdit | undefined, attribute: string) {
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

function keyEditId(edit: KeyEdit) {
  return `${edit.definition}#${edit.field}`;
}

export function summaryContext(request: SummaryRequest | null | undefined) {
  return request ? JSON.stringify([request.source, request.corpus, request.search_scope, request.overlaps]) : null;
}

function summaryRequest(state: Editor) {
  if (state.keyEditSource !== state.source()) return null;
  const selected = state.keyPicker?.querySelector<HTMLSelectElement>("[data-key-definition]")?.value;
  const definition = state.keyEdits?.find((edit) => keyEditId(edit) === selected)?.definition;
  if (!definition) return null;
  const form = state.textarea.closest("form");
  return {
    source: state.source(), definition,
    corpus: form?.querySelector<HTMLInputElement>("input[name=corpus]")?.value || null,
    search_scope: form?.querySelector<HTMLInputElement>("[data-search-scope-value]")?.value || null,
    overlaps: form?.querySelector<HTMLInputElement>("select[name=overlaps]")?.value || null,
  };
}

export function summaryGroupText(group: Group) {
  return Array.isArray(group.fields) ? group.fields.map((field) => typeof field.value === "string" ? field.value : JSON.stringify(field.kind === "list" ? field.values : field.value)).join(" / ") : JSON.stringify(group);
}

function renderLiveSummary(state: Editor) {
  if (!state.summaryPanel || !state.keyPicker) return;
  const request = summaryRequest(state);
  const button = state.keyPicker.querySelector<HTMLButtonElement>("[data-run-live-summary]");
  if (button) button.disabled = Boolean(state.summaryController) || !request;
  const panel = state.summaryPanel;
  panel.replaceChildren();
  if (state.summaryController || state.summaryFailure) {
    const status = document.createElement("p");
    status.setAttribute("role", "status");
    status.textContent = t(state.summaryFailure && !state.summaryController ? state.summaryFailure : "editor.summary_loading");
    panel.append(status);
  }
  const result = state.summaryResult;
  if (!result) return;
  const heading = document.createElement("h3");
  const current = request && summaryContext(request) === summaryContext(result.request);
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
  for (const record of result.records) {
    if (record.type !== "summary" || record.data.pattern !== pattern) continue;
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

async function runLiveSummary(state: Editor) {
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
    const records: SummaryRecord[] = (await response.text()).trim().split("\n").map((line) => JSON.parse(line));
    if (controller !== state.summaryController || summaryContext(request) !== summaryContext(summaryRequest(state))) return;
    const edit = state.keyEdits.find((edit) => edit.definition === request.definition);
    if (edit) state.summaryResult = { request, records, pattern: edit.published_name };
  } catch (error) {
    if (!(error instanceof Error && error.name === "AbortError") && controller === state.summaryController) state.summaryFailure = error instanceof Error && error.message === "unsupported_scope" ? "editor.summary_scope_failed" : "editor.summary_failed";
  } finally {
    if (controller === state.summaryController) { state.summaryController = null; renderLiveSummary(state); }
  }
}

function runSettings(form: HTMLFormElement) {
  const fields = new FormData(form);
  fields.delete("pattern");
  const params = new URLSearchParams();
  fields.forEach((value, name) => params.append(name, String(value)));
  return params.toString();
}

function markDraftResults(state: Editor) {
  if (!state.keyPicker) return;
  const source = state.source();
  let settings: string | undefined;
  const matches = (run?: Run) => run?.source === source && run.settings === (settings ??= runSettings(state.textarea.form!));
  document.getElementById("search-status")?.toggleAttribute(
    "data-draft", !!corpusRun.submitted && !matches(corpusRun.submitted),
  );
  const notice = document.getElementById("results-stale");
  if (!notice || !document.querySelector("#results:not(:empty)")) return;
  if (document.querySelector<HTMLElement>("#results [data-idle-start]")) return;
  if (matches(corpusRun.completed)) {
    notice.querySelector<HTMLElement>("[data-key-draft]")?.remove();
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

function captureKeyPicker(state: Editor, edits: KeyEdit[] = [], checkedSource: string | null = null) {
  if (!state.keyPicker) return;
  const picker = state.keyPicker;
  if (checkedSource === null && picker.childElementCount) {
    for (const select of picker.querySelectorAll("select")) select.disabled = true;
    picker.querySelector("p")!.textContent = t("editor.grouping_text_only");
    return;
  }
  const selected = picker.querySelector<HTMLSelectElement>("[data-key-definition]")?.value;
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
  if (selected && edits.some((edit) => keyEditId(edit) === selected)) patterns.value = selected;
  patternLabel.append(patterns);
  const attributeLabel = document.createElement("label");
  attributeLabel.append(t("editor.grouping_attribute"));
  const attributes = document.createElement("select");
  attributes.dataset.keyAttribute = "";
  attributeLabel.append(attributes);
  function choosePattern() {
    const edit = edits.find((entry) => keyEditId(entry) === patterns.value);
    if (!edit) return;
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

export function shouldPublish(requestSource: string | undefined, currentSource: string) {
  return requestSource === currentSource;
}

export function focusEditor(textarea: HTMLTextAreaElement) {
  const state = states.get(textarea);
  if (state?.view) {
    state.view.focus();
  } else {
    textarea.focus();
  }
}

export function jumpToDefinitionByName(textarea: HTMLTextAreaElement, name: string) {
  const state = states.get(textarea);
  if (!state?.view) {
    textarea?.focus();
    return false;
  }
  const index = navigationIndexFor(state);
  const definition = index?.definitions.get(name);
  if (!index || !definition) {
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

export function jumpToPatternSource(textarea: HTMLTextAreaElement, checkedSource: string | undefined, byteRange: ByteRange) {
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

export function highlightingEnabled(positions: Positions) {
  return positions.totalBytes <= MAX_HIGHLIGHT_BYTES;
}

export function mapSelection(oldSource: string, newSource: string, offset: number) {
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
export function patternNavigationIndex(captures: Capture[]) {
  const definitions = new Map<string, Span & {kind: string}>();
  const definitionSites: (Span & {name: string; kind: string})[] = [];
  const references = new Map<string, (Span & {hitFrom: number})[]>();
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
      references.get(key)!.push({ ...span, hitFrom: span.from });
    } else if (name === "literal_group") {
      let group: string;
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
export function symbolAtPosition(index: Navigation, pos: number) {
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

export function planSymbolRename(index: Navigation, position: number, name: string) {
  const symbol = symbolAtPosition(index, position);
  if (!symbol?.key) return { error: "editor.rename_symbol" };
  const definition = index.definitions.get(symbol.key);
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
export function navigationTarget(index: Navigation, pos: number, action: NavigationAction) {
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

// Web Tree-sitter and CodeMirror both use UTF-16 offsets. Only server spans need byte conversion.
export function highlightRangesFromCaptures(captures: Capture[]) {
  const spans = captures
    .filter((capture) => captureClasses.has(capture.name))
    .map((capture) => ({
      cls: captureClasses.get(capture.name)!,
      start: capture.node.startIndex,
      end: capture.node.endIndex,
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

let grammarPromise: Promise<Grammar> | undefined;
function loadGrammar() {
  return grammarPromise ??= initializeGrammar();
}

async function initializeGrammar() {
  const { Parser, Language, Query }: TreeSitter = await import(assetUrl("./vendor/web-tree-sitter.js"));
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
}

let codeMirrorPromise: Promise<CodeMirror> | undefined;
function loadCodeMirror(): Promise<CodeMirror> {
  return codeMirrorPromise ??= import(assetUrl("./vendor/codemirror.js"));
}

// UTF-8 byte length of one code point without encoding it. Lone surrogates
// take the U+FFFD replacement path, exactly like TextEncoder: 3 bytes.
function utf8ByteLength(character: string) {
  const codePoint = character.codePointAt(0)!;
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
export function createPositionIndex(source: string) {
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
function byteToUtf16(index: Positions, byteOffset: number) {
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

function rangeOnIndex(index: Positions, range: ByteRange | null | undefined) {
  if (!range || range.start < 0 || range.end < range.start || range.end > index.totalBytes) return null;
  return { start: byteToUtf16(index, range.start), end: byteToUtf16(index, range.end) };
}

export function utf8RangeToUtf16(source: string, range: ByteRange | null | undefined) {
  if (!range || range.start < 0 || range.end < range.start) return null;
  const index = createPositionIndex(source);
  return rangeOnIndex(index, range);
}

export function diagnosticReplacement(source: string, diagnostic: Diagnostic | undefined, positions = createPositionIndex(source)) {
  if (typeof diagnostic?.replacement !== "string" || diagnostic.replacement.length !== 1) return null;
  const range = rangeOnIndex(positions, diagnostic.location?.byte_range);
  if (!range) return null;
  const expected = source.slice(range.start, range.end);
  if (expected !== diagnostic.args?.found) return null;
  return { from: range.start, to: range.end, expected, insert: diagnostic.replacement };
}

export function diagnosticExcerpt(source: string, location: EditorLocation | null | undefined) {
  const range = utf8RangeToUtf16(source, location?.byte_range);
  let start = range?.start;
  let end = range?.end;
  if (start == null || end == null) {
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

export function shouldSelectDiagnostic(reason: string) { return reason === "blur" || reason === "submit"; }

if (typeof document !== "undefined") {
  fetch(assetUrl("./label-names.json"))
    .then((response) => (response.ok ? response.json() : null))
    .then((names) => names && setValueNames(names.sets))
    .catch(() => {});
}

/**
 * The Analysis tools panel that compares the editor's pattern with the pattern
 * of the last search over the selected corpus.
 */
function patternCompare(state: Editor, textarea: HTMLTextAreaElement) {
  const panel = document.querySelector<HTMLElement>(`[data-pattern-compare="${textarea.id}"]`);
  if (!panel) return;
  const body = panel.querySelector<HTMLElement>("[data-compare-body]")!;
  const note = panel.querySelector<HTMLElement>("[data-compare-note]")!;
  const say = (key: string) => {
    note.dataset.i18n = key;
    note.textContent = t(key);
  };
  panel.querySelector<HTMLElement>("[data-compare-run]")!.addEventListener("click", () => {
    const source = state.source();
    if (!corpusRun.submitted) return say("diff.no_search");
    if (corpusRun.submitted.source === source) return say("diff.same");
    const form = textarea.closest("form");
    const field = (name: string) => form?.querySelector<HTMLInputElement>(`[name="${name}"]`)?.value ?? "";
    say("diff.running");
    body.replaceChildren();
    void htmx.ajax("POST", "api/pattern/compare", {
      target: body,
      swap: "innerHTML",
      values: {
        a: corpusRun.submitted.source,
        b: source,
        corpus: field("corpus"),
        level: panel.querySelector<HTMLSelectElement>("[data-compare-level]")!.value,
        search_scope: field("search_scope"),
        overlaps: field("overlaps"),
      },
    }).then(() => say("diff.help"), () => say("diff.failed"));
  });
}

// The diagram panel named by `data-pattern-diagram="<textarea id>"`. It loads
// only while open. Returns the function to call when the source or the cursor
// changes.
function patternDiagram(state: Editor, textarea: HTMLTextAreaElement) {
  const panel = document.querySelector<HTMLElement>(`[data-pattern-diagram="${textarea.id}"]`);
  if (!panel) return () => {};
  const body = panel.querySelector<HTMLElement>("[data-diagram-body]")!;
  const note = panel.querySelector<HTMLElement>("[data-diagram-note]")!;
  const nameNode = panel.querySelector<HTMLElement>("[data-diagram-name]")!;
  const expand = panel.querySelector<HTMLInputElement>("[data-diagram-expand]")!;
  let controller: AbortController | null = null;
  let timer: number | undefined;
  let shown: string | null = null;
  const say = (key: string | null) => {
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
    // The SVG grid has nine pixels per column and two margin columns.
    const columns = Math.max(32, Math.min(240, Math.floor(body.clientWidth / 9) - 2));
    const key = JSON.stringify([source, definition, expand.checked, columns]);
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
        body: JSON.stringify({ source, definition, expand: expand.checked, columns }),
        signal: controller.signal,
      });
      const result: {status: "rendered"; svg: string} | {status: "unavailable"; reason: string} | {status: "invalid" | "bad_request"} = await response.json();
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
      if (!(error instanceof Error && error.name === "AbortError")) say("editor.diagram_failed");
    }
  };
  panel.addEventListener("toggle", load);
  expand.addEventListener("change", load);
  const schedule = () => {
    clearTimeout(timer);
    timer = setTimeout(load, CHECK_DELAY_MS);
  };
  let width = body.clientWidth;
  new ResizeObserver(() => {
    if (width === body.clientWidth) return;
    width = body.clientWidth;
    schedule();
  }).observe(body);
  return schedule;
}

// Compile facts for the status line. Returns null when the server sent none —
// a stubbed `{"status":"valid"}` (browser tests) must not break the editor.
export function statsSummary(stats: Stats | undefined) {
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
export function checkStatusLine(result: CheckResult, localWarnings: {summary: string}[] = []) {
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
export function ariaInvalidFor(result: CheckResult) {
  return result?.status === "valid" ? "false" : "true";
}

const COUNT_KEYS = {
  definition: ["editor.count_definition", "editor.count_definitions"],
  reference: ["editor.count_reference", "editor.count_references"],
  warning: ["editor.count_warning", "editor.count_warnings"],
};
function countLabel(noun: keyof typeof COUNT_KEYS, n: number) {
  return t(COUNT_KEYS[noun][n === 1 ? 0 : 1], { n });
}

function renderStatus(state: Editor) {
  const message = typeof state.statusMessage === "function" ? state.statusMessage() : state.statusMessage ?? "";
  if (state.submitNotice && state.submitNoticeSource !== state.source()) state.submitNotice = null;
  state.status.textContent = state.submitNotice ? `${t(state.submitNotice)} ${message}` : message;
}

function setValidity(state: Editor, invalid: string | null) {
  for (const field of [state.textarea, state.view.contentDOM]) {
    if (invalid == null) field.removeAttribute("aria-invalid");
    else field.setAttribute("aria-invalid", invalid);
  }
}

function status(state: Editor, message: StatusMessage, terminal = false, invalid = false) {
  state.statusMessage = message;
  state.status.toggleAttribute("data-invalid", invalid);
  state.status.setAttribute("aria-live", terminal ? "polite" : "off");
  renderStatus(state);
}

function submitNotice(state: Editor, key: string | null) {
  state.submitNotice = key;
  state.submitNoticeSource = state.source();
  renderStatus(state);
  state.status.setAttribute("aria-live", "polite");
}

function diagnosticMessage(diagnostic: Diagnostic | undefined) {
  return diagnostic?.message_key ? t(diagnostic.message_key, diagnostic.args ?? null) : diagnostic?.message || t("editor.diag_invalid");
}

// The navigation index for the current parse. Rebuilt per request rather than
// cached: `state.tree` is replaced on every edit, and a stale index would
// navigate to positions the document no longer has. Returns null when there is
// no tree at all.
function navigationIndexFor(state: Editor) {
  if (!state.tree || !state.navigationQuery) return null;
  return patternNavigationIndex(state.navigationQuery.captures(state.tree.rootNode));
}

// tree-sitter returns a tree for malformed text — with ERROR nodes in it — so
// "the pattern does not parse" is never why navigation is unavailable. The two
// real causes are the highlight cap (which nulls the tree and marks the
// wrapper) and a request that arrives before the first parse.
export function outlineEntries(index: Navigation | null, filter = "") {
  const query = filter.trim().toLocaleLowerCase();
  return (index?.definitionSites ?? []).filter(({ name }) => name.toLocaleLowerCase().includes(query));
}

function navigationUnavailable(state: Editor) {
  return state.wrapper.classList.contains("pattern-editor-plain")
    ? t("editor.nav_unavailable_cap")
    : t("editor.nav_unavailable_parse");
}

function bindOutline(state: Editor) {
  const button = document.querySelector<HTMLElement>("[data-editor-outline-open]");
  const dialog = document.querySelector<HTMLDialogElement>("[data-editor-outline]");
  if (!button || !dialog) return;
  const form = dialog.querySelector("form")!;
  const search = dialog.querySelector<HTMLInputElement>("[data-outline-search]")!;
  const choices = dialog.querySelector<HTMLSelectElement>("[data-outline-choices]")!;
  const jump = dialog.querySelector<HTMLButtonElement>("[data-outline-jump]")!;
  const check = dialog.querySelector<HTMLButtonElement>("[data-outline-check-examples]")!;
  const rename = dialog.querySelector<HTMLButtonElement>("[data-outline-rename]")!;
  const renameField = dialog.querySelector<HTMLElement>("[data-outline-rename-field]")!;
  const newName = dialog.querySelector<HTMLInputElement>("[data-outline-new-name]")!;
  const applyRename = dialog.querySelector<HTMLButtonElement>("[data-outline-apply-rename]")!;
  const renameError = dialog.querySelector<HTMLElement>("[data-outline-rename-error]")!;
  let source: string;
  let index: Navigation | null;
  let entries: Navigation["definitionSites"] = [];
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
  dialog.querySelector<HTMLElement>("[data-outline-close]")!.addEventListener("click", () => dialog.close());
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
    if (!index || choices.selectedIndex < 0) return;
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

function runNavigation(state: Editor, action: NavigationAction) {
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

function point(doc: EditorState["doc"], offset: number) {
  const line = doc.lineAt(offset);
  return {row: line.number - 1, column: offset - line.from};
}

type Highlights = ReturnType<typeof highlightRangesFromCaptures>;

export function updatePatternTree(
  parser: Editor["parser"], query: Editor["query"], previous: Tree,
  spans: Highlights, update: Update, source: string,
) {
  // One encompassing edit keeps multi-selection replacements in the original coordinates.
  const before = update.startState.doc;
  let startIndex = before.length, oldEndIndex = 0, newEndIndex = 0;
  update.changes.iterChangedRanges((from, to, _, end) => {
    startIndex = Math.min(startIndex, from);
    oldEndIndex = to;
    newEndIndex = end;
  });
  previous.edit({
    startIndex, oldEndIndex, newEndIndex,
    startPosition: point(before, startIndex),
    oldEndPosition: point(before, oldEndIndex),
    newEndPosition: point(update.state.doc, newEndIndex),
  });
  const tree = parser.parse(source, previous);
  if (!tree) return {tree, spans: []};
  const root = tree.rootNode;
  if (previous.rootNode.hasError || root.hasError) {
    return {tree, spans: highlightRangesFromCaptures(query.captures(root))};
  }

  // A spelling change can change a query predicate without changing the tree shape.
  // Include the edited text and widen to whole declarations for contextual captures.
  let from = startIndex, to = newEndIndex;
  for (const change of previous.getChangedRanges(tree)) {
    from = Math.min(from, change.startIndex);
    to = Math.max(to, change.endIndex);
  }
  const changed: Capture[] = [];
  for (const child of root.namedChildren) {
    if (child.startIndex > to) break;
    if (child.endIndex < from) continue;
    from = Math.min(from, child.startIndex);
    to = Math.max(to, child.endIndex);
    for (const capture of query.captures(child)) changed.push(capture);
  }
  const delta = newEndIndex - oldEndIndex;
  return {tree, spans: [
    ...spans.filter(span => span.end <= from),
    ...highlightRangesFromCaptures(changed),
    ...spans.filter(span => span.start >= to - delta)
      .map(span => ({cls: span.cls, start: span.start + delta, end: span.end + delta})),
  ]};
}

function patternTreeSitter(state: Editor, cm: CodeMirror) {
  const { ViewPlugin, Decoration } = cm;
  let spans: Highlights = [];
  const compute = (view: View, update?: Update) => {
    const source = view.state.doc.toString();
    const positions = createPositionIndex(source);
    state.positions = positions;
    if (!highlightingEnabled(positions)) {
      state.tree?.delete();
      state.tree = null;
      spans = [];
      state.wrapper.classList.add("pattern-editor-plain");
      status(state, () => t("editor.highlight_paused"));
      return Decoration.none;
    }
    state.wrapper.classList.remove("pattern-editor-plain");
    const previous = state.tree;
    if (previous && update) {
      ({tree: state.tree, spans} = updatePatternTree(state.parser, state.query, previous, spans, update, source));
    } else {
      state.tree = state.parser.parse(source);
      spans = state.tree ? highlightRangesFromCaptures(state.query.captures(state.tree.rootNode)) : [];
    }
    previous?.delete();
    const ranges = spans.map((span) =>
      Decoration.mark({ class: span.cls }).range(span.start, span.end),
    );
    return Decoration.set(ranges);
  };
  return ViewPlugin.fromClass(
    class {
      decorations;
      constructor(view: View) {
        this.decorations = compute(view);
      }
      update(update: Update) {
        if (update.docChanged) this.decorations = compute(update.view, update);
      }
    },
    { decorations: (plugin) => plugin.decorations },
  );
}

// Mark the selected match's definition or the elements that consumed a token.
function sampleSourceMarks(state: Editor, cm: CodeMirror) {
  const { ViewPlugin, Decoration } = cm;
  const compute = (view: View) => {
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
      decorations;
      constructor(view: View) {
        this.decorations = compute(view);
      }
      update(update: Update) {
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
export function localSyntaxMessage(errorText: string, preceding = "[") {
  if (errorText.includes("-[]")) return { key: "editor.diag_arrow_label", args: null };
  if (errorText.includes("<-[")) return { key: errorText.includes("]->") ? "editor.diag_arrow_direction" : "editor.diag_arrow_head", args: null };
  if (errorText.includes("count(") && errorText.includes("]->")) return { key: "editor.diag_arrow_count", args: null };
  const inTest = "[&|!(".includes(preceding || " ") || /^\s*[&|!(]/.test(errorText);
  const name = inTest && /^[\s&|!(]*([A-Za-z_][A-Za-z0-9_]*)\s*(?:!?[=~]|\s(?:not\s+)?in\b)/.exec(errorText)?.[1];
  if (!name || PORTABLE_ATTRIBUTES.includes(name)) return { key: "editor.diag_syntax_local", args: null };
  const suggestions = name.length >= 2 ? PORTABLE_ATTRIBUTES.filter(key => key.startsWith(name)) : [];
  if (suggestions.length === 1) return { key: "editor.diag_attribute_suggestion", args: { name, suggestion: suggestions[0] } };
  return {
    key: name === "orth" || name === "form" ? "editor.diag_unknown_attribute_written" : "editor.diag_unknown_attribute",
    args: { name, portable: PORTABLE_ATTRIBUTES.join(", ") },
  };
}

const CLOSERS: Record<string, string> = { "[": "]", "(": ")", "{": "}" };

/**
 * Returns the innermost unclosed bracket in `text`, or null. Skips brackets
 * in strings, regex operands, and comments.
 */
export function unclosedBracket(text: string, pairs?: Map<number, number>) {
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
      const opener = open.pop()!;
      pairs?.set(opener.index, index);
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
export function unknownUposValues(root: SyntaxNode) {
  const unknown: SyntaxNode[] = [];
  const visit = (node: SyntaxNode) => {
    if (node.type === "attribute" && node.childForFieldName("attribute")?.text === "upos") {
      const set = node.childForFieldName("values");
      for (const value of (set ?? node).namedChildren.filter((child) => child.type === "value")) {
        const text = value.text.replace(/^"(.*)"$/, "$1");
        if (!value.childForFieldName("regex") && !UPOS_TAGS.includes(text)) unknown.push(value);
      }
      return;
    }
    for (const child of node.namedChildren) visit(child);
  };
  visit(root);
  return unknown;
}

function localValueWarnings(state: Editor): (Lint & {summary: string})[] {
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
function missingToken(token: string) {
  if (token === "anonymous_dependency_node") return t("editor.diag_arrow_endpoint");
  if (token === ".") return t("editor.missing_period");
  if (token === "]") return t("editor.missing_bracket");
  return t("editor.diag_missing", { node: token });
}

// The parser may absorb the next declaration as a bare word or read
// the colon in := as a compact capture. Only repair a top-level sequence.
function missingPeriodAfter(node: SyntaxNode) {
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

export function localSyntaxDiagnostics(state: Editor): Lint[] {
  const tree = state.tree;
  if (!tree || !tree.rootNode.hasError) return [];
  const doc = state.view.state.doc;
  const docLength = doc.length;
  const diagnostics: Lint[] = [];
  const recoveredClosers = new Set<number>();
  let pairs: Map<number, number> | undefined;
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
        if (recoveredClosers.has(node.startIndex) && node.text === "]") continue;
        let unclosed = cursor.nodeIsMissing ? null : unclosedBracket(node.text);
        let start = node.startIndex + (unclosed?.index ?? 0);
        let end = unclosed ? start + 1 : Math.max(start + 1, node.endIndex);
        let text = node.text;
        // Recovery can split a single test into "[key=", a bare word and "]".
        if (unclosed) {
          if (!pairs) {
            pairs = new Map();
            unclosedBracket(doc.sliceString(0, docLength), pairs);
          }
          const close = pairs.get(start);
          if (close !== undefined) {
            if (unclosed.open === "[") {
              start += 1;
              text = doc.sliceString(start, close);
              end = close;
              recoveredClosers.add(close);
            }
            unclosed = null;
          }
        }
        const preceding = doc.sliceString(Math.max(0, start - 64), start).trimEnd().slice(-1);
        const { key, args } = localSyntaxMessage(text, preceding);
        if (!unclosed && !cursor.nodeIsMissing && args?.name) {
          start += text.indexOf(args.name);
          end = start + args.name.length;
        }
        diagnostics.push({
          from: Math.min(start, docLength),
          to: Math.min(end, docLength),
          severity: "error",
          message: unclosed ? t("editor.diag_unclosed", unclosed) : cursor.nodeIsMissing ? missingToken(node.type) : t(key, args),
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
export function mapServerDiagnostics(source: string, diagnostics: Diagnostic[], positions = createPositionIndex(source)): Lint[] {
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

function serverDiagnosticMapping(state: Editor, source: string, diagnostics: Diagnostic[]) {
  return mapServerDiagnostics(source, diagnostics, state.positions ?? createPositionIndex(source));
}

/** The `api/pattern/check` request for `source`, naming `corpus` when there is one. */
export function checkRequest(source: string, corpus: string | null, lint = false) {
  return {source, ...(corpus ? {corpus} : {}), ...(lint ? {lint: true} : {})};
}

function renderInspection(state: Editor) {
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
  const row = (label: string, value: string) => {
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

function invalidateCheck(state: Editor) {
  state.checkController?.abort();
  state.lastCheck = null;
  renderInspection(state);
}

async function checkSource(state: Editor, source: string, reason = "input"): Promise<Lint[]> {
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
    const result: CheckResult = await response.json();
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
    if (!(error instanceof Error && error.name === "AbortError") && shouldPublish(source, state.source())) {
      status(state, () => t("editor.status_unavailable"), true);
    }
    return [];
  }
}

// Locally invalid input reaches the server only when it may have a punctuation fix.
function patternLintSource(state: Editor) {
  return async (view: View) => {
    const source = view.state.doc.toString();
    const local = localSyntaxDiagnostics(state);
    if (state && local.length > 0) {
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

function patternCompletionSource(state: Editor) {
  return (context: CompletionContext) => {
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
      tokenKeys: state.tokenKeys ?? document.querySelector<HTMLElement>("[data-token-keys]")?.dataset.tokenKeys?.split(" "),
    }).map((option) =>
      option.template ? state.cm.snippetCompletion(option.template, option) : option,
    );
    if (options.length === 0) return null;
    return { from: completionContext.from, options };
  };
}

// Hover tooltips with field documentation, fed by patternHoverInfo.
function patternHoverTooltip(cm: CodeMirror, state: Editor) {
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
function signatureTooltipFor(editorState: EditorState) {
  const context = patternSignatureContext(
    editorState.doc.toString(),
    editorState.selection.main.head,
  );
  if (!context) return null;
  const { signature, argIndex } = context;
  const tooltip = {
    lxKey: `${context.name}:${context.parenPos}:${argIndex}`,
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
  return tooltip;
}

function patternSignatureHelp(cm: CodeMirror) {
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

function patternTheme(cm: CodeMirror) {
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

function rewriteHint(mode?: string) {
  if (mode === "simplify") return t("editor.simplify_hint");
  if (mode === "normalize") return t("editor.normalize_hint");
  return t("editor.format_hint");
}

export function rewriteParts(source: string, proposed: string) {
  const tokenize = (text: string) => text.match(/[\p{L}\p{N}\p{M}_]+|[^\S\n]+|./gsu) ?? [];
  const a = tokenize(source), b = tokenize(proposed);
  type Part = {text: string; changed: boolean};
  const sides: [Part[], Part[]] = [[], []];
  function add(parts: Part[], text: string, changed: boolean) {
    if (!text) return;
    const last = parts.at(-1);
    if (last?.changed === changed) last.text += text;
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

function previewRewrite(mode: string, source: string, proposed: string) {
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
  return new Promise<boolean>((resolve) => {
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

export async function formatCurrent(textarea: HTMLTextAreaElement, mode = "format"): Promise<FormatResult> {
  const state = states.get(textarea);
  if (!state) return { status: "unavailable" };
  const source = state.source();
  if (state.formatPromise && state.formatKey?.source === source && state.formatKey.mode === mode) return state.formatPromise;
  const request = { source, mode };
  state.formatKey = request;
  state.formatPromise = fetch("api/pattern/format", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(request),
  })
    .then((response): Promise<FormatResult> => response.json())
    .catch((): FormatResult => ({ status: "server_error" }))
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

function editorTools(state: Editor) {
  const { textarea } = state;
  const tools = document.createElement("div");
  tools.className = "pattern-editor-tools";
  const existing = textarea.id === "source" && document.getElementById("format-source");
  const buttons: [HTMLButtonElement, string][] = [];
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
    let entries: Navigation["definitionSites"] = [];
    let indexedSource: string | undefined;
    textarea.addEventListener("input", () => { jump.disabled = true; });
    textarea.addEventListener("pattern:valid", (event) => {
      jump.disabled = false;
      if (indexedSource === event.detail.source) return;
      indexedSource = event.detail.source;
      entries = (event.detail.stats?.definitions ?? 0) > 1 ? outlineEntries(navigationIndexFor(state)) : [];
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
  const outline = textarea.form?.querySelector<HTMLElement>(".editor-surface [data-editor-outline-open]");
  if (outline) tools.insertBefore(outline, hint);
  state.status.before(tools);
  return tools;
}

async function enhance(textarea: HTMLTextAreaElement, grammar: Grammar, cm: CodeMirror, options: Options = {}) {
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
  const inspectTab = textarea.form?.querySelector<HTMLElement>("#tools-inspect");
  const inspection = document.createElement(inspectTab ? "div" : "details");
  inspection.className = "pattern-inspection";
  inspection.hidden = true;
  statusNode.after(diagnosticNode);
  if (inspectTab) inspectTab.append(inspection);
  else diagnosticNode.after(inspection);
  const parser = new grammar.Parser();
  parser.setLanguage(grammar.language);
  let view: View;
  const state: Editor = {
    get view() { return view; },
    keyEdits: [],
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
    corpus: options.corpus ?? (() => (textarea.dataset.patternCorpus ? document.querySelector<HTMLInputElement>(textarea.dataset.patternCorpus)?.value || null : null)),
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
    form?.querySelector<HTMLElement>("[data-run-options]")?.addEventListener("change", () => markDraftResults(state));
    form?.querySelector<HTMLInputElement>("select[name=overlaps]")?.addEventListener("change", rerunSummaryOnChange);
  }
  states.set(textarea, state);
  const refreshDiagram = patternDiagram(state, textarea);
  patternCompare(state, textarea);
  textarea.addEventListener("sample:source", (event) => {
    const source = event.detail;
    if ("definition" in source) {
      const site = navigationIndexFor(state)?.definitions.get(source.definition);
      state.sampleSource = site ? [[site.from, site.to]] : [];
    } else {
      state.sampleSource = source.ranges;
    }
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

  view = new cm.EditorView({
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
        refreshDiagram();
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
    if (event.relatedTarget instanceof Node && tools.contains(event.relatedTarget)) return;
    if (options.formatOnBlur !== false && !textarea.form?.querySelector<HTMLElement>("[data-live-search]")) {
      void formatCurrent(textarea);
    }
    if (state.tree?.rootNode.hasError) { cm.forceLinting(view); return; }
    void checkSource(state, state.source(), "blur").then(() => cm.forceLinting(view));
  });
}

/** Tells the page the pattern does not compile; `from` is the UTF-16 offset of the first error. */
function announceInvalid(state: Editor, from: number) {
  state.textarea.dispatchEvent(new CustomEvent("pattern:invalid", { bubbles: true, detail: { from } }));
}

/** Replaces the selection in `textarea`'s editor, or in the textarea itself when it has none, with `text`, and focuses it. */
export function insertAtCursor(textarea: HTMLTextAreaElement, text: string) {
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
export function recheck(textarea: HTMLTextAreaElement) {
  const state = states.get(textarea);
  if (!state?.view) return;
  invalidateCheck(state);
  state.relint = true;
  state.view.dispatch({});
}

export function termAt(textarea: HTMLTextAreaElement, offset: number) {
  const state = states.get(textarea);
  if (!state?.tree || state.tree.rootNode.hasError) return null;
  let node: SyntaxNode | null = state.tree.rootNode.namedDescendantForIndex(offset);
  let capture: string | undefined;
  let term: {from:number; to:number; text:string; type:string; replacement?:string} | undefined;
  while (node) {
    const {type, text, startIndex:from, endIndex:to} = node;
    if (type === "named_group" || type === "capture_reference") capture = node.childForFieldName("name")?.text;
    if (type === "pattern_definition") return {pattern:node.childForFieldName("name")?.text, capture, term};
    if (!term && (type === "quantifier" || type === "relation_label")) term = {from,to,text,type};
    if (!term && type === "attribute") {
      const parent = node.parent;
      if (parent?.type === "node_pattern") term = {from,to,text,type,replacement:""};
      if (parent?.type === "attribute_conjunction") {
        const siblings = parent.namedChildren;
        const i = siblings.findIndex(n => n.startIndex === from);
        if (i >= 0 && siblings.length > 1) {
          term = {from:i ? siblings[i-1].endIndex : from, to:i ? to : siblings[1].startIndex, text,type,replacement:""};
        }
      }
    }
    node = node.parent;
  }
  return null;
}

/** Selects `from`–`to` (UTF-16 offsets) in `textarea`'s editor, or in the textarea itself when it has none, and focuses it. */
export function selectSource(textarea: HTMLTextAreaElement, from: number, to = from) {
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
export async function mountPatternEditor(textarea: HTMLTextAreaElement, options: Options = {}) {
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
  const editors = [...document.querySelectorAll<HTMLTextAreaElement>("textarea[data-pattern-editor]")];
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

function reportPlainEdits(textarea: HTMLTextAreaElement) {
  let pause: number | undefined;
  textarea.addEventListener("input", () => {
    clearTimeout(pause);
    pause = setTimeout(async () => {
      if (textarea.form?.querySelector<HTMLElement>("[data-live-search]")) {
        const source = textarea.value;
        try {
          const response = await fetch("api/pattern/check", {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify(checkRequest(source, textarea.form.querySelector<HTMLInputElement>("[name=corpus]")!.value)),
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
  for (const editor of document.querySelectorAll<HTMLTextAreaElement>("textarea[data-pattern-editor]")) attachDraftPersistence(editor);
  document.addEventListener("DOMContentLoaded", initializeEditors);
  document.addEventListener("htmx:load", initializeEditors);
  document.addEventListener("htmx:beforeRequest", (event) => {
    const textarea = document.querySelector<HTMLTextAreaElement>("#corpus-pattern");
    if (!textarea || event.detail?.elt !== textarea.form) return;
    const state = states.get(textarea);
    corpusRun.submitted = { source: state?.source() ?? textarea.value, settings: runSettings(textarea.form) };
    if (state) markDraftResults(state);
  });
  document.addEventListener("htmx:oobAfterSwap", (event) => {
    const target = event.detail?.target?.id;
    if (target === "results") corpusRun.completed = corpusRun.submitted;
    const slot = event.detail?.target?.querySelector<HTMLElement>("[data-empty-run-cause]");
    const textarea = document.querySelector<HTMLTextAreaElement>("#corpus-pattern");
    const state = textarea && states.get(textarea);
    if (state && (target === "results" || target === "results-stale")) {
      markDraftResults(state);
    }
    const warning = slot && state?.view ? localValueWarnings(state)[0] : null;
    if (!state || !slot || !warning) return;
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
    const action = event.target instanceof Element ? event.target.closest<HTMLElement>("[data-pattern-submit]") : null;
    if (!action || action.hasAttribute("data-live-submitting") || releasing.has(action)) return;
    const textarea = document.getElementById(action.dataset.patternSubmit!);
    if (!(textarea instanceof HTMLTextAreaElement)) return;
    event.preventDefault();
    const state = states.get(textarea);
    if (state?.submitNotice) submitNotice(state, null);
    if (state && !state.source().trim()) {
      status(state, () => t("editor.status_empty"), true);
      return;
    }
    const local = state?.view ? localSyntaxDiagnostics(state) : [];
    if (state && local.length > 0) {
      state.view.dispatch({ selection: { anchor: local[0].from, head: local[0].to }, scrollIntoView: true });
      state.view.focus();
      submitNotice(state, "editor.status_fix_first");
      return;
    }
    const deadline = new Promise<void>((resolve) => setTimeout(resolve, SUBMIT_WAIT_MS));
    const submitted = textarea.value;
    const result = await Promise.race([formatCurrent(textarea), deadline]);
    const posting = textarea.value;
    if (posting !== submitted && posting !== result?.source) {
      if (state) submitNotice(state, "editor.status_changed");
      return;
    }
    const checked = state ? await Promise.race([checkSource(state, posting, "submit"), deadline]) : null;
    if (state && checked?.some((diagnostic) => diagnostic.severity === "error")) {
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
