import {overlapOverride, type OverlapOverride, type Question, type RunSnapshot, type SavedQuestion} from './model.js';

export interface QueryRecipe extends Question {
  readonly analysis: string | null;
  readonly vectors_blake3?: string;
  readonly overlaps?: OverlapOverride;
  readonly pattern?: string;
  readonly document?: number;
}

export function sameQueryInputs(a: QueryRecipe, b: QueryRecipe): boolean {
  return a.source === b.source && a.dataset === b.dataset && a.where === b.where &&
    a.pattern === b.pattern && a.document === b.document && a.overlaps === b.overlaps;
}

export function searchRequest({analysis, vectors_blake3, ...query}: QueryRecipe) {
  return {
    ...query,
    ...(analysis ? {expected_analysis_identity: analysis} : {}),
    ...(vectors_blake3 ? {expected_vectors_blake3: vectors_blake3} : {}),
  };
}

export function addressLimit(params: URLSearchParams): Pick<QueryRecipe, 'pattern' | 'document'> {
  const pattern = params.get('pattern'), ordinal = params.get('document');
  const document = ordinal && /^\d+$/.test(ordinal) ? Number(ordinal) : undefined;
  return {
    ...(pattern ? {pattern} : {}),
    ...(document !== undefined && Number.isSafeInteger(document) ? {document} : {}),
  };
}

export function recipeFromAddress(
  params: URLSearchParams, defaultDataset: string, id: string,
  restored?: {where: string; attempt: string | null},
): QueryRecipe | undefined {
  const source = params.get('source');
  if (source === null) return undefined;
  const addressed = params.get('attempt') ?? params.get('evidence') ?? restored?.attempt;
  const vectors = params.get('vectors_blake3');
  const overlaps = overlapOverride(params.get('overlaps') ?? undefined);
  return {
    source, dataset: params.get('corpus') ?? defaultDataset,
    where: restored?.where ?? params.get('where') ?? params.get('raw') ?? '',
    analysis: params.get('analysis') || null,
    ...(vectors ? {vectors_blake3:vectors} : {}),
    ...(overlaps ? {overlaps} : {}),
    ...(id === addressed ? addressLimit(params) : {}),
  };
}

export function recipeFromRun(run: RunSnapshot, saved?: QueryRecipe, defaultAnalysis?: string): QueryRecipe {
  const recorded = run.contract_run;
  const selection = recorded?.selection ?? saved;
  const overlaps = recorded?.selection !== undefined ? recorded.overlaps : recorded?.overlaps ?? saved?.overlaps;
  const complete = run.phase === 'complete';
  const analysis = complete ? recorded?.analysis_identity ?? saved?.analysis : saved?.analysis ?? recorded?.analysis_identity;
  const vectors = complete ? recorded?.vectors_blake3 : saved?.vectors_blake3;
  return {
    source: run.source, dataset: run.dataset, where: run.where,
    analysis: analysis ?? defaultAnalysis ?? null,
    ...(vectors ? {vectors_blake3: vectors} : {}),
    ...(overlaps ? {overlaps} : {}),
    ...(selection?.pattern ? {pattern: selection.pattern} : {}),
    ...(selection?.document !== undefined ? {document: selection.document} : {}),
  };
}

export function replayQuestion({analysis, dataset, ...answer}: QueryRecipe) {
  return analysis ? questionAnswer({...answer, analysis, corpus: dataset}) : null;
}

type AnswerFields = Pick<SavedQuestion, 'source' | 'corpus' | 'analysis' | 'where'>
  & Partial<Pick<SavedQuestion, 'vectors_blake3' | 'pattern' | 'document' | 'overlaps'>>;

export function questionAnswer({source,corpus,analysis,where,vectors_blake3,pattern,document,overlaps}: AnswerFields) {
  return {
    format: 'lingrep.question/v2',
    catalog: {source, ...(pattern !== undefined ? {pattern} : {})},
    ...(corpus ? {corpus: {name: corpus, ...(analysis ? {analysis} : {}), ...(document !== undefined ? {document} : {})}} : {}),
    ...(where.trim() ? {where} : {}),
    ...(overlaps !== undefined ? {overlaps} : {}),
    ...(vectors_blake3 !== undefined ? {vectors_blake3} : {}),
  };
}

export function workbenchLinkRequest({source, dataset, overlaps, document, where}: QueryRecipe): string {
  const params = new URLSearchParams({pattern:source, corpus:dataset, derive_compounds:'false'});
  if (overlaps) params.set('overlaps', overlaps);
  if (document != null || where) params.set('search_scope', JSON.stringify(document != null ? {document} : {clause:where}));
  return params.toString();
}

export function fillQuestion(params: URLSearchParams, question: Question) {
  if (!params.has('source')) params.set('source', question.source);
  if (!params.has('corpus')) params.set('corpus', question.dataset);
  if (!params.has('raw') && !params.has('metadata')) params.set('raw', question.where);
}
