import { t, type Locale } from "./i18n.js";

export type Dimension = { key: string; documents: number } & (
  | { kind: "range"; min: number; max: number }
  | { kind: "categorical"; list: boolean; values: number }
);
export type Condition =
  | { m: "range"; lo?: number | null; hi?: number | null; v?: never }
  | { m: "in" | "out"; v?: string[]; lo?: never; hi?: never };
export type Conditions = Record<string, Condition>;
export type QueryParams = Record<string, string | number | boolean | null | undefined>;
type Labels = Partial<Record<Locale, string>>;
export interface TableMeta {
  pairs: {
    corpus: string; corpus_name: string; analysis_identity: string; catalog: string; source: string;
    default_pattern: string | null; workbench: string | null;
    patterns: { name: string; source: string | null; key_fields: string[] }[];
  }[];
  dimensions: Record<string, Dimension[]>;
  labels: Record<string, Labels>;
  value_names: Record<string, Record<string, Record<string, Labels>>>;
}
export interface Selection {
  corpus?: string | null;
  catalog?: string | null;
  pattern?: string | null;
  bad?: boolean;
}

export async function copyCommand(button: HTMLElement, code: HTMLElement, tableCommand?: string | null) {
  const table = button.dataset.c === "copy-table";
  const command = table ? tableCommand : code.textContent;
  if (!command) return;
  try {
    await navigator.clipboard.writeText(command);
    button.textContent = t("views.copied");
  } catch {
    if (table) {
      button.textContent = t("views.copy_table");
      window.prompt(t("views.copy_table"), command);
    } else {
      getSelection()!.selectAllChildren(code);
      button.textContent = t("views.selected");
    }
  }
}

export const esc = (text: unknown) =>
  String(text).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);

/** Escapes translated text, then fills `{name}` slots with escaped or trusted HTML from `parts`. */
export const phrase = (key: string, parts: Record<string, string>) => esc(t(key)).replace(/\{(\w+)\}/g, (slot, name) => parts[name] ?? slot);

export const fullStop = () => `<span class="tail">${esc(t("views.full_stop"))}</span>`;

export const fieldName = (key: string) => key.replace(/_/g, t("views.key_word_separator"));

const LIST = {
  and: { narrow: ["views.list_separator", "views.list_and"], wide: ["views.list_separator_wide", "views.list_and_wide"] },
  or: { narrow: ["views.list_separator", "views.list_or"], wide: ["views.list_separator_wide", "views.list_or_wide"] },
};

function listed(xs: string[], word: keyof typeof LIST) {
  if (xs.length <= 1) return xs.join("");
  const [separator, last] = LIST[word][xs.some((x) => String(x).includes(t("views.list_separator"))) ? "wide" : "narrow"];
  return `${xs.slice(0, -1).join(t(separator))}${t(last)}${xs.at(-1)}`;
}

export const isAny = (dimension: Dimension, w?: Condition) => !w || (dimension.kind === "range" ? w.lo == null && w.hi == null : !w.v?.length);

function rangeText(w: Condition) {
  if (w.lo != null && w.hi != null) return t("views.range_between", w);
  return w.lo != null ? t("views.range_from", w) : t("views.range_to", w);
}

function valuesText(w: Condition) {
  const values = w.v ?? [];
  if (w.m === "out") return t("views.values_except", { values: listed(values, "and") });
  return values.length <= 3 ? listed(values, "or") : t("views.values_count", { n: values.length });
}

/** `name` is the display label for the dimension's key. */
export function conditionText(dimension: Dimension, w: Condition | undefined, name: string) {
  if (!w || isAny(dimension, w)) return t("views.any", { name });
  return dimension.kind === "range" ? rangeText(w) : valuesText(w);
}

/** HTML naming the documents that `items` admit, or "" without items. Each item is `{ name, any, html }`, `html` being its control. */
export function scopeDocuments(items: {name: string; any: boolean; html: string}[]) {
  const runs: {name: string; any: boolean; html: string[]}[] = [];
  for (const x of items) {
    const last = runs.at(-1);
    if (x.any && last?.any) last.html.push(x.html);
    else runs.push({ any: x.any, html: [x.html], name: x.name });
  }
  if (!runs.length) return "";
  const conditions = runs
    .map((r) => (r.any ? phrase("views.scope_any", { values: r.html.join(esc(t("views.scope_any_separator"))) }) : phrase("views.scope_is", { name: esc(r.name), value: r.html[0] })))
    .join(esc(t("views.scope_separator")));
  return phrase(runs.at(-1)!.any ? "views.scope_documents_any_last" : "views.scope_documents", { conditions });
}

export function tableLinks(root: HTMLElement, pair: TableMeta["pairs"][number] | undefined, pattern: string | null, clause: string | undefined, params: URLSearchParams) {
  const question = root.querySelector<HTMLAnchorElement>("[data-table-question]")!;
  const other = root.querySelector<HTMLAnchorElement>("[data-table-switch]")!;
  if (!pair || !pattern || clause == null) {
    question.removeAttribute("href");
    other.removeAttribute("href");
    return;
  }
  const {corpus, catalog, source, analysis_identity: analysis} = pair;
  question.href = `./#${new URLSearchParams({corpus,source,analysis,pattern,raw:clause,fresh:"1",run:"1"})}`;
  const target = new URLSearchParams({corpus,catalog,pattern});
  for (const key of ["w","v","where","versus"]) if (params.has(key)) target.set(key, params.get(key)!);
  const comparing = root.hasAttribute("data-compare");
  if (comparing) {
    target.set("comparison", target.toString());
    target.delete("v");
    target.delete("versus");
  }
  other.href = `${comparing ? "frequencies" : "compare"}#${target}`;
}

export function countTablePair(meta: TableMeta, selection: Selection) {
  return meta.pairs.find((pair) => pair.corpus === selection.corpus && pair.catalog === selection.catalog);
}

/** Fill the address defaults and report whether the selection can be queried. */
export function resolveCountTableSelection(meta: TableMeta, selection: Selection, { preferTableDefault = false } = {}): {state?: string; sentence?: boolean; query?: boolean} {
  const first = meta.pairs[0];
  if (!first) return { state: t("views.no_tables") };
  if (selection.bad) return { state: t("views.reason_address") };

  selection.corpus ??= first.corpus;
  const corpus = meta.pairs.find((pair) => pair.corpus === selection.corpus);
  selection.catalog ??= (corpus ?? first).catalog;
  const pair = countTablePair(meta, selection);
  if (!pair) {
    return { state: t("views.unavailable", { catalog: selection.catalog, corpus: corpus?.corpus_name ?? selection.corpus }) };
  }

  const defaultPattern = preferTableDefault ? pair.default_pattern : null;
  selection.pattern ??= defaultPattern ?? pair.patterns[0]?.name ?? null;
  if (!pair.patterns.some((pattern) => pattern.name === selection.pattern)) {
    return { state: t("views.unknown_pattern", { pattern: selection.pattern, catalog: selection.catalog }), sentence: true };
  }
  return { sentence: true, query: true };
}

const REASONS: Record<string, string> = {
  section: "views.reason_section",
  sentence: "views.reason_sentence",
  syntax: "views.reason_syntax",
  unknown_key: "views.reason_unknown_key",
  unwritable: "views.reason_unwritable",
  shape: "views.reason_shape",
  unknown_entry: "frequency.reason_unknown_entry",
  key_field: "views.reason_key_field",
};

/** Localizes an unsupported-query reason; unknown reason codes remain visible. */
export const reasonText = (reply: {reason: string}) => (Object.hasOwn(REASONS, reply.reason) ? t(REASONS[reply.reason], reply) : reply.reason);

/**
 * GET `api/<path>` and read the reply as JSON. Parameters that are undefined, null or "" are left out.
 * For failed HTTP statuses, the returned promise rejects with the server error or a localized fallback.
 */
export async function api<T>(path: string, params: QueryParams, signal?: AbortSignal): Promise<T> {
  const query = new URLSearchParams(Object.entries(params).filter(([, v]) => v !== undefined && v !== null && v !== "").map(([k,v]) => [k, String(v)]));
  const response = await fetch(`api/${path}?${query}`, { signal });
  if (!response.ok) {
    const reply = await response.json().catch(() => null);
    const message = reply?.code === "server_error" || (!reply?.error && response.status >= 500)
      ? t("status.server_error")
      : reply?.error ?? t("views.failed", { status: response.status });
    throw new Error(message);
  }
  return response.json();
}

/** Each `next()` call aborts the previous signal. */
export function latestRequest() {
  let controller: AbortController | null = null;
  return {
    next() {
      controller?.abort();
      return (controller = new AbortController()).signal;
    },
    abort: () => controller?.abort(),
  };
}

/** The count-table metadata, or null once the failure's message is in `stateEl`. */
export async function loadMeta(stateEl: HTMLElement, catalog?: string | null) {
  try {
    return await api<TableMeta>("frequency/meta", {catalog});
  } catch (error) {
    stateEl.textContent = (error as Error).message;
    return null;
  }
}

/** Keeps one paging request pending until it settles; `cancel` aborts it. */
export function pager(report: (message: string) => void) {
  let request: AbortController | null = null;
  return {
    get pending() {
      return request !== null;
    },
    cancel: () => request?.abort(),
    /**
     * Fetches one page with `fetchPage(signal)`. While `current()` holds, an `ok` reply goes to `receive`
     * and a failure's message to `report`; a reply that arrives after `current()` turned false is dropped.
     * `redraw` runs when the request has settled.
     */
    async next<T, Extra>(
      fetchPage: (signal: AbortSignal) => Promise<Reply<T, Extra>>, current: () => boolean,
      receive: (reply: T) => void, redraw: () => void,
    ) {
      const mine = (request = new AbortController());
      try {
        const reply = await fetchPage(mine.signal);
        if (current() && reply.status === "ok") receive(reply);
      } catch (error) {
        if (current() && (error as Error).name !== "AbortError") report((error as Error).message);
      }
      if (request !== mine) return;
      request = null;
      redraw();
    },
  };
}

/** Runs `draw`, then focuses the control in `container` that `selectorFor(focused)` names, restoring a text caret. */
export function redrawKeepingFocus(container: HTMLElement, selectorFor: (element: HTMLElement) => string | null | undefined, draw: () => void) {
  const held = container.contains(document.activeElement) ? document.activeElement as HTMLInputElement : null;
  const selector = held ? selectorFor(held) : null;
  const caret = held?.selectionStart != null ? [held.selectionStart, held.selectionEnd, held.selectionDirection ?? undefined] as const : null;
  draw();
  const control = selector ? container.querySelector<HTMLInputElement>(selector) : null;
  control?.focus({ preventScroll: true });
  if (caret) control?.setSelectionRange(...caret);
}

/** Names the corpus `key` in the page's corpus line: by its display name, or by the key when no table counts it. Without a key the line is hidden. */
export function showCorpus(root: HTMLElement, meta: TableMeta, key?: string | null) {
  root.querySelector<HTMLElement>(".fq-head")!.hidden = !meta.pairs.length;
  root.querySelector<HTMLElement>("[data-table-setup]")!.hidden = !!meta.pairs.length;
  const line = root.querySelector<HTMLElement>("[data-corpus-line]")!;
  const name = meta.pairs.find((pair) => pair.corpus === key)?.corpus_name ?? key ?? "";
  line.querySelector(".corpus-context-name > :last-child")!.textContent = name;
  line.hidden = !name;
  root.querySelector<HTMLElement>("[data-overlaps-note]")!.hidden = !name;
}

export function encodedConditions(conditions: Conditions) {
  return Object.keys(conditions).length ? JSON.stringify(conditions) : undefined;
}

export function validConditions(value: unknown): value is Conditions {
  const record = (x: unknown): x is Record<string, unknown> => x !== null && typeof x === "object" && !Array.isArray(x);
  const bound = (x: unknown) => x == null || (typeof x === "number" && Number.isFinite(x));
  return record(value) && Object.values(value).every((condition) =>
    record(condition) && typeof condition.m === "string" && ["in", "out", "range"].includes(condition.m)
    && (!Object.hasOwn(condition, "v") || (Array.isArray(condition.v) && condition.v.every((x) => typeof x === "string")))
    && bound(condition.lo) && bound(condition.hi));
}

export const hashHolds = (hash: string, entries: ConstructorParameters<typeof URLSearchParams>[0]) => {
  const sorted = (p: URLSearchParams) => JSON.stringify([...p].sort());
  return sorted(new URLSearchParams(hash.replace(/^#/, ""))) === sorted(new URLSearchParams(entries));
};

export function shortForms(name: string, siblings: string[] = []) {
  const units = name.match(/[^_ ・、]+[_ ・、]*/g) ?? [name];
  const forms = [];
  for (let keep = units.length - 1; keep >= 1; keep--) {
    const head = units.slice(0, keep).join("").replace(/[_ ・、]+$/, "");
    const tail = units.slice(units.length - keep).join("");
    if (!siblings.some((other) => other !== name && other.startsWith(head))) forms.push(`${head}…`);
    if (!siblings.some((other) => other !== name && other.endsWith(tail))) forms.push(`…${tail}`);
  }
  return forms;
}

export type Reply<T, Extra = unknown> =
  | ({status: "ok"; ms: number} & T)
  | ({status: "unsupported"; reason: string} & Extra)
  | {status: "unavailable"};

export type EntryGroup =
  | {kind: "surface" | "unit" | "term"; value: string}
  | {kind: "key"; fields: ({kind: "scalar"; name: string; value: string} | {kind: "list"; name: string; values: string[]})[]};

export function catalogOptions({pairs}: TableMeta): [string, string][] {
  const multiple = pairs.some(pair => pair.corpus !== pairs[0].corpus);
  return pairs.map(x => {
    const name = /^question-[0-9a-f]{32}\.lx$/.test(x.catalog) ? t("nav.question") : x.catalog;
    return [`${x.corpus}\n${x.catalog}`, multiple ? `${name} (${x.corpus_name})` : name];
  });
}

export const select = (b: string, label: string, options: readonly (readonly [string, string])[], value: string | null) =>
  `<select data-b="${b}" aria-label="${esc(label)}">${options.map(([v, t]) => `<option value="${esc(v)}"${String(v) === String(value ?? "") ? " selected" : ""}>${esc(t)}</option>`).join("")}</select>`;

export function fitRoles(sentenceEl: HTMLElement) {
  const roles = [...sentenceEl.querySelectorAll<HTMLElement>(".blank > .role")];
  const names = roles.map((r) => r.querySelector<HTMLElement>(".nm")!);
  const full = names.map((n) => n.dataset.label ?? (n.dataset.label = n.textContent));
  roles.forEach((r, i) => {
    names[i].textContent = full[i];
    r.classList.remove("cut");
    r.style.maxWidth = "";
    r.title = r.dataset.full ?? "";
  });
  const at = roles.map((r) => r.getBoundingClientRect()), edge = sentenceEl.getBoundingClientRect().right;
  roles.forEach((r, i) => {
    const a = at[i], next = at[i + 1];
    const limit = (next && Math.abs(next.top - a.top) < 2 && next.left > a.left ? next.left - 8 : edge) - a.left;
    if (r.getBoundingClientRect().width <= limit) return;
    r.title ||= full[i];
    for (const form of shortForms(full[i], full)) {
      names[i].textContent = form;
      if (r.getBoundingClientRect().width <= limit) return;
    }
    names[i].textContent = full[i];
    r.classList.add("cut");
    r.style.maxWidth = `${Math.max(0, Math.floor(limit))}px`;
  });
}
