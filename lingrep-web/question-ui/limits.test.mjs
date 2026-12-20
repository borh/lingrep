import test from 'node:test';
import assert from 'node:assert/strict';
import {diagnosticText} from './model.js';
import {tableAddress,recipeFromRun,recipeFromAddress,replayQuestion,sameQueryInputs,searchRequest,workbenchLinkRequest} from './query.js';


test('the edited badge compares query choices independently of resolved resource identities', async () => {
  const draft = {source:'noun := [].', dataset:'works', where:'', analysis:null};
  const run = {...draft, analysis:'a'.repeat(64), vectors_blake3:'b'.repeat(64)};
  assert.equal(sameQueryInputs(draft, run), true);
  for (const change of [{source:'noun := 本.'}, {dataset:'news'}, {where:'@document.year = 1912'},
                        {pattern:'noun'}, {document:0}, {overlaps:'longest'}]) {
    assert.equal(sameQueryInputs({...draft, ...change}, run), false);
    assert.equal(sameQueryInputs({...draft, ...change}, {...run, ...change}), true);
  }
});

test('CLI replay keeps the submitted catalog, corpus analysis and selection',()=>{
  const recipe={source:'npv := [].',dataset:'works',analysis:'a'.repeat(64),
    where:'',pattern:'npv',document:0,overlaps:'longest',vectors_blake3:'b'.repeat(64)};
  assert.deepEqual(replayQuestion(recipe),{
    format:'lingrep.question/v2',catalog:{source:recipe.source,pattern:'npv'},
    corpus:{name:'works',analysis:recipe.analysis,document:0},
    overlaps:'longest',vectors_blake3:recipe.vectors_blake3,
  });
  const clause="@document.author = 'x'";
  assert.equal(replayQuestion({...recipe,document:undefined,where:clause}).where,clause);
  assert.equal(replayQuestion({...recipe,analysis:null}),null);
});

test('replay uses the completed run policy and preserves an unresolved analysis pin',()=>{
  const saved={source:'npv := [].',dataset:'works',where:'',analysis:'a'.repeat(64),
    overlaps:'longest',pattern:'npv',document:4};
  const run={source:saved.source,dataset:saved.dataset,where:saved.where,phase:'complete',
    contract_run:{analysis_identity:'b'.repeat(64),selection:{}}};
  assert.deepEqual(replayQuestion(recipeFromRun(run,saved)),{
    format:'lingrep.question/v2',catalog:{source:saved.source},
    corpus:{name:'works',analysis:run.contract_run.analysis_identity},
  });
  assert.equal(recipeFromRun({...run,phase:'failed'},saved).analysis,saved.analysis);
  assert.equal(recipeFromRun({...run,contract_run:{analysis_identity:saved.analysis}},saved).overlaps,'longest');
});

test('a catalog diagnostic names its line and column in the page language without the internal file name',()=>{
  const diagnostic={schema:'lingrep.diagnostic/v1',type:'diagnostic',data:{stage:'catalog',severity:'error',message:'invalid lingrep patterns syntax',location:{line:1,column:1,source_span:{start:0,end:17}}}};
  assert.match(diagnosticText(diagnostic,'ja'),/^1 行 1 文字目: パターンの書き方に誤りがあります。/);
  assert.match(diagnosticText(diagnostic,'en'),/^Line 1, column 1: The pattern is not written correctly\./);
  const missing={...diagnostic,data:{...diagnostic.data,location:{line:1,column:18,source_span:{start:17,end:17}}}};
  assert.match(diagnosticText(missing,'en','cat := [text=猫]'),/^Line 1, column 16:/);
  const other={...diagnostic,data:{...diagnostic.data,message:'unknown key `orth`',location:{line:3}}};
  assert.equal(diagnosticText(other,'ja'),'3 行: unknown key `orth`');
});

test('a syntax diagnostic adds its full-width note in the page language',()=>{
  const note=(message,start)=>({message,location:{line:1,column:start+1,source_span:{start,end:start+3}}});
  const diagnostic=found=>({schema:'lingrep.diagnostic/v1',type:'diagnostic',data:{stage:'catalog',severity:'error',message:'invalid lingrep patterns syntax',location:{line:1,column:1,source_span:{start:0,end:21}},related_locations:[found]}});
  const bracket=diagnostic(note('`［` (U+FF3B) is full-width; write the ASCII `[` instead',5));
  assert.equal(diagnosticText(bracket,'ja'),'1 行 1 文字目: パターンの書き方に誤りがあります。括弧が閉じているか、各定義がピリオドで終わっているかを確認してください。 「［」は全角文字です。半角の「[」を入力してください。');
  assert.equal(diagnosticText(bracket,'en'),'Line 1, column 1: The pattern is not written correctly. Check that every bracket is closed and every definition ends with a period. `［` (U+FF3B) is full-width; write the ASCII `[` instead.');
  const space=diagnostic(note('`\u3000` (U+3000) is a full-width space; write an ASCII space instead',16));
  assert.match(diagnosticText(space,'ja'),/ 全角スペースではなく半角スペースで区切ってください。$/);
});

test('the question page reads the language setting shared with Frequencies before its former key',async()=>{
  const {storedLocale}=await import('./model.js');
  const storage=entries=>({getItem:key=>entries[key]??null});
  assert.equal(storedLocale(storage({'lingrep-web:locale:v1':'en','ling-questions-locale':'ja'}),'ja-JP'),'en');
  assert.equal(storedLocale(storage({'ling-questions-locale':'ja'}),'en-US'),'ja');
  assert.equal(storedLocale(storage({}),'ja'),'ja');
  assert.equal(storedLocale(null,'en-GB'),'en');
});

test('a document is named by its metadata title, else by its source name without the corpus file extension',async()=>{
  const {documentTitle}=await import('./model.js');
  assert.equal(documentTitle({source_name:'Natsume_S_Bocchan.conllu'}),'Natsume_S_Bocchan');
  assert.equal(documentTitle({source_name:'a.conllu',source_metadata:{document:{title:'坊っちゃん'}}}),'坊っちゃん');
  assert.equal(documentTitle({source_name:'notes.v2'}),'notes.v2');
  assert.equal(documentTitle({source_name:'all.conllu',source_metadata:{document:{newdoc_id:'train-s15'}}}),'train-s15');
});

test('a definition is found on its own line, after an optional keyword, and not inside another name or a body',async()=>{
  const {definitionOffset}=await import('./model.js');
  const source='# npv := comment\nkey: [upos]\npattern npv_adjacent := [].\n  npv := [upos=NOUN] @npv_adjacent.\n';
  assert.equal(definitionOffset(source,'npv'),source.indexOf('  npv :='));
  assert.equal(definitionOffset(source,'npv_adjacent'),source.indexOf('pattern npv_adjacent'));
  assert.equal(definitionOffset(source,'upos'),-1);
  assert.equal(definitionOffset('a.b := [].','a.b'),0);
  assert.equal(definitionOffset('axb := [].','a.b'),-1);
});

test('token details list the dependency right after the portable keys and leave raw CoNLL-U fields to all attributes',async()=>{
  const {basicAttributeKeys}=await import('./model.js');
  const token={text:'滑か',lemma:'滑らか',upos:'ADJ',xpos:'形状詞','conllu.misc':['BunsetuBILabel=B','SpaceAfter=No'],'conllu.feats':'_','dep.head':'3','dep.rel':'acl'};
  assert.deepEqual(basicAttributeKeys(token),['text','lemma','upos','xpos','dep.head','dep.rel']);
  assert.equal(basicAttributeKeys(Object.fromEntries(Array.from({length:30},(_,i)=>[`k${i}`,'v']))).length,18);
});

test('search, saved files, CLI replay and Analysis tools produce the same query across scopes', async () => {
  const {savedQuestion, questionFile} = await import('./location.js');
  const source = 'noun := [upos=NOUN].', dataset = '本', analysis = 'a'.repeat(64);
  const vectors_blake3 = 'b'.repeat(64);
  for (const overlaps of ['keep', 'longest']) {
    for (const scope of [{where:''}, {where:'', document:0}, {where:'@document.year = 1912'}]) {
      const inputs = {source, dataset, pattern:'noun', overlaps, ...scope};
      const recipe = {...inputs, analysis, vectors_blake3};
      const file = replayQuestion(recipe);
      const opened = savedQuestion({...file, presentation:{lines:40}});
      assert.deepEqual(questionFile(opened), {...file, presentation:{question:'', lines:40}});
      const address = new URLSearchParams({...opened, evidence:'run'});
      const recovered = recipeFromAddress(address, 'other', 'run');
      assert.deepEqual(recovered, recipe);
      assert.deepEqual(searchRequest(recovered), {
        ...inputs, expected_analysis_identity:analysis, expected_vectors_blake3:vectors_blake3,
      });
      const tools = new URLSearchParams(workbenchLinkRequest(recovered));
      assert.equal(tools.get('pattern'), source);
      assert.equal(tools.get('corpus'), dataset);
      assert.equal(tools.get('overlaps'), overlaps);
      assert.deepEqual(JSON.parse(tools.get('search_scope')), scope.where ? {clause:scope.where}
        : scope.document == null ? null : {document:scope.document});
    }
  }
});

test('draft scope follows its definition, and a new corpus releases the document and analysis', async () => {
  const {draftFromAddress}=await import('./location.js');
  const source='noun := [upos=NOUN].';
  const draft=draftFromAddress(new URLSearchParams('pattern=noun&document=0&analysis=a&overlaps=longest'),source);
  const form={source,dataset:'works',where:''};
  const selected={...form,analysis:'a',pattern:'noun',document:0,overlaps:'longest'};
  assert.deepEqual(draft.recipe(form),selected);
  const edited=source.slice(0,-1);
  assert.deepEqual(draft.recipe({...form,source:edited}),{...selected,source:edited});
  assert.deepEqual(draft.recipe({...form,source:'verb := [].'}),{...form,source:'verb := [].',analysis:'a',overlaps:'longest'});
  assert.deepEqual(draft.recipe(form),selected);
  draft.changeCorpus();
  assert.deepEqual(draft.recipe({...form,dataset:'news'}),{...form,dataset:'news',pattern:'noun',analysis:null,overlaps:'longest'});
});

test('draft restoration distinguishes the last run from explicit vector and analysis settings', async () => {
  const {draftFromAddress}=await import('./location.js');
  const form={source:'w := [].',dataset:'news',where:''};
  const run={...form,phase:'complete',contract_run:{analysis_identity:'current',vectors_blake3:'recorded'}};
  const recipe={...form,analysis:'current',vectors_blake3:'recorded',overlaps:'keep'};
  const draft=draftFromAddress(new URLSearchParams('corpus=news&vectors_blake3=saved'),form.source,run,recipe);
  assert.deepEqual(draft.recipe(form,run,'configured'),{...recipe,vectors_blake3:'saved'});
  const noVectors={...run,contract_run:{analysis_identity:'current'}};
  assert.deepEqual(draft.recipe(form,noVectors,'configured'),{...form,analysis:'current',overlaps:'keep'});
  const changed=draftFromAddress(new URLSearchParams('corpus=works'),form.source,run,recipe);
  assert.equal(changed.recipe({...form,dataset:'works'}).analysis,null);
});

test('a frequency link preserves the exact catalog, document clause and entry filter',()=>{
  const recipe={source:'noun := [].',dataset:'books',where:'@document.year >= 1950',analysis:'a'};
  const pair={corpus:'books',catalog:'words.lx',source:recipe.source,analysis_identity:'a',patterns:[{name:'noun'}]};
  const draft=tableAddress([pair],recipe,null);
  assert.equal(draft.get('catalog'),pair.catalog);
  assert.equal(draft.has('pattern'),false);
  const link=(change={},pairs=[pair])=>tableAddress(pairs,{...recipe,...change},'noun','猫');
  assert.deepEqual(Object.fromEntries(link()),{corpus:'books',catalog:'words.lx',pattern:'noun',where:recipe.where,q:'猫'});
  for(const change of [{source:'noun := 猫.'},{dataset:'news'},{document:0},{overlaps:'keep'},{analysis:'b'},{vectors_blake3:'v'}]){
    assert.equal(link(change),undefined);
  }
  assert.equal(link({},[{...pair,patterns:[]}]),undefined);
});
