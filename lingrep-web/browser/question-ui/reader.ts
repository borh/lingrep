import { positionPassage } from "../passage.js";
import { documentView } from './pages.js';
import { readerLabels, serviceURL } from './service.js';
import {
  element as $, escapeHtml as escape, errorMessage, documentTitle, metadataValueLink,
  type Locale, type MatchRecord, type RunSnapshot, type SourceLink, type SourceLinks, type WorkFile,
} from './model.js';

export async function localizeFragment(root: HTMLElement, getLocale: () => Locale) {
  let dict: Record<string,string>,requested: Locale;
  do {
    requested=getLocale();
    dict=await readerLabels(requested);
  } while(requested!==getLocale());
  const text=(node:HTMLElement,key:string|undefined)=>{
    const template=dict[key??''];
    if(!template)return null;
    let args: Record<string,string>={};
    try {args=JSON.parse(node.dataset.i18nArgs??'{}');} catch {}
    return template.replace(/\{(\w+)\}/g,(slot,name)=>args[name]??slot);
  };
  for (const node of root.querySelectorAll<HTMLElement>('[data-i18n],[data-i18n-title],[data-i18n-aria-label]')) {
    const content=text(node,node.dataset.i18n),title=text(node,node.dataset.i18nTitle),label=text(node,node.dataset.i18nAriaLabel);
    if(content!==null)node.textContent=content;
    if(title!==null)node.title=title;
    if(label!==null)node.setAttribute('aria-label',label);
  }
}

interface ReaderOptions {
  getLocale(): Locale;
  fieldAction(key:string,value:string): (()=>void)|null;
  linksFor(row: MatchRecord): SourceLinks;
  documentHref(run: RunSnapshot, row: MatchRecord, document: number): string;
  onClose(): void;
}

export function mountReader(tokenLab: HTMLElement, options: ReaderOptions) {
  const isJapanese=()=>options.getLocale()==='ja';
  const sourceRow=(id:string)=>{const row=document.createElement('p');row.id=id;row.className='source-links';row.setAttribute('role','group');row.setAttribute('aria-labelledby',`${id}-label`);row.hidden=true;return row;};
  const tokenSourceLinks=sourceRow('token-source-links');tokenLab.querySelector(':scope>header')!.after(tokenSourceLinks);
  const readerPanel=$<HTMLDialogElement>('#inspector');
  const nav=$('.reader-document-nav',readerPanel);
  const links=nav.querySelectorAll<HTMLAnchorElement>('[data-reader-document]');
  const body=$('#document-body',readerPanel);
  const readerSourceLinks=sourceRow('inspector-source-links');$('#inspect-origin').after(readerSourceLinks);
  const externalIcon='<svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true" focusable="false"><path d="M7 1.75h3.25V5M10.25 1.75 5.75 6.25M8.75 7.5v2.25a.5.5 0 0 1-.5.5h-6a.5.5 0 0 1-.5-.5v-6a.5.5 0 0 1 .5-.5H4.5" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/></svg>';
  const externalLink=(href:string,labelHTML:string,title?:string)=>`<a href="${escape(href)}" target="_blank" rel="noopener noreferrer"${title?` title="${escape(title)}"`:''}>${labelHTML}${externalIcon}<span class="visually-hidden">${escape(isJapanese()?'（新しいタブで開く）':' (opens in a new tab)')}</span></a>`;
  const atMatchTitle=()=>isJapanese()?'この用例を強調して開きます':'Opens with this match highlighted';
  function sourceLinkHTML(link:SourceLink):string{
    const ja=isJapanese();
    switch(link.kind){
      case 'soranoha-reader':return externalLink(link.href,escape(link.atMatch?(ja?'Soranohaで用例を見る':'View match on Soranoha'):(ja?'Soranohaで見る':'View on Soranoha')),link.atMatch?atMatchTitle():undefined);
      case 'source':return externalLink(link.href,escape(link.text),link.href);
      case 'doi':return externalLink(link.href,'DOI',link.text);
      case 'release-doi':return externalLink(link.href,escape(ja?'公開版DOI':'DOI (release)'),ja?`${link.text}：この作品を収録した公開版のDOI`:`${link.text}: the DOI of the release that contains this work`);
    }
  }
  const workFileHTML=(file:WorkFile)=>externalLink(file.href,file.kind==='tei'?'<abbr title="Text Encoding Initiative XML">TEI</abbr>':escape(isJapanese()?'プレーンテキスト':'Plaintext'),file.atMatch?atMatchTitle():undefined);
  function fillSourceRow(container:HTMLElement,label:string,links:readonly string[]){
    container.hidden=!links.length;
    container.innerHTML=`<span class="source-links-label" id="${container.id}-label">${escape(label)}</span>${links.join('')}`;
  }
  function renderSourceLinks(container:HTMLElement,row:MatchRecord){fillSourceRow(container,isJapanese()?'出典':'Source',options.linksFor(row).source.map(sourceLinkHTML));}
  const IDENTIFIER=/^(?:[a-z0-9]+:)?[0-9a-f]{32,}$/i;
  function renderReaderMetadata(row:MatchRecord){
    const panel=body.querySelector<HTMLElement>('.reading-metadata');
    if(!panel)return;
    for(const field of panel.querySelectorAll('.provenance-field')){
      const key=field.querySelector('dt')?.textContent?.trim()??'';
      for(const item of field.querySelectorAll<HTMLElement>('.provenance-values>li')){
        const value=item.dataset.value??=item.textContent??'',href=metadataValueLink(key,value);
        const action=options.fieldAction(key,value);
        if(href)item.innerHTML=externalLink(href,escape(value));
        else if(action){
          const button=document.createElement('button');
          button.type='button';button.className='doc-blank';button.textContent=value;
          button.title=isJapanese()?'文書の条件を編集':'Edit document condition';
          button.onclick=action;item.replaceChildren(button);
        }else item.textContent=value;
      }
    }
    const identifiers=[...panel.querySelectorAll<HTMLElement>(':scope>dl>.provenance-field')].filter(field=>{const values=[...field.querySelectorAll('.provenance-values>li')];return values.length>0&&values.every(item=>IDENTIFIER.test(item.textContent?.trim()??''));});
    let disclosure=panel.querySelector<HTMLDetailsElement>(':scope>.reading-identifiers');
    if(identifiers.length&&!disclosure){disclosure=document.createElement('details');disclosure.className='reading-identifiers';disclosure.append(document.createElement('summary'),document.createElement('dl'));panel.append(disclosure);}
    if(disclosure){disclosure.querySelector('dl')!.append(...identifiers);disclosure.querySelector('summary')!.textContent=isJapanese()?'識別子':'Identifiers';}
    const {files,filesPinned}=options.linksFor(row);
    let group=panel.querySelector<HTMLElement>('#inspector-source-files');
    if(!files.length){group?.remove();return;}
    if(!group){group=sourceRow('inspector-source-files');panel.prepend(group);}
    fillSourceRow(group,filesPinned?(isJapanese()?'この公開版のファイル':'Files in this release'):(isJapanese()?'ファイル':'Files'),files.map(workFileHTML));
  }

  const readerStatus=document.createElement('p');readerStatus.className='reader-status';readerStatus.setAttribute('role','status');body.before(readerStatus);
  let readerContent:{key:string;row:MatchRecord}|null=null;
  const readerDisabled=new WeakMap<HTMLButtonElement,boolean>();
  let readerTarget:{key:string;run:RunSnapshot;row:MatchRecord;navigation:AbortController;body?:AbortController}|null=null;

  function localize(example?:MatchRecord){
    if(example)renderSourceLinks(tokenSourceLinks,example);
    const row=readerContent?.row??readerTarget?.row;
    if(row)renderSourceLinks(readerSourceLinks,row);
    if(readerContent){
      renderReaderMetadata(readerContent.row);
      void localizeFragment(body,options.getLocale).catch(()=>{});
    }
    const ja=isJapanese();
    for(const link of links){
      link.textContent=Number(link.dataset.readerDocument)<0
        ?(ja?'前の文書':'Previous document'):(ja?'次の文書':'Next document');
    }
    nav.setAttribute('aria-label',ja?'文書の移動':'Document navigation');
  }

  function updateReaderNavigation() {
    nav.querySelector('[data-reader-retry]')?.remove();
    for(const link of links){link.setAttribute('aria-disabled','true');link.removeAttribute('href');}
    if(readerTarget?.run.phase!=='complete'){nav.removeAttribute('aria-busy');return;}
    const {run,row,navigation:{signal}}=readerTarget;
    nav.setAttribute('aria-busy','true');
    void documentView(run,row.pattern).readerNeighbors(row.document_ordinal,signal).then(page=>{
      if(signal.aborted)return;
      nav.setAttribute('aria-busy','false');
      for(const link of links){
        const target=Number(link.dataset.readerDocument)<0?page.previous_document:page.next_document;
        link.setAttribute('aria-disabled',String(target==null));
        if(target!=null)link.setAttribute('href',options.documentHref(run,row,target));
      }
    }).catch(error=>{
      if(signal.aborted)return;
      nav.setAttribute('aria-busy','false');
      const retry=document.createElement('button');retry.type='button';retry.dataset.readerRetry='';retry.textContent=isJapanese()?'文書の移動を再読み込み':'Retry document navigation';retry.title=errorMessage(error);retry.addEventListener('click',updateReaderNavigation);nav.append(retry);
    });
  }

  function stopReading(){
    readerTarget?.navigation.abort();
    readerTarget?.body?.abort();
    readerTarget=null;
  }
  function openReader(run:RunSnapshot,row:MatchRecord){
    stopReading();
    readerTarget={key:`${run.id}:${row.corpus_sentence_ordinal}`,run,row,navigation:new AbortController()};
    if(!readerPanel.open){
      tokenLab.after(readerPanel);
      readerPanel.show();
      readerPanel.setAttribute('aria-modal','false');
      tokenLab.classList.add('reading');
      readerPanel.scrollIntoView({block:'start'});
    }
    updateReaderNavigation();
    return readDocument();
  }
  readerPanel.addEventListener('close',()=>{
    if(readerPanel.open)return;
    stopReading();
    tokenLab.classList.remove('reading');
    readerContent=null;
    readerStatus.replaceChildren();
    body.replaceChildren();
    body.removeAttribute('aria-busy');
    options.onClose();
  });
  function renderReaderHeading(row:MatchRecord,title:string){
    $('#inspect-title').textContent=title;
    $('#inspect-origin').textContent=row.pattern;
    renderSourceLinks(readerSourceLinks,row);
  }
  async function readDocument(path:string|null=null) {
    if(!readerTarget)return;
    readerTarget.body?.abort();
    readerTarget.body=new AbortController();
    const {key,run,row,body:{signal}}=readerTarget;
    const title=documentTitle(row);
    readerStatus.classList.remove('error');readerStatus.textContent=isJapanese()?`${title}を読み込んでいます…`:`Loading ${title}…`;body.setAttribute('aria-busy','true');
    for(const button of body.querySelectorAll<HTMLButtonElement>('button')){
      if(!readerDisabled.has(button))readerDisabled.set(button,button.disabled);
      button.disabled=readerContent?.key!==key||readerDisabled.get(button)!;
    }
    if(!readerContent){renderReaderHeading(row,title);body.textContent=isJapanese()?'原文を読み込んでいます…':'Loading the original text…';}
    try {
      const url=path??`api/read/${run.dataset}/${row.corpus_sentence_ordinal}/${row.span.start}/${row.span.end}/document`;
      const response=await fetch(serviceURL(url),{signal});
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const html=await response.text();
      if (signal.aborted) return;
      const parsed=new DOMParser().parseFromString(html,'text/html');
      parsed.querySelectorAll<HTMLElement>('script,style').forEach(element=>element.remove());
      await localizeFragment(parsed.body,options.getLocale);
      if(signal.aborted)return;
      parsed.body.querySelector('.reading-heading')?.remove();
      body.replaceChildren(...parsed.body.childNodes);
      if(readerContent&&readerContent.row!==row)renderReaderHeading(row,title);
      readerContent={key,row};
      renderReaderMetadata(row);
      readerStatus.replaceChildren();
      positionPassage(body,path??"");
      for (const button of body.querySelectorAll<HTMLElement>('[hx-get]')) {
        const href=button.getAttribute('hx-get')!;
        button.removeAttribute('hx-get');
        button.addEventListener('click',event=>{if(readerTarget?.key!==key){event.preventDefault();return;}void readDocument(href);});
      }
    } catch(error) {
      if(signal.aborted)return;
      readerStatus.classList.add('error');readerStatus.textContent=(isJapanese()?`${title}を読み込めませんでした。`:`Could not load ${title}. `)+errorMessage(error)+(readerContent?(isJapanese()?' 前の原文を表示しています。':' Previous text remains visible. '):' ');
      if(!readerContent)body.replaceChildren();
      const retry=document.createElement('button');retry.type='button';retry.dataset.readRetry='';retry.textContent=isJapanese()?'原文を再読み込み':'Retry reading';retry.addEventListener('click',()=>readDocument(path));readerStatus.append(retry);
    }finally{if(!signal.aborted)body.setAttribute('aria-busy','false');}
  }

  return {
    panel:readerPanel, open:openReader, localize,
    showSource(row:MatchRecord){renderSourceLinks(tokenSourceLinks,row);}
  };
}
