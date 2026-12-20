import {compareRuns} from './difference.js';
import type {TableMeta} from '../assets/views.js';
import { mountReader, localizeFragment } from './reader.js';
import { matchesHit, firstPagePending, selectPattern, clearSortedView, documentView, prunePages, type DocumentTarget, type DocumentView, type WorkView, resultView } from './pages.js';
import { renderPatternPicker, lineContent, writeLine, setAttributeIfChanged, setConcordanceText, lineText, createResultLists, selectLines } from './results.js';
import {AnalysisChanged,SentenceStore,SearchSession,request,ServiceError,workbenchHref} from './service.js';
import {parseSections,SavedSections,type SectionOrigin} from './sections.js';
import {QueryDraft,tableAddress,addressLimit,fillQuestion,recipeFromAddress,recipeFromRun,replayQuestion,sameQueryInputs,workbenchLinkRequest,type QueryRecipe} from './query.js';
import { mountInspector } from './inspector.js';
import {ResultNavigation,type Destination,draftFromAddress,defaultView,restoredView,resolvePosition,positionFields,parseView,viewLinks,locationURL,questionFile,savedQuestion,seedParams,catalogParams,resolveCatalog,parseOccurrence,parseEntryLines,frequencyReturn,entryContext} from './location.js';
import type {WorkOrder, ViewLocation, ResultPosition, ResultLayout,ConcordanceOrder,ConcordanceLocation,HitLocation,OccurrenceTarget,EntryLines} from './location.js';
import { historyRun, restoreSearch, resultPanels, SearchHistory, resultSelection } from './state.mjs';
import { dragContext, initQuestion, questionConfig, questionSettings, scrubNumber } from './document.js';
import { boundOutside } from './dependency.js';

import { element as $, escapeHtml as escape, runningSnapshot, definitionOffset, errorMessage, runError, parseSnapshot, workExcerpts, sourceSelection, documentTitle, sourceLinks, storedLocale, LOCALE_KEY, diagnosticText } from './model.js';
import type { CompletedSnapshot, Behavior, Locale, Configuration, CatalogDefinition, QuestionControls, RunningSnapshot, RunSnapshot, MatchRecord, DocumentPage, SavedQuestion } from './model.js';
const count = (value: number | undefined) => Number(value ?? 0).toLocaleString(locale === 'ja' ? 'ja-JP' : 'en-US');
function readSession(key: string): string | null {
  try { return sessionStorage.getItem(key); } catch { return null; }
}

function saveSession(key: string, value: string | null) {
  try {
    if (value === null) sessionStorage.removeItem(key);
    else sessionStorage.setItem(key, value);
  } catch {}
}

let locale: Locale = storedLocale({getItem: key => localStorage.getItem(key)}, navigator.language);
const en = Object.fromEntries([...document.querySelectorAll<HTMLElement>('[data-t]')].map(element => [element.dataset.t, element.textContent]));
const ja: Record<string,string> = {
  readingOptions:'表示の設定',questionActions:'問いの操作',questionNav:'問い',sampleNav:'サンプルデバッガー',neighborsNav:'類似語',remix:'問いを複製',saveQuestion:'問いを保存',openQuestion:'開く',searchFor:'',among:'の',update:'検索する',textClause:'条件式を直接編集',withContext:'前後',contextLabel:'前後の文脈',contextTokens:'トークンずつ',closeAnalysis:'用例を閉じる',tokenHelp:'トークンを選ぶと、属性を確認できます。',remixTest:'条件を追加',showLatest:'新しい結果を表示',prototypeOptions:'検索の設定',searchNav:'検索',incumbentNav:'分析ツール',frequencyNav:'頻度',browseTables:'公開頻度表を開く',compareNav:'比較',helpNav:'ヘルプ',stopReplay:'再生を停止', find:'', in:'', patternSource:'パターンのソース', toSearch:'で検索', draft:'Ctrl+Enter または「検索する」で検索します。',formatSource:'パターンを整形',run:'検索する',where:'文書の条件',edited:'編集済み · 検索して適用',ready:'検索できます。',stop:'検索を停止',retry:'もう一度検索',live:'途中の結果を表示',compare:'前回と今回を並べる',replay:'検索の経過を再生',replayNote:'検索の経過を再生しています。',paragraph:'段落を読む',document:'文書を読む',
  current:'今回の結果',previous:'前回の完了した結果',completed:'検索完了',partial:'検索中 · 件数は途中経過',cancelled:'停止済み · 件数は途中経過',failed:'検索に失敗',retained:'表示中の用例',noLines:'このパターンの用例はまだありません。',download:'JSONL で保存',source:'検索条件と CLI コマンド',copy:'CLI コマンドをコピー',copyFull:'検索全体のコマンドをコピー',copied:'コピーしました',savedQuery:'question.json をダウンロード',cliCorpus:'CLI では question.json に記録されたコーパスを使います。',cliVectors:'LINGREP_VECTORS_PATH に検索時と同じ単語ベクトルを指定します。',runNumber:'検索',scope:'文書の条件',all:'すべての文書',soFar:'件が見つかりました',running:'検索しています',notTotal:'検索中の件数は途中経過です。',stopped:'検索を停止しました。途中の件数はコーパス全体の件数ではありません。',failedKeep:'検索に失敗しました。前回の検索結果を表示しています。',errorRetry:'パターンや条件を確認して、もう一度検索してください。',draftRunning:'新しいパターンを編集中です。実行中の検索には影響しません。',keeping:'新しい検索の間、前回の完了した結果を表示しています。',readError:'原文を読み込めませんでした。もう一度開いてください。',tokenContext:'トークンによる前後の文脈',real:'検索',replayed:'記録した検索の再生',unknownProgress:'進捗の割合は不明',dependencies:'係り受け',viewBunsetsu:'文節',viewWords:'語',viewVertical:'全文（縦）',evidenceCaption:'この用例が結び付ける語',evidenceWord:'語番号',evidenceRoles:'役割',evidenceText:'表層形',evidenceLemma:'辞書形',evidencePos:'品詞',evidenceHead:'係り先',evidenceRel:'関係',frequencyReturn:'頻度に戻る',occurrenceMissing:'頻度表の出現をこの検索で開けませんでした。',
};
const extra: Record<string,string> = {contextLabel:'Context',contextTokens:'tokens on each side',readingOptions:'Reading options',questionActions:'Question actions',stopReplay:'Stop replay',current:'Current results',previous:'Previous results',completed:'Complete',partial:'Searching · counts are partial',cancelled:'Stopped · counts are partial',failed:'Run failed',retained:'Displayed matches',noLines:'No lines for this pattern yet.',download:'Download JSONL',source:'Query and CLI command',copy:'Copy CLI command',copyFull:'Copy full query command',copied:'Copied',savedQuery:'Download question.json',cliCorpus:'Use the local corpus named in question.json.',cliVectors:'Set LINGREP_VECTORS_PATH to the matching word vectors.',runNumber:'Run',scope:'Document condition',all:'All documents',soFar:'matches found',running:'Searching',notTotal:'Counts are partial until the run finishes.',stopped:'Run stopped. Counts are partial.',failedKeep:'Run failed. Previous results are retained.',errorRetry:'Check the pattern or condition and search again.',draftRunning:'Editing the next pattern. The current run is unchanged.',keeping:'Showing previous results while searching.',readError:'Could not load the original text. Open it again to retry.',tokenContext:'Token context',real:'Live run',replayed:'Recorded run replay',unknownProgress:'Scan percentage unavailable',occurrenceMissing:'Could not open the frequency table occurrence in this run.'};
const t = (key: string) => (locale === 'ja' ? ja[key] : null) ?? en[key] ?? extra[key] ?? key;
Object.assign(ja,{catalogChanged:'このリンクを作ったときから、サーバーのパターンが変わっています。今のパターンで検索すると、リンクを作ったときと結果が異なることがあります。',catalogSearch:'今のパターンで検索',catalogDefault:'既定の問いを開く',skipQuestion:'問いへ移動',skip:'検索結果へ移動',noMatches:'このパターンに一致する用例はありません。',partialCount:'途中までの件数',chooseDefinition:'検索する定義を 1 つ選んでください。',occurrenceNotFound:'この検索には、その文で同じ語が同じ役割に入る用例がありません。',occurrenceChanged:'頻度表を作ったときとコーパスまたはパターンが異なるため、用例を特定できません。',analysisChanged:'この問いを保存したときから、コーパスの内容が変わっています。現在のコーパスで検索し直せます。',searchCurrentCorpus:'現在のコーパスで検索',resultLimit:'検索結果をすべて保存できませんでした。件数は途中経過です。他の検索や書き出しが終了してから再試行するか、管理者に保存容量の確認を依頼してください。',current:'用例',previous:'前回の完了した用例',return:'検索結果に戻る',during:'新しい検索の実行中は',keep:'前回の検索結果を表示'});
Object.assign(extra,{frequencyNav:'Frequencies',browseTables:'Browse published tables',compareNav:'Compare',noMatches:'This pattern has no matches.',partialCount:'Count so far',chooseDefinition:'Choose one definition to search.',occurrenceNotFound:'This run has no match in that sentence with the same words in the same roles.',occurrenceChanged:'The corpus or pattern differs from the one the frequency table counted, so the match cannot be located.'});extra.current='Results';extra.resultLimit='The server could not store all matches. Counts are partial. Retry after other searches or exports finish, or ask the server operator to check result storage.';extra.analysisChanged='The corpus has changed since this question was saved. You can search the current corpus instead.';extra.searchCurrentCorpus='Search the current corpus';extra.previous='Previous results';
let config: Configuration;
const corpusLang=(dataset:string)=>config?.datasets[dataset]?.language??'und';
let controls: QuestionControls;
const tokenLab=$('#token-lab');
const exampleSteps=$('.example-steps',tokenLab);
const compactLayout=matchMedia('(max-width:480px)');
const inspector=mountInspector(tokenLab,compactLayout,{
  get locale(){return locale;},
  get valueNames(){return config?.value_names;},
  corpusLang,
  search:searchComposedPattern,
});
const documentReader=mountReader(tokenLab,{
  fieldAction(key,value){
    if(!controls?.canEdit(key)||inspector.current?.run.dataset!==draftRecipe().dataset)return null;
    return ()=>{rememberQuestion();controls.editField(key,value);};
  },
  getLocale:()=>locale,
  linksFor:row=>sourceLinks(row,inspector.current?.row===row?inspector.current.context:undefined),
  documentHref(run,row,document){
    const returnTo=routes.view.kind==='reader'?routes.view.returnTo:exampleLocation(concordanceFor(run),row);
    return hrefFor(run,{kind:'reader',pattern:row.pattern,document,sequence:null,returnTo});
  },
  onClose(){
    if(routes.view.kind==='reader'&&inspector.current)void navigateView(hrefFor(inspector.current.run,routes.view.returnTo),true,'replace');
    if(document.activeElement===document.body)$('#results').focus({preventScroll:true});
  },
});
const resultLists=createResultLists(tokenLab,documentReader.panel);
type ResultList=ReturnType<typeof resultLists.begin>;
function localizeExample(){
  exampleSteps.setAttribute('aria-label',locale==='ja'?'用例':'Matches');
  inspector.localize();
  for(const button of exampleSteps.querySelectorAll('button')){
    const previous=button.dataset.exampleStep==='-1';
    button.title=locale==='ja'?(previous?'前の用例':'次の用例'):(previous?'Previous match':'Next match');
    button.setAttribute('aria-label',button.title);
  }
  documentReader.localize(inspector.current?.row);
}
let queryDraft=new QueryDraft({source:'',analysis:null});
/** The JSON text of the `presentation` entries of an opened v2 question that the page does not read, saved back with the question. */
let keptPresentation:string|null=null;
let configRefresh:ReturnType<typeof setTimeout>|undefined;
const sentences = new SentenceStore();
const state = new SearchHistory();
const comparison=compareRuns((run,row)=>{
  const {pattern,document,sequence}=row;
  void navigateView(hrefFor(run,{kind:'example',pattern,document,sequence,returnTo:{...defaultView(),pattern}}),true);
});
const session = new SearchSession(() => {
  $('#status').textContent=locale==='ja'?'接続を再開しています。結果はそのまま保持します。':'Reconnecting. Displayed results are retained.';
}, () => locale==='ja'?'検索の更新を読み込めませんでした。もう一度検索してください。':'Run updates could not be read. Run the question again.');
let inspectionFailure:{runId:string;sequence:number;message:string}|null=null;
const panels = new Map<string,HTMLElement>();
const sections=new SavedSections(state,recipeFor);
let restoreController:AbortController|null=null;
let loadingSaved=false;
function scopeLabels(where:string){
  return where?{where,labels:{en:controls.scopeSummary('en'),ja:controls.scopeSummary('ja')}}:undefined;
}
function savedRecipe(id: string): QueryRecipe | undefined {
  return resultView(id).recipe ?? sections.link(id)?.recipe;
}
function recipeFor(run: RunSnapshot): QueryRecipe {
  return recipeFromRun(run, savedRecipe(run.id), config.datasets[run.dataset]?.analysis_identity ?? undefined);
}
function saveSections(){
  if(restoreController)return;
  saveSession('ling-questions-sections',sections.save('search'));
  renderSavedSearches();
}
function renderSavedSearches(){
  const {missing,action}=sections.recovery();
  $('#saved-searches').hidden=!missing.length&&!restoreController;
  const notice=$('#saved-searches-note');
  notice.textContent=restoreError??(restoreController?(locale==='ja'?'保存した検索を順番に実行しています。表示中の用例はそのまま残ります。':'Running saved questions in order. Completed results remain visible.'):(locale==='ja'?'検索結果の保存期間が終了しました。保存した検索条件と、検索どうしのつながりは残っています。':'Results expire with the server session. Saved questions and their relationships are retained.'));
  $('#saved-searches-list').replaceChildren(...missing.map(link=>{
    const item=document.createElement('li'),recipe=link.recipe;
    if(!recipe){
      item.textContent=locale==='ja'?'古い保存形式には検索のソースが含まれていません。':'This older saved question does not include its catalog source.';
      return item;
    }
    const names=recipe.source===config.source?config.definitions?.map(d=>d.name):undefined;
    const label=recipe.pattern??(names?.length
      ? names.slice(0,3).join(' · ')+(names.length>3?` +${names.length-3}`:'')
      : recipe.source.match(/^[ \t]*(?:pattern[ \t]+)?([^\s#:=]+)[ \t]*:=/m)?.[1]??t('patternSource'));
    const edit=document.createElement('button');
    edit.type='button';
    edit.textContent=locale==='ja'?'ソースを編集':'Edit source';
    edit.disabled=!!restoreController||!Object.hasOwn(config.datasets,recipe.dataset);
    edit.onclick=()=>{loadRecipe(recipe);updateDraft();closeDefinitionMenu(false);openSourceEditor(true);};
    const summary=[config.datasets[recipe.dataset]?.label??recipe.dataset,label,recipe.where].filter(Boolean).join(' · ');
    item.append(summary.length>140?summary.slice(0,139)+'… ':summary+' ',edit);
    const failure=sections.failure(link.id);
    if(failure)item.append(' · '+failure);
    return item;
  }));
  const button=$<HTMLButtonElement>('#restore-searches');button.disabled=!!restoreController||loadingSaved||action==='none';
  button.textContent=action==='load'?(locale==='ja'?'保存した検索を再読み込み':'Retry loading saved questions'):(locale==='ja'?'保存した検索を実行':'Run saved questions');
}
let restoreError:string|null=null;
async function loadSavedSections(){
  loadingSaved=true;renderSavedSearches();
  try{await sections.load(readRun);}
  finally{loadingSaved=false;renderSavedSearches();}
}
async function executeSavedSection(recipe:QueryRecipe,signal:AbortSignal){
  if(signal.aborted)throw new Error('Saved-question restore stopped. Run saved questions to continue.');
  if(!Object.hasOwn(config.datasets,recipe.dataset))throw new Error(`The corpus for this saved question is unavailable: ${recipe.dataset}.`);
  loadRecipe(recipe);
  const id = await session.submit(recipe,signal);
  if (!id) throw signal.reason;
  resultView(id).recipe=recipe;
  const initial = state.start(id,recipe);
  routes.follow();
  const completion = followRun(initial,updateResults,signal);
  updateResults();
  const run = await completion;
  if (!run) {
    state.cancel(id);
    throw signal.reason;
  }
  if (run.phase !== 'complete') throw new Error(runError(run,t)??'Saved question did not complete. Run saved questions to retry.');
  saveSession('ling-questions-completed',id);
  saveSession('ling-questions-run',id);
  return run;
}
$('#restore-searches').addEventListener('click',async()=>{
  if(restoreController)return;
  const {action}=sections.recovery();
  if(action==='none')return;
  if(action==='load'){await loadSavedSections();updateResults();return;}
  if(session.activeId || session.submitting){$('#saved-searches-note').textContent=locale==='ja'?'実行中の検索を停止してから再試行してください。':'Stop the current run before restoring saved questions.';return;}
  restoreError=null;restoreController=new AbortController();routes.begin();routes.show(defaultView());updateResults();renderSavedSearches();
  try{
    const {signal}=restoreController;
    await sections.restore(link=>executeSavedSection(link.recipe,signal),saved=>{
      saveSession('ling-questions-sections',saved);
      renderSavedSearches();
    });
  }catch(error){restoreError=restoreController?.signal.aborted?(locale==='ja'?'保存した検索の実行を停止しました。再実行すると続きから再開します。':'Saved-question restore stopped. Run saved questions to continue.'):errorMessage(error);}
  finally{restoreController=null;updateResults();renderSavedSearches();updateAddress();}
});

const DEFAULT_WORK_CONTEXT=4;
let preferredLayout:ResultLayout='kwic',preferredWorkContext=DEFAULT_WORK_CONTEXT;
const resultLayout=(run:RunSnapshot):ResultLayout=>resultView(run.id).layout??preferredLayout;
const workRows=new WeakMap<HTMLElement,MatchRecord[]>();
const byWork=(run:RunSnapshot)=>!state.replaying&&run.phase==='complete'&&resultLayout(run)==='works';

const routes = new ResultNavigation();
let entryLines:(EntryLines&Pick<OccurrenceTarget,'pattern'|'analysis'|'fingerprint'>)|null=null;
const entryLine=(at:number):OccurrenceTarget=>({...entryLines!.lines[at],pattern:entryLines!.pattern,analysis:entryLines!.analysis,fingerprint:entryLines!.fingerprint});
function entryActive():boolean{return !!entryLines&&!!inspector.current&&inspector.current.row.pattern===entryLines.pattern&&inspector.current.row.corpus_sentence_ordinal===entryLines.lines[entryLines.at].sentence;}
const entryRuns=new Set<string>();
const entryShown=(run:RunSnapshot|null|undefined)=>!!entryLines&&!!run&&entryRuns.has(run.id);
const documentTitles=new Map<string,string>();
let preferredPattern='';
const documentName=(dataset:string,document:number)=>documentTitles.get(`${dataset}:${document}`)??(locale==='ja'?`文書${document}`:`document ${document}`);
let revealedFailure:string|null=null;
const editError=document.createElement('button');editError.type='button';editError.id='edit-pattern-error';editError.hidden=true;$('#error').after(editError);
const patternFailure=(run:RunSnapshot|null)=>run?.phase==='failed'?run.diagnostics?.find(d=>d.data.stage==='catalog'&&d.data.severity==='error'):undefined;
type PatternEditor = typeof import("../assets/editor/pattern-editor.js");
let patternEditor:Promise<PatternEditor|null>|null=null,editorLocale:typeof import("../assets/i18n.js").useLocale | null=null;
function loadPatternEditor():Promise<PatternEditor|null>{
  patternEditor??=(async()=>{
    const stylesheet=document.createElement('link');stylesheet.rel='stylesheet';stylesheet.href=new URL('../editor/pattern-editor.css',import.meta.url).href;document.head.append(stylesheet);
    try{
      const [editor,i18n]: [PatternEditor, typeof import("../assets/i18n.js")] = await Promise.all([import(new URL('../editor/pattern-editor.js',import.meta.url).href),import(new URL('../i18n.js',import.meta.url).href)]);
      editorLocale=i18n.useLocale;await i18n.useLocale(locale);
      const mounted=await editor.mountPatternEditor($<HTMLTextAreaElement>('#source'),{corpus:()=>$<HTMLSelectElement>('#corpus').value||null,formatOnBlur:false,describedBy:'draft-note'});
      if(mounted)$('#format-source').hidden=false;
      return mounted?editor:null;
    }catch{return null;}
  })();
  return patternEditor;
}
function setSource(value:string){const input=$<HTMLTextAreaElement>('#source');input.value=value;input.dispatchEvent(new Event('pattern:sync'));}
function focusSource(from:number|null,to=from){
  const input=$<HTMLTextAreaElement>('#source');input.focus();if(from!=null)input.setSelectionRange(from,to??from);
  void loadPatternEditor().then(editor=>{if(editor&&!$('#source-editor').hidden)editor.selectSource(input,from??0,to??from??0);});
}
function editFailedPattern(){
  const run=state.current,diagnostic=patternFailure(run);if(!run||!diagnostic)return;
  showSourceEditor(true);void loadPatternEditor();
  const input=$<HTMLTextAreaElement>('#source');
  const span=diagnostic.data.location?.source_span;
  const range=span&&input.value===run.source?sourceSelection(run.source,span):null;
  focusSource(range?.[0]??null,range?.[1]);
}
editError.addEventListener('click',()=>editFailedPattern());
const limitChoices=document.createElement('details');limitChoices.id='limit-choices';limitChoices.className='limit-choices';limitChoices.hidden=true;editError.after(limitChoices);
const currentCorpus=document.createElement('button');currentCorpus.type='button';currentCorpus.id='search-current-corpus';currentCorpus.hidden=true;limitChoices.after(currentCorpus);
currentCorpus.addEventListener('click',async()=>{
  if(state.current?.error_code==='vectors_changed'){
    await refreshConfiguration();
    queryDraft.vectors=config.vectors_blake3;
  }
  else queryDraft.analysis=null;
  void search();
});
const overflowed=(run:RunSnapshot|null)=>run?.phase==='failed'&&run.error_code==='result_limit';
function renderLimitChoices(names:readonly string[]){
  limitChoices.toggleAttribute('hidden',!names.length);
  if(!names.length){
    if(renderSignatures.delete(limitChoices))limitChoices.replaceChildren();
    return;
  }
  const signature=JSON.stringify([locale,names]);if(renderSignatures.get(limitChoices)===signature)return;renderSignatures.set(limitChoices,signature);
  const summary=document.createElement('summary');summary.textContent=t('chooseDefinition');
  const list=document.createElement('div');list.className='pattern-list';
  for(const name of names){
    const button=document.createElement('button');button.type='button';button.dataset.limitPattern=name;button.textContent=name;list.append(button);
  }
  limitChoices.replaceChildren(summary,list);
}
limitChoices.addEventListener('click',event=>{
  const button=(event.target as Element).closest<HTMLButtonElement>('[data-limit-pattern]'),run=state.current;if(!button||!run)return;
  const pattern=button.dataset.limitPattern!;limitChoices.open=false;
  setSource(run.source);$<HTMLSelectElement>('#corpus').value=run.dataset;
  queryDraft.restrict(run.source,pattern);
  preferredPattern=pattern;
  updateCorpus();void search();
});

const questionActions=$<HTMLDetailsElement>('#question-actions'),actionsSummary=$('summary',questionActions);
let actionsInline:boolean|undefined;
function adaptQuestionActions(){
  const inline=getComputedStyle(actionsSummary).display==='none';
  if(inline===actionsInline)return;
  actionsInline=inline;
  const focused=document.activeElement;
  questionActions.open=inline;
  if(inline&&focused===actionsSummary)$('#remix').focus({preventScroll:true});
  if(!inline&&focused&&focused!==actionsSummary&&questionActions.contains(focused))actionsSummary.focus({preventScroll:true});
}
adaptQuestionActions();
questionActions.addEventListener('keydown',event=>{if(event.key!=='Escape'||actionsInline||!questionActions.open)return;event.preventDefault();event.stopPropagation();questionActions.open=false;actionsSummary.focus();});
new ResizeObserver(adaptQuestionActions).observe($('.site'));

function translate() {
  document.documentElement.lang = locale;document.title=locale==='ja'?'問い · lingrep':'Question · lingrep';void editorLocale?.(locale);
  localizeExample();
  for (const element of document.querySelectorAll<HTMLElement>('[data-t]')) element.textContent = t(element.dataset.t??'');
  showSourceEditor(!$('#source-editor').hidden);
  $('#undo-question').textContent=locale==='ja'?'変更を元に戻す':'Undo change';
  $('#language').textContent = locale === 'en' ? '日本語' : 'English';
  $('.sentence-period').textContent = locale === 'ja' ? 'を' : '.';
  $('#corpus-join').textContent=locale==='ja'?'':' in ';
  $('#scope-end').textContent=locale==='ja'?' から ':'';
  $('.question-sentence').insertBefore($('.definition-choice'),locale==='ja'?$('.sentence-period'):$('#corpus-join'));
  // The verb is the button: it opens the English sentence and closes the Japanese one.
  if(locale==='ja')$('.question-sentence').append($('#run'));else $('.question-sentence').prepend($('#run'));
  controls?.localize();
  $<HTMLInputElement>('#where').placeholder = locale === 'ja' ? 'すべての文書 · 必要なら --where 条件を入力' : 'All documents · optional --where clause';
  $<HTMLSelectElement>('#corpus').setAttribute('aria-label',locale==='ja'?'コーパス':'Corpus');
  $('#results').setAttribute('aria-label',locale==='ja'?'検索結果':'Search results');
  $('.search-status').setAttribute('aria-label',locale==='ja'?'今回の検索':'Current run');
  $('#question-actions nav').setAttribute('aria-label',locale==='ja'?'問いのファイル操作':'Question document');
  $('.query').setAttribute('aria-label',locale==='ja'?'研究の問い':'Research question');
  tokenLab.setAttribute('aria-label',locale==='ja'?'トークンの属性':'Token attributes');
  $('#saved-searches').setAttribute('aria-label',locale==='ja'?'保存した検索':'Saved questions');
  updateCorpus();
  updateDraft();
  updateResults();
}

function updateCorpus() {
  const dataset=config?.datasets[$<HTMLSelectElement>('#corpus').value];if(!dataset)return;
  const facts:string[]=[];
  if(dataset.documents!=null)facts.push(`${count(dataset.documents)} ${locale==='ja'?'文書':'documents'}`);
  if(dataset.sentences!=null)facts.push(`${count(dataset.sentences)} ${locale==='ja'?'文':'sentences'}`);
  if(dataset.readiness!=='ready')facts.push(locale==='ja'?(dataset.readiness==='failed'?'コーパスの準備に失敗しました。検索で再試行できます。':'コーパスを準備しています。検索すると準備の完了を待ちます。'):(dataset.readiness==='failed'?'Corpus preparation failed. Search to retry.':'Corpus preparing · runs wait until it is ready.'));
  $('#corpus-meta').textContent=dataset.readiness==='ready'?'':facts.join(' · ');
  $('.corpus-choice').dataset.label=dataset.label;
  $('#corpus').title=facts.join(' · ');
  scheduleWorkbenchLink();
  clearTimeout(configRefresh);
  if(dataset.readiness!=='ready')configRefresh=setTimeout(()=>void refreshConfiguration(),1500);
}
const analysisLink=$<HTMLAnchorElement>('nav.routes a[data-t=incumbentNav]');
type WorkbenchLink={draft:QueryRecipe; base?:string; pending?:Promise<void>};
let workbench:WorkbenchLink|undefined, workbenchTimer:ReturnType<typeof setTimeout>|undefined;

function publishWorkbenchLink(){
  const run=state.current, draft=workbench?.draft;
  const pattern=draft?.pattern??(run&&draft&&run.source===draft.source&&run.dataset===draft.dataset?resultView(run.id).pattern:null);
  const href=workbench?.base;
  if(href){
    setAttributeIfChanged(analysisLink,'href',pattern?href+'#'+new URLSearchParams({pattern}):href);
    analysisLink.removeAttribute('role');
    analysisLink.removeAttribute('tabindex');
  }else{
    setAttributeIfChanged(analysisLink,'tabindex','0');
    setAttributeIfChanged(analysisLink,'role','link');
    analysisLink.removeAttribute('href');
  }
}
function mintWorkbenchLink(target:WorkbenchLink){
  clearTimeout(workbenchTimer);
  return target.pending??=request('api/permalink',{
    method:'POST',headers:{'Content-Type':'application/x-www-form-urlencoded'},body:workbenchLinkRequest(target.draft),
  }).then(payload=>{
    if(target!==workbench)return;
    target.base=workbenchHref(payload)??undefined;
    if(target.base)publishWorkbenchLink();
  }).catch(()=>{}).finally(()=>{target.pending=undefined;});
}
function scheduleWorkbenchLink(draft=draftRecipe()){
  if(workbench&&sameQueryInputs(workbench.draft,draft))return;
  clearTimeout(workbenchTimer);
  const target={draft};
  workbench=target;
  publishWorkbenchLink();
  workbenchTimer=setTimeout(()=>void mintWorkbenchLink(target),250);
}
function showLinkError(){
  $('#error').hidden=false;
  $('#error').textContent=locale==='ja'?'検索を引き継げませんでした。もう一度お試しください。':'Could not open this search in Analysis tools. Try again.';
}
function followWorkbenchLink(event:MouseEvent|KeyboardEvent){
  if(!workbench||workbench.base)return;
  event.preventDefault();
  const target=workbench;
  const newTab=event.ctrlKey||event.metaKey||event.shiftKey||('button' in event&&event.button===1);
  const tab=newTab?window.open('about:blank','_blank'):null;
  if(tab)tab.opener=null;
  void mintWorkbenchLink(target).then(()=>{
    if(target!==workbench){tab?.close();return;}
    if(!target.base||newTab&&!tab){tab?.close();showLinkError();return;}
    (tab??window).location.assign(analysisLink.href);
  });
}
analysisLink.addEventListener('click',followWorkbenchLink);
analysisLink.addEventListener('auxclick',event=>{if(event.button===1)followWorkbenchLink(event);});
analysisLink.addEventListener('keydown',event=>{if(event.key==='Enter')followWorkbenchLink(event);});
const servedCatalog=()=>({source:config.source,fingerprint:config.catalog_fingerprint});
let changedCatalog:string|null=null;
function settleCatalog(){changedCatalog=null;$('#catalog-notice').hidden=true;}
$('#catalog-search').addEventListener('click',()=>{settleCatalog();$('#question-sentence').focus();void search();});
$('#catalog-default').addEventListener('click',()=>{window.history.replaceState(null,'',location.pathname+'#fresh=1');location.reload();});
async function refreshConfiguration(){
  try{config=await questionConfig();}catch{}
  updateCorpus();
}

function showSourceEditor(open:boolean){
  if(!open)stopTrial();
  $('#source-editor').hidden=!open;
  const toggle=$('#toggle-source');
  toggle.setAttribute('aria-expanded',String(open));
  toggle.title=open?(locale==='ja'?'ソースを閉じる':'Hide source'):(locale==='ja'?'ソースを編集':'Edit source');
  toggle.setAttribute('aria-label',toggle.title);
}

function draftFeedback(){
  const current=state.current,source=$<HTMLTextAreaElement>('#source');
  const invalid=source.getAttribute('aria-invalid')==='true';
  $('#draft-note').toggleAttribute('hidden',invalid);
  const failure=patternFailure(current);
  if(failure&&current){
    const stale=current.source!==source.value;
    $('#error').hidden=stale||invalid&&!$('#source-editor').hidden;
    editError.hidden=stale;
    if(!stale&&!invalid)return;
  }else if(current)return;
  $('#status-dot').className=invalid?'status-dot failed':'status-dot';
  $('#status').textContent=invalid?(locale==='ja'?'パターンを修正してから検索してください。':'Fix the pattern error before searching.'):t('ready');
}

function loadRecipe(recipe: QueryRecipe) {
  queryDraft=new QueryDraft(recipe);
  $<HTMLSelectElement>('#corpus').value=recipe.dataset;
  setSource(recipe.source);
  controls.restore(new URLSearchParams({...controls.entries(),metadata:'{}',raw:recipe.where}));
  updateCorpus();
}

function draftRecipe(): QueryRecipe {
  const source = $<HTMLTextAreaElement>('#source').value;
  const where = controls?.where() ?? $<HTMLInputElement>('#where').value;
  return queryDraft.recipe({source,dataset:$<HTMLSelectElement>('#corpus').value,where},state.current,config?.vectors_blake3);
}

function reconcileDraft(): QueryRecipe {
  const draft = draftRecipe();
  if (draft.where) queryDraft.clearLimit('document');
  return draft;
}

function updateDraft(commit: boolean | Event=true) {
  const draft = reconcileDraft();
  if(commit&&trialSource&&!sameQueryInputs(trialSource,draft))stopTrial();
  scheduleWorkbenchLink(draft);
  const names=state.current?.source===draft.source?state.current.definitions:[];
  const definitions=names.length?[]:menuDefinitions();
  setConcordanceText($('#source-label'),draft.pattern??(names.length===1?names[0]:names.length||definitions.length?(locale==='ja'?'すべての定義':'every definition'):(locale==='ja'?'パターンのソース':'pattern source')));
  if(!definitionMenu.hidden)renderDefinitionMenu();
  renderLimits(draft);
  $('#draft-views').hidden=!!draft.overlaps||draft.document!=null||!draft.source.trim()||!!(state.current&&sameQueryInputs(draft,recipeFor(state.current)));
  const previewNames=state.current||draft.pattern?[]:definitions.filter(d=>!d.count_only).map(d=>d.name);
  const preview=$('#definition-preview');
  preview.toggleAttribute('hidden',!previewNames.length);
  setConcordanceText(preview,previewNames.slice(0,4).join(' · ')+(previewNames.length>4?` +${previewNames.length-4}`:''));
  const badge=$('#draft-badge');
  const unchanged=!state.current||sameQueryInputs(draft,recipeFor(state.current));
  badge.toggleAttribute('hidden',unchanged);
  $('#run').toggleAttribute('data-running',unchanged&&state.current?.phase==='running');
  setConcordanceText(badge,state.completed?t('edited'):(locale==='ja'?'変更あり・未検索':'Edited · not searched yet'));
  if(commit){
    draftFeedback();
    updateAddress(draft);
  }
}

function updateAddress(draft?: QueryRecipe){
  if(!config||!controls)return;
  const {target:evidence,follow,behavior}=selection();
  const params: Record<string,string|number>={...questionFields(draft ?? draftRecipe()),behavior};
  if(evidence&&params.source===evidence.source)delete params.source;
  if(evidence&&params.corpus===evidence.dataset){delete params.corpus;delete params.analysis;}
  params.follow=follow?'1':'0';
  if(session.activeId){params.attempt=session.activeId;if(state.completed)params.completed=state.completed.id;}
  const linked=catalogParams(params,servedCatalog());
  if(changedCatalog!==null&&'catalog' in linked)linked.catalog=changedCatalog;
  const url=locationURL(location.href,linked,evidence?.id??null,routes.view);
  if (url !== location.href) window.history.replaceState(null,'',url);
}

const limitChips=document.createElement('div');limitChips.className='scope-chips limit-chips';$('#scope-chips').after(limitChips);
function renderLimits(limit:QueryRecipe){
  const label=$('#scope-label'),dataset=limit.dataset;
  if(limit.document!=null){setConcordanceText(label,documentName(dataset,limit.document));label.toggleAttribute('data-limited',true);}
  else if(label.dataset.limited!==undefined){delete label.dataset.limited;label.textContent=locale==='ja'?'すべての文書':'all documents';}
  const chips=[...(limit.pattern?[['pattern',locale==='ja'?`定義: ${limit.pattern}`:`Definition: ${limit.pattern}`]]:[]),...(limit.document!=null?[['document',locale==='ja'?`文書: ${documentName(dataset,limit.document)}`:`Document: ${documentName(dataset,limit.document)}`]]:[]),...(entryShown(selection().target)?[['entry',locale==='ja'?`用例: ${entryLines!.words.join(' ')}`:`Matches: ${entryLines!.words.join(' ')}`]]:[])];
  const signature=JSON.stringify(chips);if(renderSignatures.get(limitChips)===signature)return;renderSignatures.set(limitChips,signature);
  limitChips.replaceChildren(...chips.map(([kind,text])=>{const button=document.createElement('button');button.type='button';button.className='scope-chip';button.dataset.clearLimit=kind;button.setAttribute('aria-label',kind==='pattern'&&menuDefinitions().some(definition=>definition.count_only)?(locale==='ja'?`${text} を別の定義に変える`:`Choose another definition than ${text}`):locale==='ja'?`${text} の限定を外す`:`Remove the limit ${text}`);button.innerHTML=`${escape(text)}<span aria-hidden="true"> ×</span>`;return button;}));
}
limitChips.addEventListener('click',event=>{
  const field=(event.target as Element).closest<HTMLButtonElement>('[data-clear-limit]')?.dataset.clearLimit;
  if(field==='entry'){leaveEntry();return;}
  if(field==='pattern'&&menuDefinitions().some(definition=>definition.count_only)){openDefinitionMenu();return;}
  if(field!=='pattern'&&field!=='document')return;
  queryDraft.clearLimit(field);
  updateDraft();
});

async function search(event?: Event,derivedFrom?:SectionOrigin,destination?:Destination) {
  event?.preventDefault();
  if(restoreController)return;
  stopTrial();
  controls?.cancelPendingSearch();
  if(changedCatalog!==null)settleCatalog();
  const parent=selection().target;
  const origin=derivedFrom??(sections.runs.size&&parent?{parent:parent.id,view:routes.view,label:locale==='ja'?'前の検索':'previous run'}:undefined);
  if(origin&&parent&&!sections.runs.has(parent.id)){sections.include(parent);saveSections();}
  routes.follow();
  const navigation = routes.begin();
  const occurrence = destination && !('kind' in destination) ? destination : null;
  if(occurrence)queryDraft.restrict($<HTMLTextAreaElement>('#source').value,occurrence.pattern,occurrence.document);
  const recipe = reconcileDraft();
  const scope = scopeLabels(recipe.where);
  state.stopReplay();
  $('#replay-note').hidden=true;
  $<HTMLButtonElement>('#run').disabled = true;
  try {
    const submission = session.submit(recipe);
    $('#cancel').hidden = false;
    const id = await submission;
    if (!id) {
      if (!session.submitting && !session.activeId) {
        const run = state.current;
        if (run?.phase === 'running') state.accept({...run,phase:'cancelled'},false);
        updateResults();
      }
      return;
    }
    const reading=resultView(id);
    reading.recipe=recipe;
    reading.scope=scope;
    if(occurrence)entryRuns.add(id);
    if(destination)routes.defer(navigation,id,destination);
    const initial = state.start(id,recipe);
    if(origin&&parent)sections.include(initial,origin);
    saveSections();
    saveSession('ling-questions-run',id);
    connect(initial);
    updateResults();
    updateAddress();
  } catch(error) {
    state.failedRequest(recipe,errorMessage(error));
    updateResults();
  } finally {
    $<HTMLButtonElement>('#run').disabled=session.submitting;
  }
}

function followRun(initial: RunningSnapshot, publish: (run: RunSnapshot, target?: Destination) => void, signal?: AbortSignal) {
  return session.follow(initial, (snapshot, reset) => {
    if(!state.accept(snapshot,reset))return;
    sections.update(snapshot);
    const target = routes.receive(snapshot);
    if(snapshot.phase==='complete')saveSession('ling-questions-replay',state.recorded.serialize());
    publish(snapshot,target);
  },signal);
}

function connect(initial: RunningSnapshot) {
  void followRun(initial, (snapshot,target) => {
    if (snapshot.phase==='complete') {
      if (target) {
        if ('kind' in target) void navigateView(hrefFor(snapshot,target),true,'replace');
        else void openOccurrence(snapshot,target);
      }
      if (!state.previous && !$('#source-editor').contains(document.activeElement)) {
        showSourceEditor(false);
        $('#edit-source').setAttribute('aria-expanded','false');
      }
      saveSession('ling-questions-completed',snapshot.id);
      saveSections();void refreshConfiguration();
    }
    updateResults();
    updateAddress();
  }).then(terminal => {
    if(!terminal)sections.cancel(initial.id);
  });
}

function createResultPanel(id:string){
  const panel=document.createElement('article');
  panel.id=`search-${id}`;
  panel.className='result-panel';panel.dataset.run=id;
  panel.innerHTML='<ul class="result-notices" hidden></ul><div class="panel-body"><div class="lines-area"><div class="result-modes" hidden><div class="result-layout" role="group"><button type="button" data-layout="works"></button><button type="button" data-layout="kwic"></button><button type="button" data-aggregate="frequencies"></button><button type="button" data-aggregate="compare"></button></div><label class="kwic-sort"><span></span><select><option value="original"></option><option value="left"></option><option value="match"></option><option value="right"></option></select></label><div class="work-controls" hidden><select data-work-order><option value="density"></option><option value="count"></option><option value="corpus"></option></select><label><span class="work-context-label"></span> <input type="number" class="number-span" data-work-context min="0" max="24" step="1" required> <span class="work-context-unit"></span></label><label><input type="checkbox" data-work-overview> <span class="work-overview-label"></span></label></div></div><p class="result-scope"></p><div class="result-reading"><details class="pattern-picker"><summary></summary><p class="pattern-reach"></p><div class="pattern-list"></div></details> <span class="evidence-sentence"></span> <span class="document-scope" hidden></span> <span class="line-controls"><span></span> <input type="search"> <a data-selection download></a></span> <details class="document-nav" aria-label="Documents" hidden><summary class="document-jump"></summary><div class="document-finder" hidden></div><div class="document-choice"></div></details> <span class="result-header"></span> <span class="line-note" role="status" hidden></span></div><p class="match-navigation"></p><div class="kwic-list"></div><nav class="document-pages" aria-label="Match pages" hidden></nav><nav class="work-pages" hidden><a data-view data-work-page="previous"></a><a data-view data-work-page="next"></a><button type="button" data-work-retry hidden></button></nav></div></div><details class="query-tools-detail"><summary></summary><div class="query-tools"><button type="button" data-copy></button><button type="button" data-question></button></div><p class="cli-inputs"></p><pre></pre></details>';
  $('.result-scope',panel).id=`result-scope-${id}`;
  $('.match-navigation',panel).id=`match-navigation-${id}`;
  $<HTMLDetailsElement>('.document-nav',panel).open=false;
  bindResultModes(panel,id);
  for(const button of panel.querySelectorAll<HTMLButtonElement>('[data-aggregate]')){
    button.onclick=()=>void openAggregate(button,recipeFor(runFor(id)),resultView(id).pattern);
  }
  $('.kwic-list',panel).addEventListener('click',event=>{
    if(event.defaultPrevented||event.button!==0||event.metaKey||event.ctrlKey||event.shiftKey||event.altKey)return;
    const row=(event.target as Element).closest<HTMLElement>('.kwic-row');
    if(!row)return;
    if(row.getAttribute('aria-expanded')==='true'&&!tokenLab.hidden){
      event.preventDefault();
      $<HTMLAnchorElement>('#close-token').click();
    }else if(row.dataset.entryLine!=null)void openEntryLine(runFor(id),Number(row.dataset.entryLine));
  });
  $<HTMLInputElement>('.line-controls input',panel).addEventListener('input',e=>{
    const run=runFor(id);
    const reading=resultView(id);
    reading.filter=(e.target as HTMLInputElement).value;
    if (!reading.filter && reading.order==='original') {
      reading.order=undefined;
      documentView(run,reading.pattern??'').clearSort();
    }
    syncResultPage(run);
    routes.show(concordanceFor(run));
    renderLines(panel,run);
    updateDraft();
  });
  $('[data-copy]',panel).addEventListener('click',async e=>{
    const command='ling --json question run question.json';
    try { await navigator.clipboard.writeText(command);(e.target as HTMLElement).textContent=t('copied'); }
    catch {window.prompt(t('copy'),command);}
  });
  $('[data-question]',panel).addEventListener('click',()=>{
    const question=replayQuestion(recipeFor(runFor(id)));
    if(question)downloadQuestion(question,'question.json');
  });
  panels.set(id,panel);
  return panel;
}

function updateResults() {
  if (!config||!controls) return;
  prunePages(id=>!!localRun(id));
  updateDraft(false);
  const current=state.current;
  if(current)selectPattern(current,preferredPattern);
  const grouped=!!current&&byWork(current);
  const {displayed,compared,pinned,preparing}=resultPanels(selection(),{
    replay:state.replaying,sections:sections.runs,inspectionAttached:tokenLab.isConnected,
    pagePending:current?.phase==='complete'&&firstPagePending(current.id,grouped),
  });
  renderStatus(current,pinned,preparing);
  comparison.render(preview??state.completed,locale);
  if(preparing&&current){
    const view=documentView(current,resultView(current.id).pattern??'');
    if(grouped)void view.work.load(updateResults);
    else void view.ensure(controls.state.lines,updateResults);
  }
  for(const id of panels.keys())if(!displayed.has(id))clearSortedView(id);
  for(const run of displayed.values()){
    if(run!==current)selectPattern(run,preferredPattern);
    syncResultPage(run);
  }
  renderPanels(displayed,compared);
}

function runMessage(current:RunSnapshot,pinned:RunSnapshot|null,preparing:boolean){
  if(pinned){
    const label=config.datasets[current.dataset]?.label??current.dataset,other=pinned.dataset!==current.dataset?config.datasets[pinned.dataset]?.label??pinned.dataset:null;
    return locale==='ja'?`${other?`${label} の`:'新しい'}検索が完了しました。開いている用例は${other?` ${other} の`:''}前回の検索結果です。`:`The ${other?`run of ${label}`:'new run'} is complete. The open match is from the previous run${other?` of ${other}`:''}.`;
  }
  if(preparing)return locale==='ja'?'検索完了 · 新しい用例を準備しています…':'Run complete · preparing the new matches…';
  if(current.phase==='complete')return (state.replaying?t('replayed')+' · ':'')+t('completed');
  if(current.phase==='cancelled')return t('stopped');
  if(current.phase==='failed'){
    if(overflowed(current))return state.previous?t('failedKeep'):t('failed');
    return state.previous?t('failedKeep'):t('errorRetry');
  }
  const keeping=!state.replaying&&$<HTMLSelectElement>('#behavior').value==='keep'&&!!state.completed&&state.completed.id!==current.id;
  const total=count(current.received),size=current.definitions.length;
  const progress=size<=1?`${total} ${t('soFar')}`:locale==='ja'
    ?`${count(size)} 定義の合計 ${total} ${t('soFar')}`
    :`${total} ${t('soFar')} across ${count(size)} definitions`;
  return `${t(state.replaying?'replayed':'real')} · ${t('running')} · ${progress}${keeping?' · '+t('keeping'):''}`;
}

function renderRecovery(current:RunSnapshot|null){
  const limited=overflowed(current);
  renderLimitChoices(limited&&current&&current.definitions.length>1?current.definitions:[]);
  const located=current?.phase==='failed'?(current.diagnostics??[]).filter(d=>d.data.stage==='catalog'&&d.data.severity==='error'):[];
  const diagnostic=located[0],line=diagnostic?.data.location?.line;
  const error=$('#error');
  error.toggleAttribute('hidden',!current?.error);
  setConcordanceText(error,located.length?located.map(d=>diagnosticText(d,locale,current?.source)).join('\n'):current?runError(current,t)??'':'');
  $('#retry').toggleAttribute('hidden',!current||current.phase==='running'||current.phase==='complete'||current.error_code==='analysis_changed'||!!diagnostic);
  const vectors=current?.error_code==='vectors_changed';
  currentCorpus.toggleAttribute('hidden',!(current?.phase==='failed'&&(current.error_code==='analysis_changed'||vectors&&config?.vectors_blake3)));
  setConcordanceText(currentCorpus,vectors?(locale==='ja'?'現在の単語ベクトルで検索':'Search with the current word vectors'):t('searchCurrentCorpus'));
  editError.toggleAttribute('hidden',!diagnostic);
  setConcordanceText(editError,line?(locale==='ja'?`${line} 行目のパターンを修正`:`Edit pattern at line ${line}`):(locale==='ja'?'パターンを修正':'Edit pattern'));
  if(diagnostic&&current&&current.source===$<HTMLTextAreaElement>('#source').value&&revealedFailure!==current.id){revealedFailure=current.id;editFailedPattern();}
}

function renderStatus(current:RunSnapshot|null,pinned:RunSnapshot|null,preparing:boolean){
  $('#replay-note').toggleAttribute('hidden',!state.replaying);
  const timeline=$<HTMLInputElement>('#timeline'),last=String(Math.max(0,state.recorded.length-1));
  setAttributeIfChanged(timeline,'max',last);
  const position=state.replayIndex?.toString()??last;
  if(timeline.value!==position)timeline.value=position;
  const cancel=$('#cancel');
  cancel.toggleAttribute('hidden',!session.activeId&&!session.submitting&&!state.replaying&&!restoreController);
  setConcordanceText(cancel,restoreController?(locale==='ja'?'保存した検索の実行を停止':'Stop saved questions'):t(state.replaying?'stopReplay':'stop'));
  $('#replay').toggleAttribute('disabled',!state.recorded.length||!!session.activeId||state.replaying);
  renderRecovery(current);
  setAttributeIfChanged($('#status-dot'),'class','status-dot '+(current?.phase??''));
  if(current){
    setConcordanceText($('#status'),runMessage(current,pinned,preparing));
    const live=$('#live-counts'),name=resultView(current.id).pattern;
    const suffix=current.phase==='running'?` <span>${locale==='ja'?'件（途中）':'so far'}</span>`:locale==='ja'?' 件':'';
    const markup=name!==undefined&&Object.hasOwn(current.counts,name)
      ?`<span>${escape(name)} <strong>${count(current.counts[name])}</strong>${suffix}</span>`:'';
    if(renderSignatures.get(live)!==markup){live.innerHTML=markup;renderSignatures.set(live,markup);}
  }
  draftFeedback();
  $('#show-latest').toggleAttribute('hidden',!pinned);
  updateLatestLink();
  $('.search-status').classList.toggle('has-update',!!pinned);
}

function renderPanels(displayed:ReadonlyMap<string,RunSnapshot>,compared:boolean){
  const current=state.current;
  const shown=[...displayed.values()];
  const lineRuns=shown.filter(run=>!byWork(run)&&!entryShown(run));
  const readingByWork=shown.some(run=>byWork(run)&&!entryShown(run))&&!lineRuns.length;
  document.body.classList.toggle('reading-by-work',readingByWork);
  $<HTMLInputElement>('#context-size').disabled=readingByWork;
  controls.setLineLimit(lineRuns.length>0,lineRuns.some(run=>run.phase!=='complete'||(run.counts[resultView(run.id).pattern??run.definitions[0]??'']??0)>0));
  const root=$('#result-panels');
  root.classList.toggle('comparing',compared);
  for (const [id,panel] of panels) {
    if (!displayed.has(id)) {resultLists.remove(panel);panels.delete(id);}
  }
  for (const [index,run] of shown.entries()) {
    const recipe=recipeFor(run),limited=recipe.document;
    const titled=limited==null?undefined:Object.values(run.rows).find(rows=>rows.length)?.[0];
    if(titled&&limited!=null)documentTitles.set(`${run.dataset}:${limited}`,documentTitle(titled));
    const panel=panels.get(run.id)??createResultPanel(run.id);
    panel.classList.toggle('is-running',run.phase==='running');
    if (root.children[index]!==panel) root.insertBefore(panel,root.children[index]??null);
    const prior=run.id!==current?.id || (run===state.previous && current?.phase==='running');
    const title=prior?t('previous'):t('current');
    const phase=run.phase==='complete'?t('completed'):run.phase==='running'?t('partial'):run.phase==='cancelled'?t('cancelled'):t('failed');
    const reading=resultView(run.id);
    const submitted=reading.scope;
    const conditions=submitted?.where===run.where?submitted.labels[locale]:run.where;
    const scope=`${config.datasets[run.dataset]?.label??run.dataset} · ${limited!=null?documentName(run.dataset,limited):conditions||t('all')}`;
    const identity=`${t('runNumber')} ${run.id} · ${phase} · ${scope}`;
    const headerHTML=`${run.phase==='complete'?`<button type="button" data-pin>${locale==='ja'?'基準に固定':'Pin baseline'}</button>`:''}${compared||prior&&current?.phase!=='running'&&current?.phase!=='complete'?`<span class="evidence-context">${title}</span>`:''}${run.phase==='complete'&&Object.values(run.counts).some(total=>total>0)?`<a href="api/questions/runs/${run.id}/export" aria-label="${locale==='ja'?'全結果を JSONL で保存':'Download all results as JSONL'}" aria-describedby="result-scope-${run.id}" title="${escape(identity)}">${t('download')}</a>`:''}`;
    const header=$('.result-header',panel);
    header.hidden=!headerHTML;
    if(header.title!==identity)header.title=identity;
    if (renderSignatures.get(header)!==headerHTML) {header.innerHTML=headerHTML;renderSignatures.set(header,headerHTML);}
    const pin=header.querySelector<HTMLButtonElement>('[data-pin]');
    if(pin&&run.phase==='complete')pin.onclick=()=>comparison.pin(run,state.completed,locale);
    const scopeRow=$('.result-scope',panel);
    const repeating=prior&&current!==null&&sameQueryInputs(recipe,recipeFor(current))&&
      (current.phase==='running'||current.phase==='complete');
    scopeRow.classList.toggle('visually-hidden',(!prior||repeating)&&!compared&&limited==null&&!run.where&&run.dataset===$<HTMLSelectElement>('#corpus').value);
    setConcordanceText(scopeRow,prior?`${title} · ${scope}`:scope);
    setConcordanceText($('.match-navigation',panel),locale==='ja'?'上下の矢印キーで移動します。':'Use the up and down arrow keys to move between results.');
    const notices=$('.result-notices',panel),noticeSignature=JSON.stringify(run.notices??[]);
    if(renderSignatures.get(notices)!==noticeSignature){
      notices.hidden=!run.notices?.length;
      notices.replaceChildren(...(run.notices??[]).map(text=>{const item=document.createElement('li');item.textContent=text;return item;}));
      renderSignatures.set(notices,noticeSignature);
    }
    renderPatternPicker($<HTMLDetailsElement>('.pattern-picker',panel),run,reading.pattern??'',{
      locale,count,partialLabel:t('partialCount'),
      select(pattern){
        preferredPattern=pattern;
        void navigateView(hrefFor(run,{...defaultView(),layout:resultLayout(run),pattern}),true);
      },
    });
    if(run===state.current&&workbench?.base)publishWorkbenchLink();
    setConcordanceText($('.query-tools-detail summary',panel),t('source'));
    setConcordanceText($('.query-tools-detail pre',panel),run.source);
    const saved = savedRecipe(run.id);
    const canReplay = run.phase !== 'failed' && (run.phase === 'complete' || !!saved)
      && !!(run.contract_run?.selection ?? saved)
      && !!(run.contract_run?.analysis_identity ?? saved?.analysis);
    $('.query-tools',panel).hidden = !canReplay;
    const inputs = $('.cli-inputs',panel);
    inputs.hidden = !canReplay;
    setConcordanceText(inputs,[t('cliCorpus'), ...(recipe.vectors_blake3 ? [t('cliVectors')] : [])].join(' '));
    setConcordanceText($('[data-copy]',panel),t(run.phase==='complete'?'copy':'copyFull'));
    setConcordanceText($('[data-question]',panel),t('savedQuery'));
    renderReading(panel,run);
  }
}

function updateLatestLink(){
  const current=state.current;
  if(current?.phase==='complete')$<HTMLAnchorElement>('#show-latest').setAttribute('href',hrefFor(current,defaultView()));
}

function readingChanged(field: 'context' | 'lines'){
  updateLatestLink();
  for(const [id,panel] of panels){
    const run=runFor(id);
    if(field==='lines')syncResultPage(run);
    renderReading(panel,run);
  }
  if(inspector.current)updateInspectionLinks(inspector.current.run,inspector.current.row);
  updateAddress();
}

function renderReading(panel:HTMLElement,run:RunSnapshot){
  const origin=sections.link(run.id)?.origin;
  if(origin){
    let landmark=panel.querySelector<HTMLElement>('.section-origin');
    if(!landmark){landmark=document.createElement('p');landmark.className='section-origin';panel.prepend(landmark);}
    const parent=sections.runs.get(origin.parent);
    const label=`${locale==='ja'?'派生元':'From'} ${escape(origin.label)}`;
    const markup=`${parent?`<a data-view data-section-origin href="${escape(hrefFor(parent,origin.view))}">${label}</a>`:`<span>${label} · ${locale==='ja'?'結果は未読込':'results unavailable'}</span>`} · <code>${escape(run.source)}</code>${parent&&parent.where!==run.where?` · ${escape(run.where||t('all'))}`:''}`;if(renderSignatures.get(landmark)!==markup){landmark.innerHTML=markup;renderSignatures.set(landmark,markup);}
  }
  renderLines(panel,run);
}

function localRun(id: string) {
  if(preview?.id===id)return preview;
  if(comparison.baseline?.id===id)return comparison.baseline;
  const run=historyRun(state,id);
  if(run)return run;
  const inspected=inspector.current?.run;
  if(inspected?.id===id)return inspected;
  return routes.evidence?.id===id?routes.evidence:sections.runs.get(id);
}

function runFor(id: string): RunSnapshot {
  const run=localRun(id);
  if(!run)throw new Error('This run is no longer displayed.');
  return run;
}


function bindResultModes(panel:HTMLElement,id:string){
  for(const button of panel.querySelectorAll<HTMLButtonElement>('[data-layout]'))button.addEventListener('click',()=>{
    const run=runFor(id),layout=button.dataset.layout as ResultLayout;
    const previous=resultLayout(run);
    if(previous===layout)return;
    resultView(id).layout=previous;preferredLayout=layout;
    const active=inspector.rowFor(id);
    const top=active?tokenLab.getBoundingClientRect().top:null;
    const first:ResultPosition=layout==='works'?{kind:'works',after:-1}:{kind:'sequence',after:-1};
    const parent={...concordanceFor(run,first),scopeDocument:null};
    const location=active?exampleLocation(parent,active):parent;
    void navigateView(hrefFor(run,location),true).then(()=>{
      if(top!=null&&top>=0&&top<innerHeight&&inspector.current?.run.id===id){
        window.scrollBy(0,tokenLab.getBoundingClientRect().top-top);
      }
    });
  });
  $<HTMLSelectElement>('.kwic-sort select',panel).addEventListener('change',event=>{
    const run=runFor(id),value=(event.currentTarget as HTMLSelectElement).value;
    const sort=value==='original'&&!resultView(id).filter?undefined:value as ConcordanceOrder;
    const first:ResultPosition=sort?{kind:'sorted',order:sort,offset:0}:{kind:'sequence',after:-1};
    void navigateView(hrefFor(run,concordanceFor(run,first)),true);
  });
  const context=$<HTMLInputElement>('[data-work-context]',panel);
  scrubNumber(context,()=>{
    if(context.value===''||context.valueAsNumber===preferredWorkContext)return;
    preferredWorkContext=context.valueAsNumber;
    const run=runFor(id);
    if(selection().target?.id===id){
      const row=inspector.rowFor(id);
      routes.show(row
        ?(routes.view.kind==='reader'?readerLocation:exampleLocation)(concordanceFor(run),row)
        :concordanceFor(run));
    }
    readingChanged('context');
  },()=>{
    if(!context.checkValidity()){
      context.value=String(preferredWorkContext);
      context.removeAttribute('aria-invalid');
    }
  });
  for(const control of panel.querySelectorAll('[data-work-overview],[data-work-order]'))control.addEventListener('change',()=>{
    const run=runFor(id),order=$<HTMLSelectElement>('[data-work-order]',panel).value as WorkOrder;
    const first:ResultPosition=$<HTMLInputElement>('[data-work-overview]',panel).checked
      ?{kind:'overview',offset:0,order}:{kind:'works',after:-1,order};
    void navigateView(hrefFor(run,concordanceFor(run,first)),true);
  });
  $('[data-work-retry]',panel).addEventListener('click',()=>{
    const run=runFor(id),pattern=resultView(id).pattern??'';
    void documentView(run,pattern).work.load(refreshResultPage);
    renderLines(panel,run);
  });

}

function renderResultModes(panel:HTMLElement,run:RunSnapshot,grouped:boolean){
  const modes=$('.result-modes',panel);
  modes.hidden=state.replaying||run.phase!=='complete'||entryShown(run);
  setAttributeIfChanged($('.result-layout',modes),'aria-label',locale==='ja'?'結果の表示形式':'Results view');
  for(const button of modes.querySelectorAll<HTMLButtonElement>('[data-layout]')){
    const works=button.dataset.layout==='works';
    setConcordanceText(button,works?(locale==='ja'?'文書別':'By document'):'KWIC');
    setAttributeIfChanged(button,'aria-pressed',String(works===grouped));
  }
  const recipe=recipeFor(run),view=resultView(run.id),docs=documentView(run,view.pattern??'');
  for(const button of modes.querySelectorAll<HTMLButtonElement>('[data-aggregate]')){
    button.hidden=!!recipe.overlaps||recipe.document!=null||!view.pattern||!!view.filter||(!grouped&&(docs.scopeDocument!=null||!!docs.query));
    if(!button.disabled)setConcordanceText(button,t(button.dataset.aggregate==='compare'?'compareNav':'frequencyNav'));
  }
  $('.work-controls',panel).toggleAttribute('hidden',!grouped);
  if(grouped){
    const work=documentView(run,resultView(run.id).pattern??'').work;
    const input=$<HTMLInputElement>('[data-work-context]',panel);
    if(document.activeElement!==input)input.value=String(preferredWorkContext);
    setConcordanceText($('.work-context-label',panel),t('contextLabel'));
    setConcordanceText($('.work-context-unit',panel),t('contextTokens'));
    const order=$<HTMLSelectElement>('[data-work-order]',panel);
    order.setAttribute('aria-label',locale==='ja'?'文書の並び順':'Document order');
    const labels=locale==='ja'?['千語あたりの一致数順','一致数順','コーパス順']:['Most per 1,000 tokens','Most matches','Corpus order'];
    labels.forEach((label,i)=>setConcordanceText(order.options[i],label));
    order.value=work.order;
    $<HTMLInputElement>('[data-work-overview]',panel).checked=work.overview;
    setConcordanceText($('.work-overview-label',panel),locale==='ja'?'各文書1件':'One per document');
  }
  const sort=$('.kwic-sort',modes);
  sort.hidden=grouped;
  $<HTMLSelectElement>('select',sort).value=resultView(run.id).order??'original';
  setConcordanceText($('span',sort),locale==='ja'?'並べ替え':'Sort');
  const orders=locale==='ja'?['出現順','左の文脈','一致箇所','右の文脈']:['Corpus order','Left context','Match','Right context'];
  sort.querySelectorAll('option').forEach((option,index)=>setConcordanceText(option,orders[index]));

}

function syncResultPage(run:RunSnapshot){
  if(entryShown(run)){
    const {analysis,lines}=entryLines!;
    if(!sentences.entry(run.dataset,analysis)){
      void sentences.loadEntry(run.dataset,analysis,lines).then(changed=>{if(changed)updateResults();});
    }
    return;
  }
  if(run.phase!=='complete'||state.replaying)return;
  const {pattern=''}=resultView(run.id);
  const view=documentView(run,pattern);
  if(byWork(run))void view.work.ensure(refreshResultPage);
  else void view.syncLines(controls.state.lines,refreshResultPage);
}

function refreshResultPage(id:string){
  const panel=panels.get(id);
  if(!panel?.isConnected){updateResults();return;}
  const run=runFor(id);
  syncResultPage(run);
  renderLines(panel,run);
}
function loadDocumentPage(panel:HTMLElement,view:DocumentView,target:DocumentTarget){
  const pending=view.load(controls.state.lines,target,refreshResultPage);
  renderLines(panel,runFor(view.id));
  return pending;
}
function retryDocumentPage(panel:HTMLElement,view:DocumentView){
  void view.syncLines(controls.state.lines,refreshResultPage,true);
  renderLines(panel,runFor(view.id));
}

function renderDocumentNavigation(panel: HTMLElement,view: DocumentView, documentHref:(ordinal:number)=>string) {
  const {pattern}=view;
  const wrapper=$('.document-nav',panel),nav=$('.document-choice',wrapper),finder=$('.document-finder',wrapper);
  const {documents_total:total=0,documents_offset:offset=0,documents=[],selected,position}=view.page??{};
  wrapper.toggleAttribute('hidden',view.page!==null&&total<=1&&!view.query&&!view.error);
  if(renderSignatures.get(wrapper)!==pattern){
    renderSignatures.set(wrapper,pattern);
    finder.innerHTML='<input type="search"><button type="button" data-titles="-1"></button><button type="button" data-titles="1"></button><span></span>';
    let timer: ReturnType<typeof setTimeout> | undefined;
    const input=$<HTMLInputElement>('input',finder);
    input.value=view.query;
    input.addEventListener('input',()=>{
      clearTimeout(timer);
      timer=setTimeout(()=>{
        if(!input.isConnected)return;
        view.query=input.value;
        void loadDocumentPage(panel,view,{document:view.page?.document,documentsOffset:0});
      },150);
    });
    for(const button of finder.querySelectorAll<HTMLButtonElement>('[data-titles]')){
      button.addEventListener('click',()=>{
        const page=view.page;
        if(page)void loadDocumentPage(panel,view,{document:page.document,after:page.after,documentsOffset:page.documents_offset+Number(button.dataset.titles)*100});
      });
    }
    nav.innerHTML='<select></select><a data-view data-document-step="-1"></a><a data-view data-document-step="1"></a><span role="status"></span><button type="button" data-document-retry hidden></button>';
    $<HTMLSelectElement>('select',nav).addEventListener('change',event=>{
      const value=(event.target as HTMLSelectElement).value,document=value===''?null:Number(value);
      const run=runFor(view.id);
      void navigateView(hrefFor(run,{...concordanceFor(run),document,scopeDocument:view.scopeDocument!=null?document:null,after:-1}),true);
    });
    $('[data-document-retry]',nav).addEventListener('click',()=>retryDocumentPage(panel,view));
  }
  finder.toggleAttribute('hidden',total<=100&&!view.query);
  labelSearch($('input',finder),locale==='ja'?'題名・著者を検索':'Find a document or author');
  const prev=$('[data-titles="-1"]',finder),next=$('[data-titles="1"]',finder);
  setConcordanceText(prev,locale==='ja'?'前の文書一覧':'Previous titles');
  setConcordanceText(next,locale==='ja'?'次の文書一覧':'Next titles');
  prev.toggleAttribute('disabled',offset===0||view.loading);
  next.toggleAttribute('disabled',offset+100>=total||view.loading);
  setConcordanceText($('span',finder),`${count(total?offset+1:0)}–${count(Math.min(offset+100,total))} / ${count(total)}`);
  const jump=locale==='ja'?'文書へ移動':'Jump to document';
  setConcordanceText($('.document-jump',wrapper),view.page===null?jump:`${jump} · ${count(total)} ${locale==='ja'?'文書':'documents'}`);
  const options=selected&&!documents.some(d=>d.ordinal===selected.ordinal)?[selected,...documents]:documents;
  const select=$<HTMLSelectElement>('select',nav),optionSignature=JSON.stringify([options,locale]);
  if(renderSignatures.get(select)!==optionSignature){
    select.innerHTML=`<option value="">${locale==='ja'?'すべての文書':'All documents'}</option>${options.map(d=>`<option value="${d.ordinal}">${escape(d.title)}${d.author?' · '+escape(d.author):''} (${count(d.matches)})</option>`).join('')}`;
    renderSignatures.set(select,optionSignature);
  }
  setAttributeIfChanged(select,'aria-label',jump);
  const value=String(view.page?.document??'');
  if(select.value!==value)select.value=value;
  for(const link of nav.querySelectorAll<HTMLAnchorElement>('[data-document-step]')){
    const direction=Number(link.dataset.documentStep),target=direction<0?view.page?.previous_document:view.page?.next_document;
    link.toggleAttribute('hidden',view.scopeDocument==null);
    setConcordanceText(link,locale==='ja'?(direction<0?'前の文書':'次の文書'):(direction<0?'Previous document':'Next document'));
    updateNavigationLink(link,target==null?null:documentHref(target),view.loading);
  }
  setConcordanceText($('span',nav),view.error??(view.loading?(locale==='ja'?'読み込み中…':'Loading…'):position!=null?`${position+1} / ${count(total)}`:`${count(total)} ${locale==='ja'?'文書に用例':'matching documents'}`));
  const retry=$('[data-document-retry]',nav);
  retry.toggleAttribute('hidden',!view.error);
  setConcordanceText(retry,locale==='ja'?'もう一度読み込む':'Retry loading documents');
}
function renderPageNavigation(
  panel:HTMLElement,page:Pick<DocumentPage,'previous'|'next'>|null,busy:boolean,error:string|null,
  pageHref:(after:number)=>string,retry:()=>void,
){
  const paging=$('.document-pages',panel);
  if(!paging.children.length)paging.innerHTML='<a data-view data-page-step="-1"></a><a data-view data-page-step="1"></a><button type="button" data-page-retry hidden></button>';
  const {previous,next}=page??{previous:null,next:null};
  paging.toggleAttribute('hidden',!error&&previous==null&&next==null);
  const lines=count(controls.state.lines);
  for(const link of paging.querySelectorAll<HTMLAnchorElement>('[data-page-step]')){
    const direction=Number(link.dataset.pageStep),after=direction<0?previous:next;
    setConcordanceText(link,locale==='ja'?(direction<0?`前の${lines}件`:`次の${lines}件`):(direction<0?`Previous ${lines}`:`Next ${lines}`));
    updateNavigationLink(link,after==null?null:pageHref(after),busy);
  }
  const button=$<HTMLButtonElement>('[data-page-retry]',paging);
  button.toggleAttribute('hidden',!error);
  setConcordanceText(button,locale==='ja'?'用例を再読み込み':'Retry loading matches');
  button.onclick=retry;
}
function labelSearch(input:HTMLInputElement,label:string){
  setAttributeIfChanged(input,'placeholder',label);
  setAttributeIfChanged(input,'aria-label',label);
}
function updateNavigationLink(link:HTMLAnchorElement,href:string|null,busy:boolean){
  if(href)setAttributeIfChanged(link,'href',href);
  else link.removeAttribute('href');
  const disabled=href==null||busy;
  setAttributeIfChanged(link,'aria-disabled',String(disabled));
  setAttributeIfChanged(link,'tabindex',disabled?'-1':'0');
}
const renderSignatures=new WeakMap<HTMLElement,string>();
const concordanceHeadings=new WeakMap<HTMLElement,{title:HTMLElement;author:HTMLElement;count:HTMLElement}>();
function workPosition(row:MatchRecord){
  const location=row.work_location;
  const sentence=location?.sentence??(row.document_sentence_ordinal===undefined?undefined:row.document_sentence_ordinal+1);
  const paragraph=location?.paragraph_start;
  const short=paragraph!==undefined?(locale==='ja'?`段落\u00a0文${count(paragraph)}`:`¶\u00a0s.\u00a0${count(paragraph)}`)
    :sentence===undefined?'':locale==='ja'?`文${count(sentence)}`:`s.\u00a0${count(sentence)}`;
  const long=paragraph!==undefined?(locale==='ja'?`文${count(paragraph)}から始まる段落`:`Paragraph starting at sentence ${count(paragraph)}`)
    :sentence===undefined?'':locale==='ja'?`文${count(sentence)}`:`Sentence ${count(sentence)}`;
  return {chapter:location?.chapter,short,long:[location?.chapter,long].filter(Boolean).join(', ')};
}

function renderWorkLines(panel:HTMLElement,run:RunSnapshot,output:ResultList,pattern:string,work:WorkView){
  const {list,node,desired,mount}=output;
  $('.line-controls',panel).hidden=true;
  $('.document-nav',panel).hidden=true;
  $('.document-pages',panel).hidden=true;
  $('.document-scope',panel).hidden=true;

  const total=run.counts[pattern]??0;
  const {groups:pageGroups=[],start=0,previous,next}=work.page??{};
  const pageCount=pageGroups.reduce((size,group)=>size+group.rows.length,0);
  const works=pageGroups.length;
  const range=pageCount===1?count(start+1):`${count(start+1)}–${count(start+pageCount)}`;
  const workTotal=work.page?.total??works;
  const dispersion=work.page?.dispersion;
  if(dispersion&&workTotal){
    const strip=node('dispersion','div','work-dispersion');
    const {scanned,bins}=dispersion,peak=Math.max(...bins);
    const reach=locale==='ja'?`検索した ${count(scanned)} 文書中 ${count(workTotal)} 文書に一致`
      :`${count(workTotal)} of ${count(scanned)} ${scanned===1?"document":"documents"} matched`;
    const label=node('reach','a','');
    label.dataset.view='';
    label.href=hrefFor(run,concordanceFor(run,{kind:'overview',offset:0,order:work.order}));
    setConcordanceText(label,reach);
    const bars=bins.map((size,i)=>{
      const band=['1','2–4','5–9','10+'][i];
      const item=node(`bin:${i}`,'a','work-bin');
      const unit=locale==='ja'?`${band} 件`:`${band} ${i?'matches':'match'}`;
      if(size){
        const offset=bins.slice(i+1).reduce((sum,n)=>sum+n,0);
        item.href=hrefFor(run,concordanceFor(run,{kind:'overview',offset,order:'count'}));
        item.dataset.view='';
        item.title=locale==='ja'?'この件数から文書を表示':'Jump to the first document in this range';
      }else{item.removeAttribute('href');delete item.dataset.view;}
      item.setAttribute('aria-label',locale==='ja'?`${unit}の文書は ${count(size)} 件`:`${count(size)} ${size===1?'document':'documents'} with ${unit}`);
      const caption=node(`band:${i}`,'span','');
      const bar=node(`bar:${i}`,'span','work-bar');
      const value=node(`value:${i}`,'span','');
      setConcordanceText(caption,band);
      setConcordanceText(value,count(size));
      bar.style.setProperty('--share',`${100*size/peak}%`);
      mount(item,[caption,bar,value]);
      return item;
    });
    const key=node('bin-label','span','');
    setConcordanceText(key,locale==='ja'?'文書別の一致数':'Matches per document');
    mount(strip,[label,key,...bars]);
    desired.push(strip);
  }
  const worksShown=locale==='ja'?`${count(workTotal)} 文書中 ${count(works)} 文書`
    :`${count(works)} of ${count(workTotal)} ${workTotal===1?'document':'documents'}`;
  let summary=locale==='ja'?`全 ${count(total)} 件`:`${count(total)} ${total===1?'match':'matches'}`;
  if(pageCount){
    if(work.overview)summary+=` · ${worksShown}`;
    else summary=locale==='ja'?`${range} / ${count(total)} 件 · ${worksShown}`
      :`${range} of ${count(total)} ${total===1?'match':'matches'} · ${worksShown}`;
  }
  setConcordanceText($('.evidence-sentence',panel),summary);
  const note=$('.line-note',panel);
  setConcordanceText(note,work.error??(work.loading?(locale==='ja'?'用例を読み込んでいます…':'Loading matches…'):''));
  note.toggleAttribute('hidden',!note.textContent);
  setAttributeIfChanged(list,'aria-busy',String(!!work.loading));

  const linkTo=linksFor(run),returnTo=concordanceFor(run);
  const pages=$('.work-pages',panel);
  pages.hidden=previous==null&&next==null&&!work.error;
  pages.setAttribute('aria-label',locale==='ja'?'用例のページ':'Match pages');
  for(const link of pages.querySelectorAll<HTMLAnchorElement>('[data-work-page]')){
    const forward=link.dataset.workPage==='next',after=forward?next:previous;
    link.hidden=after==null;
    if(after!=null)link.href=linkTo({...returnTo,after});
    setConcordanceText(link,locale==='ja'?(forward?'次へ':'前へ'):(forward?'Next':'Previous'));
  }
  const retry=$<HTMLButtonElement>('[data-work-retry]',pages);
  retry.hidden=!work.error;
  setConcordanceText(retry,locale==='ja'?'もう一度読み込む':'Retry loading matches');

  const visible:MatchRecord[]=[];
  let groups=pageGroups;
  const active=inspector.rowFor(run.id)??work.pinned;
  if(active&&!work.find(active.sequence)){
    groups=[...pageGroups];
    const at=groups.findIndex(group=>group.document.ordinal===active.document_ordinal);
    if(at<0)groups.push({
      document:{ordinal:active.document_ordinal,title:documentTitle(active),author:active.source_metadata?.document?.author??'',matches:null},
      edition:'',rows:[active],
    });
    else groups[at]={...groups[at],rows:[...groups[at].rows,active].sort((a,b)=>a.sequence-b.sequence)};
  }
  for(const group of groups){
    const {ordinal,title,author,matches}=group.document;
    const heading=node(`work:${ordinal}`,'div','document-heading');
    heading.dataset.workHeading=String(ordinal);
    const workTitle=node(`work-title:${ordinal}`,'strong','work-heading-title');
    const source=node(`work-source:${ordinal}`,'span','work-source');
    const workCount=node(`work-count:${ordinal}`,'a','document-match-count');
    workCount.dataset.view='';
    workCount.href=linkTo({...defaultView(),layout:'kwic',pattern,scopeDocument:ordinal,document:ordinal});
    setConcordanceText(workTitle,title||documentTitle(group.rows[0]));
    setConcordanceText(source,[author,group.edition].filter(Boolean).join(' · '));
    source.hidden=!source.textContent;
    setConcordanceText(workCount,matches==null?'':count(matches));
    workCount.hidden=matches==null;
    if(dispersion?.max&&matches!=null){
      const rate=group.tokens?count(1000*matches/group.tokens):null;
      const description=locale==='ja'?`${count(matches)} 件${rate?`（千語あたり ${rate} 件）`:''}`
        :`${count(matches)} ${matches===1?'match':'matches'}${rate?` · ${rate} per 1,000 tokens`:''}`;
      workCount.style.setProperty('--share',`${100*Math.log1p(matches)/Math.log1p(dispersion.max)}%`);
      workCount.title=description+(locale==='ja'?' · 対数目盛':' · logarithmic count scale');
      workCount.setAttribute('aria-label',description);
    }
    const authorFilter=node(`author:${ordinal}`,'button','doc-blank');
    authorFilter.type='button';authorFilter.hidden=!author||!controls.canEdit('author')||$<HTMLSelectElement>('#corpus').value!==run.dataset;
    setConcordanceText(authorFilter,author);
    authorFilter.onclick=()=>{rememberQuestion();controls.editField('author',author);};
    if(!authorFilter.hidden){setConcordanceText(source,group.edition);source.hidden=!group.edition;}
    mount(heading,[workCount,workTitle,authorFilter,source]);
    desired.push(heading);
    const flow=node(`work-excerpts:${ordinal}`,'div','work-excerpts');
    const excerpts:HTMLElement[]=[];
    let previousPosition='';
    const passages=workExcerpts(group.rows,preferredWorkContext);
    for(const [index,{hits,after,cutBefore,cutAfter}] of passages.entries()){
      const first=hits[0].row;
      if(index){
        const gap=node(`work-gap:${first.sequence}`,'span','work-gap');
        setConcordanceText(gap,' … ');
        gap.setAttribute('aria-hidden','true');
        excerpts.push(gap);
      }
      const position=workPosition(first);
      const positionText=[position.chapter,position.short].filter(Boolean).join(' · ');
      if(positionText&&positionText!==previousPosition){
        const label=node(`work-position:${first.sequence}`,'span','work-position');
        const chapter=node(`work-chapter:${first.sequence}`,'span','');
        const location=node(`work-location:${first.sequence}`,'span','work-location');
        label.lang=locale;
        setConcordanceText(chapter,position.chapter?(position.short?`${position.chapter} · `:position.chapter):'');
        setConcordanceText(location,position.short);
        mount(label,[chapter,location]);
        label.setAttribute('aria-hidden','true');
        excerpts.push(label);
      }
      previousPosition=positionText;
      if(!index&&cutBefore){
        const gap=node(`work-start:${first.sequence}`,'span','work-gap');
        setConcordanceText(gap,'… ');
        gap.setAttribute('aria-hidden','true');
        excerpts.push(gap);
      }
      let expanded=false;
      for(const {row,before,text} of hits){
        const sequence=row.sequence;
        const context=node(`work-before:${sequence}`,'span','work-context');
        context.lang=corpusLang(run.dataset);
        setConcordanceText(context,before);
        excerpts.push(context);
        const link=node(`work-hit:${sequence}`,'a','kwic-row');
        const mark=node(`work-mark:${sequence}`,'mark','');
        const omitted=row.preview_omitted===true;
        const omittedText=locale==='ja'?'用例の全文は JSONL で確認できます':'Full match in JSONL download';
        mark.lang=omitted?locale:corpusLang(run.dataset);
        setConcordanceText(mark,omitted?omittedText:text||'+');
        mount(link,[mark]);
        link.dataset.sequence=String(sequence);
        link.toggleAttribute('data-view',!omitted);
        link.classList.toggle('work-overlap',!omitted&&!text);
        if(omitted){link.removeAttribute('href');link.setAttribute('aria-disabled','true');}
        else{
          const href=linkTo(exampleLocation(returnTo,row));
          setAttributeIfChanged(link,'href',href);
          link.removeAttribute('aria-disabled');
        }
        const overlap=locale==='ja'?'重なる用例':'Overlapping match';
        const label=[title||documentTitle(row),workPosition(row).long,omitted?omittedText:row.surface,
          !text&&!omitted?overlap:'',
        ].filter(Boolean).join(', ');
        if(link.getAttribute('aria-label')!==label)link.setAttribute('aria-label',label);
        if(output.markMatch(link,sequence))expanded=true;
        excerpts.push(link);
        visible.push(row);
      }
      const tail=node(`work-after:${first.sequence}`,'span','work-context');
      tail.lang=corpusLang(run.dataset);
      setConcordanceText(tail,after);
      excerpts.push(tail);
      if(index===passages.length-1&&cutAfter){
        const gap=node(`work-end:${first.sequence}`,'span','work-gap');
        setConcordanceText(gap,' …');
        gap.setAttribute('aria-hidden','true');
        excerpts.push(gap);
      }
      if(expanded)output.appendInspection(excerpts);
    }
    mount(flow,excerpts);
    desired.push(flow);
    if(inspectionFailure?.runId===run.id){
      const failed=group.rows.find(row=>row.sequence===inspectionFailure?.sequence);
      if(failed){
        const link=node(`work-hit:${failed.sequence}`,'a','kwic-row');
        desired.push(analysisError(node(`error:${failed.sequence}`,'p','line-note analysis-error'),run,failed,link,inspectionFailure.message));
      }
    }
  }
  if(work.page&&!visible.length&&!work.error){
    const empty=node('work-empty','p','line-note');
    setConcordanceText(empty,t('noMatches'));
    desired.push(empty);
  }
  workRows.set(panel,visible);
}

function analysisError(notice:HTMLElement,run:RunSnapshot,row:MatchRecord,link:HTMLElement,message:string){
  notice.setAttribute('role','alert');
  const signature=locale+message;
  if(renderSignatures.get(notice)!==signature){
    const retry=document.createElement('button');
    retry.type='button';
    retry.textContent=locale==='ja'?'分析を再読み込み':'Retry analysis';
    retry.addEventListener('click',()=>void inspect(run,row,link));
    notice.replaceChildren(document.createTextNode((locale==='ja'?'分析を読み込めませんでした。':'Could not load analysis. ')+message+' '),retry);
    renderSignatures.set(notice,signature);
  }
  return notice;
}
function renderLines(panel: HTMLElement,run: RunSnapshot | undefined) {
  if (!run) return;
  const entry=entryShown(run),grouped=!entry&&byWork(run);
  const list=$('.kwic-list',panel);
  panel.classList.toggle('listing-entry',entry);
  panel.classList.toggle('work-results',grouped);
  list.classList.toggle('work-sample-list',grouped);
  renderResultModes(panel,run,grouped);
  if(!grouped)$('.work-pages',panel).toggleAttribute('hidden',true);
  const active=inspector.rowFor(run.id);
  const selected=entry?(entryActive()?entryLines!.at:undefined):active?.sequence;
  const output=resultLists.begin(list,selected);
  if(entry){
    $('.document-pages',panel).toggleAttribute('hidden',true);
    renderEntryList(panel,run,output);
  }else if(grouped){
    const pattern=resultView(run.id).pattern??'';
    renderWorkLines(panel,run,output,pattern,documentView(run,pattern).work);
  }else renderConcordance(panel,run,output);
  output.finish();
  if(grouped&&active)renderExampleSteps();
}

function renderConcordance(panel:HTMLElement,run:RunSnapshot,output:ResultList){
  const {node,desired,list}=output;
  const reading=resultView(run.id),pattern=reading.pattern??'',view=documentView(run,pattern);
  const paged=run.phase==='complete'&&!state.replaying;
  const {order,sorted,page,busy,error,rows:allRows}=view.lines(run,paged);
  const linkTo=linksFor(run),returnTo=concordanceFor(run);
  if(paged&&!sorted){
    renderDocumentNavigation(panel,view,target=>linkTo({...returnTo,scopeDocument:target,document:target,after:-1}));
  }else $('.document-nav',panel).toggleAttribute('hidden',true);
  if(paged){
    renderPageNavigation(panel,page,busy,error,after=>linkTo({...returnTo,after}),()=>retryDocumentPage(panel,view));
  }else $('.document-pages',panel).toggleAttribute('hidden',true);
  $('.line-controls',panel).hidden=false;
  const filter=reading.filter,limit=controls.state.lines,context=controls.state.context;
  const landmarks=new Map(view.page?.landmarks.map(document=>[document.ordinal,document]));
  const {indices,shownCounts} = selectLines(allRows,paged?'':filter,limit);
  const total=page?.matches_total??run.counts[pattern]??0;
  const shownLines=Math.min(allRows.length,limit),start=page?.start??0;
  {
    const download=$<HTMLAnchorElement>('[data-selection]',panel);
    download.hidden=!paged || busy || !!error || !total;
    if(!download.hidden){
      const params=new URLSearchParams({pattern,order:order??'original',q:filter});
      if(view.scopeDocument!=null)params.set('document',String(view.scopeDocument));
      download.href='api/questions/runs/'+run.id+'/export?'+params;
      setConcordanceText(download,locale==='ja'?'選択分のJSONL':'Selection JSONL');
    }
    const input=$<HTMLInputElement>('.line-controls input',panel),hint=paged?(locale==='ja'?'すべての用例を絞り込む':'Filter all concordance lines'):locale==='ja'?`表示中の${count(shownLines)}件から絞り込む`:`Filter the ${count(shownLines)} lines shown`;
    labelSearch(input,hint);
    const range=busy&&!indices.length?(locale==='ja'?`全 ${count(total)} 件`:`${count(total)} total matches`)
      :paged
      ? filter&&!total?(locale==='ja'?'該当する用例はありません':'0 matching lines')
      :!indices.length?'':(locale==='ja'?`${count(start+1)}–${count(start+indices.length)} 件を表示。`:`Reading ${count(indices.length?start+1:0)}–${count(start+indices.length)}.`)
      : locale==='ja'?`${count(total)} 件が見つかりました · ${count(indices.length)} 件を表示`:`${count(indices.length)} shown · ${count(total)} found`;
    setConcordanceText($('.line-controls span',panel),range);
  }
  const matchingDocuments=page?(view.scopeDocument!=null?(total?1:0):sorted||view.query?null:view.page?.documents_total??null):null;
  setConcordanceText($('.evidence-sentence',panel),run.phase!=='complete'&&!state.replaying?(run.definitions.length>1?(locale==='ja'?`${pattern}：途中までに ${count(total)} 件。`:`${pattern}: ${count(total)} ${total===1?'match':'matches'} so far.`):(locale==='ja'?`途中までに ${count(total)} 件。`:`${count(total)} ${total===1?'match':'matches'} so far.`)):locale==='ja'?`${count(total)} 件${matchingDocuments==null?'':` · ${count(matchingDocuments)} 文書`}。`:`${count(total)} ${total===1?'match':'matches'}${matchingDocuments==null?'':` in ${count(matchingDocuments)} ${matchingDocuments===1?'document':'documents'}`}.`);
  const scope=$('.document-scope',panel);
  scope.toggleAttribute('hidden',view.scopeDocument==null);
  if(!scope.hidden){
    const markup=`<a data-view href="${escape(linkTo({...returnTo,scopeDocument:null,document:null,after:order?0:view.returnAfter}))}">${locale==='ja'?'すべての文書に戻る':'Return to all documents'}</a>`;
    if(renderSignatures.get(scope)!==markup){scope.innerHTML=markup;renderSignatures.set(scope,markup);}
  }
  const note=$('.line-note',panel);setAttributeIfChanged(note,'role','status');
  setConcordanceText(note,sorted
    ?error?(locale==='ja'?`用例を読み込めませんでした。${error}`:`Matches could not be loaded. ${error}`)
      :busy?(locale==='ja'?'用例を並べ替えています…':'Sorting matches…'):''
    :view.loading&&(!indices.length||view.page!==null)?(locale==='ja'?'用例を読み込んでいます…':'Loading matches…'):view.loading?'':view.error?(locale==='ja'?`用例を読み込めませんでした。${view.error}`:`Matches could not be loaded. ${view.error}`):run.phase==='running'?t('notTotal'):'');
  note.toggleAttribute('hidden',!note.textContent);
  setAttributeIfChanged(list,'aria-busy',String(busy));
  const hrefScope=linkTo(returnTo);
  let previousDocument:number|undefined;
  for(const index of indices){
    const row=allRows[index];
    if(!sorted&&previousDocument!==row.document_ordinal){
      const ordinal=row.document_ordinal;
      const heading=node(`document:${ordinal}:`,'div','document-heading');
      const landmark=landmarks.get(ordinal);
      const shown=shownCounts.get(ordinal)??0;
      let content=concordanceHeadings.get(heading);
      if(!content){
        const title=document.createElement('a');
        title.dataset.view='';
        const author=document.createElement('span'),count=document.createElement('span');
        count.className='document-match-count';
        heading.append(title,author,count);
        content={title,author,count};
        concordanceHeadings.set(heading,content);
      }
      if(content.title instanceof HTMLAnchorElement){
        const href=linkTo({...returnTo,layout:'kwic',scopeDocument:ordinal,returnAfter:view.scopeDocument==null?view.page?.after??-1:view.returnAfter,document:ordinal,after:-1});
        setAttributeIfChanged(content.title,'href',href);
      }
      setConcordanceText(content.title,landmark?.title||documentTitle(row));
      const source=landmark?.author||row.source_metadata?.document?.author||'';
      content.author.toggleAttribute('hidden',!source);
      setConcordanceText(content.author,source);
      setConcordanceText(content.count,landmark?count(landmark.matches)+(locale==='ja'?' 件':landmark.matches===1?' match':' matches'):count(shown)+(locale==='ja'?' 件を表示':' shown'));
      desired.push(heading);previousDocument=row.document_ordinal;
    }
    const link=node(`match:${row.sequence}`,'a','kwic-row');
    if(!link.hasAttribute('data-sequence'))link.dataset.sequence=String(row.sequence);
    const omitted=row.preview_omitted===true;
    link.toggleAttribute('data-view',!omitted);
    if(omitted)link.setAttribute('aria-disabled','true');else link.removeAttribute('aria-disabled');
    const matchText=omitted?(locale==='ja'?'用例の全文は JSONL で確認できます':'Full match in JSONL download'):row.surface;
    const ordinal=start+index+1;
    const rowTitle=sorted?documentTitle(row):'';if(link.title!==rowTitle)link.title=rowTitle;
    const content=lineContent(link);
    content.number.title=locale==='ja'?'左右にドラッグして文脈の長さを調整':'Drag to change context width';
    const rowChanged=content.row!==row;
    if(rowChanged||content.hrefScope!==hrefScope){
      if(omitted)link.removeAttribute('href');else link.href=linkTo(exampleLocation(returnTo,row));
      content.hrefScope=hrefScope;
    }
    if(rowChanged||content.ordinal!==ordinal||omitted){
      link.setAttribute('aria-label',`${documentTitle(row)}, ${ordinal}: ${omitted?matchText:lineText(row)}`);
      setConcordanceText(content.number,String(ordinal));
      content.ordinal=ordinal;
    }
    if(rowChanged||content.context!==context||omitted){
      const lang=corpusLang(run.dataset);
      const left=context?(row.left_context??[]).slice(-context):[],right=(row.right_context??[]).slice(0,context);
      const bound=boundOutside(row,row.span.start-left.length,row.span.end+right.length);
      writeLine(content,{left,hit:matchText,right,bound},lang,omitted?locale:lang);
      content.row=row;content.context=context;
    }
    const failure=inspectionFailure?.runId===run.id&&inspectionFailure.sequence===row.sequence
      ?analysisError(node(`error:${row.sequence}`,'p','line-note analysis-error'),run,row,link,inspectionFailure.message)
      :undefined;
    output.appendRow(link,row.sequence,failure);
  }
  if(!indices.length&&(!sorted||!busy&&!error)){const empty=node('empty','p','line-note');if(filter)filterEmpty(empty,run,pattern,filter,shownLines);else{renderSignatures.delete(empty);empty.textContent=t(run.phase==='complete'?'noMatches':'noLines');}desired.push(empty);}
}

function renderEntryList(panel:HTMLElement,run:RunSnapshot,output:ResultList){
  const {list,node,desired}=output;
  const entry=entryLines!,pattern=entry.pattern,context=controls.state.context;
  const listed = sentences.entry(run.dataset,entry.analysis);
  const works=entry.works??new Set(entry.lines.map(line=>line.document)).size,name=entry.words.join('');
  $('.evidence-sentence',panel).textContent=locale==='ja'?`${name} · ${count(entry.total)} 件 · ${count(works)} 文書。`:`${name} · ${count(entry.total)} ${entry.total===1?'match':'matches'} in ${count(works)} ${works===1?'document':'documents'}.`;
  const note=$('.line-note',panel);
  note.textContent=entry.lines.length<entry.total?(locale==='ja'?`頻度表に並んだ最初の ${count(entry.lines.length)} 件です。`:`The first ${count(entry.lines.length)} lines listed in Frequencies.`):'';note.toggleAttribute('hidden',!note.textContent);
  let exit=panel.querySelector<HTMLButtonElement>('.entry-exit');
  if(!exit){exit=document.createElement('button');exit.type='button';exit.className='entry-exit';exit.addEventListener('click',leaveEntry);$('.evidence-sentence',panel).after(exit);}
  const limited=recipeFor(run).document,total=count(run.counts[pattern]??0);
  exit.hidden=run.phase!=='complete';
  exit.textContent=limited!=null?(locale==='ja'?`${documentName(run.dataset,limited)}の${pattern}をすべて表示（${total} 件）`:`Show all ${total} ${pattern} matches in ${documentName(run.dataset,limited)}`):(locale==='ja'?`${pattern}の結果をすべて表示（${total} 件）`:`Show all ${total} ${pattern} matches`);
  entry.lines.forEach((line,index)=>{
    const title=entry.names?.[line.document]??documentName(run.dataset,line.document);
    if(index===0||entry.lines[index-1].document!==line.document){
      const heading=node(`entry-document:${index}`,'div','document-heading'),signature=title;
      if(renderSignatures.get(heading)!==signature){heading.replaceChildren(Object.assign(document.createElement('span'),{className:'entry-document',textContent:title}));renderSignatures.set(heading,signature);}
      desired.push(heading);
    }
    const row=node(`entry:${index}`,'button','kwic-row entry-row');row.type='button';row.dataset.entryLine=String(index);
    const texts=listed?.get(line.sentence);
    const failure = texts instanceof AnalysisChanged ? t('occurrenceChanged') : texts instanceof Error ? texts.message : null;
    const data = texts instanceof Error ? null : texts;
    const signature=JSON.stringify([locale,context,data?0:failure??null,title]);
    if(renderSignatures.get(row)!==signature){
      const read = data ? entryContext(data.tokens,line,context) : null;
      const content=lineContent(row);
      const lang=corpusLang(run.dataset);
      setConcordanceText(content.number,String(index+1));
      if(read){
        writeLine(content,read,lang);
        row.setAttribute('aria-label',`${title}, ${index+1}: ${read.text}`);
      }else{
        content.left.parentElement!.lang=lang;
        content.hit.lang=lang;
        content.right.lang=locale;
        content.left.replaceChildren();
        content.hit.replaceChildren();
        setConcordanceText(content.right,failure!=null?(locale==='ja'?`文を読み込めませんでした。${failure}`:`Could not load the sentence. ${failure}`):(locale==='ja'?'読み込んでいます…':'Loading…'));
        row.setAttribute('aria-label',`${title}, ${index+1}`);
      }
      renderSignatures.set(row,signature);
    }
    output.appendRow(row,index);
  });
  list.setAttribute('aria-busy','false');
}
function leaveEntry(){
  routes.begin();
  entryLines=null;
  sentences.clearEntry();
  for(const exit of document.querySelectorAll<HTMLElement>('.entry-exit'))exit.remove();
  renderExampleSteps();updateDraft();updateResults();
  const open=inspector.current;if(!open){$('#results').focus({preventScroll:true});return;}
  const panel=panels.get(open.run.id),view=documentView(open.run,open.row.pattern);
  if(panel&&!view.page?.rows.some(row=>row.sequence===open.row.sequence))void loadDocumentPage(panel,view,{document:open.row.document_ordinal,after:open.row.sequence-1});
  $('#token-origin').focus({preventScroll:true});
}

for(const button of document.querySelectorAll<HTMLButtonElement>('#draft-views button')){
  button.onclick=()=>{const draft=draftRecipe();void openAggregate(button,draft,draft.pattern);};
}

let aggregateRequest:AbortController|undefined;
async function openAggregate(button:HTMLButtonElement,recipe:QueryRecipe,pattern?:string|null){
  const {dataset:corpus,source,where,analysis,vectors_blake3}=recipe;
  if(recipe.document!=null||recipe.overlaps)return;
  aggregateRequest?.abort();
  const {signal}=aggregateRequest=new AbortController();
  const label=button.textContent;
  button.disabled=true;
  button.textContent=locale==='ja'?'集計中…':'Counting…';
  try{
    if(!frequencyPairs)await loadFrequencyPairs();
    if(signal.aborted)return;
    let params=tableAddress(frequencyPairs,recipe,pattern??null,'',config.vectors_blake3);
    if(!params){
      const {catalog}=await request<{catalog:string}>('api/frequency/build',{
        signal,method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({corpus,source,analysis,vectors_blake3})
      });
      params=new URLSearchParams({corpus,catalog});
      if(pattern)params.set('pattern',pattern);
      if(where)params.set('where',where);
    }
    if(button.isConnected&&!signal.aborted&&(button.closest('.result-panel')||sameQueryInputs(draftRecipe(),recipe)))location.assign(`${button.dataset.aggregate}#${params}`);
  }catch(error){
    if(!signal.aborted)$('#status').textContent=errorMessage(error);
  }finally{
    button.disabled=false;
    button.textContent=label;
  }
}

let frequencyPairs:TableMeta['pairs']|null|undefined;
function loadFrequencyPairs(){frequencyPairs=null;return request<TableMeta>('api/frequency/meta').then(meta=>{frequencyPairs=meta.pairs??[];},()=>{frequencyPairs=[];});}
function filterEmpty(element:HTMLElement,run:RunSnapshot,pattern:string,filter:string,shown:number){
  if(frequencyPairs===undefined)void loadFrequencyPairs().then(()=>updateResults());
  const view=documentView(run,pattern);
  const params=view.scopeDocument==null&&!view.query?tableAddress(frequencyPairs,recipeFor(run),pattern,filter,config.vectors_blake3):undefined;
  const signature=JSON.stringify([locale,run.id,pattern,filter,shown,params?.toString()]);if(renderSignatures.get(element)===signature)return;renderSignatures.set(element,signature);
  const complete=run.phase==='complete'&&!state.replaying;
  element.textContent=complete?(locale==='ja'?`「${filter}」を含む用例はありません。`:`No concordance lines contain “${filter}”.`):locale==='ja'?`表示中の${count(shown)}件に「${filter}」を含む用例はありません。`:`None of the ${count(shown)} lines shown contain “${filter}”.`;
  if(params){
    const link=document.createElement('a');link.href=`frequencies#${params}`;
    link.textContent=locale==='ja'?`頻度表で「${filter}」を含む${pattern}を数える`:`Count ${pattern} entries containing “${filter}” in Frequencies`;
    element.append(' ',link);
  }else if(!complete)element.append(locale==='ja'?' 絞り込みは表示中の用例だけを対象にします。コーパス全体で探すには、パターンを変えて検索してください。':' The filter searches only these lines. To search the whole corpus, change the pattern and search again.');
}

function updateInspectionLinks(run:RunSnapshot,row:MatchRecord){
  const linkTo=linksFor(run),returnTo=concordanceFor(run);
  const reader=readerLocation(returnTo,row);
  $<HTMLAnchorElement>('#document').href=linkTo(reader);
  $<HTMLAnchorElement>('#close-token').href=linkTo(returnTo);
  $<HTMLAnchorElement>('#close-inspector').href=linkTo(routes.view.kind==='reader'?routes.view.returnTo:reader.returnTo);
}

async function inspect(run: RunSnapshot,row: MatchRecord,button: HTMLElement,navigation=routes.begin()) {
  if(row.preview_omitted)return;
  inspectionFailure=null;
  button.setAttribute('aria-busy','true');
  try {
    const analysis = run.contract_run!.analysis_identity;
    const data = await sentences.read(run.dataset,analysis,row.corpus_sentence_ordinal);
    if(navigation.aborted)return;
    inspector.show(run,row,data);
    documentReader.showSource(row);
    renderExampleSteps();
    updateInspectionLinks(run,row);
    const panel=panels.get(run.id);if(panel)renderLines(panel,run);
  } catch(error){if(!navigation.aborted){inspectionFailure={runId:run.id,sequence:row.sequence,message:errorMessage(error)};const panel=panels.get(run.id);if(panel)renderLines(panel,run);}}
  finally{button.removeAttribute('aria-busy');}
}

function adjacentExample(rows:readonly MatchRecord[],sequence:number,step:number):MatchRecord|undefined {
  const at=rows.findIndex(row=>row.sequence===sequence);
  return step<0?rows.slice(0,Math.max(0,at)).findLast(row=>!row.preview_omitted)
    :rows.slice(at+1).find(row=>!row.preview_omitted);
}

function renderExampleSteps(){
  if(!inspector.current)return;
  const {run,row}=inspector.current,previous=$<HTMLButtonElement>('[data-example-step="-1"]',exampleSteps),next=$<HTMLButtonElement>('[data-example-step="1"]',exampleSteps);
  if(entryActive()){
    const {at,lines,total,words}=entryLines!;
    previous.disabled=at<=0;next.disabled=at>=lines.length-1;
    $('#token-origin').textContent=`${words.join('')} · ${count(at+1)} / ${count(total)} · ${documentTitle(row)}`;
    return;
  }
  const panel=panels.get(run.id),samples=panel&&byWork(run)?workRows.get(panel):undefined;
  if(samples){
    previous.disabled=!adjacentExample(samples,row.sequence,-1);next.disabled=!adjacentExample(samples,row.sequence,1);
    $('#token-origin').textContent=[documentTitle(row),workPosition(row).long].filter(Boolean).join(' · ');
    return;
  }
  const page=documentView(run,row.pattern).examplePage;
  const rows=page?.rows??[],position=rows.findIndex(value=>value.sequence===row.sequence);
  previous.disabled=!adjacentExample(rows,row.sequence,-1)&&page?.previous==null;
  next.disabled=!adjacentExample(rows,row.sequence,1)&&page?.next==null;
  $('#token-origin').textContent=`${documentTitle(row)} · ${count(position<0?row.sequence+1:(page?.start??0)+position+1)}`;
}
async function openEntryLine(run:RunSnapshot,at:number){
  const target=entryLine(at),limited=recipeFor(run).document;
  if(limited==null||limited===target.document)return openOccurrence(run,target,at);
  entryLines={...entryLines!,at};
  await search(undefined,undefined,target);
}
for(const control of exampleSteps.querySelectorAll<HTMLButtonElement>('button'))control.addEventListener('click',async()=>{
  const origin=inspector.current;if(!origin)return;
  const {run,row}=origin,step=Number(control.dataset.exampleStep);
  const {signal}=routes,top=control.getBoundingClientRect().top,hadFocus=document.activeElement===control;
  const keepPosition=()=>window.scrollBy(0,control.getBoundingClientRect().top-top);
  let successor:number|null=null;
  control.disabled=true;
  try{
    if(entryActive()){
      const at=entryLines!.at+step;
      await openEntryLine(run,at);
      if(entryActive()&&entryLines?.at===at)keepPosition();
      return;
    }
    const view=documentView(run,row.pattern);
    const panel=panels.get(run.id),samples=panel&&byWork(run)?workRows.get(panel):undefined;
    const current=()=>!signal.aborted&&inspector.current===origin;
    const rows=samples??view.examplePage?.rows??[];
    let next=adjacentExample(rows,row.sequence,step);
    const crossing=!next&&!samples;
    if(crossing)next=await view.stepAcrossPage(step,current);
    if(!next||!current())return;
    const parent=concordanceFor(run);
    const returnTo=crossing?{...parent,document:view.examplePage?.document??null}:parent;
    successor=next.sequence;
    await navigateView(hrefFor(run,exampleLocation(returnTo,next)),true);
    if(inspector.rowFor(run.id)?.sequence===next.sequence)keepPosition();
  }catch(error){if(!signal.aborted&&inspector.current===origin){const notice=document.createElement('p');notice.className='error';notice.setAttribute('role','alert');notice.textContent=errorMessage(error);$('header',tokenLab).after(notice);}}
  finally{
    if(inspector.current===origin)renderExampleSteps();
    if(hadFocus&&document.activeElement===document.body&&(inspector.current===origin||inspector.current?.run.id===run.id&&inspector.current.row.sequence===successor)){const target=control.disabled?exampleSteps.querySelector<HTMLButtonElement>('button:not(:disabled)'):control;(target??inspector.focusedSentence).focus({preventScroll:true});}
  }
});
async function openOccurrence(run:RunSnapshot,target:OccurrenceTarget,at?:number):Promise<void>{
  const navigation=routes.begin();
  try{
    const query=new URLSearchParams({pattern:target.pattern,sentence:String(target.sentence),roles:JSON.stringify(target.roles),analysis:target.analysis,fingerprint:target.fingerprint});
    const found=await request<{document:number;sequence:number}>(`api/questions/runs/${run.id}/occurrence?${query}`, {signal: navigation});
    if(navigation.aborted)return;
    if(at!=null&&entryLines)entryLines={...entryLines,at};
    await navigateView(hrefFor(run,{kind:'example',pattern:target.pattern,document:found.document,sequence:found.sequence,returnTo:{...defaultView(),pattern:target.pattern}}),true,'replace',navigation);
    if(navigation.aborted)return;
    if(inspector.current&&!tokenLab.contains(document.activeElement)){const heading=$('#token-origin');heading.tabIndex=-1;heading.focus({preventScroll:true});tokenLab.scrollIntoView({block:'nearest'});}
  }catch(error){
    if(navigation.aborted)return;
    const detail=error instanceof ServiceError&&error.status===404?t('occurrenceNotFound'):error instanceof ServiceError&&error.status===409&&/frequency table/.test(error.message)?t('occurrenceChanged'):errorMessage(error);
    $('#error').hidden=false;$('#error').textContent=`${t('occurrenceMissing')} ${detail}`;
  }
}
const siteHelp=$<HTMLDialogElement>('#site-help');
$('[data-site-help-open]').addEventListener('click',event=>{
  if(event.ctrlKey||event.metaKey||event.shiftKey||event.altKey)return;
  event.preventDefault();
  siteHelp.showModal();
  void localizeFragment(siteHelp,()=>locale).catch(()=>{});
});
siteHelp.addEventListener('click',event=>{
  const link=(event.target as Element).closest<HTMLAnchorElement>('a[href^="#"]');
  if(!link)return;
  event.preventDefault();
  const heading=document.getElementById(link.hash.slice(1));
  if(heading){heading.tabIndex=-1;heading.focus({preventScroll:true});heading.scrollIntoView();}
});

function downloadQuestion(question: Record<string,unknown>, filename: string) {
  const url=URL.createObjectURL(new Blob([JSON.stringify(question,null,2)],{type:'application/json'}));
  const link=document.createElement('a');link.href=url;link.download=filename;link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
}
function questionFields({dataset, analysis, where: _where, ...query}: QueryRecipe){
  return {
    ...query, corpus:dataset, analysis:analysis??config.datasets[dataset].analysis_identity??'',
    ...(sections.runs.size&&state.current?{attempt:state.current.id}:{}),
    ...controls.entries(),
    ...(keptPresentation!==null?{presentation:keptPresentation}:{}),
  };
}
function questionDocument(): SavedQuestion {
  const draft = draftRecipe();
  return {
    format:'lingrep.question/v1',question:'',...questionFields(draft),
    evidence:selection().target?.id??'',view:JSON.stringify(routes.view),
    sections:sections.serialize(),where:draft.where,
  };
}
function questionOpenParams(doc: SavedQuestion):URLSearchParams {
  questionSettings(new URLSearchParams(Object.entries(doc).map(([key,value])=>[key,String(value)])));
  const links=parseSections(typeof doc.sections==='string'?doc.sections:null);
  const dataset=Object.entries(config.datasets).find(([,value])=>value.analysis_identity===doc.analysis)?.[0]??(doc.corpus||$<HTMLSelectElement>('#corpus').value||Object.keys(config.datasets)[0]);
  const {question: _question,...settings}=doc;
  return new URLSearchParams({...settings,corpus:dataset,fresh:'1',run:doc.evidence||links.length?'0':'1'});
}
function openQuestion(doc: SavedQuestion) {
  const url=new URL(location.href);url.hash=questionOpenParams(doc).toString();
  window.open(url.href,'_blank','noopener');
}
$('#remix').addEventListener('click',()=>openQuestion(questionDocument()));
$('#save-question').addEventListener('click',()=>downloadQuestion(questionFile(questionDocument()),'question.lingview.json'));
$('#open-question').addEventListener('change',async event=>{try{const file=(event.target as HTMLInputElement).files?.[0];if(!file)return;if(file.size>256*1024)throw new Error('Question documents may contain up to 256 KiB.');const doc=savedQuestion(JSON.parse(await file.text()));openQuestion(doc);}catch(error){$('#error').hidden=false;$('#error').textContent=errorMessage(error);}});
function searchComposedPattern(run: RunSnapshot, row: MatchRecord, source: string) {
  rememberQuestion();
  const {overlaps,vectors_blake3}=recipeFor(run);
  const origin:SectionOrigin={parent:run.id,view:exampleLocation(concordanceFor(run),row),label:`${documentTitle(row)} · ${row.surface}`};
  loadRecipe({source,dataset:run.dataset,where:run.where,overlaps,vectors_blake3,analysis:run.contract_run?.analysis_identity??null});
  updateDraft();
  const pending=search(undefined,origin),navigation=routes.signal;
  void pending.then(()=>{const current=state.current;if(!navigation.aborted&&current&&sections.link(current.id)?.origin===origin){routes.show(defaultView(),current);window.history.pushState(null,'',hrefFor(current,routes.view));updateDraft();const panel=panels.get(current.id);panel?.scrollIntoView({block:'start'});panel?.querySelector<HTMLAnchorElement>('.section-origin a')?.focus({preventScroll:true});}});
}

$<HTMLInputElement>('#timeline').addEventListener('input',event=>{
  if(session.activeId || !state.recorded.length)return;
  const index = (event.currentTarget as HTMLInputElement).valueAsNumber;
  state.seek(index);
  updateResults();
});

const undo=$<HTMLButtonElement>('#undo-question');
function rememberQuestion(){
  const run=selection().target;
  if(!run||run.phase!=='complete')return;
  const view=routes.view,top=window.scrollY;
  const recipe=draftRecipe(),settings=new URLSearchParams(location.hash.slice(1));
  undo.hidden=false;
  undo.onclick=async()=>{
    undo.hidden=true;
    stopTrial();controls.cancelPendingSearch();
    try{await session.cancel();}catch(error){undo.hidden=false;$('#error').textContent=errorMessage(error);$('#error').hidden=false;return;}
    state.restore({current:run,previous:null,completed:run},null);
    saveSession('ling-questions-replay',null);
    loadRecipe(recipe);controls.restore(settings);
    saveSession('ling-questions-run',run.id);saveSession('ling-questions-completed',run.id);
    await navigateView(hrefFor(run,view),true);
    window.scrollTo(0,top);
  };
}
const experiment=$('#experiment');
let trial:AbortController|undefined;
let trialSource:QueryRecipe|undefined;
let preview:CompletedSnapshot|null=null;
function stopTrial(){
  trial?.abort();trial=undefined;trialSource=undefined;
  if(preview){preview=null;comparison.render(state.completed,locale);}
  experiment.hidden=true;experiment.replaceChildren();
}
document.addEventListener('pattern:cursor',async event=>{
  const input=$<HTMLTextAreaElement>('#source');
  if(event.target!==input)return;
  stopTrial();
  const offset=event.detail.offset;
  for(const token of tokenLab.querySelectorAll('[data-lx-capture]'))token.removeAttribute('data-lx-capture');
  if(offset==null||!patternEditor)return;
  const editor=await patternEditor;
  if($('#source-editor').hidden)return;
  const target=editor?.termAt(input,offset);
  if(!target)return;
  const {pattern,capture,term}=target;
  const run=selection().target;
  const active=inspector.current;
  if(active&&active.run.source===input.value){
    const span=active.row.pattern===pattern&&capture?active.row.captures?.find(c=>c.name===capture)?.span:null;
    for(const token of tokenLab.querySelectorAll<HTMLElement>('[data-token]')){
      const index=Number(token.dataset.token);
      token.toggleAttribute('data-lx-capture',!!span&&span.start<=index&&index<span.end);
    }
  }
  if(!term||session.activeId||session.submitting)return;
  const original=draftRecipe();
  trialSource=original;
  const text=(en:string,ja:string)=>locale==='ja'?ja:en;
  const range=term.type==='quantifier'?/^\{(\d+),(\d+)\}$/.exec(term.text):null;
  if(term.type==='quantifier'&&!range)return;
  const inputsHTML=range?`<input type="number" class="number-span" min="0" step="1" required aria-label="${text('Minimum','下限')}" value="${range[1]}">–<input type="number" class="number-span" min="0" step="1" required aria-label="${text('Maximum','上限')}" value="${range[2]}">`
    :term.type==='relation_label'?`<input type="text" required list="relations" aria-label="${text('Relation','関係')}" value="${escape(term.text)}"><datalist id="relations"></datalist>`
    :text('Remove','解除');
  experiment.innerHTML=`<code>${escape(term.text)}</code> → ${inputsHTML}
    <button type="button" data-try>${text('Preview','試す')}</button>
    <button type="button" data-apply hidden>${text('Apply','適用')}</button>
    <button type="button" data-cancel>${text('Cancel','取消')}</button> <output></output>`;
  input.parentElement?.querySelector('.cm-editor')?.after(experiment);
  experiment.hidden=false;
  const inputs=[...experiment.querySelectorAll('input')];
  for(const input of inputs)input.setAttribute('form','lx-preview');
  const apply=$<HTMLButtonElement>('[data-apply]',experiment),attempt=$<HTMLButtonElement>('[data-try]',experiment),status=$('output',experiment);
  const choices=experiment.querySelector('datalist');
  if(choices&&run){
    const relations=new Set<string>();
    for(const row of [active?.row,...Object.values(run.rows).flat()]){
      if(!row)continue;
      for(const token of [...(row.left_context??[]),...row.tokens,...(row.right_context??[])]){
        const rel=token.attributes['dep.rel'];
        if(typeof rel==='string')relations.add(rel);
      }
      for(const binding of row.graph_bindings??[])if(binding.binding_kind==='edge')relations.add(binding.relation);
    }
    choices.replaceChildren(...[...relations].sort().map(label=>new Option(label,label)));
  }
  const cancel=()=>{stopTrial();editor?.focusEditor(input);};
  $('[data-cancel]',experiment).onclick=cancel;
  experiment.onkeydown=e=>{if(e.key==='Escape'){e.preventDefault();cancel();}};
  const reset=()=>{
    trial?.abort();preview=null;comparison.render(state.completed,locale);
    apply.hidden=true;status.textContent='';
    attempt.disabled=inputs.some(i=>!i.checkValidity())||!!range&&inputs[0].valueAsNumber>inputs[1].valueAsNumber;
  };
  for(const control of inputs)if(range)scrubNumber(control,reset);else control.oninput=reset;
  attempt.onclick=async()=>{
    reset();
    if(attempt.disabled||!sameQueryInputs(original,draftRecipe()))return;
    const insert=range?`{${inputs[0].value},${inputs[1].value}}`:inputs[0]?.value??'';
    const recipe={...original,source:original.source.slice(0,term.from)+insert+original.source.slice(term.to)};
    const {signal}=trial=new AbortController();
    attempt.disabled=true;
    const session=new SearchSession(()=>{},()=>text('Preview unavailable','試行できません'));
    status.textContent=text('Searching…','検索中…');
    try{
      const id=await session.submit(recipe,signal);
      if(!id||signal.aborted)return;
      const result=await session.follow(runningSnapshot(id,recipe),snap=>{
        status.textContent=count(snap.received)+(snap.phase==='running'?text(' so far',' 件（途中）'):text(' matches',' 件'));
      },signal);
      if(signal.aborted||!result)return;
      if(result.phase!=='complete'){status.textContent=result.error??text('Preview stopped','試行を停止しました');return;}
      preview=result;
      if(!comparison.baseline&&state.completed)comparison.pin(state.completed,result,locale);
      else comparison.render(result,locale);
      apply.hidden=false;
      apply.onclick=()=>{
        if(signal.aborted||!sameQueryInputs(original,draftRecipe()))return;
        rememberQuestion();
        preview=null;stopTrial();
        setSource(recipe.source);
        routes.begin();routes.follow();routes.show(defaultView());
        resultView(id).recipe=recipe;
        state.start(id,recipe);state.accept(result,true);
        saveSession('ling-questions-replay',state.recorded.serialize());
        saveSession('ling-questions-run',id);saveSession('ling-questions-completed',id);
        updateResults();updateAddress();focusSource(term.from,term.from+insert.length);
      };
    }catch(error){if(!signal.aborted)status.textContent=errorMessage(error);}
    finally{if(!signal.aborted)attempt.disabled=false;}
  };
});

dragContext($('#results'),$<HTMLInputElement>('#context-size'));
const readingOptions=$<HTMLDetailsElement>('#reading-options');
function fitReadingOptions(){readingOptions.open=!compactLayout.matches;}
compactLayout.addEventListener('change',fitReadingOptions);fitReadingOptions();
readingOptions.addEventListener('keydown',event=>{
  if(event.target instanceof HTMLInputElement&&event.key==='Enter'&&!event.ctrlKey&&!event.metaKey&&!event.altKey)event.preventDefault();
});
$('#query-form').addEventListener('submit',search);
$('#source').addEventListener('input',()=>{
  $('#source').removeAttribute('aria-invalid');
  updateDraft();
});
$('#source').addEventListener('pattern:invalid',draftFeedback);
$('#source').addEventListener('pattern:valid',draftFeedback);

$<HTMLSelectElement>('#corpus').addEventListener('change',()=>{
  queryDraft.changeCorpus();
  updateCorpus();
  updateDraft();
  void patternEditor?.then(editor=>editor?.recheck($<HTMLTextAreaElement>('#source')));
});
$('#format-source').addEventListener('click',()=>{void patternEditor?.then(editor=>editor?.formatCurrent($<HTMLTextAreaElement>('#source')));});
$<HTMLSelectElement>('#behavior').addEventListener('change',()=>{updateDraft();updateResults();});
$<HTMLButtonElement>('#cancel').addEventListener('click',async()=>{
  if(restoreController){restoreController.abort();return;}
  if(state.replaying){state.stopReplay();updateResults();return;}
  if (session.activeId || session.submitting) {
    controls?.cancelPendingSearch();
    $<HTMLButtonElement>('#cancel').disabled=true;
    try {await session.cancel();}catch(error){$('#error').hidden=false;$('#error').textContent=errorMessage(error);}
    finally {$<HTMLButtonElement>('#cancel').disabled=false;}
  }
});
$<HTMLButtonElement>('#retry').addEventListener('click',search);
$('#language').addEventListener('click',()=>{locale=locale==='en'?'ja':'en';try{localStorage.setItem(LOCALE_KEY,locale);}catch{}translate();});
$('#edit-source').addEventListener('click',()=>{
  if(menuDefinitions().length){if(definitionMenu.hidden)openDefinitionMenu();else closeDefinitionMenu();return;}
  openSourceEditor();
});
$('#toggle-source').addEventListener('click',()=>{
  closeDefinitionMenu(false);
  openSourceEditor();
});
function openSourceEditor(open=!!$('#source-editor').hidden){
  showSourceEditor(open);
  draftFeedback();
  if($('#source-editor').hidden)return;
  const input=$<HTMLTextAreaElement>('#source'),at=definitionOffset(input.value,$('#source-label').textContent??'');
  focusSource(at<0?null:at);
  if(at<0)return;
  const line=parseFloat(getComputedStyle(input).lineHeight)||20;
  input.scrollTop=Math.max(0,(input.value.slice(0,at).split('\n').length-2)*line);
}
const definitionMenu=$('#definition-menu');
function menuDefinitions():readonly CatalogDefinition[]{
  if(!config)return [];
  const source=$<HTMLTextAreaElement>('#source').value,run=state.current;
  if(source===config.source)return config.definitions??[];
  return run?.source===source&&!recipeFor(run).pattern?run.definitions.map(name=>({name,count_only:false})):[];
}
definitionMenu.addEventListener('input',event=>{
  const input=(event.target as Element).closest<HTMLInputElement>('.definition-filter');if(!input)return;
  for(const item of definitionMenu.querySelectorAll<HTMLElement>('li'))item.hidden=!item.textContent!.includes(input.value.trim());
});
function renderDefinitionMenu(){
  const source=$<HTMLTextAreaElement>('#source').value;
  const definitions=menuDefinitions(),chosen=queryDraft.limitsFor(source).pattern??null,draft=draftRecipe();
  const counted=definitions.filter(definition=>definition.count_only),ja=locale==='ja';
  const table=(name:string)=>tableAddress(frequencyPairs,draft,name,'',config.vectors_blake3);
  const item=(definition:CatalogDefinition)=>{
    const pair=definition.count_only?table(definition.name):undefined;
    if(definition.count_only&&!pair&&!draft.overlaps&&draft.document==null)return `<li><button type="button" data-aggregate="frequencies" data-counted="${escape(definition.name)}">${escape(definition.name)}</button> <span class="definition-note">${t('frequencyNav')}</span></li>`;
    if(pair)return `<li><a href="frequencies#${escape(pair.toString())}">${escape(definition.name)}</a> <span class="definition-note">${ja?'頻度表で開く':'opens in Frequencies'}</span></li>`;
    return `<li><button type="button" data-definition="${escape(definition.name)}" aria-pressed="${definition.name===chosen}">${escape(definition.name)}</button>${definition.count_only?` <span class="definition-note">${ja?'用例が多く、検索が途中で止まることがあります':'may stop: too many matches to keep'}</span>`:''}</li>`;
  };
  const filterLabel=ja?'定義を絞り込む':'Filter definitions';
  const filter=definitions.length>12?`<input type="search" class="definition-filter" aria-label="${filterLabel}" placeholder="${filterLabel}">`:'';
  const actions=`<p class="definition-actions">${counted.length?'':`<button type="button" data-definition="" aria-pressed="${chosen===null}">${ja?'すべての定義を検索':'Search every definition'}</button>`}<button type="button" data-edit-source>${ja?'パターンのソースを編集':'Edit the pattern source'}</button></p>`;
  const markup=`<h2 id="definition-menu-title">${ja?'検索可能な定義':'Searchable definitions'} (${count(definitions.length-counted.length)})</h2>${filter}${actions}<ul>${definitions.filter(definition=>!definition.count_only).map(item).join('')}</ul>${counted.length?`<h3>${ja?'頻度表のみ':'Counts only (see Frequencies)'}</h3><p>${ja?'語ごとの件数を数える定義です。用例を一覧するには数が多すぎます。':'These definitions count words; they have too many matches to list.'}</p><ul>${counted.map(item).join('')}</ul>`:''}`;
  definitionMenu.setAttribute('aria-labelledby','definition-menu-title');
  if(renderSignatures.get(definitionMenu)===markup)return;
  const previousFilter=definitionMenu.querySelector<HTMLInputElement>('.definition-filter');
  const focused=definitionMenu.contains(document.activeElement)?document.activeElement:null;
  definitionMenu.innerHTML=markup;renderSignatures.set(definitionMenu,markup);
  const currentFilter=definitionMenu.querySelector<HTMLInputElement>('.definition-filter');
  if(previousFilter&&currentFilter){
    currentFilter.value=previousFilter.value;
    currentFilter.dispatchEvent(new Event('input',{bubbles:true}));
    if(focused===previousFilter){currentFilter.focus({preventScroll:true});return;}
  }
  if(focused)[...definitionMenu.querySelectorAll<HTMLElement>('button,a')].find(control=>control.textContent===focused.textContent)?.focus({preventScroll:true});
}
function openDefinitionMenu(){
  showSourceEditor(false);definitionMenu.hidden=false;$('#edit-source').setAttribute('aria-expanded','true');
  renderDefinitionMenu();
  if(frequencyPairs===undefined)void loadFrequencyPairs().then(()=>{if(!definitionMenu.hidden)renderDefinitionMenu();});
  (definitionMenu.querySelector<HTMLElement>('.definition-filter')??definitionMenu.querySelector<HTMLElement>('[aria-pressed=true]')??definitionMenu.querySelector<HTMLElement>('button,a'))?.focus({preventScroll:true});
}
function closeDefinitionMenu(focus=true){definitionMenu.hidden=true;$('#edit-source').setAttribute('aria-expanded','false');if(focus)$('#edit-source').focus();}
definitionMenu.addEventListener('keydown',event=>{if(event.key==='Escape'){event.preventDefault();event.stopPropagation();closeDefinitionMenu();}});
definitionMenu.addEventListener('click',event=>{
  const target=event.target as Element;
  const counted=target.closest<HTMLButtonElement>('[data-counted]');
  if(counted){void openAggregate(counted,draftRecipe(),counted.dataset.counted);return;}
  if(target.closest('[data-edit-source]')){closeDefinitionMenu(false);openSourceEditor();return;}
  const button=target.closest<HTMLButtonElement>('[data-definition]');if(!button)return;
  const pattern=button.dataset.definition||null,source=$<HTMLTextAreaElement>('#source').value;
  queryDraft.restrict(source,pattern??undefined,queryDraft.limitsFor(source).document);
  if(pattern)preferredPattern=pattern;
  closeDefinitionMenu();updateDraft();void search();
});
$<HTMLButtonElement>('#replay').addEventListener('click',()=>{if(!session.activeId)void state.play(updateResults);});
document.addEventListener('keydown',event=>{if(event.key==='Escape'&&documentReader.panel.open){documentReader.panel.close();event.preventDefault();}
  else if(event.key==='Escape'&&!event.defaultPrevented&&inspector.current&&(tokenLab.contains(document.activeElement)||!document.activeElement?.closest('input,textarea,select,[contenteditable]:not([contenteditable=false]),dialog'))){event.preventDefault();const close=$<HTMLAnchorElement>('#close-token');close.focus({preventScroll:true});close.click();}if(!event.isComposing&&(event.ctrlKey||event.metaKey||event.altKey)&&event.key==='Enter'){event.preventDefault();search();}});

function selection() {
  const behavior = $<HTMLSelectElement>('#behavior').value as Behavior;
  return resultSelection(state,behavior,routes.evidence,inspector.current?.run ?? null);
}
function concordanceFor(run:RunSnapshot, position?:ResultPosition):ConcordanceLocation {
  const reading=resultView(run.id),pattern=reading.pattern??run.definitions[0]??'',documents=documentView(run,pattern);
  const fields=positionFields(position??documents.position(resultLayout(run)));
  return {
    kind:'concordance',...fields,pattern,scopeDocument:fields.layout==='works'?null:documents.scopeDocument,
    returnAfter:documents.returnAfter,document:null,filter:reading.filter,
    ...(fields.layout==='works'&&preferredWorkContext!==DEFAULT_WORK_CONTEXT?{workContext:preferredWorkContext}:{}),
  };
}
function exampleLocation(returnTo:ConcordanceLocation,row:MatchRecord) {
  return {kind:'example' as const,pattern:row.pattern,document:row.document_ordinal,sequence:row.sequence,returnTo};
}
function readerLocation(returnTo:ConcordanceLocation,row:MatchRecord) {
  const example=exampleLocation(returnTo,row);
  return {...example,kind:'reader' as const,returnTo:example};
}
function linksFor(run:RunSnapshot) {
  const limit = recipeFor(run);
  const params:Record<string,string|number>={...controls.entries(),behavior:$<HTMLSelectElement>('#behavior').value};
  if (limit.pattern) params.pattern = limit.pattern;
  if (limit.document != null) params.document = limit.document;
  if(controls.where()!==run.where){params.metadata='{}';params.raw=run.where;}
  for(const [key,value] of Object.entries({metadata:'{}',raw:'',context:12,lines:20,behavior:'keep'}))if(String(params[key])===String(value))delete params[key];
  return viewLinks(params,run.id);
}
function hrefFor(run:RunSnapshot,view:ViewLocation):string {
  return linksFor(run)(view);
}
async function readRun(identifier:string, signal?:AbortSignal):Promise<RunSnapshot> {
  const run=parseSnapshot(await request<unknown>(`api/questions/runs/${encodeURIComponent(identifier)}`, {signal}));
  if(!Object.hasOwn(config.datasets,run.dataset)||run.contract_run&&config.datasets[run.dataset].analysis_identity!=null&&config.datasets[run.dataset].analysis_identity!==run.contract_run.analysis_identity)throw new Error('The corpus for this saved question is unavailable.');
  return run;
}
function restoreDraft(run:RunSnapshot,params:URLSearchParams){
  fillQuestion(params,run);
  const corpus=params.get('corpus')!;
  if(!Object.hasOwn(config.datasets,corpus))throw new Error('The corpus for this question is not registered.');
  const source=params.get('source')!;
  queryDraft=draftFromAddress(params,source,run,recipeFor(run));
  $<HTMLSelectElement>('#corpus').value=corpus;
  setSource(source);
  controls.restore(params);
  if(controls.where()===run.where)resultView(run.id).scope??=scopeLabels(run.where);
}
function inspectedHit(run: RunSnapshot, target: HitLocation) {
  const row=inspector.rowFor(run.id);
  return row&&matchesHit(row,target)?row:undefined;
}

async function applyView(run:RunSnapshot,target:ViewLocation,pin:boolean,navigation:AbortSignal):Promise<void> {
  if(run.phase==='complete'&&target.pattern&&!run.definitions.includes(target.pattern)&&!Object.hasOwn(run.counts,target.pattern))throw new Error('This pattern is not part of the saved question.');
  routes.show(target,pin?run:null);
  const {context,layout,position}=resolvePosition(target,resultLayout(run),entryShown(run));
  const changedLayout=layout!==resultLayout(run);
  const reading=resultView(run.id);
  reading.layout=layout;
  if(layout==='works')preferredWorkContext=context.workContext??DEFAULT_WORK_CONTEXT;
  if(target.kind!=='reader'&&documentReader.panel.open)documentReader.panel.close();
  if(target.kind==='reader'&&target.returnTo.kind==='example'){
    const origin=target.returnTo;
    if(!inspectedHit(run,origin)){
      await applyView(run,origin,pin,navigation);if(navigation.aborted)return;routes.show(target);
    }
    const row=inspectedHit(run,target)??await documentView(run,target.pattern).lookup(target,'reader',navigation);
    if(navigation.aborted)return;
    if(!row)throw new Error('This saved location has no match. Choose another document.');
    routes.resolveHit(target,row.sequence,inspector.current?.row.sequence);
    await documentReader.open(run,row);updateDraft();return;
  }

  const open=target.kind==='concordance'?undefined:inspectedHit(run,target);
  if(!changedLayout&&target.kind!=='concordance'&&open){
    $<HTMLAnchorElement>('#close-inspector').setAttribute('href',hrefFor(run,target.kind==='reader'?target.returnTo:target));
    if(target.kind==='reader') await documentReader.open(run,open);
    updateDraft();return;
  }
  const active=inspector.rowFor(run.id);
  const returnFocus=target.kind==='concordance'&&active&&tokenLab.contains(document.activeElement)?active.sequence:null;
  inspectionFailure=null;
  if(target.kind==='concordance'||!active)inspector.clear();
  const pattern=selectPattern(run,preferredPattern,target.pattern);
  const documents=documentView(run,pattern),scope=context.scopeDocument??null;
  const paged=run.phase==='complete'&&!(entryShown(run)&&layout==='works');
  const pending=documents.restorePosition(paged?position:null,context,controls.state.lines,refreshResultPage);
  const work=paged&&layout==='works'?documents.work:null;
  if(work&&target.kind==='concordance'&&returnFocus===null)work.pinned=null;
  updateResults();
  const panel=panels.get(run.id);if(!panel)return;
  if(pending && !await pending)return;
  if(navigation.aborted)return;
  if(returnFocus!=null&&document.activeElement===document.body)(panel.querySelector<HTMLElement>(`[data-sequence="${returnFocus}"]`)??$('#results')).focus({preventScroll:true});
  if(target.kind!=='concordance') {
    const projection=work?'work':'reader';
    const inspected=inspectedHit(run,target);
    let row=documents.cachedHit(run,target,projection,inspected);
    if(!row&&run.phase!=='complete'){routes.defer(navigation,run.id,target);return;}
    row??=await documents.lookup(target,projection,navigation);
    if(navigation.aborted)return;
    if(!row)throw new Error('This saved location has no match. Choose another document.');
    const entryRow=entryShown(run)&&entryLines!.lines[entryLines!.at].sentence===row.corpus_sentence_ordinal?panel.querySelector<HTMLElement>(`[data-entry-line="${entryLines!.at}"]`):null;
    let link=entryRow??panel.querySelector<HTMLElement>(`[data-sequence="${row.sequence}"]`);
    if(!link&&work){
      work.pinned=row;renderLines(panel,run);
      link=panel.querySelector<HTMLElement>(`[data-sequence="${row.sequence}"]`);
    }else if(!link){
      reading.filter='';
      if(paged&&position.kind==='sorted')renderLines(panel,run);
      else await loadDocumentPage(panel,documents,{document:scope==null?null:row.document_ordinal,after:row.sequence-1,scopeDocument:scope});
      link=panel.querySelector<HTMLElement>(`[data-sequence="${row.sequence}"]`);
    }
    if(navigation.aborted||!link)return;
    routes.resolveHit(target,row.sequence);
    await inspect(run,row,link,navigation);
    if(navigation.aborted)return;
    if(target.kind==='reader') await documentReader.open(run,row);
  }
  updateDraft();
}
async function navigateView(href:string,preserveDraft=false,historyMode:'push'|'replace'|'none'='push',navigation=routes.begin()):Promise<void> {
  state.stopReplay();
  try {
    const url=new URL(href,location.href),params=new URLSearchParams(url.hash.slice(1)),identifier=params.get('evidence');
    if(!identifier)throw new Error('This link has no saved question.');
    const target=parseView(params.get('view'));
    const run=routes.evidence?.id===identifier?routes.evidence
      :localRun(identifier)??await readRun(identifier,navigation);
    if(navigation.aborted)return;
    if(!preserveDraft){
      resolveCatalog(params,servedCatalog());
      restoreDraft(run,params);
      updateCorpus();
    }
    if(historyMode!=='none')window.history[historyMode==='push'?'pushState':'replaceState'](null,'',url.href);
    await applyView(run,target,true,navigation);
  }catch(error){if(navigation.aborted)return;$('#error').hidden=false;$('#error').textContent=errorMessage(error);}
}
document.addEventListener('click',event=>{
  if(event.defaultPrevented||event.button!==0||event.metaKey||event.ctrlKey||event.shiftKey||event.altKey)return;
  const link=(event.target as Element | null)?.closest<HTMLAnchorElement>('a[data-view]');
  if(link?.getAttribute('aria-disabled')==='true'){event.preventDefault();return;}
  if(!link?.hasAttribute('href'))return;
  const url=new URL(link.href);
  if(url.origin!==location.origin||url.pathname!==location.pathname)return;
  event.preventDefault();const pending=navigateView(link.href,true),navigation=routes.signal;void pending.then(()=>{
    if(!navigation.aborted&&link.hasAttribute('data-section-origin')&&inspector.current){const panel=panels.get(inspector.current.run.id);const row=panel?.querySelector<HTMLElement>(`[data-sequence="${inspector.current.row.sequence}"]`);row?.scrollIntoView({block:'center'});row?.focus({preventScroll:true});}
    if(!navigation.aborted&&link.hasAttribute('data-work-page')){
      const panel=link.closest('.result-panel'),first=panel?.querySelector<HTMLElement>('.work-excerpts a[href]');
      panel?.querySelector('.result-modes')?.scrollIntoView({block:'start'});
      first?.focus({preventScroll:true});
    }
  });
});
for(const skip of document.querySelectorAll<HTMLAnchorElement>('a.skip'))skip.addEventListener('click',event=>{
  const target=document.getElementById(skip.hash.slice(1));
  if(!target)return;
  event.preventDefault();target.focus({preventScroll:true});target.scrollIntoView({block:'start'});
});
window.addEventListener('popstate',()=>{
  const hash=location.hash.slice(1);
  if(!hash.includes('='))return;
  if(new URLSearchParams(hash).has('evidence'))void navigateView(location.href,false,'none');
  else location.reload();
});

async function init() {
  config=await questionConfig();
  const seed=document.querySelector<HTMLScriptElement>('#question-seed');
  const open=new URLSearchParams(location.hash.slice(1)).get('open-question');
  const seeded=(hash:string)=>seedParams(seed?JSON.parse(seed.textContent??'null'):null,hash);
  let params:URLSearchParams;
  if(open===null)params=seeded(location.hash);
  else try{params=questionOpenParams(savedQuestion(JSON.parse(open)));}
  catch(error){
    const ja=locale==='ja';
    const reason=error instanceof SyntaxError?(ja?'この問いのリンクは不完全です。':'This question link is incomplete.'):errorMessage(error);
    params=seeded('');
    params.set('notice',`${reason}${ja?'既定の問いを表示しています。':' The default question is shown instead.'}`);
  }
  preferredPattern=params.get('focus')??'';
  changedCatalog=resolveCatalog(params,servedCatalog()).changed;
  keptPresentation=params.get('presentation');
  $('#catalog-notice').hidden=changedCatalog===null;
  const initialView=preferredPattern&&!params.has('view')
    ? {...defaultView(),pattern:preferredPattern}
    : parseView(params.get('view'));
  routes.show(initialView);
  const seededQuestion=!!seed&&!params.has('evidence')&&!params.has('attempt')&&!params.has('sections');
  if(params.get('fresh')==='1')for(const name of ['run','completed','replay','sections'])saveSession(`ling-questions-${name}`, null);
  $('#corpus').innerHTML=Object.entries(config.datasets).map(([key,dataset])=>`<option value="${escape(key)}">${escape(dataset.label)}</option>`).join('');
  const saved=params.get('sections')??(params.get('fresh')==='1'||seededQuestion?null:readSession('ling-questions-sections'));
  sections.open(saved);
  const recipe=sections.link(params.get('evidence')??'')?.recipe;
  const addressed = params.get('attempt') ?? params.get('evidence');
  const link = sections.link(addressed??'');
  if (link && !link.recipe) {
    const recovered = recipeFromAddress(params, Object.keys(config.datasets)[0], link.id);
    if (recovered) sections.recoverRecipe(link.id,recovered);
  }
  if (recipe) {
    fillQuestion(params,recipe);
    if(!params.has('analysis')&&params.get('corpus')===recipe.dataset)params.set('analysis',recipe.analysis??'');
    if(recipe.vectors_blake3&&!params.has('vectors_blake3'))params.set('vectors_blake3',recipe.vectors_blake3);
    if(recipe.overlaps&&!params.has('overlaps'))params.set('overlaps',recipe.overlaps);
  }
  const corpus=params.get('corpus')??Object.keys(config.datasets)[0];
  if(!corpus||!Object.hasOwn(config.datasets,corpus))throw new Error('The corpus for this question is not registered.');
  const source=params.get('source')??config.source;
  queryDraft=draftFromAddress(params,source);
  $<HTMLSelectElement>('#corpus').value=corpus;
  setSource(source);
  controls=initQuestion(config,{changed:updateDraft,viewChanged:readingChanged,search:()=>search(),getLocale:()=>locale},params);
  if(['keep','live','compare'].includes(params.get('behavior')??''))$<HTMLSelectElement>('#behavior').value=params.get('behavior')!;
  const explicit=params.get('evidence'),attemptId=params.get('attempt')??(!explicit&&!seededQuestion?readSession('ling-questions-run'):null),completedId=params.get('completed')??(!explicit&&!seededQuestion?readSession('ling-questions-completed'):null);
  const ids=[...new Set([explicit,attemptId,completedId].filter((id):id is string=>!!id))];
  let expired=false;
  const loaded=new Map<string,RunSnapshot>();
  for(const id of ids){try{loaded.set(id,await readRun(id));}catch(error){
    if(sections.failed(id,error))expired=true;
    if(!sections.link(id))sections.recoverRecipe(id,recipeFromAddress(params,corpus,id,{where:controls.where(),attempt:attemptId}));
  }}
  const restored=restoreSearch(loaded,{explicit,attemptId,completedId});
  const {evidence}=restored;
  const initial=restored.state.current;
  if(initial){
    const limit = addressLimit(params);
    if (!savedRecipe(initial.id) && (limit.pattern || limit.document != null)
      && (addressed === initial.id || params.get('source') === initial.source)) {
      resultView(initial.id).recipe={...recipeFor(initial), ...limit};
    }
    restoreDraft(initial,params);
  }
  state.restore(restored.state,readSession('ling-questions-replay'));
  sections.attach(loaded);
  if(initial?.phase==='running')connect(initial);
  const follow=params.get('follow')==='1'||!explicit;routes.show(routes.view,follow?null:evidence);
  const navigation=routes.begin();
  await loadSavedSections();
  saveSession('ling-questions-sections',sections.save('initial'));
  translate();renderSavedSearches();
  if(params.get('notice')){$('#error').hidden=false;$('#error').textContent=params.get('notice')!;}
  const returnHref=frequencyReturn(params.get('return'));if(returnHref){$<HTMLAnchorElement>('#frequency-return').href=returnHref;$('#frequency-return').hidden=false;}
  const occurrence=parseOccurrence(params.get('occurrence')),entry=parseEntryLines(params.get('entry'));
  if(occurrence&&entry)entryLines={...entry,pattern:occurrence.pattern,analysis:occurrence.analysis,fingerprint:occurrence.fingerprint};
  (window as Window & {__probe?:object}).__probe={get state(){return state.snapshot;},get recorded(){return Array.from({length:state.recorded.length},(_,i)=>state.recorded.at(i));},get controls(){return controls;},get view(){return routes.view;},search,questionDocument};
  if(navigation.aborted)return;
  const current=state.current;
  if(current){
    const {run,view}=restoredView(current,evidence,follow,initialView);
    try {
      await applyView(run,view,!follow,navigation);
    } catch(error) {
      if(navigation.aborted)return;
      $('#error').hidden=false;
      $('#error').textContent=errorMessage(error);
      return;
    }
    if(navigation.aborted)return;
  }
  if(changedCatalog===null&&!expired&&!sections.recovery().missing.length&&params.get('run')==='1'&&(!current||!sameQueryInputs(draftRecipe(),recipeFor(current)))){
    await search(undefined,undefined,occurrence??(current?defaultView():initialView));
  }
  else if(occurrence&&current?.phase==='complete')await openOccurrence(current,occurrence);
}

init().catch(error=>{$('#status').textContent=errorMessage(error);$<HTMLButtonElement>('#run').disabled=true;$('#retry').hidden=true;});
