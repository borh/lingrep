import test from 'node:test';
import assert from 'node:assert/strict';
import {orderSections,parseSections,SavedSections} from './sections.js';
import {ServiceError} from './service.js';
import {searchRequest, recipeFromAddress} from './query.js';
import {defaultView} from './location.js';

test('linked searches retain ordered parent references and the originating example',()=>{
  const origin={parent:'first',label:'作品 · かもしれない',view:{kind:'example',pattern:'first',document:56,sequence:13,returnTo:defaultView()}};
  const links=[{id:'first',origin:null},{id:'second',origin},{id:'third',origin:{...origin,parent:'second'}}];
  assert.deepEqual(parseSections(JSON.stringify(links)),links);
  assert.deepEqual(parseSections(null),[]);
});

test('linked search documents reject duplicate identities, missing parents, cycles, and invalid example locations',()=>{
  for(const links of [
    [{id:'same',origin:null},{id:'same',origin:null}],
    [{id:'child',origin:{parent:'missing',label:'',view:defaultView()}}],
    [{id:'self',origin:{parent:'self',label:'',view:defaultView()}}],
    [{id:'root',origin:null},{id:'child',origin:{parent:'root',label:'',view:{kind:'example'}}}],
  ])assert.throws(()=>parseSections(JSON.stringify(links)));
  assert.throws(()=>parseSections('{'),/The linked runs could not be read/);
});

test('a linked search requires a reading location with a valid document ID',()=>{
  const links=[{id:'first',origin:null},{id:'second',origin:{parent:'first',label:'source'}}];
  assert.throws(()=>parseSections(JSON.stringify(links)),/parent reference/);
  links[1].origin.view={...defaultView(),document:123};
  assert.throws(()=>parseSections(JSON.stringify(links).replace('123','1e400')),/reading location/);
});

function openSections(links) {
  const saved=new SavedSections({current:null,completed:null,previous:null},run=>run.recipe);
  saved.open(JSON.stringify(links));
  return saved;
}

test('saved linked recipes survive expiry and sequential replay remaps parent identities',async()=>{
  const recipe={source:'p := [lemma near 猫 >= 0.8].',dataset:'custom',where:'year > 1900',analysis:'expected',vectors_blake3:'a'.repeat(64)};
  const links=parseSections(JSON.stringify([{id:'old-root',origin:null,recipe},{id:'old-child',origin:{parent:'old-root',label:'猫',view:defaultView()},recipe:{...recipe,source:'q := 犬. r := 猫.',where:'',pattern:'q',document:0}}]));
  let active=0;const seen=[],progress=[];
  const saved=openSections(links);
  await saved.load(async id=>{throw new ServiceError(410,id);});
  await saved.restore(async link=>{
    assert.equal(++active,1);
    seen.push(link);
    await Promise.resolve();
    --active;
    return {id:'new-'+link.id,phase:'complete',recipe:link.recipe};
  },text=>progress.push(JSON.parse(text)));
  const result=JSON.parse(saved.serialize());
  assert.deepEqual(seen[0].recipe,recipe);
  assert.deepEqual(seen[1].recipe,{...recipe,source:'q := 犬. r := 猫.',where:'',pattern:'q',document:0});
  assert.deepEqual(searchRequest(seen[1].recipe), {
    source:'q := 犬. r := 猫.',dataset:'custom',where:'',pattern:'q',document:0,
    expected_analysis_identity:'expected',expected_vectors_blake3:'a'.repeat(64),
  });
  assert.equal(seen[1].origin.parent,'new-old-root');
  assert.equal(result[1].origin.parent,'new-old-root');
  assert.deepEqual(progress[0][1].recipe,links[1].recipe);
  assert.equal(links[1].origin.parent,'old-root');
});

test('a recovered query retains the addressed selection only for the run it belongs to', async () => {
  const params = new URLSearchParams({pattern:'p', document:'0', overlaps:'keep', vectors_blake3:'c'.repeat(64)});
  assert.equal(recipeFromAddress(params, 'default', 'run'), undefined);
  params.set('source','p := [].');
  params.set('attempt','current');
  params.set('evidence','previous');
  const base = {source:'p := [].', dataset:'default', where:'', analysis:null,
    overlaps:'keep', vectors_blake3:'c'.repeat(64)};
  assert.deepEqual(recipeFromAddress(params, 'default', 'current'), {...base, pattern:'p', document:0});
  assert.deepEqual(recipeFromAddress(params, 'default', 'previous'), base);
  params.delete('attempt');
  params.set('corpus','books');
  params.set('analysis','expected');
  params.set('document','-1');
  assert.deepEqual(recipeFromAddress(params, 'default', 'previous'), {
    ...base, dataset:'books', analysis:'expected', pattern:'p',
  });
  params.delete('evidence');
  const restored = {where:'@document.year = 1912', attempt:'session'};
  const session = recipeFromAddress(params, 'default', 'session', restored);
  assert.equal(session.where, restored.where);
  assert.equal(session.pattern, 'p');
  assert.equal(recipeFromAddress(params, 'default', 'older', restored).pattern, undefined);
});

test('linked results follow saved order across partial loads and retries', () => {
  const links = ['root','child','sibling'].map(id=>({id}));
  const runs = links.map(({id})=>({id}));
  const recent = {id:'recent'};
  for (const order of [[0,1,2],[0,2,1],[1,0,2],[1,2,0],[2,0,1],[2,1,0]]) {
    let loaded = new Map([[recent.id,recent]]);
    for (const index of order) {
      loaded.set(runs[index].id,runs[index]);
      loaded = orderSections(links,loaded);
      const expected = [...runs.filter(run=>loaded.has(run.id)),recent];
      assert.deepEqual([...loaded.values()],expected);
    }
    assert.deepEqual([...loaded.values()],[...runs,recent]);
  }
});

test('retry loads unreachable results before rerunning only expired recipes', async () => {
  const recipe = {source:'p := [].',dataset:'books',where:'',analysis:null};
  const expired = {id:'expired',origin:null,recipe};
  const legacy = {id:'legacy',origin:null};
  const offline = {id:'offline',origin:null,recipe};
  const retained = ['running','complete','failed','cancelled'].map(phase=>({id:phase,origin:null,recipe}));
  const links = [expired,legacy,offline,...retained];
  const saved=openSections(links);
  saved.attach(new Map(retained.map(({id})=>[id,{id,phase:id,recipe}])));
  await saved.load(async id=>{throw new ServiceError(id==='offline'?503:410,id);});
  const plan = () => saved.recovery();
  await saved.restore(async()=>assert.fail('must retry loading first'),()=>{});
  const retry = plan();
  assert.equal(retry.action,'load');
  assert.deepEqual(retry.load,[offline]);
  assert.deepEqual(retry.missing,[expired,legacy,offline]);
  await saved.load(async id=>{assert.equal(id,'offline');return {id,phase:'complete',recipe};});
  const run = plan();
  assert.equal(run.action,'run');
  assert.deepEqual(run.load,[]);
  const calls = [];
  await saved.restore(async link=>{calls.push(link.id);return {id:'replacement',phase:'complete',recipe:link.recipe};},()=>{});
  assert.deepEqual(calls,['expired']);
  await saved.restore(async()=>assert.fail('must not scan legacy searches'),()=>{});
  assert.equal(plan().action,'none');
  assert.deepEqual(plan().missing,[legacy]);
});

test('recovery saves each completed replacement before the next search and resumes after interruption',async()=>{
  const recipe={source:'p := [].',dataset:'news',where:'',analysis:null};
  const saved=openSections([
    {id:'root',origin:null,recipe},
    {id:'child',origin:{parent:'root',label:'first',view:defaultView()},recipe},
  ]);
  await saved.load(async id=>{throw new ServiceError(410,id);});
  assert.equal(saved.recovery().action,'run');
  const checkpoints=[], calls=[];
  const record=text=>checkpoints.push(JSON.parse(text));
  const completed=id=>({id,phase:'complete',recipe:{...recipe,analysis:'resolved'}});
  await assert.rejects(saved.restore(async link=>{
    calls.push(link.id);
    if(link.id==='child'){
      assert.equal(link.origin.parent,'new-root');
      throw new Error('stopped');
    }
    return completed('new-root');
  },record),/stopped/);
  assert.equal(checkpoints.length,1);
  assert.equal(checkpoints[0][0].recipe.analysis,'resolved');
  assert.equal(checkpoints[0][1].origin.parent,'new-root');
  assert.deepEqual([...saved.runs.keys()],['new-root']);
  await saved.restore(async link=>{calls.push(link.id);return completed('new-child');},record);
  assert.deepEqual(calls,['root','child','child']);
  assert.deepEqual([...saved.runs.keys()],['new-root','new-child']);
  assert.equal(checkpoints.length,2);
  assert.equal(checkpoints[1][1].origin.parent,'new-root');
  assert.deepEqual(checkpoints[0][1].recipe,recipe);
  assert.equal(saved.recovery().action,'none');
});
