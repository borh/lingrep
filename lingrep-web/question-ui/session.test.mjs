import test from 'node:test';
import assert from 'node:assert/strict';
import { SearchSession } from './service.js';
import { runningSnapshot } from './model.js';

const recipe = {source:'noun := [upos=NOUN].',dataset:'gsd',where:'',analysis:null};
function fixture() {
  const submissions = [], cancellations = [], streams = [], reconnects = [], snapshots = [];
  const session = new SearchSession(
    () => reconnects.push(session.activeId),
    () => 'Stream failure',
    path => {
      if (path.endsWith('/cancel')) {
        cancellations.push(path.split('/').at(-2));
        return Promise.resolve({});
      }
      return new Promise((resolve,reject) => submissions.push({resolve,reject}));
    },
    path => {
      const events = new EventTarget();
      events.close = () => { events.closed = true; };
      events.update = (id, phase, version=1) => events.dispatchEvent(new MessageEvent('update', {
        data:JSON.stringify({id, reset:false, patch:{version,phase}, append:{}}),
      }));
      streams.push(events);
      return events;
    },
  );
  const follow = (id, signal) => session.follow(runningSnapshot(id,recipe),
    snapshot => snapshots.push([snapshot.id, snapshot.phase, session.activeId]), signal);
  return {session,follow,submissions,cancellations,streams,reconnects,snapshots};
}

test('only the newest submission owns the controls, irrespective of response order', async () => {
  for (const order of [[0,1,2],[1,2,0],[2,0,1],[2,1,0],[0,2,1],[1,0,2]]) {
    const {session,submissions,cancellations} = fixture();
    const pending = order.map(() => session.submit(recipe));
    for (const i of order) {
      submissions[i].resolve({id:String(i)});
      assert.equal(await pending[i],i===2?'2':null);
      assert.equal(session.submitting,order.indexOf(i)<order.indexOf(2));
    }
    assert.deepEqual(cancellations.sort(),['0','1']);
  }
});

test('supersession closes the old stream before cancellation and ignores queued messages', async () => {
  const {session,follow,submissions,cancellations,streams,reconnects,snapshots} = fixture();
  const old = follow('old');
  streams[0].onerror();
  const next = session.submit(recipe);
  assert.equal(streams[0].closed,true);
  assert.equal(await old,null);
  submissions[0].resolve({id:'new'});
  const done = follow(await next);
  streams[0].update('old','complete');
  streams[0].onerror();
  streams[1].update('new','running',2);
  streams[1].update('new','complete',1);
  assert.equal(session.activeId,'new');
  streams[1].update('new','complete',3);
  assert.equal((await done).phase,'complete');
  assert.equal(streams[1].closed,true);
  assert.deepEqual(cancellations,['old']);
  assert.deepEqual(reconnects,['old']);
  assert.deepEqual(snapshots,[['new','running','new'],['new','complete',null]]);
});

test('aborting a restore cancels the run even if its identifier arrives late', async () => {
  const {session,submissions,cancellations,follow,streams} = fixture();
  const late = new AbortController();
  const pending = session.submit(recipe,late.signal);
  late.abort();
  submissions[0].resolve({id:'late'});
  assert.equal(await pending,null);
  const active = new AbortController();
  const done = follow('active',active.signal);
  active.abort();
  assert.equal(await done,null);
  assert.equal(streams[0].closed,true);
  assert.equal(session.activeId,null);
  assert.deepEqual(cancellations,['late','active']);
});

test('bad updates close and cancel only the affected run', async () => {
  const {session,follow,cancellations,streams,snapshots} = fixture();
  const done = follow('broken');
  const patch = {phase:'running',version:2,counts:{noun:3},received:3};
  streams[0].dispatchEvent(new MessageEvent('update',{
    data:JSON.stringify({id:'broken',reset:false,patch,append:{}}),
  }));
  streams[0].dispatchEvent(new MessageEvent('update',{data:'bad json'}));
  const result = await done;
  assert.deepEqual(result, {...runningSnapshot('broken',recipe), ...patch, phase:'failed', error:'Stream failure'});
  streams[0].update('broken','complete',3);
  assert.deepEqual(snapshots,[['broken','running','broken'],['broken','failed',null]]);
  assert.equal(streams[0].closed,true);
  assert.equal(session.activeId,null);
  assert.deepEqual(cancellations,['broken']);
});

test('stopping restore releases the UI before a slow submission returns', async () => {
  const {session,submissions,cancellations} = fixture();
  const stop = new AbortController();
  const pending = session.submit(recipe,stop.signal);
  stop.abort();
  const tick = () => new Promise(resolve => setImmediate(resolve,'waiting'));
  assert.equal(await Promise.race([pending,tick()]),null);
  assert.equal(session.submitting,false);
  const next = session.submit(recipe);
  submissions[0].resolve({id:'late'});
  await tick();
  assert.deepEqual(cancellations,['late']);
  assert.equal(session.submitting,true);
  submissions[1].resolve({id:'next'});
  assert.equal(await next,'next');
});

test('manual stop retains the stream until its terminal update', async () => {
  const {session,follow,cancellations,streams,snapshots} = fixture();
  const done = follow('active');
  await session.cancel();
  assert.deepEqual(cancellations,['active']);
  assert.equal(session.activeId,'active');
  streams[0].update('active','cancelled');
  assert.equal((await done).phase,'cancelled');
  assert.deepEqual(snapshots,[['active','cancelled',null]]);
});

test('failure to open the stream publishes the same terminal result as a malformed update', async () => {
  const cancelled = [];
  const session = new SearchSession(
    () => assert.fail('no stream to reconnect'), () => 'Stream failure',
    async path => cancelled.push(path), () => {throw new Error('cannot open');},
  );
  const initial = runningSnapshot('unopened',recipe);
  const snapshots = [];
  const result = await session.follow(initial, snapshot => snapshots.push(snapshot));
  assert.deepEqual(result,{...initial,phase:'failed',error:'Stream failure'});
  assert.deepEqual(snapshots,[result]);
  assert.equal(session.activeId,null);
  assert.deepEqual(cancelled,['api/questions/runs/unopened/cancel']);
});

test('stopping a replacement cancels the run even when its id arrives late', async () => {
  const {session,follow,submissions,cancellations} = fixture();
  const old = follow('old');
  const next = session.submit(recipe);
  await old;
  await session.cancel();
  submissions[0].resolve({id:'late'});
  assert.equal(await next,null);
  assert.deepEqual(cancellations,['old','late']);
});
