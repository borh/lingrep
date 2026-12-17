import { errorMessage } from './model.js';
import { request } from './service.js';
export class WorkView {
    id;
    pattern;
    page = null;
    after = -1;
    overview = false;
    pinned = null;
    error = null;
    loading = null;
    #controller = null;
    constructor(id, pattern) {
        this.id = id;
        this.pattern = pattern;
    }
    cancel() {
        this.#controller?.abort();
        this.#controller = null;
        this.loading = null;
    }
    load(refresh, after = this.after, overview = this.overview) {
        if (this.after !== after || this.overview !== overview) {
            this.cancel();
            this.after = after;
            this.overview = overview;
            this.page = null;
            this.pinned = null;
        }
        if (this.loading)
            return this.loading;
        this.error = null;
        this.#controller = new AbortController();
        const { signal } = this.#controller;
        const params = new URLSearchParams({ pattern: this.pattern });
        const route = overview ? 'work-samples' : 'work-results';
        if (overview) {
            params.set('offset', String(Math.max(0, after)));
            params.set('per_work', '1');
        }
        else
            params.set('after', String(after));
        this.loading = request(`api/questions/runs/${this.id}/${route}?${params}`, { signal })
            .then(page => {
            if (signal.aborted)
                return;
            this.page = 'start' in page ? page : {
                ...page, start: Math.max(0, after), previous: after > 0 ? Math.max(0, after - 5) : null,
            };
        }, error => {
            if (!signal.aborted)
                this.error = errorMessage(error);
        })
            .finally(() => {
            if (signal.aborted)
                return;
            this.#controller = null;
            this.loading = null;
            refresh(this.id);
        });
        return this.loading;
    }
}
export class DocumentView {
    id;
    pattern;
    page = null;
    request = null;
    scopeDocument = null;
    returnAfter = -1;
    query = '';
    error = null;
    limit = 0;
    #controller = null;
    #neighbors;
    work;
    constructor(id, pattern) {
        this.id = id;
        this.pattern = pattern;
        this.work = new WorkView(id, pattern);
    }
    get loading() { return this.request !== null && this.error === null; }
    cancel() {
        this.#controller?.abort();
        this.#controller = null;
        if (this.loading)
            this.request = null;
    }
    setScope(scope) {
        if (scope === this.scopeDocument)
            return;
        this.cancel();
        this.scopeDocument = scope;
        this.page = null;
        this.request = null;
        this.error = null;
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
    readerPage(document, sequence, signal) {
        const query = new URLSearchParams({
            pattern: this.pattern, document: String(document), limit: '1',
            reader: 'match',
            after: String(sequence == null ? -1 : sequence - 1),
        });
        return this.#fetch(query, signal);
    }
    async readerNeighbors(document, signal) {
        if (this.#neighbors?.document === document)
            return this.#neighbors;
        const query = new URLSearchParams({ pattern: this.pattern, document: String(document), limit: '1', reader: 'neighbors' });
        return this.#fetch(query, signal);
    }
    #accept(target, data) {
        this.page = data;
        this.request = null;
        this.error = null;
        this.scopeDocument = target.scopeDocument;
        this.limit = target.limit;
    }
    async load(limit, location = {}) {
        const { document = null, after = -1, documentsOffset = null, scopeDocument = this.scopeDocument } = location;
        const target = { document, after, documentsOffset, scopeDocument, limit };
        this.cancel();
        this.request = target;
        this.error = null;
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
            this.error = errorMessage(error);
        }
        return true;
    }
    async stepAcrossPage(step, current) {
        const sorted = views.get(this.id)?.sorted;
        if (sorted) {
            const start = step < 0 ? sorted.page?.previous : sorted.page?.next;
            if (start == null)
                return;
            const page = await requestSorted(this.id, sorted, start);
            const next = edgeMatch(page, step);
            if (!next || !current() || views.get(this.id)?.sorted !== sorted)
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
        const page = await this.#request(target, this.query, signal).catch(error => {
            if (!signal.aborted)
                throw error;
        });
        if (!page || signal.aborted || !current())
            return;
        const next = edgeMatch(page, step);
        if (next)
            this.#accept(target, page);
        return next;
    }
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
export function prunePages(retain) {
    for (const [id, view] of views) {
        if (retain(id))
            continue;
        views.delete(id);
        view.sorted?.controller.abort();
        for (const page of view.patterns.values()) {
            page.cancel();
            page.work.cancel();
        }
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
    if (!view?.sorted)
        return;
    view.sorted.controller.abort();
    view.sorted = undefined;
}
function requestSorted(id, view, start) {
    const { pattern, order, limit, document, controller } = view;
    const params = new URLSearchParams({ pattern, order, start: String(start), limit: String(limit) });
    if (document != null)
        params.set('document', String(document));
    return request(`api/questions/runs/${id}/sorted-documents?${params}`, { signal: controller.signal });
}
export function loadSortedPage(id, pattern, order, document, limit, refresh, offset, retry = false) {
    const previous = views.get(id)?.sorted;
    const sameScope = previous?.pattern === pattern && previous.document === document && previous.order === order;
    const start = offset ?? (sameScope ? previous.start : 0);
    if (!retry && sameScope && previous.limit === limit &&
        (previous.start === start || previous.page?.start === start))
        return previous;
    clearSortedView(id);
    const view = {
        pattern, document, order, start, limit, controller: new AbortController(), task: null, page: null, error: null,
    };
    resultView(id).sorted = view;
    view.task = requestSorted(id, view, start)
        .then(page => { view.page = page; }, error => { view.error = errorMessage(error); })
        .finally(() => {
        view.task = null;
        if (views.get(id)?.sorted === view)
            refresh(id);
    });
    return view;
}
function edgeMatch(page, step) {
    return step < 0 ? page.rows.findLast(row => !row.preview_omitted) : page.rows.find(row => !row.preview_omitted);
}
