import { overlapOverride, validVectorDigest } from './model.js';
import { parseView, questionAnswer } from './location.js';
export function searchRequest({ analysis, vectors_blake3, ...query }) {
    return {
        ...query,
        ...(analysis ? { expected_analysis_identity: analysis } : {}),
        ...(vectors_blake3 ? { expected_vectors_blake3: vectors_blake3 } : {}),
    };
}
export function recipeFromRun(run, saved, defaultAnalysis) {
    const recorded = run.contract_run;
    const selection = recorded?.selection ?? saved;
    const overlaps = recorded?.selection !== undefined ? recorded.overlaps : recorded?.overlaps ?? saved?.overlaps;
    const complete = run.phase === 'complete';
    const analysis = complete ? recorded?.analysis_identity ?? saved?.analysis : saved?.analysis ?? recorded?.analysis_identity;
    const vectors = complete ? recorded?.vectors_blake3 : saved?.vectors_blake3;
    return {
        source: run.source, dataset: run.dataset, where: run.where,
        analysis: analysis ?? defaultAnalysis ?? null,
        ...(vectors ? { vectors_blake3: vectors } : {}),
        ...(overlaps ? { overlaps } : {}),
        ...(selection?.pattern ? { pattern: selection.pattern } : {}),
        ...(selection?.document !== undefined ? { document: selection.document } : {}),
    };
}
export function replayQuestion({ analysis, dataset, ...answer }) {
    return analysis ? questionAnswer({ ...answer, analysis, corpus: dataset }) : null;
}
export function parseSections(text) {
    if (!text)
        return [];
    let values;
    try {
        values = JSON.parse(text);
    }
    catch {
        throw new Error('The linked runs could not be read. Open an individual run.');
    }
    if (!Array.isArray(values))
        throw new Error('The linked runs could not be read. Open an individual run.');
    const ids = new Set();
    return values.map((value) => {
        if (!value || typeof value !== 'object' || !('id' in value) || typeof value.id !== 'string' || !value.id || ids.has(value.id) || !('origin' in value))
            throw new Error('The linked runs contain an invalid run reference.');
        let origin = null;
        if (value.origin !== null) {
            const item = value.origin;
            if (!item || typeof item !== 'object' || !('parent' in item) || typeof item.parent !== 'string' || !ids.has(item.parent) || !('label' in item) || typeof item.label !== 'string' || !('view' in item))
                throw new Error('The linked runs contain an invalid parent reference.');
            origin = { parent: item.parent, label: item.label, view: parseView(JSON.stringify(item.view)) };
        }
        let recipe;
        if ('recipe' in value) {
            const item = value.recipe;
            if (!item || typeof item !== 'object' || !('source' in item) || typeof item.source !== 'string' || !('dataset' in item) || typeof item.dataset !== 'string' || !('where' in item) || typeof item.where !== 'string' || !('analysis' in item) || (item.analysis !== null && typeof item.analysis !== 'string'))
                throw new Error('A linked run contains an invalid saved question.');
            if ('vectors_blake3' in item && !validVectorDigest(item.vectors_blake3))
                throw new Error('A linked run contains an invalid word-vector digest.');
            const overlaps = overlapOverride('overlaps' in item ? item.overlaps : undefined);
            const pattern = 'pattern' in item ? item.pattern : undefined;
            const document = 'document' in item ? item.document : undefined;
            if (pattern !== undefined && (typeof pattern !== 'string' || !pattern)
                || document !== undefined && (typeof document !== 'number' || !Number.isSafeInteger(document) || document < 0 || item.where !== '')) {
                throw new Error('A linked run contains an invalid saved question scope.');
            }
            recipe = {
                source: item.source, dataset: item.dataset, where: item.where, analysis: item.analysis,
                ...('vectors_blake3' in item ? { vectors_blake3: item.vectors_blake3 } : {}),
                ...(overlaps ? { overlaps } : {}),
                ...(pattern === undefined ? {} : { pattern }),
                ...(document === undefined ? {} : { document }),
            };
        }
        ids.add(value.id);
        return { id: value.id, origin, ...(recipe ? { recipe } : {}) };
    });
}
export async function restoreSections(links, available, execute, progress) {
    let manifest = links;
    for (let index = 0; index < manifest.length; index++) {
        const link = manifest[index];
        if (available.has(link.id))
            continue;
        if (!link.recipe)
            continue;
        const id = await execute({ ...link, recipe: link.recipe });
        manifest = manifest.map(item => ({ ...item, id: item.id === link.id ? id : item.id, origin: item.origin?.parent === link.id ? { ...item.origin, parent: id } : item.origin }));
        progress(manifest);
    }
    return manifest;
}
