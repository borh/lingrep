import test from 'node:test';
import assert from 'node:assert/strict';
import { begin, receive, restoreSearch, applyUpdate, resultPanels, resultSelection } from './state.mjs';
import { runningSnapshot, parseUpdate } from './model.js';
const attempt = id => runningSnapshot(id,{source:'pattern',dataset:'author',where:''});
const fields = id => { const { rows: _, ...patch } = attempt(id); return patch; };

const completed = { ...attempt('first'), phase:'complete', source:'first pattern', received:43 };
const initial = { current:completed, completed, previous:null };

test('late results from a superseded search leave the current and displayed searches unchanged', () => {
  const current = begin(initial,attempt('second'));
  assert.equal(receive(current,{id:'first',phase:'complete',received:99}),current);
  assert.equal(resultSelection(current,'keep').target,completed);
});

test('failed and stopped replacements preserve the last completed result and its download identity', () => {
  for (const phase of ['failed','cancelled']) {
    const failed=receive(begin(initial,attempt('second')),{id:'second',phase,received:8});
    assert.equal(failed.completed,completed);
    assert.equal(resultSelection(failed,'keep').target.id,'first');
    assert.equal(begin(failed,attempt('third')).previous,completed);
  }
});

test('only completion replaces the result shown under the keep-completed behavior', () => {
  const running=receive(begin(initial,attempt('second')),{id:'second',phase:'running',received:8});
  assert.equal(resultSelection(running,'keep').target,completed);
  assert.equal(resultSelection(running,'live').target,running.current);
  const final={id:'second',phase:'complete',received:13};
  const state=receive(running,final);
  assert.equal(resultSelection(state,'keep').target,final);
  assert.equal(state.completed,final);
  assert.equal(receive(state,{id:'second',phase:'running',received:8}),state);
});


test('keeping results bridges the first page load and preserves an open match until dismissal', () => {
  const running = begin(initial, attempt('second'));
  const current = {...running.current, phase:'complete'};
  const finished = receive(running, current);
  const context = {replay:false, sections:new Map(), inspectionAttached:true, pagePending:true};
  const panels = (state, {inspected, ...changes} = {}) => {
    const selection = resultSelection(state,'keep',null,inspected);
    const {displayed, pinned, preparing} = resultPanels(selection, {...context, ...changes});
    return [[...displayed.keys()], pinned?.id, preparing];
  };
  assert.deepEqual(panels(running), [['first'], undefined, false]);
  assert.deepEqual(panels(finished), [['first'], undefined, true]);
  assert.deepEqual(panels(finished, {inspected:completed}), [['first'], 'first', true]);
  assert.deepEqual(panels(finished, {inspected:completed, pagePending:false}), [['first'], 'first', false]);
  assert.deepEqual(panels(finished, {pagePending:false}), [['second'], undefined, false]);
});

test('a following link advances on completion while the old panel bridges the first page', () => {
  const context = {replay:false, sections:new Map(), inspectionAttached:true, pagePending:true};
  let state = initial;
  const check = (panel, target) => {
    const selection = resultSelection(state,'keep');
    assert.deepEqual([...resultPanels(selection,context).displayed.keys()], [panel]);
    assert.equal(selection.target.id,target);
    assert.equal(selection.follow,true);
  };
  for (const phase of ['cancelled','failed','complete']) {
    const run = attempt(phase);
    state = begin(state,run);
    check('first','first');
    state = receive(state,{...run,phase});
    check('first',phase==='complete' ? phase : 'first');
  }
  context.pagePending = false;
  check('complete','complete');
});

test('an inspection pins the link until dismissed but only keeps a panel while attached', () => {
  const state = receive(begin(initial,attempt('second')), {...attempt('second'),phase:'complete'});
  const context = {replay:false, sections:new Map(), pagePending:false, inspectionAttached:false};
  const inspection = resultSelection(state,'keep',null,completed);
  assert.equal(inspection.target,completed);
  assert.equal(inspection.follow,false);
  assert.deepEqual([...resultPanels(inspection,context).displayed.keys()], ['second']);
  const linked = resultSelection(state,'keep',state.current,completed);
  assert.equal(linked.target,state.current);
  assert.equal(linked.follow,false);
  assert.equal(resultSelection(state,'keep').follow,true);
});

test('comparison orders saved evidence before live results and preserves section order', () => {
  const state = begin(initial, attempt('second'));
  const evidence = {...completed, id:'saved'};
  const context = {replay:false, sections:new Map(), inspectionAttached:false, pagePending:false};
  const panels = (changes, search = state) => {
    const {displayed, compared} = resultPanels(resultSelection(search,'compare',evidence), {...context, ...changes});
    return [[...displayed.keys()], compared];
  };
  assert.deepEqual(panels({}), [['saved','second'], true]);
  assert.deepEqual(panels({replay:true}), [['second'], true]);
  const sections = new Map([['first',completed], ['saved',evidence]]);
  assert.deepEqual(panels({sections}), [['first','saved'], false]);
  const failed = counts => receive(state, {...state.current, phase:'failed', counts});
  assert.deepEqual(panels({}, failed({})), [['saved'], true]);
  assert.deepEqual(panels({}, failed({p:1})), [['saved','second'], true]);
});

test('incremental updates preserve omitted counts and share unchanged example records',()=>{
  const row={sequence:1,pattern:'p',span:{start:0,end:1},corpus_sentence_ordinal:3,document_ordinal:2,source_name:'work',surface:'か',tokens:[{index:0,attributes:{text:'か'}}]};
  const current=attempt('stream');
  const first=applyUpdate(current,parseUpdate(JSON.stringify({id:'stream',reset:true,patch:{...fields('stream'),version:1,counts:{p:1,q:0}},append:{p:[row]}})));
  const second=applyUpdate(first,{id:'stream',reset:false,patch:{version:2,counts:{p:2},received:2},append:{p:[{...row,sequence:2}]}});
  assert.deepEqual(second.counts,{p:2,q:0});
  assert.equal(second.rows.p[0],first.rows.p[0]);
  const progress=applyUpdate(second,{id:'stream',reset:false,patch:{notices:['n']},append:{}});
  assert.equal(progress.rows,second.rows);
  const final=applyUpdate(progress,{id:'stream',reset:false,patch:{phase:'complete',version:3},append:{}});
  assert.equal(final.phase,'complete');
  assert.equal(applyUpdate(final,{id:'stream',reset:false,patch:{phase:'failed',version:4},append:{}}),final);
  assert.equal(applyUpdate(second,{id:'stream',reset:false,patch:{version:2},append:{p:[row]}}),second);
  assert.equal(applyUpdate(second,{id:'older',reset:true,patch:{version:99},append:{}}),second);
});

test('stream updates reject changed query identity and invalid example records',()=>{
  const current=attempt('stream');
  assert.throws(()=>applyUpdate(current,{id:'stream',reset:false,patch:{source:'another query'},append:{}}),/identity/);
  assert.throws(()=>parseUpdate(JSON.stringify({id:'stream',reset:true,patch:{version:1},append:{p:[{sequence:1}]}})),/match records/);
});

test('pattern names that match object properties retain their example records',()=>{
  const row={sequence:1,pattern:'constructor',span:{start:0,end:1},corpus_sentence_ordinal:3,document_ordinal:2,source_name:'work',surface:'か',tokens:[{index:0,attributes:{text:'か'}}]};
  const current=attempt('stream');
  const initial=applyUpdate(current,{id:'stream',reset:true,patch:{version:1},append:{}});
  const state=applyUpdate(initial,{id:'stream',reset:false,patch:{version:2,definitions:['constructor'],counts:{constructor:1}},append:{constructor:[row]}});
  assert.deepEqual(state.rows.constructor,[row]);
});


test('search notices survive progress patches and remain attached to retained evidence',()=>{
  const current=attempt('warned');
  const first=applyUpdate(current,parseUpdate(JSON.stringify({id:'warned',reset:true,patch:{version:1,notices:['Attribute dep.rel is unavailable.','2 oversized sentences were omitted.']},append:{}})));
  const completed=applyUpdate(first,{id:'warned',reset:false,patch:{version:2,phase:'complete'},append:{}});
  const replacement=begin(receive(begin(initial,current),completed),attempt('replacement'));
  assert.deepEqual(resultSelection(replacement,'keep').target.notices,['Attribute dep.rel is unavailable.','2 oversized sentences were omitted.']);
  for(const notices of ['warning',[7],[null],{}])assert.throws(()=>parseUpdate(JSON.stringify({id:'warned',reset:false,patch:{notices},append:{}})),/notices/);
});

test('changed-analysis and result-limit failures are shown in the page language and other errors verbatim',async()=>{
  const {runError}=await import('./model.js');
  const t=key=>({analysisChanged:'この問いを保存したときのコーパスは変更されています。',resultLimit:'結果が多すぎて保持できません。'})[key]??key;
  const failed={...runningSnapshot('r',{source:'',dataset:'d',where:''}),phase:'failed',error:'The corpus saved with this question is unavailable.'};
  assert.equal(runError({...failed,error_code:'analysis_changed'},t),'この問いを保存したときのコーパスは変更されています。');
  assert.equal(runError({...failed,error_code:'result_limit'},t),'結果が多すぎて保持できません。');
  assert.equal(parseUpdate(JSON.stringify({id:'r',reset:false,patch:{phase:'failed',error:'x',error_code:'result_limit',version:1},append:{}})).patch.error_code,'result_limit');
  assert.equal(runError({...failed,error_code:null},t),'The corpus saved with this question is unavailable.');
  assert.equal(runError(runningSnapshot('r',{source:'',dataset:'d',where:''}),t),null);
  assert.equal(parseUpdate(JSON.stringify({id:'r',reset:false,patch:{phase:'failed',error:'x',error_code:'analysis_changed',version:1},append:{}})).patch.error_code,'analysis_changed');
  assert.throws(()=>parseUpdate(JSON.stringify({id:'r',reset:false,patch:{error_code:7,version:1},append:{}})),/error_code/);
});

test('restoring an attempt keeps the last completed run distinct from pinned evidence', () => {
  const pinned = {...completed, id:'pinned'};
  const ids = {explicit:pinned.id, completedId:completed.id, attemptId:'new'};
  const loaded = new Map([[completed.id, completed], [pinned.id, pinned]]);
  for (const phase of ['running','failed','cancelled','complete']) {
    const current = {...attempt('new'), phase};
    loaded.set(current.id,current);
    const restored = restoreSearch(loaded,ids);
    assert.equal(restored.evidence,pinned);
    assert.deepEqual(restored.state,{current, previous:completed, completed:phase==='complete'?current:completed});
    assert.deepEqual(restored.state,receive(begin(initial,attempt('new')),current));
  }
  loaded.delete('new');
  assert.equal(restoreSearch(loaded,ids).state.current,pinned);
  loaded.delete(pinned.id);
  assert.equal(restoreSearch(loaded,ids).state.current,null);
  assert.equal(restoreSearch(loaded,{...ids,explicit:null}).state.current,completed);
});
