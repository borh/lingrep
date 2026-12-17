import { t } from "./i18n.js";
import { count } from "./numbers.js";
import { insertAtCursor, selectSource } from "./editor/pattern-editor.js";

type Attribute = string | string[];
interface Word {
  text: string;
  lemma: string;
  upos: string;
  head: number;
  rel: string;
  attributes?: Record<string, Attribute>;
}
type Binding = { name: string; id: number; filters: Record<string, Attribute> } & (
  | {parent?: never; rel?: never}
  | {parent: string; rel: string}
);
interface Draft {
  words: readonly Word[];
  nodes: Binding[];
  focus: string;
  serial: number;
}
type Example = {tokens: Word[]; bindings: Record<string, number>; next: number};
type Counts = {matches: number; starts: number};
type Relation = Counts & {relation: string; example: Example | null};
type Preview = Counts & {relations: Relation[]};
type Comparison = {draft: Draft; result: Counts};
type Coverage = {set: boolean; words: number; values: Record<string, number>; truncated: boolean};
type Inventory = {words: number; fields: Record<string, Coverage>};

export function freshName(source: string) {
  const used = new Set(source.match(/[\p{L}\p{N}_]+/gu));
  let name = "explore";
  for (let i = 2; used.has(name); i++) name = "explore" + i;
  return name;
}

export function startAt(words: readonly Word[], id: number): Draft {
  const { upos } = words[id];
  const filters: Binding["filters"] = upos && upos !== "_" ? { upos } : {};
  return { words, nodes: [{ name: "start", id, filters }], focus: "start", serial: 1 };
}

function copyDraft(draft: Draft): Draft {
  return { ...draft, nodes: structuredClone(draft.nodes) };
}

function focused(draft: Draft) {
  return draft.nodes.find(node => node.name === draft.focus)!;
}

function adjacent(words: readonly Word[], id: number) {
  const edges: {id: number; rel: string}[] = [];
  if (words[id].head >= 0) edges.push({ id: words[id].head, rel: "^" + words[id].rel });
  words.forEach((word, i) => {
    if (word.head === id) edges.push({ id: i, rel: word.rel });
  });
  return edges;
}

const validRelation = (label: string) => /^\^?[\p{L}\p{N}_]+(?::[\p{L}\p{N}_-]+)*$/u.test(label);

export function visit(draft: Draft, id: number) {
  const { words, nodes } = draft;
  const queue = [id], next = new Map<number, number>([[id, id]]);
  for (const i of queue) {
    const bound = nodes.find(node => node.id === i);
    if (bound) {
      const path = [];
      for (let j = i; j !== id;) {
        const child = next.get(j)!;
        const rel = words[child].head === j ? words[child].rel : "^" + words[j].rel;
        if (!validRelation(rel)) return false;
        path.push({ rel, id: child });
        j = child;
      }
      draft.focus = bound.name;
      for (const step of path) {
        const name = "n" + draft.serial++;
        nodes.push({ ...step, name, parent: draft.focus, filters: {} });
        draft.focus = name;
      }
      return true;
    }
    for (const edge of adjacent(words, i)) {
      if (next.has(edge.id)) continue;
      next.set(edge.id, i);
      queue.push(edge.id);
    }
  }
  return false;
}

export function fromExample(draft: Draft, example: Example) {
  const nodes = draft.nodes.map(node => ({ ...node, id: example.bindings[node.name] }));
  const result = { ...draft, words: example.tokens, nodes };
  if (nodes.some(n => !example.tokens[n.id]) || !visit(result, example.next)) return null;
  return result;
}

function descendants(draft: Draft) {
  const names = new Set([draft.focus]);
  for (const node of draft.nodes) if (node.parent && names.has(node.parent)) names.add(node.name);
  return names;
}

export function prune(draft: Draft) {
  const removed = descendants(draft);
  const parent = focused(draft).parent;
  if (!parent) return removed;
  draft.focus = parent;
  draft.nodes = draft.nodes.filter(n => !removed.has(n.name));
  return removed;
}

function literal(text: string) {
  return text.replace(/[^\p{L}\p{M}\p{N}_]/gu, ch =>
    ch.length === 1 ? "\\u" + ch.charCodeAt(0).toString(16).padStart(4, "0") : ch);
}

export function pattern(draft: Draft, name: string) {
  const terms = draft.nodes.map(node => {
    const filters = Object.entries(node.filters).flatMap(([key, value]) =>
      Array.isArray(value) ? value.map(v => key + " has " + literal(v)) : key + "=" + literal(value));
    const term = node.name + ":[" + filters.join(" & ") + "]";
    if (!node.parent) return term;
    return node.rel.startsWith("^")
      ? term + " -[" + node.rel.slice(1) + "]-> $" + node.parent
      : "$" + node.parent + " -[" + node.rel + "]-> " + term;
  });
  const first = terms.shift();
  return name + " := " + first + (terms.length ? "\n  where " + terms.join(",\n        ") : "") + ".";
}

function element<K extends keyof HTMLElementTagNameMap>(tag: K, text = "") {
  const el = document.createElement(tag);
  el.textContent = text;
  return el;
}

function button(text: string, action: () => void) {
  const el = element("button", text);
  el.type = "button";
  el.onclick = action;
  return el;
}

function wordButton(draft: Draft, id: number, choose: (id: number) => void, tree: boolean) {
  const word = draft.words[id];
  const binding = draft.nodes.find(n => n.id === id);
  const el = button("", () => choose(id));
  el.dataset.word = String(id);
  el.title = [word.lemma, word.upos, word.rel].filter(Boolean).join(" · ");
  if (tree) el.append(element("code", word.rel));
  el.append(element("span", word.text));
  if (tree) el.append(element("small", word.upos + " · #" + (id + 1)));
  if (binding) {
    el.dataset.bound = binding.name;
    if (tree) el.append(element("b", "$" + binding.name));
    if (binding.name === draft.focus) el.setAttribute("aria-current", "true");
  }
  return el;
}

function renderTree(container: HTMLElement, draft: Draft, choose: (id: number) => void, remove: (name: string) => void) {
  const children = draft.words.map<number[]>(() => []), roots: number[] = [];
  draft.words.forEach((w, i) => (children[w.head] || roots).push(i));
  const path = new Set<number>();
  for (let id = focused(draft).id; id >= 0 && !path.has(id); id = draft.words[id].head) path.add(id);
  const fragment = document.createDocumentFragment();
  const queue: {id: number; parent: DocumentFragment | HTMLLIElement}[] = roots.map(id => ({ id, parent: fragment }));
  for (const { id, parent } of queue) {
    const word = wordButton(draft, id, choose, true);
    parent.append(word);
    const name = word.dataset.bound;
    if (name && name !== "start") {
      const clear = button("×", () => remove(name));
      clear.dataset.remove = name;
      clear.title = t("explore.removeWord", { word: draft.words[id].text, name: "$" + name });
      clear.setAttribute("aria-label", clear.title);
      parent.append(clear);
    }
    if (!children[id].length) continue;
    const list = element("ul");
    parent.append(list);
    for (const child of children[id].sort((a,b) => Number(path.has(b)) - Number(path.has(a)))) {
      const item = element("li");
      list.append(item);
      queue.push({ id: child, parent: item });
    }
  }
  container.replaceChildren(fragment);
}

function summary(counts: Counts, base?: Counts) {
  const metric = (key: keyof Counts) => {
    const diff = base ? counts[key] - base[key] : 0;
    return count(counts[key]) + (!diff ? "" : " (" + (diff > 0 ? "+" : "") + count(diff) + ")");
  };
  return t("explore.totals", { matches: metric("matches"), starts: metric("starts") });
}

function filterGroup(key: string) {
  if (key.startsWith("unidic.")) return "unidic";
  if (key.startsWith("suw.")) return "suw";
  if (key.startsWith("luw.")) return "luw";
  if (key.startsWith("feat.") || key.startsWith("morph.")) return "morphology";
  if (key.startsWith("misc") || key.startsWith("conllu.")) return "annotations";
  return "word";
}

const fieldLabels = new Map([
  ["upos", "explore.upos"],
  ["lemma", "explore.lemma"],
  ["surface", "explore.surface"],
  ["xpos", "explore.xpos"],
  ["text", "explore.text"],
  ["dep.rel", "explore.dep.rel"],
  ["luw.lemma", "explore.luw.lemma"],
  ["luw.reading", "explore.luw.reading"],
  ["morph.segment", "explore.morph.segment"],
  ["morph.gloss", "explore.morph.gloss"],
  ["morph.pair", "explore.morph.pair"],
  ["unidic.form", "explore.unidic.form"],
  ["unidic.formbase", "explore.unidic.formbase"],
  ["unidic.lform", "explore.unidic.lform"],
  ["unidic.lemma", "explore.unidic.lemma"],
  ["unidic.orth", "explore.unidic.orth"],
  ["unidic.orthbase", "explore.unidic.orthbase"],
  ["unidic.pron", "explore.unidic.pron"],
  ["unidic.pronbase", "explore.unidic.pronbase"],
]);

function filterLabel(key: string) {
  if (key.startsWith("feat.")) return key.slice(5);
  if (key.startsWith("suw.")) key = "unidic." + key.slice(4);
  if (key.startsWith("misc.") || key.startsWith("miscset.")) {
    const suffix = key.slice(key.indexOf(".") + 1);
    if (suffix.startsWith("raw.x")) {
      return new TextDecoder().decode(Uint8Array.from(suffix.slice(5).match(/../g) ?? [], hex => parseInt(hex, 16)));
    }
    return suffix.split(".").map(part => part[0].toUpperCase() + part.slice(1)).join("");
  }
  const label = fieldLabels.get(key);
  return label ? t(label) : key;
}

function appendPattern(dialog: HTMLDialogElement, editor: HTMLTextAreaElement, source: string) {
  const end = editor.value.length;
  const addition = (editor.value.trim() ? "\n\n" : "") + source;
  dialog.close();
  document.dispatchEvent(new CustomEvent("lingrep-web:query-restored"));
  selectSource(editor, end);
  insertAtCursor(editor, addition);
}

function openExplorer(dialog: HTMLDialogElement, editor: HTMLTextAreaElement, initial: Draft, previewUrl: string, signal: AbortSignal) {
  const part = <T extends HTMLElement = HTMLElement>(id: string) => dialog.querySelector<T>("#de-" + id)!;
  const tree = part("tree"), choices = part("choices"), trail = part("trail");
  const sentence = part("sentence"), lx = part("lx"), filters = part("filters");
  const confirm = part<HTMLDialogElement>("confirm");
  const name = freshName(editor.value);
  const undo: {draft: Draft; swap: Comparison | null}[] = [];
  let draft = initial;
  let pinned: Comparison | null = null;
  let result: (Counts & {source: string}) | null = null;
  let previous: Counts | undefined;
  let request: AbortController | undefined;
  let timer: number | undefined;
  const activeWord = () => tree.querySelector<HTMLElement>("[aria-current]");
  const activeBinding = () => trail.querySelector<HTMLElement>("[aria-current]");
  const source = () => pattern(draft, name);
  const onClick = (id: string, action: () => void) => part(id).addEventListener("click", action, {signal});

  function change(next: Draft, swap: Comparison | null = null) {
    undo.push({ draft, swap });
    draft = next;
    render();
  }

  function choose(id: number) {
    const next = copyDraft(draft);
    if (!visit(next, id)) {
      part("totals").textContent = t("explore.unavailable");
      return;
    }
    if (next.focus === draft.focus) return;
    if (next.nodes.length === draft.nodes.length) {
      draft = next;
      render();
    } else change(next);
  }

  function toggleWord(id: number) {
    if (focused(draft).id === id && draft.focus !== "start") remove(draft.focus);
    else choose(id);
  }

  function comparison(result: Counts): Comparison {
    return { draft, result: { matches: result.matches, starts: result.starts } };
  }

  function renderDraft() {
    const lines = source().split("\n");
    const selected = lines.findIndex(line => line.includes(draft.focus + ":["));
    const mark = element("mark", lines[selected]);
    lx.replaceChildren(...lines.flatMap((line, i) => [i ? "\n" : "", i === selected ? mark : line]));
    const height = parseFloat(getComputedStyle(lx).lineHeight);
    const row = Math.floor(mark.offsetTop / height);
    lx.scrollTop = Math.max(0, row - 1) * height;
    part<HTMLButtonElement>("undo").disabled = !undo.length;
    part("remove").hidden = draft.focus === "start";
    part("pin").textContent = t(pinned ? "explore.unpin" : "explore.pin");
    part<HTMLButtonElement>("pin").disabled = !result && !pinned;
    part("swap").hidden = !pinned;
    part<HTMLButtonElement>("swap").disabled = !result;
    part("comparison").hidden = !pinned || !dialog.classList.contains("expanded");
    part("saved").textContent = pinned ? t("explore.pinned") + " · " + summary(pinned.result) : "";
    part("baseline").textContent = pinned ? pattern(pinned.draft, name) : "";
    if (result) {
      part("totals").textContent = summary(result, pinned?.result || previous)
        + (pinned ? " · " + t("explore.vsPin") : "");
    }
  }

  function renderChoices() {
    const local = new Map<string, number[]>();
    for (const { id, rel } of adjacent(draft.words, focused(draft).id)) {
      if (draft.nodes.some(n => n.id === id) || !validRelation(rel)) continue;
      if (!local.has(rel)) local.set(rel, []);
      local.get(rel)!.push(id);
    }
    part("available").textContent = "";
    const table = element("table");
    const header = table.createTHead().insertRow();
    for (const key of ["explore.relation", "explore.here", "explore.starts", "explore.matches"]) {
      header.append(element("th", t(key)));
    }
    const body = table.createTBody();
    function addRow(relation: string, ids: number[], example?: Example | null) {
      const row = body.insertRow();
      const add = button(relation, () => {
        if (ids.length) return choose(ids[0]);
        const next = example && fromExample(draft, example);
        if (next) change(next);
      });
      add.dataset.rel = relation;
      add.disabled = !ids.length && !example;
      if (add.disabled) add.title = t("explore.unavailable");
      row.insertCell().append(add);
      row.insertCell().textContent = ids.map(id => draft.words[id].text).join(", ") || "—";
      row.insertCell().textContent = "—";
      row.insertCell().textContent = "—";
      return row;
    }

    const rows = new Map<string, HTMLTableRowElement>();
    for (const [relation, ids] of local) rows.set(relation, addRow(relation, ids));
    choices.replaceChildren(local.size ? table : element("p", "…"));

    return (relations: Relation[]) => {
      const counts = new Map<string, Relation>();
      for (const entry of relations) {
        if (validRelation(entry.relation)) counts.set(entry.relation, entry);
      }
      for (const [relation, { example }] of counts) {
        if (rows.has(relation)) continue;
        const row = addRow(relation, [], example);
        if (local.size && rows.size === local.size) row.className = "de-elsewhere";
        rows.set(relation, row);
      }
      for (const [relation, row] of rows) {
        const entry = counts.get(relation);
        row.cells[2].textContent = count(entry?.starts ?? 0);
        row.cells[3].textContent = count(entry?.matches ?? 0);
      }
      part("available").textContent = count(rows.size);
      if (!local.size) choices.replaceChildren(rows.size ? table : element("p", t("explore.leaf")));
    };
  }

  async function preview(updateCounts: ReturnType<typeof renderChoices>) {
    request?.abort();
    const controller = new AbortController();
    request = controller;
    part("preview").hidden = true;
    choices.setAttribute("aria-busy", "true");
    part("totals").textContent = t("explore.counting");
    try {
      const response = await fetch(previewUrl, {
        method: "POST", headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ source: source(), focus: draft.focus }),
        signal: controller.signal,
      });
      if (!response.ok) throw new Error(String(response.status));
      const counts: Preview = await response.json();
      if (controller.signal.aborted || !dialog.open) return;
      result = { matches: counts.matches, starts: counts.starts, source: source() };
      const filter = filters.contains(document.activeElement) ? document.activeElement?.closest("label") : null;
      const visible = filter?.checkVisibility() && filter.getBoundingClientRect().top < dialog.querySelector("footer")!.getBoundingClientRect().top
        && filter.getBoundingClientRect().bottom > sentence.getBoundingClientRect().bottom;
      updateCounts(counts.relations ?? []);
      renderDraft();
      if (visible && filter) filter.scrollIntoView({ block: "nearest" });
    } catch (error) {
      if (controller.signal.aborted || !dialog.open) return;
      part("totals").textContent = t(error instanceof Error && ["404","409","410"].includes(error.message)
        ? "explore.stale" : "explore.failed");
      part("preview").hidden = false;
    } finally {
      if (!controller.signal.aborted) choices.setAttribute("aria-busy", "false");
    }
  }

  function render() {
    clearTimeout(timer);
    request?.abort();
    if (result && result.source !== source()) previous = { matches: result.matches, starts: result.starts };
    result = null;
    const node = focused(draft), word = draft.words[node.id];
    const prior = document.activeElement;
    const restore = [sentence, tree, trail, choices, filters].find(el => el.contains(prior));
    sentence.replaceChildren(...draft.words.map((_, i) => wordButton(draft, i, toggleWord, false)));
    renderTree(tree, draft, toggleWord, remove);
    trail.replaceChildren(...draft.nodes.map(n => {
      const el = button("$" + n.name + " · " + draft.words[n.id].text, () => choose(n.id));
      if (n.name === draft.focus) el.setAttribute("aria-current", "true");
      if (n.rel) el.append(element("small", "$" + n.parent + " " + n.rel));
      return el;
    }));
    part("heading").textContent = t("explore.from", { name: "$" + node.name });
    part("require").textContent = t("explore.require", { word: word.text });
    filters.replaceChildren();
    const fields = { upos: word.upos, lemma: word.lemma, surface: word.text,
      xpos: word.attributes?.xpos, text: word.attributes?.text, "dep.rel": word.rel, ...word.attributes };
    const groups = new Map<string, HTMLFieldSetElement>();
    for (const [key, field] of Object.entries(fields)) {
      const set = Array.isArray(field);
      for (const value of set ? field : [field]) {
        if (!value || value === "_") continue;
        const label = element("label");
        const box = element("input");
        box.type = "checkbox";
        box.checked = set ? !!node.filters[key]?.includes(value) : node.filters[key] === value;
        box.dataset.key = key;
        box.value = value;
        box.onchange = () => {
          const next = copyDraft(draft), updated = focused(next).filters;
          if (set) {
            const values = new Set(updated[key]);
            if (box.checked) values.add(value);
            else values.delete(value);
            if (values.size) updated[key] = [...values];
            else delete updated[key];
          } else if (box.checked) updated[key] = value;
          else delete updated[key];
          change(next);
        };
        label.title = key;
        label.append(box, filterLabel(key), element("strong", value));
        const group = filterGroup(key);
        if (!groups.has(group)) groups.set(group, element("fieldset"));
        groups.get(group)!.append(label);
      }
    }
    for (const [group, title] of [
      ["word"], ["morphology", "explore.group.morphology"], ["unidic", "explore.group.unidic"],
      ["suw", "explore.group.suw"], ["luw", "explore.group.luw"], ["annotations", "explore.group.annotations"],
    ]) {
      const section = groups.get(group);
      if (!section) continue;
      if (title) section.prepend(element("legend", t(title)));
      filters.append(section);
    }
    const updateCounts = renderChoices();
    choices.scrollTop = 0;
    renderDraft();
    if (restore !== filters) {
      for (const item of [activeWord(), activeBinding(), sentence.querySelector("[aria-current]")]) {
        item?.scrollIntoView({ block: "nearest", inline: "nearest" });
      }
    }
    if (restore) {
      const target = restore === choices ? activeBinding()
        : restore === filters && prior instanceof HTMLInputElement ? [...filters.querySelectorAll("input")].find(box => box.dataset.key === prior.dataset.key && box.value === prior.value)
        : restore.querySelector<HTMLElement>("[aria-current]");
      target?.focus({ preventScroll: true });
      if (restore === filters) target?.closest("label")?.scrollIntoView({ block: "nearest" });
    }
    const live = document.querySelector<HTMLInputElement>("[data-live-search]")!.checked;
    choices.setAttribute("aria-busy", String(live));
    part("preview").hidden = live;
    part("totals").textContent = live ? t("explore.counting") : t("explore.paused");
    const refresh = () => preview(updateCounts);
    part("preview").onclick = refresh;
    if (live) timer = setTimeout(refresh, 100);
  }

  onClick("pin", () => {
    pinned = !pinned && result ? comparison(result) : null;
    renderDraft();
  });
  onClick("swap", () => {
    if (!pinned || !result) return;
    const target = pinned;
    pinned = comparison(result);
    change(target.draft, target);
  });
  onClick("expand", () => {
    const open = dialog.classList.toggle("expanded");
    part("expand").setAttribute("aria-expanded", String(open));
    part("expand").textContent = t(open ? "explore.compact" : "explore.expand");
    renderDraft();
  });
  onClick("reset", () => change(initial));
  onClick("undo", () => {
    const last = undo.pop();
    if (!last) return;
    draft = last.draft;
    if (last.swap) pinned = last.swap;
    render();
  });
  function remove(name: string, confirmLeaf = false) {
    const next = copyDraft(draft);
    next.focus = name;
    const removed = prune(next);
    if (removed.size === 1 && !confirmLeaf) return change(next);
    const names = draft.nodes.filter(n => removed.has(n.name))
      .map(n => "$" + n.name + " (" + draft.words[n.id].text + ")").join(", ");
    part("impact").textContent = t("explore.impact", { names });
    confirm.returnValue = "";
    confirm.onclose = () => {
      confirm.onclose = null;
      if (confirm.returnValue !== "remove") return;
      change(next);
      activeBinding()?.focus();
    };
    confirm.showModal();
  }
  onClick("remove", () => remove(draft.focus, true));
  onClick("close", () => dialog.close());
  onClick("apply", () => appendPattern(dialog, editor, pattern(draft, freshName(editor.value))));

  function jump() {
    (choices.querySelector<HTMLButtonElement>("button:enabled") || activeBinding())?.focus();
  }
  onClick("to-relations", jump);
  dialog.addEventListener("keydown", event => {
    if (confirm.open) return;
    const target = event.target;
    if (!(target instanceof HTMLElement)) return;
    let next: HTMLElement | null | undefined;
    if (event.altKey && event.key.toLowerCase() === "r") {
      event.preventDefault();
      jump();
      return;
    }
    if (target.hasAttribute("data-remove") && !event.altKey) return;
    if (event.altKey && event.key.toLowerCase() === "t") next = activeWord();
    else if (tree.contains(target) && event.key === "ArrowLeft") {
      next = tree.querySelector<HTMLElement>('[data-word="' + draft.words[Number(target.dataset.word)].head + '"]');
    } else if (tree.contains(target) && event.key === "ArrowRight") {
      next = target.parentElement?.querySelector<HTMLElement>(":scope > ul [data-word]");
    } else {
      const list = [tree, choices, sentence, trail].find(el => el.contains(target));
      if (!list) return;
      const keys = list === tree || list === choices ? ["ArrowUp","ArrowDown"] : ["ArrowLeft","ArrowRight"];
      if (!keys.includes(event.key)) return;
      const buttons = [...list.querySelectorAll<HTMLElement>("button:enabled:not([data-remove])")];
      next = buttons[buttons.indexOf(target) + (event.key === keys[0] ? -1 : 1)];
    }
    if (next) {
      event.preventDefault();
      next.focus();
    }
  }, {signal});

  signal.addEventListener("abort", () => {
    clearTimeout(timer);
    request?.abort();
    part("preview").onclick = null;
    confirm.onclose = null;
    for (const container of [tree, sentence, trail, filters, choices]) container.replaceChildren();
  }, {once: true});
  dialog.showModal();
  dialog.querySelector(".de-body")!.scrollTop = 0;
  render();
  activeWord()?.focus({ preventScroll: true });
}

function installInventory(dialog: HTMLDialogElement, editor: HTMLTextAreaElement) {
  const search = dialog.querySelector("input")!;
  const status = dialog.querySelector("[role=status]")!;
  const list = dialog.querySelector(".annotation-fields")!;
  let request: AbortController | undefined;

  function row(key: string, field: Coverage, value: string, words: number) {
    const div = element("div");
    div.className = "annotation-value";
    const test = "[" + key + (field.set ? " has " : "=") + literal(value) + "]";
    div.append(element("code", value), element("small", count(words)));
    if (value) {
      const add = button(t("annotations.add"), () => {
        appendPattern(dialog, editor, freshName(editor.value) + " := " + test + ".");
      });
      add.className = "btn btn-compact";
      add.title = test;
      add.setAttribute("aria-label", add.textContent + " " + test);
      div.append(add);
    }
    return div;
  }

  function show({ words, fields }: Inventory) {
    const entries = Object.entries(fields).sort((a, b) => b[1].words - a[1].words);
    list.replaceChildren(...entries.map(([key, field]) => {
      const detail = element("details");
      detail.dataset.key = key;
      const summary = element("summary", key);
      summary.append(element("small", t("annotations.words", { words: count(field.words) })));
      detail.append(summary);
      detail.ontoggle = () => {
        if (!detail.open || detail.children.length > 1) return;
        if (field.truncated) detail.append(element("p", t("annotations.limited")));
        for (const [value, n] of Object.entries(field.values).sort((a,b) => b[1] - a[1])) {
          detail.append(row(key, field, value, n));
        }
      };
      return detail;
    }));
    const filterFields = () => {
      const filter = search.value.trim().toLowerCase();
      let visible = 0;
      for (const detail of list.querySelectorAll<HTMLDetailsElement>("details[data-key]")) {
        detail.hidden = !detail.dataset.key!.toLowerCase().includes(filter);
        if (!detail.hidden) visible++;
      }
      status.textContent = t("annotations.totals", { fields: count(visible), words: count(words) });
    };
    search.oninput = filterFields;
    filterFields();
  }

  dialog.onclose = () => {
    request?.abort();
    search.oninput = null;
    list.replaceChildren();
  };
  document.addEventListener("click", async event => {
    const trigger = (event.target as Element).closest<HTMLElement>("[data-annotations]");
    if (!trigger) return;
    const context = trigger.closest<HTMLElement>("[data-token-keys]")!;
    request = new AbortController();
    const { signal } = request;
    status.textContent = t("annotations.loading");
    search.value = "";
    dialog.showModal();
    try {
      const response = await fetch("api/annotations?k=" + encodeURIComponent(trigger.dataset.annotations!), { signal });
      if (!response.ok) throw new Error("inventory");
      const result: Inventory = await response.json();
      if (signal.aborted || !trigger.isConnected) return;
      context.dataset.tokenKeys = [...new Set([...context.dataset.tokenKeys!.split(" "), ...Object.keys(result.fields)])].join(" ");
      show(result);
    } catch {
      if (!signal.aborted) status.textContent = t("annotations.failed");
    }
  });
}

if (typeof document !== "undefined") {
  const editor = document.querySelector<HTMLTextAreaElement>("#corpus-pattern");
  const dialog = document.querySelector<HTMLDialogElement>("#dependency-explorer");
  if (editor && dialog) {
    let active: AbortController | undefined;
    dialog.addEventListener("close", () => {
      if (!dialog.open) active?.abort();
    });
    document.addEventListener("click", event => {
      const trigger = (event.target as Element).closest<HTMLElement>("[data-explore-tree]");
      if (!trigger || dialog.open) return;
      const words: Word[] = JSON.parse(trigger.dataset.exploreTree!);
      const id = Number(trigger.dataset.start || 1) - 1;
      if (!words[id]) return;
      active?.abort();
      active = new AbortController();
      openExplorer(dialog, editor, startAt(words, id), trigger.dataset.previewUrl!, active.signal);
    });
  }
  const inventory = document.querySelector<HTMLDialogElement>("#annotation-browser");
  if (editor && inventory) installInventory(inventory, editor);
}
