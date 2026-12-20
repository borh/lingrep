import { parseStoredSentence, type Locale, type StoredSentence, parseUpdate, type RunningSnapshot, type RunSnapshot } from './model.js';
import { applyUpdate } from './state.mjs';
import { searchRequest, type QueryRecipe } from './query.js';
export const serviceURL = (path:string,base:string=document.baseURI):string => new URL(path.replace(/^\/+/,''),base).href;
export class ServiceError extends Error {
  constructor(readonly status:number,message:string){super(message);}
}
export const expiredSearch = (error:unknown):boolean => error instanceof ServiceError && (error.status===404||error.status===410);
/** Returns null unless `payload.path` starts with `?`. */
export const workbenchHref = (payload:unknown,base:string=document.baseURI):string|null => {
  const path=(payload as {path?:unknown}|null)?.path;
  return typeof path==='string'&&path.startsWith('?')?serviceURL('workbench'+path,base):null;
};

export async function request<T>(path: string, options?: RequestInit): Promise<T> {
  const response = await fetch(serviceURL(path), options);
  const result = await response.json();
  if (!response.ok) {
    const detail = result?.error;
    throw new ServiceError(response.status, typeof detail === 'string' && detail.trim() ? detail : `HTTP ${response.status}`);
  }
  return result as T;
}

type Labels = Readonly<Record<string, string>>;
const translations: Partial<Record<Locale, Promise<Labels>>> = {};

export function readerLabels(locale: Locale): Promise<Labels> {
  return translations[locale] ??= request<Labels>(`assets/i18n/${locale}.json`).catch(error => {
    delete translations[locale];
    throw error;
  });
}

const post = (path:string,body:object={}) => request<{id:string}>(path,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});

const runs = 'api/questions/runs';

export class SearchSession {
  #pending: AbortController | null = null;
  #active: {id:string; detach:()=>void} | null = null;

  constructor(
    private readonly reconnecting: () => void,
    private readonly streamError: () => string,
    private readonly send = post,
    private readonly open = (path:string) => new EventSource(serviceURL(path)),
  ) {}

  get activeId() { return this.#active?.id ?? null; }
  get submitting() { return this.#pending !== null; }

  async cancel() {
    this.#pending?.abort();
    const active = this.#active;
    if (!active) return;
    try { await this.send(`${runs}/${active.id}/cancel`); }
    catch (error) { if (this.#active === active) throw error; }
  }

  async submit(recipe: QueryRecipe, signal?: AbortSignal): Promise<string | null> {
    this.#pending?.abort();
    const pending = this.#pending = new AbortController();
    const stop = () => pending.abort();
    signal?.addEventListener('abort', stop, {once:true});
    const accepted = async () => {
      const previous = this.#active;
      if (previous) {
        previous.detach();
        await this.send(`${runs}/${previous.id}/cancel`);
      }
      if (pending.signal.aborted) return null;
      // Let the POST complete so the client obtains the server run ID to cancel.
      const {id} = await this.send(runs, searchRequest(recipe));
      if (!pending.signal.aborted) return id;
      await this.send(`${runs}/${id}/cancel`);
      return null;
    };
    try {
      if (signal?.aborted) return null;
      const stopped = new Promise<null>(resolve => {
        pending.signal.addEventListener('abort', () => resolve(null), {once:true});
      });
      return await Promise.race([accepted(), stopped]);
    } finally {
      signal?.removeEventListener('abort', stop);
      if (this.#pending === pending) this.#pending = null;
    }
  }

  follow(initial: RunningSnapshot, publish: (snapshot:RunSnapshot, reset:boolean)=>void, signal?: AbortSignal) {
    const {id} = initial;
    let current = initial;
    return new Promise<RunSnapshot | null>(resolve => {
      const cancel = () => void this.send(`${runs}/${id}/cancel`).catch(()=>{});
      if (signal?.aborted) { cancel(); resolve(null); return; }
      const fail = () => {
        cancel();
        const failed: RunSnapshot = {...current, phase:'failed', error:this.streamError()};
        resolve(failed);
        publish(failed,false);
      };
      let events: EventSource;
      try { events = this.open(`${runs}/${id}/events`); }
      catch { fail(); return; }
      const close = () => {
        events.close();
        signal?.removeEventListener('abort',abort);
        this.#active = null;
      };
      const detach = () => { close(); resolve(null); };
      const abort = () => { detach(); cancel(); };
      const active = this.#active = {id,detach};
      signal?.addEventListener('abort', abort, {once:true});
      events.onerror = () => { if (this.#active === active) this.reconnecting(); };
      events.addEventListener('update', event => {
        if (this.#active !== active) return;
        let next: RunSnapshot;
        let reset: boolean;
        try {
          const update = parseUpdate(event.data);
          reset = update.reset;
          next = applyUpdate(current,update);
        }
        catch { close(); fail(); return; }
        if (next === current) return;
        if (next.phase === 'running') current = next;
        else { close(); resolve(next); }
        publish(next,reset);
      });
    });
  }
}

export class AnalysisChanged extends Error {
  constructor() { super('The stored sentence belongs to another corpus realization. Run this question again.'); }
}

export class SentenceStore {
  readonly #recent = new Map<string,Promise<StoredSentence>>();
  readonly #entries = new Map<string,Map<number,StoredSentence | Error>>();

  constructor(private readonly fetchSentence: (path:string) => Promise<unknown> = request) {}

  entry(dataset:string, analysis:string) {
    return this.#entries.get(JSON.stringify([dataset,analysis]));
  }

  read(dataset:string, analysis:string, sentence:number): Promise<StoredSentence> {
    const key = JSON.stringify([dataset,analysis,sentence]);
    const entry = this.entry(dataset,analysis);
    const listed = entry?.get(sentence);
    if (listed && !(listed instanceof Error)) return Promise.resolve(listed);
    const cached = this.#recent.get(key);
    if (cached) return cached;
    const pending = this.fetchSentence(`api/questions/data/${encodeURIComponent(dataset)}/tokens?sentence=${sentence}`)
      .then(value => {
        const data = parseStoredSentence(value);
        if (data.analysis_identity !== analysis) throw new AnalysisChanged();
        if (data.sentence !== sentence) throw new Error('The stored analysis belongs to another sentence.');
        if (listed instanceof Error) entry?.set(sentence,data);
        return data;
      });
    pending.catch(() => {
      if (this.#recent.get(key) === pending) this.#recent.delete(key);
    });
    if (this.#recent.size >= 16) this.#recent.delete(this.#recent.keys().next().value!);
    this.#recent.set(key,pending);
    return pending;
  }

  clearEntry() {
    this.#entries.clear();
  }

  async loadEntry(dataset:string, analysis:string, lines:readonly {sentence:number}[]) {
    const key = JSON.stringify([dataset,analysis]);
    if (this.#entries.has(key)) return false;
    const entry = new Map<number,StoredSentence | Error>();
    this.#entries.set(key,entry);
    const sentences = [...new Set(lines.map(line => line.sentence))];
    for (let i=0; i<sentences.length; i+=6) {
      if (this.#entries.get(key) !== entry) return false;
      await Promise.all(sentences.slice(i,i+6).map(async sentence => {
        try { entry.set(sentence,await this.read(dataset,analysis,sentence)); }
        catch (error) { entry.set(sentence,error instanceof Error ? error : new Error(String(error))); }
      }));
    }
    return this.#entries.get(key) === entry;
  }
}
