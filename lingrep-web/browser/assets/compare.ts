import { currentLocale, onLocaleChange, t } from "./i18n.js";
import { createConditionPicker } from "./condition-picker.js";
import { count as num, fixed, places, significant } from "./numbers.js";
import { tableLinks, api, copyCommand, conditionText, encodedConditions, countTablePair, esc, fieldName, fullStop, hashHolds, isAny, latestRequest, loadMeta, pager, phrase, reasonText, redrawKeepingFocus, resolveCountTableSelection, scopeDocuments, catalogOptions, fitRoles, select, showCorpus, validConditions } from "./views.js";

import type {Conditions, EntryGroup, Reply, TableMeta} from "./views.js";

type Scope = "where" | "versus";
interface CompareState {
  corpus: string | null;
  catalog: string | null;
  pattern: string | null;
  where: string | null;
  versus: string | null;
  w: Conditions;
  v: Conditions;
  bad: boolean;
}

type Side = {count: number; works: number; per_million: number | null};
type ContrastRow = Record<Scope, Side> & {
  rank: number;
  group: EntryGroup;
  text: string;
  g2: number | null;
  log2_ratio: number | null;
};
type Totals = {documents: number; tokens: number};
type Answer = Record<Scope, Totals & {clause: string; occurrences: number; works: number}> & {
  command: string;
  recompute_command: string;
  shared: Totals;
  relation: keyof typeof RELATION;
  entries: number;
  rows: ContrastRow[];
};
type ContrastReply = Reply<Answer, {scope: Scope}>;

const PAGE = 100;
const SCOPES = ["where", "versus"] as const;
const CONDITIONS = { where: "w", versus: "v" } as const;
const KEYS = ["corpus", "catalog", "pattern", "w", "v", "where", "versus"] as const;

const ROLE = { where: "compare.role_where", versus: "compare.role_versus" };
const RELATION = { disjoint: "compare.relation_disjoint", overlapping: "compare.relation_overlapping", identical: "compare.relation_identical" };


export function readState(hash: string) {
  const h = new URLSearchParams(hash.replace(/^#/, ""));
  const s: CompareState = { corpus: h.get("corpus"), catalog: h.get("catalog"), pattern: h.get("pattern"), where: h.get("where"), versus: h.get("versus"), w: {}, v: {}, bad: false };
  for (const k of ["w", "v"] as const) {
    const raw = h.get(k);
    if (!raw) continue;
    try {
      const w: unknown = JSON.parse(raw);
      if (validConditions(w)) s[k] = w;
      else s.bad = true;
    } catch {
      s.bad = true;
    }
  }
  return s;
}

export function stateEntries(s: CompareState) {
  const out: [string, string][] = [];
  for (const k of KEYS) {
    const v = s[k];
    if (v === null || v === undefined || v === "" || ((k === "w" || k === "v") && !Object.keys(v).length)) continue;
    out.push([k, k === "w" || k === "v" ? JSON.stringify(v) : String(v)]);
  }
  return out;
}

export function commandHtml(command: string) {
  let html = "", at = 0;
  for (const found of command.matchAll(/ (--where|--versus) '(?:[^']|'\\'')*'/g)) {
    html += `${esc(command.slice(at, found.index))} <span class="where">${esc(found[0].slice(1))}</span>`;
    at = found.index + found[0].length;
  }
  return html + esc(command.slice(at));
}

export function mountCompare(root: HTMLElement) {
  const $ = (sel: string) => root.querySelector<HTMLElement>(sel)!;
  const sentenceEl = $("[data-cmp-sentence]"), scopesEl = $("[data-cmp-scopes]"), clauseEl = $("[data-cmp-clause]");
  const stateEl = $("[data-cmp-state]"), tableEl = $("[data-cmp-table]");
  const narrow = matchMedia("(max-width: 40rem)");
  narrow.addEventListener("change", () => renderTable());
  let meta: TableMeta;
  let answer: Answer | null = null;
  let s = readState(location.hash), gen = 0, editing = false;
  const inflight = latestRequest(), paging = pager((message) => (stateEl.textContent = message));
  const cancel = () => {
    inflight.abort();
    paging.cancel();
  };

  const pair = () => countTablePair(meta, s);
  const dims = () => (pair() ? meta.dimensions[s.corpus!] ?? [] : []);
  const dim = (key: string) => dims().find((d) => d.key === key);
  const keyName = (key: string) => meta.labels?.[key]?.[currentLocale()] ?? fieldName(key);
  const conds = (scope: Scope) => s[CONDITIONS[scope]];
  const shownKeys = (scope: Scope) => picker.shownKeys(scope);
  const picker = createConditionPicker<Scope>({
    sentence: sentenceEl,
    selection: () => s,
    dims,
    conds,
    keyName,
    label: (scope, key) => key == null ? t("compare.add_label", { scope: t(ROLE[scope]) }) : t("compare.in_scope", { scope: t(ROLE[scope]), text: keyName(key) }),
    anchor: (scope, key) => sentenceEl.querySelector<HTMLElement>(key == null ? `[data-add][data-scope="${scope}"]` : `.pick[data-scope="${scope}"][data-key="${CSS.escape(key)}"]`),
    commit: (scope, key, w) => set({ [CONDITIONS[scope]]: { ...conds(scope), [key]: w } }),
    render: renderSentence,
  });
  function persist() {
    const entries = stateEntries(s);
    if (!hashHolds(location.hash, entries)) history.pushState(null, "", `#${new URLSearchParams(entries)}`);
  }
  function set(patch: Partial<CompareState>) {
    Object.assign(s, patch);
    persist();
    load();
  }

  const blank = (role: string, inner: string, cls = "") => `<span class="blank${cls ? ` ${cls}` : ""}"><span class="role"><span class="nm">${esc(role)}</span></span>${inner}</span>`;
  const isOpen = (scope: Scope, key: string | null) => picker.isOpen(key, scope);

  function scopeHtml(scope: Scope) {
    const swatch = `<span class="cmp-swatch" data-scope="${scope}" aria-hidden="true"></span><span class="cmp-scope-name">${esc(t(ROLE[scope]))}</span>`;
    if (s[scope] != null) return `<span class="cmp-scope" data-scope="${scope}">${swatch}${esc(t("compare.raw_scope"))}</span>`;
    const keys = shownKeys(scope);
    const items = keys.map((key) => {
      const d = dim(key)!, w = conds(scope)[key];
      return {
        name: keyName(key),
        any: isAny(d, w),
        html: blank(keyName(key), `<button class="pick" data-scope="${scope}" data-key="${esc(key)}" aria-haspopup="dialog" aria-controls="condition-picker" aria-expanded="${isOpen(scope, key)}">${esc(conditionText(d, w, keyName(key)))}</button>`),
      };
    });
    const free = keys.length < dims().length;
    const add = free ? `<button class="add" data-scope="${scope}" data-add aria-haspopup="dialog" aria-controls="condition-picker" aria-expanded="${isOpen(scope, null)}" aria-label="${esc(t("compare.add_label", { scope: t(ROLE[scope]) }))}">${esc(t("views.add"))}</button>` : "";
    return `<span class="cmp-scope" data-scope="${scope}">${swatch}${scopeDocuments(items) || esc(t("compare.scope_all"))}${add}</span>`;
  }

  function renderSentence() {
    const p = pair()!, pattern = t("views.role_pattern"), catalog = t("views.role_catalog");
    const catalogs = catalogOptions(meta);
    const control = (held: HTMLElement) => {
      if (held.dataset.b) return `[data-b="${held.dataset.b}"]`;
      if (held.hasAttribute("data-add")) return `[data-add][data-scope="${held.dataset.scope}"]`;
      return held.dataset.key != null ? `.pick[data-scope="${held.dataset.scope}"][data-key="${CSS.escape(held.dataset.key)}"]` : null;
    };
    redrawKeepingFocus(sentenceEl, control, () => {
      sentenceEl.innerHTML = phrase("compare.sentence", {
        pattern: blank(pattern, select("pattern", pattern, p.patterns.map((x) => [x.name, x.name]), s.pattern), "lead"),
        catalog: blank(catalog, select("catalog", catalog, catalogs, `${s.corpus}\n${s.catalog}`)),
        a: scopeHtml("where"),
        b: scopeHtml("versus"),
        stop: fullStop(),
      });
    });
    fitRoles(sentenceEl);
  }

  function renderScopes() {
    const result = answer;
    if (!result) {
      scopesEl.innerHTML = "";
      return;
    }
    const line = (scope: Scope) => {
      const a = result[scope];
      return `<li data-scope="${scope}"><span class="cmp-swatch" data-scope="${scope}" aria-hidden="true"></span><b>${esc(t(ROLE[scope]))}</b> ${esc(t("compare.scope_figures", { documents: num(a.documents), tokens: num(a.tokens), occurrences: num(a.occurrences), works: num(a.works) }))}</li>`;
    };
    const notes = [t(RELATION[result.relation], { documents: num(result.shared.documents), tokens: num(result.shared.tokens) })];
    for (const scope of SCOPES) if (!result[scope].tokens) notes.push(t("compare.empty_scope", { scope: t(ROLE[scope]) }));
    if (result.relation === "identical") notes.push(t(dims().length ? "compare.choose" : "compare.no_fields"));
    else notes.push(t("compare.caution"));
    scopesEl.innerHTML = `<ul class="cmp-figures">${SCOPES.map(line).join("")}</ul><p class="cmp-relation" data-relation="${esc(result.relation)}">${notes.map(esc).join(" ")}</p>`;
  }

  function renderClause() {
    tableLinks(root, pair(), s.pattern, answer?.where.clause, new URLSearchParams(stateEntries(s)));
    if (editing) {
      const text = (scope: Scope) => esc(s[scope] ?? answer?.[scope]?.clause ?? "");
      clauseEl.innerHTML = `<div class="edit cmp-edit">${SCOPES.map((scope) => `<label><span class="cmp-swatch" data-scope="${scope}" aria-hidden="true"></span>${esc(t(ROLE[scope]))} <code>--${scope}</code><textarea data-c="${scope}" aria-label="--${scope}" spellcheck="false">${text(scope)}</textarea></label>`).join("")}<div class="actions"><button data-c="apply">${esc(t("views.apply"))}</button><button data-c="cancel">${esc(t("views.cancel"))}</button></div></div>`;
      return;
    }
    const raw = s.where != null || s.versus != null;
    if (!answer && !raw) {
      clauseEl.innerHTML = "";
      return;
    }
    const recompute = answer?.recompute_command;
    const command = recompute || answer?.command;
    const reuse = recompute && answer?.command ? `<button data-c="copy-table">${esc(t("views.copy_table"))}</button>` : "";
    const context = recompute ? "views.recompute_context" : command ? "views.command_context" : "views.command_unavailable";
    const expanded = clauseEl.querySelector("details")?.open;
    clauseEl.innerHTML = `<details class="fq-machinery"${expanded ? " open" : ""}><summary>${esc(t("results.cli_arguments"))}</summary><div class="clause">${command ? `<code data-c="code">${commandHtml(command)}</code><button data-c="copy">${esc(t("views.copy"))}</button>${reuse}` : ""}</div>${answer ? `<p>${esc(t(context))}</p>` : ""}</details><button class="btn" data-c="edit">${esc(t("compare.edit"))}</button>${raw ? `<button class="btn" data-c="blanks">${esc(t("views.use_controls"))}</button>` : ""}`;
  }
  clauseEl.addEventListener("click", async (e) => {
    const button = (e.target as Element).closest<HTMLElement>("[data-c]");
    if (!button) return;
    const c = button.dataset.c;
    if (c === "copy" || c === "copy-table") {
      const code = clauseEl.querySelector<HTMLElement>("[data-c=code]")!;
      await copyCommand(button, code, answer?.command);
    } else if (c === "edit") {
      editing = true;
      renderClause();
      clauseEl.querySelector("textarea")!.focus();
    } else if (c === "cancel") {
      editing = false;
      renderClause();
      clauseEl.querySelector<HTMLElement>("[data-c=edit]")?.focus();
    } else if (c === "apply") {
      const text = (scope: Scope) => clauseEl.querySelector<HTMLTextAreaElement>(`textarea[data-c="${scope}"]`)!.value.trim() || null;
      const where = text("where"), versus = text("versus");
      editing = false;
      set({ where, versus, w: {}, v: {} });
    } else if (c === "blanks") set({ where: null, versus: null });
  });

  function ratioCell(r: ContrastRow, extent: number) {
    const x = r.log2_ratio;
    let toward: Scope | null;
    let label: string;
    if (x == null) {
      toward = r.where.count === 0 ? "versus" : r.versus.count === 0 ? "where" : null;
      if (!toward) return '<td class="cmp-ratio"></td>';
      label = t("compare.only", { scope: t(ROLE[toward]) });
    } else {
      toward = x > 0 ? "where" : x < 0 ? "versus" : null;
      label = toward ? t("compare.ratio", {
        x: significant(2 ** Math.abs(x)),
        high: t(ROLE[toward]), low: t(toward === "where" ? ROLE.versus : ROLE.where),
      }) : t("compare.equal");
    }
    const width = x == null ? 50 : Math.max(0.5, (Math.abs(x) / extent) * 50);
    const bar = toward ? `<i data-scope="${toward}"${x == null ? " data-only" : ""} style="width:${width.toFixed(1)}%"></i>` : "";
    return `<td class="cmp-ratio" title="${esc(label)}"><span class="cmp-axis" role="img" aria-label="${esc(label)}">${bar}</span></td>`;
  }

  function renderTable() {
    if (!answer) {
      tableEl.innerHTML = "";
      return;
    }
    if (!answer.rows.length) {
      tableEl.innerHTML = `<p class="fq-empty">${esc(t("compare.empty"))}</p>`;
      return;
    }
    const extent = answer.rows.reduce((max, row) => Math.max(max, Math.abs(row.log2_ratio ?? 0)), 1);
    const entries = answer.rows;
    const pms = SCOPES.map((scope) => places(entries.map((r) => r[scope].per_million ?? 0)));
    const g2places = places(entries.map((r) => r.g2 ?? 0));
    const fmt = (n: number | null, p: number) => (n == null ? "–" : fixed(n, p));
    const wide = !narrow.matches;
    const side = (r: ContrastRow, scope: Scope, i: number) => {
      const {count, works, per_million} = r[scope];
      const rate = `<b>${fmt(per_million, pms[i])}</b>`;
      const link = new URLSearchParams({corpus:s.corpus!, catalog:s.catalog!, pattern:s.pattern!, entry:JSON.stringify(r.group),comparison:new URLSearchParams(stateEntries(s)).toString()});
      if (s[scope] != null) link.set("where", s[scope]);
      else if (Object.keys(conds(scope)).length) link.set("w", JSON.stringify(conds(scope)));
      const value = wide ? num(count) : rate;
      const label = `${r.text} · ${t(ROLE[scope])} · ${num(count)} ${t("views.head_occurrences")}`;
      const cell = count ? `<a href="frequencies#${esc(link.toString())}" aria-label="${esc(label)}">${value}</a>` : value;
      return `<td class="fig r" data-scope="${scope}">${cell}</td>` +
        (wide ? `<td class="fig r">${rate}</td><td class="fig r">${num(works)}</td>` : "");
    };
    const group = (scope: Scope) => `<th colspan="${wide ? 3 : 1}" class="cmp-group" data-scope="${scope}"><span class="cmp-swatch" data-scope="${scope}" aria-hidden="true"></span>${esc(t(ROLE[scope]))}</th>`;
    const sub = wide ? `<th class="r">${esc(t("views.head_occurrences"))}</th><th class="r">${esc(t("compare.head_per_million"))}</th><th class="r">${esc(t("views.head_documents"))}</th>` : `<th class="r">${esc(t("compare.head_per_million"))}</th>`;
    const names = (g: EntryGroup) => (g.kind === "key" && g.fields.length > 1 ? g.fields.map((f) => f.name).join(" ") : "");
    const rows = answer.rows
      .map((r) => {
        const n = names(r.group);
        return `<tr><td class="fig r">${num(r.rank)}</td><td class="entry-cell">${esc(r.text)}${n ? `<small>${esc(n)}</small>` : ""}</td>${side(r, "where", 0)}${side(r, "versus", 1)}${ratioCell(r, extent)}<td class="fig r cmp-g2">${fmt(r.g2, g2places)}</td></tr>`;
      })
      .join("");
    const identical = answer.relation === "identical";
    const expanded = tableEl.querySelector("details")?.open;
    const table = `<p class="cmp-count-line">${esc(t("compare.entries", { n: num(answer.entries), shown: num(answer.rows.length) }))}</p><div class="cmp-wrap" tabindex="0"><table class="freq cmp-table"><thead><tr><th rowspan="2" class="r">${esc(t("views.head_rank"))}</th><th rowspan="2">${esc(t("views.head_entry"))}</th>${group("where")}${group("versus")}<th rowspan="2" class="cmp-ratio-head"><span data-scope="where">${esc(t(ROLE.where))}</span>${esc(t("compare.head_ratio"))}<span data-scope="versus">${esc(t(ROLE.versus))}</span></th><th rowspan="2" class="r">${esc(t("compare.head_g2"))}</th></tr><tr>${sub}${sub}</tr></thead><tbody>${rows}</tbody></table></div><button class="more"${answer.rows.length >= answer.entries ? " hidden" : ""}${paging.pending || root.hasAttribute("aria-busy") ? " disabled" : ""}>${esc(t("views.more", { n: PAGE }))}</button>`;
    tableEl.innerHTML = identical
      ? `<details${expanded ? " open" : ""}><summary>${esc(t("compare.inspect_equal"))}</summary>${table}</details>`
      : table;
  }
  tableEl.addEventListener("click", async (e) => {
    const button = (e.target as Element).closest<HTMLButtonElement>(".more");
    if (!button || button.disabled || !answer) return;
    const mine = gen, rows = answer.rows;
    button.disabled = true;
    await paging.next(
      (signal) => api<ContrastReply>("contrast", { ...params(), offset: rows.length }, signal),
      () => mine === gen,
      (more) => rows.push(...more.rows),
      () => {
        if (mine === gen) renderTable();
      },
    );
  });

  sentenceEl.addEventListener("change", (e) => {
    if (!(e.target instanceof HTMLSelectElement)) return;
    const b = e.target.dataset.b;
    if (b === "catalog") {
      const [corpus, catalog] = e.target.value.split("\n");
      const same = corpus === s.corpus;
      set({ corpus, catalog, pattern: null, w: same ? s.w : {}, v: same ? s.v : {} });
    } else if (b === "pattern") set({ pattern: e.target.value });
  });
  sentenceEl.addEventListener("click", (e) => {
    const button = (e.target as Element).closest<HTMLButtonElement>("button[data-scope]");
    const scope = button?.dataset.scope;
    if (!button || (scope !== "where" && scope !== "versus")) return;
    e.stopPropagation();
    const key = button.dataset.key ?? null;
    if (picker.isOpen(key, scope)) return picker.close();
    picker.open(key, scope);
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && picker.opened) picker.close();
  });
  addEventListener("resize", () => {
    fitRoles(sentenceEl);
    picker.refresh();
  });

  const params = () => ({
    corpus: s.corpus,
    catalog: s.catalog,
    pattern: s.pattern,
    w: s.where == null ? encodedConditions(s.w) : undefined,
    v: s.versus == null ? encodedConditions(s.v) : undefined,
    where: s.where ?? undefined,
    versus: s.versus ?? undefined,
    limit: PAGE,
  });

  function showRanking() {
    if (answer) {
      const line = tableEl.querySelector(".cmp-count-line"), more = tableEl.querySelector<HTMLButtonElement>(".more");
      if (line) line.textContent = t("compare.ranking");
      if (more) more.disabled = true;
    } else {
      scopesEl.innerHTML = `<p class="cmp-figures">${esc(t("compare.ranking"))}</p>`;
    }
  }

  async function load() {
    const mine = ++gen;
    const r = resolveCountTableSelection(meta, s);
    showCorpus(root, meta, s.corpus);
    stateEl.textContent = r.state ?? "";
    if (r.sentence) renderSentence();
    else sentenceEl.innerHTML = "";
    picker.reloadValues();
    if (!r.query) {
      cancel();
      answer = null;
      root.removeAttribute("aria-busy");
      renderScopes();
      renderClause();
      renderTable();
      return;
    }
    root.setAttribute("aria-busy", "true");
    showRanking();
    let reply;
    cancel();
    try {
      reply = await api<ContrastReply>("contrast", params(), inflight.next());
    } catch (error) {
      if (mine === gen) {
        answer = null;
        root.removeAttribute("aria-busy");
        renderScopes();
        renderClause();
        renderTable();
        stateEl.textContent = error instanceof Error && error.name === "AbortError" ? "" : String(error instanceof Error ? error.message : error);
      }
      return;
    }
    if (mine !== gen) return;
    root.removeAttribute("aria-busy");
    if (reply.status === "ok") {
      answer = reply;
      stateEl.textContent = "";
    } else {
      answer = null;
      stateEl.textContent = reply.status === "unsupported" ? t("compare.in_scope", { scope: t(ROLE[reply.scope]), text: reasonText(reply) }) : t("views.unavailable", { catalog: s.catalog, corpus: s.corpus });
    }
    renderScopes();
    renderClause();
    renderTable();
    picker.refresh();
  }

  addEventListener("popstate", () => {
    s = readState(location.hash);
    picker.close();
    editing = false;
    load();
  });
  const relocalize = () => {
    const r = resolveCountTableSelection(meta, s);
    stateEl.textContent = r.state ?? stateEl.textContent;
    if (r.sentence) renderSentence();
    renderScopes();
    renderClause();
    renderTable();
    if (root.hasAttribute("aria-busy")) showRanking();
  };

  return (async () => {
    const loaded = await loadMeta(stateEl,s.catalog);
    if (!loaded) return;
    meta = loaded;
    onLocaleChange(relocalize);
    await load();
  })();
}

const root = typeof document !== "undefined" && document.querySelector<HTMLElement>("[data-compare]");
if (root) mountCompare(root);
