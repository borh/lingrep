import { parseStoredSentence, parseUpdate } from './model.js';
import { applyUpdate } from './state.mjs';
import { searchRequest } from './query.js';
export const serviceURL = (path, base = document.baseURI) => new URL(path.replace(/^\/+/, ''), base).href;
export class ServiceError extends Error {
    status;
    constructor(status, message) {
        super(message);
        this.status = status;
    }
}
export const expiredSearch = (error) => error instanceof ServiceError && (error.status === 404 || error.status === 410);
/** Returns null unless `payload.path` starts with `?`. */
export const workbenchHref = (payload, base = document.baseURI) => {
    const path = payload?.path;
    return typeof path === 'string' && path.startsWith('?') ? serviceURL('workbench' + path, base) : null;
};
export async function request(path, options) {
    const response = await fetch(serviceURL(path), options);
    const result = await response.json();
    if (!response.ok)
        throw new ServiceError(response.status, result.error ?? `HTTP ${response.status}`);
    return result;
}
const translations = {};
export function readerLabels(locale) {
    return translations[locale] ??= request(`assets/i18n/${locale}.json`).catch(error => {
        delete translations[locale];
        throw error;
    });
}
const post = (path, body = {}) => request(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
const runs = 'api/questions/runs';
export class SearchSession {
    reconnecting;
    streamError;
    send;
    open;
    #pending = null;
    #active = null;
    constructor(reconnecting, streamError, send = post, open = (path) => new EventSource(serviceURL(path))) {
        this.reconnecting = reconnecting;
        this.streamError = streamError;
        this.send = send;
        this.open = open;
    }
    get activeId() { return this.#active?.id ?? null; }
    get submitting() { return this.#pending !== null; }
    async cancel() {
        const active = this.#active;
        if (!active)
            return;
        try {
            await this.send(`${runs}/${active.id}/cancel`);
        }
        catch (error) {
            if (this.#active === active)
                throw error;
        }
    }
    async submit(recipe, signal) {
        this.#pending?.abort();
        const pending = this.#pending = new AbortController();
        const stop = () => pending.abort();
        signal?.addEventListener('abort', stop, { once: true });
        const accepted = async () => {
            const previous = this.#active;
            if (previous) {
                previous.detach();
                await this.send(`${runs}/${previous.id}/cancel`);
            }
            if (pending.signal.aborted)
                return null;
            // Keep the POST alive to learn which server run needs cancellation.
            const { id } = await this.send(runs, searchRequest(recipe));
            if (!pending.signal.aborted)
                return id;
            await this.send(`${runs}/${id}/cancel`);
            return null;
        };
        try {
            if (signal?.aborted)
                return null;
            const stopped = new Promise(resolve => {
                pending.signal.addEventListener('abort', () => resolve(null), { once: true });
            });
            return await Promise.race([accepted(), stopped]);
        }
        finally {
            signal?.removeEventListener('abort', stop);
            if (this.#pending === pending)
                this.#pending = null;
        }
    }
    follow(initial, publish, signal) {
        const { id } = initial;
        let current = initial;
        return new Promise(resolve => {
            const cancel = () => void this.send(`${runs}/${id}/cancel`).catch(() => { });
            if (signal?.aborted) {
                cancel();
                resolve(null);
                return;
            }
            const fail = () => {
                cancel();
                const failed = { ...current, phase: 'failed', error: this.streamError() };
                resolve(failed);
                publish(failed, false);
            };
            let events;
            try {
                events = this.open(`${runs}/${id}/events`);
            }
            catch {
                fail();
                return;
            }
            const close = () => {
                events.close();
                signal?.removeEventListener('abort', abort);
                this.#active = null;
            };
            const detach = () => { close(); resolve(null); };
            const abort = () => { detach(); cancel(); };
            const active = this.#active = { id, detach };
            signal?.addEventListener('abort', abort, { once: true });
            events.onerror = () => { if (this.#active === active)
                this.reconnecting(); };
            events.addEventListener('update', event => {
                if (this.#active !== active)
                    return;
                let next;
                let reset;
                try {
                    const update = parseUpdate(event.data);
                    reset = update.reset;
                    next = applyUpdate(current, update);
                }
                catch {
                    close();
                    fail();
                    return;
                }
                if (next === current)
                    return;
                if (next.phase === 'running')
                    current = next;
                else {
                    close();
                    resolve(next);
                }
                publish(next, reset);
            });
        });
    }
}
export class AnalysisChanged extends Error {
    constructor() { super('The stored sentence belongs to another corpus realization. Run this question again.'); }
}
export class SentenceStore {
    fetchSentence;
    #recent = new Map();
    #entries = new Map();
    constructor(fetchSentence = request) {
        this.fetchSentence = fetchSentence;
    }
    entry(dataset, analysis) {
        return this.#entries.get(JSON.stringify([dataset, analysis]));
    }
    read(dataset, analysis, sentence) {
        const key = JSON.stringify([dataset, analysis, sentence]);
        const entry = this.entry(dataset, analysis);
        const listed = entry?.get(sentence);
        if (listed && !(listed instanceof Error))
            return Promise.resolve(listed);
        const cached = this.#recent.get(key);
        if (cached)
            return cached;
        const pending = this.fetchSentence(`api/questions/data/${encodeURIComponent(dataset)}/tokens?sentence=${sentence}`)
            .then(value => {
            const data = parseStoredSentence(value);
            if (data.analysis_identity !== analysis)
                throw new AnalysisChanged();
            if (data.sentence !== sentence)
                throw new Error('The stored analysis belongs to another sentence.');
            if (listed instanceof Error)
                entry?.set(sentence, data);
            return data;
        });
        pending.catch(() => {
            if (this.#recent.get(key) === pending)
                this.#recent.delete(key);
        });
        if (this.#recent.size >= 16)
            this.#recent.delete(this.#recent.keys().next().value);
        this.#recent.set(key, pending);
        return pending;
    }
    clearEntry() {
        this.#entries.clear();
    }
    async loadEntry(dataset, analysis, lines) {
        const key = JSON.stringify([dataset, analysis]);
        if (this.#entries.has(key))
            return false;
        const entry = new Map();
        this.#entries.set(key, entry);
        const sentences = [...new Set(lines.map(line => line.sentence))];
        for (let i = 0; i < sentences.length; i += 6) {
            if (this.#entries.get(key) !== entry)
                return false;
            await Promise.all(sentences.slice(i, i + 6).map(async (sentence) => {
                try {
                    entry.set(sentence, await this.read(dataset, analysis, sentence));
                }
                catch (error) {
                    entry.set(sentence, error instanceof Error ? error : new Error(String(error)));
                }
            }));
        }
        return this.#entries.get(key) === entry;
    }
}
