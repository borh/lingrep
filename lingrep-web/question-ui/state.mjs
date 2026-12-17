import { runningSnapshot } from './model.js';
export function receive(state, snapshot) {
    if (state.current?.phase !== 'running' || snapshot.id !== state.current.id)
        return state;
    return { ...state, current: snapshot, completed: snapshot.phase === 'complete' ? snapshot : state.completed };
}
export function begin(state, current) {
    return { current, previous: state.completed, completed: current.phase === 'complete' ? current : state.completed };
}
export function restoreSearch(loaded, { explicit, attemptId, completedId }) {
    const previous = completedId ? loaded.get(completedId) ?? null : null;
    const evidence = explicit ? loaded.get(explicit) ?? null : previous;
    const current = (attemptId && loaded.get(attemptId)) || evidence;
    const completed = previous?.phase === 'complete' ? previous : evidence?.phase === 'complete' ? evidence : null;
    const state = { current: null, previous: null, completed };
    return { evidence, state: current ? begin(state, current) : state };
}
export function resultSelection({ current, previous }, behavior, linked = null, inspected = null) {
    const automatic = behavior === 'keep' && current?.phase !== 'complete' && previous ? previous : current;
    const selected = linked ?? inspected;
    return { current, previous, behavior, linked, inspected, automatic, target: selected ?? automatic, follow: !selected };
}
export function resultPanels(selection, context) {
    const { current, previous, behavior, linked, automatic } = selection;
    const { replay, sections, pagePending, inspectionAttached } = context;
    const inspected = inspectionAttached ? selection.inspected : null;
    const earlier = replay ? previous : linked ?? previous;
    const compared = !sections.size && behavior === 'compare' && !!earlier && earlier.id !== current?.id;
    const pinned = !sections.size && current?.phase === 'complete' && ((linked && linked.id !== current.id) ||
        (behavior === 'keep' && inspected && inspected.id !== current.id)) ? linked ?? inspected : null;
    const preparing = pagePending && !replay && behavior === 'keep' && !linked &&
        current?.phase === 'complete' && !!previous && previous.id !== current.id;
    const displayed = new Map(sections);
    function show(run) {
        if (run && (run.phase !== 'failed' || Object.keys(run.counts).length))
            displayed.set(run.id, run);
    }
    if (replay)
        show(current);
    else if (compared) {
        show(earlier);
        show(current);
    }
    else if (preparing)
        show(previous);
    else
        show(linked ?? pinned ?? automatic);
    return { displayed, compared, pinned, preparing };
}
export function applyUpdate(current, update) {
    if (current.phase !== 'running' || update.id !== current.id)
        return current;
    const version = update.patch.version ?? current.version;
    if (version < current.version || !update.reset && version === current.version && Object.keys(update.append).length)
        return current;
    for (const key of ['source', 'dataset', 'where'])
        if (update.patch[key] != null && update.patch[key] !== current[key])
            throw new Error('Run identity changed during an update.');
    if (current.contract_run && update.patch.contract_run && current.contract_run.analysis_identity !== update.patch.contract_run.analysis_identity)
        throw new Error('Corpus identity changed during an update.');
    const rows = update.reset ? update.append : Object.keys(update.append).length ? { ...current.rows, ...Object.fromEntries(Object.entries(update.append).map(([name, added]) => [name, [...(Object.hasOwn(current.rows, name) ? current.rows[name] : []), ...added]])) } : current.rows;
    return { ...current, ...update.patch, counts: update.reset ? update.patch.counts ?? {} : update.patch.counts ? { ...current.counts, ...update.patch.counts } : current.counts, rows };
}
export class RunReplay {
    #frames = [];
    #preview = { rows: {} };
    get length() { return this.#frames.length; }
    record(snapshot, reset) {
        // Even an unsampled reset ends the previous append-only preview.
        if (reset)
            this.#preview = { rows: snapshot.rows };
        const previous = this.#frames.at(-1);
        if (snapshot.phase === 'running' && (this.length >= 239 || previous?.fields.received === snapshot.received))
            return;
        const { rows, ...fields } = snapshot;
        const preview = this.#preview;
        preview.rows = rows;
        const lengths = Object.fromEntries(Object.entries(rows).map(([name, values]) => [name, values.length]));
        this.#frames.push({ fields, lengths, preview });
    }
    at(index) {
        const { fields, lengths, preview } = this.#frames[index];
        const rows = Object.fromEntries(Object.entries(lengths).map(([name, n]) => {
            const values = preview.rows[name];
            return [name, n >= values.length ? values : values.slice(0, n)];
        }));
        return { ...fields, rows };
    }
    serialize() {
        const frames = this.#frames.map(({ fields: { id, phase, received, counts, version, definitions } }) => ({ id, phase, received, counts, version, definitions }));
        return JSON.stringify({ final: { id: frames.at(-1)?.id }, frames });
    }
    static restore(final, value) {
        try {
            const saved = JSON.parse(value ?? 'null');
            const replay = new RunReplay();
            if (saved?.final?.id !== final.id)
                return replay;
            const { rows, ...fields } = final;
            const preview = { rows };
            for (const frame of saved.frames) {
                const lengths = Object.fromEntries(Object.keys(rows).map(name => [name, frame.counts[name] ?? 0]));
                replay.#frames.push({ fields: { ...fields, ...frame }, lengths, preview });
            }
            return replay;
        }
        catch {
            return new RunReplay();
        }
    }
}
export class SearchHistory {
    #state = { current: null, previous: null, completed: null };
    #recording = null;
    #recorded = new RunReplay();
    #playback = null;
    #failedRequests = 0;
    get snapshot() { return this.#state; }
    get current() { return this.#state.current; }
    get previous() { return this.#state.previous; }
    get completed() { return this.#state.completed; }
    get recorded() { return this.#recorded; }
    get replaying() { return this.#playback !== null; }
    restore(state, replay) {
        this.#playback = null;
        this.#state = state;
        this.#recording = null;
        this.#recorded = state.completed ? RunReplay.restore(state.completed, replay) : new RunReplay();
    }
    start(id, question) {
        this.#playback = null;
        this.#recording = null;
        const initial = runningSnapshot(id, question);
        this.#state = begin(this.#state, initial);
        return initial;
    }
    failedRequest(question, error) {
        const initial = this.start(`request-${++this.#failedRequests}`, question);
        this.accept({ ...initial, phase: 'failed', error }, false);
    }
    accept(snapshot, reset) {
        if (this.replaying)
            return false;
        const next = receive(this.#state, snapshot);
        if (next === this.#state)
            return false;
        this.#state = next;
        if (snapshot.phase === 'failed' || snapshot.phase === 'cancelled') {
            this.#recording = null;
        }
        else {
            const frames = this.#recording ?? new RunReplay();
            frames.record(snapshot, reset);
            if (snapshot.phase === 'complete')
                this.#recorded = frames;
            this.#recording = snapshot.phase === 'running' ? frames : null;
        }
        return true;
    }
    cancel(id) {
        if (this.current?.id === id)
            this.accept({ ...this.current, phase: 'cancelled' }, false);
    }
    stopReplay() {
        if (!this.replaying)
            return;
        this.#playback = null;
        this.#state = { ...this.#state, current: this.completed };
    }
    seek(index) {
        this.#playback = Symbol();
        this.#state = { ...this.#state, previous: this.completed, current: this.recorded.at(index) };
    }
    async play(render) {
        const frames = this.recorded;
        if (!frames.length)
            return;
        const playback = this.#playback = Symbol();
        const delay = Math.max(100, Math.min(700, 9000 / frames.length));
        for (let index = 0; index < frames.length; index++) {
            const frame = frames.at(index);
            this.#state = index === 0 ? begin(this.#state, frame) : receive(this.#state, frame);
            render();
            await new Promise(resolve => setTimeout(resolve, delay));
            if (playback !== this.#playback)
                return;
        }
        this.#playback = null;
        render();
    }
}
