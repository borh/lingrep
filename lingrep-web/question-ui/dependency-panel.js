import { element as $, escapeHtml as escape, surfaceOf } from './model.js';
import { annotatedBunsetsu, bunsetsuStarts, dependencyUnits, dependencyView, focusLayout, hasDependencies, headLabel, valueName, verticalArcs, } from './dependency.js';
const ARC_STEP = 26, ARC_LABEL = 18, TREE_ROW = 26, TREE_COLUMN = 9;
function svgNode(name, attributes) {
    const node = document.createElementNS('http://www.w3.org/2000/svg', name);
    for (const [key, value] of Object.entries(attributes))
        node.setAttribute(key, String(value));
    return node;
}
function drawArcs(chips, arcs, named) {
    chips.querySelector(':scope>svg')?.remove();
    const items = [...chips.querySelectorAll(':scope>[data-item]')], top = parseFloat(chips.style.paddingTop);
    const x = (position) => items[position].offsetLeft + items[position].offsetWidth / 2;
    const svg = svgNode('svg', { width: chips.scrollWidth, height: top, 'aria-hidden': 'true' });
    for (const arc of [...arcs].sort((a, b) => Number(a.bound) - Number(b.bound))) {
        const x1 = x(arc.from), x2 = x(arc.to), offset = x1 < x2 ? 4 : -4, y = top - 1, h = arc.level * ARC_STEP, kind = arc.bound ? 'dependency-arc bound' : 'dependency-arc';
        svg.append(svgNode('path', { class: kind, d: `M${x1 + offset},${y} C${x1 + offset},${y - h} ${x2 - offset},${y - h} ${x2 - offset},${y} M${x2 - offset - 4},${y - 7} L${x2 - offset},${y} L${x2 - offset + 4},${y - 7}` }));
        const label = svgNode('text', { class: kind, x: (x1 + x2) / 2, y: y - h * 0.75 - 4, 'text-anchor': 'middle' });
        label.textContent = arc.rel;
        const gloss = named('dep.rel', arc.rel);
        if (gloss) {
            const title = svgNode('title', {});
            title.textContent = gloss;
            label.append(title);
        }
        svg.append(label);
    }
    chips.prepend(svg);
}
function roleTags(roles) { return roles.map(role => `<span class="dependency-role">${escape(role)}</span>`).join(''); }
export function mountDependencyPanel(panel, compact) {
    const diagram = $('#dependency-diagram', panel);
    const evidence = $('#dependency-evidence', panel);
    const buttons = panel.querySelectorAll('[data-dependency-view]');
    let choice = null;
    let update;
    let redraw;
    const observer = new ResizeObserver(() => redraw?.());
    window.addEventListener('beforeprint', () => redraw?.());
    compact.addEventListener('change', () => { if (!choice)
        update?.(); });
    for (const button of buttons)
        button.addEventListener('click', () => {
            choice = button.dataset.dependencyView;
            update?.();
        });
    const evidenceScroll = $('.dependency-evidence-scroll', panel);
    function scrollCue() {
        const { scrollLeft, scrollWidth, clientWidth } = evidenceScroll;
        const left = scrollLeft > 1, right = scrollLeft + clientWidth < scrollWidth - 1;
        evidenceScroll.dataset.more = left && right ? 'both' : left ? 'left' : right ? 'right' : '';
    }
    evidenceScroll.addEventListener('scroll', scrollCue, { passive: true });
    new ResizeObserver(scrollCue).observe(evidenceScroll);
    function clear() {
        observer.disconnect();
        redraw = update = undefined;
        panel.hidden = true;
    }
    function show({ tokens, spans }, words, lang, locale, names, root) {
        const storedChunks = annotatedBunsetsu(spans ?? [], tokens);
        const wordEdges = hasDependencies(tokens);
        if (!wordEdges && !storedChunks.length)
            return clear();
        panel.hidden = false;
        diagram.lang = evidence.lang = lang;
        const byIndex = new Map(words.map(word => [word.index, word]));
        const starts = storedChunks.length ? null : bunsetsuStarts(tokens);
        const chunks = !!storedChunks.length || !!starts;
        const named = (attribute, value) => valueName(names, attribute, value, locale);
        const value = (index, key) => {
            const field = tokens[index].attributes[key];
            return typeof field === 'string' ? field : '';
        };
        evidence.innerHTML = words.map(({ index, roles, inSpan }) => {
            const pos = value(index, 'upos'), rel = value(index, 'dep.rel');
            const gloss = named('dep.rel', rel);
            const relation = gloss ? `${escape(gloss)} <code>${escape(rel)}</code>` : escape(rel);
            const head = value(index, 'dep.head') === '0' ? root : headLabel(tokens, index) ?? '—';
            const tags = roles.length ? ` <small class="role-names">${escape(roles.join(', '))}</small>` : '';
            return `<tr${inSpan ? ' class="in-span"' : ''}><td>${index + 1}</td>` +
                `<td>${escape(named('upos', pos) ?? pos)}${tags}</td><td>${escape(surfaceOf(tokens[index]))}</td>` +
                `<td>${escape(value(index, 'lemma'))}</td><td>${escape(pos)}</td><td>${escape(head)}</td><td>${relation}</td></tr>`;
        }).join('');
        for (const button of buttons)
            button.hidden = button.dataset.dependencyView === 'bunsetsu' ? !chunks : !wordEdges;
        let active;
        update = () => {
            const view = wordEdges ? dependencyView(choice, chunks, compact.matches) : 'bunsetsu';
            if (active === view)
                return;
            active = view;
            observer.disconnect();
            redraw = undefined;
            for (const button of buttons)
                button.setAttribute('aria-pressed', String(button.dataset.dependencyView === view));
            if (view === 'vertical')
                showTree();
            else
                showChips(view);
            scrollCue();
        };
        update();
        function showTree() {
            const arcs = verticalArcs(tokens, words), gutter = Math.max(0, ...arcs.map(arc => arc.column)) * TREE_COLUMN + 14;
            const svg = svgNode('svg', { width: gutter, height: tokens.length * TREE_ROW, 'aria-hidden': 'true' });
            for (const arc of [...arcs].sort((a, b) => Number(a.bound) - Number(b.bound))) {
                const y1 = (arc.from + .5) * TREE_ROW, y2 = (arc.to + .5) * TREE_ROW, x = gutter - 6 - arc.column * TREE_COLUMN;
                svg.append(svgNode('path', { class: arc.bound ? 'dependency-arc bound' : 'dependency-arc', d: `M${gutter},${y1} H${x} V${y2} H${gutter - 3} M${gutter - 8},${y2 - 4} L${gutter - 3},${y2} L${gutter - 8},${y2 + 4}` }));
            }
            const rows = tokens.map((token, index) => {
                const word = byIndex.get(index);
                const classes = (word?.inSpan ? ' in-span' : '') + (word?.roles.length ? ' bound' : '');
                const head = value(index, 'dep.head'), rel = value(index, 'dep.rel'), gloss = named('dep.rel', rel);
                const label = gloss ? ` <span class="dependency-gloss">${escape(gloss)}</span>` : '';
                return `<span class="dependency-word${classes}">${roleTags(word?.roles ?? [])}${escape(surfaceOf(token))}</span>` +
                    `<span class="dependency-meta" title="${escape(gloss ?? '')}">${index + 1}${head === '0' ? '' : '→' + escape(head)}` +
                    `${label} ${escape(value(index, 'upos'))} ${escape(rel)}</span>`;
            });
            diagram.innerHTML = `<div class="dependency-tree" style="--tree-row:${TREE_ROW}px;--tree-gutter:${gutter}px">${rows.join('')}</div>`;
            diagram.firstElementChild.prepend(svg);
        }
        function showChips(view) {
            const units = view === 'bunsetsu' && storedChunks.length ? storedChunks : dependencyUnits(tokens, view === 'bunsetsu' ? starts : null), { items, arcs } = focusLayout(units, words);
            const gap = (count) => locale === 'ja' ? `… ${count}${view === 'bunsetsu' ? '文節' : '語'} …` : `… ${count} ${view === 'bunsetsu' ? 'bunsetsu' : count === 1 ? 'word' : 'words'} …`;
            const chips = document.createElement('div');
            chips.className = 'dependency-chips';
            chips.style.paddingTop = `${Math.max(0, ...arcs.map(arc => arc.level)) * ARC_STEP + ARC_LABEL}px`;
            chips.innerHTML = items.map((item, position) => {
                if (item.kind === 'gap')
                    return `<span class="dependency-gap" data-item="${position}">${escape(gap(item.count))}</span>`;
                const unit = units[item.unit], held = [];
                let text = '';
                for (let index = unit.first; index <= unit.last; index++) {
                    text += (index > unit.first && tokens[index].space_before ? ' ' : '') + surfaceOf(tokens[index]);
                    const word = byIndex.get(index);
                    if (word)
                        held.push(word);
                }
                const roles = held.flatMap(word => word.roles);
                const classes = (held.some(word => word.inSpan) ? ' in-span' : '') + (roles.length ? ' bound' : '');
                const tags = [...new Set(held.map(word => value(word.index, 'upos')))].join(' ');
                return `<span class="dependency-chip${classes}" data-item="${position}">` +
                    `<span>${roleTags(roles)}${escape(text)}</span><small>${escape(tags)}</small></span>`;
            }).join('');
            diagram.replaceChildren(chips);
            redraw = () => drawArcs(chips, arcs, named);
            observer.observe(chips);
        }
    }
    return { show, clear };
}
