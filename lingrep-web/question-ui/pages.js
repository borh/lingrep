import { errorMessage } from './model.js';
import { request } from './service.js';
export function matchesHit(row, target) {
    return row.sequence === target.sequence && row.document_ordinal === target.document && row.pattern === target.pattern;
}
export class WorkView {
    id;
    pattern;
    page = null;
    position = { kind: 'works', after: -1 };
    get overview() { return this.position.kind === 'overview'; }
    pinned = null;
    error = null;
    loading = null;
    #controller = null;
    constructor(id, pattern) {
        this.id = id;
        this.pattern = pattern;
    }
    find(sequence) {
        if (sequence === null || !this.page)
            return;
        for (const group of this.page.groups) {
            const row = group.rows.find(row => row.sequence === sequence);
            if (row)
                return row;
        }
    }
    cancel() {
        this.#controller?.abort();
        this.#controller = null;
        this.loading = null;
    }
    ensure(refresh) {
        if (!this.pattern || this.page || this.error !== null)
            return this.loading;
        return this.load(refresh);
    }
    restore(refresh, position) {
        const same = position.kind === 'overview'
            ? this.position.kind === 'overview' && this.position.offset === position.offset
            : this.position.kind === 'works' && this.position.after === position.after;
        if (same)
            return this.ensure(refresh);
        this.cancel();
        this.position = position;
        this.page = null;
        this.pinned = null;
        return this.load(refresh);
    }
    async #request(signal) {
        const params = new URLSearchParams({ pattern: this.pattern });
        const base = `api/questions/runs/${this.id}`;
        if (this.position.kind === 'works') {
            params.set('after', String(this.position.after));
            return request(`${base}/work-results?${params}`, { signal });
        }
        const start = this.position.offset;
        params.set('offset', String(start));
        params.set('per_work', '1');
        const page = await request(`${base}/work-samples?${params}`, { signal });
        return { ...page, start, previous: start > 0 ? Math.max(0, start - 5) : null };
    }
    load(refresh) {
        if (this.loading)
            return this.loading;
        this.error = null;
        this.#controller = new AbortController();
        const { signal } = this.#controller;
        this.loading = this.#request(signal)
            .then(page => {
            if (!signal.aborted)
                this.page = page;
        }, error => {
            if (!signal.aborted)
                this.error = errorMessage(error);
        })
            .then(() => {
            if (signal.aborted)
                return false;
            this.#controller = null;
            this.loading = null;
            refresh(this.id);
            return true;
        });
        return this.loading;
    }
}
export class DocumentView {
    id;
    pattern;
    page = null;
    scopeDocument = null;
    returnAfter = -1;
    query = '';
    #attempt = null;
    limit = 0;
    #controller = null;
    #sorted;
    #neighbors;
    work;
    constructor(id, pattern) {
        this.id = id;
        this.pattern = pattern;
        this.work = new WorkView(id, pattern);
    }
    get loading() { return this.#attempt?.error === null; }
    get error() { return this.#attempt?.error ?? null; }
    #cancel() {
        this.#controller?.abort();
        this.#controller = null;
        if (this.loading)
            this.#attempt = null;
    }
    deactivate() {
        this.#cancel();
        this.work.cancel();
        this.clearSort();
    }
    clearSort() {
        this.#sorted?.controller.abort();
        this.#sorted = undefined;
    }
    #requestSorted(view, start) {
        const { order, limit, document, controller } = view;
        const params = new URLSearchParams({ pattern: this.pattern, order, start: String(start), limit: String(limit) });
        if (document != null)
            params.set('document', String(document));
        return request(`api/questions/runs/${this.id}/sorted-documents?${params}`, { signal: controller.signal });
    }
    syncLines(limit, refresh, retry = false) {
        const order = views.get(this.id)?.order;
        if (order)
            return this.#loadSorted(order, limit, refresh, { retry });
        if (!retry)
            return this.ensure(limit, refresh);
        return this.load(limit, this.#attempt?.target ?? { document: this.page?.document, after: this.page?.after }, refresh);
    }
    #loadSorted(order, limit, refresh, { offset, retry }) {
        const previous = this.#sorted;
        const document = this.scopeDocument;
        const sameScope = previous?.document === document && previous.order === order;
        const start = offset ?? (sameScope ? previous.start : 0);
        if (!retry && sameScope && previous.limit === limit &&
            (previous.start === start || previous.page?.start === start))
            return previous.task;
        this.clearSort();
        const view = {
            document, order, start, limit, controller: new AbortController(), task: null, page: null, error: null,
        };
        this.#sorted = view;
        view.task = this.#requestSorted(view, start)
            .then(page => { view.page = page; }, error => { view.error = errorMessage(error); })
            .then(() => {
            view.task = null;
            if (this.#sorted !== view)
                return false;
            refresh(this.id);
            return true;
        });
        return view.task;
    }
    get examplePage() { return this.#sorted?.page ?? this.page; }
    position(layout) {
        if (layout === 'works')
            return this.work.position;
        const order = views.get(this.id)?.order;
        return order
            ? { kind: 'sorted', order, offset: this.#sorted?.page?.start ?? this.#sorted?.start ?? 0 }
            : { kind: 'sequence', after: this.page?.after ?? -1 };
    }
    lines(run, paged) {
        const order = paged ? views.get(this.id)?.order : undefined;
        const sorted = order ? this.#sorted : undefined;
        const page = sorted ? sorted.page : paged ? this.page : null;
        const busy = sorted ? sorted.task !== null : this.loading;
        const error = sorted ? sorted.error : this.error;
        const target = this.#attempt?.target;
        const prefix = !sorted && (!target ||
            target.after === -1 && target.document == null && target.scopeDocument == null);
        const rows = page?.rows ?? (prefix ? run.rows[this.pattern] ?? [] : []);
        return { order, sorted: !!sorted, page, busy, error, rows };
    }
    restorePosition(position, context, limit, refresh) {
        const reading = resultView(this.id);
        const scope = context.scopeDocument ?? null;
        reading.filter = context.filter;
        const grouped = position?.kind === 'works' || position?.kind === 'overview';
        if (!grouped)
            this.work.cancel();
        if (this.loading)
            this.#cancel();
        this.returnAfter = context.returnAfter ?? -1;
        if (position?.kind === 'sorted') {
            reading.order = position.order;
            this.#setScope(scope);
            return this.#loadSorted(position.order, limit, refresh, { offset: position.offset });
        }
        reading.order = undefined;
        this.clearSort();
        if (!position)
            return null;
        if (grouped)
            return this.pattern ? this.work.restore(refresh, position) : null;
        return this.restore(limit, { document: context.document, after: position.after, scopeDocument: scope }, refresh);
    }
    #setScope(scope) {
        if (scope === this.scopeDocument)
            return;
        this.#cancel();
        this.scopeDocument = scope;
        this.page = null;
        this.#attempt = null;
    }
    #request(target, q, signal) {
        const { document, after, limit, documentsOffset, scopeDocument } = target;
        const query = new URLSearchParams({
            pattern: this.pattern, limit: String(limit), q, continuous: scopeDocument == null ? '1' : '0', after: String(after),
        });
        const selected = scopeDocument ?? document;
        if (selected != null)
            query.set('document', String(selected));
        if (documentsOffset != null)
            query.set('documents_offset', String(documentsOffset));
        return this.#fetch(query, signal);
    }
    async #fetch(query, signal) {
        const page = await request(`api/questions/runs/${this.id}/documents?${query}`, { signal });
        if (!query.get('q') && !signal?.aborted) {
            const { document, previous_document, next_document } = page;
            this.#neighbors = { document, previous_document, next_document };
        }
        return page;
    }
    cachedHit(run, target, projection, inspected) {
        // A null sequence asks for the first match in the document, which may precede the loaded page.
        if (target.sequence === null || this.id !== run.id || this.pattern !== target.pattern)
            return;
        if (projection === 'work') {
            const row = this.work.find(target.sequence);
            if (row && matchesHit(row, target))
                return row;
            if (!inspected?.work_location)
                return;
        }
        else {
            const matches = (row) => matchesHit(row, target);
            const row = this.examplePage?.rows.find(matches) ?? run.rows[this.pattern]?.find(matches);
            if (row)
                return row;
        }
        return inspected && matchesHit(inspected, target) ? inspected : undefined;
    }
    async lookup({ document, sequence }, projection, signal) {
        const query = new URLSearchParams({
            pattern: this.pattern, document: String(document), limit: '1',
            after: String(sequence == null ? -1 : sequence - 1),
        });
        let row;
        if (projection === 'work') {
            const page = await request(`api/questions/runs/${this.id}/work-results?${query}`, { signal });
            row = page.groups[0]?.rows[0];
        }
        else {
            query.set('reader', 'match');
            row = (await this.#fetch(query, signal)).rows[0];
        }
        if (!row || row.document_ordinal !== document || row.pattern !== this.pattern)
            return;
        return sequence === null || row.sequence === sequence ? row : undefined;
    }
    async readerNeighbors(document, signal) {
        if (this.#neighbors?.document === document)
            return this.#neighbors;
        const query = new URLSearchParams({ pattern: this.pattern, document: String(document), limit: '1', reader: 'neighbors' });
        return this.#fetch(query, signal);
    }
    #accept(target, data) {
        this.page = data;
        this.#attempt = null;
        this.scopeDocument = target.scopeDocument;
        this.limit = target.limit;
    }
    ensure(limit, refresh) {
        if (this.loading)
            return null;
        const currentLimit = this.error ? this.#attempt?.target.limit : this.page && this.limit;
        if (currentLimit === limit)
            return null;
        return this.load(limit, { document: this.page?.document, after: this.page?.after }, refresh);
    }
    restore(limit, target, refresh) {
        if (this.page && this.scopeDocument === target.scopeDocument && this.page.after === target.after &&
            (target.document == null || target.document === this.page.document)) {
            this.#cancel();
            this.#attempt = null;
            return null;
        }
        return this.load(limit, target, refresh);
    }
    async load(limit, location = {}, refresh) {
        const { document = null, after = -1, documentsOffset = null, scopeDocument = this.scopeDocument } = location;
        const target = { document, after, documentsOffset, scopeDocument, limit };
        this.#cancel();
        this.#attempt = { target, error: null };
        this.#controller = new AbortController();
        const { signal } = this.#controller;
        try {
            const page = await this.#request(target, this.query, signal);
            if (signal.aborted)
                return false;
            this.#accept(target, page);
        }
        catch (error) {
            if (signal.aborted)
                return false;
            this.#attempt = { target, error: errorMessage(error) };
        }
        refresh?.(this.id);
        return true;
    }
    async stepAcrossPage(step, current) {
        const sorted = this.#sorted;
        if (sorted) {
            const start = step < 0 ? sorted.page?.previous : sorted.page?.next;
            if (start == null)
                return;
            const page = await ignoreCancellation(this.#requestSorted(sorted, start), sorted.controller.signal);
            if (!page || !current() || this.#sorted !== sorted)
                return;
            const next = edgeMatch(page, step);
            if (!next)
                return;
            sorted.start = page.start;
            sorted.page = page;
            return next;
        }
        const after = step < 0 ? this.page?.previous : this.page?.next;
        if (after == null || this.loading)
            return;
        const { scopeDocument, limit } = this;
        const target = { after, scopeDocument, document: null, documentsOffset: null, limit };
        this.#controller ??= new AbortController();
        const { signal } = this.#controller;
        const page = await ignoreCancellation(this.#request(target, this.query, signal), signal);
        if (!page || signal.aborted || !current())
            return;
        const next = edgeMatch(page, step);
        if (next)
            this.#accept(target, page);
        return next;
    }
}
export function choosePattern(run, selection, preferred) {
    let { pattern, automatic } = selection;
    const { definitions, counts } = run;
    if (pattern && Object.hasOwn(counts, pattern) && (!automatic || counts[pattern] > 0)) {
        return { pattern, automatic };
    }
    const names = definitions.length ? definitions : Object.keys(counts);
    if (!pattern || !names.includes(pattern)) {
        if (preferred && names.includes(preferred))
            return { pattern: preferred, automatic: false };
        pattern = names[0] ?? '';
        automatic = true;
    }
    if (automatic && !(counts[pattern] > 0)) {
        for (const name of names) {
            if (counts[name] > (counts[pattern] ?? 0))
                pattern = name;
        }
    }
    return { pattern, automatic };
}
const views = new Map();
export function resultView(id) {
    let view = views.get(id);
    if (!view) {
        view = { automatic: false, filter: '', patterns: new Map() };
        views.set(id, view);
    }
    return view;
}
export function firstPagePending(id, grouped) {
    const view = views.get(id);
    const pattern = view?.pattern ?? '';
    if (grouped && !pattern)
        return false;
    const documents = view?.patterns.get(pattern);
    const source = grouped ? documents?.work : documents;
    return !source?.page && !source?.error;
}
export function selectPattern(run, preferred, requested) {
    const view = resultView(run.id);
    const next = requested ? { pattern: requested, automatic: false } : choosePattern(run, view, preferred);
    if (view.pattern && view.pattern !== next.pattern) {
        view.patterns.get(view.pattern)?.deactivate();
    }
    view.pattern = next.pattern;
    view.automatic = next.automatic;
    return next.pattern;
}
export function prunePages(retain) {
    for (const [id, view] of views) {
        if (retain(id))
            continue;
        views.delete(id);
        for (const page of view.patterns.values())
            page.deactivate();
    }
}
export function documentView(run, pattern) {
    const { patterns } = resultView(run.id);
    let view = patterns.get(pattern);
    if (!view) {
        view = new DocumentView(run.id, pattern);
        patterns.set(pattern, view);
    }
    return view;
}
export function clearSortedView(id) {
    const view = views.get(id);
    view?.patterns.get(view.pattern ?? '')?.clearSort();
}
function ignoreCancellation(pending, signal) {
    return pending.catch(error => {
        if (!signal.aborted)
            throw error;
    });
}
function edgeMatch(page, step) {
    return step < 0 ? page.rows.findLast(row => !row.preview_omitted) : page.rows.find(row => !row.preview_omitted);
}
