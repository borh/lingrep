import test from 'node:test';
import assert from 'node:assert/strict';
import {serviceURL,workbenchHref} from './service.js';
import {workbenchLinkRequest} from './query.js';
import {seedParams,savedQuestion} from './location.js';

test('services and returned reading URLs stay within the mounted document base',()=>{
  for(const base of ['https://example.test/','https://example.test/nested/base/']){
    for(const path of ['api/questions/runs','/api/read/corpus/1/0/2/document','assets/i18n/ja.json'])assert.equal(serviceURL(path,base),base+path.replace(/^\//,''));
  }
});

test('the analysis-tools link opens the Analysis tools page on the minted permalink within the mount',()=>{
  const body=new URLSearchParams(workbenchLinkRequest({source:'npv := [upos=NOUN] & 名詞.\n',dataset:'mori',where:'',analysis:null}));
  assert.deepEqual([...body],[['pattern','npv := [upos=NOUN] & 名詞.\n'],['corpus','mori'],['derive_compounds','false']]);
  for(const base of ['https://example.test/','https://example.test/nested/base/'])assert.equal(workbenchHref({path:'?v=1&q=abc&k=mori&c=0123456789ab'},base),base+'workbench?v=1&q=abc&k=mori&c=0123456789ab');
  for(const payload of [null,{},{path:42},{path:'/workbench?v=1'},{path:'https://elsewhere.test/?v=1'},{error:'too_large'}])assert.equal(workbenchHref(payload,'https://example.test/'),null);
});

test('analysis tools use the draft catalog and scope while definition focus stays in the link', () => {
  const draft = {source:'p := [].', dataset:'books', pattern:'p', overlaps:'longest', analysis:null};
  for (const [scope, expected] of [
    [{where:'',document:0}, {document:0}],
    [{where:'@document.year = 1912'}, {clause:'@document.year = 1912'}],
  ]) {
    const body = new URLSearchParams(workbenchLinkRequest({...draft, ...scope}));
    assert.equal(body.get('pattern'), draft.source);
    assert.equal(body.get('overlaps'), draft.overlaps);
    assert.deepEqual(JSON.parse(body.get('search_scope')), expected);
  }
});

test('hash choices override an inert query seed including an explicit no-run request',()=>{
  const seed={source:'p := 猫.',corpus:'custom',analysis:'expected',raw:'year > 1900',run:'1',notice:'Saved search',lines:'8'};
  const params=seedParams(seed,'#source=q+%3A%3D+犬.&run=0');
  assert.equal(params.get('source'),'q := 犬.');assert.equal(params.get('run'),'0');assert.equal(params.get('corpus'),'custom');assert.equal(params.get('analysis'),'expected');assert.equal(params.get('raw'),'year > 1900');assert.equal(params.get('lines'),'8');
  const live=seedParams(seed,'#evidence=session-result');
  assert.equal(live.get('source'),null);assert.equal(live.get('corpus'),null);assert.equal(live.get('analysis'),null);assert.equal(live.get('run'),null);
  assert.throws(()=>seedParams({run:'yes'},''));
  const doc={format:'lingrep.question/v1',question:'',source:'p := 猫.',corpus:'custom',analysis:'',where:''};
  assert.equal(savedQuestion(doc).format,doc.format);
  assert.equal(savedQuestion({...doc,format:'lingrep.question-probe/v1'}).format,'lingrep.question-probe/v1');
});

test('reader and help share one successful translation request per language and retry failures', async t => {
  const {readerLabels} = await import('./service.js');
  globalThis.document = {baseURI:'https://example.test/sub/'};
  t.after(() => { delete globalThis.document; });
  const paths = [];
  t.mock.method(globalThis, 'fetch', async url => {
    paths.push(new URL(url).pathname);
    if (paths.length === 1) return Response.json({error:'unavailable'}, {status:503});
    return Response.json({label:url.endsWith('ja.json') ? '段落' : 'Paragraph'});
  });
  await assert.rejects(readerLabels('ja'), /unavailable/);
  const [reader, help] = await Promise.all([readerLabels('ja'), readerLabels('ja')]);
  assert.equal(reader.label, '段落');
  assert.equal(help.label, '段落');
  assert.equal((await readerLabels('en')).label, 'Paragraph');
  assert.equal((await readerLabels('ja')).label, '段落');
  assert.deepEqual(paths, ['ja','ja','en'].map(locale => `/sub/assets/i18n/${locale}.json`));
});

test('document scope belongs to the seeded query and corpus', () => {
  const seed = {source:'p := [].', corpus:'books', document:'0', raw:''};
  const document = hash => seedParams(seed, hash).get('document');
  assert.throws(() => seedParams({...seed,document:'9007199254740992'}, ''), /document/);
  assert.equal(document('#focus=p'), '0');
  assert.equal(document('#document=3'), '3');
  for (const hash of ['#attempt=a', '#evidence=b', '#corpus=other', '#source=edited', '#catalog=digest', '#metadata=%7B%7D', '#raw=']) {
    assert.equal(document(hash), null, hash);
  }
});
