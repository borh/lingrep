import test from 'node:test';
import assert from 'node:assert/strict';
import {orderSections,parseSections,sectionRecovery,restoreSections} from './sections.js';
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

test('saved linked recipes survive expiry and sequential replay remaps parent identities',async()=>{
  const recipe={source:'p := [lemma near 猫 >= 0.8].',dataset:'custom',where:'year > 1900',analysis:'expected',vectors_blake3:'a'.repeat(64)};
  const links=parseSections(JSON.stringify([{id:'old-root',origin:null,recipe},{id:'old-child',origin:{parent:'old-root',label:'猫',view:defaultView()},recipe:{...recipe,source:'q := 犬. r := 猫.',where:'',pattern:'q',document:0}}]));
  let active=0;const seen=[],progress=[];
  const result=await restoreSections(links,new Set(),async link=>{assert.equal(++active,1);seen.push(link);await Promise.resolve();--active;return 'new-'+link.id;},manifest=>progress.push(manifest));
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

test('interrupted restore retains recipes and completed replacements for an explicit retry',async()=>{
  const recipe={source:'p := 猫.',dataset:'custom',where:'',analysis:null};
  const links=[{id:'root',origin:null,recipe},{id:'child',origin:{parent:'root',label:'猫',view:defaultView()},recipe}];
  let retained=links;
  await assert.rejects(restoreSections(links,new Set(),async link=>{if(link.id==='child')throw new Error('interrupted');return 'new-root';},next=>{retained=next;}),/interrupted/);
  assert.equal(retained[0].id,'new-root');assert.equal(retained[1].origin.parent,'new-root');assert.deepEqual(retained.map(s=>s.recipe),[recipe,recipe]);
  const calls=[];
  const result=await restoreSections(retained,new Set(['new-root']),async link=>{calls.push(link.id);return 'new-child';},()=>{});
  assert.deepEqual(calls,['child']);assert.equal(result[1].origin.parent,'new-root');
  const legacy=[{id:'legacy',origin:null}];
  assert.deepEqual(await restoreSections(legacy,new Set(),async()=>{throw Error('must not scan');},()=>{}),legacy);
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
  const loaded = new Map(retained.map(({id})=>[id,{id,phase:id}]));
  const failures = new Map([['expired',{expired:true}],['legacy',{expired:true}],['offline',{expired:false}]]);
  const plan = () => sectionRecovery(links,id=>loaded.get(id),failures);
  const retry = plan();
  assert.equal(retry.action,'load');
  assert.deepEqual(retry.load,[offline]);
  assert.deepEqual(retry.missing,[expired,legacy,offline]);
  loaded.set('offline',{id:'offline',phase:'complete'});
  const run = plan();
  assert.equal(run.action,'run');
  assert.deepEqual(run.load,[]);
  const calls = [];
  await restoreSections(links,run.available,async link=>{calls.push(link.id);return 'replacement';},()=>{});
  assert.deepEqual(calls,['expired']);
  loaded.set('expired',{id:'expired',phase:'complete'});
  assert.equal(plan().action,'none');
  assert.deepEqual(plan().missing,[legacy]);
});
