import {historyRun} from './state.mjs';
import {errorMessage,overlapOverride,validVectorDigest} from './model.js';
import type {CompletedSnapshot,RunSnapshot,SearchState} from './model.js';
import {expiredSearch} from './service.js';
import type {QueryRecipe} from './query.js';
import {readView} from './location.js';
import type {ViewLocation} from './location.js';
export interface SectionOrigin { readonly parent:string; readonly view:ViewLocation; readonly label:string; }
export interface SectionLink { readonly id:string; readonly origin:SectionOrigin|null; readonly recipe?:QueryRecipe; }

export function orderSections(links: Iterable<SectionLink>, loaded: ReadonlyMap<string,RunSnapshot>) {
  const ordered = new Map<string,RunSnapshot>();
  for (const {id} of links) {
    const run = loaded.get(id);
    if (run) ordered.set(id,run);
  }
  for (const [id,run] of loaded) if (!ordered.has(id)) ordered.set(id,run);
  return ordered;
}

export function parseSections(text:string|null):readonly SectionLink[]{
  if(!text)return [];
  let values:unknown;
  try{values=JSON.parse(text);}catch{throw new Error('The linked runs could not be read. Open an individual run.');}
  if(!Array.isArray(values))throw new Error('The linked runs could not be read. Open an individual run.');
  const ids=new Set<string>();
  return values.map((value:unknown)=>{
    if(!value||typeof value!=='object'||!('id' in value)||typeof value.id!=='string'||!value.id||ids.has(value.id)||!('origin' in value))throw new Error('The linked runs contain an invalid run reference.');
    let origin:SectionOrigin|null=null;
    if(value.origin!==null){
      const item=value.origin;
      if(!item||typeof item!=='object'||!('parent' in item)||typeof item.parent!=='string'||!ids.has(item.parent)||!('label' in item)||typeof item.label!=='string'||!('view' in item))throw new Error('The linked runs contain an invalid parent reference.');
      origin={parent:item.parent,label:item.label,view:readView(item.view)};
    }
    let recipe:QueryRecipe|undefined;
    if('recipe' in value){
      const item=value.recipe;
      if(!item||typeof item!=='object'||!('source' in item)||typeof item.source!=='string'||!('dataset' in item)||typeof item.dataset!=='string'||!('where' in item)||typeof item.where!=='string'||!('analysis' in item)||(item.analysis!==null&&typeof item.analysis!=='string'))throw new Error('A linked run contains an invalid saved question.');
      if('vectors_blake3' in item&&!validVectorDigest(item.vectors_blake3))throw new Error('A linked run contains an invalid word-vector digest.');
      const overlaps=overlapOverride('overlaps' in item?item.overlaps:undefined);
      const pattern = 'pattern' in item ? item.pattern : undefined;
      const document = 'document' in item ? item.document : undefined;
      if (pattern !== undefined && (typeof pattern !== 'string' || !pattern)
        || document !== undefined && (typeof document !== 'number' || !Number.isSafeInteger(document) || document < 0 || item.where !== '')) {
        throw new Error('A linked run contains an invalid saved question scope.');
      }
      recipe = {
        source: item.source, dataset: item.dataset, where: item.where, analysis: item.analysis,
        ...('vectors_blake3' in item ? {vectors_blake3: item.vectors_blake3 as string} : {}),
        ...(overlaps ? {overlaps} : {}),
        ...(pattern === undefined ? {} : {pattern}),
        ...(document === undefined ? {} : {document}),
      };
    }
    ids.add(value.id);return {id:value.id,origin,...(recipe?{recipe}:{})};
  });
}

export class SavedSections {
  #links = new Map<string,SectionLink>();
  #runs = new Map<string,RunSnapshot>();
  #failures = new Map<string,{expired:boolean;message:string}>();

  constructor(
    private readonly history: SearchState,
    private readonly recipeFor: (run: RunSnapshot) => QueryRecipe,
  ) {}

  get runs(): ReadonlyMap<string,RunSnapshot> { return this.#runs; }
  link(id: string) { return this.#links.get(id); }
  failure(id: string) { return this.#failures.get(id)?.message; }

  open(text: string | null) {
    this.#links = new Map(parseSections(text).map(link => [link.id,link]));
    this.#runs.clear();
    this.#failures.clear();
  }

  recoverRecipe(id: string, recipe?: QueryRecipe) {
    const saved = this.link(id);
    if (!saved?.recipe) this.#links.set(id,{id,origin:saved?.origin??null,recipe});
  }

  attach(loaded: ReadonlyMap<string,RunSnapshot>) {
    if (this.#links.size <= 1) return;
    if (this.history.current) this.include(this.history.current);
    for (const id of this.#links.keys()) {
      const run = loaded.get(id);
      if (run) this.include(run);
    }
  }

  include(run: RunSnapshot, origin?: SectionOrigin) {
    this.#runs.set(run.id,run);
    if (origin) this.#links.set(run.id,{id:run.id,origin,recipe:this.recipeFor(run)});
  }

  update(run: RunSnapshot) {
    if (this.#runs.has(run.id)) this.#runs.set(run.id,run);
  }

  cancel(id: string) {
    const run = this.#runs.get(id);
    if (run?.phase === 'running') this.#runs.set(id,{...run,phase:'cancelled'});
  }

  recovery() {
    const missing: SectionLink[] = [], load: SectionLink[] = [];
    for (const link of this.#links.values()) {
      if (this.#runs.has(link.id) || historyRun(this.history,link.id)) continue;
      missing.push(link);
      if (!this.#failures.get(link.id)?.expired) load.push(link);
    }
    const action = load.length ? 'load' : missing.some(link => link.recipe) ? 'run' : 'none';
    return {missing, load, action};
  }

  failed(id: string, error: unknown) {
    const expired = expiredSearch(error);
    this.#failures.set(id,{expired,message:errorMessage(error)});
    return expired;
  }

  async load(read: (id:string) => Promise<RunSnapshot>) {
    for (const {id} of this.recovery().load) {
      try {
        this.#runs.set(id,await read(id));
        this.#failures.delete(id);
      } catch (error) { this.failed(id,error); }
    }
    this.#runs = orderSections(this.#links.values(),this.#runs);
  }

  async restore(
    execute: (link: SectionLink & {recipe:QueryRecipe}) => Promise<CompletedSnapshot>,
    progress: (saved: string) => void,
  ) {
    const {action,missing} = this.recovery();
    if (action !== 'run') return;
    for (const {id} of missing) {
      const link = this.link(id);
      if (!link?.recipe) continue;
      const run = await execute({...link,recipe:link.recipe});
      const recipe = this.recipeFor(run);
      const next = new Map<string,SectionLink>();
      for (const item of this.#links.values()) {
        if (item.id === id) next.set(run.id,{...item,id:run.id,recipe});
        else if (item.origin?.parent === id) next.set(item.id,{...item,origin:{...item.origin,parent:run.id}});
        else next.set(item.id,item);
      }
      this.#links = next;
      this.#runs.set(run.id,run);
      this.#runs = orderSections(next.values(),this.#runs);
      this.#failures.delete(id);
      progress(JSON.stringify([...next.values()]));
    }
  }

  #snapshot() {
    const links = new Map(this.#links);
    for (const [id,run] of this.#runs) {
      links.set(id,{id,origin:this.link(id)?.origin??null,recipe:this.recipeFor(run)});
    }
    const run = this.history.current;
    if (!links.size && run) links.set(run.id,{id:run.id,origin:null,recipe:this.recipeFor(run)});
    return links;
  }

  serialize() {
    return JSON.stringify([...this.#snapshot().values()]);
  }

  save(mode: 'initial' | 'search') {
    const run = this.history.current;
    if (mode === 'search' && !this.#runs.size && run && !this.recovery().missing.length) {
      this.#links = new Map([[run.id,{id:run.id,origin:null,recipe:this.recipeFor(run)}]]);
    } else this.#links = this.#snapshot();
    return JSON.stringify([...this.#links.values()]);
  }
}
