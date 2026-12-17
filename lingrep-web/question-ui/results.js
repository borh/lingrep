import { element, surfaceOf, textOf } from './model.js';
export const lineText = (row) => textOf([...(row.left_context ?? []), ...row.tokens, ...(row.right_context ?? [])]);
export function selectLines(rows, filter, limit) {
    const indices = [];
    const shownCounts = new Map();
    for (let index = 0; index < rows.length && indices.length < limit; index++) {
        const row = rows[index];
        if (filter && !lineText(row).includes(filter))
            continue;
        indices.push(index);
        const document = row.document_ordinal;
        shownCounts.set(document, (shownCounts.get(document) ?? 0) + 1);
    }
    return { indices, shownCounts };
}
const pickers = new WeakMap();
export function renderPatternPicker(picker, run, selection, options) {
    const { preferred, locale, count, partialLabel } = options;
    const previous = pickers.get(picker);
    if (previous?.run === run && previous.locale === locale && previous.pattern === selection.pattern)
        return;
    const complete = run.phase === 'complete';
    const names = run.definitions.length ? run.definitions : Object.keys(run.counts);
    let chosen = selection.pattern ?? '';
    if (!names.includes(chosen)) {
        if (names.includes(preferred))
            chosen = preferred;
        else {
            chosen = names[0] ?? '';
            selection.automatic = true;
        }
    }
    const matched = names.filter(name => run.counts[name] > 0);
    if (selection.automatic && !matched.includes(chosen) && matched.length) {
        chosen = matched.reduce((best, name) => run.counts[name] > run.counts[best] ? name : best);
    }
    selection.pattern = chosen;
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
    const reach = locale === 'ja' ? `${count(names.length)} 定義中 ${count(matched.length)} 定義に用例`
        : `${count(matched.length)} of ${count(names.length)} definitions have matches`;
    setConcordanceText(coverage, complete ? reach : '');
    coverage.hidden = !complete || matched.length === names.length;
    const ordered = complete ? [...names].sort((a, b) => (run.counts[b] ?? 0) - (run.counts[a] ?? 0)) : names;
    const rail = element('.pattern-list', picker);
    rail.onclick = event => {
        const button = event.target.closest('button[data-pattern]');
        if (!button)
            return;
        if (!compact) {
            picker.open = false;
            summary.focus({ preventScroll: true });
        }
        options.select(button.dataset.pattern);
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
    for (const button of rail.querySelectorAll('button')) {
        const name = button.dataset.pattern, value = run.counts[name];
        const text = value == null ? '' : count(value);
        button.setAttribute('aria-pressed', String(name === chosen));
        setConcordanceText(element('.count', button), value == null ? '–' : text + (complete ? '' : '+'));
        button.classList.toggle('partial', !complete);
        button.classList.toggle('empty', complete && value === 0);
        button.setAttribute('aria-label', `${name} ${text}${complete ? '' : ' · ' + partialLabel}`);
        button.title = complete ? '' : partialLabel;
    }
    pickers.set(picker, { run, locale, pattern: chosen, ordered });
}
function createLine(element) {
    element.innerHTML = '<span class="line-number"></span><span class="context-left"><span></span></span><mark></mark><span class="context-right"></span>';
    const [number, left, hit, right] = element.children;
    return {
        row: null, ordinal: -1, context: -1, hrefScope: '',
        number: number, left: left.firstElementChild,
        hit: hit, right: right,
    };
}
const contents = new WeakMap();
export function lineContent(element) {
    let cells = contents.get(element);
    if (!cells) {
        cells = createLine(element);
        contents.set(element, cells);
    }
    return cells;
}
export function setConcordanceText(element, text) {
    const child = element.firstChild;
    if (child?.nodeType === Node.TEXT_NODE && !child.nextSibling) {
        if (child.nodeValue !== text)
            child.nodeValue = text;
    }
    else
        element.replaceChildren(text);
}
function setContext(element, tokens, bound) {
    if (!bound.size || !tokens.some(token => bound.has(token.index))) {
        setConcordanceText(element, textOf(tokens));
        return;
    }
    const nodes = [];
    for (const [at, token] of tokens.entries()) {
        if (at && token.space_before)
            nodes.push(document.createTextNode(' '));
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
export function writeLine(cells, line, lang, hitLang = lang) {
    cells.left.parentElement.lang = lang;
    cells.hit.lang = hitLang;
    cells.right.lang = lang;
    setConcordanceText(cells.hit, line.hit);
    setContext(cells.left, line.left, line.bound);
    setContext(cells.right, line.right, line.bound);
}
const rowSelector = ':scope>.kwic-row[href],:scope>button.kwic-row,:scope>.work-excerpts>.kwic-row[href],:scope>.document-heading>a[href]';
function keyboardOrder(list) {
    let items = [];
    const positions = new Map();
    let remembered;
    let stop;
    list.addEventListener('focusin', event => {
        const item = event.target;
        if (!positions.has(item))
            return;
        remembered = item;
        if (stop === item)
            return;
        if (stop)
            stop.tabIndex = -1;
        item.tabIndex = 0;
        stop = item;
    });
    list.addEventListener('keydown', event => {
        if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey)
            return;
        const at = positions.get(event.target);
        if (at === undefined)
            return;
        let next;
        switch (event.key) {
            case 'Home':
                next = 0;
                break;
            case 'End':
                next = items.length - 1;
                break;
            case 'ArrowUp':
                next = Math.max(0, at - 1);
                break;
            case 'ArrowDown':
                next = Math.min(items.length - 1, at + 1);
                break;
            default: return;
        }
        event.preventDefault();
        items[next].focus();
    });
    return () => {
        items = [...list.querySelectorAll(rowSelector)];
        positions.clear();
        items.forEach((item, index) => positions.set(item, index));
        if (remembered && !positions.has(remembered))
            remembered = undefined;
        stop = remembered ?? items.find(item => item.matches('.kwic-row[aria-expanded=true]'))
            ?? items.find(item => item.matches('.kwic-row')) ?? items[0];
        const instruction = list.previousElementSibling?.id;
        for (const item of items) {
            const index = item === stop ? '0' : '-1';
            if (item.getAttribute('tabindex') !== index)
                item.setAttribute('tabindex', index);
            if (instruction && item.getAttribute('aria-describedby') !== instruction)
                item.setAttribute('aria-describedby', instruction);
        }
    };
}
const lists = new WeakMap();
export function resultList(list, inspector, reader) {
    const previous = lists.get(list);
    const nodes = new Map();
    const desired = [];
    function node(key, tag, className) {
        let element = nodes.get(key) ?? previous?.nodes.get(key);
        if (!element) {
            element = document.createElement(tag);
            element.className = className;
        }
        nodes.set(key, element);
        return element;
    }
    function mount(parent, children) {
        const keep = new Set(children);
        for (const child of [...parent.children]) {
            if (keep.has(child))
                continue;
            if (child === inspector || child === reader)
                document.body.append(child);
            else
                child.remove();
        }
        children.forEach((child, index) => {
            if (parent.children[index] !== child)
                parent.insertBefore(child, parent.children[index] ?? null);
        });
    }
    function finish() {
        mount(list, desired);
        const refresh = previous?.refresh ?? keyboardOrder(list);
        lists.set(list, { nodes, refresh });
        refresh();
    }
    return { node, desired, mount, finish };
}
