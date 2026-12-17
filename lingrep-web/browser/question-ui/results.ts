import { element, type Locale, type RunSnapshot, surfaceOf, textOf, type Token, type MatchRecord } from './model.js';

export const lineText = (row: MatchRecord) => textOf([...(row.left_context ?? []), ...row.tokens, ...(row.right_context ?? [])]);

export function selectLines(rows: readonly MatchRecord[], filter: string, limit: number) {
  const indices: number[] = [];
  const shownCounts = new Map<number, number>();
  for (let index = 0; index < rows.length && indices.length < limit; index++) {
    const row = rows[index];
    if (filter && !lineText(row).includes(filter)) continue;
    indices.push(index);
    const document = row.document_ordinal;
    shownCounts.set(document, (shownCounts.get(document) ?? 0) + 1);
  }
  return {indices, shownCounts};
}

const pickers = new WeakMap<HTMLDetailsElement, {
  run: RunSnapshot;
  locale: Locale;
  pattern: string;
  ordered: readonly string[];
}>();

export function renderPatternPicker(
  picker: HTMLDetailsElement,
  run: RunSnapshot,
  chosen: string,
  options: {locale: Locale; count: (n: number) => string; partialLabel: string; select: (pattern: string) => void},
) {
  const {locale, count, partialLabel} = options;
  const previous = pickers.get(picker);
  if (previous?.run === run && previous.locale === locale && previous.pattern === chosen) return;

  const complete = run.phase === 'complete';
  const names = run.definitions.length ? run.definitions : Object.keys(run.counts);
  const matched = names.reduce((n, name) => n + Number(run.counts[name] > 0), 0);
  const compact = names.length > 1 && names.length <= 4;
  picker.hidden = names.length < 2;
  if (!picker.hidden && !picker.hasAttribute('data-initialized')) {
    picker.open = compact;
    picker.dataset.initialized = '';
  }

  const summary = element('summary', picker);
  const total = count(Object.values(run.counts).reduce((sum, value) => sum + value, 0));
  const aggregate = locale === 'ja' ? `${names.length} 定義 · 合計 ${total} 件` : `${total} matches across ${names.length} definitions`;
  const update = () => setConcordanceText(summary, complete ? `${picker.open ? '' : chosen + ' · '}${aggregate}` : chosen);
  picker.ontoggle = update;
  update();
  const coverage = element('.pattern-reach', picker);
  const reach = locale === 'ja' ? `${count(names.length)} 定義中 ${count(matched)} 定義に用例`
    : `${count(matched)} of ${count(names.length)} definitions have matches`;
  setConcordanceText(coverage, complete ? reach : '');
  coverage.hidden = !complete || matched === names.length;

  const ordered = complete ? [...names].sort((a,b) => (run.counts[b] ?? 0) - (run.counts[a] ?? 0)) : names;
  const rail = element('.pattern-list', picker);
  rail.onclick = event => {
    const button = (event.target as Element).closest<HTMLButtonElement>('button[data-pattern]');
    if (!button) return;
    if (!compact) {
      picker.open = false;
      summary.focus({preventScroll: true});
    }
    options.select(button.dataset.pattern!);
  };
  if (previous?.ordered.length !== ordered.length || ordered.some((name, i) => name !== previous.ordered[i])) {
    const buttons = document.createDocumentFragment();
    for (const name of ordered) {
      const button = document.createElement('button');
      button.className = 'pattern-button';
      button.type = 'button';
      button.dataset.pattern = name;
      const label = document.createElement('span'), total = document.createElement('span');
      label.textContent = name;
      total.className = 'count';
      button.append(label, total);
      buttons.append(button);
    }
    rail.replaceChildren(buttons);
  }
  for (const button of rail.querySelectorAll<HTMLButtonElement>('button')) {
    const name = button.dataset.pattern!, value = run.counts[name];
    const text = value == null ? '' : count(value);
    setAttributeIfChanged(button, 'aria-pressed', String(name === chosen));
    setConcordanceText(element('.count', button), value == null ? '–' : text + (complete ? '' : '+'));
    button.classList.toggle('partial', !complete);
    button.classList.toggle('empty', complete && value === 0);
    setAttributeIfChanged(button, 'aria-label', `${name} ${text}${complete ? '' : ' · ' + partialLabel}`);
    setAttributeIfChanged(button, 'title', complete ? '' : partialLabel);
  }
  pickers.set(picker, {run, locale, pattern: chosen, ordered});
}

function createLine(element: HTMLElement) {
  element.innerHTML = '<span class="line-number"></span><span class="context-left"><span></span></span><mark></mark><span class="context-right"></span>';
  const [number, left, hit, right] = element.children;
  return {
    row: null as MatchRecord | null, ordinal: -1, context: -1, hrefScope: '',
    number: number as HTMLElement, left: left.firstElementChild as HTMLElement,
    hit: hit as HTMLElement, right: right as HTMLElement,
  };
}

const contents = new WeakMap<HTMLElement, ReturnType<typeof createLine>>();

export function lineContent(element: HTMLElement) {
  let cells = contents.get(element);
  if (!cells) {
    cells = createLine(element);
    contents.set(element, cells);
  }
  return cells;
}

export function setAttributeIfChanged(element:Element,name:string,value:string){
  if(element.getAttribute(name)!==value)element.setAttribute(name,value);
}

export function setConcordanceText(element: HTMLElement, text: string) {
  const child = element.firstChild;
  if (child?.nodeType === Node.TEXT_NODE && !child.nextSibling) {
    if (child.nodeValue !== text) child.nodeValue = text;
  } else element.replaceChildren(text);
}

type Roles = ReadonlyMap<number, readonly string[]>;

function setContext(element: HTMLElement, tokens: readonly Token[], bound: Roles) {
  if (!bound.size || !tokens.some(token => bound.has(token.index))) {
    setConcordanceText(element, textOf(tokens));
    return;
  }
  const nodes: Node[] = [];
  for (const [at, token] of tokens.entries()) {
    if (at && token.space_before) nodes.push(document.createTextNode(' '));
    const roles = bound.get(token.index);
    if (!roles) {
      nodes.push(document.createTextNode(surfaceOf(token)));
      continue;
    }
    const mark = document.createElement('mark');
    mark.className = 'bound-word';
    mark.title = roles.join(', ');
    mark.textContent = surfaceOf(token);
    nodes.push(mark);
  }
  element.replaceChildren(...nodes);
}

export function writeLine(
  cells: ReturnType<typeof lineContent>,
  line: {left: readonly Token[]; hit: string; right: readonly Token[]; bound: Roles},
  lang: string, hitLang = lang,
) {
  cells.left.parentElement!.lang = lang;
  cells.hit.lang = hitLang;
  cells.right.lang = lang;
  setConcordanceText(cells.hit, line.hit);
  setContext(cells.left, line.left, line.bound);
  setContext(cells.right, line.right, line.bound);
}

const rowSelector = ':scope>.kwic-row[href],:scope>button.kwic-row,:scope>.work-excerpts>.kwic-row[href],:scope>.document-heading>a[href]';

function keyboardOrder(list: HTMLElement) {
  let items: HTMLElement[] = [];
  const positions = new Map<HTMLElement, number>();
  let remembered: HTMLElement | undefined;
  let stop: HTMLElement | undefined;

  list.addEventListener('focusin', event => {
    const item = event.target as HTMLElement;
    if (!positions.has(item)) return;
    remembered = item;
    if (stop === item) return;
    if (stop) stop.tabIndex = -1;
    item.tabIndex = 0;
    stop = item;
  });
  list.addEventListener('keydown', event => {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const at = positions.get(event.target as HTMLElement);
    if (at === undefined) return;
    let next: number;
    switch (event.key) {
      case 'Home': next = 0; break;
      case 'End': next = items.length - 1; break;
      case 'ArrowUp': next = Math.max(0, at - 1); break;
      case 'ArrowDown': next = Math.min(items.length - 1, at + 1); break;
      default: return;
    }
    event.preventDefault();
    items[next].focus();
  });

  return () => {
    items = [...list.querySelectorAll<HTMLElement>(rowSelector)];
    positions.clear();
    items.forEach((item, index) => positions.set(item, index));
    if (remembered && !positions.has(remembered)) remembered = undefined;
    stop = remembered ?? items.find(item => item.matches('.kwic-row[aria-expanded=true]'))
      ?? items.find(item => item.matches('.kwic-row')) ?? items[0];
    const instruction = list.previousElementSibling?.id;
    for (const item of items) {
      const index = item === stop ? '0' : '-1';
      setAttributeIfChanged(item, 'tabindex', index);
      if (instruction) setAttributeIfChanged(item, 'aria-describedby', instruction);
    }
  };
}

export function createResultLists(inspector: HTMLElement, reader: HTMLDialogElement) {
  const lists = new WeakMap<HTMLElement, { nodes: Map<string, HTMLElement>; refresh: () => void }>();

  function remove(child: Element) {
    if (child === inspector || child === reader) {
      document.body.append(child);
      return;
    }
    if (child.contains(inspector)) document.body.append(inspector);
    if (child.contains(reader)) document.body.append(reader);
    child.remove();
  }

  function mount(parent: HTMLElement, children: readonly HTMLElement[]) {
    const keep = new Set<Element>(children);
    for (const child of [...parent.children]) {
      if (!keep.has(child)) remove(child);
    }
    children.forEach((child, index) => {
      if (parent.children[index] !== child) parent.insertBefore(child, parent.children[index] ?? null);
    });
  }

  function appendInspection(children: HTMLElement[]) {
    children.push(inspector);
    if (reader.open) children.push(reader);
  }

  function begin(list: HTMLElement, selected: number | undefined) {
    const previous = lists.get(list);
    const nodes = new Map<string, HTMLElement>();
    const desired: HTMLElement[] = [];

    function node<K extends keyof HTMLElementTagNameMap>(key: string, tag: K, className: string): HTMLElementTagNameMap[K] {
      let element = nodes.get(key) ?? previous?.nodes.get(key);
      if (!element) {
        element = document.createElement(tag);
        element.className = className;
      }
      nodes.set(key, element);
      return element as HTMLElementTagNameMap[K];
    }

    function markMatch(link: HTMLElement, index: number) {
      const expanded = selected === index;
      setAttributeIfChanged(link, 'aria-expanded', String(expanded));
      return expanded;
    }

    function appendRow(link: HTMLElement, index: number, error?: HTMLElement) {
      desired.push(link);
      if (error) desired.push(error);
      if (markMatch(link, index)) appendInspection(desired);
    }

    function finish() {
      mount(list, desired);
      const refresh = previous?.refresh ?? keyboardOrder(list);
      lists.set(list, {nodes, refresh});
      refresh();
    }

    return {list, node, desired, mount, markMatch, appendInspection, appendRow, finish};
  }

  return {begin, remove};
}
