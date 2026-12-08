export type Locale = 'en' | 'ja';
export type Behavior = 'keep' | 'live' | 'compare';
export type OverlapOverride = 'keep' | 'longest';
export function overlapOverride(value:unknown): OverlapOverride | undefined {
  if(value===undefined)return undefined;
  if(value==='keep'||value==='longest')return value;
  throw new Error('The overlap override must be keep or longest.');
}
export interface Question { readonly source: string; readonly dataset: string; readonly where: string; }
export type AttributeValue = string | readonly string[];
/** `space_before` is set where the source separates the token from the one before it in its sentence. */
export interface Token { readonly index: number; readonly attributes: Readonly<Record<string, AttributeValue>> & {readonly text:string}; readonly space_before?: boolean; }
/** The token's exact source text where the corpus carries `surface`, else its `text`. */
export const surfaceOf = (token:Token):string => { const surface=token.attributes.surface; return typeof surface==='string'?surface:token.attributes.text; };
/** The tokens as one text: their surfaces, with a space before each token after the first that the source separates from the one before it. */
export const textOf = (tokens:readonly Token[]):string => tokens.map((token,at)=>(at&&token.space_before?' ':'')+surfaceOf(token)).join('');
/** A sentence's text before, inside and after the tokens `start..end`. The three concatenate to `textOf(tokens)`: a space at either edge of the span belongs to the text outside it. */
export const textAround = (tokens:readonly Token[],start:number,end:number):readonly [string,string,string] => [textOf(tokens.slice(0,start))+(start>0&&start<end&&tokens[start]?.space_before?' ':''),textOf(tokens.slice(start,end)),(end>start&&tokens[end]?.space_before?' ':'')+textOf(tokens.slice(end))];
export const attributeMembers = (value:AttributeValue|undefined):readonly string[] => value===undefined?[]:typeof value==='string'?[value]:value;
export interface GraphNode { readonly node_kind: string; readonly token_index?: number; }
export type GraphBinding = { readonly binding_kind: 'measure'; readonly name: string; readonly value: number | null; readonly status: 'ok' | 'empty' | 'unavailable' | 'invalid_tree' } | { readonly binding_kind: 'count'; readonly name: string; readonly value: number | null } | { readonly binding_kind: 'node'; readonly name: string; readonly node: GraphNode } | { readonly binding_kind: 'edge'; readonly name: string; readonly head: GraphNode; readonly dependent: GraphNode; readonly relation: string };
export interface MatchRecord {
  readonly sequence: number;
  readonly pattern: string;
  readonly span: { readonly start: number; readonly end: number };
  readonly corpus_sentence_ordinal: number;
  readonly document_ordinal: number;
  readonly document_sentence_ordinal?: number;
  readonly source_name: string;
  readonly source_metadata?: {
    readonly document?: {
      readonly title?: string;
      readonly author?: string;
      readonly identifier?: unknown;
      readonly release?: unknown;
      readonly url?: unknown;
      readonly doi?: unknown;
    };
  };
  readonly preview_omitted?: boolean;
  readonly work_location?: {readonly chapter?:string;readonly paragraph_start?:number;readonly sentence:number};
  readonly surface: string;
  readonly sentence_text?: readonly [string,string,string];
  readonly captures?: readonly { readonly name: string; readonly span: { readonly start: number; readonly end: number } }[];
  readonly graph_bindings?: readonly GraphBinding[];
  readonly tokens: readonly Token[];
  readonly left_context?: readonly Token[];
  readonly right_context?: readonly Token[];
}

export function workExcerpts(rows:readonly MatchRecord[],context:number) {
  const windows:{rows:MatchRecord[];tokens:Map<number,Token>;end:number}[]=[];
  for(const row of rows){
    const left=context?row.left_context?.slice(-context)??[]:[];
    const tokens=row.preview_omitted?[]:[...left,...row.tokens,...(row.right_context??[]).slice(0,context)];
    const first=tokens[0]?.index, end=tokens.at(-1)?.index;
    let window=windows.at(-1);
    if(!window||first===undefined||window.end<0||first>window.end+1
      ||window.rows[0].corpus_sentence_ordinal!==row.corpus_sentence_ordinal){
      window={rows:[],tokens:new Map(),end:-1};
      windows.push(window);
    }
    window.rows.push(row);
    for(const token of tokens)window.tokens.set(token.index,token);
    window.end=Math.max(window.end,end??-1);
  }

  return windows.map(({rows,tokens})=>{
    const ordered=[...tokens.values()].sort((a,b)=>a.index-b.index);
    const start=ordered[0]?.index??rows[0].span.start;
    const text=(from:number,to:number)=>textOf(ordered.slice(from-start,to-start));
    const space=(at:number)=>at>start&&ordered[at-start]?.space_before?' ':'';
    let written=start;
    const hits=rows.map(row=>{
      const from=Math.max(written,row.span.start);
      const before=written<from?space(written)+text(written,from):'';
      const match=from<row.span.end?text(from,row.span.end):'';
      written=Math.max(written,row.span.end);
      return {row,before:before+(match?space(from):''),text:match};
    });
    const end=start+ordered.length;
    return {
      hits,
      after:space(written)+text(written,end),
      cutBefore:ordered.length>0&&start>0,
      cutAfter:ordered.length>0&&rows.some(row=>(row.right_context?.at(-1)?.index??-1)>=end),
    };
  });
}
export interface Diagnostic { readonly schema: "lingrep.diagnostic/v1"; readonly type: "diagnostic"; readonly data: { readonly stage: string; readonly severity: string; readonly message: string; readonly location?: { readonly line?: number; readonly column?: number; readonly source_span?: {readonly start:number;readonly end:number} } | null; readonly related_locations?: readonly { readonly message: string }[]; readonly [key:string]:unknown }; }
export interface SnapshotFields extends Question {
  readonly diagnostics: readonly Diagnostic[];
  readonly notices: readonly string[];
  readonly id: string;
  readonly counts: Readonly<Record<string, number>>;
  readonly rows: Readonly<Record<string, readonly MatchRecord[]>>;
  readonly definitions: readonly string[];
  readonly received: number;
  readonly version: number;
  readonly error: string | null;
  readonly error_code: 'analysis_changed' | 'vectors_changed' | 'result_limit' | null;
  readonly contract_run: { readonly analysis_identity: string; readonly vectors_blake3?:string; readonly overlaps?:OverlapOverride } | null;
}
export type RunningSnapshot = SnapshotFields & { readonly phase: 'running' };
export type CompletedSnapshot = SnapshotFields & { readonly phase: 'complete' };
export type RunSnapshot = RunningSnapshot | CompletedSnapshot | (SnapshotFields & { readonly phase: 'failed' | 'cancelled' });
export interface SearchState {
  readonly current: RunSnapshot | null;
  readonly completed: CompletedSnapshot | null;
  readonly previous: CompletedSnapshot | null;
}
export interface Dataset { label:string; documents:number|null; sentences:number|null; analysis_identity:string|null; readiness:'ready'|'checking'|'building'|'failed'; }
export interface CatalogDefinition { readonly name: string; readonly count_only: boolean; }
export interface Configuration { vectors_blake3?:string; datasets: Record<string, Dataset>; source: string; /** The fingerprint of `source`, from servers that publish it. */ catalog_fingerprint?: string; definitions?: readonly CatalogDefinition[]; question: string; labels: Record<string, { labels?: Partial<Record<Locale, string>>; values?: Record<string, { labels: Partial<Record<Locale, string>> }> }>; value_names?: Readonly<Record<string,Readonly<Record<string,Readonly<Record<string,Readonly<Partial<Record<Locale,string>>>>>>>>>; }
export type MetadataValue = string | number | boolean;
export type MetadataCondition = { numeric: true; min: string; max: string } | { numeric?: false; list: boolean; exclude: boolean; values: MetadataValue[]; labels?: Record<string, string> };
export interface QuestionSettings { metadata: Record<string, MetadataCondition>; raw: string; context: number; lines: number; }
export interface QuestionControls { state: QuestionSettings; cancelPendingSearch(): void; setLineLimit(visible:boolean,hasLines:boolean): void; where(): string; entries(): Record<string, string | number>; localize(): void; restore(params: URLSearchParams): void; }
export interface Field { key: string; list: boolean; numeric: boolean; min: number; max: number; present: number; }
export interface MetadataResult { fields: Field[]; documents: number; values: { value: MetadataValue; label: string; documents: number }[]; next: string | null; }
export interface SentenceSpan { kind:string; start:number; end:number; head:number|null; label:string|null; governor:number|null; }
export interface StoredSentence { spans?:readonly SentenceSpan[]; analysis_identity: string; sentence: number; tokens: readonly Token[]; }
export interface DocumentSummary { ordinal: number; title: string; author: string; matches: number; }
export interface WorkGroup { document: Omit<DocumentSummary,'matches'> & {matches:number|null}; edition: string; rows: MatchRecord[]; }
export interface WorkSamplesPage { groups: WorkGroup[]; total: number | null; next: number | null; }
export interface WorkResultsPage { groups: WorkGroup[]; total: number; start: number; next: number | null; previous: number | null; }
export interface DocumentPage { landmarks: DocumentSummary[]; after: number; start: number; matches_total: number; previous: number | null; documents_total: number; documents_offset: number; selected: DocumentSummary | null; position: number | null; previous_document: number | null; next_document: number | null; documents: DocumentSummary[]; rows: MatchRecord[]; next: number | null; document: number | null; }
export interface DocumentView { request: {document:number|null;after:number;documentsOffset:number|null;scopeDocument:number|null;limit:number}|null; scopeDocument: number | null; returnAfter: number; landmarks: DocumentSummary[]; start: number; matchesTotal: number; query: string; documentsTotal: number; documentsOffset: number; selectedDoc: DocumentSummary | null; position: number | null; previousDoc: number | null; nextDoc: number | null; documents: DocumentSummary[] | null; document: number | null; rows: MatchRecord[]; after: number; next: number | null; previousAfter: number | null; loading: boolean; error: string | null; epoch: number; limit: number; }
export interface SavedQuestion { format: 'lingrep.question/v1' | 'lingrep.question-probe/v1'; question: string; source: string; corpus: string; analysis: string; where: string; [key: string]: string | number; }
/** A run's failure text, translated when the server reports a known failure code. */
export const runError = (run: Pick<RunSnapshot,'error'|'error_code'>, t: (key: string) => string): string | null => run.error_code === 'analysis_changed' ? t('analysisChanged') : run.error_code === 'result_limit' ? t('resultLimit') : run.error;
export const errorMessage = (error: unknown): string => error instanceof Error ? error.message : String(error);
export function element<T extends HTMLElement = HTMLElement>(selector: string, root: ParentNode = document): T {
  const node = root.querySelector<T>(selector);
  if (!node) throw new Error(`Missing interface element: ${selector}`);
  return node;
}
export function runningSnapshot(id: string, question: Question): RunningSnapshot {
  return { ...question, id, phase: 'running', counts: {}, rows: {}, definitions: [], received: 0, version: 0, error: null, error_code: null, diagnostics: [], notices: [], contract_run: null };
}
export interface SearchUpdate {
  readonly id: string;
  readonly reset: boolean;
  readonly patch: Partial<SnapshotFields> & { readonly phase?: RunSnapshot['phase'] };
  readonly append: SnapshotFields['rows'];
}
const objectValue = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null && !Array.isArray(value);
const finiteNumber = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value);
const tokenValue = (value: unknown): boolean => objectValue(value) && Number.isSafeInteger(value.index) && Number(value.index)>=0 && objectValue(value.attributes) && typeof value.attributes.text==='string' && (value.space_before===undefined||typeof value.space_before==='boolean') && Object.values(value.attributes).every(v=>typeof v==='string'||Array.isArray(v)&&v.every(member=>typeof member==='string'));
function diagnosticValue(value:unknown):boolean {
  if(!objectValue(value)||value.schema!=='lingrep.diagnostic/v1'||value.type!=='diagnostic'||!objectValue(value.data))return false;
  const data=value.data;
  if(!['stage','severity','message'].every(key=>typeof data[key]==='string'))return false;
  if(data.location==null)return true;
  if(!objectValue(data.location))return false;
  const location=data.location;
  if(!['line','column'].every(key=>location[key]==null||Number.isSafeInteger(location[key])&&Number(location[key])>0))return false;
  const span=location.source_span;
  return span==null||objectValue(span)&&Number.isSafeInteger(span.start)&&Number.isSafeInteger(span.end)&&Number(span.start)>=0&&Number(span.end)>=Number(span.start);
}
function matchValue(value: unknown): boolean {
  if (!objectValue(value) || !objectValue(value.span)) return false;
  if (value.preview_omitted !== undefined && typeof value.preview_omitted !== 'boolean') return false;
  if (!['sequence','corpus_sentence_ordinal','document_ordinal'].every(key => finiteNumber(value[key]))) return false;
  if (!['pattern','source_name','surface'].every(key => typeof value[key] === 'string')) return false;
  if (!finiteNumber(value.span.start) || !finiteNumber(value.span.end) || value.span.end < value.span.start) return false;
  return ['tokens','left_context','right_context'].every(key => value[key] === undefined && key !== 'tokens' || Array.isArray(value[key]) && value[key].every(tokenValue));
}
export const validVectorDigest = (value:unknown): value is string => typeof value==='string'&&/^[0-9a-f]{64}$/.test(value);

const snapshotChecks: Readonly<Record<Exclude<keyof RunSnapshot,'rows'>,(value: unknown)=>boolean>> = {
  id: v=>typeof v==='string', source:v=>typeof v==='string',dataset:v=>typeof v==='string',where:v=>typeof v==='string',
  phase:v=>typeof v==='string'&&['running','complete','failed','cancelled'].includes(v),
  received:finiteNumber,version:finiteNumber,
  diagnostics:v=>Array.isArray(v)&&v.every(diagnosticValue),
  notices:v=>Array.isArray(v)&&v.every(value=>typeof value==='string'),
  error:v=>v===null||typeof v==='string',error_code:v=>v===null||v==='analysis_changed'||v==='vectors_changed'||v==='result_limit',definitions:v=>Array.isArray(v)&&v.every(x=>typeof x==='string'),
  counts:v=>objectValue(v)&&Object.values(v).every(finiteNumber),
  contract_run:v=>v===null||objectValue(v)&&typeof v.analysis_identity==='string'&&(v.vectors_blake3===undefined||validVectorDigest(v.vectors_blake3))&&(v.overlaps===undefined||v.overlaps==='keep'||v.overlaps==='longest'),
};
/** Every field of a run snapshot except `rows`, which an update carries as `append`. */
export const SNAPSHOT_FIELDS: readonly string[] = Object.keys(snapshotChecks);

export function parseUpdate(text: string): SearchUpdate {
  const value: unknown = JSON.parse(text);
  if (!objectValue(value) || typeof value.id !== 'string' || typeof value.reset !== 'boolean' || !objectValue(value.patch) || !objectValue(value.append)) throw new Error('Invalid run update envelope.');
  if(value.patch.id!==undefined&&value.patch.id!==value.id)throw new Error('Run update identity mismatch.');
  for(const [key,field] of Object.entries(value.patch))if(!Object.hasOwn(snapshotChecks,key)||!snapshotChecks[key as keyof typeof snapshotChecks](field))throw new Error(`Invalid run update field: ${key}.`);
  for(const rows of Object.values(value.append))if(!Array.isArray(rows)||!rows.every(matchValue))throw new Error('Invalid match records in run update.');
  if(Object.values(value.append).some(rows=>(rows as unknown[]).length)&&!finiteNumber(value.patch.version))throw new Error('Match update has no version.');
  return value as unknown as SearchUpdate;
}

export function parseSnapshot(value: unknown): RunSnapshot {
  if(!objectValue(value)||!objectValue(value.rows)||!SNAPSHOT_FIELDS.every(key=>Object.hasOwn(value,key)))throw new Error('The saved result could not be read. Run the question again.');
  parseUpdate(JSON.stringify({id:value.id,reset:true,patch:Object.fromEntries(Object.entries(value).filter(([key])=>key!=='rows')),append:value.rows}));
  return value as unknown as RunSnapshot;
}

export function sourceSelection(source:string, span:{readonly start:number;readonly end:number}):readonly [number,number] | null {
  const bytes=new TextEncoder().encode(source);
  if(!Number.isSafeInteger(span.start)||!Number.isSafeInteger(span.end)||span.start<0||span.end<span.start||span.end>bytes.length)return null;
  const decoder=new TextDecoder('utf-8',{fatal:true});
  try{return [decoder.decode(bytes.subarray(0,span.start)).length,decoder.decode(bytes.subarray(0,span.end)).length];}catch{return null;}
}

const BASIC_ATTRIBUTES=['surface','text','lemma','norm','upos','xpos','dep.head','dep.rel','unidic.cform','unidic.ctype','unidic.kana','unidic.pron','unidic.orthbase','unidic.lform','unidic.goshu','unidic.pos1','unidic.pos2','unidic.pos3','unidic.pos4','unidic.pronbase','unidic.kanabase'];
/** The token-detail rows' keys, at most 18, in reading order: the portable keys and the dependency, then UniDic's, then the token's others except raw CoNLL-U fields. A narrow panel shows the first rows only. */
export function basicAttributeKeys(attributes:Readonly<Record<string,unknown>>):string[] {
  return [...BASIC_ATTRIBUTES.filter(key=>key in attributes),...Object.keys(attributes).filter(key=>!BASIC_ATTRIBUTES.includes(key)&&!key.startsWith('conllu.'))].slice(0,18);
}
/** The offset of the line defining `name` in a catalog source (`name :=`, after an optional definition keyword), or -1. */
export function definitionOffset(source:string, name:string):number {
  const escaped=name.replace(/[.*+?^${}()|[\]\\]/g,'\\$&');
  return source.search(new RegExp(`^[ \\t]*(?:(?:pattern|fragment|lexicon|set)[ \\t]+)?${escaped}[ \\t]*:=`,'m'));
}
export function parseStoredSentence(value:unknown):StoredSentence {
  if(!objectValue(value)||typeof value.analysis_identity!=='string'||!Number.isSafeInteger(value.sentence)||Number(value.sentence)<0||!Array.isArray(value.tokens)||!value.tokens.every(tokenValue))throw new Error('The stored token analysis could not be read.');
  if (value.spans !== undefined) {
    const spans = value.spans, length = value.tokens.length;
    const validIndex = (index:unknown, limit:number) => Number.isSafeInteger(index) && Number(index)>=0 && Number(index)<limit;
    if (!Array.isArray(spans) || !spans.every(span => objectValue(span) && typeof span.kind === 'string'
      && validIndex(span.start,length) && validIndex(span.end,length+1) && Number(span.end)>Number(span.start)
      && (span.head == null || validIndex(span.head,Number(span.end)) && Number(span.head)>=Number(span.start))
      && (span.label == null || typeof span.label === 'string') && (span.governor == null || validIndex(span.governor,spans.length)))) {
      throw new Error('The stored sentence spans could not be read.');
    }
  }
  return value as unknown as StoredSentence;
}

/** A search's restriction to one published definition, one corpus document, or both, as a run request's `pattern` and `document` fields carry it. */
export interface SearchLimit { readonly pattern: string | null; readonly document: number | null; }

/** Returns definitions with counts at least half the largest positive count. */
export function overflowingDefinitions(counts: Readonly<Record<string, number>>): string[] {
  const largest = Math.max(0, ...Object.values(counts));
  return largest > 0 ? Object.keys(counts).filter(name => counts[name] * 2 >= largest) : [];
}

const shellWord = (value: string) => "'" + value.replaceAll("'", "'\\''") + "'";
/** Builds a command that applies the scope clause and filters JSONL records by definition and document. */
export function cliCommand(where: string, limit: SearchLimit | null, overlaps?: OverlapOverride): string {
  let command = 'ling --json matches --corpus CORPUS.lingcorpus --patterns query.lx --context 24';
  if (where) command += ' --where ' + shellWord(where);
  if (overlaps) command += ' --overlaps ' + overlaps;
  const tests = [
    ...(limit?.pattern ? [`.data.pattern == ${JSON.stringify(limit.pattern)}`] : []),
    ...(limit?.document != null ? [`.data.document_ordinal == ${limit.document}`] : []),
  ];
  if (tests.length) command += ' | jq -c ' + shellWord(`select(.type == "match" and ${tests.join(' and ')})`);
  return command;
}

const diagnosticMessages: Readonly<Record<string, Readonly<Record<Locale, string>>>> = {
  'invalid lingrep patterns syntax': {
    en: 'The pattern is not written correctly. Check that every bracket is closed and every definition ends with a period.',
    ja: 'パターンの書き方に誤りがあります。括弧が閉じているか、各定義がピリオドで終わっているかを確認してください。',
  },
};
/** Japanese for the compiler's full-width-character notes, matched on the note text the compiler writes. */
const noteMessages: readonly (readonly [RegExp, (found: RegExpMatchArray) => string])[] = [
  [/^`(.+)` \(U\+[0-9A-F]{4}\) is full-width; write the ASCII `(.)` instead$/u, found => `「${found[1]}」は全角文字です。半角の「${found[2]}」を入力してください。`],
  [/^`.+` \(U\+[0-9A-F]{4}\) is a full-width space; write an ASCII space instead$/u, () => '全角スペースではなく半角スペースで区切ってください。'],
];
function noteText(message: string, locale: Locale): string {
  if (locale === 'ja') for (const [pattern, text] of noteMessages) {
    const found = message.match(pattern);
    if (found) return text(found);
  }
  return `${message}.`;
}
/** A catalog diagnostic as one located sentence in `locale`, followed by its notes; messages without a translation stay as the compiler wrote them. */
export function diagnosticText(diagnostic: Diagnostic, locale: Locale): string {
  const {line, column} = diagnostic.data.location ?? {};
  const message = [diagnosticMessages[diagnostic.data.message]?.[locale] ?? diagnostic.data.message, ...(diagnostic.data.related_locations ?? []).map(note => noteText(note.message, locale))].join(' ');
  if (!line) return message;
  const place = locale === 'ja' ? `${line} 行${column ? ` ${column} 文字目` : ''}` : `Line ${line}${column ? `, column ${column}` : ''}`;
  return `${place}: ${message}`;
}

export const LOCALE_KEY = 'lingrep-web:locale:v1';
/** The saved page language, shared with the other lingrep-web pages: that key, else this page's former `ling-questions-locale` key, else the browser language. */
export function storedLocale(storage: Pick<Storage, 'getItem'> | null | undefined, language: string): Locale {
  for (const key of [LOCALE_KEY, 'ling-questions-locale']) {
    try {
      const stored = storage?.getItem(key);
      if (stored === 'ja' || stored === 'en') return stored;
    } catch { /* Fall through to the browser language. */ }
  }
  return language.toLowerCase().startsWith('ja') ? 'ja' : 'en';
}

/** The name a match's document is shown by: its metadata title, else its source name without a corpus file extension. */
export function documentTitle(row: Pick<MatchRecord, 'source_name' | 'source_metadata'>): string {
  return row.source_metadata?.document?.title ?? row.source_name.replace(/\.(conllu|jsonl|txt|md|xml)$/i, '');
}

type DocumentMetadata = NonNullable<NonNullable<MatchRecord['source_metadata']>['document']>;

export type SourceLink =
  | { readonly kind: 'soranoha-reader'; readonly href: string; readonly atMatch: boolean }
  | { readonly kind: 'source' | 'doi' | 'release-doi'; readonly href: string; readonly text: string };

export interface WorkFile {
  readonly kind: 'plaintext' | 'tei';
  readonly href: string;
  readonly atMatch: boolean;
}

export interface SourceLinks {
  readonly source: readonly SourceLink[];
  readonly files: readonly WorkFile[];
  readonly filesPinned: boolean;
}

const DOI = /^(?:doi:|https?:\/\/(?:dx\.)?doi\.org\/)?(10\.\d{4,9}\/\S+)$/i;
const SORANOHA_ID = /^\d{6}_\d{6}$/;
const RELEASE_HASH = /^[0-9a-f]{64}$/;

function encodeFragmentPart(text: string): string {
  return encodeURIComponent(text).replace(/-/g, '%2D');
}

function soranohaTextFragment(before: string, hit: string, after: string): string {
  const cleanHit = hit.split(/[\r\n]/, 1)[0].trim();
  if (!cleanHit) return '';
  const prefix = [...(before.split(/[\r\n]/).at(-1) ?? '')].slice(-10).join('').trimStart();
  const suffix = [...(after.split(/[\r\n]/, 1)[0] ?? '')].slice(0, 10).join('').trimEnd();
  const parts: string[] = [];
  if (prefix) parts.push(`${encodeFragmentPart(prefix)}-`);
  parts.push(encodeFragmentPart(cleanHit));
  if (suffix) parts.push(`-${encodeFragmentPart(suffix)}`);
  return `#:~:text=${parts.join(',')}`;
}

function webUrl(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  try {
    const url = new URL(value);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
  } catch {
    return null;
  }
}

function soranohaWorkLinks(
  doc: DocumentMetadata,
  row: Pick<MatchRecord, 'surface' | 'sentence_text'>,
  sentence: readonly [string, string, string] | undefined,
): { reader: SourceLink; files: WorkFile[]; filesPinned: boolean } | null {
  const identifier = typeof doc.identifier === 'string' && SORANOHA_ID.test(doc.identifier) ? doc.identifier : null;
  const release = typeof doc.release === 'string' && RELEASE_HASH.test(doc.release) ? doc.release : null;
  if (!identifier || doc.url !== `https://soranoha.org/works/${identifier}/`) return null;
  const context = sentence ?? row.sentence_text;
  const fragment = context ? soranohaTextFragment(context[0], context[1] || row.surface, context[2]) : '';
  const pinnedBase = release
    ? `https://soranoha.org/releases/${release}/works/${identifier}`
    : `https://soranoha.org/works/${identifier}`;
  const atMatch = fragment !== '';
  return {
    reader: { kind: 'soranoha-reader', href: `https://soranoha.org/works/${identifier}/read${fragment}`, atMatch },
    files: [
      { kind: 'plaintext', href: `${pinnedBase}/plaintext${fragment}`, atMatch },
      { kind: 'tei', href: `${pinnedBase}/tei`, atMatch: false },
    ],
    filesPinned: release !== null,
  };
}

function doiLink(value: unknown): { href: string; doi: string } | null {
  const doi = typeof value === 'string' ? DOI.exec(value.trim())?.[1] : undefined;
  return doi ? { href: `https://doi.org/${doi.split('/').map(encodeURIComponent).join('/')}`, doi } : null;
}

/** The address a document metadata value links to: an http(s) `url` value, or a `doi` value resolved through doi.org; `null` for any other key or value. */
export function metadataValueLink(key: string, value: string): string | null {
  if (key === 'url') return webUrl(value);
  if (key === 'doi') return doiLink(value)?.href ?? null;
  return null;
}

/**
 * For a document whose `url` is `https://soranoha.org/works/<identifier>/`, returns a link to that Soranoha work's reader in `source`, and its
 * plaintext page and TEI file in `files`; a 64-hex `release` pins the files to that release and sets `filesPinned`. The reader and plaintext
 * links carry a text fragment that selects the match only when `sentence` or `row.sentence_text` supplies the matched sentence.
 * For any other document, `source` holds its `url` when that value is an http(s) URL, with the URL's host name as `text`. For every document,
 * `source` adds a doi.org link when `doi` holds a DOI, bare or prefixed with `doi:` or a doi.org URL, with the DOI as `text`; a Soranoha
 * work's `doi` identifies the archive release that contains it, so its kind is `release-doi`.
 */
export function sourceLinks(
  row: Pick<MatchRecord, 'source_metadata' | 'surface' | 'sentence_text'>,
  sentence?: readonly [string, string, string],
): SourceLinks {
  const doc = row.source_metadata?.document;
  if (!doc) return { source: [], files: [], filesPinned: false };
  const soranoha = soranohaWorkLinks(doc, row, sentence);
  const source: SourceLink[] = soranoha ? [soranoha.reader] : [];
  const url = soranoha ? null : webUrl(doc.url);
  if (url) source.push({ kind: 'source', href: url, text: new URL(url).hostname.replace(/^www\./, '') });
  const doi = doiLink(doc.doi);
  if (doi) source.push({ kind: soranoha ? 'release-doi' : 'doi', href: doi.href, text: doi.doi });
  return { source, files: soranoha?.files ?? [], filesPinned: soranoha?.filesPinned ?? false };
}
