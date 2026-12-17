export function receive(state, snapshot) {
    if (snapshot.id !== state.current?.id)
        return state;
    if (state.current.phase !== 'running' && snapshot.phase === 'running')
        return state;
    return { ...state, current: snapshot, completed: snapshot.phase === 'complete' ? snapshot : state.completed };
}
export function begin(state, snapshot) {
    return { ...state, previous: state.completed, current: snapshot };
}
export function visible(state, behavior) {
    if (behavior === 'keep' && state.current?.phase !== 'complete' && state.previous)
        return state.previous;
    return state.current;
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
