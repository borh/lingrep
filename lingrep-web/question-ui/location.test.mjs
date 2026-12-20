import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { ResultNavigation, resolvePosition, restoredView, positionFields, defaultView, viewLinks, locationURL, parseView, questionFile, savedQuestion } from './location.js';
import { questionSettings, scopeClause, metadataValueLabel } from './document.js';

test('reader locations preserve their document, occurrence and return page through a URL',()=>{
  const context={...defaultView(),pattern:'かもしれない',document:9,after:21,filter:'こと'};
  const reader={kind:'reader',pattern:context.pattern,document:9,sequence:25,returnTo:context};
  const url=new URL(locationURL('http://localhost:9992/',{question:'どの作品で使うか',context:12},'a'.repeat(32),reader));
  const params=new URLSearchParams(url.hash.slice(1));
  assert.deepEqual(parseView(params.get('view')),reader);
  assert.equal(params.get('evidence'),'a'.repeat(32));
  assert.equal(params.get('question'),'どの作品で使うか');
  assert.equal(params.has('source'),false);
  assert.throws(()=>parseView(JSON.stringify({...reader,sequence:-3})),/invalid/);
});

test('result links retain the unit of each position through the reader and example', () => {
  for (const value of [0, 1, 5, 79, Number.MAX_SAFE_INTEGER]) {
    for (const position of [
      {kind:'sequence', after:value}, {kind:'works', after:value},
      {kind:'sorted', order:'right', offset:value}, {kind:'overview', offset:value},
    ]) {
      const page = {...defaultView(), ...positionFields(position)};
      const match = {pattern:'p', document:1, sequence:11};
      const example = {...match, kind:'example', returnTo:page};
      const reader = {...match, kind:'reader', returnTo:example};
      for (const view of [page, example, reader]) {
        const saved = parseView(JSON.stringify(view));
        assert.deepEqual(resolvePosition(saved, 'works').position, position);
      }
    }
  }
});

test('existing links resolve scope and sort before layout and use the preferred layout only at the start', () => {
  const page = defaultView();
  const resolve = fields => resolvePosition({...page, ...fields}, 'works').position;
  assert.deepEqual(resolve({}), {kind:'works', after:-1});
  assert.deepEqual(resolve({after:5}), {kind:'sequence', after:5});
  assert.deepEqual(resolve({layout:'works', workOverview:true}), {kind:'overview', offset:0});
  assert.deepEqual(resolve({layout:'works', scopeDocument:0}), {kind:'sequence', after:-1});
  assert.deepEqual(resolve({layout:'works', sort:'left', workOverview:true}), {kind:'sorted', order:'left', offset:0});
});

test('question conditions retain raw codes and numeric bounds and reject invalid imported ranges',()=>{
  const metadata={ndc:{list:true,exclude:false,values:['913'],labels:{913:'913 日本文学・小説・物語'}},source_edition_year:{numeric:true,min:'1940',max:'1960'}};
  const settings=questionSettings(new URLSearchParams({metadata:JSON.stringify(metadata),context:'4',lines:'3'}));
  assert.equal(scopeClause(settings.metadata,settings.raw),'@document.ndc contains "913" & @document.source_edition_year >= 1940 & @document.source_edition_year <= 1960');
  assert.equal(JSON.stringify(settings.metadata),JSON.stringify(metadata));
  assert.equal(scopeClause({},'@document.title = "作品"'),'@document.title = "作品"');
  assert.throws(()=>questionSettings(new URLSearchParams({metadata:JSON.stringify({year:{numeric:true,min:'1960',max:'1940'}})})),/range/);
  assert.throws(()=>savedQuestion({format:'lingrep.question-probe/v1',source:'p := か.'}),/question document/);
});


test('document conditions quote the whole selector and restore the original field names',()=>{
  const metadata={
    'publication year':{numeric:true,min:'1950',max:''},
    '文芸 & genre':{list:true,exclude:false,values:['essay']},
    'genre = novel & @document.genre':{list:false,exclude:false,values:['novel']},
  };
  const where='"@document.publication year" >= 1950 & "@document.文芸 & genre" contains "essay" & "@document.genre = novel & @document.genre" in {"novel"}';
  assert.equal(scopeClause(metadata),where);
  const file={format:'lingrep.question/v1',question:'',source:'p := [].',corpus:'default',analysis:'',where,metadata:JSON.stringify(metadata)};
  assert.equal(savedQuestion(file).metadata,file.metadata);
  for(const key of ['', 'a"b', 'a\nb', 'a\rb', 'a\0b']){
    assert.throws(()=>questionSettings(new URLSearchParams({metadata:JSON.stringify({[key]:metadata['publication year']})})),/document conditions/);
  }
});

test('imported metadata cannot turn a selected value into a second condition',()=>{
  const genre={list:true,exclude:false,values:['novel"} | @document.genre in {"essay']};
  assert.throws(()=>questionSettings(new URLSearchParams({metadata:JSON.stringify({genre})})),/metadata values/);
});

test('compiler byte spans select the same text after Japanese and astral characters', async () => {
  const {sourceSelection}=await import('./model.js');
  const source='猫😀\nbroken := [upos=VERB.';
  const start=new TextEncoder().encode('猫😀\nbroken := ').length;
  assert.deepEqual(sourceSelection(source,{start,end:start+1}),[source.indexOf('['),source.indexOf('[')+1]);
  assert.deepEqual(sourceSelection(source,{start,end:start}),[source.indexOf('['),source.indexOf('[')]);
  assert.equal(sourceSelection(source,{start:1,end:2}),null);
  assert.equal(sourceSelection(source,{start:0,end:999}),null);
});


test('work-scoped locations retain the unscoped return position and reject invalid work identities',()=>{
  const location={...defaultView(),pattern:'p',scopeDocument:17,returnAfter:41,document:17};
  assert.deepEqual(parseView(JSON.stringify(location)),location);
  assert.throws(()=>parseView(JSON.stringify({...location,scopeDocument:-1})),/invalid/);
  assert.throws(()=>parseView(JSON.stringify({...location,returnAfter:-2})),/invalid/);
});

test('a frequency handoff names one occurrence and returns only to the frequency view',async()=>{
  const {parseOccurrence,frequencyReturn}=await import('./location.js');
  const target={pattern:'npv',sentence:4,document:2,roles:[{name:'n',start:0,end:1},{name:'p',start:1,end:2},{name:'v',start:3,end:4}],analysis:'a'.repeat(64),fingerprint:'f'.repeat(64)};
  assert.deepEqual(parseOccurrence(JSON.stringify({...target,extra:1})),target);
  assert.equal(parseOccurrence(null),null);
  for(const bad of ['{',JSON.stringify({...target,sentence:-1}),JSON.stringify({...target,document:undefined}),JSON.stringify({...target,roles:[{name:'n',start:2,end:1}]}),JSON.stringify({...target,analysis:undefined})])
    assert.throws(()=>parseOccurrence(bad),/frequency occurrence/);
  assert.equal(frequencyReturn('frequencies#corpus=c&entry=x'),'frequencies#corpus=c&entry=x');
  for(const bad of ['https://example.org/frequencies#x','//evil/frequencies','javascript:alert(1)','frequenciesx',null])assert.equal(frequencyReturn(bad),null);
});
test("a frequency entry's lines name each occurrence and the position of the opened one",async()=>{
  const {parseEntryLines}=await import('./location.js');
  const lines=[{sentence:3,document:1,roles:[{name:'n',start:0,end:1}]},{sentence:41,document:5,roles:[]}];
  const entry={words:['坂','を','上る'],total:12,at:1,lines};
  assert.deepEqual(parseEntryLines(JSON.stringify({...entry,extra:1})),entry);
  assert.equal(parseEntryLines(null),null);
  const located={...entry,works:2,names:{5:'Natsume_S_Meian'},lines:[{...lines[0],start:0,end:2},lines[1]]};
  assert.deepEqual(parseEntryLines(JSON.stringify(located)),located);
  for(const bad of [{...located,works:-1},{...located,names:{5:3}},{...located,lines:[{...lines[0],start:2,end:1},lines[1]]}])
    assert.throws(()=>parseEntryLines(JSON.stringify(bad)),/frequency entry/);
  for(const bad of ['[',JSON.stringify({...entry,at:2}),JSON.stringify({...entry,at:-1}),JSON.stringify({...entry,words:[1]}),JSON.stringify({...entry,total:1}),JSON.stringify({...entry,lines:[{sentence:-1,document:1,roles:[]}]})])
    assert.throws(()=>parseEntryLines(bad),/frequency entry/);
});
test('example counts above thirty survive saved settings while context remains bounded',()=>{
  const settings=questionSettings(new URLSearchParams({lines:'1000',context:'999'}));
  assert.equal(settings.lines,1000);
  assert.equal(settings.context,24);
});


test('number drags preserve small steps and cover large ranges with a short gesture',async()=>{
  const {numberDragDelta}=await import('./document.js');
  assert.equal(numberDragDelta(16),2);
  assert.ok(numberDragDelta(360)>=100000);
  assert.equal(numberDragDelta(360,1,true),45);
  for(let distance=8;distance<=400;distance+=8){
    assert.equal(numberDragDelta(-distance),-numberDragDelta(distance));
    assert.ok(numberDragDelta(distance)>=numberDragDelta(distance-8));
  }
  assert.equal(numberDragDelta(1000000),Number.MAX_SAFE_INTEGER);
});


test('standalone question fragments preserve reader locations and literal query text',()=>{
  const view={kind:'example',pattern:'かもしれない',document:5,sequence:12,returnTo:defaultView()};
  for(const evidence of [null,'a'.repeat(32)]){
    const values={source:'p := [text="a+b & \'()!"].',context:24,lines:8000};
    const link=viewLinks(values,evidence);
    const hash=link(view);
    const other={...view,sequence:13,pattern:'別の例 & +'};
    assert.equal(link(other),new URL(locationURL('http://localhost/',values,evidence,other)).hash);
    assert.equal(link(view),hash);
    assert.equal(hash,new URL(locationURL('http://localhost:9992/?old=1#old',values,evidence,view)).hash);
    const params=new URLSearchParams(hash.slice(1));
    assert.equal(params.get('source'),values.source);
    assert.equal(params.get('lines'),'8000');
    assert.equal(params.get('evidence'),evidence);
    assert.deepEqual(parseView(params.get('view')),view);
  }
});

test('translated metadata names retain raw codes and leave predicates unchanged', () => {
  const config={labels:{'@document.subject':{values:{lit:{labels:{en:'Literature',ja:'文学'}},other:{labels:{en:'Literature'}}}}}};
  assert.equal(metadataValueLabel(config,'subject','lit','en'),'lit Literature');
  assert.equal(metadataValueLabel(config,'subject','lit','ja'),'lit 文学');
  assert.equal(metadataValueLabel(config,'subject','other','ja','other Literature'),'other');
  assert.equal(metadataValueLabel(config,'subject',1,'en'),'1');
  assert.equal(metadataValueLabel(config,'subject','unknown','en'),'unknown');
  assert.equal(scopeClause({subject:{list:false,exclude:false,values:['lit'],labels:{lit:'lit 文学'}}}),'@document.subject in {"lit"}');
});

test('a corpus chosen in the address drops the seed analysis that described another corpus',async()=>{
  const {seedParams}=await import('./location.js');
  const seed={source:'p := 猫.',corpus:'natsume',analysis:'natsume-analysis',run:'0'};
  const chosen=seedParams(seed,'#fresh=1&corpus=sample');
  assert.equal(chosen.get('corpus'),'sample');assert.equal(chosen.get('analysis'),null);
  assert.equal(seedParams(seed,'#corpus=sample&analysis=sample-analysis').get('analysis'),'sample-analysis');
  assert.equal(seedParams(seed,'#corpus=natsume').get('analysis'),'natsume-analysis');
});

test('the seeded definition belongs to the seeded source, so a saved search drops it',async()=>{
  const {seedParams}=await import('./location.js');
  const seed={source:'key: [upos]\npos := [].\nnpv := [upos=NOUN] [upos=ADP].',run:'0',pattern:'npv'};
  assert.equal(seedParams(seed,'').get('pattern'),'npv');
  assert.equal(seedParams(seed,'#evidence=r1').get('pattern'),null);
  assert.equal(seedParams(seed,'#pattern=pos').get('pattern'),'pos');
});

test('a vector pin follows its saved query through file and address restoration',async()=>{
  const {seedParams}=await import('./location.js');
  const doc={format:'lingrep.question/v1',question:'',source:'p := [text near 猫 >= 0.9].',corpus:'sample',analysis:'',where:'',vectors_blake3:'a'.repeat(64)};
  assert.deepEqual(savedQuestion(doc),doc);
  assert.equal(seedParams(doc,'#corpus=other').get('vectors_blake3'),doc.vectors_blake3);
  assert.equal(seedParams(doc,'#source=edited').get('vectors_blake3'),null);
  assert.equal(seedParams(doc,'#evidence=r1').get('vectors_blake3'),null);
  assert.throws(()=>savedQuestion({...doc,vectors_blake3:12}),/digest/);
  assert.throws(()=>seedParams(null,'#vectors_blake3=incomplete'),/digest/);
});

test('a stored run supplies the expected analysis only for its own corpus',async()=>{
  const {expectedAnalysis}=await import('./location.js');
  const run={dataset:'natsume',contract_run:{analysis_identity:'natsume-analysis'}};
  assert.equal(expectedAnalysis(new URLSearchParams('corpus=natsume'),run),'natsume-analysis');
  assert.equal(expectedAnalysis(new URLSearchParams('corpus=sample'),run),null);
  assert.equal(expectedAnalysis(new URLSearchParams('corpus=sample&analysis=saved'),run),'saved');
  assert.equal(expectedAnalysis(new URLSearchParams('corpus=natsume'),null),null);
});

test("an entry line reads as a concordance line: its span, its context and the role words outside the span",async()=>{
  const {entryContext}=await import('./location.js');
  const texts=['肥っ','て','坂','を','上る','とき','。'].map((text,index)=>({index,attributes:{text}}));
  const line={sentence:1,document:0,start:2,end:4,roles:[{name:'n',start:2,end:3},{name:'p',start:3,end:4},{name:'v',start:4,end:5}]};
  const read=entryContext(texts,line,1);
  assert.deepEqual(read.left.map(token=>[token.index,token.attributes.text]),[[1,'て']]);
  assert.equal(read.hit,'坂を');
  assert.deepEqual(read.right.map(token=>[token.index,token.attributes.text]),[[4,'上る']]);
  assert.deepEqual([...read.bound],[[4,['v']]]);
  assert.equal(entryContext(texts,{...line,start:undefined,end:undefined},0).hit,'坂を上る');  assert.equal(read.text,'て坂を上る');
  const spaced=['I','saw','NHK','news','today'].map((text,index)=>({index,attributes:{text},...(index?{space_before:true}:{})}));
  const english=entryContext(spaced,{sentence:1,document:0,start:2,end:4,roles:[]},1);
  assert.deepEqual([english.hit,english.text],['NHK news','saw NHK news today']);
});

test('an address names the served catalog by its fingerprint and carries any other source in full',async()=>{
  const {catalogParams,resolveCatalog,locationURL,defaultView}=await import('./location.js');
  const source='key: [lemma]\nかもしれない := [lemma=かも] [lemma=知れる] [lemma=ない].\n'.repeat(40);
  const served={source,fingerprint:'f'.repeat(64)};
  const address=(params)=>new URLSearchParams(new URL(locationURL('http://localhost/',params,null,defaultView())).hash.slice(1));
  const unchanged=address(catalogParams({source,corpus:'natsume',pattern:'かもしれない'},served));
  assert.equal(unchanged.get('source'),null);
  assert.equal(unchanged.get('catalog'),served.fingerprint);
  assert.ok(unchanged.toString().length<address({source}).toString().length/10);
  assert.deepEqual(resolveCatalog(unchanged,served),{changed:null});
  assert.equal(unchanged.get('source'),source);assert.equal(unchanged.get('catalog'),null);
  assert.equal(unchanged.get('pattern'),'かもしれない');
  const edited=address(catalogParams({source:source+'extra := [].\n',corpus:'natsume'},served));
  assert.equal(edited.get('source'),source+'extra := [].\n');assert.equal(edited.get('catalog'),null);
  assert.deepEqual(resolveCatalog(edited,served),{changed:null});
  assert.equal(edited.get('source'),source+'extra := [].\n');
  assert.equal(address(catalogParams({source},{source})).get('source'),source);
});

test('an address written before catalog fingerprints keeps its source',async()=>{
  const {resolveCatalog}=await import('./location.js');
  const params=new URLSearchParams({source:'old := [upos=NOUN].',run:'1'});
  assert.deepEqual(resolveCatalog(params,{source:'served := [].',fingerprint:'f'.repeat(64)}),{changed:null});
  assert.equal(params.get('source'),'old := [upos=NOUN].');assert.equal(params.get('run'),'1');
});

test('a fingerprint of another catalog reports the change and holds the served source for confirmation',async()=>{
  const {resolveCatalog}=await import('./location.js');
  const served={source:'served := [].',fingerprint:'f'.repeat(64)};
  for(const [linked,catalog] of [['a'.repeat(64),served],['a'.repeat(64),{source:served.source}],['',served]]){
    const params=new URLSearchParams({catalog:linked,run:'1',pattern:'かもしれない'});
    assert.deepEqual(resolveCatalog(params,catalog),{changed:linked});
    assert.equal(params.get('source'),served.source);assert.equal(params.get('catalog'),null);
    assert.equal(params.get('run'),'1');assert.equal(params.get('pattern'),'かもしれない');
  }
});

test('a fingerprint in the address replaces the seeded source',async()=>{
  const {seedParams}=await import('./location.js');
  const params=seedParams({source:'seed := [].',run:'0',pattern:'seed'},'#catalog='+'a'.repeat(64));
  assert.equal(params.get('source'),null);assert.equal(params.get('catalog'),'a'.repeat(64));
});

const fixture=name=>JSON.parse(readFileSync(new URL(name,import.meta.url),'utf8'));

test('a question is saved as lingrep.question/v2 and opens the same from either version',()=>{
  const v1=fixture('./question-v1.json'),v2=fixture('./question-v2.json');
  assert.deepEqual(questionFile(v1),v2);
  assert.deepEqual(savedQuestion(v2),savedQuestion(v1));
  const bare={format:'lingrep.question/v1',question:'',source:'p := 猫.',corpus:'sample',analysis:'',where:' '};
  assert.deepEqual(questionFile(bare),{format:'lingrep.question/v2',catalog:{source:bare.source},corpus:{name:'sample'},presentation:{question:''}});
  assert.deepEqual(savedQuestion({format:'lingrep.question/v2',catalog:{source:bare.source},corpus:{name:'sample'}}),{...bare,where:''});
});

test('a question that names no corpus opens with an empty corpus for the page to fill',()=>{
  const portable=savedQuestion({format:'lingrep.question/v2',catalog:{source:'a := [upos=NOUN].'}});
  assert.equal(portable.corpus,'');
  assert.equal(portable.analysis,'');
  assert.throws(()=>savedQuestion({format:'lingrep.question/v2',catalog:{source:'a.'},corpus:{analysis:'05'}}),/question document/);
});
test('a lingrep.question/v2 file that this reader cannot answer in full is rejected by field name',()=>{
  const v2=fixture('./question-v2.json');
  assert.throws(()=>savedQuestion({...v2,sample:{rate:0.1}}),/`sample`/);
  assert.throws(()=>savedQuestion({...v2,catalog:{...v2.catalog,path:'a.lx'}}),/`catalog\.path`/);
  assert.throws(()=>savedQuestion({...v2,corpus:{...v2.corpus,revision:2}}),/`corpus\.revision`/);
  assert.throws(()=>savedQuestion({...v2,overlaps:'unknown'}),/overlap/);
  assert.throws(()=>savedQuestion({...v2,presentation:{...v2.presentation,pattern:'noun'}}),/`presentation\.pattern`/);
  assert.throws(()=>savedQuestion({...v2,corpus:{...v2.corpus,document:-1}}),/question document/);
  assert.throws(()=>savedQuestion({...v2,catalog:{pattern:'near'}}),/question document/);
  assert.throws(()=>savedQuestion({...v2,vectors_blake3:12}),/digest/);
});
test('opening a question rejects incompatible document selection',()=>{
  const v1=fixture('./question-v1.json'),v2=fixture('./question-v2.json');
  for (const question of [v1,v2]) {
    assert.throws(()=>savedQuestion({...question,where:'@document.year >= 1900'}),/`corpus\.document`.*`where`/);
  }
  assert.throws(()=>savedQuestion({...v1,where:'',analysis:''}),/`corpus\.document`.*`corpus\.analysis`/);
  assert.throws(()=>savedQuestion({...v2,where:'',corpus:{...v2.corpus,analysis:undefined}}),/`corpus\.document`.*`corpus\.analysis`/);
});
test('saved where clause takes precedence over conditions inferred from the form',()=>{
  const documentQuestion=fixture('./question-v2.json');
  const v2={...documentQuestion,corpus:{name:documentQuestion.corpus.name}};
  const {document:_,...v1}=fixture('./question-v1.json');
  const essays='@document.genre = "essay"';
  for(const doc of [savedQuestion({...v2,where:essays}),savedQuestion({...v1,where:essays}),savedQuestion({...v2,where:essays,presentation:{...v2.presentation,metadata:JSON.stringify({genre:{list:false,exclude:false,values:['novel']}}),raw:''}})]){
    const settings=questionSettings(new URLSearchParams(Object.entries(doc).map(([key,value])=>[key,String(value)])));
    assert.equal(scopeClause(settings.metadata,settings.raw),essays);
  }
  const raw = '  '+essays+'  ';
  assert.equal(savedQuestion({...v2,where:essays,presentation:{...v2.presentation,raw}}).raw,raw);
});
test('presentation entries that the page does not read are saved back unchanged',()=>{
  const v2=fixture('./question-v2.json');
  const saved={...v2,presentation:{...v2.presentation,pinned:true,note:{by:'me'},tags:['a'],run:'1'}};
  const opened=savedQuestion(saved);
  assert.equal(opened.run,undefined,'an unread entry does not reach the page address as a setting');
  assert.deepEqual(questionFile(opened),saved);
  const portable={format:'lingrep.question/v2',catalog:{source:'a := [upos=NOUN].'},presentation:{question:''}};
  assert.deepEqual(questionFile(savedQuestion(portable)),portable);
});


test('saved overlap overrides survive file, address and linked-run restoration',async()=>{
  const {seedParams}=await import('./location.js');
  const {parseSections}=await import('./sections.js');
  const {searchRequest}=await import('./query.js');
  const v2=fixture('./question-v2.json');
  for(const overlaps of ['keep','longest']){
    const file={...v2,overlaps};
    const opened=savedQuestion(file);
    assert.deepEqual(questionFile(opened),file);
    assert.equal(seedParams(null,viewLinks(opened,null)(defaultView())).get('overlaps'),overlaps);
    const [link]=parseSections(JSON.stringify([{id:'one',origin:null,recipe:{
      source:opened.source,dataset:opened.corpus,where:opened.where,analysis:opened.analysis,overlaps,
    }}]));
    assert.equal(searchRequest(link.recipe).overlaps,overlaps);
  }
  assert.throws(()=>seedParams(null,'#overlaps=unknown'),/overlap/);

  const legacy=questionFile(savedQuestion({...fixture('./question-v1.json'),overlaps:'keep'}));
  assert.equal(legacy.overlaps,undefined);
  assert.equal(legacy.presentation.overlaps,'keep');
});

test('entry roles are restricted to visible context even when a role crosses the hit',async()=>{
  const {entryContext}=await import('./location.js');
  const tokens=Array.from('甲乙丙丁戊己庚', (text,index)=>({index,attributes:{text}}));
  const line={sentence:0,document:0,start:2,end:5,roles:[
    {name:'whole',start:0,end:10},{name:'left',start:0,end:3},{name:'right',start:4,end:7},
  ]};
  assert.deepEqual([...entryContext(tokens,line,1).bound],[[1,['whole','left']],[5,['whole','right']]]);
  assert.deepEqual([...entryContext(tokens,line,0).bound],[]);
  assert.deepEqual([...entryContext(tokens,line,24).bound.keys()],[0,1,5,6]);
});

test('restoring a saved position uses the latest snapshot only for the addressed run', () => {
  const old = {id:'a',phase:'running'};
  const current = {...old,phase:'complete'};
  const pinned = {id:'b',phase:'complete'};
  const page = {...defaultView(),pattern:'p',after:37};
  const example = {kind:'example',pattern:'p',document:4,sequence:38,returnTo:page};
  const reader = {...example,kind:'reader',returnTo:example};
  for (const view of [page,example,reader]) {
    assert.deepEqual(restoredView(current,old,false,view),{run:current,view});
    assert.deepEqual(restoredView(current,pinned,false,view),{run:pinned,view});
    assert.deepEqual(restoredView(old,pinned,true,view),{run:pinned,view});
    assert.deepEqual(restoredView(current,pinned,true,view),
      view===page ? {run:current,view:defaultView()} : {run:pinned,view});
  }
});

test('only the current navigation can resume a destination when its run completes',()=>{
  const routes=new ResultNavigation();
  const target={...defaultView(),pattern:'noun'};
  const first=routes.begin();
  routes.defer(first,'run',target);
  const second=routes.begin();
  assert.ok(first.aborted);
  routes.defer(first,'run',target);
  assert.equal(routes.receive({id:'run',phase:'complete'}),undefined);
  const occurrence={pattern:'verb',sentence:1,document:0,roles:[],analysis:'a',fingerprint:'f'};
  routes.defer(second,'next',occurrence);
  assert.equal(routes.receive({id:'run',phase:'complete'}),undefined);
  assert.equal(routes.receive({id:'next',phase:'running'}),undefined);
  assert.equal(routes.receive({id:'next',phase:'complete'}),occurrence);
  assert.equal(routes.receive({id:'next',phase:'complete'}),undefined);
});

test('reader navigation resolves the return example independently of the displayed hit',()=>{
  const routes=new ResultNavigation();
  const page={...defaultView(),pattern:'noun',after:100,sort:'match'};
  const example={kind:'example',pattern:'noun',document:7,sequence:null,returnTo:page};
  const reader={kind:'reader',pattern:'noun',document:9,sequence:null,returnTo:example};
  const pinned={id:'first',phase:'running'};
  routes.show(reader,pinned);
  routes.resolveHit(reader,205,108);
  assert.deepEqual(routes.view,{...reader,sequence:205,returnTo:{...example,sequence:108}});
  routes.resolveHit(routes.view,206,109);
  assert.equal(routes.view.returnTo.sequence,108);
  routes.receive({id:'second',phase:'complete'});
  assert.equal(routes.evidence,pinned);
  const done={...pinned,phase:'complete'};
  routes.receive(done);
  assert.equal(routes.evidence,done);
  routes.show(routes.view.returnTo);
  assert.equal(routes.view.returnTo,page);
  routes.follow();
  routes.receive(done);
  assert.equal(routes.evidence,null);
});
