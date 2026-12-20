import { addCondition, patternSource, type TokenCondition } from './composer.js';
import { evidenceWords, matchValues, tokenDetails as detailsOf, type EvidenceWord, type DetailRow } from './dependency.js';
import { mountDependencyPanel } from './dependency-panel.js';
import {
  element as $, escapeHtml as escape, attributeMembers, surfaceOf, textOf, textAround,
  type Configuration, type Locale, type RunSnapshot, type StoredSentence, type MatchRecord,
} from './model.js';

interface Match {
  readonly run: RunSnapshot;
  readonly row: MatchRecord;
  readonly context: ReturnType<typeof textAround>;
}

interface Inspection extends Match {
  readonly data: StoredSentence;
  readonly words: readonly EvidenceWord[];
  tokenIndex: number;
  attributeKey: string;
  attributeMember?: string;
}

interface InspectorOptions {
  readonly locale: Locale;
  readonly valueNames: Configuration['value_names'];
  corpusLang(dataset: string): string;
  search(run: RunSnapshot, row: MatchRecord, source: string): void;
}

export function mountInspector(tokenLab: HTMLElement, compactLayout: MediaQueryList, options: InspectorOptions) {
  const tokenRibbon=$('#token-ribbon');
  const attributes=$('#token-attributes');
  const add=$<HTMLButtonElement>('#attribute-remix');
  const focusedSentence=document.createElement('p');focusedSentence.id='focused-sentence';focusedSentence.tabIndex=-1;
  const tokenDetails=document.createElement('details');tokenDetails.id='token-details';tokenDetails.open=!compactLayout.matches;
  const tokenSummary=document.createElement('summary');tokenDetails.append(tokenSummary);
  const dependencyPanel=$('#dependency-panel');
  for(const element of [...tokenLab.children].slice(1))if(element!==dependencyPanel)tokenDetails.append(element);
  const valueList=document.createElement('dl');valueList.className='match-values';valueList.hidden=true;
  tokenLab.append(focusedSentence,valueList,dependencyPanel,tokenDetails);
  const dependencies=mountDependencyPanel(dependencyPanel,compactLayout);
  const testBuilder=document.createElement('section');testBuilder.className='test-builder';testBuilder.hidden=true;
  testBuilder.innerHTML='<ol></ol><p><code id="pattern-preview"></code></p><div class="test-builder-actions"><button type="button" id="use-pattern"></button><button type="button" id="clear-pattern"></button></div>';
  tokenDetails.append(testBuilder);
  const phrase=document.createElement('button');
  phrase.type='button';phrase.className='doc-blank';
  tokenRibbon.before(phrase);
  let start:number|undefined, edge:string|undefined;
  function labelPhrase(){
    phrase.textContent=options.locale==='ja'?(start===undefined?'ここから語句を選択':'最後の語を選択 · 取消')
      :(start===undefined?'Start phrase here':'Choose the last token · Cancel');
  }
  phrase.onclick=()=>{start=start===undefined?inspecting?.tokenIndex:undefined;labelPhrase();};
  dependencyPanel.addEventListener('click',event=>{
    const relation=(event.target as Element).closest<HTMLElement>('[data-edge]')?.dataset.edge;
    if(!relation||!inspecting)return;
    edge=relation;conditions=[];tokenDetails.open=true;renderComposer();$('#use-pattern').focus();
  });

  let conditions:readonly TokenCondition[]=[];
  let conditionSentence='';
  let inspecting: Inspection | null = null;

  function show(run: RunSnapshot, row: MatchRecord, data: StoredSentence) {
    edge=undefined;start=undefined;
    const key = JSON.stringify([run.dataset,data.analysis_identity,data.sentence]);
    if(conditionSentence!==key){conditions=[];conditionSentence=key;}
    if(!inspecting)tokenDetails.open=!compactLayout.matches;
    const tokenIndex=row.span.start,keys=Object.keys(data.tokens[tokenIndex].attributes);
    const words=evidenceWords(row,data.tokens.length);
    const context=textAround(data.tokens,row.span.start,row.span.end);
    inspecting={run,row,context,data,words,tokenIndex,attributeKey:keys.includes('lemma')?'lemma':keys[0]??'text'};
    const [before,hit,after]=context;
    for(const corpusText of [focusedSentence,tokenRibbon])corpusText.lang=options.corpusLang(run.dataset);
    focusedSentence.innerHTML=escape(before)+'<mark>'+escape(hit)+'</mark>'+escape(after);
    const roles=new Map(words.filter(word=>word.roles.length).map(word=>[word.index,word.roles.join(' ')]));
    tokenRibbon.innerHTML=data.tokens.map(token=>{const bound=roles.get(token.index);return `<button type="button" data-token="${token.index}" aria-pressed="${token.index===tokenIndex}" class="${token.index>=row.span.start&&token.index<row.span.end?'is-hit':''}${bound?' bound':''}"${bound?` data-roles="${escape(bound)}"`:''}>${escape(surfaceOf(token))}</button>`;}).join('');
    tokenLab.hidden=false;
    localize();
  }

  function clear() {
    dismiss();
    tokenLab.hidden=true;
    inspecting=null;
    dependencies.clear();
  }

  function localize() {
    const {locale}=options;
    labelPhrase();
    tokenSummary.textContent=locale==='ja'?'トークンを調べる':'Inspect tokens';
    if(!inspecting)return;
    localizeRibbon();
    renderTokenDetails();
    renderComposer();
    renderEvidence();
  }

  function localizeRibbon(){
    const {locale}=options;
    for(const button of tokenRibbon.querySelectorAll<HTMLButtonElement>('button')){
      const surface=button.textContent??'';
      if(!surface.trim()){
        const name=surface===''?(locale==='ja'?'空のトークン':'Empty token')
          :/^\u3000+$/.test(surface)?(locale==='ja'?'全角空白':'Ideographic space')
          :(locale==='ja'?'空白':'Whitespace');
        button.lang=locale;
        button.setAttribute('aria-label',name);
      }
    }
  }
  const rootLabel=()=>options.locale==='ja'?'文の中心':'heads the sentence';

  function renderTokenDetails(){
    const {locale}=options;
    if(!inspecting)return;
    dismiss();
    const {data:tokenData,tokenIndex:index,attributeKey:field,attributeMember:previous}=inspecting;
    const members=attributeMembers(tokenData.tokens[index].attributes[field]);
    const attributeMember=previous!==undefined&&members.includes(previous)?previous:members[0];
    inspecting.attributeMember=attributeMember;
    const details=detailsOf(tokenData.tokens,index,inspecting.row,options.valueNames,locale,rootLabel());
    const row=({key,name,values}:DetailRow)=>{
      const label=name?`${escape(name)} <code>${escape(key)}</code>`:escape(key);
      if (!values.length) return `<div class="attribute-row"><span>${label}</span><span>${locale==='ja'?'値なし':'No values'}</span></div>`;
      return values.map(({value,gloss})=>{
        const selected=field===key&&attributeMember===value;
        const translation=gloss&&gloss!==value?` <span class="attribute-gloss">${escape(gloss)}</span>`:'';
        return `<button type="button" data-attribute="${escape(key)}" data-member="${escape(value)}" class="attribute-row ${selected?'selected':''}" aria-pressed="${selected}"><span>${label}</span><span class="attribute-value"><strong>${escape(value)}</strong>${translation}</span></button>`;
      }).join('');
    };
    const more=attributes.querySelector<HTMLDetailsElement>(':scope>details')?.open??false,expanded=attributes.querySelector<HTMLDetailsElement>('.attribute-more')?.open??false;
    const roles=details.roles.join(', ');
    const place=locale==='ja'?{span:'一致範囲の語です。',bound:`パターンの条件で結び付いた語（${roles}）です。一致範囲の外にあります。`,outside:'一致範囲の外の語です。'}[details.place]:{span:'This word is inside the match.',bound:`The pattern's condition binds this word as ${roles}; it lies outside the match.`,outside:'This word is outside the match.'}[details.place];
    const annotations=(tokenData.spans??[]).flatMap((span,id)=>{
      if(index<span.start||index>=span.end)return [];
      const end=Math.min(span.end,span.start+12);
      const unit=textOf(tokenData.tokens.slice(span.start,end))+(end<span.end?'…':'');
      return [`<li><strong>${escape(span.kind)} #${id}</strong> ${escape(unit)}${span.label?` (${escape(span.label)})`:''}${span.head!=null?` · ${locale==='ja'?'主辞':'head'} ${escape(surfaceOf(tokenData.tokens[span.head]))}`:''}${span.governor!=null?` → #${span.governor}`:''}</li>`];
    }).join('');
    attributes.innerHTML=`<details><summary>${locale==='ja'?'詳しく':'Details'}</summary><p class="attribute-span">${escape(place)}</p>${annotations?`<ul>${annotations}</ul>`: ''}<div class="attribute-basics">${details.basics.map(row).join('')}</div>${details.all?`<details class="attribute-more"><summary>${locale==='ja'?'全属性':'All attributes'} (${details.all.length})</summary><div class="attribute-all">${details.all.map(row).join('')}</div></details>`:''}</details>`;
    attributes.querySelector<HTMLDetailsElement>(':scope>details')!.open=more;const all=attributes.querySelector<HTMLDetailsElement>('.attribute-more');if(all)all.open=expanded;
  }

  function renderEvidence(){
    const {locale}=options;
    const values=inspecting?matchValues(inspecting.row,locale):[];
    valueList.hidden=!values.length;
    valueList.innerHTML=values.map(({label,value})=>`<div><dt>${escape(label)}</dt><dd>${escape(value)}</dd></div>`).join('');
    if(inspecting)dependencies.show(inspecting.data,inspecting.words,options.corpusLang(inspecting.run.dataset),locale,options.valueNames,rootLabel());
  }

  function updateAddButton({tokenIndex,attributeKey,attributeMember}: Inspection){
    add.disabled=attributeMember===undefined||conditions.some(
      condition=>condition.tokenIndex===tokenIndex&&condition.key===attributeKey&&condition.value===attributeMember,
    );
  }

  function renderComposer(){
    if(!inspecting)return;
    updateAddButton(inspecting);
    const {locale}=options, tokenData=inspecting.data;
    testBuilder.hidden=!conditions.length&&!edge;if(testBuilder.hidden)return;
    $('ol',testBuilder).innerHTML=conditions.map((condition,index)=>`<li><span>${escape(tokenData.tokens[condition.tokenIndex]?surfaceOf(tokenData.tokens[condition.tokenIndex]):'')} · <code>${escape(condition.key)}=${escape(condition.value)}</code></span> <button type="button" data-remove-condition="${index}" aria-label="${escape((locale==='ja'?'条件を削除: ':'Remove condition: ')+condition.key+'='+condition.value)}">${locale==='ja'?'削除':'Remove'}</button></li>`).join('');
    $('#pattern-preview').textContent=edge?`probe := any_order(head:[], dependent:[]) where $head -[${edge}]-> $dependent.`:patternSource(conditions);
    $('#use-pattern').textContent=locale==='ja'?'このパターンで検索':'Search this pattern';
    $('#clear-pattern').textContent=locale==='ja'?'条件を消去':'Clear conditions';
  }
  const dismiss = () => { if(add.matches(":popover-open"))add.hidePopover(); };
  window.addEventListener("resize",dismiss);
  document.addEventListener("scroll",dismiss,true);
  add.addEventListener('keydown',event=>{
    if(event.key==='Escape')event.stopPropagation();
  });
  add.addEventListener('click',()=>{
    dismiss();
    if(!inspecting)return;
    const {tokenIndex,attributeKey:key,attributeMember:value}=inspecting;if(value===undefined)return;
    edge=undefined;conditions=addCondition(conditions,{tokenIndex,key,value});
    renderComposer();
  });
  testBuilder.addEventListener('click',event=>{
    const button=(event.target as Element).closest<HTMLButtonElement>('[data-remove-condition]');
    if(!button)return;
    const removed=Number(button.dataset.removeCondition);
    conditions=conditions.filter((_,index)=>index!==removed);
    renderComposer();
  });
  $('#clear-pattern').addEventListener('click',()=>{edge=undefined;conditions=[];renderComposer();});
  $('#use-pattern').addEventListener('click',()=>{
    if(!inspecting||testBuilder.hidden)return;
    options.search(inspecting.run,inspecting.row,$('#pattern-preview').textContent!);
  });

  tokenRibbon.addEventListener('click',event=>{
    const button=(event.target as Element).closest<HTMLButtonElement>('[data-token]');
    if(!button||!inspecting)return;
    const index=Number(button.dataset.token);
    if(start!==undefined){
      const lo=Math.min(start,index),hi=Math.max(start,index);
      conditions=inspecting.data.tokens.slice(lo,hi+1).map(token=>({tokenIndex:token.index,key:'text',value:token.attributes.text}));
      start=undefined;edge=undefined;labelPhrase();renderComposer();$('#use-pattern').focus();return;
    }
    if(index!==inspecting.tokenIndex){
      tokenRibbon.children[inspecting.tokenIndex].setAttribute('aria-pressed','false');
      button.setAttribute('aria-pressed','true');
      inspecting.tokenIndex=index;
      renderTokenDetails();
      updateAddButton(inspecting);
    }
    $<HTMLDetailsElement>('#token-attributes>details').open=true;
  });
  attributes.addEventListener('click',event=>{
    const button=(event.target as Element).closest<HTMLButtonElement>('[data-attribute]');
    if(!button||!inspecting)return;
    const {attribute,member}=button.dataset;
    if(attribute===undefined||member===undefined)return;
    if(attribute!==inspecting.attributeKey||member!==inspecting.attributeMember){
      inspecting.attributeKey=attribute;
      inspecting.attributeMember=member;
      for(const item of attributes.querySelectorAll<HTMLButtonElement>('[data-attribute]')){
        const selected=item.dataset.attribute===attribute&&item.dataset.member===member;
        if(item.getAttribute('aria-pressed')===String(selected))continue;
        item.classList.toggle('selected',selected);
        item.setAttribute('aria-pressed',String(selected));
      }
      updateAddButton(inspecting);
    }
    button.focus({preventScroll:true});
    if(add.disabled||add.matches(':popover-open'))return;
    add.showPopover();
    const rect=button.getBoundingClientRect();
    add.style.left=Math.max(4, Math.min(rect.right-add.offsetWidth,document.documentElement.clientWidth-add.offsetWidth-4))+'px';
    add.style.top=(rect.top>=add.offsetHeight+4?rect.top-add.offsetHeight-4:rect.bottom+4)+'px';
    add.focus({preventScroll:true});
  });

  return {
    show, clear, localize, focusedSentence,
    get current(): Match | null { return inspecting; },
    rowFor(runId: string) {
      return inspecting?.run.id === runId ? inspecting.row : undefined;
    },
  };
}
