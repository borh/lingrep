import { overlapOverride, textOf, validVectorDigest } from './model.js';
import { addressLimit, questionAnswer, QueryDraft, type QueryRecipe } from './query.js';
import type { RunSnapshot, SavedQuestion, Token } from './model.js';
import { questionSettings, scopeClause } from './document.js';
export type WorkOrder = 'density'|'count'|'corpus';
export type ResultLayout = 'works' | 'kwic';
export type ConcordanceOrder = 'original' | 'left' | 'match' | 'right';
export interface ConcordanceLocation { readonly kind: 'concordance'; readonly sort?: ConcordanceOrder; readonly layout?: ResultLayout; readonly workOrder?:WorkOrder; readonly workOverview?: boolean; readonly workContext?: number; readonly scopeDocument?: number|null; readonly returnAfter?:number; readonly pattern: string; readonly document: number | null; readonly after: number; readonly filter: string; }
interface HitCoordinates { readonly pattern:string; readonly document:number; readonly sequence:number|null; }
export interface ExampleLocation extends HitCoordinates { readonly kind:'example'; readonly returnTo:ConcordanceLocation; }
export interface ReaderLocation extends HitCoordinates { readonly kind:'reader'; readonly returnTo:ConcordanceLocation|ExampleLocation; }
export type HitLocation=ExampleLocation|ReaderLocation;
export type ViewLocation = ConcordanceLocation | HitLocation;
export const defaultView = (): ConcordanceLocation => ({kind:'concordance',scopeDocument:null,returnAfter:-1,pattern:'',document:null,after:-1,filter:''});
const record = (value: unknown): value is Record<string,unknown> => typeof value==='object'&&value!==null&&!Array.isArray(value);
const ordinal = (value: unknown): value is number => typeof value==='number'&&Number.isSafeInteger(value)&&value>=0;
function concordance(value: unknown): value is ConcordanceLocation {
  return record(value)&&value.kind==='concordance'&&(value.sort===undefined||value.sort==='original'||value.sort==='left'||value.sort==='match'||value.sort==='right')&&(value.layout===undefined||value.layout==='works'||value.layout==='kwic')&&(value.workOrder===undefined||value.workOrder==='density'||value.workOrder==='count'||value.workOrder==='corpus')&&(value.workOverview===undefined||typeof value.workOverview==='boolean')&&(value.workContext===undefined||ordinal(value.workContext)&&value.workContext<=24)&&typeof value.pattern==='string'&&(value.document===null||ordinal(value.document))&&typeof value.after==='number'&&Number.isSafeInteger(value.after)&&value.after>=-1&&typeof value.filter==='string'&&(value.scopeDocument==null||ordinal(value.scopeDocument))&&(value.returnAfter==null||typeof value.returnAfter==='number'&&Number.isSafeInteger(value.returnAfter)&&value.returnAfter>=-1);
}
export function parseView(text: string | null): ViewLocation {
  return text ? readView(JSON.parse(text)) : defaultView();
}

export function readView(value: unknown): ViewLocation {
  if(concordance(value))return value;
  if(record(value)&&(value.kind==='example'||value.kind==='reader')&&typeof value.pattern==='string'&&ordinal(value.document)&&(value.sequence===null||ordinal(value.sequence))){
    if(concordance(value.returnTo))return value as unknown as HitLocation;
    if(value.kind==='reader'&&record(value.returnTo)&&value.returnTo.kind==='example'&&concordance(value.returnTo.returnTo)&&typeof value.returnTo.pattern==='string'&&ordinal(value.returnTo.document)&&(value.returnTo.sequence===null||ordinal(value.returnTo.sequence)))return value as unknown as ReaderLocation;
  }
  throw new Error('The saved reading location is invalid. Open a new question.');
}

export function restoredView(current: RunSnapshot, evidence: RunSnapshot | null, follow: boolean, target: ViewLocation) {
  if (follow && current.phase === 'complete' && target.kind === 'concordance') {
    return {run: current, view: defaultView()};
  }
  const run = evidence && evidence.id !== current.id ? evidence : current;
  return {run, view: target};
}

export type WorkPosition =
  | {readonly kind: 'works'; readonly order?:WorkOrder; readonly after: number}
  | {readonly kind: 'overview'; readonly order?:WorkOrder; readonly offset: number};

export type ResultPosition = WorkPosition
  | {readonly kind: 'sequence'; readonly after: number}
  | {readonly kind: 'sorted'; readonly order: ConcordanceOrder; readonly offset: number};

export function resolvePosition(target: ViewLocation, preferred: ResultLayout, entry = false) {
  const parent = target.kind === 'concordance' ? target : target.returnTo;
  const context = parent.kind === 'concordance' ? parent : parent.returnTo;
  const {after, sort, scopeDocument, document, filter} = context;
  const initial = target.kind === 'concordance' && after < 0 && document == null && !filter;
  const layout = scopeDocument != null || sort ? 'kwic' : context.layout ?? (initial ? preferred : 'kwic');
  let position: ResultPosition;
  if (sort && !entry) position = {kind:'sorted', order:sort, offset:Math.max(0, after)};
  else if (layout === 'kwic') position = {kind:'sequence', after};
  else if (context.workOverview) position = {kind:'overview', offset:Math.max(0, after), ...(context.workOrder?{order:context.workOrder}:{})};
  else position = {kind:'works', after, ...(context.workOrder?{order:context.workOrder}:{})};
  return {context, layout, position};
}

export function positionFields(position: ResultPosition): Pick<ConcordanceLocation, 'layout'|'after'|'sort'|'workOverview'|'workOrder'> {
  switch (position.kind) {
    case 'sequence': return {layout:'kwic', after:position.after};
    case 'sorted': return {layout:'kwic', sort:position.order, after:position.offset};
    case 'works': return {layout:'works', workOrder:position.order, after:position.after};
    case 'overview': return {layout:'works', workOrder:position.order, workOverview:true, after:position.offset};
  }
}

export function viewLinks(params: Record<string,string|number>, evidence: string | null) {
  const hash=new URLSearchParams(Object.entries(params).map(([key,value])=>[key,String(value)]));
  if(evidence)hash.set('evidence',evidence);
  return (view: ViewLocation) => {
    hash.set('view',JSON.stringify(view));
    return '#'+hash.toString();
  };
}
export function locationURL(base: string, params: Record<string,string|number>, evidence: string | null, view: ViewLocation): string {
  const url=new URL(base);
  url.hash=viewLinks(params,evidence)(view);
  return url.href;
}

const pageEntries=['question','evidence','view','sections','attempt','metadata','raw','context','lines'];
/** Encodes a v2 question and preserves presentation fields that the page does not read. */
export function questionFile(doc: SavedQuestion): Record<string,unknown> {
  const {format:_format,source,corpus,analysis,where,vectors_blake3,pattern,document,overlaps,presentation:kept,...presentation}=doc;
  return {
    ...questionAnswer({source,corpus,analysis,where,vectors_blake3,pattern,document,overlaps}),
    presentation: {...presentation, ...(typeof kept === 'string' ? JSON.parse(kept) as Record<string,unknown> : {})},
  };
}
/** Decodes v2. A missing corpus becomes an empty string; unsupported answer fields throw. */
function questionRecord(value: Record<string,unknown>): Record<string,unknown> {
  const {catalog,corpus={},presentation={}}=value;
  if(!record(catalog)||!record(corpus)||!record(presentation)||typeof catalog.source!=='string'||(value.corpus===undefined?false:typeof corpus.name!=='string')||catalog.pattern!==undefined&&typeof catalog.pattern!=='string'||corpus.document!==undefined&&!ordinal(corpus.document))throw new Error('Choose a saved lingrep question document.');
  const asked=['format','source','corpus','analysis','where','vectors_blake3','pattern','document'];
  const undefinedField=Object.keys(value).find(key=>!['format','catalog','corpus','where','vectors_blake3','overlaps','presentation'].includes(key))??Object.keys(catalog).find(key=>!['source','pattern'].includes(key))?.replace(/^/,'catalog.')??Object.keys(corpus).find(key=>!['name','analysis','document'].includes(key))?.replace(/^/,'corpus.')??Object.keys(presentation).find(key=>asked.includes(key))?.replace(/^/,'presentation.');
  if(undefinedField!==undefined)throw new Error(`This question document sets \`${undefinedField}\`, which this version cannot apply. Opening it would ask a different question.`);
  const overlaps=overlapOverride(value.overlaps);
  const page=Object.fromEntries(Object.entries(presentation).filter(([key])=>pageEntries.includes(key)));
  const kept=Object.fromEntries(Object.entries(presentation).filter(([key])=>!pageEntries.includes(key)));
  return {question:'',...page,...(Object.keys(kept).length?{presentation:JSON.stringify(kept)}:{}),format:'lingrep.question/v1',source:catalog.source,corpus:corpus.name??'',analysis:corpus.analysis??'',where:value.where??'',...(overlaps?{overlaps}:{}),...(catalog.pattern!==undefined?{pattern:catalog.pattern}:{}),...(corpus.document!==undefined?{document:corpus.document}:{}),...(value.vectors_blake3!==undefined?{vectors_blake3:value.vectors_blake3}:{})};
}
/** Parses v1 or v2. The saved `where` takes precedence over the scope inferred from the form. */
export function savedQuestion(value: unknown): SavedQuestion {
  if(record(value)&&value.format==='lingrep.question/v2')value=questionRecord(value);
  else if(record(value)&&Object.hasOwn(value,'overlaps')){
    const {overlaps,...legacy}=value;
    const kept=typeof legacy.presentation==='string'?JSON.parse(legacy.presentation):{};
    value={...legacy,presentation:JSON.stringify({overlaps,...kept})};
  }
  if(!record(value)||!['lingrep.question/v1','lingrep.question-probe/v1'].includes(String(value.format))||!['question','source','corpus','analysis','where'].every(key=>typeof value[key]==='string'))throw new Error('Choose a saved lingrep question document.');
  if(!Object.values(value).every(field=>typeof field==='string'||typeof field==='number'&&Number.isFinite(field)))throw new Error('The question document contains invalid settings.');
  if(value.vectors_blake3!==undefined&&!validVectorDigest(value.vectors_blake3))throw new Error('The saved word-vector digest is invalid.');
  parseView(typeof value.view==='string'?value.view:null);
  const settings=questionSettings(new URLSearchParams(Object.entries(value).map(([key,field])=>[key,String(field)])));
  const where=value.where as string;
  if(value.document!==undefined){
    if(!ordinal(value.document))throw new Error('The saved `corpus.document` must be a document ordinal.');
    if(where.trim())throw new Error('The saved `corpus.document` cannot be combined with `where`.');
    if(!(value.analysis as string).trim())throw new Error('The saved `corpus.document` requires `corpus.analysis`.');
  }
  return (scopeClause(settings.metadata,settings.raw).trim()===where.trim()?value:{...value,raw:where,metadata:'{}'}) as unknown as SavedQuestion;
}

export function seedParams(seed:unknown,hash:string):URLSearchParams {
  const params=new URLSearchParams();
  if(seed!=null){
    if(!record(seed))throw new Error('The initial question could not be read.');
    for(const key of ['source','corpus','analysis','vectors_blake3','raw','run','notice','lines','context','pattern','document','overlaps'])if(seed[key]!=null){
      if(typeof seed[key]!=='string'||key==='run'&&!['0','1'].includes(seed[key] as string))throw new Error('The initial question contains invalid settings.');
      params.set(key,seed[key] as string);
    }
  }
  const overrides=new URLSearchParams(hash.replace(/^#/,''));
  if (['source','catalog','evidence','attempt','metadata','raw'].some(key => overrides.has(key)) ||
      overrides.has('corpus') && overrides.get('corpus') !== params.get('corpus')) params.delete('document');
  if(overrides.has('catalog')||overrides.has('source')&&overrides.get('source')!==params.get('source'))params.delete('vectors_blake3');
  if(overrides.has('catalog'))params.delete('source');
  if(overrides.has('evidence')||overrides.has('attempt'))for(const key of ['source','corpus','analysis','vectors_blake3','raw','run','pattern','overlaps'])params.delete(key);
  if(overrides.has('corpus')&&!overrides.has('analysis')&&overrides.get('corpus')!==params.get('corpus'))params.delete('analysis');
  for(const [key,value] of overrides)params.set(key,value);
  if(params.has('vectors_blake3')&&!validVectorDigest(params.get('vectors_blake3')))throw new Error('The word-vector digest in this address is invalid.');
  if (params.has('document') && addressLimit(params).document === undefined) throw new Error('The document in this address is invalid.');
  overlapOverride(params.get('overlaps')??undefined);
  return params;
}

export interface ServedCatalog { readonly source:string; readonly fingerprint?:string|undefined; }
/** Replaces `source` with `catalog` only when the source matches the served catalog and its fingerprint is available. */
export function catalogParams(params:Record<string,string|number>,served:ServedCatalog):Record<string,string|number> {
  if(served.fingerprint===undefined||params.source!==served.source)return params;
  const {source:_source,...rest}=params;
  return {...rest,catalog:served.fingerprint};
}
/** Removes `catalog`, preserving an explicit `source`; otherwise expands the served source and reports a fingerprint mismatch in `changed`. */
export function resolveCatalog(params:URLSearchParams,served:ServedCatalog):{changed:string|null} {
  const linked=params.get('catalog');
  params.delete('catalog');
  if(linked===null||params.has('source'))return {changed:null};
  params.set('source',served.source);
  return {changed:linked===served.fingerprint?null:linked};
}

/** The analysis identity a search of `params`' corpus expects: the address's own, else `run`'s when `run` read that corpus. */
export function expectedAnalysis(params:URLSearchParams,run:{readonly dataset:string;readonly contract_run:{readonly analysis_identity:string}|null}|null):string|null {
  if(params.get('analysis'))return params.get('analysis');
  return run&&run.dataset===params.get('corpus')?run.contract_run?.analysis_identity??null:null;
}

export function draftFromAddress(params: URLSearchParams, source: string, run: RunSnapshot | null = null, recipe?: QueryRecipe) {
  return new QueryDraft({
    source, ...addressLimit(params),
    analysis: expectedAnalysis(params, run),
    vectors_blake3: params.get('vectors_blake3') ?? recipe?.vectors_blake3,
    overlaps: overlapOverride(params.get('overlaps') ?? undefined) ?? recipe?.overlaps,
  });
}

/** A frequency line's occurrence: its pattern, corpus sentence, corpus document ID and role words, with the identity of the table it was counted in. */
export interface OccurrenceTarget { readonly pattern:string; readonly sentence:number; readonly document:number; readonly roles:readonly {readonly name:string;readonly start:number;readonly end:number}[]; readonly analysis:string; readonly fingerprint:string; }
export function parseOccurrence(text:string|null):OccurrenceTarget|null {
  if(!text)return null;
  let value:unknown;
  try{value=JSON.parse(text);}catch{value=null;}
  const role=(item:unknown)=>record(item)&&typeof item.name==='string'&&ordinal(item.start)&&ordinal(item.end)&&item.end>=item.start;
  if(!record(value)||typeof value.pattern!=='string'||!value.pattern||!ordinal(value.sentence)||!ordinal(value.document)||!Array.isArray(value.roles)||!value.roles.every(role)||typeof value.analysis!=='string'||typeof value.fingerprint!=='string')throw new Error('The frequency occurrence in this address is invalid. Open it again from the frequency view.');
  return {pattern:value.pattern,sentence:value.sentence,document:value.document,roles:value.roles.map(({name,start,end}:{name:string;start:number;end:number})=>({name,start,end})),analysis:value.analysis,fingerprint:value.fingerprint};
}
/** A frequency entry's words, its occurrence and document counts, the lines the frequency view listed for it with their spans and their documents' names, and the index among them of the line opened. */
export interface EntryLines { readonly words:readonly string[]; readonly total:number; readonly works?:number; readonly at:number; readonly names?:Readonly<Record<string,string>>; readonly lines:readonly EntryLine[]; }
/** One listed line: its sentence, its document, its match span when the hand-off carried it, and its role words. */
export type EntryLine=Pick<OccurrenceTarget,'sentence'|'document'|'roles'>&{readonly start?:number;readonly end?:number};
export function parseEntryLines(text:string|null):EntryLines|null {
  if(!text)return null;
  let value:unknown;
  try{value=JSON.parse(text);}catch{value=null;}
  const role=(item:unknown)=>record(item)&&typeof item.name==='string'&&ordinal(item.start)&&ordinal(item.end)&&item.end>=item.start;
  const span=(item:Record<string,unknown>)=>item.start===undefined&&item.end===undefined||ordinal(item.start)&&ordinal(item.end)&&item.end>item.start;
  const line=(item:unknown)=>record(item)&&ordinal(item.sentence)&&ordinal(item.document)&&span(item)&&Array.isArray(item.roles)&&item.roles.every(role);
  const names=(item:unknown)=>item===undefined||record(item)&&Object.values(item).every(name=>typeof name==='string');
  if(!record(value)||!Array.isArray(value.words)||!value.words.every(word=>typeof word==='string')||!Array.isArray(value.lines)||!value.lines.length||!value.lines.every(line)||!ordinal(value.total)||value.total<value.lines.length||value.works!==undefined&&!ordinal(value.works)||!names(value.names)||!ordinal(value.at)||value.at>=value.lines.length)throw new Error('The frequency entry in this address is invalid. Open it again from the frequency view.');
  return {words:value.words,total:value.total,...(value.works!==undefined?{works:value.works as number}:{}),at:value.at,...(value.names!==undefined?{names:value.names as Record<string,string>}:{}),lines:value.lines.map(({sentence,document,start,end,roles}:EntryLine)=>({sentence,document,...(start!==undefined?{start,end}:{}),roles:roles.map(({name,start,end})=>({name,start,end}))}))};
}
/** A listed line read as a concordance line from its sentence's `tokens`: up to `context` tokens on each side of its span, the span's text, the whole line's text, and the role words outside the span by token index. A line without a span spans its role words. */
export function entryContext(tokens:readonly Token[],line:EntryLine,context:number){
  const start=line.start??Math.min(...line.roles.map(role=>role.start)),end=line.end??Math.max(...line.roles.map(role=>role.end));
  const from=Math.max(0,start-context),to=Math.min(tokens.length,end+context);
  const bound=new Map<number,string[]>();
  const mark = (first:number,last:number,name:string) => {
    for (let index=first; index<last; index++) {
      const names = bound.get(index);
      if (names) names.push(name);
      else bound.set(index,[name]);
    }
  };
  for (const role of line.roles) {
    mark(Math.max(from,role.start),Math.min(start,to,role.end),role.name);
    mark(Math.max(end,role.start),Math.min(to,role.end),role.name);
  }
  return {left:tokens.slice(from,start),hit:textOf(tokens.slice(start,end)),right:tokens.slice(end,end+context),text:textOf(tokens.slice(from,end+context)),bound};
}
/** The frequency view address to return to, or null unless `value` is a relative `frequencies` address. */
export const frequencyReturn=(value:string|null):string|null=>value!==null&&/^frequencies(#|$)/.test(value)?value:null;

export type Destination = ViewLocation | OccurrenceTarget;

export class ResultNavigation {
  #controller = new AbortController();
  #pending?: {runId: string; target: Destination};
  #view: ViewLocation = defaultView();
  #evidence: RunSnapshot | null = null;

  get signal() { return this.#controller.signal; }
  get view(): ViewLocation { return this.#view; }
  get evidence() { return this.#evidence; }

  begin() {
    this.#controller.abort();
    this.#controller = new AbortController();
    this.#pending = undefined;
    return this.signal;
  }

  defer(signal: AbortSignal, runId: string, target: Destination) {
    if (signal === this.signal) this.#pending = {runId, target};
  }

  receive(run: RunSnapshot): Destination | undefined {
    if (this.#evidence?.id === run.id) this.#evidence = run;
    if (run.phase === 'running' || this.#pending?.runId !== run.id) return;
    const {target} = this.#pending;
    this.#pending = undefined;
    if (run.phase === 'complete') return target;
  }

  follow() { this.#evidence = null; }

  show(view: ViewLocation, evidence = this.#evidence) {
    this.#view = view;
    this.#evidence = evidence;
  }

  resolveHit(target: HitLocation, sequence: number, originSequence?: number) {
    if (target.kind === 'reader' && target.returnTo.kind === 'example'
        && target.returnTo.sequence == null && originSequence != null) {
      this.show({...target, sequence, returnTo:{...target.returnTo, sequence:originSequence}});
    } else {
      this.show({...target, sequence});
    }
  }
}
