import {element as $, escapeHtml as esc, errorMessage, type CompletedSnapshot, type Locale} from './model.js';
import {request, ServiceError} from './service.js';

interface Change {gained:boolean; pattern:string; document:number; sentence:number; sequence:number; start:number; end:number}
interface Difference {gained:number; lost:number; documents:number; sentences:[number,number]; rows:Change[]; total:number}

export function compareRuns(open:(run:CompletedSnapshot,change:Change)=>void){
  const root=$('#difference');
  let baseline:CompletedSnapshot|null=null;
  let target:CompletedSnapshot|null=null;
  let pending:AbortController|undefined;
  let language:Locale='en';
  const text=(en:string,ja:string)=>language==='ja'?ja:en;

  function render(current:CompletedSnapshot|null,locale:Locale){
    if(target===current&&language===locale)return;
    target=current;language=locale;
    pending?.abort();
    root.hidden=!baseline;
    root.replaceChildren();
    if(!baseline)return;
    const {source,where,dataset}=baseline;
    root.innerHTML=`<details><summary>${text('Baseline','基準')} · ${esc(dataset)}</summary><code>${esc(where)}</code><pre>${esc(source)}</pre></details>
      <button type="button" data-unpin>${text('Unpin','固定解除')}</button> <span role="status"></span><div class="changes"></div>`;
    $('[data-unpin]',root).onclick=()=>{pending?.abort();baseline=null;root.hidden=true;root.replaceChildren();};
    if(!current||current.id===baseline.id)return;
    const status=$('[role=status]',root);
    if(dataset!==current.dataset||current.contract_run?.analysis_identity!==baseline.contract_run?.analysis_identity){
      status.textContent=text('Choose the same corpus and analysis to compare.','同じコーパスと解析を選んでください。');return;
    }
    const before=baseline;
    const list=$('.changes',root);
    let summary:Difference|undefined;
    async function load(after:CompletedSnapshot,offset=0,filter?:boolean){
      pending?.abort();
      const {signal}=pending=new AbortController();
      status.textContent=text('Comparing matches…','用例を比較中…');
      list.replaceChildren();
      const query=new URLSearchParams({baseline:before.id,offset:String(offset)});
      if(summary)query.set("rows_only","true");
      if(filter!==undefined)query.set('gained',String(filter));
      try{
        const url=`api/questions/runs/${after.id}/difference?${query}`;
        let rows:Change[];
        if(summary)({rows}=await request<{rows:Change[]}>(url,{signal}));
        else {
          const data=await request<Difference>(url,{signal});
          if(signal.aborted)return;
          summary=data;rows=data.rows;
        }
        if(signal.aborted)return;
        const {gained,lost,documents,sentences}=summary;
        const total=filter===undefined?gained+lost:filter?gained:lost;
        const n=(value:number)=>value.toLocaleString(language);
        const rate=(run:CompletedSnapshot,den:number)=>den? (1000*Object.values(run.counts).reduce((a,b)=>a+b,0)/den).toLocaleString(language,{maximumFractionDigits:3}):'—';
        status.textContent='';
        const show=(label:string,mode?:boolean)=>{
          const button=document.createElement('button');
          button.textContent=label;button.type='button';button.setAttribute('aria-pressed',String(mode===filter));
          button.onclick=()=>void load(after,0,mode);
          status.append(button);
        };
        show(text(`${n(gained+lost)} changes`,`差分 ${n(gained+lost)} 件`));
        show(text(`+${n(gained)} gained`,`増加 +${n(gained)}`),true);
        show(text(`−${n(lost)} lost`,`減少 −${n(lost)}`),false);
        status.append(text(` · ${n(documents)} documents · ${rate(before,sentences[0])} → ${rate(after,sentences[1])} per 1,000 searched sentences`,
          ` · ${n(documents)} 文書 · 検索対象 1,000 文あたり ${rate(before,sentences[0])} → ${rate(after,sentences[1])} 件`));
        if(!total)return;
        const details=document.createElement('details');
        details.open=query.has('rows_only');
        details.innerHTML=`<summary>${text('Inspect changes','差分を見る')} · ${n(offset+1)}–${n(offset+rows.length)} / ${n(total)}</summary>`;
        for(const [page,label] of [[offset-40,text('Previous','前へ')],[offset+40,text('Next','次へ')]] as const){
          if(page<0||page>=total)continue;
          const button=document.createElement('button');button.type='button';button.textContent=label;
          button.onclick=()=>void load(after,page,filter);details.append(button);
        }
        for(const row of rows){
          const link=document.createElement('button');
          link.type='button';link.className='change';
          link.textContent=`${row.gained?'+':'−'} ${row.pattern} · ${text('Document','文書')} ${row.document+1} · ${text('Sentence','文')} ${row.sentence+1} · [${row.start}, ${row.end})`;
          link.onclick=()=>open(row.gained?after:before,row);
          details.append(link);
        }
        list.append(details);
        if(details.open)$('summary',details).focus({preventScroll:true});
      }catch(error){
        if(!signal.aborted)status.textContent=error instanceof ServiceError&&error.status===410?
          text('A run expired. Run both questions again.','結果の保存期間が切れました。両方の検索を再実行してください。'):errorMessage(error);
      }
    }
    void load(current);
  }
  return {render,get baseline(){return baseline;},pin(run:CompletedSnapshot,current:CompletedSnapshot|null,locale:Locale){
    baseline=run;target=null;render(current,locale);
  }};
}
