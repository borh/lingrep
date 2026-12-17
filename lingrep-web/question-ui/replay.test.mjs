import test from 'node:test';
import assert from 'node:assert/strict';
import { runningSnapshot } from './model.js';
import { RunReplay, SearchHistory, historyRun } from './state.mjs';

const start = runningSnapshot('run', {dataset:'gsd', source:'p := [].', where:''});
const word = sequence => ({pattern:'p', sequence, surface:'日本'});
const frame = (version, n, rows) => ({
  ...start, version, received:n, definitions:['p'], counts:{p:n}, rows:{p:rows},
});

test('scrubbing reconstructs exact snapshots across counts-only updates and stream resets', () => {
  const replay = new RunReplay();
  const first = frame(1, 4, [word(1)]);
  const second = {...frame(2, 7, [...first.rows.p,word(2)]), notices:['partial']};
  const third = {...second,version:3,received:8,counts:{p:8}};
  const reset = frame(4, 11, [word(9)]);
  const final = {...reset,version:5,phase:'complete'};
  for (const snapshot of [first,second,third,reset,final]) replay.record(snapshot, snapshot===reset);
  assert.equal(replay.length,5);
  for (const i of [4,1,2,0,3]) assert.deepEqual(replay.at(i),[first,second,third,reset,final][i]);
  assert.equal(replay.at(0).rows.p[0],first.rows.p[0]);
});

test('only changed progress is sampled and the last slot always holds completion', () => {
  const replay = new RunReplay();
  for(let i=0;i<300;i++) {
    replay.record(frame(i*2,i,[]),false);
    replay.record(frame(i*2+1,i,[]),false);
  }
  const final = {...frame(600,299,[]),phase:'complete'};
  replay.record(final,false);
  assert.equal(replay.length,240);
  assert.equal(replay.at(238).version,476);
  assert.deepEqual(replay.at(239),final);
});

test('session replay stores progress without duplicating the preview and reads older recordings', () => {
  const replay = new RunReplay();
  const final = {...frame(2,3,[word(1),word(2)]),phase:'complete'};
  const partial = frame(1,1,[final.rows.p[0]]);
  replay.record(partial,false);
  replay.record(final,false);
  const saved = replay.serialize();
  assert.ok(!saved.includes('日本'));
  const legacy = [partial,final].map(({id,phase,received,counts,version,definitions}) =>
    ({id,phase,received,counts,version,definitions}));
  for (const value of [saved,JSON.stringify({frames:legacy,final})]) {
    const restored = RunReplay.restore(final,value);
    assert.deepEqual(restored.at(0),partial);
    assert.deepEqual(restored.at(1),final);
  }
  for (const value of [null,'{','{}',saved.replaceAll('run"', 'other"')]) {
    assert.equal(RunReplay.restore(final,value).length,0);
  }
});

test('a restored replay never borrows future matches or rows from a different preview', () => {
  const replay = new RunReplay();
  const prior = frame(1,3,[word(90)]);
  const partial = frame(2,4,[word(10)]);
  const final = {...frame(3,7,[word(10),word(20)]),phase:'complete'};
  replay.record(prior,false);
  replay.record(partial,true);
  replay.record(final,false);
  const restored = RunReplay.restore(final,replay.serialize());
  assert.deepEqual(restored.at(1),partial);
  assert.deepEqual(restored.at(0),{...prior,rows:{}});
  assert.deepEqual(restored.at(2),final);
  assert.deepEqual(replay.at(0),prior);
});

test('invalid saved preview lengths cannot point outside the completed run', () => {
  const replay = new RunReplay();
  const final = {...frame(1,1,[word(1)]),phase:'complete'};
  replay.record(final,false);
  const saved = JSON.parse(replay.serialize());
  for (const lengths of [null, [], {p:-1}, {p:0.5}, {other:1}, {constructor:1}]) {
    saved.frames[0].lengths = lengths;
    assert.equal(RunReplay.restore(final,JSON.stringify(saved)).length,0);
  }
});

test('a reset between sampled updates ends the old preview even at the same count', () => {
  const replay = new RunReplay();
  const first = frame(1,2,[word(1)]);
  replay.record(first,false);
  replay.record(frame(2,2,[]),true);
  replay.record(frame(3,3,[word(3)]),false);
  assert.equal(replay.length,2);
  assert.deepEqual(replay.at(0),first);
});

test('restoring a full timeline reads preview rows only when a frame is requested', () => {
  const replay = new RunReplay();
  const rows = Array.from({length:1024}, (_, i) => word(i));
  for(let i=1;i<240;i++) replay.record(frame(i,i,rows.slice(0,i)),false);
  const final = {...frame(240,1024,rows),phase:'complete'};
  replay.record(final,false);
  let reads = 0;
  const preview = new Proxy(rows, {get(target,key) {
    if (typeof key === 'string' && /^\d+$/.test(key)) reads++;
    return target[key];
  }});
  const restored = RunReplay.restore({...final,rows:{p:preview}}, replay.serialize());
  assert.equal(restored.length,240);
  assert.equal(reads,0);
  assert.deepEqual(restored.at(2).rows.p,rows.slice(0,3));
  assert.equal(reads,3);
});

test('only accepted completions replace the last successful replay', () => {
  const history = new SearchHistory();
  const first = history.start('first',start);
  const completed = {...first,phase:'complete'};
  assert.ok(history.accept(completed,true));
  const recorded = history.recorded;
  const second = history.start('second',start);
  assert.ok(history.accept({...second,received:2},false));
  history.cancel('first');
  assert.equal(history.current.phase,'running');
  assert.equal(history.accept(completed,true),false);
  history.cancel('second');
  assert.equal(history.current.phase,'cancelled');
  assert.equal(history.current.received,2);
  assert.equal(history.accept({...second,phase:'complete'},false),false);
  history.failedRequest(start,'offline');
  assert.equal(history.current.error,'offline');
  assert.equal(history.previous,completed);
  assert.equal(history.completed,completed);
  assert.equal(history.recorded,recorded);
  const third = history.start('third',start);
  assert.ok(history.accept({...third,phase:'complete'},false));
  assert.equal(history.recorded.length,1);
  assert.equal(history.recorded.at(0).id,'third');
});

test('seeking, stopping and starting a search interrupt pending replay frames', async t => {
  t.mock.timers.enable({apis:['setTimeout']});
  const history = new SearchHistory();
  const partial = frame(1,1,[word(1)]);
  const final = {...frame(2,2,[word(1),word(2)]),phase:'complete'};
  history.start(start.id,start);
  history.accept(partial,true);
  history.accept(final,false);
  const saved = history.snapshot;
  const recording = history.recorded.serialize();
  for (const change of ['seek','stop','search']) {
    history.restore(saved,recording);
    const rendered = [];
    const playback = history.play(()=>rendered.push(history.current.phase));
    assert.equal(history.replaying,true);
    assert.deepEqual(history.current,partial);
    assert.equal(historyRun(history,final.id),history.current);
    if (change==='seek') history.seek(0);
    if (change==='stop') history.stopReplay();
    if (change==='search') history.start('replacement',start);
    const expected = history.current;
    t.mock.timers.tick(700);
    await playback;
    assert.deepEqual(rendered,['running']);
    assert.equal(history.current,expected);
    assert.equal(history.replaying,change==='seek');
    assert.equal(history.replayIndex,change==='seek'?0:null);
    assert.equal(history.completed,final);
  }
});

test('playback displays progress and leaves the completed result selected', async t => {
  t.mock.timers.enable({apis:['setTimeout']});
  const history = new SearchHistory();
  const first = history.start(start.id,start);
  history.accept(first,true);
  const final = {...first,phase:'complete',received:2};
  history.accept(final,false);
  const renders = [];
  const done = history.play(()=>renders.push([history.current.phase,history.replayIndex]));
  t.mock.timers.tick(700);
  await Promise.resolve();
  t.mock.timers.tick(700);
  await done;
  assert.equal(history.completed,final);
  assert.equal(history.current,final);
  assert.deepEqual(renders,[['running',0],['complete',1],['complete',null]]);
  assert.equal(history.recorded.length,2);
});
