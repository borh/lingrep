import {attributeMembers,basicAttributeKeys,surfaceOf} from './model.js';
import type {Token,MatchRecord,Locale,SentenceSpan,GraphNode,DocumentEndpoint} from './model.js';

/** A word bound by the match: the span, every capture, and every word bound by a `where` clause, matching `ling matches --evidence`. */
export interface EvidenceWord { readonly index:number; readonly roles:readonly string[]; readonly inSpan:boolean; }
/** A word or a 文節: tokens `first..=last`, attached to unit `head` (null at the root) by `rel`. */
export interface Unit { readonly first:number; readonly last:number; readonly head:number|null; readonly rel:string; }
export type FocusItem = {readonly kind:'unit';readonly unit:number} | {readonly kind:'gap';readonly count:number};
interface Edge { readonly from:number; readonly to:number; readonly rel:string; readonly bound:boolean; }
/** An arc from the head's item position to the dependent's; `bound` when both ends carry roles. */
export interface Arc extends Edge { readonly level:number; }
/** A whole-sentence arc between token indices, drawn in gutter `column` (1 nearest the words). */
export interface GutterArc extends Edge { readonly column:number; }

type Row = Pick<MatchRecord,'span'|'captures'|'graph_bindings'>;
const scalar=(token:Token,key:string)=>{const value=token.attributes[key];return typeof value==='string'?value:undefined;};

/** The 0-based head index, or null at the root. */
export function headIndex(token:Token):number|null {
  const head=Number(scalar(token,'dep.head'));
  return head>0?head-1:null;
}

export function hasDependencies(tokens:readonly Token[]):boolean {
  return tokens.length>0&&tokens.every(token=>{const head=scalar(token,'dep.head');return head!==undefined&&/^\d+$/.test(head)&&Number(head)<=tokens.length;});
}

function endpointText(endpoint:DocumentEndpoint):string {
  if(endpoint.kind==='referent')return endpoint.referent;
  const id=endpoint.sentence_ordinal+':'+endpoint.span_id;
  const span=endpoint.span;
  return span?span.surface+' ('+id+' · '+span.start+'..'+span.end+')':id;
}

export function matchValues(row:Pick<MatchRecord,'graph_bindings'|'key'|'captures'>,locale:Locale){
  const ja=locale==='ja';
  const values:{label:string; value:string}[]=[];
  for(const binding of row.graph_bindings??[]){
    if(binding.binding_kind==='document'){
      const link=binding.value;
      const value=link.kind==='endpoint'?endpointText(link.endpoint):
        endpointText(link.edge.source)+' → '+endpointText(link.edge.target)+' (#'+link.edge.edge_ordinal+' '+link.edge.label+')';
      values.push({label:'$'+binding.name,value});
    }else if(binding.binding_kind==='count'){
      const value=binding.value===null?(ja?'件数不明':'Unknown count'):String(binding.value);
      values.push({label:`$${binding.name} · ${ja?'件数':'Count'}`,value});
    }else if(binding.binding_kind==='measure'){
      const value={
        ok:String(binding.value),
        empty:ja?'測定対象なし':'No values to measure',
        unavailable:ja?'必要なデータなし':'Required data unavailable',
        invalid_tree:ja?'依存構造木が不正です':'Invalid dependency tree',
      }[binding.status];
      values.push({label:`$${binding.name} · ${ja?'測定値':'Measurement'}`,value});
    }
  }
  if(values.length||row.key?.length||row.captures?.length){
    const key=row.key?.map(field=>`${field.name} = ${JSON.stringify(field.kind==='scalar'?field.value:field.values)}`).join(' · ');
    values.push({label:ja?'投影キー':'Projected key',value:key||(ja?'なし':'None')});
  }
  return values;
}

export function evidenceWords(row:Row,length:number):EvidenceWord[] {
  return evidenceIn(row,0,length);
}

function evidenceIn(row:Row,from:number,to:number):EvidenceWord[] {
  if (from >= to) return [];
  const roles = new Map<number,Set<string>>();
  const add = (index:number,role?:string) => {
    if (!Number.isSafeInteger(index) || index < from || index >= to) return;
    let names = roles.get(index);
    if (!names) {
      names = new Set();
      roles.set(index,names);
    }
    if (role) names.add(role);
  };
  const span = ({start,end}:Row['span'],role?:string) => {
    const stop = Math.min(end,to);
    for (let index=Math.max(start,from); index<stop; index++) add(index,role);
  };
  span(row.span);
  for (const capture of row.captures??[]) span(capture.span,capture.name);
  const bind = (node:GraphNode,role:string) => {
    if (node.node_kind==='word' && node.token_index!==undefined) add(node.token_index,role);
  };
  for(const binding of row.graph_bindings??[]){
    if(binding.binding_kind==='node')bind(binding.node,binding.name);
    else if(binding.binding_kind==='edge'){bind(binding.head,`${binding.name}.head`);bind(binding.dependent,`${binding.name}.dependent`);}
  }
  return [...roles].sort(([a],[b])=>a-b).map(([index,set])=>({index,roles:[...set].sort(),inSpan:index>=row.span.start&&index<row.span.end}));
}

/** Which words begin a 文節, from GiNZA's labels; null unless every word carries one. */
export function bunsetsuStarts(tokens:readonly Token[]):boolean[]|null {
  const starts=tokens.map(token=>{
    const label=scalar(token,'spacy.ginza.bunsetu')??attributeMembers(token.attributes['conllu.misc']).find(entry=>entry.startsWith('BunsetuBILabel='))?.slice(15);
    return label==='B'?true:label==='I'?false:null;
  });
  return starts.length&&starts.every(start=>start!==null)?starts as boolean[]:null;
}

/** One unit per word, or per 文節 when `starts` is given; a 文節 attaches through its first word whose head lies outside it. */
export function dependencyUnits(tokens:readonly Token[],starts:readonly boolean[]|null):Unit[] {
  const spans:[number,number][]=[];
  tokens.forEach((_,index)=>{if(!spans.length||starts?.[index]!==false)spans.push([index,index]);else spans[spans.length-1][1]=index;});
  const unitOf=new Map<number,number>();
  spans.forEach(([first,last],unit)=>{for(let index=first;index<=last;index++)unitOf.set(index,unit);});
  return spans.map(([first,last],unit)=>{
    let headWord=first;
    for(let index=first;index<=last;index++){const head=headIndex(tokens[index]);if(head===null||unitOf.get(head)!==unit){headWord=index;break;}}
    const head=headIndex(tokens[headWord]);
    return {first,last,head:head===null?null:unitOf.get(head)??null,rel:scalar(tokens[headWord],'dep.rel')??''};
  });
}

export function annotatedBunsetsu(spans:readonly SentenceSpan[], tokens:readonly Token[]):Unit[] {
  const chunks = spans.map((span,id)=>({span,id})).filter(({span})=>span.kind==='bunsetsu')
    .sort((a,b)=>a.span.start-b.span.start);
  const unitById = new Map(chunks.map(({id},unit)=>[id,unit]));
  return chunks.map(({span})=>{
    const word=span.head==null?undefined:tokens[span.head];
    const target=word?headIndex(word):null;
    const governor=span.governor==null?undefined:spans[span.governor];
    const sameEdge=target!==null && governor && governor.start<=target && target<governor.end;
    return {first:span.start,last:span.end-1,head:span.governor==null?null:unitById.get(span.governor)??null,
      rel:word && sameEdge ? scalar(word,'dep.rel')??'' : ''};
  });
}

const left = (arc: Edge) => Math.min(arc.from, arc.to);
const right = (arc: Edge) => Math.max(arc.from, arc.to);
const byExtent = (a: Edge, b: Edge) => Math.abs(a.from-a.to) - Math.abs(b.from-b.to) || left(a)-left(b);

function nest(arcs: Edge[]): Arc[] {
  const placed: Arc[] = [];
  for (const arc of arcs.sort(byExtent)) {
    const lo = left(arc), hi = right(arc);
    let level = 1;
    for (const inner of placed) {
      if (left(inner) >= lo && right(inner) <= hi) level = Math.max(level, inner.level + 1);
    }
    placed.push({...arc, level});
  }
  return placed;
}

/** Units and evidence words are in sentence order. Fold units without evidence into gaps. */
export function focusLayout(units:readonly Unit[], words:readonly EvidenceWord[]): {items:FocusItem[]; arcs:Arc[]} {
  const kept = new Map<number,{position:number; bound:boolean}>();
  const items: FocusItem[] = [];
  let at = 0, gap = 0;
  for (let unit = 0; unit < units.length; unit++) {
    const {first,last} = units[unit];
    while (at < words.length && words[at].index < first) at++;
    if (at === words.length) {
      gap += units.length - unit;
      break;
    }
    if (words[at].index > last) {
      gap++;
      continue;
    }
    if (gap) items.push({kind:'gap', count:gap});
    gap = 0;
    let bound = false;
    while (at < words.length && words[at].index <= last) {
      if (words[at].roles.length) bound = true;
      at++;
    }
    kept.set(unit, {position:items.length, bound});
    items.push({kind:'unit', unit});
  }
  if (gap) items.push({kind:'gap', count:gap});
  const arcs: Edge[] = [];
  for (const [unit, dependent] of kept) {
    const {head,rel} = units[unit];
    if (head === null || head === unit) continue;
    const parent = kept.get(head);
    if (parent) arcs.push({from:parent.position, to:dependent.position, rel, bound:parent.bound && dependent.bound});
  }
  return {items, arcs:nest(arcs)};
}

export function verticalArcs(tokens:readonly Token[], words:readonly EvidenceWord[]): GutterArc[] {
  const roles = new Set(words.filter(word => word.roles.length).map(word => word.index));
  const arcs: (Edge & {column:number})[] = [];
  for (let to = 0; to < tokens.length; to++) {
    const token = tokens[to];
    const from = headIndex(token);
    if (from !== null) arcs.push({from, to, rel:scalar(token,'dep.rel') ?? '', bound:roles.has(from) && roles.has(to), column:0});
  }
  const columns: Edge[][] = [];
  for (const arc of arcs.sort(byExtent)) {
    const lo = left(arc), hi = right(arc);
    let column = 0;
    while (columns[column]?.some(other => right(other) >= lo && left(other) <= hi)) column++;
    (columns[column] ??= []).push(arc);
    arc.column = column + 1;
  }
  return arcs;
}

/** Maps each sentence token index bound outside the match span within `from..to` to its role names. */
export function boundOutside(row:Row,from:number,to:number):ReadonlyMap<number,readonly string[]> {
  const bound = new Map<number,readonly string[]>();
  if (!row.captures?.length && !row.graph_bindings?.length) return bound;
  for (const word of evidenceIn(row,from,row.span.start)) if (word.roles.length) bound.set(word.index,word.roles);
  for (const word of evidenceIn(row,row.span.end,to)) if (word.roles.length) bound.set(word.index,word.roles);
  return bound;
}

export type DependencyView='bunsetsu'|'words'|'vertical';
/** The reader's choice of view, else 文節 when every word is labelled with one, else the whole sentence on a narrow screen; a 文節 choice without labels shows words. */
export function dependencyView(choice:DependencyView|null,bunsetsu:boolean,compact:boolean):DependencyView {
  if(choice)return choice==='bunsetsu'&&!bunsetsu?'words':choice;
  return bunsetsu?'bunsetsu':compact?'vertical':'words';
}

/** Formats the head word of `tokens[index]` and its 1-based position (e.g. `抜かし·17`), or returns null at the root. */
export function headLabel(tokens:readonly Token[],index:number):string|null {
  const head=headIndex(tokens[index]);
  return head===null||!tokens[head]?null:`${surfaceOf(tokens[head])}·${head+1}`;
}

/** Display names of token-attribute values, by label set, attribute and value, as the question configuration's `value_names` carries them. */
export type ValueNames=Readonly<Record<string,Readonly<Record<string,Readonly<Record<string,Readonly<Partial<Record<Locale,string>>>>>>>>>;
const LABEL_SETS=['ud-v2','spacy','clearnlp','penn','unidic'];
/** `value` of `attribute` in plain words, from the first label set that names it, or its base relation's name for a `dep.rel` subtype. Uses English if Japanese is unavailable and returns null for missing or identical glosses. */
export function valueName(names:ValueNames|undefined,attribute:string,value:string,locale:Locale):string|null {
  const entry=(value:string)=>LABEL_SETS.map(set=>names?.[set]?.[attribute]?.[value]).find(Boolean);
  const found=entry(value)??(attribute==='dep.rel'&&value.includes(':')?entry(value.slice(0,value.indexOf(':'))):undefined);
  const gloss=found?.[locale]??found?.en??null;
  return gloss===value?null:gloss;
}

/** A token attribute's value with its plain-word name, when one is known. */
export interface DetailValue { readonly value:string; readonly gloss:string|null; }
/** A token attribute in the details: its key, the key's plain-word name when it has one, and its values. */
export interface DetailRow { readonly key:string; readonly name:string|null; readonly values:readonly DetailValue[]; }
/** Whether a token lies in the match span, is bound by the pattern's condition outside it (with `roles`), or neither; its basic attributes; and all of them when there are more than the basics. */
export interface TokenDetails { readonly place:'span'|'bound'|'outside'; readonly roles:readonly string[]; readonly basics:readonly DetailRow[]; readonly all:readonly DetailRow[]|null; }
const KEY_NAMES:Readonly<Record<string,Readonly<Record<Locale,string>>>>={
  'text':{ja:'テキスト',en:'Text'},
  'surface':{ja:'表層形',en:'Surface'},
  'lemma':{ja:'辞書形',en:'Dictionary form'},
  'norm':{ja:'正規化形',en:'Normalized form'},
  'upos':{ja:'品詞',en:'Part of speech'},
  'xpos':{ja:'解析器の品詞',en:'Analyzer POS tag'},
  'dep.head':{ja:'係り先',en:'Attaches to'},
  'dep.rel':{ja:'関係',en:'Relation'},
  'dep.enhanced':{ja:'拡張係り受け',en:'Enhanced dependencies'},
  'unidic.pos1':{ja:'品詞大分類',en:'POS level 1'},
  'unidic.pos2':{ja:'品詞中分類',en:'POS level 2'},
  'unidic.pos3':{ja:'品詞小分類',en:'POS level 3'},
  'unidic.pos4':{ja:'品詞細分類',en:'POS level 4'},
  'unidic.ctype':{ja:'活用型',en:'Conjugation type'},
  'unidic.cform':{ja:'活用形',en:'Conjugation form'},
  'unidic.lemmaid':{ja:'語彙素ID',en:'Lemma ID'},
  'unidic.lform':{ja:'語彙素読み',en:'Lexeme reading'},
  'unidic.orthbase':{ja:'書字形基本形',en:'Base written form'},
  'unidic.form':{ja:'語形出現形',en:'Inflected word form'},
  'unidic.formbase':{ja:'語形基本形',en:'Base word form'},
  'unidic.kana':{ja:'仮名形出現形',en:'Kana form'},
  'unidic.kanabase':{ja:'仮名形基本形',en:'Base kana form'},
  'unidic.pron':{ja:'発音形出現形',en:'Pronunciation'},
  'unidic.pronbase':{ja:'発音形基本形',en:'Base pronunciation'},
  'unidic.goshu':{ja:'語種',en:'Word origin'},
  'unidic.type':{ja:'語彙素類',en:'Lexeme class'},
  'unidic.lextype':{ja:'辞書種別',en:'Dictionary source'},
  'unidic.itype':{ja:'語頭変化型',en:'Initial variation type'},
  'unidic.iform':{ja:'語頭変化形',en:'Initial variation form'},
  'unidic.icontype':{ja:'語頭変化結合型',en:'Initial variation connection type'},
  'unidic.ftype':{ja:'語末変化型',en:'Final variation type'},
  'unidic.fform':{ja:'語末変化形',en:'Final variation form'},
  'unidic.fcontype':{ja:'語末変化結合型',en:'Final variation connection type'},
  'unidic.atype':{ja:'アクセント型',en:'Accent type'},
  'unidic.acontype':{ja:'アクセント結合型',en:'Accent connection type'},
  'unidic.amodtype':{ja:'アクセント修飾型',en:'Accent modification type'},
};
/** Token `index`'s details as the evidence table words them: `dep.head` as the head's word and number (`root` at the root) and other values by their names in `names`. */
export function tokenDetails(tokens:readonly Token[],index:number,row:Row,names:ValueNames|undefined,locale:Locale,root:string):TokenDetails {
  const attributes=tokens[index].attributes,word=evidenceIn(row,index,index+1)[0];
  const detail=(key:string):DetailRow=>({key,name:KEY_NAMES[key]?.[locale]??null,values:attributeMembers(attributes[key]).map(value=>({value,gloss:key==='dep.head'?(value==='0'?root:headLabel(tokens,index)):valueName(names,key,value,locale)}))});
  const basics=basicAttributeKeys(attributes).map(detail),keys=Object.keys(attributes);
  return {place:word?.inSpan?'span':word?.roles.length?'bound':'outside',roles:word?.roles??[],basics,all:keys.length>basics.length?keys.map(detail):null};
}
