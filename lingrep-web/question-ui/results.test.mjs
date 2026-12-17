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
  const {documentView, loadSortedPage, clearSortedView} = await import('./pages.js');
  const id = 'step', pattern = 'subject';
  globalThis.document = {baseURI:'https://example.test/'};
  t.after(() => { delete globalThis.document; clearSortedView(id); });
  const first = {rows:[{sequence:0}],start:0,next:1};
  let reply = first;
  t.mock.method(globalThis, 'fetch', async () => Response.json(reply));
  const view = documentView({id}, pattern);
  view.page = first;
  view.limit = 1;
  for (const sorted of [false, true]) {
    reply = first;
    const active = sorted ? loadSortedPage(id, pattern, 'match', null, 1, () => {}) : view;
    await active.task;
    const original = active.page;
    for (const omitted of [false, true]) {
      reply = {rows:[{sequence:1,preview_omitted:omitted}],start:1,next:null};
      let current = true;
      const pending = view.stepAcrossPage(1, () => current);
      if (!omitted) current = false;
      assert.equal(await pending, undefined);
      assert.equal(active.page, original);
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
  const last = load(19);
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
  t.mock.method(globalThis, 'fetch', (_, {signal}) => new Promise(resolve => {
    requests.push({signal, reply:page => resolve(Response.json(page))});
  }));
  const id = 'by-work', {work} = documentView({id}, 'noun');
  const refresh = t.mock.fn();
  const dense = work.load(refresh);
  assert.equal(work.load(refresh), dense);
  const overview = work.load(refresh, 5, true);
  assert.equal(requests[0].signal.aborted, true);
  requests[1].reply({groups:[], total:8, next:null});
  await overview;
  requests[0].reply({groups:[], total:8, start:0, previous:null, next:79});
  await dense;
  assert.deepEqual(work.page, {groups:[], total:8, start:5, previous:0, next:null});
  const last = work.load(refresh, 0, true);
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
