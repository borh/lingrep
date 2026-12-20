import { clearReading, loadReading, readerHistory, readingScope, readingTarget } from "./reader.js";
import { currentLocale, onLocaleChange, t } from "./i18n.js";
import { createConditionPicker } from "./condition-picker.js";
import { count as num, fixed, places } from "./numbers.js";
import { tableLinks, api, copyCommand, conditionText, encodedConditions, countTablePair, esc, fieldName, fullStop, hashHolds, isAny, latestRequest, loadMeta, pager, phrase, reasonText, redrawKeepingFocus, resolveCountTableSelection, scopeDocuments, catalogOptions, fitRoles, select, showCorpus, validConditions } from "./views.js";

import type { Condition, Conditions, EntryGroup, Reply, TableMeta } from "./views.js";
import type { Locale } from "./i18n.js";

interface FrequencyState {
  corpus: string | null;
  catalog: string | null;
  pattern: string | null;
  w: Conditions;
  where: string | null;
  sort: string;
  q: string;
  k: Record<string, string>;
  entry: string | null;
  read: string | null;
  scope: string | null;
  comparison: string | null;
  bad: boolean;
}
type Figures = {count: number; works: number};
type Row = Figures & {rank: number; group: EntryGroup; text: string};
interface Answer {
  clause: string;
  command: string;
  recompute_command: string;
  occurrences: number;
  works: number;
  documents_admitted: number;
  tokens_admitted: number;
  entries: number;
  matching: number;
  kept: Record<string, {kept: number; of: number; excluded_missing_field_documents: number}>;
  subset: {entries: number; occurrences: number; works: number} | null;
  rows: Row[];
}
type Bar = Figures & {value: string | null};
type Column = Figures & {lo: number | null; hi: number | null};
type Categorical = {kind: "categorical"; key: string; bars: Bar[]; distinct: number; none: Bar | null};
type RangeChart = {kind: "range"; key: string; columns: Column[]; none: Bar | null};
type Chart = Categorical | RangeChart;
type Profile = Figures & {group: EntryGroup; charts: Chart[]; clause: string; command: string};
type Span = {name: string; start: number; end: number};
type Bound = Span & {side: "left" | "right"};
interface Line {
  document: number; source_name: string; sentence: number; start: number; end: number;
  left: string; node: string; right: string; roles: Span[]; bound: Bound[];
}
type Lines = {total: number; lines: Line[]; analysis_identity: string; catalog_fingerprint: string};
type ListedLines = Pick<Lines, "total" | "lines"> & Partial<Lines>;
type Entry = {words: string[]; total: number; works: number; lines: Line[]; at: number};
type Identity = {source: string; analysis: string; fingerprint: string};
type Unit = string | {open: string; items: Unit[]; close: string};

const PAGE = 100;
const LINES = 50;
const REST = 120;
const KEYS = ["corpus", "catalog", "pattern", "w", "where", "sort", "q", "k", "entry", "read", "scope", "comparison"] as const;

export const pctOf = (x: number, y: number) =>
  !y ? "0" : x && x / y < 0.01 ? "<1" : x < y && Math.round((x / y) * 100) === 100 ? (Math.floor((x / y) * 1000) / 10).toFixed(1) : String(Math.round((x / y) * 100));

const SORTS = [["count", "frequency.sort_count"], ["works", "frequency.sort_works"], ["key", "frequency.sort_key"]];
const HEADS = ["views.head_rank", "views.head_entry", "views.head_occurrences", "views.head_documents", "frequency.head_share", "frequency.head_per_million"];
/** A header's class where it is not a right-aligned figure; the narrow layout hides `spread` from the header and the rows alike. */
const HEAD_CLASS: Record<string,string> = { "views.head_entry": "", "frequency.head_share": "spread" };
const TABLE_HEADS = ["frequency.head_value", "views.head_occurrences", "views.head_documents"];


export function readState(hash: string) {
  const h = new URLSearchParams(hash.replace(/^#/, ""));
  const s: FrequencyState = { corpus: h.get("corpus"), catalog: h.get("catalog"), pattern: h.get("pattern"), w: {}, where: h.get("where"), sort: h.get("sort") || "count", q: h.get("q") || "", k: {}, entry: h.get("entry"), read: h.get("read"), scope: h.get("scope"), comparison:h.get("comparison"), bad: false };
  if (h.get("k")) {
    try {
      const k = JSON.parse(h.get("k")!);
      if (k !== null && typeof k === "object" && !Array.isArray(k) && Object.values(k).every((v) => typeof v === "string")) s.k = k;
      else s.bad = true;
    } catch {
      s.bad = true;
    }
  }
  if (h.get("w")) {
    try {
      const w: unknown = JSON.parse(h.get("w")!);
      if (validConditions(w)) s.w = w;
      else s.bad = true;
    } catch {
      s.bad = true;
    }
  }
  return s;
}

export function stateEntries(s: FrequencyState) {
  const out: [string, string][] = [];
  for (const k of KEYS) {
    const v = s[k];
    if (v === null || v === undefined || v === "" || ((k === "w" || k === "k") && !Object.keys(v).length) || (k === "sort" && v === "count")) continue;
    out.push([k, k === "w" || k === "k" ? JSON.stringify(v) : String(v)]);
  }
  return out;
}

/** Each line's document name: its source name without a corpus file extension, or `document N` where one source name covers several documents. */
export function documentNames(lines: Line[]) {
  const documents = new Map<string, Set<number>>();
  for (const l of lines) if (l.source_name) documents.set(l.source_name, (documents.get(l.source_name) ?? new Set()).add(l.document));
  return (l: Line) => (l.source_name && documents.get(l.source_name)!.size === 1 ? l.source_name.replace(/\.(conllu|jsonl|txt|md|xml)$/i, "") : t("frequency.document", { id: l.document }));
}

const ATTRIBUTE_WORDS: Record<string,string> = { text: "frequency.attribute_text", surface: "frequency.attribute_surface", lemma: "frequency.attribute_lemma", norm: "frequency.attribute_norm", upos: "frequency.attribute_upos", xpos: "frequency.attribute_xpos" };
/** An exact-key field in plain words: `$n.lemma` as “n の lemma（辞書形）”, keeping the attribute's own name. */
export function keyFieldLabel(field: string) {
  const [, capture, attribute] = /^\$([^.]+)\.(.+)$/.exec(field) ?? [null, null, field];
  const word = ATTRIBUTE_WORDS[attribute] ? t(ATTRIBUTE_WORDS[attribute]) : attribute;
  return capture ? t("frequency.capture_field", { capture, field: word }) : word;
}

const LABEL_SETS = ["ud-v2", "spacy", "clearnlp", "penn", "unidic"];
/** `value` of `attribute` in plain words from `names`, the frequency meta's `value_names`, by the question page's rule (question-ui dependency.ts `valueName`); null for missing or identical glosses. */
export function valueName(names: TableMeta["value_names"], attribute: string, value: string, locale: Locale) {
  const entry = (v: string) => LABEL_SETS.map((set) => names?.[set]?.[attribute]?.[v]).find(Boolean);
  const found = entry(value) ?? (attribute === "dep.rel" && value.includes(":") ? entry(value.slice(0, value.indexOf(":"))) : undefined);
  const gloss = found?.[locale] ?? found?.en ?? null;
  return gloss === value ? null : gloss;
}

/** The plain-word names of a key entry's scalar fields whose values a label set names, such as 名詞 for `upos` NOUN. */
export function entryGlosses(group: EntryGroup, names: TableMeta["value_names"], locale: Locale) {
  if (group.kind !== "key") return [];
  return group.fields.flatMap((f) => (f.kind === "scalar" ? [valueName(names, f.name.replace(/^\$[^.]+\./, ""), f.value, locale)] : [])).filter(Boolean);
}

/** The fields under a multi-field entry: their capture names when every field is a capture's attribute, else their labels. */
export function entryFieldNames(fields: string[]) {
  const captures = fields.map((f) => /^\$([^.]+)\./.exec(f)?.[1]);
  return captures.every(Boolean) ? captures.join(" · ") : fields.map(keyFieldLabel).join(" · ");
}

/** A line's `left` or `right` text as HTML, with the role words its `bound` places on that side marked. Offsets count code points. */
export function contextHtml(text: string, bound: Bound[], side: Bound["side"]) {
  const chars = Array.from(text), marks = (bound ?? []).filter((b) => b.side === side).sort((a, b) => a.start - b.start);
  let html = "", at = 0;
  for (const { name, start, end } of marks) {
    if (start < at) continue;
    html += esc(chars.slice(at, start).join("")) + `<mark class="kb" title="${esc(name)}">${esc(chars.slice(start, end).join(""))}</mark>`;
    at = end;
  }
  return html + esc(chars.slice(at).join(""));
}
/** The question page address that runs `s.pattern` of `source` over `line`'s document and opens `line`'s occurrence; `back` is the frequency view address to return to. With `entry`, the address also carries the entry's `words`, `total` and `works`, its listed `lines` with their spans and their documents' `names`, and `at`, the index of `line`, so the question page lists those lines and steps through them. */
export function inspectHref(s: FrequencyState, line: Line, { source, analysis, fingerprint }: Identity, back: string, entry: Entry | null = null) {
  const occurrence = { pattern: s.pattern, sentence: line.sentence, document: line.document, roles: line.roles, analysis, fingerprint };
  let lines;
  if (entry) {
    const named = documentNames(entry.lines);
    const names: Record<number, string> = {};
    for (const row of entry.lines) {
      const label = named(row);
      if (label !== t("frequency.document", { id: row.document })) names[row.document] = label;
    }
    lines = {
      words: entry.words, total: entry.total, ...(entry.works != null ? { works: entry.works } : {}),
      at: entry.at, ...(Object.keys(names).length ? { names } : {}),
      lines: entry.lines.map(({ sentence, document, start, end, roles }) => ({ sentence, document, start, end, roles })),
    };
  }
  return `./#${new URLSearchParams({ fresh: "1", run: "1", corpus: s.corpus!, analysis, source, occurrence: JSON.stringify(occurrence), ...(lines ? { entry: JSON.stringify(lines) } : {}), return: back })}`;
}

const OPEN = "（([［「", CLOSE = "）)]］」";

function units(name: string) {
  const stack: {open: string; items: Unit[]}[] = [{open: "", items: []}];
  let cur = "";
  const flush = () => {
    if (cur) stack.at(-1)!.items.push(cur);
    cur = "";
  };
  for (let i = 0; i < name.length; i++) {
    const c = name[i];
    if (OPEN.includes(c)) {
      flush();
      stack.push({open: c, items: []});
    } else if (CLOSE.includes(c) && stack.length > 1) {
      flush();
      const group = stack.pop()!;
      stack.at(-1)!.items.push({ open: group.open, items: group.items, close: c });
    } else {
      cur += c;
      if (c === "." && name[i + 1] === " ") {
        cur += " ";
        i++;
        flush();
      } else if ("、・ 　".includes(c)) flush();
    }
  }
  flush();
  while (stack.length > 1) {
    const group = stack.pop()!;
    stack.at(-1)!.items.push(group.open, ...group.items);
  }
  return stack[0].items;
}
const unitText = (ns: Unit[]): string => ns.map((n) => (typeof n === "string" ? n : n.open + unitText(n.items) + n.close)).join("");
const trimEnd = (text: string) => text.replace(/[、・.,;:\s]+$/u, "");
function* tails(ns: Unit[]): Generator<string> {
  for (let k = ns.length - 1; k >= 1; k--) {
    const last = ns[k], head = unitText(ns.slice(0, k));
    if (typeof last !== "string") for (const inner of tails(last.items)) yield head + last.open + inner + last.close;
    yield `${trimEnd(head)}…`;
  }
}

/** Returns shorter labels longest first, replacing whole units with “…” and excluding forms whose retained prefix or suffix is shared by another name. */
export function labelForms(names: string[]) {
  return names.map((name, i) => {
    const ns = units(name), others = names.filter((_, j) => j !== i && names[j] !== name), out = [];
    for (let k = 1; k < ns.length; k++) {
      const right = unitText(ns.slice(k));
      if (!others.some((o) => o.endsWith(right))) out.push(`…${right}`);
    }
    for (const form of tails(ns)) {
      const left = form.slice(0, form.indexOf("…"));
      if (left && !others.some((o) => o.startsWith(left))) out.push(form);
    }
    return [...new Set(out)].sort((a, b) => b.length - a.length);
  });
}

export function mountFrequency(root: HTMLElement) {
  const $ = <T extends HTMLElement = HTMLElement>(sel: string) => root.querySelector<T>(sel)!;
  const sentenceEl = $("[data-fq-sentence]"), figuresEl = $("[data-fq-figures]"), clauseEl = $("[data-fq-clause]");
  const sourceEl = $("[data-fq-source]"), stateEl = $("[data-fq-state]"), tableEl = $("[data-fq-table]"), entryEl = $("[data-fq-entry]");
  let meta: TableMeta;
  let answer: Answer | null = null;
  let s = readState(location.hash), gen = 0, shown = 0;
  let editing = false;
  let queryMessage: (() => string) | null = null;
  const inflight = latestRequest(), paging = pager((message) => {
    queryMessage = () => message;
    stateEl.textContent = message;
  });
  let profile: (Profile & {entry: string | null}) | null = null;
  let lined: Lines | null = null;
  let plan: Record<string, {rows: number; more: boolean; lw: number}> = {};
  let preview: {id: string; key: string; controller: AbortController; timer?: number} | null = null;
  let previewed: string | null = null;
  let anchor: {key: string; lo: number; hi: number} | null = null;
  let lastEntry: string | null = null, depth = 0;

  const pair = () => countTablePair(meta, s);
  const dims = () => (pair() ? meta.dimensions[s.corpus!] ?? [] : []);
  const dim = (key: string) => dims().find((d) => d.key === key);
  const keyName = (key: string) => meta.labels?.[key]?.[currentLocale()] ?? fieldName(key);
  const shownKeys = () => picker.shownKeys(null);
  const picker = createConditionPicker<null>({
    sentence: sentenceEl,
    selection: () => s,
    dims,
    conds: () => s.w,
    keyName,
    label: (_scope, key) => key == null ? t("frequency.add_label") : keyName(key),
    anchor: (_scope, key) => sentenceEl.querySelector<HTMLElement>(`[data-b="${CSS.escape(key ?? "add")}"]`),
    commit: (_scope, key, w) => set({ w: { ...s.w, [key]: w } }),
    render: renderSentence,
  });

  function persist() {
    const entries = stateEntries(s);
    if (!hashHolds(location.hash, entries)) history.pushState(null, "", `#${new URLSearchParams(entries)}`);
  }

  function set(patch: Partial<FrequencyState>) {
    if ("where" in patch || "w" in patch || "pattern" in patch) s.comparison = null;
    Object.assign(s, patch);
    persist();
    load();
  }

  const blank = (role: string, inner: string, cls = "") => `<span class="blank${cls ? ` ${cls}` : ""}"><span class="role">${role}</span>${inner}</span>`;
  const role = (name: string, key = "") => `<span class="nm" data-name="${esc(key || name)}">${esc(name)}</span><span class="n" data-share="${esc(key)}"></span>`;

  function sentenceHtml() {
    const p = pair()!;
    const catalogs = catalogOptions(meta);
    const items = shownKeys().map((key) => {
      const d = dim(key)!, w = s.w[key];
      return {
        name: keyName(key),
        any: isAny(d, w),
        html: blank(role(keyName(key), key), `<button class="pick" data-b="${esc(key)}" aria-haspopup="dialog" aria-controls="condition-picker" aria-expanded="${picker.isOpen(key, null)}">${esc(conditionText(d, w, keyName(key)))}</button>`),
      };
    });
    const roles = { pattern: t("views.role_pattern"), catalog: t("views.role_catalog"), order: t("frequency.role_order"), filter: t("frequency.role_filter") };
    const documents = scopeDocuments(items);
    const scope = s.where != null ? esc(t("frequency.raw_scope")) : documents && phrase("frequency.scope_from", { documents });
    const free = s.where == null && shownKeys().length < dims().length;
    return (
      phrase(scope ? "frequency.sentence_scoped" : "frequency.sentence", {
        pattern: blank(role(roles.pattern), select("pattern", roles.pattern, p.patterns.map((x) => [x.name, x.name]), s.pattern), "lead"),
        catalog: blank(role(roles.catalog), select("catalog", roles.catalog, catalogs, `${s.corpus}\n${s.catalog}`)),
        scope,
        order: blank(role(roles.order), select("sort", roles.order, SORTS.map(([value, key]) => [value, t(key)]), s.sort)),
        filter: blank(role(roles.filter, "filter"), `<input data-b="q" type="search" placeholder="${esc(t("frequency.placeholder"))}" aria-label="${esc(roles.filter)}" value="${esc(s.q)}">`),
        stop: fullStop(),
      }) + keyFieldsHtml() + (free ? `<button class="add" data-b="add" aria-haspopup="dialog" aria-controls="condition-picker" aria-expanded="${picker.isOpen(null, null)}" aria-label="${esc(t("frequency.add_label"))}">${esc(t("views.add"))}</button>` : "")
    );
  }

  const keyFields = () => pair()?.patterns.find((x) => x.name === s.pattern)?.key_fields ?? [];
  const keyEquals = () => Object.fromEntries(Object.entries(s.k).filter(([, v]) => v !== ""));
  /** One exact-match input per field of the pattern's compound key. */
  function keyFieldsHtml() {
    const fields = keyFields();
    if (fields.length < 2) return "";
    const label = t("frequency.key_equals");
    return `<span class="fq-key" role="group" aria-label="${esc(label)}"><span class="fq-key-label">${esc(label)}</span>${fields.map((f) => `<label title="${esc(f)}"><span>${esc(keyFieldLabel(f))} =</span><input data-k="${esc(f)}" aria-label="${esc(t("frequency.key_field", { field: keyFieldLabel(f) }))}" type="search" size="6" value="${esc(s.k[f] ?? "")}" placeholder="${esc(t("frequency.key_any"))}"></label>`).join("")}</span>`;
  }

  function renderSentence() {
    redrawKeepingFocus(sentenceEl, (held) => (held.dataset.b ? `[data-b="${CSS.escape(held.dataset.b)}"]` : null), () => (sentenceEl.innerHTML = sentenceHtml()));
    annotate();
  }

  function annotate() {
    for (const n of sentenceEl.querySelectorAll<HTMLElement>(".role .n")) {
      const key = n.dataset.share, roleEl = n.parentElement!, pick = roleEl.parentElement!.querySelector<HTMLElement>(".pick, input");
      let kept = null, title = null;
      if (answer && key === "filter" && s.q) {
        const p = pctOf(answer.matching, answer.entries);
        kept = p;
        title = t("frequency.keeps_entries", { kept: num(answer.matching), of: num(answer.entries), pct: p });
        pick?.style.setProperty("--kept", `${answer.entries ? (answer.matching / answer.entries) * 100 : 0}%`);
      } else if (answer && key && answer.kept[key]) {
        const k = answer.kept[key], p = pctOf(k.kept, k.of);
        kept = p;
        title = t("frequency.keeps", { kept: num(k.kept), of: num(k.of), pct: p });
        if (s.w[key]?.m === "out" && k.excluded_missing_field_documents) {
          const n = num(k.excluded_missing_field_documents);
          title += ` ${t(n === "1" ? "frequency.missing_field_one" : "frequency.missing_field_other", { n, key: keyName(key) })}`;
        }
        pick?.style.setProperty("--kept", `${k.of ? (k.kept / k.of) * 100 : 0}%`);
      } else pick?.style.removeProperty("--kept");
      n.textContent = kept == null ? "" : `${kept}%`;
      if (title) roleEl.dataset.full = title;
      else delete roleEl.dataset.full;
    }
    fitRoles(sentenceEl);
  }

  function renderFigures() {
    if (!answer || entering()) figuresEl.textContent = "";
    else if (answer.subset) figuresEl.textContent = t("frequency.subset_figures", { key: Object.entries(keyEquals()).map(([f, v]) => `${keyFieldLabel(f)} = ${v}`).join(", "), entries: num(answer.subset.entries), occurrences: num(answer.subset.occurrences), works: num(answer.subset.works), total: num(answer.occurrences), documents: num(answer.documents_admitted) });
    else figuresEl.textContent = t("frequency.figures", { entries: num(answer.entries), occurrences: num(answer.occurrences), documents: num(answer.documents_admitted) });
  }

  function renderClause() {
    const params = new URLSearchParams(stateEntries(s));
    const saved = new URLSearchParams(s.comparison ?? "");
    const original = saved.get("corpus") === s.corpus && saved.get("catalog") === s.catalog && saved.get("pattern") === s.pattern;
    tableLinks(root, pair(), s.pattern, answer?.clause, original ? saved : params);
    if (editing) {
      clauseEl.innerHTML = `<div class="edit"><textarea data-c="text" aria-label="--where" spellcheck="false">${esc(s.where ?? answer?.clause ?? "")}</textarea><div class="actions"><button data-c="apply">${esc(t("views.apply"))}</button><button data-c="cancel">${esc(t("views.cancel"))}</button></div></div>`;
      return;
    }
    const source = entering() ? profile : answer;
    if (!source && s.where == null) {
      clauseEl.innerHTML = "";
      return;
    }
    const recompute = entering() ? undefined : answer?.recompute_command;
    const command = recompute || source?.command || "";
    const reuse = recompute && source?.command ? `<button data-c="copy-table">${esc(t("views.copy_table"))}</button>` : "";
    const where = source?.clause ?? s.where ?? "";
    const code = command
      ? (() => {
          const at = where ? command.indexOf(" --where ") : -1;
          if (at < 0) return esc(command);
          const end = command.indexOf(" --corpus ", at);
          return `${esc(command.slice(0, at))}<span class="where">${esc(command.slice(at, end))}</span>${esc(command.slice(end))}`;
        })()
      : esc(where);
    const actions = `<button data-c="edit">${esc(t("frequency.edit"))}</button>${s.where != null ? `<button data-c="blanks">${esc(t("views.use_controls"))}</button>` : ""}`;
    clauseEl.innerHTML = command
      ? `<p class="fq-cli-label">${esc(t("frequency.cli"))}</p><div class="clause"><code data-c="code">${code}</code><button data-c="copy">${esc(t("views.copy"))}</button>${reuse}</div>${source ? `<p>${esc(t(recompute ? "views.recompute_context" : "views.command_context"))}</p>` : ""}<div class="clause">${actions}</div>`
      : `<div class="clause"><code data-c="code">${code}</code>${actions}</div>${source ? `<p>${esc(t("views.command_unavailable"))}</p>` : ""}`;
  }
  const machineryEl = $<HTMLDetailsElement>("[data-fq-machinery]");
  const openMachinery = () => {
    if ((editing || s.where != null) && !machineryEl.open) machineryEl.open = true;
  };
  clauseEl.addEventListener("click", async (e) => {
    const button = (e.target as Element).closest<HTMLElement>("[data-c]");
    if (!button) return;
    const c = button.dataset.c;
    if (c === "copy" || c === "copy-table") {
      const code = clauseEl.querySelector<HTMLElement>("[data-c=code]")!;
      await copyCommand(button, code, (entering() ? profile : answer)?.command);
    } else if (c === "edit") {
      editing = true;
      renderClause();
      openMachinery();
      clauseEl.querySelector("textarea")!.focus();
    } else if (c === "cancel") {
      editing = false;
      renderClause();
      clauseEl.querySelector<HTMLElement>("[data-c=edit]")?.focus();
    } else if (c === "apply") {
      const text = clauseEl.querySelector("textarea")!.value.trim();
      editing = false;
      set({ where: text || null, w: {} });
    } else if (c === "blanks") set({ where: null });
  });

  function renderSource() {
    const p = pair(), pattern = p?.patterns.find((x) => x.name === s.pattern);
    if (!pattern || !p) {
      sourceEl.innerHTML = "";
      return;
    }
    sourceEl.innerHTML = `${pattern.source ? `<pre>${esc(pattern.source)}</pre>` : ""}${p.workbench ? `<a href="${esc(p.workbench)}">${esc(t("frequency.workbench"))}</a>` : ""}`;
  }

  const keyNames = (group: EntryGroup) => (group.kind === "key" && group.fields.length > 1 ? group.fields.map((f) => f.name) : null);
  const namesHtml = (names: string[] | null) => (names ? `<small title="${esc(names.join(" "))}">${esc(entryFieldNames(names))}</small>` : "");
  const glossHtml = (group: EntryGroup) => {
    const glosses = entryGlosses(group, meta.value_names, currentLocale());
    return glosses.length ? `<small class="gloss">${esc(glosses.join(" · "))}</small>` : "";
  };
  function rowHtml(r: Row, i: number, answer: Answer) {
    const docs = answer.documents_admitted, tokens = answer.tokens_admitted;
    const share = docs ? r.works / docs : 0;
    const pm = tokens ? (r.count * 1e6) / tokens : 0;
    const subset = answer.subset ? `<td class="fig r" title="${esc(`${num(r.count)} / ${num(answer.subset.occurrences)}`)}">${answer.subset.occurrences ? ((r.count / answer.subset.occurrences) * 100).toFixed(1) : "0.0"}%</td>` : "";
    return `<tr data-i="${i}"><td class="fig r">${num(r.rank)}</td><td class="entry-cell"><button class="open-entry" data-i="${i}">${esc(r.text)}</button>${glossHtml(r.group)}</td><td class="fig r"><b>${num(r.count)}</b></td>${subset}<td class="fig r">${num(r.works)}</td><td class="spread" title="${share > 0 && share < 0.001 ? "&lt;0.1" : (share * 100).toFixed(1)}%"><span><i style="width:${Math.max(1, share * 100).toFixed(1)}%"></i></span></td><td class="fig r pm" data-v="${pm}"></td></tr>`;
  }
  /** The table's terms, explained in a disclosure under it: the exact-value fields when the key has them, the field names `names`, and the two rate columns. */
  function legend(names: string[] | null) {
    const details = document.createElement("details");
    details.className = "fq-legend";
    const terms = [
      ...(keyFields().length > 1 ? [[t("frequency.key_equals"), "frequency.legend_exact"]] : []),
      ...(names ? [[entryFieldNames(names), "frequency.legend_names"]] : []),
      [t("frequency.head_share"), "frequency.legend_share"],
      [t("frequency.head_per_million"), "frequency.legend_per_million"],
    ];
    details.innerHTML = `<summary>${esc(t("frequency.legend"))}</summary><dl>${terms.map(([term, key]) => `<dt>${esc(term)}</dt><dd>${esc(t(key))}</dd>`).join("")}</dl>`;
    return details;
  }
  function alignColumn(cells: HTMLElement[]) {
    const xs = cells.map((c) => Number(c.dataset.v)), digits = places(xs);
    cells.forEach((c, i) => (c.textContent = fixed(xs[i], digits)));
  }
  function renderTable() {
    tableEl.hidden = entering();
    if (!answer || entering()) {
      tableEl.innerHTML = "";
      return;
    }
    if (!answer.rows.length) {
      tableEl.innerHTML =
        answer.subset && answer.occurrences
          ? `<p class="fq-empty">${esc(t("frequency.no_key_match"))}</p><p class="fq-empty">${esc(t("frequency.no_key_match_hint"))}</p><p><button type="button" class="fq-clear-keys" data-clear-keys>${esc(t("frequency.clear_keys"))}</button></p>`
          : `<p class="fq-empty">${esc(s.q && answer.occurrences ? t("frequency.no_match", { q: s.q }) : t("frequency.empty"))}</p>`;
      return;
    }
    const result = answer;
    const heads = answer.subset ? [...HEADS.slice(0, 3), "frequency.head_subset_share", ...HEADS.slice(3)] : HEADS;
    const names = keyNames(answer.rows[0].group);
    const entryNames = names ? ` <small class="entry-names" title="${esc(names.join(" "))}">${esc(entryFieldNames(names))}</small>` : "";
    tableEl.innerHTML = `<table class="freq"><thead><tr>${heads.map((h) => `<th class="${HEAD_CLASS[h] ?? "r"}">${esc(t(h))}${h === "views.head_entry" ? entryNames : ""}</th>`).join("")}</tr></thead><tbody>${answer.rows.map((r, i) => rowHtml(r, i, result)).join("")}</tbody></table><button class="more"${shown >= answer.matching ? " hidden" : ""}${paging.pending ? " disabled" : ""}>${esc(t("views.more", { n: PAGE }))}</button>`;
    tableEl.querySelector("table.freq")!.after(legend(names));
    alignColumn([...tableEl.querySelectorAll<HTMLElement>("td.pm")]);
    if (lastEntry) {
      const i = answer.rows.findIndex((r) => JSON.stringify(r.group) === lastEntry);
      lastEntry = null;
      tableEl.querySelector<HTMLButtonElement>(`button[data-i="${i}"]`)?.focus();
    }
  }
  tableEl.addEventListener("click", async (e) => {
    if ((e.target as Element).closest<HTMLElement>("[data-clear-keys]")) {
      set({ k: {}, entry: null });
      return;
    }
    const row = (e.target as Element).closest<HTMLElement>("tr[data-i]");
    if (row && answer) {
      depth = shown;
      set({ entry: JSON.stringify(answer.rows[Number(row.dataset.i)].group) });
      return;
    }
    const button = (e.target as Element).closest<HTMLButtonElement>(".more");
    if (!button || !answer) return;
    button.disabled = true;
    const into = answer;
    await paging.next(
      (signal) => api<Reply<Answer>>("frequency", { ...params(), offset: shown }, signal),
      () => into === answer,
      (more) => {
        into.rows.push(...more.rows);
        shown = into.rows.length;
      },
      renderTable,
    );
  });

  sentenceEl.addEventListener("change", (e) => {
    if (!(e.target instanceof HTMLSelectElement)) return;
    const b = e.target.dataset.b;
    if (b === "catalog") {
      const [corpus, catalog] = e.target.value.split("\n");
      set({ corpus, catalog, pattern: null, w: corpus === s.corpus ? s.w : {}, q: "", k: {}, entry: null });
    } else if (b === "pattern") set({ pattern: e.target.value, k: {}, entry: null });
    else if (b === "sort") set({ sort: e.target.value });
  });
  let typing: number | undefined;
  sentenceEl.addEventListener("input", (e) => {
    if (!(e.target instanceof HTMLInputElement)) return;
    const field = e.target.dataset.k;
    if (field != null) {
      const k = { ...s.k };
      if (e.target.value) k[field] = e.target.value;
      else delete k[field];
      s.k = k;
    } else if (e.target.dataset.b === "q") s.q = e.target.value;
    else return;
    clearTimeout(typing);
    typing = setTimeout(() => {
      persist();
      load({ keepSentence: true });
    }, 220);
  });
  sentenceEl.addEventListener("click", (e) => {
    const b = (e.target as Element).closest<HTMLElement>("button[data-b]")?.dataset.b;
    if (!b) return;
    e.stopPropagation();
    if (picker.isOpen(b === "add" ? null : b, null)) return picker.close();
    picker.open(b === "add" ? null : b, null);
  });
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || document.querySelector("dialog:modal")) return;
    if (picker.opened) picker.close();
    else if (entering() && !editing && !(e.target as Element).closest?.<HTMLElement>("input, textarea, select")) leaveEntry();
  });
  addEventListener("resize", () => {
    fitRoles(sentenceEl);
    picker.refresh();
  });

  const entering = () => s.entry != null;
  const groupWords = (g: EntryGroup) => (g.kind === "key" ? g.fields.map((f) => (f.kind === "list" ? f.values.join(",") : f.value)) : [g.value]);
  const groupText = (g: EntryGroup) => groupWords(g).join(" ");
  const valueName = (v: string | null) => v ?? t("frequency.no_value");
  const ems = (text: string) => [...text].reduce((w, c) => w + (c.charCodeAt(0) > 0x2e7f ? 1 : 0.6), 0);
  const barsOf = (c: Categorical) => [...c.bars, ...(c.none ? [{ ...c.none, value: null }] : [])];
  const span = (x: Column) => (String(x.lo) === String(x.hi) ? String(x.lo) : `${x.lo}–${x.hi}`);
  const entryParams = (w: Conditions) => ({ corpus: s.corpus, catalog: s.catalog, pattern: s.pattern, entry: s.entry, where: s.where, w: s.where == null ? encodedConditions(w) : undefined });
  const opened = new Set<string>();
  let readout: {key: string; v: string | null; lo: string | null} | null = null;

  function planOf(p: Profile) {
    return Object.fromEntries(
      p.charts.filter(c => c.kind === "categorical").map((c) => [c.key, { rows: barsOf(c).length, more: c.distinct > c.bars.length, lw: Math.max(2, ...barsOf(c).map((b) => ems(valueName(b.value)))) }]),
    );
  }
  function admits(key: string): (v: string | null) => boolean {
    const w = s.w[key];
    if (!w?.v?.length) return () => false;
    const selected = w.v;
    return v => v != null && (w.m === "out" ? !selected.includes(v) : selected.includes(v));
  }
  function barsHtml(c: Categorical) {
    const rows = plan[c.key] ?? { rows: 0, more: false, lw: 2 }, admitted = admits(c.key);
    const all = barsOf(c).slice(0, rows.rows), max = Math.max(1, ...all.map((b) => b.count));
    const forms = labelForms(all.map((b) => valueName(b.value)));
    const bar = (b: Bar, i: number) => {
      const name = valueName(b.value), none = b.value == null;
      return `<li><button data-bar data-v="${none ? "" : esc(b.value)}"${none ? " data-none" : ""} aria-pressed="${admitted(b.value)}" aria-label="${esc(readoutText(name, b))}"><span class="name${none ? " none" : ""}" data-full="${esc(name)}" data-forms="${esc(JSON.stringify(forms[i]))}" aria-hidden="true"><span>${esc(name)}</span></span><span class="b"><i style="width:${((b.count / max) * 100).toFixed(1)}%"></i></span><span class="v" aria-hidden="true">${num(b.count)}</span></button></li>`;
    };
    const pad = '<li class="pad" aria-hidden="true"><span>&nbsp;</span></li>'.repeat(Math.max(0, rows.rows - all.length));
    const more = rows.more ? `<p class="fq-more-values">${c.distinct > c.bars.length ? esc(t("frequency.more_values", { n: num(c.distinct - c.bars.length) })) : "&nbsp;"}</p>` : "";
    return `<ol class="fq-bars" style="--lw:${Math.min(rows.lw, 14).toFixed(1)}em">${all.map(bar).join("")}${pad}</ol>${more}`;
  }
  const insideRange = (w: Condition, { lo, hi }: Column) =>
    w?.m === "range" && (w.lo != null || w.hi != null)
    && (w.lo == null || Number(lo) >= w.lo) && (w.hi == null || Number(hi) <= w.hi);
  function columnsHtml(c: RangeChart) {
    const d = dim(c.key), w = s.w[c.key], max = Math.max(1, ...c.columns.map((x) => x.count));
    const columns = c.columns
      .map((x) => (x.lo == null ? '<span class="gap"></span>' : `<button data-col data-lo="${esc(x.lo)}" data-hi="${esc(x.hi)}" aria-pressed="${insideRange(w, x)}" aria-label="${esc(readoutText(span(x), x))}"><i style="height:${((x.count / max) * 100).toFixed(1)}%"></i></button>`))
      .join("");
    const none = c.none ? readoutText(t("frequency.no_value"), c.none) : "";
    return `<div class="fq-columns${c.columns.length > 60 ? " dense" : ""}">${columns}</div><div class="fq-axis" aria-hidden="true"><span>${d?.kind === "range" ? tick(d.min) : ""}</span><span>${d?.kind === "range" ? tick(d.max) : ""}</span></div><p class="fq-none">${none ? esc(none) : "&nbsp;"}</p>`;
  }
  const tick = (n: number) => (Number.isInteger(n) && Math.abs(n) < 10000 ? String(n) : num(n));
  const bodyHtml = (c: Chart) => (c.kind === "categorical" ? barsHtml(c) : columnsHtml(c));
  function chartTable(c: Chart) {
    const w = s.w[c.key];
    const row = (label: string, { count, works }: Figures) => `<tr><td>${label}</td><td class="r">${num(count)}</td><td class="r">${num(works)}</td></tr>`;
    const rows = c.kind === "categorical"
      ? barsOf(c).map((b) => row(esc(valueName(b.value)), b))
      : c.columns.filter((x) => x.lo != null).map((x) =>
        row(`<button type="button" data-table-col data-lo="${esc(x.lo)}" data-hi="${esc(x.hi)}" aria-pressed="${insideRange(w, x)}" aria-label="${esc(readoutText(span(x), x))}">${esc(span(x))}</button>`, x),
      ).concat(c.none ? [row(esc(t("frequency.no_value")), c.none)] : []);
    return `<table><thead><tr>${TABLE_HEADS.map((h, i) => `<th${i ? ' class="r"' : ""}>${esc(t(h))}</th>`).join("")}</tr></thead><tbody>${rows.join("")}</tbody></table>`;
  }
  const chartHtml = (c: Chart) =>
    `<figure class="fq-chart" data-key="${esc(c.key)}"><figcaption>${esc(keyName(c.key))}</figcaption>${dims().some(d => d.key === c.key && d.kind === "categorical" && d.list) ? `<p class="fq-multivalue-note">${esc(t("frequency.multivalue_note"))}</p>` : ""}<p class="fq-readout" data-readout aria-live="polite">&nbsp;</p><div class="fq-chart-body" data-body>${bodyHtml(c)}</div><details${opened.has(c.key) ? " open" : ""}><summary>${esc(t(c.kind === "range" ? "frequency.range_table" : "frequency.as_table"))}</summary>${chartTable(c)}</details></figure>`;

  const lineHtml = (st: ListedLines) => {
    const named = documentNames(st.lines);
    const source = pair()?.source, back = `frequencies#${new URLSearchParams(stateEntries({ ...s, read: null, scope: null }))}`;
    const identity = source && st.analysis_identity && st.catalog_fingerprint
      ? { source, analysis: st.analysis_identity, fingerprint: st.catalog_fingerprint } : null;
    return (l: Line, i: number) =>
      `<li data-i="${i}" data-sentence="${l.sentence}" data-start="${l.start}" data-end="${l.end}"><span class="kl"><span>${contextHtml(l.left, l.bound, "left")}</span></span><span class="kr"><button type="button" class="kn" aria-haspopup="dialog">${esc(l.node)}</button>${contextHtml(l.right, l.bound, "right")}</span><span class="src"><span title="${esc(t("frequency.document", { id: l.document }))}">${esc(named(l))}</span>${identity && l.roles ? ` <a class="fq-inspect" href="${esc(inspectHref(s, l, identity, back))}" aria-label="${esc(t("frequency.inspect_line", { n: i + 1, work: named(l) }))}">${esc(t("frequency.inspect"))}</a>` : ""}</span></li>`;
  };
  function linesHtml(st: ListedLines, previewing: boolean) {
    return `<h3>${esc(t("frequency.lines"))} <span class="count">${esc(t("frequency.lines_shown", { n: num(st.lines.length), of: num(st.total) }))}</span></h3>${st.total ? "" : `<p class="fq-empty">${esc(t("frequency.empty"))}</p>`}<ol class="fq-kwic">${st.lines.map(lineHtml(st)).join("")}</ol><button class="more" data-e="more"${previewing || st.lines.length >= st.total ? " hidden" : ""}${paging.pending ? " disabled" : ""}>${esc(t("views.more", { n: LINES }))}</button>`;
  }
  function figuresText(p: Figures) {
    const o = num(p.count), d = num(p.works);
    return t("frequency.entry_figures", {
      occurrences: t(o === "1" ? "frequency.occurrences_one" : "frequency.occurrences_other", { n: o }),
      documents: t(d === "1" ? "frequency.documents_one" : "frequency.documents_other", { n: d }),
    });
  }
  const readoutText = (name: string, p: Figures) => t("frequency.readout", { name, figures: figuresText(p) });

  function fitLabels(scope = entryEl) {
    const names = [...scope.querySelectorAll<HTMLElement>(".fq-bars .name")];
    for (const n of names) {
      n.classList.remove("cut");
      n.firstElementChild!.textContent = n.dataset.full!;
    }
    const over = names.filter((n) => n.firstElementChild!.scrollWidth > n.firstElementChild!.clientWidth);
    for (const n of over) {
      const shown = n.firstElementChild!, all: string[] = JSON.parse(n.dataset.forms!);
      const fit = all.find((form) => {
        shown.textContent = form;
        return shown.scrollWidth <= shown.clientWidth;
      });
      if (fit === undefined) {
        shown.textContent = all.at(-1) ?? n.dataset.full!;
        n.classList.add("cut");
      }
    }
  }
  new ResizeObserver(() => fitLabels()).observe(entryEl);

  function showReadout() {
    if (!readout) return;
    const chart = entryEl.querySelector<HTMLElement>(`.fq-chart[data-key="${CSS.escape(readout.key)}"]`);
    const bar = chart?.querySelector(readout.v != null ? `[data-bar][data-v="${CSS.escape(readout.v)}"]` : readout.lo != null ? `[data-col][data-lo="${CSS.escape(readout.lo)}"]` : "[data-none]");
    if (bar && chart) chart.querySelector("[data-readout]")!.textContent = bar.getAttribute("aria-label");
  }

  function renderEntry(failure = "") {
    entryEl.hidden = !entering();
    entryEl.classList.remove("previewing");
    painted.clear();
    if (!entering()) {
      entryEl.innerHTML = "";
      return;
    }
    if (failure || !profile || !lined) {
      entryEl.innerHTML = failure ? `<p class="fq-state">${esc(failure)}</p>` : "";
      return;
    }
    const back = new URLSearchParams(stateEntries({ ...s, entry: null }));
    const focused = document.activeElement?.closest<HTMLElement>("[data-bar], [data-col], [data-table-col]");
    const at = focused && entryEl.contains(focused) ? [focused.closest<HTMLElement>(".fq-chart")!.dataset.key!, focused.dataset.v ?? null, focused.dataset.lo ?? null, focused.hasAttribute("data-table-col")] as const : null;
    plan = planOf(profile);
    const names = keyNames(profile.group);
    entryEl.innerHTML = `<a class="fq-back" href="#${esc(back)}" data-e="back"><span aria-hidden="true">← </span>${phrase("frequency.back", { pattern: `<b>${esc(s.pattern)}</b>`, catalog: esc(s.catalog) })}</a>
      <h2 class="fq-entry-name" tabindex="-1">${esc(groupText(profile.group))}${glossHtml(profile.group)}${namesHtml(names)}</h2>
      <p class="fq-entry-figures" data-e="figures">${esc(figuresText(profile))}</p>
      <div class="fq-profile" data-e="profile">${profile.charts.map(chartHtml).join("")}</div>
      <section class="fq-lines" data-e="lines">${linesHtml(lined, false)}</section>`;
    if (s.where != null) entryEl.querySelectorAll<HTMLButtonElement>(".fq-chart button").forEach(button => button.disabled = true);
    fitLabels();
    showReadout();
    if (at) {
      const chart = entryEl.querySelector<HTMLElement>(`.fq-chart[data-key="${CSS.escape(at[0])}"]`);
      const sel = at[1] != null ? `[data-bar][data-v="${CSS.escape(at[1])}"]` : `[${at[3] ? "data-table-col" : "data-col"}][data-lo="${CSS.escape(at[2]!)}"]`;
      chart?.querySelector<HTMLElement>(sel)?.focus({ preventScroll: true });
    }
  }

  async function loadEntry(mine: number, signal: AbortSignal) {
    entryEl.setAttribute("aria-busy", "true");
    const arriving = profile?.entry !== s.entry;
    if (arriving) {
      profile = null;
      lined = null;
      readout = null;
      opened.clear();
      entryEl.innerHTML = "";
    }
    let p, l;
    try {
      [p, l] = await Promise.all([api<Reply<Profile>>("frequency/profile", entryParams(s.w), signal), api<Reply<Lines>>("frequency/lines", { ...entryParams(s.w), limit: LINES }, signal)]);
    } catch (error) {
      if (mine === gen) {
        renderEntry(error instanceof Error ? error.message : String(error));
        entryEl.removeAttribute("aria-busy");
      }
      return;
    }
    if (mine !== gen) return;
    cancelPreview();
    preview = null;
    previewed = null;
    if (p.status !== "ok" || l.status !== "ok") {
      const bad = p.status !== "ok" ? p : l;
      profile = null;
      lined = null;
      renderEntry(bad.status === "unsupported" ? reasonText(bad) : t("views.unavailable", { catalog: s.catalog, corpus: s.corpus }));
    } else {
      profile = { ...p, entry: s.entry };
      lined = { total: l.total, lines: l.lines, analysis_identity: l.analysis_identity, catalog_fingerprint: l.catalog_fingerprint };
      renderEntry();
      if (arriving && !entryEl.contains(document.activeElement)) entryEl.querySelector<HTMLElement>(".fq-entry-name")?.focus();
    }
    renderClause();
    entryEl.removeAttribute("aria-busy");
  }

  const painted = new Set<string>();
  function paintChart(c: Chart) {
    const body = entryEl.querySelector<HTMLElement>(`.fq-chart[data-key="${CSS.escape(c.key)}"] [data-body]`);
    if (!body) return;
    const f = document.activeElement;
    const at = f instanceof HTMLElement && body.contains(f) ? [f.hasAttribute("data-none"), f.dataset.v, f.dataset.lo] as const : null;
    body.innerHTML = bodyHtml(c);
    fitLabels(body);
    if (at) body.querySelector<HTMLElement>(at[0] ? "[data-none]" : at[1] != null ? `[data-bar][data-v="${CSS.escape(at[1])}"]` : `[data-col][data-lo="${CSS.escape(at[2]!)}"]`)?.focus({ preventScroll: true });
  }
  const committedChart = (key: string) => profile?.charts.find((c) => c.key === key);

  function startPreview(key: string, w: Condition) {
    if (!lined) return;
    const id = JSON.stringify([key, w]);
    if (preview?.id === id) return;
    if (JSON.stringify(s.w[key] ?? null) === JSON.stringify(w)) return endPreview();
    const linesEl = entryEl.querySelector<HTMLElement>("[data-e=lines]");
    if (!preview && linesEl) linesEl.style.minHeight = `${linesEl.offsetHeight}px`;
    cancelPreview();
    const controller = new AbortController();
    preview = { id, key, controller };
    const original = committedChart(key);
    if (painted.delete(key) && original) {
      paintChart(original);
      showReadout();
    }
    const mine = gen, cond = { ...s.w, [key]: w }, keep = lined.lines.length, signal = controller.signal;
    preview.timer = setTimeout(() => Promise.all([api<Reply<Profile>>("frequency/profile", entryParams(cond), signal), keep ? api<Reply<Lines>>("frequency/lines", { ...entryParams(cond), limit: keep }, signal) : null]).then(
      ([p, l]) => {
        if (mine !== gen || preview?.id !== id || p.status !== "ok" || (l && l.status !== "ok")) return;
        previewed = id;
        for (const c of p.charts) {
          if (c.key === key) continue;
          paintChart(c);
          painted.add(c.key);
        }
        entryEl.querySelector("[data-e=figures]")!.textContent = figuresText(p);
        if (linesEl) linesEl.innerHTML = linesHtml({ total: p.count, lines: l?.lines.slice(0, keep) ?? [] }, true);
        entryEl.classList.add("previewing");
      },
      () => {},
    ), REST);
  }
  function cancelPreview() {
    clearTimeout(preview?.timer);
    preview?.controller.abort();
  }
  function endPreview() {
    if (!preview) return;
    const shown = previewed;
    cancelPreview();
    preview = null;
    previewed = null;
    entryEl.classList.remove("previewing");
    const linesEl = entryEl.querySelector<HTMLElement>("[data-e=lines]");
    if (shown && profile && lined) {
      for (const key of painted) {
        const original = committedChart(key);
        if (original) paintChart(original);
      }
      entryEl.querySelector("[data-e=figures]")!.textContent = figuresText(profile);
      if (linesEl) linesEl.innerHTML = linesHtml(lined, false);
    }
    painted.clear();
    if (linesEl) linesEl.style.minHeight = "";
  }
  const remember = (b: HTMLElement) => (readout = { key: b.closest<HTMLElement>(".fq-chart")!.dataset.key!, v: b.hasAttribute("data-none") ? null : b.dataset.v ?? null, lo: b.dataset.lo ?? null });
  function point(b: HTMLElement) {
    const key = b.closest<HTMLElement>(".fq-chart")!.dataset.key!;
    remember(b);
    for (const el of entryEl.querySelectorAll("[data-readout]")) el.innerHTML = "&nbsp;";
    showReadout();
    if (b.hasAttribute("data-none")) endPreview();
    else if (b.hasAttribute("data-bar")) startPreview(key, { m: "in", v: [b.dataset.v!] });
    else startPreview(key, { m: "range", lo: Number(b.dataset.lo), hi: Number(b.dataset.hi) });
  }
  const pointed = (e: Event) => (e.target as Element).closest?.<HTMLElement>("[data-bar], [data-col]");
  entryEl.addEventListener("pointerover", (e) => {
    const b = pointed(e);
    if (b) point(b);
    else if (!(e.target as Element).closest?.<HTMLElement>("[data-body]") && !entryEl.querySelector("[data-e=profile]")?.contains(document.activeElement)) endPreview();
  });
  entryEl.addEventListener("pointerleave", () => {
    if (!entryEl.querySelector("[data-e=profile]")?.contains(document.activeElement)) endPreview();
  });
  entryEl.addEventListener("focusin", (e) => {
    const b = pointed(e);
    if (b) point(b);
  });
  entryEl.addEventListener("focusout", (e) => {
    const profileEl = entryEl.querySelector("[data-e=profile]");
    if (!profileEl?.contains(e.relatedTarget as Node | null) && !profileEl?.matches(":hover")) endPreview();
  });
  entryEl.addEventListener("keydown", (e) => {
    const b = pointed(e);
    if (!b || !["ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight"].includes(e.key)) return;
    const all = [...b.closest("[data-body]")!.querySelectorAll<HTMLElement>("[data-bar], [data-col]")], i = all.indexOf(b);
    all[Math.max(0, Math.min(all.length - 1, i + (e.key === "ArrowDown" || e.key === "ArrowRight" ? 1 : -1)))].focus();
    e.preventDefault();
  });
  entryEl.addEventListener("toggle", (e) => {
    if (!(e.target instanceof HTMLDetailsElement)) return;
    const key = e.target.closest<HTMLElement>(".fq-chart")?.dataset.key;
    if (key) e.target.open ? opened.add(key) : opened.delete(key);
  }, true);
  // The reader shows a line's occurrence in its document. `read` names the
  // occurrence as `sentence.start.end` and `scope` its paragraph scope, so
  // the address reopens the reader; opening from a line adds a history entry,
  // which Back removes. The lines stay drawn behind the modal dialog, which
  // keeps their scroll and pages; closing it focuses the line it was opened
  // from.
  const readerEl = $<HTMLDialogElement>("[data-fq-reader]"), readerBody = readerEl.querySelector<HTMLElement>(".reading-body")!;
  let shownLine: ReturnType<typeof readingTarget> = null;
  function showReader() {
    const target = readingTarget(s.read, s.scope);
    if (!target || !s.corpus) return;
    shownLine = target;
    readerEl.querySelector("[data-fq-reader-title]")!.textContent = t("frequency.reader_title");
    readerEl.querySelector("[data-fq-return]")!.textContent = `← ${t("frequency.reader_return")}`;
    readerBody.innerHTML = `<p>${esc(t("frequency.reader_loading"))}</p>`;
    if (!readerEl.open) readerEl.showModal();
    loadReading(readerBody, s.corpus, target);
  }
  const reader = readerHistory<HTMLElement>(history, line => {
    const { sentence, start, end } = line.dataset;
    s.read = `${sentence}.${start}.${end}`;
    s.scope = null;
    return `#${new URLSearchParams(stateEntries(s))}`;
  }, showReader);
  readerBody.addEventListener("htmx:beforeRequest", (e) => {
    const scope = readingScope(e);
    if (!scope || !s.read) return;
    s.scope = scope === "paragraph" ? scope : null;
    history.replaceState(history.state, "", `#${new URLSearchParams(stateEntries(s))}`);
  });
  readerEl.querySelector("[data-fq-return]")!.addEventListener("click", () => readerEl.close());
  readerEl.addEventListener("close", () => {
    if (readerEl.open) return;
    clearReading(readerBody);
    if (s.read != null) {
      s.read = null;
      s.scope = null;
      reader.close(`#${new URLSearchParams(stateEntries(s))}`);
    }
    if (!shownLine) return;
    const { sentence, start, end } = shownLine;
    shownLine = null;
    entryEl.querySelector<HTMLElement>(`.fq-kwic li[data-sentence="${sentence}"][data-start="${start}"][data-end="${end}"] .kn`)?.focus({ preventScroll: true });
  });

  const withEntryLines = (e: Event) => {
    const link = (e.target as Element).closest?.<HTMLAnchorElement>(".fq-inspect"), i = Number(link?.closest<HTMLElement>("li[data-i]")?.dataset.i);
    if (!link || !lined || entryEl.classList.contains("previewing") || !lined.lines[i]) return;
    const source = pair()?.source, back = `frequencies#${new URLSearchParams(stateEntries({ ...s, read: null, scope: null }))}`;
    if (!source || !profile) return;
    link.href = inspectHref(s, lined.lines[i], { source, analysis: lined.analysis_identity, fingerprint: lined.catalog_fingerprint }, back, { words: groupWords(profile.group), total: lined.total, works: profile.works, lines: lined.lines, at: i });
  };
  entryEl.addEventListener("pointerdown", withEntryLines);
  entryEl.addEventListener("click", withEntryLines, true);
  function leaveEntry() {
    lastEntry = s.entry;
    set({ entry: null });
  }
  entryEl.addEventListener("click", async (e) => {
    if ((e.target as Element).closest<HTMLElement>("[data-e=back]")) {
      e.preventDefault();
      leaveEntry();
      return;
    }
    const more = (e.target as Element).closest<HTMLButtonElement>("[data-e=more]");
    if (more && lined) {
      more.disabled = true;
      const into = lined;
      await paging.next(
        (signal) => api<Reply<Lines>>("frequency/lines", { ...entryParams(s.w), offset: into.lines.length, limit: LINES }, signal),
        () => into === lined,
        (l) => into.lines.push(...l.lines),
        () => {
          const linesEl = entryEl.querySelector<HTMLElement>("[data-e=lines]");
          if (lined && linesEl) linesEl.innerHTML = linesHtml(lined, false);
        },
      );
      return;
    }
    if ((e.target as Element).closest<HTMLElement>(".fq-inspect")) return;
    const line = (e.target as Element).closest<HTMLElement>(".fq-kwic li[data-sentence]");
    if (line && !entryEl.classList.contains("previewing") && getSelection()?.isCollapsed) {
      reader.open(line, null);
      return;
    }
    const b = pointed(e) ?? (e.target as Element).closest?.<HTMLElement>("[data-table-col]");
    if (b) remember(b);
    if (!b || b.hasAttribute("data-none")) return;
    const key = b.closest<HTMLElement>(".fq-chart")!.dataset.key!, w = s.w[key];
    let next: Condition;
    if (b.hasAttribute("data-bar")) {
      const chosen = new Set(w?.v ?? []), v = b.dataset.v!;
      chosen.has(v) ? chosen.delete(v) : chosen.add(v);
      next = { m: w?.m === "out" ? "out" : "in", v: [...chosen].sort() };
    } else {
      const lo = Number(b.dataset.lo), hi = Number(b.dataset.hi);
      if (e.shiftKey && anchor?.key === key) next = { m: "range", lo: Math.min(anchor.lo, lo), hi: Math.max(anchor.hi, hi) };
      else next = w?.lo === lo && w?.hi === hi ? { m: "range" } : { m: "range", lo, hi };
      anchor = { key, lo, hi };
    }
    cancelPreview();
    preview = null;
    previewed = null;
    set({ w: { ...s.w, [key]: next } });
  });

  const params = () => ({ corpus: s.corpus, catalog: s.catalog, pattern: s.pattern, w: s.where == null ? encodedConditions(s.w) : undefined, where: s.where ?? undefined, sort: s.sort, q: s.q, k: Object.keys(keyEquals()).length ? JSON.stringify(keyEquals()) : undefined, limit: PAGE });

  function renderAll() {
    const r = resolveCountTableSelection(meta, s, { preferTableDefault: true });
    openMachinery();
    stateEl.textContent = r.state ?? queryMessage?.() ?? "";
    if (r.sentence) renderSentence();
    else sentenceEl.innerHTML = r.state && meta.pairs.length && !s.bad ? sentenceFallback() : "";
    renderFigures();
    renderClause();
    renderSource();
    renderTable();
    if (!entering() || profile?.entry !== s.entry) renderEntry();
    return r;
  }
  function sentenceFallback() {
    const catalog = t("views.role_catalog");
    const catalogs: [string, string][] = [[`${s.corpus}\n${s.catalog}`, String(s.catalog)], ...meta.pairs.map((x): [string, string] => [`${x.corpus}\n${x.catalog}`, `${x.catalog} (${x.corpus_name})`])];
    return blank(role(catalog), select("catalog", catalog, catalogs, `${s.corpus}\n${s.catalog}`));
  }

  async function load({ keepSentence = false } = {}) {
    const mine = ++gen;
    const signal = inflight.next();
    queryMessage = null;
    paging.cancel();
    if (!keepSentence) answer = null;
    const r = keepSentence ? resolveCountTableSelection(meta, s, { preferTableDefault: true }) : renderAll();
    showCorpus(root, meta, s.corpus);
    picker.reloadValues();
    if (!r.query) return;
    const entryLoad = entering() && (!keepSentence || entryEl.hasAttribute("aria-busy")) ? loadEntry(mine, signal) : null;
    if (!entering()) {
      profile = null;
      lined = null;
    }
    let reply;
    try {
      reply = await api<Reply<Answer>>("frequency", { ...params(), limit: lastEntry ? Math.max(PAGE, depth) : PAGE }, signal);
    } catch (error) {
      if (mine === gen) {
        queryMessage = () => error instanceof Error ? error.message : String(error);
        stateEl.textContent = queryMessage();
      }
      return;
    }
    if (mine !== gen) return;
    if (reply.status === "ok") {
      answer = reply;
      shown = reply.rows.length;
      stateEl.textContent = "";
    } else {
      answer = null;
      queryMessage = () => reply.status === "unsupported" ? reasonText(reply) : t("views.unavailable", { catalog: s.catalog, corpus: s.corpus });
      stateEl.textContent = queryMessage();
    }
    if (keepSentence) annotate();
    else renderSentence();
    renderFigures();
    renderClause();
    renderTable();
    picker.refresh();
    await entryLoad;
  }

  addEventListener("popstate", async () => {
    if (reader.pop()) return;
    const next = readState(location.hash);
    const view = (state: FrequencyState) => JSON.stringify(stateEntries({ ...state, read: null, scope: null }));
    const reread = view(next) === view(s);
    if (entering() && next.entry == null) lastEntry = s.entry;
    s = next;
    if (readerEl.open && s.read == null) readerEl.close();
    if (reread) {
      if (s.read != null) showReader();
      return;
    }
    picker.close();
    editing = false;
    await load();
    if (s.read != null) showReader();
  });
  const relocalize = () => {
    renderAll();
    renderEntry();
    if (answer) {
      renderSentence();
      renderFigures();
      renderClause();
      renderTable();
    }
  };

  return (async () => {
    const loaded = await loadMeta(stateEl,s.catalog);
    if (!loaded) return;
    meta = loaded;
    onLocaleChange(relocalize);
    await load();
    if (s.read != null) showReader();
  })();
}

const root = typeof document !== "undefined" && document.querySelector<HTMLElement>("[data-frequency]");
if (root) mountFrequency(root);
