import test from 'node:test';
import assert from 'node:assert/strict';
import { selectLines } from './results.js';

const token = (text, space_before = false) => ({attributes:{text}, space_before});

test('filtering keeps original page positions, document counts and source spacing', () => {
  const rows = Array.from({length:32}, (_, i) => ({
    document_ordinal: i % 5,
    left_context: [token('the')],
    tokens: [{attributes:{text:'cat',surface:i % 3 ? 'Cats' : 'Cat'}, space_before:true}],
    right_context: [token(i % 2 ? '!' : '?')],
  }));
  for (const filter of ['', 'the Cat', 'Cats!', 'Cat?', 'cat', 'theCat']) {
    for (const limit of [1, 4, 17, 32, 90]) {
      const expected = rows.filter((_, i) =>
        ('the Cat' + (i % 3 ? 's' : '') + (i % 2 ? '!' : '?')).includes(filter)
      ).slice(0,limit);
      const {indices, shownCounts} = selectLines(rows,filter,limit);
      assert.deepEqual(indices,expected.map(row => rows.indexOf(row)));
      const documents = new Set(expected.map(row => row.document_ordinal));
      assert.deepEqual(shownCounts,new Map([...documents].map(id =>
        [id,expected.filter(row => row.document_ordinal === id).length])));
    }
  }
});

test('selection stops reading the page once the visible limit is filled', () => {
  const rows = [{document_ordinal:1,tokens:[token('犬')]},{document_ordinal:2,tokens:[token('猫')]}];
  Object.defineProperty(rows,2,{get(){throw new Error('read past visible results');}});
  assert.deepEqual(selectLines(rows,'猫',1).indices,[1]);
  assert.deepEqual(selectLines(rows,'',1).indices,[0]);
});

test('a superseded step or a page without previews leaves the inspected page intact', async t => {
  const {documentView, prunePages} = await import('./pages.js');
  const id = 'step', pattern = 'subject';
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; prunePages(key => key !== id); });
  const first = {rows:[{sequence:0}],start:0,next:1};
  let reply = first;
  t.mock.method(globalThis, 'fetch', async () => Response.json(reply));
  const view = documentView({id}, pattern);
  view.page = first;
  view.limit = 1;
  for (const sorted of [false, true]) {
    reply = first;
    if (sorted) await view.restorePosition(
      {kind:'sorted',order:'match',offset:0}, {filter:''}, 1, () => {},
    );
    const original = view.examplePage;
    for (const omitted of [false, true]) {
      reply = {rows:[{sequence:1,preview_omitted:omitted}],start:1,next:null};
      let current = true;
      const pending = view.stepAcrossPage(1, () => current);
      if (!omitted) current = false;
      assert.equal(await pending, undefined);
      assert.equal(view.examplePage, original);
    }
  }
});

test('retiring a run releases every pattern page while keeping live runs and their cursors', async () => {
  const {documentView, prunePages, resultView} = await import('./pages.js');
  const old = {id:'retired'}, kept = {id:'retained'};
  const first = documentView(old, 'a'), second = documentView(old, 'b');
  const selected = documentView(kept, 'a');
  selected.returnAfter = 42;
  for (const run of [old, kept]) {
    Object.assign(resultView(run.id), {filter:'猫',pattern:'a',layout:'kwic',order:'match'});
  }
  prunePages(id => id === kept.id);
  assert.notEqual(documentView(old, 'a'), first);
  assert.notEqual(documentView(old, 'b'), second);
  assert.equal(documentView({...kept}, 'a'), selected);
  assert.equal(selected.returnAfter, 42);
  assert.equal(resultView(kept.id).filter, '猫');
  assert.equal(resultView(kept.id).order, 'match');
  assert.equal(resultView(old.id).filter, '');
  assert.equal(resultView(old.id).order, undefined);
});

test('superseding or retiring a document request aborts fetch and rejects late replies', async t => {
  const {documentView, prunePages} = await import('./pages.js');
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; });
  const requests = [];
  t.mock.method(globalThis, 'fetch', (_, options) => new Promise(resolve => {
    requests.push({signal:options?.signal, reply:page => resolve(Response.json(page))});
  }));
  const id = 'replace', pattern = 'noun', view = documentView({id}, pattern);
  const load = after => view.load(10, {after});
  const first = load(-1), next = load(9);
  assert.equal(requests[0].signal?.aborted, true);
  assert.equal(requests[1].signal.aborted, false);
  requests[1].reply({after:9});
  assert.equal(await next, true);
  requests[0].reply({after:-1});
  assert.equal(await first, false);
  assert.equal(view.page.after, 9);
  assert.equal(view.restore(10, {after:9, document:null, scopeDocument:null}), null);
  const last = view.restore(10, {after:9, document:0, scopeDocument:0});
  prunePages(key => key !== id);
  assert.equal(requests[2].signal.aborted, true);
  requests[2].reply({after:19});
  assert.equal(await last, false);
  assert.equal(view.page.after, 9);
  assert.equal(view.error, null);
});

test('grouped pages share a pending request and ignore replies after replacement or retirement', async t => {
  const {documentView, prunePages} = await import('./pages.js');
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; });
  const requests = [];
  t.mock.method(globalThis, 'fetch', (url, {signal}) => new Promise(resolve => {
    requests.push({url:new URL(url), signal, reply:page => resolve(Response.json(page))});
  }));
  const id = 'by-work', {work} = documentView({id}, 'noun');
  const refresh = t.mock.fn();
  const dense = work.load(refresh);
  assert.equal(work.load(refresh), dense);
  assert.equal(requests[0].url.pathname.endsWith('/work-results'), true);
  assert.equal(requests[0].url.searchParams.get('after'), '-1');
  assert.equal(requests[0].url.searchParams.has('offset'), false);
  const overview = work.restore(refresh, {kind:'overview', offset:5});
  assert.equal(requests[1].url.pathname.endsWith('/work-samples'), true);
  assert.equal(requests[1].url.searchParams.get('offset'), '5');
  assert.equal(requests[1].url.searchParams.has('after'), false);
  assert.equal(requests[0].signal.aborted, true);
  requests[1].reply({groups:[], total:8, next:null});
  await overview;
  requests[0].reply({groups:[], total:8, start:0, previous:null, next:79});
  await dense;
  assert.deepEqual(work.page, {groups:[], total:8, start:5, previous:0, next:null});
  assert.equal(work.restore(refresh, {kind:'overview', offset:5}), null);
  const last = work.restore(refresh, {kind:'works', after:5});
  assert.equal(requests[2].url.searchParams.get('after'), '5');
  prunePages(key => key !== id);
  assert.equal(requests[2].signal.aborted, true);
  requests[2].reply({groups:[], total:8, next:5});
  await last;
  assert.equal(work.page, null);
  assert.equal(refresh.mock.callCount(), 1);
});

test('reader links use unfiltered document order even if the finder changes mid-request', async t => {
  const {documentView} = await import('./pages.js');
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; });
  const view = documentView({id:'reader'}, 'noun');
  const fetch = t.mock.method(globalThis, 'fetch', async url => {
    const filtered = new URL(url).searchParams.get('q');
    return Response.json({document:4, previous_document:filtered ? null : 3, next_document:7});
  });
  view.query = 'author';
  const loading = view.load(10);
  view.query = '';
  await loading;
  assert.equal(view.page.previous_document, null);
  assert.equal((await view.readerNeighbors(4)).previous_document, 3);
  assert.equal((await view.readerNeighbors(4)).next_document, 7);
  assert.equal(fetch.mock.callCount(), 2);
  const query = new URL(fetch.mock.calls[1].arguments[0]).searchParams;
  assert.equal(query.get('reader'), 'neighbors');
  assert.equal(query.has('q'), false);
  assert.equal(view.page.previous_document, null);
});

test('automatic pattern choice follows arriving counts until a match or an explicit choice', async () => {
  const {choosePattern} = await import('./pages.js');
  const definitions = ['empty', 'first', 'second'];
  const pending = choosePattern({definitions, counts:{}}, {automatic:false}, '');
  assert.deepEqual(pending, {pattern:'empty', automatic:true});
  const run = {definitions, counts:{empty:0, first:2, second:2}};
  const matched = choosePattern(run, pending, '');
  assert.deepEqual(matched, {pattern:'first', automatic:true});
  const complete = {...run, counts:{empty:0, first:2, second:9}};
  assert.deepEqual(choosePattern(complete, matched, ''), matched);
  assert.equal(choosePattern(complete, pending, '').pattern, 'second');
  const explicit = {pattern:'empty', automatic:false};
  assert.deepEqual(choosePattern(complete, explicit, 'second'), explicit);
  assert.deepEqual(choosePattern(complete, {automatic:false}, 'empty'), explicit);
});

test('rendering again reuses pending, failed and completed pages until the line limit changes', async t => {
  const {DocumentView} = await import('./pages.js');
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; });
  const view = new DocumentView('resize', 'noun');
  const requests = [];
  t.mock.method(globalThis, 'fetch', async url => {
    const params = new URL(url).searchParams;
    requests.push(['limit','after','document'].map(key => params.get(key)));
    if (requests.length === 1) throw new Error('Offline');
    return Response.json({after:17, document:0, rows:[]});
  });
  const pending = view.ensure(10);
  assert.equal(view.ensure(10), null);
  await pending;
  assert.equal(view.error, 'Offline');
  assert.equal(view.ensure(10), null);
  await view.ensure(20);
  assert.equal(view.error, null);
  assert.equal(view.ensure(20), null);
  await view.ensure(30);
  assert.deepEqual(requests, [['10','-1',null], ['20','-1',null], ['30','17','0']]);
});

test('a missing saved match never resolves to the next row in the document', async t => {
  const {DocumentView} = await import('./pages.js');
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; });
  const view = new DocumentView('lookup', 'noun');
  const {signal} = new AbortController();
  const row = {pattern:'noun', sequence:17, document_ordinal:0};
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    assert.equal(options.signal, signal);
    const {pathname, searchParams} = new URL(url);
    assert.equal(searchParams.get('limit'), '1');
    assert.equal(searchParams.get('document'), '0');
    if (pathname.endsWith('/work-results')) return Response.json({groups:[{rows:[row]}]});
    assert.equal(searchParams.get('reader'), 'match');
    return Response.json({document:0, rows:[row]});
  });
  for (const projection of ['reader', 'work']) {
    assert.equal(await view.lookup({document:0, sequence:16}, projection, signal), undefined);
    assert.deepEqual(await view.lookup({document:0, sequence:17}, projection, signal), row);
    assert.deepEqual(await view.lookup({document:0, sequence:null}, projection, signal), row);
    row.document_ordinal = 1;
    assert.equal(await view.lookup({document:0, sequence:null}, projection, signal), undefined);
    row.document_ordinal = 0;
    row.pattern = 'verb';
    assert.equal(await view.lookup({document:0, sequence:17}, projection, signal), undefined);
    row.pattern = 'noun';
  }
});

test('grouped navigation stops searching once it finds the requested sequence', async () => {
  const {WorkView} = await import('./pages.js');
  const work = new WorkView('run', 'noun');
  const row = {sequence:0};
  work.page = {groups:[{rows:[row]}, {get rows() { throw new Error('read past selected group'); }}]};
  assert.equal(work.find(0), row);
  assert.equal(work.find(null), undefined);
});

test('after a first-page error users can retry the selected layout without waiting for other pages', async t => {
  const {documentView, firstPagePending, prunePages, selectPattern} = await import('./pages.js');
  const run = {id:'first-page'};
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; prunePages(id => id !== run.id); });
  const fetchPage = t.mock.method(globalThis, 'fetch', async () => { throw new TypeError(); });
  const pending = () => [false, true].map(grouped => firstPagePending(run.id, grouped));
  assert.deepEqual(pending(), [true, false]);
  selectPattern(run, '', 'noun');
  const view = documentView(run, 'noun');
  assert.deepEqual(pending(), [true, true]);
  await view.ensure(10);
  assert.deepEqual(pending(), [false, true]);
  assert.equal(view.error, 'TypeError');
  assert.equal(view.ensure(10), null);
  fetchPage.mock.mockImplementation(async () => Response.json({error:''}, {status:503}));
  await view.work.load(() => {});
  assert.deepEqual(pending(), [false, false]);
  assert.equal(view.work.error, 'HTTP 503');
  assert.equal(view.work.ensure(() => {}), null);
  assert.equal(fetchPage.mock.callCount(), 2);
  fetchPage.mock.mockImplementation(async () => Response.json({groups:[], total:0}));
  const retry = view.work.load(() => {});
  assert.deepEqual(pending(), [false, true]);
  await retry;
  assert.equal(view.work.error, null);
  assert.deepEqual(pending(), [false, false]);
  selectPattern(run, '', 'verb');
  assert.deepEqual(pending(), [true, true]);
});

test('replacing a sorted page during a step cancels the step and preserves real request errors', async t => {
  const {documentView, prunePages} = await import('./pages.js');
  const id = 'resize-during-step', pattern = 'noun';
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; prunePages(key => key !== id); });
  let offline = false;
  t.mock.method(globalThis, 'fetch', async (url, {signal}) => {
    if (new URL(url).searchParams.get('start') === '0') {
      return Response.json({start:0, rows:[{sequence:0}], next:1});
    }
    if (offline) throw new Error('offline');
    return new Promise((_, reject) => signal.addEventListener('abort', () => reject(signal.reason)));
  });
  const view = documentView({id}, pattern);
  const load = limit => view.restorePosition(
    {kind:'sorted',order:'match',offset:0}, {filter:''}, limit, () => {},
  );
  await load(1);
  const step = view.stepAcrossPage(1, () => true);
  const resized = load(2);
  assert.equal(await step, undefined);
  await resized;
  offline = true;
  await assert.rejects(view.stepAcrossPage(1, () => true), /offline/);
  assert.equal(view.examplePage.start, 0);
});

test('only the last of three page requests remains visible in every layout and reply order', async t => {
  const {documentView, resultView, prunePages} = await import('./pages.js');
  const id = 'restore-layout';
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; prunePages(key => key !== id); });
  const requests = [];
  t.mock.method(globalThis, 'fetch', (url, {signal}) => new Promise((resolve, reject) => {
    const params = new URL(url).searchParams;
    const start = Number(params.get('after') ?? params.get('offset') ?? params.get('start'));
    requests.push({signal, reject, reply:() => resolve(Response.json({start, after:start, rows:[], groups:[], total:50}))});
  }));
  const positions = n => [
    {kind:'sequence', after:n}, {kind:'sorted', order:'left', offset:n},
    {kind:'works', after:n}, {kind:'overview', offset:n},
  ];
  const orders = [[0,1,2], [0,2,1], [1,0,2], [1,2,0], [2,0,1], [2,1,0]];
  for (const first of positions(10)) for (const second of positions(20)) for (const last of positions(30)) {
    for (const order of orders) for (const staleFailure of [false, true]) {
      const trace = JSON.stringify([first, second, last, order, staleFailure]);
      const view = documentView({id}, 'noun');
      let refreshes = 0;
      const refresh = () => refreshes++;
      const tasks = [first, second, last].map(position =>
        view.restorePosition(position, {document:null, filter:'猫'}, 10, refresh));
      assert.deepEqual(requests.map(r => r.signal.aborted), [true, true, false], trace);
      for (const i of order) {
        if (staleFailure && i === 1) requests[i].reject(new Error('stale failure'));
        else requests[i].reply();
        assert.equal(await tasks[i], i === 2, trace);
      }
      const reading = resultView(id);
      assert.equal(reading.order, last.order, trace);
      assert.equal(view.page?.after, last.kind === 'sequence' ? 30 : undefined, trace);
      const lines = view.lines({rows:{}}, true);
      assert.equal(lines.error, null, trace);
      assert.equal(view.work.error, null, trace);
      assert.equal(lines.sorted, last.kind === 'sorted', trace);
      if (lines.sorted) assert.equal(lines.page.start, 30, trace);
      assert.deepEqual(view.position(['works','overview'].includes(last.kind) ? 'works' : 'kwic'), last, trace);
      assert.equal(view.work.page?.start, ['works','overview'].includes(last.kind) ? 30 : undefined, trace);
      assert.equal(refreshes, 1, trace);
      prunePages(key => key !== id);
      requests.length = 0;
    }
  }
});

test('switching patterns cancels a pending sort before the next page starts', async t => {
  const {documentView, prunePages, selectPattern} = await import('./pages.js');
  const run = {id:'switch-during-sort'};
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; prunePages(id => id !== run.id); });
  let reply, signal;
  t.mock.method(globalThis, 'fetch', (_, options) => new Promise(resolve => {
    signal = options.signal;
    reply = () => resolve(Response.json({start:0, rows:[]}));
  }));
  selectPattern(run, '', 'noun');
  const view = documentView(run, 'noun');
  const refresh = t.mock.fn();
  const sorting = view.restorePosition(
    {kind:'sorted',order:'left',offset:0}, {filter:''}, 10, refresh,
  );
  selectPattern(run, '', 'verb');
  reply();
  await sorting;
  assert.equal(signal.aborted, true);
  assert.equal(refresh.mock.callCount(), 0);
});

test('retrying a sort preserves the scoped offset and never substitutes unsorted preview rows', async t => {
  const {documentView, prunePages} = await import('./pages.js');
  const run = {id:'retry-sort', rows:{verb:[{sequence:0}]}};
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; prunePages(id => id !== run.id); });
  const urls = [];
  t.mock.method(globalThis, 'fetch', async url => {
    urls.push(url);
    if (urls.length === 1) throw new Error('offline');
    return Response.json({start:20, rows:[{sequence:31}]});
  });
  const view = documentView(run, 'verb');
  const sorting = view.restorePosition(
    {kind:'sorted', order:'right', offset:20}, {scopeDocument:7, filter:''}, 10, () => {},
  );
  await sorting;
  assert.equal(view.lines(run, true).error, 'offline');
  assert.deepEqual(view.lines(run, true).rows, []);
  view.syncLines(10, () => {});
  assert.equal(urls.length, 1);
  const refreshed = new Promise(resolve => view.syncLines(10, resolve, true));
  assert.equal(view.lines(run, true).busy, true);
  assert.deepEqual(view.lines(run, true).rows, []);
  assert.equal(await refreshed, run.id);
  assert.equal(urls[1], urls[0]);
  assert.deepEqual(Object.fromEntries(new URL(urls[1]).searchParams),
    {pattern:'verb', order:'right', start:'20', limit:'10', document:'7'});
  assert.deepEqual(view.lines(run, true).rows, [{sequence:31}]);
});

test('Back to a cached concordance drops the failed destination and its retry', async t => {
  const {DocumentView} = await import('./pages.js');
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; });
  const view = new DocumentView('back', 'noun');
  const requests = [];
  t.mock.method(globalThis, 'fetch', async url => {
    const query = new URL(url).searchParams;
    requests.push(query.get('after'));
    if (query.get('after') === '9') throw new Error('offline');
    return Response.json({after:-1, document:0, rows:[{sequence:0}]});
  });
  await view.ensure(10);
  const first = view.page;
  await view.load(10, {after:9});
  assert.equal(view.error, 'offline');
  await view.syncLines(10, () => {}, true);
  assert.equal(view.error, 'offline');
  assert.equal(view.restore(10, {after:-1, document:null, scopeDocument:null}), null);
  assert.equal(view.error, null);
  assert.equal(view.page, first);
  assert.equal(view.ensure(10), null);
  assert.deepEqual(requests, ['-1','9','9']);
});

test('restoring a pending concordance shares only the same document request', async t => {
  const {documentView, prunePages} = await import('./pages.js');
  const id = 'pending-lines';
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; prunePages(key => key !== id); });
  const signals = [];
  t.mock.method(globalThis, 'fetch', async (_, {signal}) => {
    signals.push(signal);
    return Response.json({after:5, document:0, rows:[]});
  });
  const view = documentView({id}, 'noun');
  const refresh = t.mock.fn();
  const restore = (limit, scopeDocument = null) => view.restorePosition(
    {kind:'sequence', after:5}, {document:0, scopeDocument, filter:''}, limit, refresh);
  const first = restore(10);
  assert.equal(restore(10), first);
  const resized = restore(20);
  const scoped = restore(20, 0);
  view.query = '猫';
  const filtered = restore(20, 0);
  assert.equal(restore(20, 0), filtered);
  assert.deepEqual(signals.map(signal => signal.aborted), [true, true, true, false]);
  assert.deepEqual(await Promise.all([first, resized, scoped, filtered]), [false, false, false, true]);
  assert.equal(refresh.mock.callCount(), 1);
  assert.equal(restore(20, 0), null);
  view.query = '';
  assert.equal(await restore(20, 0), true);
  assert.equal(await restore(30, 0), true);
  assert.equal(signals.length, 6);
});

test('restoring the first grouped page starts the request without a render pass', async t => {
  const {documentView, prunePages} = await import('./pages.js');
  const id = 'grouped-link';
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; prunePages(key => key !== id); });
  const fetch = t.mock.method(globalThis, 'fetch', async () => Response.json({groups:[], total:0}));
  const view = documentView({id}, 'noun');
  const refresh = t.mock.fn();
  const restore = () => view.restorePosition({kind:'works', after:-1}, {filter:''}, 10, refresh);
  const task = restore();
  assert.equal(fetch.mock.callCount(), 1);
  assert.equal(restore(), task);
  assert.equal(await task, true);
  assert.equal(refresh.mock.callCount(), 1);
  assert.equal(restore(), null);
  assert.equal(fetch.mock.callCount(), 1);
});

test('saved matches reuse only rows from the addressed run, pattern and document', async () => {
  const {DocumentView} = await import('./pages.js');
  const target = {pattern:'noun', document:2, sequence:7};
  const preview = {pattern:'noun', document_ordinal:2, sequence:7};
  const page = {...preview};
  const work = {...preview,work_location:{sentence:4}};
  const run = {id:'run',rows:{noun:[preview]}};
  const view = new DocumentView(run.id,'noun');
  view.page = {rows:[page]};
  view.work.page = {groups:[{rows:[work]}]};
  for (const projection of ['reader','work']) {
    const find = coordinates => view.cachedHit(run,coordinates,projection,work);
    assert.equal(find(target),projection==='reader'?page:work);
    assert.equal(find({...target,document:3}),undefined);
    assert.equal(find({...target,pattern:'verb'}),undefined);
    assert.equal(find({...target,sequence:null}),undefined);
    assert.equal(find({...target,sequence:8}),undefined);
    assert.equal(view.cachedHit({...run,id:'other'},target,projection,work),undefined);
  }
  view.page = view.work.page = null;
  assert.equal(view.cachedHit(run,target,'reader',work),preview);
  assert.equal(view.cachedHit(run,target,'work',preview),undefined);
  assert.equal(view.cachedHit(run,target,'work',work),work);
});
