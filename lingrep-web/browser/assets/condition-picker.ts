import type {Condition, Conditions, Dimension, Reply, Selection} from "./views.js";

type Values = [string, number][];
interface PickerOptions<Scope> {
  sentence: HTMLElement;
  selection(): Selection;
  dims(): Dimension[];
  conds(scope: Scope): Conditions;
  keyName(key: string): string;
  label(scope: Scope, key: string | null): string;
  anchor(scope: Scope, key: string | null): HTMLElement | null;
  commit(scope: Scope, key: string, condition: Condition): void;
  render(): void;
}

import { t } from "./i18n.js";
import { count as num } from "./numbers.js";
import { api, encodedConditions, esc, latestRequest } from "./views.js";

const MANY = 30;
const CONTROLS = ["data-v", "data-mode", "data-lo", "data-hi", "data-find", "data-any", "data-add"];
/** The line under a value list that holds `shown` of `matching` values; "" when it holds them all. */
export function valuesHint(q: string, shown: number, matching: number) {
  if (matching <= shown) return "";
  return t(q ? "picker.found_values" : "picker.top_values", { n: num(shown), of: num(matching) });
}

export function createConditionPicker<Scope>({ sentence, selection, dims, conds, keyName, label, anchor, commit, render }: PickerOptions<Scope>) {
  type PickerTarget = {scope: Scope; key: string | null};
  const pop = Object.assign(document.createElement("div"), { className: "fq-pop", hidden: true });
  pop.id = "condition-picker";
  pop.setAttribute("role", "dialog");
  sentence.after(pop);
  let openPop: PickerTarget | null = null, drawn: PickerTarget | null = null;
  let pending: {scope: Scope; key: string} | null = null;
  let values: Values | null = null, selectedValues: Values = [];
  const lookup = latestRequest();
  let find = "", valueMatches = 0, valueTimer: number | undefined;
  const dim = (key: string | null) => openPop && dims().find((d) => d.key === key);
  function shownKeys(scope: Scope) {
    const active = conds(scope);
    return dims().map((d) => d.key).filter((k) => k in active || (pending?.scope === scope && pending.key === k));
  }
  function placePop(anchor: HTMLElement) {
    const viewport = window.visualViewport;
    const left = viewport?.offsetLeft ?? 0, top = viewport?.offsetTop ?? 0;
    const width = viewport?.width ?? innerWidth, height = viewport?.height ?? innerHeight;
    const minLeft = left + 8, minTop = top + 8, maxBottom = top + height - 8;
    const r = anchor.getBoundingClientRect();
    pop.style.maxWidth = `${Math.max(0, width - 16)}px`;
    const desiredHeight = pop.scrollHeight + pop.offsetHeight - pop.clientHeight;
    const belowTop = Math.max(minTop, r.bottom + 6), aboveBottom = Math.min(maxBottom, r.top - 6);
    const below = Math.max(0, maxBottom - belowTop), above = Math.max(0, aboveBottom - minTop);
    const aboveAnchor = desiredHeight > below && above > below;
    const room = aboveAnchor ? above : below;
    const fitBeside = room >= Math.min(desiredHeight, 120);
    pop.style.maxHeight = `${fitBeside ? room : Math.max(0, height - 16)}px`;
    pop.style.top = `${fitBeside ? (aboveAnchor ? aboveBottom - pop.offsetHeight : belowTop) : minTop}px`;
    pop.style.left = `${Math.max(minLeft, Math.min(r.left, left + width - pop.offsetWidth - 8))}px`;
  }
  const anchorOf = (o: PickerTarget) => anchor(o.scope, o.key);
  let placementFrame = 0;
  function schedulePlacement() {
    if (pop.hidden || placementFrame) return;
    placementFrame = requestAnimationFrame(() => {
      placementFrame = 0;
      const trigger = openPop && anchorOf(openPop);
      if (trigger && !pop.hidden) placePop(trigger);
    });
  }
  window.addEventListener("scroll", schedulePlacement, { passive: true });
  window.visualViewport?.addEventListener("scroll", schedulePlacement);
  window.visualViewport?.addEventListener("resize", schedulePlacement);
  function cancelValues() {
    clearTimeout(valueTimer);
    lookup.abort();
  }
  function closePop() {
    cancelValues();
    const o = openPop, active = document.activeElement;
    const refocus = o && (pop.contains(active) || active === document.body);
    openPop = null;
    drawn = null;
    values = null;
    find = "";
    pop.hidden = true;
    if (pending && !(pending.key in conds(pending.scope))) {
      pending = null;
      render();
    } else sentence.querySelectorAll("[aria-expanded]").forEach((b) => b.setAttribute("aria-expanded", "false"));
    if (refocus) (anchorOf(o) ?? anchor(o.scope, null))?.focus({ preventScroll: true });
  }
  function controls() {
    const f = document.activeElement as HTMLInputElement, attr = pop.contains(f) ? CONTROLS.find((a) => f.hasAttribute(a)) : null;
    return {
      focus: attr ? `[${attr}="${CSS.escape(f.getAttribute(attr)!)}"]` : null,
      caret: attr === "data-find" ? [f.selectionStart, f.selectionEnd] as const : null,
      top: pop.scrollTop,
    };
  }
  function restore(c: ReturnType<typeof controls>) {
    const f = c.focus ? pop.querySelector<HTMLInputElement>(c.focus) : null;
    f?.focus({ preventScroll: true });
    if (c.caret) f?.setSelectionRange(...c.caret);
    pop.scrollTop = c.top;
  }
  function options(w: Condition | undefined, list: Values) {
    const chosen = new Set(w?.v ?? []), max = Math.max(1, ...list.map(([, n]) => n));
    return list.map(([v, n]) => `<label><input type="checkbox" data-v="${esc(v)}"${chosen.has(v) ? " checked" : ""}><span>${esc(v)}</span><span class="b" style="width:${((n / max) * 100).toFixed(1)}%"></span><span class="v">${num(n)}</span></label>`).join("");
  }
  function valueList() {
    if (!values || openPop?.key == null) return "";
    const q = find.trim(), seen = new Set(values.map(([v]) => v));
    const list = q ? values : [...values, ...selectedValues.filter(([v]) => !seen.has(v))];
    const hint = valuesHint(q, values.length, valueMatches);
    return options(conds(openPop.scope)[openPop.key], list) + (hint ? `<p class="hint">${esc(hint)}</p>` : "");
  }
  function popover() {
    if (!openPop) return;
    const anchor = anchorOf(openPop);
    if (!anchor) {
      pop.hidden = true;
      return;
    }
    const kept = drawn === openPop ? controls() : null;
    if (openPop.key == null) {
      const shown = new Set(shownKeys(openPop.scope));
      const free = dims().filter((d) => !shown.has(d.key));
      pop.innerHTML = `<ul class="addlist">${free.map((d) => `<li><button type="button" data-add="${esc(d.key)}">${esc(keyName(d.key))}</button></li>`).join("")}</ul>`;
      pop.setAttribute("aria-label", label(openPop.scope, null));
      pop.hidden = false;
      placePop(anchor);
      drawn = openPop;
      if (kept) restore(kept);
      else pop.querySelector("button")?.focus({ preventScroll: true });
      return;
    }
    const d = dim(openPop.key);
    if (!d) return closePop();
    const w = conds(openPop.scope)[d.key];
    pop.setAttribute("aria-label", label(openPop.scope, d.key));
    if (d.kind === "range") {
      if (drawn !== openPop) pop.innerHTML = `<div class="head"><span></span><button class="any" data-any>${esc(t("picker.any", { name: keyName(d.key) }))}</button></div><div class="range"><label>${esc(t("picker.from"))} <input type="number" data-lo step="any" placeholder="${esc(d.min)}" value="${esc(w?.lo ?? "")}"></label><label>${esc(t("picker.to"))} <input type="number" data-hi step="any" placeholder="${esc(d.max)}" value="${esc(w?.hi ?? "")}"></label></div>`;
    } else {
      const out = w?.m === "out";
      pop.innerHTML = `<div class="head"><span class="mode" role="group"><button data-mode="in" aria-pressed="${!out}">${esc(t("picker.mode_in"))}</button><button data-mode="out" aria-pressed="${out}">${esc(t("picker.mode_out"))}</button></span><button class="any" data-any>${esc(t("picker.any", { name: keyName(d.key) }))}</button></div>${d.values > MANY ? `<input class="find" type="search" data-find placeholder="${esc(t("picker.find_value"))}" aria-label="${esc(t("picker.find_value"))}" value="${esc(find)}">` : ""}<div class="opts">${valueList()}</div>`;
    }
    pop.hidden = false;
    placePop(anchor);
    drawn = openPop;
    if (kept) restore(kept);
  }
  function openCondition(o: PickerTarget) {
    openPop = o;
    find = "";
    values = null;
    sentence.querySelectorAll("[aria-expanded]").forEach((b) => b.setAttribute("aria-expanded", "false"));
    anchorOf(o)?.setAttribute("aria-expanded", "true");
    popover();
    if (o.key != null) (pop.querySelector<HTMLElement>("[data-find], [data-lo]") ?? pop.querySelector("button"))?.focus({ preventScroll: true });
    reloadValues();
  }
  function reloadValues() {
    cancelValues();
    if (openPop && dim(openPop.key)?.kind === "categorical") loadValues(openPop);
  }
  async function loadValues(o: PickerTarget) {
    const signal = lookup.next();
    const { corpus, catalog, pattern } = selection();
    const w = encodedConditions(conds(o.scope));
    let r;
    try {
      r = await api<Reply<{values: Values; matching: number; selected: Values}>>("frequency/values", { corpus, catalog, pattern, w, key: o.key, q: find.trim(), limit: MANY }, signal);
    } catch (error) {
      if (!signal.aborted) pop.querySelector(".opts")!.textContent = (error as Error).message;
      return;
    }
    if (signal.aborted) return;
    const kept = controls();
    if (r.status === "ok") [values, valueMatches, selectedValues] = [r.values, r.matching, r.selected];
    else values = null;
    pop.querySelector(".opts")!.innerHTML = valueList();
    schedulePlacement();
    restore(kept);
  }
  const setCondition = (scope: Scope, key: string, w: Condition) => {
    pending = null;
    commit(scope, key, w);
  };
  pop.addEventListener("input", (e) => {
    if (!openPop || !(e.target instanceof HTMLInputElement) || !e.target.matches("[data-find]")) return;
    find = e.target.value;
    const o = openPop;
    values = null;
    pop.querySelector(".opts")!.replaceChildren();
    cancelValues();
    valueTimer = setTimeout(() => loadValues(o), 150);
  });
  pop.addEventListener("change", (e) => {
    if (openPop?.key == null || !(e.target instanceof HTMLInputElement)) return;
    const { scope, key } = openPop;
    if (e.target.matches("input[data-v]")) {
      const w = conds(scope)[key], chosen = new Set(w?.v ?? []);
      e.target.checked ? chosen.add(e.target.dataset.v!) : chosen.delete(e.target.dataset.v!);
      setCondition(scope, key, { m: w?.m === "out" ? "out" : "in", v: [...chosen].sort() });
    } else if (e.target.matches("[data-lo], [data-hi]")) {
      const read = (sel: string) => {
        const v = pop.querySelector<HTMLInputElement>(sel)!.value;
        return v === "" || !Number.isFinite(+v) ? undefined : +v;
      };
      const w: Condition = { m: "range" }, lo = read("[data-lo]"), hi = read("[data-hi]");
      if (lo !== undefined) w.lo = lo;
      if (hi !== undefined) w.hi = hi;
      setCondition(scope, key, w);
    }
  });
  pop.addEventListener("click", (e) => {
    if (!(e.target instanceof Element) || !openPop) return;
    const add = e.target.closest<HTMLElement>("[data-add]");
    if (add?.dataset.add != null) {
      e.stopPropagation();
      pending = { scope: openPop.scope, key: add.dataset.add };
      pop.hidden = true;
      render();
      openCondition(pending);
      return;
    }
    if (openPop.key == null) return;
    if (e.target.closest("[data-any]")) {
      const { scope, key } = openPop, d = dim(key);
      pending = null;
      closePop();
      setCondition(scope, key, d?.kind === "range" ? { m: "range" } : { m: "in", v: [] });
      return;
    }
    const mode = e.target.closest<HTMLElement>("[data-mode]");
    if (mode?.dataset.mode === "in" || mode?.dataset.mode === "out") {
      const { scope, key } = openPop;
      setCondition(scope, key, { m: mode.dataset.mode, v: conds(scope)[key]?.v ?? [] });
    }
  });

  document.addEventListener("click", (e) => {
    if (openPop && e.target instanceof Element && !pop.contains(e.target) && !e.target.closest(".pick, .add")) closePop();
  });

  return {
    shownKeys,
    isOpen: (key: string | null, scope: Scope) => openPop !== null && openPop.scope === scope && openPop.key === key,
    get opened() { return openPop !== null; },
    open: (key: string | null, scope: Scope) => openCondition({ scope, key }),
    close: closePop,
    refresh() {
      if (openPop) popover();
    },
    reloadValues,
  };
}
