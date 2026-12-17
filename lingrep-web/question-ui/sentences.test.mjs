import test from 'node:test';
import assert from 'node:assert/strict';
import { SentenceStore } from './service.js';

const stored = (sentence, analysis_identity='a') => ({ sentence, analysis_identity, tokens:[] });
const lines = Array.from({length:50}, (_, sentence) => ({sentence}));

test('entry and inspection share pending reads, including early rows beyond the recent cache', async () => {
  const calls = [];
  let pending = 0, peak = 0;
  const store = new SentenceStore(async path => {
    calls.push(path);
    peak = Math.max(peak, ++pending);
    await Promise.resolve();
    pending--;
    return stored(Number(path.split('=').at(-1)));
  });
  const loading = store.loadEntry('x/y','a',[...lines, ...lines]);
  const first = await store.read('x/y','a',0);
  await loading;
  assert.equal(await store.read('x/y','a',0), first);
  assert.equal(store.entry('x/y','a')?.get(0), first);
  assert.equal(calls.length,50);
  assert.equal(peak,6);
  assert.equal(calls[0],'api/questions/data/x%2Fy/tokens?sentence=0');
  store.clearEntry();
  assert.equal(store.entry('x/y','a')?.get(0),undefined);
  await store.read('x/y','a',0);
  assert.equal(calls.length,51);
});

test('stale, misplaced and malformed replies cannot poison a later inspection', async () => {
  const replies = [stored(1,'old'),stored(2),{},stored(1),stored(1,'b'),stored(1)];
  const store = new SentenceStore(async () => replies.shift());
  for (const reason of [/another corpus/,/another sentence/,/could not be read/]) {
    await assert.rejects(store.read('x','a',1), reason);
  }
  assert.deepEqual(await store.read('x','a',1), stored(1));
  assert.deepEqual(await store.read('x','b',1), stored(1,'b'));
  assert.deepEqual(await store.read('y','a',1), stored(1));
  assert.equal(replies.length,0);
});

test('leaving the entry stops queued batches and discards late list updates', async () => {
  let requests = 0;
  const store = new SentenceStore(async () => stored(requests++));
  const loading = store.loadEntry('x','a',lines);
  store.clearEntry();
  await loading;
  assert.equal(requests,6);
  assert.equal(store.entry('x','a')?.get(0),undefined);
});

test('a failed list read remains retryable in the inspector', async () => {
  let attempts = 0;
  const store = new SentenceStore(async () => {
    if (++attempts === 1) throw new Error('offline');
    return stored(0);
  });
  await store.loadEntry('x','a',[lines[0]]);
  assert.equal(store.entry('x','a')?.get(0).message,'offline');
  assert.deepEqual(await store.read('x','a',0),stored(0));
});
