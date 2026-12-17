import {overlapOverride,validVectorDigest} from './model.js';
import type {RunSnapshot} from './model.js';
import type {QueryRecipe} from './query.js';
import {parseView} from './location.js';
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
      origin={parent:item.parent,label:item.label,view:parseView(JSON.stringify(item.view))};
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

export function sectionRecovery(
  links: Iterable<SectionLink>,
  lookup: (id: string) => RunSnapshot | undefined,
  failures: ReadonlyMap<string, {expired: boolean}>,
) {
  const missing: SectionLink[] = [];
  const load: SectionLink[] = [];
  const available = new Set<string>();
  for (const link of links) {
    if (lookup(link.id)) available.add(link.id);
    else {
      missing.push(link);
      if (!failures.get(link.id)?.expired) load.push(link);
    }
  }
  const action = load.length ? 'load' : missing.some(link => link.recipe) ? 'run' : 'none';
  return {missing, load, available, action};
}

export async function restoreSections(links:readonly SectionLink[],available:ReadonlySet<string>,execute:(link:SectionLink&{recipe:QueryRecipe})=>Promise<string>,progress:(links:readonly SectionLink[])=>void):Promise<readonly SectionLink[]>{
  let manifest=links;
  for(let index=0;index<manifest.length;index++){
    const link=manifest[index];
    if(available.has(link.id))continue;
    if(!link.recipe)continue;
    const id=await execute({...link,recipe:link.recipe});
    manifest=manifest.map(item=>({...item,id:item.id===link.id?id:item.id,origin:item.origin?.parent===link.id?{...item.origin,parent:id}:item.origin}));
    progress(manifest);
  }
  return manifest;
}
