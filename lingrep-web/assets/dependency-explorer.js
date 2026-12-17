import { t } from "./i18n.js";
import { count } from "./numbers.js";
import { insertAtCursor, selectSource } from "./editor/pattern-editor.js";

export function freshName(source) {
  const used = new Set(source.match(/[\p{L}\p{N}_]+/gu));
  let name = "explore";
  for (let i = 2; used.has(name); i++) name = "explore" + i;
  return name;
}

export function startAt(words, id) {
  const { upos } = words[id];
  const filters = upos && upos !== "_" ? { upos } : {};
  return { words, nodes: [{ name: "start", id, filters }], focus: "start", serial: 1 };
}

function copyDraft(draft) {
  return { ...draft, nodes: structuredClone(draft.nodes) };
}

function focused(draft) {
  return draft.nodes.find(node => node.name === draft.focus);
}

function adjacent(words, id) {
  const edges = [];
  if (words[id].head >= 0) edges.push({ id: words[id].head, rel: "^" + words[id].rel });
  words.forEach((word, i) => {
    if (word.head === id) edges.push({ id: i, rel: word.rel });
  });
  return edges;
}

const validRelation = label => /^\^?[\p{L}\p{N}_]+(?::[\p{L}\p{N}_-]+)*$/u.test(label);

export function visit(draft, id) {
  const { words, nodes } = draft;
  const queue = [id], next = new Map([[id, null]]);
  for (const i of queue) {
    const bound = nodes.find(node => node.id === i);
    if (bound) {
      const path = [];
      for (let j = i; j !== id; j = next.get(j)) {
        const child = next.get(j);
        const rel = words[child].head === j ? words[child].rel : "^" + words[j].rel;
        if (!validRelation(rel)) return false;
        path.push({ rel, id: child });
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

export function fromExample(draft, example) {
  const nodes = draft.nodes.map(node => ({ ...node, id: example.bindings[node.name] }));
  const result = { ...draft, words: example.tokens, nodes };
  if (nodes.some(n => !example.tokens[n.id]) || !visit(result, example.next)) return null;
  return result;
}

function descendants(draft) {
  const names = new Set([draft.focus]);
  for (const node of draft.nodes) if (names.has(node.parent)) names.add(node.name);
  return names;
}

export function prune(draft) {
  if (draft.focus === "start") return;
  const removed = descendants(draft);
  draft.focus = focused(draft).parent;
  draft.nodes = draft.nodes.filter(n => !removed.has(n.name));
}

function literal(text) {
  return text.replace(/[^\p{L}\p{M}\p{N}_]/gu, ch =>
    ch.length === 1 ? "\\u" + ch.charCodeAt(0).toString(16).padStart(4, "0") : ch);
}

export function pattern(draft, name) {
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

function element(tag, text = "") {
  const el = document.createElement(tag);
  el.textContent = text;
  return el;
}

function button(text, action) {
  const el = element("button", text);
  el.type = "button";
  el.onclick = action;
  return el;
}

function wordButton(draft, id, choose, tree) {
  const word = draft.words[id];
  const binding = draft.nodes.find(n => n.id === id);
  const el = button("", () => choose(id));
  el.dataset.word = id;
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

function renderTree(container, draft, choose, remove) {
  const children = draft.words.map(() => []), roots = [];
  draft.words.forEach((w, i) => (children[w.head] || roots).push(i));
  const path = new Set();
  for (let id = focused(draft).id; id >= 0 && !path.has(id); id = draft.words[id].head) path.add(id);
  const fragment = document.createDocumentFragment();
  const queue = roots.map(id => ({ id, parent: fragment }));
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

function summary(counts, base) {
  const metric = key => {
    const diff = counts[key] - base?.[key];
    return count(counts[key]) + (!diff ? "" : " (" + (diff > 0 ? "+" : "") + count(diff) + ")");
  };
  return t("explore.totals", { matches: metric("matches"), starts: metric("starts") });
}

function filterGroup(key) {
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

function filterLabel(key) {
  if (key.startsWith("feat.")) return key.slice(5);
  if (key.startsWith("suw.")) key = "unidic." + key.slice(4);
  if (key.startsWith("misc.") || key.startsWith("miscset.")) {
    const suffix = key.slice(key.indexOf(".") + 1);
    if (suffix.startsWith("raw.x")) {
      return new TextDecoder().decode(Uint8Array.from(suffix.slice(5).match(/../g), hex => parseInt(hex, 16)));
    }
    return suffix.split(".").map(part => part[0].toUpperCase() + part.slice(1)).join("");
  }
  return fieldLabels.has(key) ? t(fieldLabels.get(key)) : key;
}

function install(dialog) {
  const part = id => dialog.querySelector("#de-" + id);
  const editor = document.getElementById("corpus-pattern");
  const tree = part("tree"), choices = part("choices"), trail = part("trail");
  const sentence = part("sentence"), lx = part("lx");
  let opener, initial, draft, undo, pinned, result, previous, request, timer, name;
  const activeWord = () => tree.querySelector("[aria-current]");
  const activeBinding = () => trail.querySelector("[aria-current]");
  const source = () => pattern(draft, name);

  function change(next, swap = null) {
    undo.push({ draft, swap });
    draft = next;
    render();
  }

  function choose(id) {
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

  function toggleWord(id) {
    if (focused(draft).id === id && draft.focus !== "start") remove(draft.focus);
    else choose(id);
  }

  function comparison() {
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
    part("undo").disabled = !undo.length;
    part("remove").hidden = draft.focus === "start";
    part("pin").textContent = t(pinned ? "explore.unpin" : "explore.pin");
    part("pin").disabled = !result && !pinned;
    part("swap").hidden = !pinned;
    part("swap").disabled = !result;
    part("comparison").hidden = !pinned || !dialog.classList.contains("expanded");
    part("saved").textContent = pinned ? t("explore.pinned") + " · " + summary(pinned.result) : "";
    part("baseline").textContent = pinned ? pattern(pinned.draft, name) : "";
    if (result) {
      part("totals").textContent = summary(result, pinned?.result || previous)
        + (pinned ? " · " + t("explore.vsPin") : "");
    }
  }

  function renderChoices() {
    const local = new Map();
    for (const { id, rel } of adjacent(draft.words, focused(draft).id)) {
      if (draft.nodes.some(n => n.id === id) || !validRelation(rel)) continue;
      if (!local.has(rel)) local.set(rel, []);
      local.get(rel).push(id);
    }
    part("available").textContent = "";
    const table = element("table");
    const header = table.createTHead().insertRow();
    for (const key of ["explore.relation", "explore.here", "explore.starts", "explore.matches"]) {
      header.append(element("th", t(key)));
    }
    const body = table.createTBody();
    function addRow(relation, ids, example) {
      const row = body.insertRow();
      const add = button(relation, () => {
        if (ids.length) return choose(ids[0]);
        const next = fromExample(draft, example);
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

    const rows = new Map();
    for (const [relation, ids] of local) rows.set(relation, addRow(relation, ids));
    choices.replaceChildren(local.size ? table : element("p", "…"));

    return relations => {
      const counts = new Map();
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

  async function preview(updateCounts) {
    request?.abort();
    const controller = new AbortController();
    request = controller;
    part("preview").hidden = true;
    choices.setAttribute("aria-busy", "true");
    part("totals").textContent = t("explore.counting");
    try {
      const response = await fetch(opener.dataset.previewUrl, {
        method: "POST", headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ source: source(), focus: draft.focus }),
        signal: controller.signal,
      });
      if (!response.ok) throw new Error(String(response.status));
      const counts = await response.json();
      if (controller.signal.aborted) return;
      result = { ...counts, source: source() };
      const filter = part("filters").contains(document.activeElement) ? document.activeElement.closest("label") : null;
      const visible = filter?.checkVisibility() && filter.getBoundingClientRect().top < dialog.querySelector("footer").getBoundingClientRect().top
        && filter.getBoundingClientRect().bottom > sentence.getBoundingClientRect().bottom;
      updateCounts(counts.relations ?? []);
      renderDraft();
      if (visible) filter.scrollIntoView({ block: "nearest" });
    } catch (error) {
      if (controller.signal.aborted) return;
      part("totals").textContent = t(["404","409","410"].includes(error.message)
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
    const restore = [sentence, tree, trail, choices, part("filters")].find(el => el.contains(prior));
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
    const filters = part("filters");
    filters.replaceChildren();
    const fields = { upos: word.upos, lemma: word.lemma, surface: word.text,
      xpos: word.attributes?.xpos, text: word.attributes?.text, "dep.rel": word.rel, ...word.attributes };
    const groups = new Map();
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
        groups.get(group).append(label);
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
        : restore === filters ? [...filters.querySelectorAll("input")].find(box => box.dataset.key === prior.dataset.key && box.value === prior.value)
        : restore.querySelector("[aria-current]");
      target?.focus({ preventScroll: true });
      if (restore === filters) target?.closest("label").scrollIntoView({ block: "nearest" });
    }
    const live = document.querySelector("[data-live-search]").checked;
    choices.setAttribute("aria-busy", String(live));
    part("preview").hidden = live;
    part("totals").textContent = live ? t("explore.counting") : t("explore.paused");
    const refresh = () => preview(updateCounts);
    part("preview").onclick = refresh;
    if (live) timer = setTimeout(refresh, 100);
  }

  part("pin").onclick = () => {
    pinned = pinned ? null : comparison();
    renderDraft();
  };
  part("swap").onclick = () => {
    const target = pinned;
    pinned = comparison();
    change(target.draft, target);
  };
  part("expand").onclick = () => {
    const open = dialog.classList.toggle("expanded");
    part("expand").setAttribute("aria-expanded", String(open));
    part("expand").textContent = t(open ? "explore.compact" : "explore.expand");
    renderDraft();
  };
  part("reset").onclick = () => change(initial);
  part("undo").onclick = () => {
    if (!undo.length) return;
    const last = undo.pop();
    draft = last.draft;
    if (last.swap) pinned = last.swap;
    render();
  };
  function remove(name, confirmLeaf = false) {
    const next = copyDraft(draft);
    next.focus = name;
    const removed = descendants(next);
    prune(next);
    if (removed.size === 1 && !confirmLeaf) return change(next);
    const names = draft.nodes.filter(n => removed.has(n.name))
      .map(n => "$" + n.name + " (" + draft.words[n.id].text + ")").join(", ");
    part("impact").textContent = t("explore.impact", { names });
    const confirm = part("confirm");
    confirm.returnValue = "";
    confirm.onclose = () => {
      confirm.onclose = null;
      if (confirm.returnValue !== "remove") return;
      change(next);
      activeBinding().focus();
    };
    confirm.showModal();
  }
  part("remove").onclick = () => remove(draft.focus, true);
  part("close").onclick = () => dialog.close();
  part("apply").onclick = () => {
    const end = editor.value.length;
    const addition = (editor.value.trim() ? "\n\n" : "") + pattern(draft, freshName(editor.value));
    dialog.close();
    document.dispatchEvent(new CustomEvent("lingrep-web:query-restored"));
    selectSource(editor, end);
    insertAtCursor(editor, addition);
  };
  dialog.onclose = () => {
    clearTimeout(timer);
    request?.abort();
    part("preview").onclick = null;
    undo = [];
    initial = draft = result = pinned = previous = opener = null;
  };

  function jump() {
    (choices.querySelector("button:enabled") || activeBinding()).focus();
  }
  part("to-relations").onclick = jump;
  dialog.addEventListener("keydown", event => {
    if (part("confirm").open) return;
    const target = event.target;
    let next;
    if (event.altKey && event.key.toLowerCase() === "r") {
      event.preventDefault();
      jump();
      return;
    }
    if (target.hasAttribute("data-remove") && !event.altKey) return;
    if (event.altKey && event.key.toLowerCase() === "t") next = activeWord();
    else if (tree.contains(target) && event.key === "ArrowLeft") {
      next = tree.querySelector('[data-word="' + draft.words[target.dataset.word].head + '"]');
    } else if (tree.contains(target) && event.key === "ArrowRight") {
      next = target.parentElement.querySelector(":scope > ul [data-word]");
    } else {
      const list = [tree, choices, sentence, trail].find(el => el.contains(target));
      if (!list) return;
      const keys = list === tree || list === choices ? ["ArrowUp","ArrowDown"] : ["ArrowLeft","ArrowRight"];
      if (!keys.includes(event.key)) return;
      const buttons = [...list.querySelectorAll("button:enabled:not([data-remove])")];
      next = buttons[buttons.indexOf(target) + (event.key === keys[0] ? -1 : 1)];
    }
    if (next) {
      event.preventDefault();
      next.focus();
    }
  });

  document.addEventListener("click", event => {
    const trigger = event.target.closest("[data-explore-tree]");
    if (!trigger) return;
    opener = trigger;
    const words = JSON.parse(trigger.dataset.exploreTree);
    const id = Number(trigger.dataset.start || 1) - 1;
    if (!words[id]) return;
    initial = draft = startAt(words, id);
    undo = [];
    name = freshName(editor.value);
    dialog.showModal();
    dialog.querySelector(".de-body").scrollTop = 0;
    render();
    activeWord()?.focus({ preventScroll: true });
  });
}

if (typeof document !== "undefined") {
  const dialog = document.querySelector("#dependency-explorer");
  if (dialog) install(dialog);
}

function installInventory(dialog) {
  const search = dialog.querySelector("input");
  const status = dialog.querySelector("[role=status]");
  const list = dialog.querySelector(".annotation-fields");
  let request;

  function row(key, field, value, words) {
    const div = element("div");
    div.className = "annotation-value";
    const test = "[" + key + (field.set ? " has " : "=") + literal(value) + "]";
    div.append(element("code", value), element("small", count(words)));
    if (value) {
      const add = button(t("annotations.add"), () => {
        const editor = document.getElementById("corpus-pattern");
        const addition = (editor.value.trim() ? "\n\n" : "") + freshName(editor.value) + " := " + test + ".";
        dialog.close();
        document.dispatchEvent(new CustomEvent("lingrep-web:query-restored"));
        selectSource(editor, editor.value.length);
        insertAtCursor(editor, addition);
      });
      add.className = "btn btn-compact";
      add.title = test;
      add.setAttribute("aria-label", add.textContent + " " + test);
      div.append(add);
    }
    return div;
  }

  function show({ words, fields }) {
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
    search.oninput = () => {
      const filter = search.value.trim().toLowerCase();
      let visible = 0;
      for (const detail of list.children) {
        detail.hidden = !detail.dataset.key.toLowerCase().includes(filter);
        if (!detail.hidden) visible++;
      }
      status.textContent = t("annotations.totals", { fields: count(visible), words: count(words) });
    };
    search.oninput();
  }

  dialog.onclose = () => {
    request?.abort();
    search.oninput = null;
    list.replaceChildren();
  };
  document.addEventListener("click", async event => {
    const trigger = event.target.closest("[data-annotations]");
    if (!trigger) return;
    const context = trigger.closest("[data-token-keys]");
    request = new AbortController();
    const { signal } = request;
    status.textContent = t("annotations.loading");
    search.value = "";
    dialog.showModal();
    try {
      const response = await fetch("api/annotations?k=" + encodeURIComponent(trigger.dataset.annotations), { signal });
      if (!response.ok) throw new Error("inventory");
      const result = await response.json();
      if (signal.aborted || !trigger.isConnected) return;
      context.dataset.tokenKeys = [...new Set([...context.dataset.tokenKeys.split(" "), ...Object.keys(result.fields)])].join(" ");
      show(result);
    } catch {
      if (!signal.aborted) status.textContent = t("annotations.failed");
    }
  });
}

if (typeof document !== "undefined") {
  const inventory = document.getElementById("annotation-browser");
  if (inventory) installInventory(inventory);
}
