import { request } from './service.js';
import { element as $, errorMessage, escapeHtml as esc } from './model.js';
import type { Configuration, Locale, MetadataValue, MetadataCondition, MetadataResult, QuestionControls, QuestionSettings, Field } from './model.js';
export const tokenLiteral = (value: string) => [...String(value)].map(c=>/[\p{L}\p{N}\p{M}_-]/u.test(c)?c:c.codePointAt(0)!<=0xffff?'\\u'+c.codePointAt(0)!.toString(16).padStart(4,'0'):c).join('');
const writableText = (value: string) => !/["\n\r\0]/.test(value);
const writableKey = (key: string) => key.length > 0 && writableText(key);
const scopeValue = (value: MetadataValue) => typeof value==='string'?'"'+value+'"':String(value);
export function scopeClause(metadata: Record<string,MetadataCondition>, raw='') {
  const clauses=[];
  if(raw.trim()) clauses.push(raw.trim());
  for(const [key,condition] of Object.entries(metadata)) {
    const selector=`@document.${key}`;
    const field=/[\p{White_Space}&|(){},=!<>]/u.test(key)?scopeValue(selector):selector;
    if(condition.numeric) {
      if(condition.min!==''&&condition.min!=null) clauses.push(`${field} >= ${Number(condition.min)}`);
      if(condition.max!==''&&condition.max!=null) clauses.push(`${field} <= ${Number(condition.max)}`);
    } else if(condition.values?.length) {
      if(condition.list) {
        const tests=condition.values.map(v=>`${field} ${condition.exclude?'not contains':'contains'} ${scopeValue(v)}`);
        clauses.push(tests.length===1?tests[0]:`(${tests.join(condition.exclude?' & ':' | ')})`);
      } else clauses.push(`${field} ${condition.exclude?'not in':'in'} {${condition.values.map(scopeValue).join(', ')}}`);
    }
  }
  if(raw.trim()&&clauses.length>1)clauses[0]=`(${clauses[0]})`;
  return clauses.join(' & ');
}

export function metadataValueLabel(config: Pick<Configuration,'labels'>,field: string,value: MetadataValue,locale: Locale,fallback=String(value)): string {
  const names=typeof value==='string'?config.labels?.[`@document.${field}`]?.values?.[value]?.labels:undefined;
  const name=names?.[locale];
  return name===undefined?(names?String(value):fallback):name===value?String(value):`${value} ${name}`;
}
export function numberDragDelta(distance: number,step=1,precise=false): number {
  const steps=Math.trunc(distance/8);
  return Math.sign(steps)*Math.min(Number.MAX_SAFE_INTEGER,Math.round(precise||Math.abs(steps)<=4?Math.abs(steps):4+4*Math.expm1((Math.abs(steps)-4)/4))*step);
}
function paintNumber(input: HTMLInputElement){input.style.width=`${Math.max(2,String(input.value||input.placeholder).length)+.8}ch`;}
function clampNumber(input: HTMLInputElement,commit=true){
  if(input.value!==''&&Number.isFinite(input.valueAsNumber))input.value=String(Math.max(commit&&input.min!==''?Number(input.min):-Number.MAX_SAFE_INTEGER,Math.min(input.max!==''?Number(input.max):Number.MAX_SAFE_INTEGER,input.valueAsNumber)));
  paintNumber(input);
}
/** Says in #reading-clamp when `input` no longer holds the number typed into it, `typed`, because that number lay outside its bounds; a number kept while `typing` clears the note. */
function announceClamp(input: HTMLInputElement,typed: string,typing: boolean){
  const note=document.querySelector('#reading-clamp');if(!note)return;
  const ja=document.documentElement.lang==='ja',value=input.value,examples=input.id==='line-limit';
  if(typed===value||typed===''){if(typing)note.textContent='';return;}
  note.textContent=Number(typed)>Number(value)
    ?(examples?(ja?`表示できる用例は最大 ${value} 件です。`:`At most ${value} matches can be shown.`):(ja?`前後の文脈は最大 ${value} トークンです。`:`Context is at most ${value} tokens.`))
    :(examples?(ja?`表示する用例は ${value} 件以上です。`:`At least ${value} match is shown.`):(ja?`前後の文脈は ${value} トークン以上です。`:`Context is at least ${value} tokens.`));
}
export function scrubNumber(input: HTMLInputElement, changed: (dragging: boolean)=>void, committed=()=>{}) {
  let drag: {id:number;x:number;lastX:number;value:number;moved:boolean;precise:boolean} | undefined;
  input.title=document.documentElement.lang==='ja'?'左右にドラッグ、または数値を入力。Shift キーで細かく調整':'Drag horizontally or type a number. Hold Shift for precise dragging';
  const announced=(clamp:()=>void,typing:boolean)=>{const typed=input.value;clamp();announceClamp(input,typed,typing);};
  input.addEventListener('input',()=>{announced(()=>clampNumber(input,false),true);if(input.checkValidity()){input.removeAttribute('aria-invalid');changed(false);}});
  input.addEventListener('change',()=>{const previous=input.value;announced(()=>clampNumber(input),false);const valid=input.checkValidity();input.setAttribute('aria-invalid',String(!valid));if(valid&&input.value!==previous)changed(false);committed();});
  input.addEventListener('pointerdown',event=>{
    if(event.button!==0)return;
    drag={id:event.pointerId,x:event.clientX,lastX:event.clientX,value:Number(input.value||input.placeholder),moved:false,precise:event.shiftKey};
    input.setPointerCapture(event.pointerId);
  });
  input.addEventListener('pointermove',event=>{
    if(!drag||event.pointerId!==drag.id)return;
    if(event.shiftKey!==drag.precise){drag.x=drag.lastX;drag.value=Number(input.value||input.placeholder);drag.precise=event.shiftKey;}
    drag.lastX=event.clientX;
    const delta=numberDragDelta(event.clientX-drag.x,Number(input.step||1),drag.precise);
    if(!delta&&!drag.moved)return;
    if(!drag.moved){drag.moved=true;input.setPointerCapture(event.pointerId);}
    event.preventDefault();input.value=String(drag.value+delta);clampNumber(input);changed(true);
  });
  const finish=(event: PointerEvent)=>{if(!drag||event.pointerId!==drag.id)return;if(drag.moved)committed();drag=undefined;};
  input.addEventListener('pointerup',finish);input.addEventListener('pointercancel',finish);
  input.addEventListener('lostpointercapture',()=>{if(drag?.moved)committed();drag=undefined;});
  paintNumber(input);
}
const hiddenMetadataFields=new Set(['identifier','filename','source_bundle_hash','source_content_hash','release','url','doi']);

export function questionSettings(params: URLSearchParams): QuestionSettings {
  const metadata: Record<string,MetadataCondition>=Object.create(null);
  const parsed: unknown=JSON.parse(params.get('metadata')??'{}');
  if(!parsed||typeof parsed!=='object'||Array.isArray(parsed))throw new Error('The document conditions are invalid. Open a new question.');
  for(const [key,raw] of Object.entries(parsed)) {
    if(!writableKey(key)||!raw||typeof raw!=='object'||Array.isArray(raw))throw new Error('The document conditions are invalid.');
    const value=raw as Record<string,unknown>;
    if(value.numeric===true){
      if(typeof value.min!=='string'||typeof value.max!=='string'||[value.min,value.max].some(bound=>bound!==''&&!Number.isFinite(Number(bound)))||value.min!==''&&value.max!==''&&Number(value.min)>Number(value.max))throw new Error('The saved numeric range is invalid.');
      metadata[key]={numeric:true,min:value.min,max:value.max};
    } else {
      if(typeof value.list!=='boolean'||typeof value.exclude!=='boolean'||!Array.isArray(value.values)||!value.values.every(v=>typeof v==='string'?writableText(v):typeof v==='number'&&Number.isFinite(v)||typeof v==='boolean'))throw new Error('The saved metadata values are invalid.');
      const labels=value.labels&&typeof value.labels==='object'&&!Array.isArray(value.labels)&&Object.values(value.labels).every(v=>typeof v==='string')?value.labels as Record<string,string>:undefined;
      metadata[key]={list:value.list,exclude:value.exclude,values:value.values as MetadataValue[],labels};
    }
  }
  const number=(key:string,fallback:number,min:number,max:number)=>{const value=Number(params.get(key)??fallback);return Number.isFinite(value)?Math.max(min,Math.min(max,Math.round(value))):fallback;};
  return {metadata,raw:params.get('raw')??(params.has('metadata')?'':params.get('where')??''),context:number('context',12,0,24),lines:number('lines',20,1,Number.MAX_SAFE_INTEGER)};
}

export function questionConfig(){
  return request<Configuration>('api/questions/config');
}

export function initMetadata(config: Pick<Configuration,'labels'>, state: Pick<QuestionSettings,'metadata'|'raw'>,
  corpus: HTMLSelectElement|HTMLInputElement, getLocale:()=>Locale, changed:(commit:boolean)=>void, cancelPending?:()=>void){
  const picker = $('#metadata-picker');
  const captions=[...picker.querySelectorAll<HTMLElement>('[data-ja]')].map(node=>({node,en:node.textContent!}));
  const toggle = $<HTMLButtonElement>('#scope-toggle');
  const selector = $<HTMLSelectElement>('#metadata-field');
  const queryBox = $<HTMLInputElement>('#metadata-query');
  const exclude = $<HTMLInputElement>('#metadata-exclude');
  const values = $('#metadata-values');
  const next = $<HTMLButtonElement>('#metadata-next');
  const back = $<HTMLButtonElement>('#metadata-previous');
  const status = $('#metadata-state');
  let fields: Field[] = [];
  let after = '';
  let previous: string[] = [];
  let fieldRead: AbortController | undefined;
  let valueRead: AbortController | undefined;
  let valueTimer: ReturnType<typeof setTimeout> | undefined;
  const metadataURL = () => `api/questions/data/${corpus.value}/metadata`;
  const text=(en: string,ja: string)=>getLocale()==='ja'?ja:en;
  function localizeNumberErrors(){
    $('#metadata-validation').textContent=text('Use whole numbers within this field’s bounds, with the minimum no greater than the maximum.','項目の範囲内の整数で、下限が上限を超えない値を入力してください。');
  }
  const label=(field: string,locale=getLocale())=>config.labels?.[`@document.${field}`]?.labels?.[locale]??(locale==='en'?field.replaceAll('_',' '):field);
  function changedScope(runSearch=true) {
    state.raw=$<HTMLInputElement>('#where').value;
    renderChips();changed(runSearch);
  }
  function conditions(locale: Locale): [string,string][] {
    const labels: [string,string][]=[];
    for(const [key,condition] of Object.entries(state.metadata)) {
      const field=label(key,locale);
      if(condition.numeric) {
        if(condition.min||condition.max)labels.push([key,`${field}: ${condition.min||'…'}–${condition.max||'…'}`]);
      } else if(condition.values.length) {
        const mode=locale==='ja'?(condition.exclude?'除外':'含める'):(condition.exclude?'exclude':'include');
        const values=condition.values.map(value=>{
          const literal=String(value);
          const fallback=condition.labels&&Object.hasOwn(condition.labels,literal)?condition.labels[literal]:literal;
          return metadataValueLabel(config,key,value,locale,fallback);
        });
        labels.push([key,`${field} (${mode}): ${values.join(', ')}`]);
      }
    }
    return labels;
  }
  function renderChips() {
    const active=conditions(getLocale());
    const label=toggle.querySelector('#scope-label');
    if(label)label.textContent=active.length||state.raw?text('selected documents','条件に合う文書'):text('all documents','すべての文書');
    $('#scope-chips').innerHTML=active.map(([key,description])=>`<button type="button" class="scope-chip" data-field="${esc(key)}">${esc(description)}<span aria-hidden="true"> ×</span></button>`).join('');
    for(const button of $('#scope-chips').querySelectorAll<HTMLButtonElement>('button'))button.addEventListener('click',()=>{delete state.metadata[button.dataset.field??''];changedScope();if(button.dataset.field===selector.value)loadValues();});
    const preview=picker.querySelector('#clause-preview');
    if(preview)preview.textContent=scopeClause(state.metadata,state.raw)||text('All documents','すべての文書');
  }
  function renderFields(selected = selector.value) {
    selector.innerHTML = fields.map(f => `<option value="${esc(f.key)}">${esc(label(f.key))} (${f.present.toLocaleString()})</option>`).join('');
    selector.value = selected;
  }
  async function loadFields() {
    fieldRead?.abort();
    fieldRead = new AbortController();
    const {signal} = fieldRead;
    cancelValues();
    fields = [];
    queryBox.value = '';
    selector.replaceChildren();
    values.replaceChildren();
    selector.disabled = queryBox.disabled = exclude.disabled = next.disabled = back.disabled = true;
    $('#metadata-validation').hidden = $('#metadata-vocabulary').hidden = true;
    toggle.disabled = false;
    toggle.removeAttribute('title');
    status.textContent = text('Reading corpus metadata…','コーパスのメタデータを読み込んでいます…');
    try {
      const data = await request<MetadataResult>(metadataURL(), {signal});
      if (signal.aborted) return;
      fields = data.fields.filter(field => !hiddenMetadataFields.has(field.key) && writableKey(field.key));
      status.textContent = '';
      if (!fields.length) {
        if (!state.raw || !picker.contains($('#where'))) {
          closePicker();
          toggle.disabled = true;
          toggle.title = text('This corpus has no document metadata to choose from.','このコーパスの文書には、絞り込みに使える情報（メタデータ）がありません。');
        }
        return;
      }
      selector.disabled = queryBox.disabled = exclude.disabled = false;
      renderFields(fields.some(f => f.key === 'author') ? 'author' : fields[0].key);
      firstValues();
    } catch (error) {
      if (!signal.aborted) status.textContent = errorMessage(error);
    } finally {
      if (!signal.aborted) fieldRead = undefined;
    }
  }
  function cancelValues() {
    if (!valueRead) return;
    clearTimeout(valueTimer);
    valueRead.abort();
    values.replaceChildren();
    finishValues();
  }
  function finishValues() {
    valueRead = undefined;
    values.removeAttribute('aria-busy');
    values.inert = false;
  }
  function firstValues(debounce = false) {
    after = '';
    previous = [];
    loadValues(debounce);
  }
  function loadValues(debounce = false) {
    cancelValues();
    if (picker.hidden) {
      values.replaceChildren();
      return;
    }
    const field = fields[selector.selectedIndex];
    if (!field) return;
    const {key} = field;
    next.disabled = back.disabled = true;
    const condition = state.metadata[key];
    exclude.checked = condition && !condition.numeric ? condition.exclude : false;
    exclude.closest('label')!.hidden = queryBox.hidden = field.numeric;
    $('#metadata-validation').hidden = true;
    $('#metadata-vocabulary').hidden = key !== 'ndc';
    if (field.numeric) return renderRange(field);
    values.setAttribute('aria-busy', 'true');
    values.inert = true;
    valueRead = new AbortController();
    const {signal} = valueRead;
    const read = () => readValues(field, signal);
    if (debounce) valueTimer = setTimeout(read, 120);
    else void read();
  }
  function renderRange({key, min, max}: Extract<Field, {numeric:true}>) {
    const condition = state.metadata[key];
    const bounds = condition?.numeric ? condition : {min:'', max:''};
    values.innerHTML=`<div class="range-fields"><span class="number-range"><input type="number" class="number-span" aria-label="${text('Minimum','下限')}" data-bound="min" aria-describedby="metadata-validation" aria-errormessage="metadata-validation" step="1" min="${min}" max="${bounds.max||max}" value="${esc(bounds.min??'')}" placeholder="${min}"><button type="button" class="range-window" role="slider" tabindex="0" aria-label="${text('Move range','範囲を移動')}" aria-valuemin="${min}" aria-valuemax="${max}">–</button><input type="number" class="number-span" aria-label="${text('Maximum','上限')}" data-bound="max" aria-describedby="metadata-validation" aria-errormessage="metadata-validation" step="1" min="${bounds.min||min}" max="${max}" value="${esc(bounds.max??'')}" placeholder="${max}"></span></div>`;
    const lower=$<HTMLInputElement>('[data-bound=min]'),upper=$<HTMLInputElement>('[data-bound=max]'),windowControl=$('.range-window');
    function validRange() {
      const valid=lower.checkValidity()&&upper.checkValidity();
      for(const input of [lower,upper])input.setAttribute('aria-invalid',String(!input.checkValidity()));
      $('#metadata-validation').hidden=valid;
      localizeNumberErrors();
      return valid;
    }
    function updateRange(dragging=false) {
      lower.max=upper.value||String(max);upper.min=lower.value||String(min);
      if(!validRange()){cancelPending?.();return;}
      state.metadata[key]={numeric:true,min:lower.value,max:upper.value};
      describeRange();
      changedScope(!dragging);
    }
    function commitRange(){if(validRange())changedScope();}
    for(const input of [lower,upper])scrubNumber(input,updateRange,commitRange);
    function describeRange() {
      windowControl.setAttribute('aria-valuenow', lower.value || String(min));
      windowControl.setAttribute('aria-valuetext', `${lower.value || min}–${upper.value || max}`);
    }
    describeRange();
    const moveRange=(delta: number,initialLower=Number(lower.value||min),initialUpper=Number(upper.value||max),dragging=false)=>{
      delta=Math.max(min-initialLower,Math.min(max-initialUpper,delta));
      lower.value=String(initialLower+delta);upper.value=String(initialUpper+delta);updateRange(dragging);
    };
    const page = Math.max(10, Math.round((max - min) / 10));
    const deltas: Record<string, number> = {
      ArrowLeft:-1, ArrowDown:-1, ArrowRight:1, ArrowUp:1,
      PageDown:-page, PageUp:page, Home:-Infinity, End:Infinity,
    };
    windowControl.addEventListener('keydown', event => {
      if (!Object.hasOwn(deltas, event.key)) return;
      event.preventDefault();
      moveRange(deltas[event.key]);
    });
    const beginDrag = (x:number, precise:boolean) => ({
      x, lastX:x, lower:Number(lower.value || min), upper:Number(upper.value || max), precise,
    });
    let drag: ReturnType<typeof beginDrag> | undefined;
    windowControl.addEventListener('pointerdown', event => {
      if (event.button !== 0) return;
      event.preventDefault();
      windowControl.focus();
      windowControl.setPointerCapture(event.pointerId);
      drag = beginDrag(event.clientX, event.shiftKey);
    });
    windowControl.addEventListener('pointermove', event => {
      if (!drag) return;
      if (event.shiftKey !== drag.precise) drag = beginDrag(drag.lastX, event.shiftKey);
      drag.lastX = event.clientX;
      moveRange(numberDragDelta(event.clientX - drag.x, 1, drag.precise), drag.lower, drag.upper, true);
    });
    const finish=()=>{if(drag){drag=undefined;commitRange();}};
    windowControl.addEventListener('pointerup',finish);windowControl.addEventListener('pointercancel',finish);windowControl.addEventListener('lostpointercapture',finish);
  }
  async function readValues(field: Extract<Field, {numeric:false}>, signal: AbortSignal) {
    const key = field.key;
    const query=new URLSearchParams({field:key,q:queryBox.value,after,locale:getLocale()});
    try {
      const data = await request<MetadataResult>(`${metadataURL()}?${query}`, {signal});
      if (signal.aborted) return;
      const condition = state.metadata[key];
      const selected = condition && !condition.numeric ? condition.values : [];
      values.innerHTML=data.values.map((item,i)=>`<label class="metadata-value"><input type="checkbox" data-value="${i}" ${selected.includes(item.value)?'checked':''} ${typeof item.value==='string'&&!writableText(item.value)?'disabled':''}><span>${esc(item.label)}</span><span class="value-count">${item.documents.toLocaleString()}</span></label>`).join('')||`<p>${text('No matching values.','一致する値がありません。')}</p>`;
      for(const input of values.querySelectorAll<HTMLInputElement>('input'))input.addEventListener('change',()=>{
        const stored=state.metadata[key];
        const current=stored&&!stored.numeric?stored:{list:field.list,exclude:exclude.checked,values:[]};
        const {value, label} = data.values[Number(input.dataset.value)];
        current.labels = {...current.labels, [String(value)]:label};
        current.values = current.values.filter(v => v !== value);
        if(input.checked)current.values.push(value);
        state.metadata[key]=current;changedScope();
      });
      next.disabled = !data.next;
      next.onclick = () => { previous.push(after); after = data.next ?? ''; loadValues(); };
      back.disabled = !previous.length;
      back.onclick = () => { after = previous.pop() ?? ''; loadValues(); };
    } catch (error) {
      if (!signal.aborted) values.textContent = errorMessage(error);
    } finally {
      if (!signal.aborted) finishValues();
    }
  }
  function closePicker() {
    cancelValues();
    picker.hidden = true;
    toggle.setAttribute('aria-expanded', 'false');
  }
  function togglePicker(){
    if (!picker.hidden) return closePicker();
    picker.hidden = false;
    toggle.setAttribute('aria-expanded', 'true');
    if (fieldRead) return;
    if (!fields.length) void loadFields();
    else if (!values.firstElementChild) loadValues();
  }
  toggle.addEventListener('click',togglePicker);
  picker.addEventListener('keydown',event=>{if(event.key!=='Escape')return;event.preventDefault();event.stopPropagation();closePicker();toggle.focus();});
  $('#metadata-close').addEventListener('click',()=>{closePicker();toggle.focus();});
  selector.addEventListener('change', () => {
    queryBox.value = '';
    firstValues();
  });
  queryBox.addEventListener('input', () => firstValues(true));
  exclude.addEventListener('change', () => {
    const field = fields[selector.selectedIndex];
    if (!field || field.numeric) return;
    const stored = state.metadata[field.key];
    state.metadata[field.key] = {
      ...(stored && !stored.numeric ? stored : {list:field.list, values:[]}),
      exclude:exclude.checked,
    };
    changedScope();
  });
  $<HTMLInputElement>('#where').addEventListener('input',()=>changedScope());
  function clearSelections(){
    state.metadata=Object.create(null);
    state.raw=$<HTMLInputElement>('#where').value;
    renderChips();
    loadValues();
  }
  $('#metadata-clear').addEventListener('click',()=>{
    $<HTMLInputElement>('#where').value='';
    clearSelections();
    changed(true);
  });
  function reset(){
    renderChips();
    void loadFields();
  }
  reset();
  return {reset,togglePicker,clearSelections,where:()=>scopeClause(state.metadata,$<HTMLInputElement>('#where').value),scopeSummary(locale:Locale){
    const labels=conditions(locale).map(([,description])=>description);
    const raw=$<HTMLInputElement>('#where').value.trim();
    if(raw)labels.push(raw);
    return labels.join(' · ');
  },localize(){
    localizeNumberErrors();
    renderChips();
    for(const {node,en} of captions)node.textContent=text(en,node.dataset.ja!);
    queryBox.placeholder=text('Find a value…','値を検索…');
    queryBox.setAttribute('aria-label',text('Find a metadata value','メタデータの値を検索'));
    selector.setAttribute('aria-label',text('Metadata field','メタデータの項目'));
    picker.setAttribute('aria-label',text('Document metadata','文書のメタデータ'));
    for(const input of document.querySelectorAll<HTMLElement>('.number-span'))input.title=text('Drag horizontally or type a number. Hold Shift for precise dragging','左右にドラッグ、または数値を入力。Shift キーで細かく調整');
    if(fields.length){renderFields();firstValues();}
  }};
}

export function initQuestion(config: Configuration, {changed,viewChanged,search,getLocale}: {changed(commit?: boolean | Event): void;viewChanged(field: 'context' | 'lines'): void;search(): void;getLocale(): Locale}, initialParams=new URLSearchParams(location.hash.slice(1))): QuestionControls {
  const state=questionSettings(initialParams);
  $<HTMLInputElement>('#where').value=state.raw;
  state.context=Number.isFinite(state.context)?Math.round(state.context):12;
  $<HTMLInputElement>('#context-size').value=String(state.context);
  state.lines=Number.isFinite(state.lines)?Math.max(1,Math.min(Number.MAX_SAFE_INTEGER,Math.round(state.lines))):20;
  $<HTMLInputElement>('#line-limit').value=String(state.lines);
  const corpus = $<HTMLSelectElement>('#corpus');
  let searchTimer: ReturnType<typeof setTimeout> | undefined;
  const cancelPending=()=>clearTimeout(searchTimer);
  const scope=initMetadata(config,state,corpus,getLocale,runSearch=>{
    changed(runSearch);
    cancelPending();
    if(runSearch)searchTimer=setTimeout(search,300);
  },cancelPending);
  const text=(en:string,ja:string)=>getLocale()==='ja'?ja:en;
  function localizeNumberErrors(){
    $('#reading-validation').textContent=text('Use whole numbers for reading settings.','表示の設定には整数を入力してください。');
  }
  corpus.addEventListener('change', () => {
    state.metadata = Object.create(null);
    scope.reset();
    cancelPending();
    changed();
    search();
  });
  function readingSentence(){
    $('#show-context').textContent=text('Show',$('#kwic-line-limit').hidden?'前後':'KWIC');
    $('#kwic-lines').textContent=text(state.lines===1?'KWIC line,':'KWIC lines,','行、');
    $('#context-end').textContent=text(state.context===1?'token on each side.':'tokens on each side.','トークンずつ表示。');
  }
  function validateReadingNumbers(){
    const inputs=[$<HTMLInputElement>('#context-size'),$<HTMLInputElement>('#line-limit')],valid=inputs.every(input=>input.checkValidity());
    for(const input of inputs)input.setAttribute('aria-invalid',String(!input.checkValidity()));
    $('#reading-validation').hidden=valid;localizeNumberErrors();
  }
  for(const [field,selector] of [['context','#context-size'],['lines','#line-limit']] as const){
    const input=$<HTMLInputElement>(selector);
    scrubNumber(input,()=>{
      if(!input.checkValidity()||input.value==='')return;
      validateReadingNumbers();
      const value=Number(input.value);
      if(state[field]===value)return;
      state[field]=value;
      readingSentence();
      viewChanged(field);
    },validateReadingNumbers);
  }
  return {state,cancelPendingSearch:cancelPending,setLineLimit(visible:boolean,hasLines:boolean){
    const label=$('#kwic-line-limit'),input=$<HTMLInputElement>('#line-limit');
    const disabled=!visible||!hasLines;
    if(label.hidden===!visible&&input.disabled===disabled)return;
    if(disabled&&!input.checkValidity()){input.value=String(state.lines);paintNumber(input);}
    label.hidden=!visible;
    readingSentence();
    input.disabled=disabled;
    validateReadingNumbers();
  },where:scope.where,scopeSummary:scope.scopeSummary,entries:()=>({metadata:JSON.stringify(state.metadata),raw:$<HTMLInputElement>('#where').value,context:state.context,lines:state.lines}),restore(params:URLSearchParams){
    cancelPending();Object.assign(state,questionSettings(params));
    readingSentence();
    $<HTMLInputElement>('#where').value=state.raw;$<HTMLInputElement>('#context-size').value=String(state.context);$<HTMLInputElement>('#line-limit').value=String(state.lines);
    for(const input of document.querySelectorAll('.number-span'))input.removeAttribute('aria-invalid');
    $('#reading-validation').hidden=true;$('#metadata-validation').hidden=true;
    scope.reset();
  },localize(){readingSentence();localizeNumberErrors();scope.localize();}};
}
