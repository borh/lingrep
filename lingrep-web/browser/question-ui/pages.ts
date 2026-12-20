import { errorMessage, type DocumentPage, type Locale, type MatchRecord, type RunSnapshot, type WorkResultsPage, type WorkSamplesPage } from './model.js';
import type { ConcordanceLocation, ConcordanceOrder, HitLocation, ResultLayout, ResultPosition, WorkPosition } from './location.js';
import type { QueryRecipe } from './query.js';
import { request } from './service.js';

type Refresh = (id: string) => void;
// Null when the position is already cached; a superseded request resolves false without refreshing.
type PageTask = Promise<boolean> | null;
type PageResult<T> = {page: T; error: null} | {page: null; error: string};

async function receivePage<T>(response: Promise<T>, signal: AbortSignal, commit: (result: PageResult<T>) => void) {
  let result: PageResult<T>;
  try {
    result = {page: await response, error: null};
  } catch (error) {
    if (signal.aborted) return false;
    result = {page: null, error: errorMessage(error)};
  }
  if (signal.aborted) return false;
  commit(result);
  return true;
}

interface Target {
  document: number | null;
  after: number;
  documentsOffset: number | null;
  scopeDocument: number | null;
  limit: number;
  query: string;
}

export type DocumentTarget = Partial<Omit<Target, 'limit' | 'query'>>;
type PageAttempt =
  | {target: Target; error: null; task: Promise<boolean>}
  | {target: Target; error: string};

type HitProjection = 'reader' | 'work';

export function matchesHit(row: MatchRecord, target: HitLocation) {
  return row.sequence === target.sequence && row.document_ordinal === target.document && row.pattern === target.pattern;
}

export class WorkView {
  page: (WorkSamplesPage & Pick<WorkResultsPage, 'start' | 'previous'>) | null = null;
  position: WorkPosition = {kind:'works', after:-1};

  get order() { return this.position.order??'density'; }
  get overview() { return this.position.kind === 'overview'; }
  pinned: MatchRecord | null = null;
  error: string | null = null;
  loading: PageTask = null;
  #controller: AbortController | null = null;

  constructor(readonly id: string, readonly pattern: string) {}

  find(sequence: number | null): MatchRecord | undefined {
    if (sequence === null || !this.page) return;
    for (const group of this.page.groups) {
      const row = group.rows.find(row => row.sequence === sequence);
      if (row) return row;
    }
  }

  cancel() {
    this.#controller?.abort();
    this.#controller = null;
    this.loading = null;
  }

  ensure(refresh: Refresh) {
    if (!this.pattern || this.page || this.error !== null) return this.loading;
    return this.load(refresh);
  }

  restore(refresh: Refresh, position: WorkPosition) {
    const same = position.kind === 'overview'
      ? this.position.kind === 'overview' && this.position.offset === position.offset
      : this.position.kind === 'works' && this.position.after === position.after;
    if (same && this.order === (position.order??'density')) return this.ensure(refresh);
    this.cancel();
    this.position = position;
    this.page = null;
    this.pinned = null;
    return this.load(refresh);
  }

  async #request(signal: AbortSignal) {
    const params = new URLSearchParams({pattern: this.pattern, order:this.order});
    const base = `api/questions/runs/${this.id}`;
    if (this.position.kind === 'works') {
      params.set('after', String(this.position.after));
      return request<WorkResultsPage>(`${base}/work-results?${params}`, {signal});
    }
    const start = this.position.offset;
    params.set('offset', String(start));
    params.set('per_work', '1');
    const page = await request<WorkSamplesPage>(`${base}/work-samples?${params}`, {signal});
    return {...page, start, previous: start > 0 ? Math.max(0, start - 5) : null};
  }

  load(refresh: Refresh) {
    if (this.loading) return this.loading;
    this.error = null;
    this.#controller = new AbortController();
    const {signal} = this.#controller;
    this.loading = receivePage(this.#request(signal), signal, ({page, error}) => {
      if (error === null) this.page = page;
      this.error = error;
      this.#controller = null;
      this.loading = null;
      refresh(this.id);
    });
    return this.loading;
  }
}

type ReaderPage = Pick<DocumentPage, 'document' | 'previous_document' | 'next_document' | 'rows'>;

export class DocumentView {
  page: DocumentPage | null = null;
  scopeDocument: number | null = null;
  returnAfter = -1;
  query = '';
  #attempt: PageAttempt | null = null;
  #pageQuery = '';
  limit = 0;
  #controller: AbortController | null = null;

  #sorted?: SortedView;
  #neighbors?: Pick<DocumentPage, 'document' | 'previous_document' | 'next_document'>;
  readonly work: WorkView;

  constructor(readonly id: string, readonly pattern: string) {
    this.work = new WorkView(id, pattern);
  }

  get loading() { return this.#attempt?.error === null; }
  get error() { return this.#attempt?.error ?? null; }

  #cancel() {
    this.#controller?.abort();
    this.#controller = null;
    if (this.loading) this.#attempt = null;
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

  #requestSorted(view: SortedView, start: number) {
    const {order, limit, document, controller} = view;
    const params = new URLSearchParams({pattern: this.pattern, order, start: String(start), limit: String(limit)});
    if (document != null) params.set('document', String(document));
    if (view.filter) params.set('q', view.filter);
    return request<SortedPage>(`api/questions/runs/${this.id}/sorted-documents?${params}`, {signal: controller.signal});
  }

  syncLines(limit: number, refresh: Refresh, retry = false) {
    const reading = resultView(this.id);
    if (reading.filter && !reading.order) reading.order = 'original';
    const order = reading.order;
    if (order) return this.#loadSorted(order, limit, refresh, {retry});
    if (!retry) return this.ensure(limit,refresh);
    return this.load(limit, this.#attempt?.target ?? {document:this.page?.document, after:this.page?.after}, refresh);
  }

  #loadSorted(order: ConcordanceOrder, limit: number, refresh: Refresh,
              {offset, retry}: {offset?: number; retry?: boolean}) {
    const previous = this.#sorted;
    const document = this.scopeDocument;
    const filter = resultView(this.id).filter;
    const sameScope = previous?.document === document && previous.order === order && previous.filter === filter;
    const start = offset ?? (sameScope ? previous.start : 0);
    if (!retry && sameScope && previous.limit === limit &&
        (previous.start === start || previous.page?.start === start)) return previous.task;
    this.clearSort();
    const view: SortedView = {
      document, order, filter, start, limit, controller: new AbortController(), task: null, page: null, error: null,
    };
    this.#sorted = view;
    view.task = receivePage(this.#requestSorted(view, start), view.controller.signal, ({page, error}) => {
      view.page = page;
      view.error = error;
      view.task = null;
      refresh(this.id);
    });
    return view.task;
  }

  get examplePage() { return this.#sorted?.page ?? this.page; }

  position(layout: ResultLayout): ResultPosition {
    if (layout === 'works') return this.work.position;
    const order = views.get(this.id)?.order;
    return order
      ? {kind:'sorted', order, offset:this.#sorted?.page?.start ?? this.#sorted?.start ?? 0}
      : {kind:'sequence', after:this.page?.after ?? -1};
  }

  lines(run: RunSnapshot, paged: boolean) {
    const order = paged ? views.get(this.id)?.order : undefined;
    const sorted = order ? this.#sorted : undefined;
    const page = sorted ? sorted.page : paged ? this.page : null;
    const busy = sorted ? sorted.task !== null : this.loading;
    const error = sorted ? sorted.error : this.error;
    const target = this.#attempt?.target;
    const prefix = !sorted && (!target ||
      target.after === -1 && target.document == null && target.scopeDocument == null);
    const rows = page?.rows ?? (prefix ? run.rows[this.pattern] ?? [] : []);
    return {order, sorted:!!sorted, page, busy, error, rows};
  }

  restorePosition(
    position: ResultPosition | null, context: ConcordanceLocation, limit: number,
    refresh: Refresh,
  ): PageTask {
    const reading = resultView(this.id);
    const scope = context.scopeDocument ?? null;
    reading.filter = context.filter;
    const grouped = position?.kind === 'works' || position?.kind === 'overview';
    if (!grouped) this.work.cancel();
    if (position?.kind !== 'sequence' && this.loading) this.#cancel();
    this.returnAfter = context.returnAfter ?? -1;

    if (position?.kind === 'sorted') {
      reading.order = position.order;
      this.#setScope(scope);
      return this.#loadSorted(position.order, limit, refresh, {offset:position.offset});
    }
    reading.order = undefined;
    this.clearSort();
    if (!position) return null;
    if (grouped) return this.pattern ? this.work.restore(refresh, position) : null;
    return this.restore(limit, {document: context.document, after: position.after, scopeDocument: scope}, refresh);
  }

  #setScope(scope: number | null) {
    if (scope === this.scopeDocument) return;
    this.#cancel();
    this.scopeDocument = scope;
    this.page = null;
    this.#attempt = null;
  }

  #request(target: Target, signal: AbortSignal) {
    const {document, after, limit, documentsOffset, scopeDocument, query: q} = target;
    const query = new URLSearchParams({
      pattern: this.pattern, limit: String(limit), q, continuous: scopeDocument == null ? '1' : '0', after: String(after),
    });
    const selected = scopeDocument ?? document;
    if (selected != null) query.set('document', String(selected));
    if (documentsOffset != null) query.set('documents_offset', String(documentsOffset));
    return this.#fetch<DocumentPage>(query, signal);
  }

  async #fetch<T extends ReaderPage>(query: URLSearchParams, signal?: AbortSignal) {
    const page = await request<T>(`api/questions/runs/${this.id}/documents?${query}`, {signal});
    if (!query.get('q') && !signal?.aborted) {
      const {document, previous_document, next_document} = page;
      this.#neighbors = {document, previous_document, next_document};
    }
    return page;
  }

  cachedHit(run: RunSnapshot, target: HitLocation, projection: HitProjection, inspected?: MatchRecord) {
    // A null sequence targets the first match in the document, which may precede the loaded page.
    if (target.sequence === null || this.id !== run.id || this.pattern !== target.pattern) return;
    if (projection === 'work') {
      const row = this.work.find(target.sequence);
      if (row && matchesHit(row, target)) return row;
      if (!inspected?.work_location) return;
    } else {
      const matches = (row: MatchRecord) => matchesHit(row, target);
      const row = this.examplePage?.rows.find(matches) ?? run.rows[this.pattern]?.find(matches);
      if (row) return row;
    }
    return inspected && matchesHit(inspected, target) ? inspected : undefined;
  }

  async lookup(
    {document, sequence}: Pick<HitLocation, 'document' | 'sequence'>,
    projection: HitProjection, signal: AbortSignal,
  ): Promise<MatchRecord | undefined> {
    const query = new URLSearchParams({
      pattern: this.pattern, document: String(document), limit: '1',
      after: String(sequence == null ? -1 : sequence - 1),
    });
    let row: MatchRecord | undefined;
    if (projection === 'work') {
      const page = await request<WorkResultsPage>(`api/questions/runs/${this.id}/work-results?${query}`, {signal});
      row = page.groups[0]?.rows[0];
    } else {
      query.set('reader', 'match');
      row = (await this.#fetch<ReaderPage>(query, signal)).rows[0];
    }
    if (!row || row.document_ordinal !== document || row.pattern !== this.pattern) return;
    return sequence === null || row.sequence === sequence ? row : undefined;
  }

  async readerNeighbors(document: number, signal?: AbortSignal) {
    if (this.#neighbors?.document === document) return this.#neighbors;
    const query = new URLSearchParams({pattern: this.pattern, document: String(document), limit: '1', reader: 'neighbors'});
    return this.#fetch<ReaderPage>(query, signal);
  }

  #accept(target: Target, data: DocumentPage) {
    this.page = data;
    this.#attempt = null;
    this.scopeDocument = target.scopeDocument;
    this.limit = target.limit;
    this.#pageQuery = target.query;
  }

  ensure(limit: number, refresh?: Refresh) {
    if (this.loading) return null;
    const currentLimit = this.#attempt?.target.limit ?? (this.page && this.limit);
    if (currentLimit === limit && (this.#attempt?.target.query ?? this.#pageQuery) === this.query) return null;
    return this.load(limit, {document:this.page?.document, after:this.page?.after}, refresh);
  }

  restore(limit: number, target: Pick<Target, 'document' | 'after' | 'scopeDocument'>, refresh?: Refresh) {
    if (this.page && this.limit === limit && this.#pageQuery === this.query &&
        this.scopeDocument === target.scopeDocument && this.page.after === target.after &&
        (target.document == null || target.document === this.page.document)) {
      this.#cancel();
      this.#attempt = null;
      return null;
    }
    return this.load(limit, target, refresh);
  }

  load(limit: number, location: DocumentTarget = {}, refresh?: Refresh) {
    const {document = null, after = -1, documentsOffset = null, scopeDocument = this.scopeDocument} = location;
    const target = {document, after, documentsOffset, scopeDocument, limit, query:this.query};
    const attempt = this.#attempt;
    if (attempt?.error === null) {
      const last = attempt.target;
      if (last.document === document && last.after === after && last.documentsOffset === documentsOffset &&
          last.scopeDocument === scopeDocument && last.limit === limit && last.query === this.query) return attempt.task;
    }
    this.#cancel();
    this.#controller = new AbortController();
    const {signal} = this.#controller;
    const task = receivePage(this.#request(target, signal), signal, ({page, error}) => {
      if (error === null) this.#accept(target, page);
      else this.#attempt = {target, error};
      refresh?.(this.id);
    });
    this.#attempt = {target, error:null, task};
    return task;
  }

  async stepAcrossPage(step: number, current: () => boolean): Promise<MatchRecord | undefined> {
    const sorted = this.#sorted;
    if (sorted) {
      const start = step < 0 ? sorted.page?.previous : sorted.page?.next;
      if (start == null) return;
      const page = await ignoreCancellation(this.#requestSorted(sorted, start), sorted.controller.signal);
      if (!page || !current() || this.#sorted !== sorted) return;
      const next = edgeMatch(page, step);
      if (!next) return;
      sorted.start = page.start;
      sorted.page = page;
      return next;
    }
    const after = step < 0 ? this.page?.previous : this.page?.next;
    if (after == null || this.loading) return;
    const {scopeDocument, limit} = this;
    const target = {after, scopeDocument, document: null, documentsOffset: null, limit, query:this.query};
    this.#controller ??= new AbortController();
    const {signal} = this.#controller;
    const page = await ignoreCancellation(this.#request(target, signal), signal);
    if (!page || signal.aborted || !current()) return;
    const next = edgeMatch(page, step);
    if (next) this.#accept(target, page);
    return next;
  }
}

interface PatternSelection {
  pattern?: string;
  automatic: boolean;
}

export function choosePattern(run: RunSnapshot, selection: PatternSelection, preferred: string) {
  let {pattern, automatic} = selection;
  const {definitions, counts} = run;
  if (pattern && Object.hasOwn(counts, pattern) && (!automatic || counts[pattern] > 0)) {
    return {pattern, automatic};
  }
  const names = definitions.length ? definitions : Object.keys(counts);
  if (!pattern || !names.includes(pattern)) {
    if (preferred && names.includes(preferred)) return {pattern:preferred, automatic:false};
    pattern = names[0] ?? '';
    automatic = true;
  }
  if (automatic && !(counts[pattern] > 0)) {
    for (const name of names) {
      if (counts[name] > (counts[pattern] ?? 0)) pattern = name;
    }
  }
  return {pattern, automatic};
}

interface ResultView extends PatternSelection {
  recipe?: QueryRecipe;
  scope?: {where: string; labels: Record<Locale, string>};
  filter: string;
  layout?: ResultLayout;
  order?: ConcordanceOrder;
  patterns: Map<string, DocumentView>;
}

const views = new Map<string, ResultView>();

export function resultView(id: string): ResultView {
  let view = views.get(id);
  if (!view) {
    view = {automatic: false, filter: '', patterns: new Map()};
    views.set(id, view);
  }
  return view;
}

export function firstPagePending(id: string, grouped: boolean): boolean {
  const view = views.get(id);
  const pattern = view?.pattern ?? '';
  if (grouped && !pattern) return false;
  const documents = view?.patterns.get(pattern);
  const source = grouped ? documents?.work : documents;
  return !source?.page && source?.error == null;
}

export function selectPattern(run: RunSnapshot, preferred: string, requested?: string) {
  const view = resultView(run.id);
  const next = requested ? {pattern:requested, automatic:false} : choosePattern(run, view, preferred);
  if (view.pattern && view.pattern !== next.pattern) {
    view.patterns.get(view.pattern)?.deactivate();
  }
  view.pattern = next.pattern;
  view.automatic = next.automatic;
  return next.pattern;
}

export function prunePages(retain: (id: string) => boolean) {
  for (const [id, view] of views) {
    if (retain(id)) continue;
    views.delete(id);
    for (const page of view.patterns.values()) page.deactivate();
  }
}

export function documentView(run: RunSnapshot, pattern: string): DocumentView {
  const {patterns} = resultView(run.id);
  let view = patterns.get(pattern);
  if (!view) {
    view = new DocumentView(run.id, pattern);
    patterns.set(pattern, view);
  }
  return view;
}

type SortedPage = Pick<DocumentPage,'rows'|'after'|'start'|'matches_total'|'previous'|'next'|'document'>;

interface SortedView {
  readonly filter: string;
  readonly document: number | null;
  readonly order: ConcordanceOrder;
  readonly limit: number;
  readonly controller: AbortController;
  start: number;
  task: PageTask;
  page: SortedPage | null;
  error: string | null;
}

export function clearSortedView(id: string) {
  const view = views.get(id);
  view?.patterns.get(view.pattern ?? '')?.clearSort();
}

function ignoreCancellation<T>(pending: Promise<T>, signal: AbortSignal) {
  return pending.catch(error => {
    if (!signal.aborted) throw error;
  });
}

function edgeMatch(page: SortedPage, step: number) {
  return step < 0 ? page.rows.findLast(row => !row.preview_omitted) : page.rows.find(row => !row.preview_omitted);
}
