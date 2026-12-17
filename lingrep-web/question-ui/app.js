import { matchesHit, firstPagePending, selectPattern, clearSortedView, documentView, prunePages, resultView } from './pages.js';
import { renderPatternPicker, lineContent, writeLine, setAttributeIfChanged, setConcordanceText, lineText, resultList, selectLines } from './results.js';
import { AnalysisChanged, SentenceStore, SearchSession, request, readerLabels, serviceURL, ServiceError, expiredSearch, workbenchHref } from './service.js';
import { parseSections, restoreSections, orderSections, sectionRecovery } from './sections.js';
import { addressLimit, fillQuestion, recipeFromAddress, recipeFromRun, replayQuestion, sameQueryInputs, workbenchLinkRequest } from './query.js';
import { addCondition, patternSource } from './composer.js';
import { ResultNavigation, expectedAnalysis, defaultView, restoredView, resolvePosition, positionFields, parseView, viewLinks, locationURL, questionFile, savedQuestion, seedParams, catalogParams, resolveCatalog, parseOccurrence, parseEntryLines, frequencyReturn, entryContext } from './location.js';
import { restoreSearch, resultPanels, SearchHistory, resultSelection } from './state.mjs';
import { initQuestion, questionSettings } from './document.js';
import { boundOutside, evidenceWords, matchValues, tokenDetails as detailsOf } from './dependency.js';
import { mountDependencyPanel } from './dependency-panel.js';
import { overlapOverride, element as $, escapeHtml as escape, definitionOffset, errorMessage, runError, parseSnapshot, surfaceOf, textOf, textAround, workExcerpts, attributeMembers, sourceSelection, documentTitle, sourceLinks, metadataValueLink, storedLocale, LOCALE_KEY, overflowingDefinitions, diagnosticText } from './model.js';
const count = (value) => Number(value ?? 0).toLocaleString(locale === 'ja' ? 'ja-JP' : 'en-US');
function readSession(key) {
    try {
        return sessionStorage.getItem(key);
    }
    catch {
        return null;
    }
}
function saveSession(key, value) {
    try {
        if (value === null)
            sessionStorage.removeItem(key);
        else
            sessionStorage.setItem(key, value);
    }
    catch { }
}
let locale = storedLocale({ getItem: key => localStorage.getItem(key) }, navigator.language);
const en = Object.fromEntries([...document.querySelectorAll('[data-t]')].map(element => [element.dataset.t, element.textContent]));
const ja = {
    readingOptions: '表示の設定', questionActions: '問いの操作', questionNav: '問い', sampleNav: 'サンプルデバッガー', neighborsNav: '類似語', remix: '問いを複製', saveQuestion: '問いを保存', openQuestion: '開く', searchFor: '', among: 'の', update: '検索する', exclude: '選んだ値を除外', previousValues: '前の値', nextValues: '次の値', clearConditions: '条件を消去', textClause: '条件式を直接編集', kwicLines: 'KWIC の表示行数', contextLabel: '前後の文脈', contextTokens: 'トークンずつ', closeAnalysis: '用例を閉じる', tokenHelp: 'トークンを選ぶと、属性を確認できます。', remixTest: '条件を追加', showLatest: '新しい結果を表示', prototypeOptions: '検索の設定', searchNav: '検索', incumbentNav: '分析ツール', frequencyNav: '頻度', compareNav: '比較', helpNav: 'ヘルプ', stopReplay: '再生を停止', find: '', in: '', patternSource: 'パターンのソース', toSearch: 'で検索', draft: 'Ctrl+Enter または「検索する」で検索します。', formatSource: 'パターンを整形', run: '検索する', where: '文書の条件', edited: '編集済み · 検索して適用', ready: '検索できます。', stop: '検索を停止', retry: 'もう一度検索', live: '途中の結果を表示', compare: '前回と今回を並べる', replay: '検索の経過を再生', replayNote: '検索の経過を再生しています。', boundary: '検索結果について', paragraph: '段落を読む', document: '文書を読む',
    current: '今回の結果', previous: '前回の完了した結果', completed: '検索完了', partial: '検索中 · 件数は途中経過', cancelled: '停止済み · 件数は途中経過', failed: '検索に失敗', retained: '表示中の用例', noLines: 'このパターンの用例はまだありません。', download: 'JSONL で保存', source: '検索条件と CLI コマンド', copy: 'CLI コマンドをコピー', copyFull: '検索全体のコマンドをコピー', copied: 'コピーしました', savedQuery: 'question.json をダウンロード', cliCorpus: 'CLI では question.json に記録されたコーパスを使います。', cliVectors: 'LINGREP_VECTORS_PATH に検索時と同じ単語ベクトルを指定します。', runNumber: '検索', scope: '文書の条件', all: 'すべての文書', soFar: '件が見つかりました', running: '検索しています', notTotal: '検索中の件数は途中経過です。', stopped: '検索を停止しました。途中の件数はコーパス全体の件数ではありません。', failedKeep: '検索に失敗しました。前回の検索結果を表示しています。', errorRetry: 'パターンや条件を確認して、もう一度検索してください。', draftRunning: '新しいパターンを編集中です。実行中の検索には影響しません。', keeping: '新しい検索の間、前回の完了した結果を表示しています。', loadingRead: '原文を読み込んでいます…', readError: '原文を読み込めませんでした。もう一度開いてください。', tokenContext: 'トークンによる前後の文脈', real: '検索', replayed: '記録した検索の再生', unknownProgress: '進捗の割合は不明', dependencies: '係り受け', viewBunsetsu: '文節', viewWords: '語', viewVertical: '全文（縦）', evidenceCaption: 'この用例が結び付ける語', evidenceWord: '語番号', evidenceRoles: '役割', evidenceText: '表層形', evidenceLemma: '辞書形', evidencePos: '品詞', evidenceHead: '係り先', evidenceRel: '関係', root: '文の中心', frequencyReturn: '頻度に戻る', occurrenceMissing: '頻度表の出現をこの検索で開けませんでした。',
};
const extra = { readingOptions: 'Reading options', questionActions: 'Question actions', stopReplay: 'Stop replay', current: 'Current results', previous: 'Previous results', completed: 'Complete', partial: 'Searching · counts are partial', cancelled: 'Stopped · counts are partial', failed: 'Run failed', retained: 'Displayed matches', noLines: 'No lines for this pattern yet.', download: 'Download JSONL', source: 'Query and CLI command', copy: 'Copy CLI command', copyFull: 'Copy full query command', copied: 'Copied', savedQuery: 'Download question.json', cliCorpus: 'Use the local corpus named in question.json.', cliVectors: 'Set LINGREP_VECTORS_PATH to the matching word vectors.', runNumber: 'Run', scope: 'Document condition', all: 'All documents', soFar: 'matches found', running: 'Searching', notTotal: 'Counts are partial until the run finishes.', stopped: 'Run stopped. Counts are partial.', failedKeep: 'Run failed. Previous results are retained.', errorRetry: 'Check the pattern or condition and search again.', draftRunning: 'Editing the next pattern. The current run is unchanged.', keeping: 'Showing previous results while searching.', loadingRead: 'Loading the original text…', readError: 'Could not load the original text. Open it again to retry.', tokenContext: 'Token context', real: 'Live run', replayed: 'Recorded run replay', unknownProgress: 'Scan percentage unavailable', occurrenceMissing: 'Could not open the frequency table occurrence in this run.' };
const t = (key) => (locale === 'ja' ? ja[key] : null) ?? en[key] ?? extra[key] ?? key;
Object.assign(ja, { closeConditions: '閉じる', metadataSummary: '条件を変更すると検索します。件数はコーパス内の文書数です。', catalogChanged: 'このリンクを作ったときから、サーバーのパターンが変わっています。今のパターンで検索すると、リンクを作ったときと結果が異なることがあります。', catalogSearch: '今のパターンで検索', catalogDefault: '既定の問いを開く', skipQuestion: '問いへ移動', skip: '検索結果へ移動', noMatches: 'このパターンに一致する用例はありません。', partialCount: '途中までの件数', chooseDefinition: '検索する定義を 1 つ選んでください。', occurrenceNotFound: 'この検索には、その文で同じ語が同じ役割に入る用例がありません。', occurrenceChanged: '頻度表を作ったときとコーパスまたはパターンが異なるため、用例を特定できません。', analysisChanged: 'この問いを保存したときから、コーパスの内容が変わっています。現在のコーパスで検索し直せます。', searchCurrentCorpus: '現在のコーパスで検索', resultLimit: '結果が多すぎて保持できません。パターンや文書の条件を絞り込んで、もう一度検索してください。', current: '用例', previous: '前回の完了した用例', boundaryBody: '検索中の件数は途中経過です。ダウンロードには全件を含みます。原文は文書の条件で絞り込まずに表示します。', return: '検索結果に戻る', during: '新しい検索の実行中は', keep: '前回の検索結果を表示' });
Object.assign(extra, { root: 'heads the sentence', noMatches: 'This pattern has no matches.', partialCount: 'Count so far', chooseDefinition: 'Choose one definition to search.', occurrenceNotFound: 'This run has no match in that sentence with the same words in the same roles.', occurrenceChanged: 'The corpus or pattern differs from the one the frequency table counted, so the match cannot be located.' });
extra.current = 'Results';
extra.resultLimit = 'Too many results to retain. Narrow the pattern or document conditions and search again.';
extra.analysisChanged = 'The corpus has changed since this question was saved. You can search the current corpus instead.';
extra.searchCurrentCorpus = 'Search the current corpus';
extra.previous = 'Previous results';
let config;
const corpusLang = (dataset) => config?.datasets[dataset]?.language ?? 'und';
let controls;
const tokenRibbon = $('#token-ribbon');
const tokenLab = $('#token-lab');
const focusedSentence = document.createElement('p');
focusedSentence.id = 'focused-sentence';
focusedSentence.tabIndex = -1;
const exampleSteps = document.createElement('nav');
exampleSteps.className = 'example-steps';
exampleSteps.innerHTML = '<button type="button" data-example-step="-1"></button><button type="button" data-example-step="1"></button>';
const tokenDetails = document.createElement('details');
tokenDetails.id = 'token-details';
tokenDetails.open = !matchMedia('(max-width:480px)').matches;
const tokenSummary = document.createElement('summary');
tokenDetails.append(tokenSummary);
const dependencyPanel = $('#dependency-panel');
for (const element of [...tokenLab.children].slice(1))
    if (element !== dependencyPanel)
        tokenDetails.append(element);
const valueList = document.createElement('dl');
valueList.className = 'match-values';
valueList.hidden = true;
tokenLab.append(focusedSentence, exampleSteps, valueList, dependencyPanel, tokenDetails);
const sourceRow = (id) => { const row = document.createElement('p'); row.id = id; row.className = 'source-links'; row.setAttribute('role', 'group'); row.setAttribute('aria-labelledby', `${id}-label`); row.hidden = true; return row; };
const tokenSourceLinks = sourceRow('token-source-links');
tokenLab.querySelector(':scope>header').after(tokenSourceLinks);
const readerPanel = $('#inspector');
const readerSourceLinks = sourceRow('inspector-source-links');
$('#inspect-title').after(readerSourceLinks);
const externalIcon = '<svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true" focusable="false"><path d="M7 1.75h3.25V5M10.25 1.75 5.75 6.25M8.75 7.5v2.25a.5.5 0 0 1-.5.5h-6a.5.5 0 0 1-.5-.5v-6a.5.5 0 0 1 .5-.5H4.5" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/></svg>';
const externalLink = (href, labelHTML, title) => `<a href="${escape(href)}" target="_blank" rel="noopener noreferrer"${title ? ` title="${escape(title)}"` : ''}>${labelHTML}${externalIcon}<span class="visually-hidden">${escape(locale === 'ja' ? '（新しいタブで開く）' : ' (opens in a new tab)')}</span></a>`;
const atMatchTitle = () => locale === 'ja' ? 'この用例を強調して開きます' : 'Opens with this match highlighted';
function sourceLinkHTML(link) {
    const ja = locale === 'ja';
    switch (link.kind) {
        case 'soranoha-reader': return externalLink(link.href, escape(link.atMatch ? (ja ? 'Soranohaで用例を見る' : 'View match on Soranoha') : (ja ? 'Soranohaで見る' : 'View on Soranoha')), link.atMatch ? atMatchTitle() : undefined);
        case 'source': return externalLink(link.href, escape(link.text), link.href);
        case 'doi': return externalLink(link.href, 'DOI', link.text);
        case 'release-doi': return externalLink(link.href, escape(ja ? '公開版DOI' : 'DOI (release)'), ja ? `${link.text}：この作品を収録した公開版のDOI` : `${link.text}: the DOI of the release that contains this work`);
    }
}
const workFileHTML = (file) => externalLink(file.href, file.kind === 'tei' ? '<abbr title="Text Encoding Initiative XML">TEI</abbr>' : escape(locale === 'ja' ? 'プレーンテキスト' : 'Plaintext'), file.atMatch ? atMatchTitle() : undefined);
function fillSourceRow(container, label, links) {
    container.hidden = !links.length;
    container.innerHTML = `<span class="source-links-label" id="${container.id}-label">${escape(label)}</span>${links.join('')}`;
}
function inspectedSourceLinks(row) { return sourceLinks(row, inspecting?.row === row ? textAround(inspecting.data.tokens, row.span.start, row.span.end) : undefined); }
function renderSourceLinks(container, row) { fillSourceRow(container, locale === 'ja' ? '出典' : 'Source', inspectedSourceLinks(row).source.map(sourceLinkHTML)); }
const IDENTIFIER = /^(?:[a-z0-9]+:)?[0-9a-f]{32,}$/i;
function renderReaderMetadata(row) {
    const panel = $('#document-body').querySelector('.reading-metadata');
    if (!panel)
        return;
    for (const field of panel.querySelectorAll('.provenance-field')) {
        const key = field.querySelector('dt')?.textContent?.trim() ?? '';
        for (const item of field.querySelectorAll('.provenance-values>li')) {
            const value = item.dataset.value ??= item.textContent ?? '', href = metadataValueLink(key, value);
            if (href)
                item.innerHTML = externalLink(href, escape(value));
        }
    }
    const identifiers = [...panel.querySelectorAll(':scope>dl>.provenance-field')].filter(field => { const values = [...field.querySelectorAll('.provenance-values>li')]; return values.length > 0 && values.every(item => IDENTIFIER.test(item.textContent?.trim() ?? '')); });
    let disclosure = panel.querySelector(':scope>.reading-identifiers');
    if (identifiers.length && !disclosure) {
        disclosure = document.createElement('details');
        disclosure.className = 'reading-identifiers';
        disclosure.append(document.createElement('summary'), document.createElement('dl'));
        panel.append(disclosure);
    }
    if (disclosure) {
        disclosure.querySelector('dl').append(...identifiers);
        disclosure.querySelector('summary').textContent = locale === 'ja' ? '識別子' : 'Identifiers';
    }
    const { files, filesPinned } = inspectedSourceLinks(row);
    let group = panel.querySelector('#inspector-source-files');
    if (!files.length) {
        group?.remove();
        return;
    }
    if (!group) {
        group = sourceRow('inspector-source-files');
        panel.querySelector(':scope>summary')?.after(group) ?? panel.prepend(group);
    }
    fillSourceRow(group, filesPinned ? (locale === 'ja' ? 'この公開版のファイル' : 'Files in this release') : (locale === 'ja' ? 'ファイル' : 'Files'), files.map(workFileHTML));
}
function localizeExample() {
    exampleSteps.setAttribute('aria-label', locale === 'ja' ? '用例' : 'Matches');
    tokenSummary.textContent = locale === 'ja' ? 'トークンを調べる' : 'Inspect tokens';
    $('[data-example-step="-1"]', exampleSteps).textContent = locale === 'ja' ? '前の用例' : 'Previous match';
    $('[data-example-step="1"]', exampleSteps).textContent = locale === 'ja' ? '次の用例' : 'Next match';
    if (inspecting)
        renderSourceLinks(tokenSourceLinks, inspecting.row);
    const row = readerContent?.row ?? readerTarget?.row;
    if (row)
        renderSourceLinks(readerSourceLinks, row);
    if (readerContent)
        renderReaderMetadata(readerContent.row);
}
const readerStatus = document.createElement('p');
readerStatus.className = 'reader-status';
readerStatus.setAttribute('role', 'status');
$('#document-body').before(readerStatus);
let readerContent = null;
const readerDisabled = new WeakMap();
let readerTarget = null;
let analysisExpectation = null;
/** The JSON text of the `presentation` entries of an opened v2 question that the page does not read, saved back with the question. */
let keptPresentation = null;
let vectorsExpectation;
let draftOverlaps;
let configRefresh;
const sentences = new SentenceStore();
const state = new SearchHistory();
const session = new SearchSession(() => {
    $('#status').textContent = locale === 'ja' ? '接続を再開しています。結果はそのまま保持します。' : 'Reconnecting. Displayed results are retained.';
}, () => locale === 'ja' ? '検索の更新を読み込めませんでした。もう一度検索してください。' : 'Run updates could not be read. Run the question again.');
let inspectionFailure = null;
let conditions = [];
let conditionSentence = '';
let inspecting = null;
const panels = new Map();
let documentSections = new Map();
let savedManifest = new Map();
let restoreController = null;
const unavailableSearches = new Map();
let loadingSaved = false;
function scopeLabels(where) {
    return where ? { where, labels: { en: controls.scopeSummary('en'), ja: controls.scopeSummary('ja') } } : undefined;
}
function savedRecipe(id) {
    return resultView(id).recipe ?? savedManifest.get(id)?.recipe;
}
function draftVectors(source) {
    const completed = state.current?.source === source && state.current.phase === 'complete' ? state.current : null;
    if (completed && !completed.contract_run?.vectors_blake3)
        return undefined;
    return vectorsExpectation ?? completed?.contract_run?.vectors_blake3 ?? config?.vectors_blake3;
}
function recipeFor(run) {
    return recipeFromRun(run, savedRecipe(run.id), config.datasets[run.dataset]?.analysis_identity ?? undefined);
}
function indexSections(links) {
    return new Map(links.map(link => [link.id, link]));
}
function sectionLinks() {
    const links = new Map(savedManifest);
    for (const [id, run] of documentSections)
        links.set(id, { id, origin: savedManifest.get(id)?.origin ?? null, recipe: recipeFor(run) });
    if (!links.size && state.current) {
        const run = state.current;
        links.set(run.id, { id: run.id, origin: null, recipe: recipeFor(run) });
    }
    return links;
}
function storeSections(links) {
    savedManifest = links;
    saveSession('ling-questions-sections', JSON.stringify([...links.values()]));
}
function availableRun(id) { return documentSections.get(id) ?? [state.current, state.completed, state.previous].find(run => run?.id === id) ?? undefined; }
function recovery() {
    return sectionRecovery(savedManifest.values(), availableRun, unavailableSearches);
}
function saveSections() {
    if (restoreController)
        return;
    if (!documentSections.size && state.current && !recovery().missing.length) {
        const run = state.current;
        storeSections(new Map([[run.id, { id: run.id, origin: null, recipe: recipeFor(run) }]]));
    }
    else
        storeSections(sectionLinks());
    renderSavedSearches();
}
function renderSavedSearches() {
    const { missing, action } = recovery();
    $('#saved-searches').hidden = !missing.length && !restoreController;
    const notice = $('#saved-searches-note');
    notice.textContent = restoreError ?? (restoreController ? (locale === 'ja' ? '保存した検索を順番に実行しています。表示中の用例はそのまま残ります。' : 'Running saved questions in order. Completed results remain visible.') : (locale === 'ja' ? '検索結果の保存期間が終了しました。保存した検索条件と、検索どうしのつながりは残っています。' : 'Results expire with the server session. Saved questions and their relationships are retained.'));
    $('#saved-searches-list').replaceChildren(...missing.map(link => { const item = document.createElement('li'); const recipe = link.recipe; item.textContent = (recipe ? `${config.datasets[recipe.dataset]?.label ?? recipe.dataset} · ${recipe.source}${recipe.where ? ' · ' + recipe.where : ''}` : link.id) + ' · ' + (!recipe ? (locale === 'ja' ? '古い保存形式には検索のソースが含まれていません。' : 'This older saved question does not include its catalog source.') : (unavailableSearches.get(link.id)?.message ?? (locale === 'ja' ? '保存した検索' : 'Saved question'))); return item; }));
    const button = $('#restore-searches');
    button.disabled = !!restoreController || loadingSaved || action === 'none';
    button.textContent = action === 'load' ? (locale === 'ja' ? '保存した検索を再読み込み' : 'Retry loading saved questions') : (locale === 'ja' ? '保存した検索を実行' : 'Run saved questions');
}
let restoreError = null;
async function loadSavedSections(links) {
    loadingSaved = true;
    renderSavedSearches();
    try {
        for (const link of links) {
            try {
                const run = await readRun(link.id);
                documentSections.set(link.id, run);
                unavailableSearches.delete(link.id);
            }
            catch (error) {
                unavailableSearches.set(link.id, { expired: expiredSearch(error), message: errorMessage(error) });
            }
        }
        documentSections = orderSections(savedManifest.values(), documentSections);
    }
    finally {
        loadingSaved = false;
        renderSavedSearches();
    }
}
async function executeSavedSection(link, signal) {
    if (signal.aborted)
        throw new Error('Saved-question restore stopped. Run saved questions to continue.');
    const recipe = link.recipe;
    if (!Object.hasOwn(config.datasets, recipe.dataset))
        throw new Error(`The corpus for this saved question is unavailable: ${recipe.dataset}.`);
    setSource(recipe.source);
    $('#corpus').value = recipe.dataset;
    searchLimit = { source: recipe.source, pattern: recipe.pattern ?? null, document: recipe.document ?? null };
    analysisExpectation = recipe.analysis;
    vectorsExpectation = recipe.vectors_blake3;
    draftOverlaps = recipe.overlaps;
    controls.restore(new URLSearchParams({ ...controls.entries(), metadata: '{}', raw: recipe.where }));
    updateCorpus();
    const id = await session.submit(recipe, signal);
    if (!id)
        throw signal.reason;
    resultView(id).recipe = recipe;
    const initial = state.start(id, recipe);
    routes.follow();
    const completion = followRun(initial, updateResults, signal);
    updateResults();
    const run = await completion;
    if (!run) {
        state.cancel(id);
        throw signal.reason;
    }
    if (run.phase !== 'complete')
        throw new Error(runError(run, t) ?? 'Saved question did not complete. Run saved questions to retry.');
    documentSections.set(id, run);
    unavailableSearches.delete(link.id);
    saveSession('ling-questions-completed', id);
    saveSession('ling-questions-run', id);
    return id;
}
$('#restore-searches').addEventListener('click', async () => {
    if (restoreController)
        return;
    const { action, load, available } = recovery();
    if (action === 'none')
        return;
    if (action === 'load') {
        await loadSavedSections(load);
        updateResults();
        return;
    }
    if (session.activeId || session.submitting) {
        $('#saved-searches-note').textContent = locale === 'ja' ? '実行中の検索を停止してから再試行してください。' : 'Stop the current run before restoring saved questions.';
        return;
    }
    restoreError = null;
    restoreController = new AbortController();
    routes.begin();
    routes.show(defaultView());
    updateResults();
    renderSavedSearches();
    try {
        const links = [...savedManifest.values()];
        const { signal } = restoreController;
        await restoreSections(links, available, link => executeSavedSection(link, signal), manifest => {
            documentSections = orderSections(manifest, documentSections);
            storeSections(indexSections(manifest));
            renderSavedSearches();
        });
    }
    catch (error) {
        restoreError = restoreController?.signal.aborted ? (locale === 'ja' ? '保存した検索の実行を停止しました。再実行すると続きから再開します。' : 'Saved-question restore stopped. Run saved questions to continue.') : errorMessage(error);
    }
    finally {
        restoreController = null;
        updateResults();
        renderSavedSearches();
        updateAddress();
    }
});
const DEFAULT_WORK_CONTEXT = 4;
let preferredLayout = 'kwic', preferredWorkContext = DEFAULT_WORK_CONTEXT;
const resultLayout = (run) => resultView(run.id).layout ?? preferredLayout;
const workRows = new WeakMap();
const byWork = (run) => !state.replaying && run.phase === 'complete' && resultLayout(run) === 'works';
const routes = new ResultNavigation();
let entryLines = null;
const entryLine = (at) => ({ ...entryLines.lines[at], pattern: entryLines.pattern, analysis: entryLines.analysis, fingerprint: entryLines.fingerprint });
function entryActive() { return !!entryLines && !!inspecting && inspecting.row.pattern === entryLines.pattern && inspecting.row.corpus_sentence_ordinal === entryLines.lines[entryLines.at].sentence; }
const entryRuns = new Set();
const entryShown = (run) => !!entryLines && !!run && entryRuns.has(run.id);
let searchLimit = null;
const documentTitles = new Map();
let preferredPattern = '';
function activeLimit(source = $('#source').value) { return searchLimit && (searchLimit.source === source || !!searchLimit.pattern && definitionOffset(source, searchLimit.pattern) >= 0) && (searchLimit.pattern || searchLimit.document != null) ? searchLimit : null; }
const documentName = (dataset, document) => documentTitles.get(`${dataset}:${document}`) ?? (locale === 'ja' ? `文書${document}` : `document ${document}`);
let revealedFailure = null;
const editError = document.createElement('button');
editError.type = 'button';
editError.id = 'edit-pattern-error';
editError.hidden = true;
$('#error').after(editError);
const patternFailure = (run) => run?.phase === 'failed' ? run.diagnostics?.find(d => d.data.stage === 'catalog' && d.data.severity === 'error') : undefined;
let patternEditor = null, editorLocale = null;
function loadPatternEditor() {
    patternEditor ??= (async () => {
        const stylesheet = document.createElement('link');
        stylesheet.rel = 'stylesheet';
        stylesheet.href = new URL('../editor/pattern-editor.css', import.meta.url).href;
        document.head.append(stylesheet);
        try {
            const [editor, i18n] = await Promise.all([import(new URL('../editor/pattern-editor.js', import.meta.url).href), import(new URL('../i18n.js', import.meta.url).href)]);
            editorLocale = i18n.useLocale;
            await i18n.useLocale(locale);
            const mounted = await editor.mountPatternEditor($('#source'), { corpus: () => $('#corpus').value || null, formatOnBlur: false, describedBy: 'draft-note' });
            if (mounted)
                $('#format-source').hidden = false;
            return mounted ? editor : null;
        }
        catch {
            return null;
        }
    })();
    return patternEditor;
}
function setSource(value) { const input = $('#source'); input.value = value; input.dispatchEvent(new Event('pattern:sync')); }
function focusSource(from, to = from) {
    const input = $('#source');
    input.focus();
    if (from != null)
        input.setSelectionRange(from, to ?? from);
    void loadPatternEditor().then(editor => { if (editor && !$('#source-editor').hidden)
        editor.selectSource(input, from ?? 0, to ?? from ?? 0); });
}
function editFailedPattern() {
    const run = state.current, diagnostic = patternFailure(run);
    if (!run || !diagnostic)
        return;
    showSourceEditor(true);
    void loadPatternEditor();
    const input = $('#source');
    const span = diagnostic.data.location?.source_span;
    const range = span && input.value === run.source ? sourceSelection(run.source, span) : null;
    focusSource(range?.[0] ?? null, range?.[1]);
}
editError.addEventListener('click', () => editFailedPattern());
const limitChoices = document.createElement('details');
limitChoices.id = 'limit-choices';
limitChoices.className = 'limit-choices';
limitChoices.hidden = true;
editError.after(limitChoices);
const currentCorpus = document.createElement('button');
currentCorpus.type = 'button';
currentCorpus.id = 'search-current-corpus';
currentCorpus.hidden = true;
limitChoices.after(currentCorpus);
currentCorpus.addEventListener('click', async () => {
    if (state.current?.error_code === 'vectors_changed') {
        await refreshConfiguration();
        vectorsExpectation = config.vectors_blake3;
    }
    else
        analysisExpectation = null;
    void search();
});
const overflowed = (run) => run?.phase === 'failed' && run.error_code === 'result_limit';
function renderLimitChoices(run) {
    const names = overflowed(run) && run.definitions.length > 1 ? run.definitions : [], full = new Set(overflowingDefinitions(run?.counts ?? {}));
    const rest = names.filter(name => !full.has(name)), choices = rest.length ? rest : names;
    limitChoices.hidden = !choices.length;
    const signature = JSON.stringify([locale, choices]);
    if (renderSignatures.get(limitChoices) === signature)
        return;
    renderSignatures.set(limitChoices, signature);
    const summary = document.createElement('summary');
    summary.textContent = t('chooseDefinition');
    const list = document.createElement('div');
    list.className = 'pattern-list';
    for (const name of choices) {
        const button = document.createElement('button');
        button.type = 'button';
        button.dataset.limitPattern = name;
        button.textContent = name;
        list.append(button);
    }
    limitChoices.replaceChildren(summary, list);
}
limitChoices.addEventListener('click', event => {
    const button = event.target.closest('[data-limit-pattern]'), run = state.current;
    if (!button || !run)
        return;
    const pattern = button.dataset.limitPattern;
    limitChoices.open = false;
    setSource(run.source);
    $('#corpus').value = run.dataset;
    searchLimit = { source: run.source, pattern, document: searchLimit?.source === run.source ? searchLimit.document : null };
    preferredPattern = pattern;
    updateCorpus();
    void search();
});
function overflowText(run) {
    const names = overflowed(run) ? overflowingDefinitions(run.counts) : [];
    if (!names.length || names.length >= Object.keys(run.counts).length)
        return null;
    return locale === 'ja' ? `結果が多すぎて保持できません。途中までの件数が多い定義: ${names.map(name => `${name}（${count(run.counts[name])} 件）`).join('、')}。` : `Too many results to retain. Highest counts so far: ${names.map(name => `${name} (${count(run.counts[name])})`).join(', ')}.`;
}
const compactLayout = matchMedia('(max-width:480px)');
const dependencies = mountDependencyPanel(dependencyPanel, compactLayout);
const questionActions = $('#question-actions'), actionsSummary = $('summary', questionActions);
let actionsInline;
function adaptQuestionActions() {
    const inline = getComputedStyle(actionsSummary).display === 'none';
    if (inline === actionsInline)
        return;
    actionsInline = inline;
    const focused = document.activeElement;
    questionActions.open = inline;
    if (inline && focused === actionsSummary)
        $('#remix').focus({ preventScroll: true });
    if (!inline && focused && focused !== actionsSummary && questionActions.contains(focused))
        actionsSummary.focus({ preventScroll: true });
}
adaptQuestionActions();
questionActions.addEventListener('keydown', event => { if (event.key !== 'Escape' || actionsInline || !questionActions.open)
    return; event.preventDefault(); event.stopPropagation(); questionActions.open = false; actionsSummary.focus(); });
new ResizeObserver(adaptQuestionActions).observe($('.site'));
function translate() {
    document.documentElement.lang = locale;
    document.title = locale === 'ja' ? '問い · lingrep' : 'Question · lingrep';
    void editorLocale?.(locale);
    localizeExample();
    renderEvidence();
    if (inspecting) {
        localizeRibbon();
        renderTokenDetails();
    }
    if (readerContent)
        void localizeReader($('#document-body')).catch(() => { });
    for (const element of document.querySelectorAll('[data-t]'))
        element.textContent = t(element.dataset.t ?? '');
    showSourceEditor(!$('#source-editor').hidden);
    $('#language').textContent = locale === 'en' ? '日本語' : 'English';
    $('.sentence-period').textContent = locale === 'ja' ? 'を' : '.';
    $('#corpus-join').textContent = locale === 'ja' ? '' : ' in ';
    $('#corpus-comma').textContent = '';
    $('#scope-end').textContent = locale === 'ja' ? 'から ' : '';
    $('.question-sentence').insertBefore($('#edit-source'), locale === 'ja' ? $('.sentence-period') : $('#corpus-join'));
    // The verb is the button: it opens the English sentence and closes the Japanese one.
    if (locale === 'ja')
        $('.question-sentence').append($('#run'));
    else
        $('.question-sentence').prepend($('#run'));
    for (const button of document.querySelectorAll('[data-reader-document]'))
        button.textContent = Number(button.dataset.readerDocument) < 0 ? (locale === 'ja' ? '前の文書' : 'Previous document') : (locale === 'ja' ? '次の文書' : 'Next document');
    controls?.localize();
    $('#metadata-query').placeholder = locale === 'ja' ? '値を検索…' : 'Find a value…';
    $('#metadata-query').setAttribute('aria-label', locale === 'ja' ? 'メタデータの値を検索' : 'Find a metadata value');
    $('#where').placeholder = locale === 'ja' ? 'すべての文書 · 必要なら --where 条件を入力' : 'All documents · optional --where clause';
    $('#corpus').setAttribute('aria-label', locale === 'ja' ? 'コーパス' : 'Corpus');
    $('#metadata-field').setAttribute('aria-label', locale === 'ja' ? 'メタデータの項目' : 'Metadata field');
    $('#results').setAttribute('aria-label', locale === 'ja' ? '検索結果' : 'Search results');
    $('.search-status').setAttribute('aria-label', locale === 'ja' ? '今回の検索' : 'Current run');
    $('#question-actions nav').setAttribute('aria-label', locale === 'ja' ? '問いのファイル操作' : 'Question document');
    $('.query').setAttribute('aria-label', locale === 'ja' ? '研究の問い' : 'Research question');
    $('#metadata-picker').setAttribute('aria-label', locale === 'ja' ? '文書のメタデータ' : 'Document metadata');
    tokenLab.setAttribute('aria-label', locale === 'ja' ? 'トークンの属性' : 'Token attributes');
    $('#saved-searches').setAttribute('aria-label', locale === 'ja' ? '保存した検索' : 'Saved questions');
    $('.reader-document-nav').setAttribute('aria-label', locale === 'ja' ? '文書の移動' : 'Document navigation');
    updateCorpus();
    updateDraft();
    updateResults();
}
function updateCorpus() {
    const dataset = config?.datasets[$('#corpus').value];
    if (!dataset)
        return;
    const facts = [];
    if (dataset.documents != null)
        facts.push(`${count(dataset.documents)} ${locale === 'ja' ? '文書' : 'documents'}`);
    if (dataset.sentences != null)
        facts.push(`${count(dataset.sentences)} ${locale === 'ja' ? '文' : 'sentences'}`);
    if (dataset.readiness !== 'ready')
        facts.push(locale === 'ja' ? (dataset.readiness === 'failed' ? 'コーパスの準備に失敗しました。検索で再試行できます。' : 'コーパスを準備しています。検索すると準備の完了を待ちます。') : (dataset.readiness === 'failed' ? 'Corpus preparation failed. Search to retry.' : 'Corpus preparing · runs wait until it is ready.'));
    $('#corpus-meta').textContent = dataset.readiness === 'ready' ? '' : facts.join(' · ');
    $('#corpus').title = facts.join(' · ');
    scheduleWorkbenchLink();
    clearTimeout(configRefresh);
    if (dataset.readiness !== 'ready')
        configRefresh = setTimeout(() => void refreshConfiguration(), 1500);
}
const analysisLinks = document.querySelectorAll('a[data-t=incumbentNav]');
let workbench, workbenchTimer;
function publishWorkbenchLink() {
    const run = state.current, draft = workbench?.draft;
    const pattern = draft?.pattern ?? (run && draft && run.source === draft.source && run.dataset === draft.dataset ? resultView(run.id).pattern : null);
    const href = workbench?.base;
    for (const link of analysisLinks) {
        if (href) {
            setAttributeIfChanged(link, 'href', pattern ? href + '#' + new URLSearchParams({ pattern }) : href);
            link.removeAttribute('role');
            link.removeAttribute('tabindex');
        }
        else {
            setAttributeIfChanged(link, 'tabindex', '0');
            setAttributeIfChanged(link, 'role', 'link');
            link.removeAttribute('href');
        }
    }
}
function mintWorkbenchLink(target) {
    clearTimeout(workbenchTimer);
    return target.pending ??= request('api/permalink', {
        method: 'POST', headers: { 'Content-Type': 'application/x-www-form-urlencoded' }, body: workbenchLinkRequest(target.draft),
    }).then(payload => {
        if (target !== workbench)
            return;
        target.base = workbenchHref(payload) ?? undefined;
        if (target.base)
            publishWorkbenchLink();
    }).catch(() => { }).finally(() => { target.pending = undefined; });
}
function scheduleWorkbenchLink(draft = draftRecipe()) {
    if (workbench && sameQueryInputs(workbench.draft, draft))
        return;
    clearTimeout(workbenchTimer);
    const target = { draft };
    workbench = target;
    publishWorkbenchLink();
    workbenchTimer = setTimeout(() => void mintWorkbenchLink(target), 250);
}
function showLinkError() {
    $('#error').hidden = false;
    $('#error').textContent = locale === 'ja' ? '検索を引き継げませんでした。もう一度お試しください。' : 'Could not open this search in Analysis tools. Try again.';
}
for (const link of analysisLinks) {
    function follow(event) {
        if (!workbench || workbench.base)
            return;
        event.preventDefault();
        const target = workbench;
        const newTab = link.target === '_blank' || event.ctrlKey || event.metaKey || event.shiftKey || ('button' in event && event.button === 1);
        const tab = newTab ? window.open('about:blank', '_blank') : null;
        if (tab)
            tab.opener = null;
        void mintWorkbenchLink(target).then(() => {
            if (target !== workbench) {
                tab?.close();
                return;
            }
            if (!target.base || newTab && !tab) {
                tab?.close();
                showLinkError();
                return;
            }
            (tab ?? window).location.assign(link.href);
        });
    }
    link.addEventListener('click', follow);
    link.addEventListener('auxclick', event => { if (event.button === 1)
        follow(event); });
    link.addEventListener('keydown', event => { if (event.key === 'Enter')
        follow(event); });
}
const servedCatalog = () => ({ source: config.source, fingerprint: config.catalog_fingerprint });
let changedCatalog = null;
function settleCatalog() { changedCatalog = null; $('#catalog-notice').hidden = true; }
$('#catalog-search').addEventListener('click', () => { settleCatalog(); $('#question-sentence').focus(); void search(); });
$('#catalog-default').addEventListener('click', () => { window.history.replaceState(null, '', location.pathname + '#fresh=1'); location.reload(); });
async function refreshConfiguration() {
    try {
        config = await request('api/questions/config');
    }
    catch { }
    updateCorpus();
}
function showSourceEditor(open) {
    $('#source-editor').hidden = !open;
    $('#toggle-source').setAttribute('aria-expanded', String(open));
    $('#toggle-source').textContent = open ? (locale === 'ja' ? 'ソースを閉じる' : 'Hide source') : (locale === 'ja' ? 'ソースを編集' : 'Edit source');
}
function draftFeedback() {
    const current = state.current, source = $('#source');
    const invalid = source.getAttribute('aria-invalid') === 'true';
    $('#draft-note').hidden = invalid;
    const failure = patternFailure(current);
    if (failure && current) {
        const stale = current.source !== source.value;
        $('#error').hidden = stale || invalid && !$('#source-editor').hidden;
        editError.hidden = stale;
        if (!stale && !invalid)
            return;
    }
    else if (current)
        return;
    $('#status-dot').className = invalid ? 'status-dot failed' : 'status-dot';
    $('#status').textContent = invalid ? (locale === 'ja' ? 'パターンを修正してから検索してください。' : 'Fix the pattern error before searching.') : t('ready');
}
function draftRecipe() {
    const source = $('#source').value;
    const where = controls?.where() ?? $('#where').value;
    const limit = activeLimit(source);
    const digest = draftVectors(source);
    return {
        source, dataset: $('#corpus').value, where, analysis: analysisExpectation,
        ...(draftOverlaps ? { overlaps: draftOverlaps } : {}),
        ...(digest ? { vectors_blake3: digest } : {}),
        ...(limit?.pattern ? { pattern: limit.pattern } : {}),
        ...(!where && limit?.document != null ? { document: limit.document } : {}),
    };
}
function reconcileDraft() {
    const draft = draftRecipe();
    if (draft.where && searchLimit?.document != null)
        searchLimit = { ...searchLimit, document: null };
    return draft;
}
function updateDraft(commit = true) {
    const draft = reconcileDraft();
    scheduleWorkbenchLink(draft);
    const names = state.current?.source === draft.source ? state.current.definitions : [];
    $('#source-label').textContent = draft.pattern ?? (names?.length === 1 ? names[0] : menuDefinitions().length ? (locale === 'ja' ? 'すべての定義' : 'every definition') : (locale === 'ja' ? 'パターンのソース' : 'pattern source'));
    if (!definitionMenu.hidden)
        renderDefinitionMenu();
    renderLimits(draft);
    const previewNames = menuDefinitions().filter(d => !d.count_only).map(d => d.name);
    const preview = $('#definition-preview');
    preview.hidden = !!state.current || !!draft.pattern || !previewNames.length;
    preview.textContent = previewNames.slice(0, 4).join(' · ') + (previewNames.length > 4 ? ` +${previewNames.length - 4}` : '');
    $('#draft-badge').hidden = !state.current || sameQueryInputs(draft, recipeFor(state.current));
    $('#draft-badge').textContent = state.completed ? t('edited') : (locale === 'ja' ? '変更あり・未検索' : 'Edited · not searched yet');
    if (commit) {
        draftFeedback();
        updateAddress(draft);
    }
}
function updateAddress(draft) {
    if (!config || !controls)
        return;
    const { target: evidence, follow, behavior } = selection();
    const params = { ...questionFields(draft ?? draftRecipe()), behavior };
    if (evidence && params.source === evidence.source)
        delete params.source;
    if (evidence && params.corpus === evidence.dataset) {
        delete params.corpus;
        delete params.analysis;
    }
    params.follow = follow ? '1' : '0';
    if (session.activeId) {
        params.attempt = session.activeId;
        if (state.completed)
            params.completed = state.completed.id;
    }
    const linked = catalogParams(params, servedCatalog());
    if (changedCatalog !== null && 'catalog' in linked)
        linked.catalog = changedCatalog;
    const url = locationURL(location.href, linked, evidence?.id ?? null, routes.view);
    if (url !== location.href)
        window.history.replaceState(null, '', url);
}
const limitChips = document.createElement('div');
limitChips.className = 'scope-chips limit-chips';
$('#scope-chips').after(limitChips);
function renderLimits(limit) {
    const label = $('#scope-label'), dataset = limit.dataset;
    if (limit.document != null) {
        label.textContent = documentName(dataset, limit.document);
        label.dataset.limited = '';
    }
    else if (label.dataset.limited !== undefined) {
        delete label.dataset.limited;
        label.textContent = locale === 'ja' ? 'すべての文書' : 'all documents';
    }
    const chips = [...(limit.pattern ? [['pattern', locale === 'ja' ? `定義: ${limit.pattern}` : `Definition: ${limit.pattern}`]] : []), ...(limit.document != null ? [['document', locale === 'ja' ? `文書: ${documentName(dataset, limit.document)}` : `Document: ${documentName(dataset, limit.document)}`]] : []), ...(entryShown(selection().target) ? [['entry', locale === 'ja' ? `用例: ${entryLines.words.join(' ')}` : `Matches: ${entryLines.words.join(' ')}`]] : [])];
    const signature = JSON.stringify(chips);
    if (renderSignatures.get(limitChips) === signature)
        return;
    renderSignatures.set(limitChips, signature);
    limitChips.replaceChildren(...chips.map(([kind, text]) => { const button = document.createElement('button'); button.type = 'button'; button.className = 'scope-chip'; button.dataset.clearLimit = kind; button.setAttribute('aria-label', kind === 'pattern' && menuDefinitions().some(definition => definition.count_only) ? (locale === 'ja' ? `${text} を別の定義に変える` : `Choose another definition than ${text}`) : locale === 'ja' ? `${text} の限定を外す` : `Remove the limit ${text}`); button.innerHTML = `${escape(text)}<span aria-hidden="true"> ×</span>`; return button; }));
}
limitChips.addEventListener('click', event => { const button = event.target.closest('[data-clear-limit]'); if (button?.dataset.clearLimit === 'entry') {
    leaveEntry();
    return;
} if (!button || !searchLimit)
    return; if (button.dataset.clearLimit === 'pattern' && menuDefinitions().some(definition => definition.count_only)) {
    openDefinitionMenu();
    return;
} searchLimit = button.dataset.clearLimit === 'pattern' ? { ...searchLimit, pattern: null } : { ...searchLimit, document: null }; updateDraft(); });
function restoreLimit(params) {
    const { pattern, document } = addressLimit(params);
    searchLimit = pattern || document != null
        ? { source: $('#source').value, pattern: pattern ?? null, document: document ?? null }
        : null;
}
async function search(event, derivedFrom, destination) {
    event?.preventDefault();
    if (restoreController)
        return;
    controls?.cancelPendingSearch();
    if (changedCatalog !== null)
        settleCatalog();
    const parent = selection().target;
    const origin = derivedFrom ?? (documentSections.size && parent ? { parent: parent.id, view: routes.view, label: locale === 'ja' ? '前の検索' : 'previous run' } : undefined);
    if (origin && parent && !documentSections.has(parent.id)) {
        documentSections.set(parent.id, parent);
        saveSections();
    }
    routes.follow();
    const navigation = routes.begin();
    const occurrence = destination && !('kind' in destination) ? destination : null;
    if (occurrence)
        searchLimit = { source: $('#source').value, pattern: occurrence.pattern, document: occurrence.document };
    const recipe = reconcileDraft();
    const scope = scopeLabels(recipe.where);
    state.stopReplay();
    $('#replay-note').hidden = true;
    $('#run').disabled = true;
    try {
        const id = await session.submit(recipe);
        if (!id)
            return;
        const reading = resultView(id);
        reading.recipe = recipe;
        reading.scope = scope;
        if (occurrence)
            entryRuns.add(id);
        if (destination)
            routes.defer(navigation, id, destination);
        const initial = state.start(id, recipe);
        if (origin && parent) {
            savedManifest.set(id, { id, origin, recipe });
            documentSections.set(id, initial);
        }
        saveSections();
        saveSession('ling-questions-run', id);
        connect(initial);
        updateResults();
        updateAddress();
    }
    catch (error) {
        state.failedRequest(recipe, errorMessage(error));
        updateResults();
    }
    finally {
        $('#run').disabled = session.submitting;
    }
}
function followRun(initial, publish, signal) {
    return session.follow(initial, (snapshot, reset) => {
        if (!state.accept(snapshot, reset))
            return;
        if (documentSections.has(snapshot.id))
            documentSections.set(snapshot.id, snapshot);
        const target = routes.receive(snapshot);
        if (snapshot.phase === 'complete')
            saveSession('ling-questions-replay', state.recorded.serialize());
        publish(snapshot, target);
    }, signal);
}
function connect(initial) {
    void followRun(initial, (snapshot, target) => {
        if (snapshot.phase === 'complete') {
            if (target) {
                if ('kind' in target)
                    void navigateView(hrefFor(snapshot, target), true, 'replace');
                else
                    void openOccurrence(snapshot, target);
            }
            if (!state.previous && !$('#source-editor').contains(document.activeElement)) {
                showSourceEditor(false);
                $('#edit-source').setAttribute('aria-expanded', 'false');
            }
            saveSession('ling-questions-completed', snapshot.id);
            saveSections();
            void refreshConfiguration();
        }
        updateResults();
        updateAddress();
    }).then(terminal => {
        const section = documentSections.get(initial.id);
        if (!terminal && section?.phase === 'running')
            documentSections.set(initial.id, { ...section, phase: 'cancelled' });
    });
}
function createResultPanel(id) {
    const panel = document.createElement('article');
    panel.id = `search-${id}`;
    panel.className = 'result-panel';
    panel.dataset.run = id;
    panel.innerHTML = '<ul class="result-notices" hidden></ul><div class="panel-body"><div class="lines-area"><div class="result-modes" hidden><div class="result-layout" role="group"><button type="button" data-layout="works"></button><button type="button" data-layout="kwic"></button></div><label class="kwic-sort"><span></span><select><option value="original"></option><option value="left"></option><option value="match"></option><option value="right"></option></select></label><div class="work-controls" hidden><label><span class="work-context-label"></span> <input type="number" class="number-span" data-work-context min="0" max="24" step="1" required> <span class="work-context-unit"></span></label><label><input type="checkbox" data-work-overview> <span class="work-overview-label"></span></label></div></div><p class="result-scope"></p><div class="result-reading"><details class="pattern-picker"><summary></summary><p class="pattern-reach"></p><div class="pattern-list"></div></details> <span class="evidence-sentence"></span> <span class="document-scope" hidden></span> <span class="line-controls"><span></span> <input type="search"></span> <details class="document-nav" aria-label="Documents" hidden><summary class="document-jump"></summary><div class="document-finder" hidden></div><div class="document-choice"></div></details> <span class="result-header"></span> <span class="line-note" role="status" hidden></span></div><p class="match-navigation"></p><div class="kwic-list"></div><nav class="document-pages" aria-label="Match pages" hidden></nav><nav class="work-pages" hidden><a data-view data-work-page="previous"></a><a data-view data-work-page="next"></a><button type="button" data-work-retry hidden></button></nav></div></div><details class="query-tools-detail"><summary></summary><div class="query-tools"><button type="button" data-copy></button><button type="button" data-question></button></div><p class="cli-inputs"></p><pre></pre></details>';
    $('.result-scope', panel).id = `result-scope-${id}`;
    $('.match-navigation', panel).id = `match-navigation-${id}`;
    $('.document-nav', panel).open = false;
    bindResultModes(panel, id);
    $('.kwic-list', panel).addEventListener('click', event => { const row = event.target.closest('[data-entry-line]'); if (row)
        void openEntryLine(runFor(id), Number(row.dataset.entryLine)); });
    $('.line-controls input', panel).addEventListener('input', e => {
        const run = runFor(id);
        resultView(id).filter = e.target.value;
        routes.show(concordanceFor(run));
        renderLines(panel, run);
        updateDraft();
    });
    $('[data-copy]', panel).addEventListener('click', async (e) => {
        const command = 'ling --json question run question.json';
        try {
            await navigator.clipboard.writeText(command);
            e.target.textContent = t('copied');
        }
        catch {
            window.prompt(t('copy'), command);
        }
    });
    $('[data-question]', panel).addEventListener('click', () => {
        const question = replayQuestion(recipeFor(runFor(id)));
        if (question)
            downloadQuestion(question, 'question.json');
    });
    panels.set(id, panel);
    return panel;
}
function updateResults() {
    if (!config || !controls)
        return;
    prunePages(id => id === routes.evidence?.id || id === inspecting?.run.id || !!availableRun(id));
    updateDraft(false);
    const current = state.current;
    if (current)
        selectPattern(current, preferredPattern);
    const grouped = !!current && byWork(current);
    const { displayed, compared, pinned, preparing } = resultPanels(selection(), {
        replay: state.replaying, sections: documentSections, inspectionAttached: tokenLab.isConnected,
        pagePending: current?.phase === 'complete' && firstPagePending(current.id, grouped),
    });
    renderStatus(current, pinned, preparing);
    if (preparing && current) {
        const view = documentView(current, resultView(current.id).pattern ?? '');
        if (grouped)
            void view.work.load(updateResults);
        else
            void view.ensure(controls.state.lines, updateResults);
    }
    for (const id of panels.keys())
        if (!displayed.has(id))
            clearSortedView(id);
    for (const run of displayed.values()) {
        if (run !== current)
            selectPattern(run, preferredPattern);
        syncResultPage(run);
    }
    renderPanels(displayed, compared);
}
function renderStatus(current, pinned, preparing) {
    $('#run').toggleAttribute('data-running', current?.phase === 'running');
    $('#replay-note').hidden = !state.replaying;
    $('#timeline').max = String(Math.max(0, state.recorded.length - 1));
    if (!state.replaying)
        $('#timeline').value = String(Math.max(0, state.recorded.length - 1));
    $('#cancel').hidden = !session.activeId && !state.replaying && !restoreController;
    $('#cancel').textContent = restoreController ? (locale === 'ja' ? '保存した検索の実行を停止' : 'Stop saved questions') : t(state.replaying ? 'stopReplay' : 'stop');
    $('#retry').hidden = !current || current.phase === 'running' || current.phase === 'complete' || overflowed(current) || current.error_code === 'analysis_changed' || !!patternFailure(current);
    $('#replay').disabled = !state.recorded.length || !!session.activeId || state.replaying;
    $('#error').hidden = !current?.error;
    const diagnostic = patternFailure(current), line = diagnostic?.data.location?.line;
    const located = current?.phase === 'failed' ? (current.diagnostics ?? []).filter(d => d.data.stage === 'catalog' && d.data.severity === 'error') : [];
    $('#error').textContent = located.length ? located.map(d => diagnosticText(d, locale, current?.source)).join('\n') : current ? overflowText(current) ?? runError(current, t) ?? '' : '';
    renderLimitChoices(current);
    currentCorpus.hidden = !(current?.phase === 'failed' && (current.error_code === 'analysis_changed' || current.error_code === 'vectors_changed' && config?.vectors_blake3));
    currentCorpus.textContent = current?.error_code === 'vectors_changed' ? (locale === 'ja' ? '現在の単語ベクトルで検索' : 'Search with the current word vectors') : t('searchCurrentCorpus');
    editError.hidden = !diagnostic;
    editError.textContent = line ? (locale === 'ja' ? `${line} 行目のパターンを修正` : `Edit pattern at line ${line}`) : (locale === 'ja' ? 'パターンを修正' : 'Edit pattern');
    if (diagnostic && current && current.source === $('#source').value && revealedFailure !== current.id) {
        revealedFailure = current.id;
        editFailedPattern();
    }
    $('#status-dot').className = 'status-dot ' + (current?.phase ?? '');
    if (current) {
        const prefix = state.replaying ? t('replayed') : t('real');
        const keeping = current.phase === 'running' && !state.replaying && $('#behavior').value === 'keep' && !!state.completed && state.completed.id !== current.id;
        $('#status').textContent = current.phase === 'running' ? `${prefix} · ${t('running')} · ${current.definitions.length > 1 ? (locale === 'ja' ? `${count(current.definitions.length)} 定義の合計 ${count(current.received)} ${t('soFar')}` : `${count(current.received)} ${t('soFar')} across ${count(current.definitions.length)} definitions`) : `${count(current.received)} ${t('soFar')}`}${keeping ? ' · ' + t('keeping') : ''}` : current.phase === 'complete' ? `${state.replaying ? t('replayed') + ' · ' : ''}${t('completed')}` : current.phase === 'cancelled' ? t('stopped') : overflowed(current) && !limitChoices.hidden ? t('chooseDefinition') : state.previous ? t('failedKeep') : t('errorRetry');
        const name = resultView(current.id).pattern;
        const suffix = current.phase === 'running' ? ` <span>${locale === 'ja' ? '件（途中）' : 'so far'}</span>` : locale === 'ja' ? ' 件' : '';
        $('#live-counts').innerHTML = name !== undefined && Object.hasOwn(current.counts, name)
            ? `<span>${escape(name)} <strong>${count(current.counts[name])}</strong>${suffix}</span>` : '';
    }
    else
        $('#status').textContent = t('ready');
    draftFeedback();
    $('#show-latest').hidden = !pinned;
    if (preparing)
        $('#status').textContent = locale === 'ja' ? '検索完了 · 新しい用例を準備しています…' : 'Run complete · preparing the new matches…';
    updateLatestLink();
    $('.search-status').classList.toggle('has-update', !!pinned);
    if (pinned && current) {
        const label = config.datasets[current.dataset]?.label ?? current.dataset, other = pinned.dataset !== current.dataset ? config.datasets[pinned.dataset]?.label ?? pinned.dataset : null;
        $('#status').textContent = locale === 'ja' ? `${other ? `${label} の` : '新しい'}検索が完了しました。開いている用例は${other ? ` ${other} の` : ''}前回の検索結果です。` : `The ${other ? `run of ${label}` : 'new run'} is complete. The open match is from the previous run${other ? ` of ${other}` : ''}.`;
    }
}
function renderPanels(displayed, compared) {
    const current = state.current;
    const shown = [...displayed.values()];
    const lineRuns = shown.filter(run => !byWork(run) && !entryShown(run));
    const readingByWork = shown.some(run => byWork(run) && !entryShown(run)) && !lineRuns.length;
    document.body.classList.toggle('reading-by-work', readingByWork);
    $('#context-size').disabled = readingByWork;
    controls.setLineLimit(lineRuns.length > 0, lineRuns.some(run => run.phase !== 'complete' || (run.counts[resultView(run.id).pattern ?? run.definitions[0] ?? ''] ?? 0) > 0));
    const root = $('#result-panels');
    root.classList.toggle('comparing', compared);
    for (const [id, panel] of panels) {
        if (!displayed.has(id)) {
            if (panel.contains(readerPanel))
                document.body.append(readerPanel);
            if (panel.contains(tokenLab))
                document.body.append(tokenLab);
            panel.remove();
            panels.delete(id);
        }
    }
    for (const [index, run] of shown.entries()) {
        const recipe = recipeFor(run), limited = recipe.document;
        const titled = limited == null ? undefined : Object.values(run.rows).find(rows => rows.length)?.[0];
        if (titled && limited != null)
            documentTitles.set(`${run.dataset}:${limited}`, documentTitle(titled));
        const panel = panels.get(run.id) ?? createResultPanel(run.id);
        panel.classList.toggle('is-running', run.phase === 'running');
        if (root.children[index] !== panel)
            root.insertBefore(panel, root.children[index] ?? null);
        const prior = run.id !== current?.id || (run === state.previous && current?.phase === 'running');
        const title = prior ? t('previous') : t('current');
        const phase = run.phase === 'complete' ? t('completed') : run.phase === 'running' ? t('partial') : run.phase === 'cancelled' ? t('cancelled') : t('failed');
        const reading = resultView(run.id);
        const submitted = reading.scope;
        const conditions = submitted?.where === run.where ? submitted.labels[locale] : run.where;
        const scope = `${config.datasets[run.dataset]?.label ?? run.dataset} · ${limited != null ? documentName(run.dataset, limited) : conditions || t('all')}`;
        const identity = `${t('runNumber')} ${run.id} · ${phase} · ${scope}`;
        const headerHTML = `${compared || prior && current?.phase !== 'running' && current?.phase !== 'complete' ? `<span class="evidence-context">${title}</span>` : ''}${run.phase === 'complete' && Object.values(run.counts).some(total => total > 0) ? `<a href="api/questions/runs/${run.id}/export" aria-label="${locale === 'ja' ? '全結果を JSONL で保存' : 'Download all results as JSONL'}" aria-describedby="result-scope-${run.id}" title="${escape(identity)}">${t('download')}</a>` : ''}`;
        const header = $('.result-header', panel);
        header.hidden = !headerHTML;
        if (header.title !== identity)
            header.title = identity;
        if (renderSignatures.get(header) !== headerHTML) {
            header.innerHTML = headerHTML;
            renderSignatures.set(header, headerHTML);
        }
        const scopeRow = $('.result-scope', panel);
        setConcordanceText(scopeRow, prior ? `${title} · ${scope}` : scope);
        setConcordanceText($('.match-navigation', panel), locale === 'ja' ? '上下の矢印キーで移動します。' : 'Use the up and down arrow keys to move between results.');
        const notices = $('.result-notices', panel), noticeSignature = JSON.stringify(run.notices ?? []);
        if (renderSignatures.get(notices) !== noticeSignature) {
            notices.hidden = !run.notices?.length;
            notices.replaceChildren(...(run.notices ?? []).map(text => { const item = document.createElement('li'); item.textContent = text; return item; }));
            renderSignatures.set(notices, noticeSignature);
        }
        renderPatternPicker($('.pattern-picker', panel), run, reading.pattern ?? '', {
            locale, count, partialLabel: t('partialCount'),
            select(pattern) {
                preferredPattern = pattern;
                void navigateView(hrefFor(run, { ...defaultView(), layout: resultLayout(run), pattern }), true);
            },
        });
        if (run === state.current && workbench?.base)
            publishWorkbenchLink();
        setConcordanceText($('.query-tools-detail summary', panel), t('source'));
        setConcordanceText($('.query-tools-detail pre', panel), run.source);
        const saved = savedRecipe(run.id);
        const canReplay = run.phase !== 'failed' && (run.phase === 'complete' || !!saved)
            && !!(run.contract_run?.selection ?? saved)
            && !!(run.contract_run?.analysis_identity ?? saved?.analysis);
        $('.query-tools', panel).hidden = !canReplay;
        const inputs = $('.cli-inputs', panel);
        inputs.hidden = !canReplay;
        setConcordanceText(inputs, [t('cliCorpus'), ...(recipe.vectors_blake3 ? [t('cliVectors')] : [])].join(' '));
        setConcordanceText($('[data-copy]', panel), t(run.phase === 'complete' ? 'copy' : 'copyFull'));
        setConcordanceText($('[data-question]', panel), t('savedQuery'));
        renderReading(panel, run);
    }
}
function updateLatestLink() {
    const current = state.current;
    if (current?.phase === 'complete')
        $('#show-latest').setAttribute('href', hrefFor(current, defaultView()));
}
function readingChanged(field) {
    updateLatestLink();
    for (const [id, panel] of panels) {
        const run = runFor(id);
        if (field === 'lines')
            syncResultPage(run);
        renderReading(panel, run);
    }
    if (inspecting)
        updateInspectionLinks(inspecting.run, inspecting.row);
    updateAddress();
}
function renderReading(panel, run) {
    const origin = savedManifest.get(run.id)?.origin;
    if (origin) {
        let landmark = panel.querySelector('.section-origin');
        if (!landmark) {
            landmark = document.createElement('p');
            landmark.className = 'section-origin';
            panel.prepend(landmark);
        }
        const parent = documentSections.get(origin.parent);
        const label = `${locale === 'ja' ? '派生元' : 'From'} ${escape(origin.label)}`;
        const markup = `${parent ? `<a data-view data-section-origin href="${escape(hrefFor(parent, origin.view))}">${label}</a>` : `<span>${label} · ${locale === 'ja' ? '結果は未読込' : 'results unavailable'}</span>`} · <code>${escape(run.source)}</code>${parent && parent.where !== run.where ? ` · ${escape(run.where || t('all'))}` : ''}`;
        if (renderSignatures.get(landmark) !== markup) {
            landmark.innerHTML = markup;
            renderSignatures.set(landmark, markup);
        }
    }
    renderLines(panel, run);
}
const runFor = (id) => { const run = [state.current, state.previous, state.completed, inspecting?.run, routes.evidence, documentSections.get(id)].find(run => run?.id === id); if (!run)
    throw new Error('This run is no longer displayed.'); return run; };
function bindResultModes(panel, id) {
    for (const button of panel.querySelectorAll('[data-layout]'))
        button.addEventListener('click', () => {
            const run = runFor(id), layout = button.dataset.layout;
            const previous = resultLayout(run);
            if (previous === layout)
                return;
            resultView(id).layout = previous;
            preferredLayout = layout;
            const active = inspecting?.run.id === id ? inspecting.row : null;
            const top = active ? tokenLab.getBoundingClientRect().top : null;
            const first = layout === 'works' ? { kind: 'works', after: -1 } : { kind: 'sequence', after: -1 };
            const parent = { ...concordanceFor(run, first), scopeDocument: null };
            const location = active ? hitLocation(parent, active, 'example') : parent;
            void navigateView(hrefFor(run, location), true).then(() => {
                if (top != null && top >= 0 && top < innerHeight && inspecting?.run.id === id) {
                    window.scrollBy(0, tokenLab.getBoundingClientRect().top - top);
                }
            });
        });
    $('.kwic-sort select', panel).addEventListener('change', event => {
        const run = runFor(id), value = event.currentTarget.value;
        const sort = value === 'original' ? undefined : value;
        const first = sort ? { kind: 'sorted', order: sort, offset: 0 } : { kind: 'sequence', after: -1 };
        void navigateView(hrefFor(run, concordanceFor(run, first)), true);
    });
    $('[data-work-context]', panel).addEventListener('change', event => {
        const input = event.currentTarget;
        if (!input.checkValidity()) {
            input.value = String(preferredWorkContext);
            return;
        }
        preferredWorkContext = input.valueAsNumber;
        const run = runFor(id);
        if (selection().target?.id === id) {
            routes.show(inspecting?.run.id === id
                ? hitLocation(concordanceFor(run), inspecting.row, routes.view.kind === 'reader' ? 'reader' : 'example')
                : concordanceFor(run));
            updateDraft();
        }
        updateResults();
    });
    $('[data-work-overview]', panel).addEventListener('change', event => {
        const run = runFor(id), workOverview = event.currentTarget.checked;
        const first = workOverview ? { kind: 'overview', offset: 0 } : { kind: 'works', after: -1 };
        void navigateView(hrefFor(run, concordanceFor(run, first)), true);
    });
    $('[data-work-retry]', panel).addEventListener('click', () => {
        const run = runFor(id), pattern = resultView(id).pattern ?? '';
        void documentView(run, pattern).work.load(refreshResultPage);
        renderLines(panel, run);
    });
}
function renderResultModes(panel, run, grouped) {
    const modes = $('.result-modes', panel);
    modes.hidden = state.replaying || run.phase !== 'complete' || entryShown(run);
    setAttributeIfChanged($('.result-layout', modes), 'aria-label', locale === 'ja' ? '結果の表示形式' : 'Results view');
    for (const button of modes.querySelectorAll('[data-layout]')) {
        const works = button.dataset.layout === 'works';
        setConcordanceText(button, works ? (locale === 'ja' ? '文書別' : 'By document') : 'KWIC');
        setAttributeIfChanged(button, 'aria-pressed', String(works === grouped));
    }
    $('.work-controls', panel).toggleAttribute('hidden', !grouped);
    if (grouped) {
        const work = documentView(run, resultView(run.id).pattern ?? '').work;
        const input = $('[data-work-context]', panel);
        if (document.activeElement !== input)
            input.value = String(preferredWorkContext);
        setConcordanceText($('.work-context-label', panel), t('contextLabel'));
        setConcordanceText($('.work-context-unit', panel), t('contextTokens'));
        $('[data-work-overview]', panel).checked = work.overview;
        setConcordanceText($('.work-overview-label', panel), locale === 'ja' ? '各文書1件' : 'One per document');
    }
    const sort = $('.kwic-sort', modes);
    sort.hidden = grouped;
    $('select', sort).value = resultView(run.id).order ?? 'original';
    setConcordanceText($('span', sort), locale === 'ja' ? '並べ替え' : 'Sort');
    const orders = locale === 'ja' ? ['出現順', '左の文脈', '一致箇所', '右の文脈'] : ['Corpus order', 'Left context', 'Match', 'Right context'];
    sort.querySelectorAll('option').forEach((option, index) => setConcordanceText(option, orders[index]));
}
function syncResultPage(run) {
    if (entryShown(run)) {
        const { analysis, lines } = entryLines;
        if (!sentences.entry(run.dataset, analysis)) {
            void sentences.loadEntry(run.dataset, analysis, lines).then(changed => { if (changed)
                updateResults(); });
        }
        return;
    }
    if (run.phase !== 'complete' || state.replaying)
        return;
    const { pattern = '' } = resultView(run.id);
    const view = documentView(run, pattern);
    if (byWork(run))
        void view.work.ensure(refreshResultPage);
    else
        void view.syncLines(controls.state.lines, refreshResultPage);
}
function refreshResultPage(id) {
    const panel = panels.get(id);
    if (!panel?.isConnected) {
        updateResults();
        return;
    }
    const run = runFor(id);
    syncResultPage(run);
    renderLines(panel, run);
}
function loadDocumentPage(panel, view, target) {
    const pending = view.load(controls.state.lines, target, refreshResultPage);
    renderLines(panel, runFor(view.id));
    return pending;
}
function retryDocumentPage(panel, view) {
    void view.syncLines(controls.state.lines, refreshResultPage, true);
    renderLines(panel, runFor(view.id));
}
function renderDocumentNavigation(panel, view, documentHref) {
    const { pattern } = view;
    const wrapper = $('.document-nav', panel), nav = $('.document-choice', wrapper), finder = $('.document-finder', wrapper);
    const { documents_total: total = 0, documents_offset: offset = 0, documents = [], selected, position } = view.page ?? {};
    wrapper.toggleAttribute('hidden', view.page !== null && total <= 1 && !view.query && !view.error);
    if (renderSignatures.get(wrapper) !== pattern) {
        renderSignatures.set(wrapper, pattern);
        finder.innerHTML = '<input type="search"><button type="button" data-titles="-1"></button><button type="button" data-titles="1"></button><span></span>';
        let timer;
        const input = $('input', finder);
        input.value = view.query;
        input.addEventListener('input', () => {
            clearTimeout(timer);
            timer = setTimeout(() => {
                if (!input.isConnected)
                    return;
                view.query = input.value;
                void loadDocumentPage(panel, view, { document: view.page?.document, documentsOffset: 0 });
            }, 150);
        });
        for (const button of finder.querySelectorAll('[data-titles]')) {
            button.addEventListener('click', () => {
                const page = view.page;
                if (page)
                    void loadDocumentPage(panel, view, { document: page.document, after: page.after, documentsOffset: page.documents_offset + Number(button.dataset.titles) * 100 });
            });
        }
        nav.innerHTML = '<select></select><a data-view data-document-step="-1"></a><a data-view data-document-step="1"></a><span role="status"></span><button type="button" data-document-retry hidden></button>';
        $('select', nav).addEventListener('change', event => {
            const value = event.target.value, document = value === '' ? null : Number(value);
            const run = runFor(view.id);
            void navigateView(hrefFor(run, { ...concordanceFor(run), document, scopeDocument: view.scopeDocument != null ? document : null, after: -1 }), true);
        });
        $('[data-document-retry]', nav).addEventListener('click', () => retryDocumentPage(panel, view));
    }
    finder.toggleAttribute('hidden', total <= 100 && !view.query);
    labelSearch($('input', finder), locale === 'ja' ? '題名・著者を検索' : 'Find a document or author');
    const prev = $('[data-titles="-1"]', finder), next = $('[data-titles="1"]', finder);
    setConcordanceText(prev, locale === 'ja' ? '前の文書一覧' : 'Previous titles');
    setConcordanceText(next, locale === 'ja' ? '次の文書一覧' : 'Next titles');
    prev.toggleAttribute('disabled', offset === 0 || view.loading);
    next.toggleAttribute('disabled', offset + 100 >= total || view.loading);
    setConcordanceText($('span', finder), `${count(total ? offset + 1 : 0)}–${count(Math.min(offset + 100, total))} / ${count(total)}`);
    const jump = locale === 'ja' ? '文書へ移動' : 'Jump to document';
    setConcordanceText($('.document-jump', wrapper), view.page === null ? jump : `${jump} · ${count(total)} ${locale === 'ja' ? '文書' : 'documents'}`);
    const options = selected && !documents.some(d => d.ordinal === selected.ordinal) ? [selected, ...documents] : documents;
    const select = $('select', nav), optionSignature = JSON.stringify([options, locale]);
    if (renderSignatures.get(select) !== optionSignature) {
        select.innerHTML = `<option value="">${locale === 'ja' ? 'すべての文書' : 'All documents'}</option>${options.map(d => `<option value="${d.ordinal}">${escape(d.title)}${d.author ? ' · ' + escape(d.author) : ''} (${count(d.matches)})</option>`).join('')}`;
        renderSignatures.set(select, optionSignature);
    }
    setAttributeIfChanged(select, 'aria-label', jump);
    const value = String(view.page?.document ?? '');
    if (select.value !== value)
        select.value = value;
    for (const link of nav.querySelectorAll('[data-document-step]')) {
        const direction = Number(link.dataset.documentStep), target = direction < 0 ? view.page?.previous_document : view.page?.next_document;
        link.toggleAttribute('hidden', view.scopeDocument == null);
        setConcordanceText(link, locale === 'ja' ? (direction < 0 ? '前の文書' : '次の文書') : (direction < 0 ? 'Previous document' : 'Next document'));
        updateNavigationLink(link, target == null ? null : documentHref(target), view.loading);
    }
    setConcordanceText($('span', nav), view.error ?? (view.loading ? (locale === 'ja' ? '読み込み中…' : 'Loading…') : position != null ? `${position + 1} / ${count(total)}` : `${count(total)} ${locale === 'ja' ? '文書に用例' : 'matching documents'}`));
    const retry = $('[data-document-retry]', nav);
    retry.toggleAttribute('hidden', !view.error);
    setConcordanceText(retry, locale === 'ja' ? 'もう一度読み込む' : 'Retry loading documents');
}
function renderPageNavigation(panel, page, busy, error, pageHref, retry) {
    const paging = $('.document-pages', panel);
    if (!paging.children.length)
        paging.innerHTML = '<a data-view data-page-step="-1"></a><a data-view data-page-step="1"></a><button type="button" data-page-retry hidden></button>';
    const { previous, next } = page ?? { previous: null, next: null };
    paging.toggleAttribute('hidden', !error && previous == null && next == null);
    const lines = count(controls.state.lines);
    for (const link of paging.querySelectorAll('[data-page-step]')) {
        const direction = Number(link.dataset.pageStep), after = direction < 0 ? previous : next;
        setConcordanceText(link, locale === 'ja' ? (direction < 0 ? `前の${lines}件` : `次の${lines}件`) : (direction < 0 ? `Previous ${lines}` : `Next ${lines}`));
        updateNavigationLink(link, after == null ? null : pageHref(after), busy);
    }
    const button = $('[data-page-retry]', paging);
    button.toggleAttribute('hidden', !error);
    setConcordanceText(button, locale === 'ja' ? '用例を再読み込み' : 'Retry loading matches');
    button.onclick = retry;
}
function labelSearch(input, label) {
    setAttributeIfChanged(input, 'placeholder', label);
    setAttributeIfChanged(input, 'aria-label', label);
}
function updateNavigationLink(link, href, busy) {
    if (href)
        setAttributeIfChanged(link, 'href', href);
    else
        link.removeAttribute('href');
    const disabled = href == null || busy;
    setAttributeIfChanged(link, 'aria-disabled', String(disabled));
    setAttributeIfChanged(link, 'tabindex', disabled ? '-1' : '0');
}
function updateReaderNavigation() {
    const nav = $('.reader-document-nav', readerPanel);
    const links = [...nav.querySelectorAll('[data-reader-document]')];
    nav.querySelector('[data-reader-retry]')?.remove();
    for (const link of links) {
        link.setAttribute('aria-disabled', 'true');
        link.removeAttribute('href');
    }
    if (readerTarget?.run.phase !== 'complete') {
        nav.removeAttribute('aria-busy');
        return;
    }
    const { run, row, navigation: { signal } } = readerTarget;
    nav.setAttribute('aria-busy', 'true');
    void documentView(run, row.pattern).readerNeighbors(row.document_ordinal, signal).then(page => {
        if (signal.aborted)
            return;
        nav.setAttribute('aria-busy', 'false');
        for (const link of links) {
            const target = Number(link.dataset.readerDocument) < 0 ? page.previous_document : page.next_document;
            link.setAttribute('aria-disabled', String(target == null));
            if (target != null)
                link.setAttribute('href', hrefFor(run, { kind: 'reader', pattern: row.pattern, document: target, sequence: null, returnTo: routes.view.kind === 'reader' ? routes.view.returnTo : { kind: 'example', pattern: row.pattern, document: row.document_ordinal, sequence: row.sequence, returnTo: concordanceFor(run) } }));
        }
    }).catch(error => {
        if (signal.aborted)
            return;
        nav.setAttribute('aria-busy', 'false');
        const retry = document.createElement('button');
        retry.type = 'button';
        retry.dataset.readerRetry = '';
        retry.textContent = locale === 'ja' ? '文書の移動を再読み込み' : 'Retry document navigation';
        retry.title = errorMessage(error);
        retry.addEventListener('click', updateReaderNavigation);
        nav.append(retry);
    });
}
const renderSignatures = new WeakMap();
const concordanceHeadings = new WeakMap();
function workPosition(row) {
    const location = row.work_location;
    const sentence = location?.sentence ?? (row.document_sentence_ordinal === undefined ? undefined : row.document_sentence_ordinal + 1);
    const paragraph = location?.paragraph_start;
    const short = paragraph !== undefined ? (locale === 'ja' ? `段落\u00a0文${count(paragraph)}` : `¶\u00a0s.\u00a0${count(paragraph)}`)
        : sentence === undefined ? '' : locale === 'ja' ? `文${count(sentence)}` : `s.\u00a0${count(sentence)}`;
    const long = paragraph !== undefined ? (locale === 'ja' ? `文${count(paragraph)}から始まる段落` : `Paragraph starting at sentence ${count(paragraph)}`)
        : sentence === undefined ? '' : locale === 'ja' ? `文${count(sentence)}` : `Sentence ${count(sentence)}`;
    return { chapter: location?.chapter, short, long: [location?.chapter, long].filter(Boolean).join(', ') };
}
function renderWorkLines(panel, run, list, pattern, work) {
    $('.line-controls', panel).hidden = true;
    $('.document-nav', panel).hidden = true;
    $('.document-pages', panel).hidden = true;
    $('.document-scope', panel).hidden = true;
    const total = run.counts[pattern] ?? 0;
    const { groups: pageGroups = [], start = 0, previous, next } = work.page ?? {};
    const pageCount = pageGroups.reduce((size, group) => size + group.rows.length, 0);
    const works = pageGroups.length;
    const range = pageCount === 1 ? count(start + 1) : `${count(start + 1)}–${count(start + pageCount)}`;
    const workTotal = work.page?.total ?? works;
    const worksShown = locale === 'ja' ? `${count(workTotal)} 文書中 ${count(works)} 文書`
        : `${count(works)} of ${count(workTotal)} ${workTotal === 1 ? 'document' : 'documents'}`;
    let summary = locale === 'ja' ? `全 ${count(total)} 件` : `${count(total)} ${total === 1 ? 'match' : 'matches'}`;
    if (pageCount) {
        if (work.overview)
            summary += ` · ${worksShown}`;
        else
            summary = locale === 'ja' ? `${range} / ${count(total)} 件 · ${worksShown}`
                : `${range} of ${count(total)} ${total === 1 ? 'match' : 'matches'} · ${worksShown}`;
    }
    setConcordanceText($('.evidence-sentence', panel), summary);
    const note = $('.line-note', panel);
    setConcordanceText(note, work.error ?? (work.loading ? (locale === 'ja' ? '用例を読み込んでいます…' : 'Loading matches…') : ''));
    note.toggleAttribute('hidden', !note.textContent);
    setAttributeIfChanged(list, 'aria-busy', String(!!work.loading));
    const linkTo = linksFor(run), returnTo = concordanceFor(run);
    const pages = $('.work-pages', panel);
    pages.hidden = previous == null && next == null && !work.error;
    pages.setAttribute('aria-label', locale === 'ja' ? '用例のページ' : 'Match pages');
    for (const link of pages.querySelectorAll('[data-work-page]')) {
        const forward = link.dataset.workPage === 'next', after = forward ? next : previous;
        link.hidden = after == null;
        if (after != null)
            link.href = linkTo({ ...returnTo, after });
        setConcordanceText(link, locale === 'ja' ? (forward ? '次へ' : '前へ') : (forward ? 'Next' : 'Previous'));
    }
    const retry = $('[data-work-retry]', pages);
    retry.hidden = !work.error;
    setConcordanceText(retry, locale === 'ja' ? 'もう一度読み込む' : 'Retry loading matches');
    const { node, desired, mount, finish } = resultList(list, tokenLab, readerPanel);
    const visible = [];
    let groups = pageGroups;
    const active = inspecting?.run.id === run.id ? inspecting.row : work.pinned;
    if (active && !work.find(active.sequence)) {
        groups = [...pageGroups];
        const at = groups.findIndex(group => group.document.ordinal === active.document_ordinal);
        if (at < 0)
            groups.push({
                document: { ordinal: active.document_ordinal, title: documentTitle(active), author: active.source_metadata?.document?.author ?? '', matches: null },
                edition: '', rows: [active],
            });
        else
            groups[at] = { ...groups[at], rows: [...groups[at].rows, active].sort((a, b) => a.sequence - b.sequence) };
    }
    for (const group of groups) {
        const { ordinal, title, author, matches } = group.document;
        const heading = node(`work:${ordinal}`, 'div', 'document-heading');
        heading.dataset.workHeading = String(ordinal);
        const workTitle = node(`work-title:${ordinal}`, 'strong', 'work-heading-title');
        const source = node(`work-source:${ordinal}`, 'span', 'work-source');
        const workCount = node(`work-count:${ordinal}`, 'span', 'document-match-count');
        setConcordanceText(workTitle, title || documentTitle(group.rows[0]));
        setConcordanceText(source, [author, group.edition].filter(Boolean).join(' · '));
        source.hidden = !source.textContent;
        setConcordanceText(workCount, matches == null ? '' : locale === 'ja' ? `${count(matches)} 件` : `${count(matches)} ${matches === 1 ? 'match' : 'matches'}`);
        workCount.hidden = matches == null;
        mount(heading, [workTitle, source, workCount]);
        desired.push(heading);
        const flow = node(`work-excerpts:${ordinal}`, 'div', 'work-excerpts');
        const excerpts = [];
        let previousPosition = '';
        const passages = workExcerpts(group.rows, preferredWorkContext);
        for (const [index, { hits, after, cutBefore, cutAfter }] of passages.entries()) {
            const first = hits[0].row;
            if (index) {
                const gap = node(`work-gap:${first.sequence}`, 'span', 'work-gap');
                setConcordanceText(gap, ' … ');
                gap.setAttribute('aria-hidden', 'true');
                excerpts.push(gap);
            }
            const position = workPosition(first);
            const positionText = [position.chapter, position.short].filter(Boolean).join(' · ');
            if (positionText && positionText !== previousPosition) {
                const label = node(`work-position:${first.sequence}`, 'span', 'work-position');
                const chapter = node(`work-chapter:${first.sequence}`, 'span', '');
                const location = node(`work-location:${first.sequence}`, 'span', 'work-location');
                label.lang = locale;
                setConcordanceText(chapter, position.chapter ? (position.short ? `${position.chapter} · ` : position.chapter) : '');
                setConcordanceText(location, position.short);
                mount(label, [chapter, location]);
                label.setAttribute('aria-hidden', 'true');
                excerpts.push(label);
            }
            previousPosition = positionText;
            if (!index && cutBefore) {
                const gap = node(`work-start:${first.sequence}`, 'span', 'work-gap');
                setConcordanceText(gap, '… ');
                gap.setAttribute('aria-hidden', 'true');
                excerpts.push(gap);
            }
            for (const { row, before, text } of hits) {
                const sequence = row.sequence;
                const context = node(`work-before:${sequence}`, 'span', 'work-context');
                context.lang = corpusLang(run.dataset);
                setConcordanceText(context, before);
                excerpts.push(context);
                const link = node(`work-hit:${sequence}`, 'a', 'kwic-row');
                const mark = node(`work-mark:${sequence}`, 'mark', '');
                const omitted = row.preview_omitted === true;
                const omittedText = locale === 'ja' ? '用例の全文は JSONL で確認できます' : 'Full match in JSONL download';
                mark.lang = omitted ? locale : corpusLang(run.dataset);
                setConcordanceText(mark, omitted ? omittedText : text || '+');
                mount(link, [mark]);
                link.dataset.sequence = String(sequence);
                link.toggleAttribute('data-view', !omitted);
                link.classList.toggle('work-overlap', !omitted && !text);
                if (omitted) {
                    link.removeAttribute('href');
                    link.setAttribute('aria-disabled', 'true');
                }
                else {
                    const href = linkTo(hitLocation(returnTo, row, 'example'));
                    setAttributeIfChanged(link, 'href', href);
                    link.removeAttribute('aria-disabled');
                }
                const overlap = locale === 'ja' ? '重なる用例' : 'Overlapping match';
                const label = [title || documentTitle(row), workPosition(row).long, omitted ? omittedText : row.surface,
                    !text && !omitted ? overlap : '',
                ].filter(Boolean).join(', ');
                if (link.getAttribute('aria-label') !== label)
                    link.setAttribute('aria-label', label);
                const expanded = String(inspecting?.run.id === run.id && inspecting.row.sequence === sequence);
                setAttributeIfChanged(link, 'aria-expanded', expanded);
                excerpts.push(link);
                visible.push(row);
            }
            const tail = node(`work-after:${first.sequence}`, 'span', 'work-context');
            tail.lang = corpusLang(run.dataset);
            setConcordanceText(tail, after);
            excerpts.push(tail);
            if (index === passages.length - 1 && cutAfter) {
                const gap = node(`work-end:${first.sequence}`, 'span', 'work-gap');
                setConcordanceText(gap, ' …');
                gap.setAttribute('aria-hidden', 'true');
                excerpts.push(gap);
            }
            if (inspecting?.run.id === run.id
                && hits.some(({ row }) => row.sequence === inspecting?.row.sequence)) {
                excerpts.push(tokenLab);
                if (readerPanel.open)
                    excerpts.push(readerPanel);
            }
        }
        mount(flow, excerpts);
        desired.push(flow);
        if (inspectionFailure?.runId === run.id) {
            const failed = group.rows.find(row => row.sequence === inspectionFailure?.sequence);
            if (failed) {
                const link = node(`work-hit:${failed.sequence}`, 'a', 'kwic-row');
                desired.push(analysisError(node(`error:${failed.sequence}`, 'p', 'line-note analysis-error'), run, failed, link, inspectionFailure.message));
            }
        }
    }
    if (work.page && !visible.length && !work.error) {
        const empty = node('work-empty', 'p', 'line-note');
        setConcordanceText(empty, t('noMatches'));
        desired.push(empty);
    }
    workRows.set(panel, visible);
    finish();
    if (inspecting?.run.id === run.id)
        renderExampleSteps();
}
function analysisError(notice, run, row, link, message) {
    notice.setAttribute('role', 'alert');
    const signature = locale + message;
    if (renderSignatures.get(notice) !== signature) {
        const retry = document.createElement('button');
        retry.type = 'button';
        retry.textContent = locale === 'ja' ? '分析を再読み込み' : 'Retry analysis';
        retry.addEventListener('click', () => void inspect(run, row, link));
        notice.replaceChildren(document.createTextNode((locale === 'ja' ? '分析を読み込めませんでした。' : 'Could not load analysis. ') + message + ' '), retry);
        renderSignatures.set(notice, signature);
    }
    return notice;
}
function renderLines(panel, run) {
    if (!run)
        return;
    panel.classList.toggle('listing-entry', entryShown(run));
    const grouped = byWork(run) && !entryShown(run);
    const list = $('.kwic-list', panel);
    panel.classList.toggle('work-results', grouped);
    list.classList.toggle('work-sample-list', grouped);
    renderResultModes(panel, run, grouped);
    if (!grouped)
        $('.work-pages', panel).toggleAttribute('hidden', true);
    if (entryShown(run)) {
        $('.document-pages', panel).toggleAttribute('hidden', true);
        renderEntryList(panel, run);
        return;
    }
    const reading = resultView(run.id), pattern = reading.pattern ?? '', view = documentView(run, pattern);
    if (grouped) {
        renderWorkLines(panel, run, list, pattern, view.work);
        return;
    }
    const paged = run.phase === 'complete' && !state.replaying;
    const { order, sorted, page, busy, error, rows: allRows } = view.lines(run, paged);
    const linkTo = linksFor(run), returnTo = concordanceFor(run);
    if (paged && !sorted) {
        renderDocumentNavigation(panel, view, target => linkTo({ ...returnTo, scopeDocument: target, document: target, after: -1 }));
    }
    else
        $('.document-nav', panel).toggleAttribute('hidden', true);
    if (paged) {
        renderPageNavigation(panel, page, busy, error, after => linkTo({ ...returnTo, after }), () => retryDocumentPage(panel, view));
    }
    else
        $('.document-pages', panel).toggleAttribute('hidden', true);
    $('.line-controls', panel).hidden = false;
    const filter = reading.filter, limit = controls.state.lines, context = controls.state.context;
    const landmarks = new Map(view.page?.landmarks.map(document => [document.ordinal, document]));
    const { indices, shownCounts } = selectLines(allRows, filter, limit);
    const total = page?.matches_total ?? run.counts[pattern] ?? 0;
    const shownLines = Math.min(allRows.length, limit), start = page?.start ?? 0;
    {
        const input = $('.line-controls input', panel), hint = locale === 'ja' ? `表示中の${count(shownLines)}件から絞り込む` : `Filter the ${count(shownLines)} lines shown`;
        labelSearch(input, hint);
        const range = busy && !indices.length ? (locale === 'ja' ? `全 ${count(total)} 件` : `${count(total)} total matches`)
            : paged
                ? filter ? (locale === 'ja' ? `表示中の ${count(shownLines)} 件のうち ${count(indices.length)} 件 · 全 ${count(total)} 件` : `${count(indices.length)} of the ${count(shownLines)} lines shown · ${count(total)} total matches`)
                    : !indices.length ? '' : (locale === 'ja' ? `${count(start + 1)}–${count(start + indices.length)} 件を表示。` : `Reading ${count(indices.length ? start + 1 : 0)}–${count(start + indices.length)}.`)
                : locale === 'ja' ? `${count(total)} 件が見つかりました · ${count(indices.length)} 件を表示` : `${count(indices.length)} shown · ${count(total)} found`;
        setConcordanceText($('.line-controls span', panel), range);
    }
    const matchingDocuments = page ? (view.scopeDocument != null ? (total ? 1 : 0) : sorted || view.query ? null : view.page?.documents_total ?? null) : null;
    setConcordanceText($('.evidence-sentence', panel), run.phase !== 'complete' && !state.replaying ? (run.definitions.length > 1 ? (locale === 'ja' ? `${pattern}：途中までに ${count(total)} 件。` : `${pattern}: ${count(total)} ${total === 1 ? 'match' : 'matches'} so far.`) : (locale === 'ja' ? `途中までに ${count(total)} 件。` : `${count(total)} ${total === 1 ? 'match' : 'matches'} so far.`)) : locale === 'ja' ? `${count(total)} 件${matchingDocuments == null ? '' : ` · ${count(matchingDocuments)} 文書`}。` : `${count(total)} ${total === 1 ? 'match' : 'matches'}${matchingDocuments == null ? '' : ` in ${count(matchingDocuments)} ${matchingDocuments === 1 ? 'document' : 'documents'}`}.`);
    const scope = $('.document-scope', panel);
    scope.toggleAttribute('hidden', view.scopeDocument == null);
    if (!scope.hidden) {
        const markup = `<a data-view href="${escape(linkTo({ ...returnTo, scopeDocument: null, document: null, after: order ? 0 : view.returnAfter }))}">${locale === 'ja' ? 'すべての文書に戻る' : 'Return to all documents'}</a>`;
        if (renderSignatures.get(scope) !== markup) {
            scope.innerHTML = markup;
            renderSignatures.set(scope, markup);
        }
    }
    const note = $('.line-note', panel);
    setAttributeIfChanged(note, 'role', 'status');
    setConcordanceText(note, sorted
        ? error ? (locale === 'ja' ? `用例を読み込めませんでした。${error}` : `Matches could not be loaded. ${error}`)
            : busy ? (locale === 'ja' ? '用例を並べ替えています…' : 'Sorting matches…') : ''
        : view.loading && (!indices.length || view.page !== null) ? (locale === 'ja' ? '用例を読み込んでいます…' : 'Loading matches…') : view.loading ? '' : view.error ? (locale === 'ja' ? `用例を読み込めませんでした。${view.error}` : `Matches could not be loaded. ${view.error}`) : run.phase === 'running' ? t('notTotal') : '');
    note.toggleAttribute('hidden', !note.textContent);
    setAttributeIfChanged(list, 'aria-busy', String(busy));
    const { node, desired, finish } = resultList(list, tokenLab, readerPanel);
    const hrefScope = linkTo(returnTo);
    let previousDocument;
    for (const index of indices) {
        const row = allRows[index];
        if (!sorted && previousDocument !== row.document_ordinal) {
            const ordinal = row.document_ordinal;
            const heading = node(`document:${ordinal}:`, 'div', 'document-heading');
            const landmark = landmarks.get(ordinal);
            const shown = shownCounts.get(ordinal) ?? 0;
            let content = concordanceHeadings.get(heading);
            if (!content) {
                const title = document.createElement('a');
                title.dataset.view = '';
                const author = document.createElement('span'), count = document.createElement('span');
                count.className = 'document-match-count';
                heading.append(title, author, count);
                content = { title, author, count };
                concordanceHeadings.set(heading, content);
            }
            if (content.title instanceof HTMLAnchorElement) {
                const href = linkTo({ ...returnTo, layout: 'kwic', scopeDocument: ordinal, returnAfter: view.scopeDocument == null ? view.page?.after ?? -1 : view.returnAfter, document: ordinal, after: -1 });
                setAttributeIfChanged(content.title, 'href', href);
            }
            setConcordanceText(content.title, landmark?.title || documentTitle(row));
            const source = landmark?.author || row.source_metadata?.document?.author || '';
            content.author.toggleAttribute('hidden', !source);
            setConcordanceText(content.author, source);
            setConcordanceText(content.count, landmark ? count(landmark.matches) + (locale === 'ja' ? ' 件' : landmark.matches === 1 ? ' match' : ' matches') : count(shown) + (locale === 'ja' ? ' 件を表示' : ' shown'));
            desired.push(heading);
            previousDocument = row.document_ordinal;
        }
        const link = node(`match:${row.sequence}`, 'a', 'kwic-row');
        if (!link.hasAttribute('data-sequence'))
            link.dataset.sequence = String(row.sequence);
        const omitted = row.preview_omitted === true;
        link.toggleAttribute('data-view', !omitted);
        if (omitted)
            link.setAttribute('aria-disabled', 'true');
        else
            link.removeAttribute('aria-disabled');
        const matchText = omitted ? (locale === 'ja' ? '用例の全文は JSONL で確認できます' : 'Full match in JSONL download') : row.surface;
        const ordinal = start + index + 1;
        const rowTitle = sorted ? documentTitle(row) : '';
        if (link.title !== rowTitle)
            link.title = rowTitle;
        const expanded = String(inspecting?.run.id === run.id && inspecting.row.sequence === row.sequence);
        setAttributeIfChanged(link, 'aria-expanded', expanded);
        const content = lineContent(link);
        const rowChanged = content.row !== row;
        if (rowChanged || content.hrefScope !== hrefScope) {
            if (omitted)
                link.removeAttribute('href');
            else
                link.href = linkTo(hitLocation(returnTo, row, 'example'));
            content.hrefScope = hrefScope;
        }
        if (rowChanged || content.ordinal !== ordinal || omitted) {
            link.setAttribute('aria-label', `${documentTitle(row)}, ${ordinal}: ${omitted ? matchText : lineText(row)}`);
            setConcordanceText(content.number, String(ordinal));
            content.ordinal = ordinal;
        }
        if (rowChanged || content.context !== context || omitted) {
            const lang = corpusLang(run.dataset);
            const left = context ? (row.left_context ?? []).slice(-context) : [], right = (row.right_context ?? []).slice(0, context);
            const bound = boundOutside(row, row.span.start - left.length, row.span.end + right.length);
            writeLine(content, { left, hit: matchText, right, bound }, lang, omitted ? locale : lang);
            content.row = row;
            content.context = context;
        }
        desired.push(link);
        if (inspectionFailure?.runId === run.id && inspectionFailure.sequence === row.sequence)
            desired.push(analysisError(node(`error:${row.sequence}`, 'p', 'line-note analysis-error'), run, row, link, inspectionFailure.message));
        if (inspecting?.run.id === run.id && inspecting.row.sequence === row.sequence) {
            desired.push(tokenLab);
            if (readerPanel.open)
                desired.push(readerPanel);
        }
    }
    if (!indices.length && (!sorted || !busy && !error)) {
        const empty = node('empty', 'p', 'line-note');
        if (filter)
            filterEmpty(empty, run, pattern, filter, shownLines);
        else {
            renderSignatures.delete(empty);
            empty.textContent = t(run.phase === 'complete' ? 'noMatches' : 'noLines');
        }
        desired.push(empty);
    }
    finish();
}
function renderEntryList(panel, run) {
    const entry = entryLines, pattern = entry.pattern, context = controls.state.context, list = $('.kwic-list', panel);
    const listed = sentences.entry(run.dataset, entry.analysis);
    const works = entry.works ?? new Set(entry.lines.map(line => line.document)).size, name = entry.words.join('');
    $('.evidence-sentence', panel).textContent = locale === 'ja' ? `${name} · ${count(entry.total)} 件 · ${count(works)} 文書。` : `${name} · ${count(entry.total)} ${entry.total === 1 ? 'match' : 'matches'} in ${count(works)} ${works === 1 ? 'document' : 'documents'}.`;
    const note = $('.line-note', panel);
    note.textContent = entry.lines.length < entry.total ? (locale === 'ja' ? `頻度表に並んだ最初の ${count(entry.lines.length)} 件です。` : `The first ${count(entry.lines.length)} lines listed in Frequencies.`) : '';
    note.toggleAttribute('hidden', !note.textContent);
    let exit = panel.querySelector('.entry-exit');
    if (!exit) {
        exit = document.createElement('button');
        exit.type = 'button';
        exit.className = 'entry-exit';
        exit.addEventListener('click', leaveEntry);
        $('.evidence-sentence', panel).after(exit);
    }
    const limited = recipeFor(run).document, total = count(run.counts[pattern] ?? 0);
    exit.hidden = run.phase !== 'complete';
    exit.textContent = limited != null ? (locale === 'ja' ? `${documentName(run.dataset, limited)}の${pattern}をすべて表示（${total} 件）` : `Show all ${total} ${pattern} matches in ${documentName(run.dataset, limited)}`) : (locale === 'ja' ? `${pattern}の結果をすべて表示（${total} 件）` : `Show all ${total} ${pattern} matches`);
    const { node, desired, finish } = resultList(list, tokenLab, readerPanel);
    const open = entryActive();
    entry.lines.forEach((line, index) => {
        const title = entry.names?.[line.document] ?? documentName(run.dataset, line.document);
        if (index === 0 || entry.lines[index - 1].document !== line.document) {
            const heading = node(`entry-document:${index}`, 'div', 'document-heading'), signature = title;
            if (renderSignatures.get(heading) !== signature) {
                heading.replaceChildren(Object.assign(document.createElement('span'), { className: 'entry-document', textContent: title }));
                renderSignatures.set(heading, signature);
            }
            desired.push(heading);
        }
        const row = node(`entry:${index}`, 'button', 'kwic-row entry-row');
        row.type = 'button';
        row.dataset.entryLine = String(index);
        const texts = listed?.get(line.sentence), expanded = String(open && index === entry.at);
        if (row.getAttribute('aria-expanded') !== expanded)
            row.setAttribute('aria-expanded', expanded);
        const failure = texts instanceof AnalysisChanged ? t('occurrenceChanged') : texts instanceof Error ? texts.message : null;
        const data = texts instanceof Error ? null : texts;
        const signature = JSON.stringify([locale, context, data ? 0 : failure ?? null, title]);
        if (renderSignatures.get(row) !== signature) {
            const read = data ? entryContext(data.tokens, line, context) : null;
            const content = lineContent(row);
            const lang = corpusLang(run.dataset);
            setConcordanceText(content.number, String(index + 1));
            if (read) {
                writeLine(content, read, lang);
                row.setAttribute('aria-label', `${title}, ${index + 1}: ${read.text}`);
            }
            else {
                content.left.parentElement.lang = lang;
                content.hit.lang = lang;
                content.right.lang = locale;
                content.left.replaceChildren();
                content.hit.replaceChildren();
                setConcordanceText(content.right, failure != null ? (locale === 'ja' ? `文を読み込めませんでした。${failure}` : `Could not load the sentence. ${failure}`) : (locale === 'ja' ? '読み込んでいます…' : 'Loading…'));
                row.setAttribute('aria-label', `${title}, ${index + 1}`);
            }
            renderSignatures.set(row, signature);
        }
        desired.push(row);
        if (open && index === entry.at) {
            desired.push(tokenLab);
            if (readerPanel.open)
                desired.push(readerPanel);
        }
    });
    finish();
    list.setAttribute('aria-busy', 'false');
}
function leaveEntry() {
    routes.begin();
    entryLines = null;
    sentences.clearEntry();
    for (const exit of document.querySelectorAll('.entry-exit'))
        exit.remove();
    renderExampleSteps();
    updateDraft();
    updateResults();
    const open = inspecting;
    if (!open) {
        $('#results').focus({ preventScroll: true });
        return;
    }
    const panel = panels.get(open.run.id), view = documentView(open.run, open.row.pattern);
    if (panel && !view.page?.rows.some(row => row.sequence === open.row.sequence))
        void loadDocumentPage(panel, view, { document: open.row.document_ordinal, after: open.row.sequence - 1 });
    $('#token-origin').focus({ preventScroll: true });
}
let frequencyPairs;
function loadFrequencyPairs() { frequencyPairs = null; return request('api/frequency/meta').then(meta => { frequencyPairs = meta.pairs ?? []; }, () => { frequencyPairs = []; }); }
function filterEmpty(element, run, pattern, filter, shown) {
    if (frequencyPairs === undefined)
        void loadFrequencyPairs().then(() => updateResults());
    const pair = frequencyPairs?.find(pair => pair.corpus === run.dataset && pair.patterns.some(item => item.name === pattern));
    const signature = JSON.stringify([locale, run.id, pattern, filter, shown, pair?.catalog ?? null]);
    if (renderSignatures.get(element) === signature)
        return;
    renderSignatures.set(element, signature);
    element.textContent = locale === 'ja' ? `表示中の${count(shown)}件に「${filter}」を含む用例はありません。` : `None of the ${count(shown)} lines shown contain “${filter}”.`;
    if (pair) {
        const link = document.createElement('a');
        link.href = `frequencies#${new URLSearchParams({ corpus: pair.corpus, catalog: pair.catalog, pattern, q: filter })}`;
        link.textContent = locale === 'ja' ? `頻度表で「${filter}」を含む${pattern}を数える` : `Count ${pattern} entries containing “${filter}” in Frequencies`;
        element.append(' ', link);
    }
    else
        element.append(locale === 'ja' ? ' 絞り込みは表示中の用例だけを対象にします。コーパス全体で探すには、パターンを変えて検索してください。' : ' The filter searches only these lines. To search the whole corpus, change the pattern and search again.');
}
function updateInspectionLinks(run, row) {
    const linkTo = linksFor(run), returnTo = concordanceFor(run);
    const reader = hitLocation(returnTo, row, 'reader');
    $('#document').href = linkTo(reader);
    $('#close-token').href = linkTo(returnTo);
    $('#close-inspector').href = linkTo(routes.view.kind === 'reader' ? routes.view.returnTo : reader.returnTo);
}
async function inspect(run, row, button, navigation = routes.begin()) {
    if (row.preview_omitted)
        return;
    inspectionFailure = null;
    button.setAttribute('aria-busy', 'true');
    try {
        const analysis = run.contract_run.analysis_identity;
        const data = await sentences.read(run.dataset, analysis, row.corpus_sentence_ordinal);
        if (navigation.aborted)
            return;
        const key = JSON.stringify([run.dataset, analysis, data.sentence]);
        if (conditionSentence !== key) {
            conditions = [];
            conditionSentence = key;
        }
        if (!inspecting)
            tokenDetails.open = !compactLayout.matches;
        const tokenIndex = row.span.start, keys = Object.keys(data.tokens[tokenIndex].attributes);
        const words = evidenceWords(row, data.tokens.length);
        inspecting = { run, row, data, words, tokenIndex, attributeKey: keys.includes('lemma') ? 'lemma' : keys[0] ?? 'text' };
        const [before, hit, after] = textAround(data.tokens, row.span.start, row.span.end);
        for (const corpusText of [focusedSentence, tokenRibbon])
            corpusText.lang = corpusLang(run.dataset);
        focusedSentence.innerHTML = escape(before) + '<mark>' + escape(hit) + '</mark>' + escape(after);
        renderSourceLinks(tokenSourceLinks, row);
        const roles = new Map(words.filter(word => word.roles.length).map(word => [word.index, word.roles.join(' ')]));
        tokenRibbon.innerHTML = data.tokens.map(token => { const bound = roles.get(token.index); return `<button type="button" data-token="${token.index}" aria-pressed="${token.index === tokenIndex}" class="${token.index >= row.span.start && token.index < row.span.end ? 'is-hit' : ''}${bound ? ' bound' : ''}"${bound ? ` data-roles="${escape(bound)}"` : ''}>${escape(surfaceOf(token))}</button>`; }).join('');
        localizeRibbon();
        renderTokenDetails();
        tokenLab.hidden = false;
        if (!byWork(run) || entryShown(run))
            button.after(tokenLab);
        button.setAttribute('aria-expanded', 'true');
        renderExampleSteps();
        renderEvidence();
        updateInspectionLinks(run, row);
        const panel = panels.get(run.id);
        if (panel)
            renderLines(panel, run);
    }
    catch (error) {
        if (!navigation.aborted) {
            inspectionFailure = { runId: run.id, sequence: row.sequence, message: errorMessage(error) };
            const panel = panels.get(run.id);
            if (panel)
                renderLines(panel, run);
        }
    }
    finally {
        button.removeAttribute('aria-busy');
    }
}
function adjacentExample(rows, sequence, step) {
    const at = rows.findIndex(row => row.sequence === sequence);
    return step < 0 ? rows.slice(0, Math.max(0, at)).findLast(row => !row.preview_omitted)
        : rows.slice(at + 1).find(row => !row.preview_omitted);
}
function renderExampleSteps() {
    if (!inspecting)
        return;
    const { run, row } = inspecting, previous = $('[data-example-step="-1"]', exampleSteps), next = $('[data-example-step="1"]', exampleSteps);
    if (entryActive()) {
        const { at, lines, total, words } = entryLines;
        previous.disabled = at <= 0;
        next.disabled = at >= lines.length - 1;
        $('#token-origin').textContent = `${words.join('')} · ${count(at + 1)} / ${count(total)} · ${documentTitle(row)}`;
        return;
    }
    const panel = panels.get(run.id), samples = panel && byWork(run) ? workRows.get(panel) : undefined;
    if (samples) {
        previous.disabled = !adjacentExample(samples, row.sequence, -1);
        next.disabled = !adjacentExample(samples, row.sequence, 1);
        $('#token-origin').textContent = [documentTitle(row), workPosition(row).long].filter(Boolean).join(' · ');
        return;
    }
    const page = documentView(run, row.pattern).examplePage;
    const rows = page?.rows ?? [], position = rows.findIndex(value => value.sequence === row.sequence);
    previous.disabled = !adjacentExample(rows, row.sequence, -1) && page?.previous == null;
    next.disabled = !adjacentExample(rows, row.sequence, 1) && page?.next == null;
    $('#token-origin').textContent = `${documentTitle(row)} · ${count(position < 0 ? row.sequence + 1 : (page?.start ?? 0) + position + 1)}`;
}
async function openEntryLine(run, at) {
    const target = entryLine(at), limited = recipeFor(run).document;
    if (limited == null || limited === target.document)
        return openOccurrence(run, target, at);
    entryLines = { ...entryLines, at };
    await search(undefined, undefined, target);
}
for (const control of exampleSteps.querySelectorAll('button'))
    control.addEventListener('click', async () => {
        const origin = inspecting;
        if (!origin)
            return;
        if (entryActive()) {
            control.disabled = true;
            try {
                await openEntryLine(origin.run, entryLines.at + Number(control.dataset.exampleStep));
            }
            finally {
                if (inspecting === origin)
                    renderExampleSteps();
            }
            return;
        }
        const { run, row } = origin, step = Number(control.dataset.exampleStep), view = documentView(run, row.pattern);
        const panel = panels.get(run.id), samples = panel && byWork(run) ? workRows.get(panel) : undefined;
        const top = tokenLab.getBoundingClientRect().top, { signal } = routes, hadFocus = document.activeElement === control;
        let successor = null;
        control.disabled = true;
        try {
            const current = () => !signal.aborted && inspecting === origin;
            const rows = samples ?? view.examplePage?.rows ?? [];
            let next = adjacentExample(rows, row.sequence, step);
            const crossing = !next && !samples;
            if (crossing)
                next = await view.stepAcrossPage(step, current);
            if (!next || !current())
                return;
            const parent = concordanceFor(run);
            const returnTo = crossing ? { ...parent, document: view.examplePage?.document ?? null } : parent;
            successor = next.sequence;
            await navigateView(hrefFor(run, hitLocation(returnTo, next, 'example')), true);
            if (inspecting?.run.id === run.id && inspecting.row.sequence === next.sequence)
                window.scrollBy(0, tokenLab.getBoundingClientRect().top - top);
        }
        catch (error) {
            if (!signal.aborted && inspecting === origin) {
                const notice = document.createElement('p');
                notice.className = 'error';
                notice.setAttribute('role', 'alert');
                notice.textContent = errorMessage(error);
                exampleSteps.after(notice);
            }
        }
        finally {
            if (inspecting === origin)
                control.disabled = false;
            if (hadFocus && document.activeElement === document.body && (inspecting === origin || inspecting?.run.id === run.id && inspecting.row.sequence === successor)) {
                const target = control.disabled ? exampleSteps.querySelector('button:not(:disabled)') : control;
                (target ?? focusedSentence).focus({ preventScroll: true });
            }
        }
    });
function localizeRibbon() {
    for (const button of tokenRibbon.querySelectorAll('button')) {
        const surface = button.textContent ?? '';
        if (!surface.trim()) {
            const name = surface === '' ? (locale === 'ja' ? '空のトークン' : 'Empty token')
                : /^\u3000+$/.test(surface) ? (locale === 'ja' ? '全角空白' : 'Ideographic space')
                    : (locale === 'ja' ? '空白' : 'Whitespace');
            button.lang = locale;
            button.setAttribute('aria-label', name);
        }
    }
}
function renderTokenDetails() {
    if (!inspecting)
        return;
    const { data: tokenData, tokenIndex: index, attributeKey: field, attributeMember: previous } = inspecting;
    const members = attributeMembers(tokenData.tokens[index].attributes[field]);
    const attributeMember = previous !== undefined && members.includes(previous) ? previous : members[0];
    inspecting.attributeMember = attributeMember;
    const details = detailsOf(tokenData.tokens, index, inspecting.row, config?.value_names, locale, t('root'));
    const row = ({ key, name, values }) => {
        const label = name ? `${escape(name)} <code>${escape(key)}</code>` : escape(key);
        if (!values.length)
            return `<div class="attribute-row"><span>${label}</span><span>${locale === 'ja' ? '値なし' : 'No values'}</span></div>`;
        return values.map(({ value, gloss }) => {
            const selected = field === key && attributeMember === value;
            const translation = gloss && gloss !== value ? ` <span class="attribute-gloss">${escape(gloss)}</span>` : '';
            return `<button type="button" data-attribute="${escape(key)}" data-member="${escape(value)}" class="attribute-row ${selected ? 'selected' : ''}" aria-pressed="${selected}"><span>${label}</span><span class="attribute-value"><strong>${escape(value)}</strong>${translation}</span></button>`;
        }).join('');
    };
    const attributes = $('#token-attributes'), more = attributes.querySelector(':scope>details')?.open ?? false, expanded = attributes.querySelector('.attribute-more')?.open ?? false;
    const roles = details.roles.join(', ');
    const place = locale === 'ja' ? { span: '一致範囲の語です。', bound: `パターンの条件で結び付いた語（${roles}）です。一致範囲の外にあります。`, outside: '一致範囲の外の語です。' }[details.place] : { span: 'This word is inside the match.', bound: `The pattern's condition binds this word as ${roles}; it lies outside the match.`, outside: 'This word is outside the match.' }[details.place];
    const annotations = (tokenData.spans ?? []).flatMap((span, id) => {
        if (index < span.start || index >= span.end)
            return [];
        const end = Math.min(span.end, span.start + 12);
        const unit = textOf(tokenData.tokens.slice(span.start, end)) + (end < span.end ? '…' : '');
        return [`<li><strong>${escape(span.kind)} #${id}</strong> ${escape(unit)}${span.label ? ` (${escape(span.label)})` : ''}${span.head != null ? ` · ${locale === 'ja' ? '主辞' : 'head'} ${escape(surfaceOf(tokenData.tokens[span.head]))}` : ''}${span.governor != null ? ` → #${span.governor}` : ''}</li>`];
    }).join('');
    attributes.innerHTML = `<details><summary>${locale === 'ja' ? '詳しく' : 'Details'}</summary><p class="attribute-span">${escape(place)}</p>${annotations ? `<ul>${annotations}</ul>` : ''}<div class="attribute-basics">${details.basics.map(row).join('')}</div>${details.all ? `<details class="attribute-more"><summary>${locale === 'ja' ? '全属性' : 'All attributes'} (${details.all.length})</summary><div class="attribute-all">${details.all.map(row).join('')}</div></details>` : ''}</details>`;
    attributes.querySelector(':scope>details').open = more;
    const all = attributes.querySelector('.attribute-more');
    if (all)
        all.open = expanded;
    renderComposer();
}
function renderEvidence() {
    const values = inspecting ? matchValues(inspecting.row, locale) : [];
    valueList.hidden = !values.length;
    valueList.innerHTML = values.map(({ label, value }) => `<div><dt>${escape(label)}</dt><dd>${escape(value)}</dd></div>`).join('');
    if (inspecting)
        dependencies.show(inspecting.data, inspecting.words, corpusLang(inspecting.run.dataset), locale, config.value_names, t('root'));
}
async function openOccurrence(run, target, at) {
    const navigation = routes.begin();
    try {
        const query = new URLSearchParams({ pattern: target.pattern, sentence: String(target.sentence), roles: JSON.stringify(target.roles), analysis: target.analysis, fingerprint: target.fingerprint });
        const found = await request(`api/questions/runs/${run.id}/occurrence?${query}`, { signal: navigation });
        if (navigation.aborted)
            return;
        if (at != null && entryLines)
            entryLines = { ...entryLines, at };
        await navigateView(hrefFor(run, { kind: 'example', pattern: target.pattern, document: found.document, sequence: found.sequence, returnTo: { ...defaultView(), pattern: target.pattern } }), true, 'replace', navigation);
        if (navigation.aborted)
            return;
        if (inspecting && !tokenLab.contains(document.activeElement)) {
            const heading = $('#token-origin');
            heading.tabIndex = -1;
            heading.focus({ preventScroll: true });
            tokenLab.scrollIntoView({ block: 'nearest' });
        }
    }
    catch (error) {
        if (navigation.aborted)
            return;
        const detail = error instanceof ServiceError && error.status === 404 ? t('occurrenceNotFound') : error instanceof ServiceError && error.status === 409 && /frequency table/.test(error.message) ? t('occurrenceChanged') : errorMessage(error);
        $('#error').hidden = false;
        $('#error').textContent = `${t('occurrenceMissing')} ${detail}`;
    }
}
function stopReading() {
    readerTarget?.navigation.abort();
    readerTarget?.body?.abort();
    readerTarget = null;
}
function openReader(run, row) {
    stopReading();
    readerTarget = { key: `${run.id}:${row.corpus_sentence_ordinal}`, run, row, navigation: new AbortController() };
    if (!readerPanel.open) {
        tokenLab.after(readerPanel);
        readerPanel.show();
        readerPanel.setAttribute('aria-modal', 'false');
        tokenLab.classList.add('reading');
        tokenLab.scrollIntoView({ block: 'start' });
    }
    updateReaderNavigation();
    return readDocument();
}
readerPanel.addEventListener('close', () => {
    if (readerPanel.open)
        return;
    stopReading();
    tokenLab.classList.remove('reading');
    readerContent = null;
    readerStatus.replaceChildren();
    const body = $('#document-body');
    body.replaceChildren();
    body.removeAttribute('aria-busy');
    if (routes.view.kind === 'reader' && inspecting)
        void navigateView(hrefFor(inspecting.run, routes.view.returnTo), true, 'replace');
    if (document.activeElement === document.body)
        $('#results').focus({ preventScroll: true });
});
function renderReaderHeading(row, title) {
    $('#inspect-title').textContent = title;
    $('#inspect-origin').textContent = row.pattern;
    renderSourceLinks(readerSourceLinks, row);
}
async function readDocument(path = null) {
    if (!readerTarget)
        return;
    readerTarget.body?.abort();
    readerTarget.body = new AbortController();
    const { key, run, row, body: { signal } } = readerTarget;
    const target = $('#document-body'), title = documentTitle(row);
    readerStatus.classList.remove('error');
    readerStatus.textContent = locale === 'ja' ? `${title}を読み込んでいます…` : `Loading ${title}…`;
    target.setAttribute('aria-busy', 'true');
    for (const button of target.querySelectorAll('button')) {
        if (!readerDisabled.has(button))
            readerDisabled.set(button, button.disabled);
        button.disabled = readerContent?.key !== key || readerDisabled.get(button);
    }
    if (!readerContent) {
        renderReaderHeading(row, title);
        target.textContent = t('loadingRead');
    }
    try {
        const url = path ?? `api/read/${run.dataset}/${row.corpus_sentence_ordinal}/${row.span.start}/${row.span.end}/document`;
        const response = await fetch(serviceURL(url), { signal });
        if (!response.ok)
            throw new Error(`HTTP ${response.status}`);
        const html = await response.text();
        if (signal.aborted)
            return;
        const parsed = new DOMParser().parseFromString(html, 'text/html');
        parsed.querySelectorAll('script,style').forEach(element => element.remove());
        await localizeReader(parsed.body);
        if (signal.aborted)
            return;
        const header = parsed.body.querySelector('header');
        header?.querySelector('h1,h2,h3')?.remove();
        header?.querySelector('.reading-source')?.remove();
        target.replaceChildren(...parsed.body.childNodes);
        if (readerContent && readerContent.row !== row)
            renderReaderHeading(row, title);
        readerContent = { key, row };
        renderReaderMetadata(row);
        readerStatus.replaceChildren();
        for (const button of target.querySelectorAll('[hx-get]')) {
            const href = button.getAttribute('hx-get');
            button.removeAttribute('hx-get');
            button.addEventListener('click', event => { if (readerTarget?.key !== key) {
                event.preventDefault();
                return;
            } void readDocument(href); });
        }
    }
    catch (error) {
        if (signal.aborted)
            return;
        readerStatus.classList.add('error');
        readerStatus.textContent = (locale === 'ja' ? `${title}を読み込めませんでした。` : `Could not load ${title}. `) + errorMessage(error) + (readerContent ? (locale === 'ja' ? ' 前の原文を表示しています。' : ' Previous text remains visible. ') : ' ');
        if (!readerContent)
            target.replaceChildren();
        const retry = document.createElement('button');
        retry.type = 'button';
        retry.dataset.readRetry = '';
        retry.textContent = locale === 'ja' ? '原文を再読み込み' : 'Retry reading';
        retry.addEventListener('click', () => readDocument(path));
        readerStatus.append(retry);
    }
    finally {
        if (!signal.aborted)
            target.setAttribute('aria-busy', 'false');
    }
}
const siteHelp = $('#site-help');
$('[data-site-help-open]').addEventListener('click', event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey)
        return;
    event.preventDefault();
    siteHelp.showModal();
    void localizeReader(siteHelp).catch(() => { });
});
siteHelp.addEventListener('click', event => {
    const link = event.target.closest('a[href^="#"]');
    if (!link)
        return;
    event.preventDefault();
    const heading = document.getElementById(link.hash.slice(1));
    if (heading) {
        heading.tabIndex = -1;
        heading.focus({ preventScroll: true });
        heading.scrollIntoView();
    }
});
async function localizeReader(root) {
    let dict, requested;
    do {
        requested = locale;
        dict = await readerLabels(requested);
    } while (requested !== locale);
    const text = (node, key) => {
        const template = dict[key ?? ''];
        if (!template)
            return null;
        let args = {};
        try {
            args = JSON.parse(node.dataset.i18nArgs ?? '{}');
        }
        catch { }
        return template.replace(/\{(\w+)\}/g, (slot, name) => args[name] ?? slot);
    };
    for (const node of root.querySelectorAll('[data-i18n],[data-i18n-title],[data-i18n-aria-label]')) {
        const content = text(node, node.dataset.i18n), title = text(node, node.dataset.i18nTitle), label = text(node, node.dataset.i18nAriaLabel);
        if (content !== null)
            node.textContent = content;
        if (title !== null)
            node.title = title;
        if (label !== null)
            node.setAttribute('aria-label', label);
    }
}
function downloadQuestion(question, filename) {
    const url = URL.createObjectURL(new Blob([JSON.stringify(question, null, 2)], { type: 'application/json' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = filename;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
}
function questionFields({ dataset, analysis, where: _where, ...query }) {
    return {
        ...query, corpus: dataset, analysis: analysis ?? config.datasets[dataset].analysis_identity ?? '',
        ...(documentSections.size && state.current ? { attempt: state.current.id } : {}),
        ...controls.entries(),
        ...(keptPresentation !== null ? { presentation: keptPresentation } : {}),
    };
}
function questionDocument() {
    const draft = draftRecipe();
    return {
        format: 'lingrep.question/v1', question: '', ...questionFields(draft),
        evidence: selection().target?.id ?? '', view: JSON.stringify(routes.view),
        sections: JSON.stringify([...sectionLinks().values()]), where: draft.where,
    };
}
function questionOpenParams(doc) {
    questionSettings(new URLSearchParams(Object.entries(doc).map(([key, value]) => [key, String(value)])));
    const links = parseSections(typeof doc.sections === 'string' ? doc.sections : null);
    const dataset = Object.entries(config.datasets).find(([, value]) => value.analysis_identity === doc.analysis)?.[0] ?? (doc.corpus || $('#corpus').value || Object.keys(config.datasets)[0]);
    const { question: _question, ...settings } = doc;
    return new URLSearchParams({ ...settings, corpus: dataset, fresh: '1', run: doc.evidence || links.length ? '0' : '1' });
}
function openQuestion(doc) {
    const url = new URL(location.href);
    url.hash = questionOpenParams(doc).toString();
    window.open(url.href, '_blank', 'noopener');
}
$('#remix').addEventListener('click', () => openQuestion(questionDocument()));
$('#save-question').addEventListener('click', () => downloadQuestion(questionFile(questionDocument()), 'question.lingview.json'));
$('#open-question').addEventListener('change', async (event) => { try {
    const file = event.target.files?.[0];
    if (!file)
        return;
    if (file.size > 256 * 1024)
        throw new Error('Question documents may contain up to 256 KiB.');
    const doc = savedQuestion(JSON.parse(await file.text()));
    openQuestion(doc);
}
catch (error) {
    $('#error').hidden = false;
    $('#error').textContent = errorMessage(error);
} });
const testBuilder = document.createElement('section');
testBuilder.className = 'test-builder';
testBuilder.hidden = true;
testBuilder.innerHTML = '<ol></ol><p><code id="pattern-preview"></code></p><div class="test-builder-actions"><button type="button" id="use-pattern"></button><button type="button" id="clear-pattern"></button></div>';
$('.attribute-actions').after(testBuilder);
function renderComposer() {
    if (!inspecting)
        return;
    const { data: tokenData, tokenIndex, attributeKey, attributeMember } = inspecting;
    $('#attribute-remix').disabled = attributeMember === undefined || conditions.some(condition => condition.tokenIndex === tokenIndex && condition.key === attributeKey && condition.value === attributeMember);
    testBuilder.hidden = !conditions.length;
    if (!conditions.length)
        return;
    $('ol', testBuilder).innerHTML = conditions.map((condition, index) => `<li><span>${escape(tokenData.tokens[condition.tokenIndex] ? surfaceOf(tokenData.tokens[condition.tokenIndex]) : '')} · <code>${escape(condition.key)}=${escape(condition.value)}</code></span> <button type="button" data-remove-condition="${index}" aria-label="${escape((locale === 'ja' ? '条件を削除: ' : 'Remove condition: ') + condition.key + '=' + condition.value)}">${locale === 'ja' ? '削除' : 'Remove'}</button></li>`).join('');
    $('#pattern-preview').textContent = patternSource(conditions);
    $('#use-pattern').textContent = locale === 'ja' ? 'このパターンで検索' : 'Search this pattern';
    $('#clear-pattern').textContent = locale === 'ja' ? '条件を消去' : 'Clear conditions';
}
$('#attribute-remix').addEventListener('click', () => {
    if (!inspecting)
        return;
    const { tokenIndex, attributeKey: key, attributeMember: value } = inspecting;
    if (value === undefined)
        return;
    conditions = addCondition(conditions, { tokenIndex, key, value });
    renderComposer();
});
testBuilder.addEventListener('click', event => {
    const button = event.target.closest('[data-remove-condition]');
    if (!button)
        return;
    const removed = Number(button.dataset.removeCondition);
    conditions = conditions.filter((_, index) => index !== removed);
    renderComposer();
});
$('#clear-pattern').addEventListener('click', () => { conditions = []; renderComposer(); });
$('#use-pattern').addEventListener('click', () => {
    if (!inspecting || !conditions.length)
        return;
    const run = inspecting.run, recipe = recipeFor(run);
    draftOverlaps = recipe.overlaps;
    vectorsExpectation = recipe.vectors_blake3;
    analysisExpectation = run.contract_run?.analysis_identity ?? null;
    const origin = { parent: run.id, view: hitLocation(concordanceFor(run), inspecting.row, 'example'), label: `${documentTitle(inspecting.row)} · ${inspecting.row.surface}` };
    setSource(patternSource(conditions));
    $('#corpus').value = run.dataset;
    controls.restore(new URLSearchParams({ ...controls.entries(), metadata: '{}', raw: run.where }));
    updateCorpus();
    updateDraft();
    const pending = search(undefined, origin), navigation = routes.signal;
    void pending.then(() => { const current = state.current; if (!navigation.aborted && current && savedManifest.get(current.id)?.origin === origin) {
        routes.show(defaultView(), current);
        window.history.pushState(null, '', hrefFor(current, routes.view));
        updateDraft();
        const panel = panels.get(current.id);
        panel?.scrollIntoView({ block: 'start' });
        panel?.querySelector('.section-origin a')?.focus({ preventScroll: true });
    } });
});
$('#timeline').addEventListener('input', event => {
    if (session.activeId || !state.recorded.length)
        return;
    const index = event.currentTarget.valueAsNumber;
    state.seek(index);
    updateResults();
});
const readingOptions = $('#reading-options');
function fitReadingOptions() { readingOptions.open = !compactLayout.matches; }
compactLayout.addEventListener('change', fitReadingOptions);
fitReadingOptions();
readingOptions.addEventListener('keydown', event => {
    if (event.target instanceof HTMLInputElement && event.key === 'Enter' && !event.ctrlKey && !event.metaKey && !event.altKey)
        event.preventDefault();
});
$('#query-form').addEventListener('submit', search);
$('#source').addEventListener('input', () => {
    $('#source').removeAttribute('aria-invalid');
    updateDraft();
});
$('#source').addEventListener('pattern:invalid', draftFeedback);
$('#source').addEventListener('pattern:valid', draftFeedback);
$('#corpus').addEventListener('change', () => { analysisExpectation = null; updateCorpus(); updateDraft(); void patternEditor?.then(editor => editor?.recheck($('#source'))); });
$('#format-source').addEventListener('click', () => { void patternEditor?.then(editor => editor?.formatCurrent($('#source'))); });
$('#behavior').addEventListener('change', () => { updateDraft(); updateResults(); });
$('#cancel').addEventListener('click', async () => {
    if (restoreController) {
        restoreController.abort();
        return;
    }
    if (state.replaying) {
        state.stopReplay();
        updateResults();
        return;
    }
    if (session.activeId) {
        $('#cancel').disabled = true;
        try {
            await session.cancel();
        }
        catch (error) {
            $('#error').hidden = false;
            $('#error').textContent = errorMessage(error);
        }
        finally {
            $('#cancel').disabled = false;
        }
    }
});
$('#retry').addEventListener('click', search);
$('#language').addEventListener('click', () => { locale = locale === 'en' ? 'ja' : 'en'; try {
    localStorage.setItem(LOCALE_KEY, locale);
}
catch { } translate(); });
$('#edit-source').addEventListener('click', () => {
    if (menuDefinitions().length) {
        if (definitionMenu.hidden)
            openDefinitionMenu();
        else
            closeDefinitionMenu();
        return;
    }
    openSourceEditor();
});
$('#toggle-source').addEventListener('click', () => {
    closeDefinitionMenu(false);
    openSourceEditor();
});
function openSourceEditor() {
    showSourceEditor(!!$('#source-editor').hidden);
    draftFeedback();
    if ($('#source-editor').hidden)
        return;
    const input = $('#source'), at = definitionOffset(input.value, $('#source-label').textContent ?? '');
    focusSource(at < 0 ? null : at);
    if (at < 0)
        return;
    const line = parseFloat(getComputedStyle(input).lineHeight) || 20;
    input.scrollTop = Math.max(0, (input.value.slice(0, at).split('\n').length - 2) * line);
}
const definitionMenu = $('#definition-menu');
function menuDefinitions() {
    if (!config)
        return [];
    const source = $('#source').value, run = state.current;
    if (source === config.source)
        return config.definitions ?? [];
    return run?.source === source && !recipeFor(run).pattern ? run.definitions.map(name => ({ name, count_only: false })) : [];
}
definitionMenu.addEventListener('input', event => {
    const input = event.target.closest('.definition-filter');
    if (!input)
        return;
    for (const item of definitionMenu.querySelectorAll('li'))
        item.hidden = !item.textContent.includes(input.value.trim());
});
function renderDefinitionMenu() {
    const definitions = menuDefinitions(), chosen = activeLimit()?.pattern ?? null, corpus = $('#corpus').value, source = $('#source').value;
    const counted = definitions.filter(definition => definition.count_only), ja = locale === 'ja';
    const table = (name) => frequencyPairs?.find(pair => pair.corpus === corpus && pair.source === source && pair.patterns.some(item => item.name === name));
    const item = (definition) => {
        const pair = definition.count_only ? table(definition.name) : undefined;
        if (pair)
            return `<li><a href="frequencies#${escape(new URLSearchParams({ corpus, catalog: pair.catalog, pattern: definition.name }).toString())}">${escape(definition.name)}</a> <span class="definition-note">${ja ? '頻度表で開く' : 'opens in Frequencies'}</span></li>`;
        return `<li><button type="button" data-definition="${escape(definition.name)}" aria-pressed="${definition.name === chosen}">${escape(definition.name)}</button>${definition.count_only ? ` <span class="definition-note">${ja ? '用例が多く、検索が途中で止まることがあります' : 'may stop: too many matches to keep'}</span>` : ''}</li>`;
    };
    const filterLabel = ja ? '定義を絞り込む' : 'Filter definitions';
    const filter = definitions.length > 12 ? `<input type="search" class="definition-filter" aria-label="${filterLabel}" placeholder="${filterLabel}">` : '';
    const actions = `<p class="definition-actions">${counted.length ? '' : `<button type="button" data-definition="" aria-pressed="${chosen === null}">${ja ? 'すべての定義を検索' : 'Search every definition'}</button>`}<button type="button" data-edit-source>${ja ? 'パターンのソースを編集' : 'Edit the pattern source'}</button></p>`;
    const markup = `<h2 id="definition-menu-title">${ja ? '検索可能な定義' : 'Searchable definitions'} (${count(definitions.length - counted.length)})</h2>${filter}${actions}<ul>${definitions.filter(definition => !definition.count_only).map(item).join('')}</ul>${counted.length ? `<h3>${ja ? '頻度表のみ' : 'Counts only (see Frequencies)'}</h3><p>${ja ? '語ごとの件数を数える定義です。用例を一覧するには数が多すぎます。' : 'These definitions count words; they have too many matches to list.'}</p><ul>${counted.map(item).join('')}</ul>` : ''}`;
    definitionMenu.setAttribute('aria-labelledby', 'definition-menu-title');
    if (renderSignatures.get(definitionMenu) === markup)
        return;
    const previousFilter = definitionMenu.querySelector('.definition-filter');
    const focused = definitionMenu.contains(document.activeElement) ? document.activeElement : null;
    definitionMenu.innerHTML = markup;
    renderSignatures.set(definitionMenu, markup);
    const currentFilter = definitionMenu.querySelector('.definition-filter');
    if (previousFilter && currentFilter) {
        currentFilter.value = previousFilter.value;
        currentFilter.dispatchEvent(new Event('input', { bubbles: true }));
        if (focused === previousFilter) {
            currentFilter.focus({ preventScroll: true });
            return;
        }
    }
    if (focused)
        [...definitionMenu.querySelectorAll('button,a')].find(control => control.textContent === focused.textContent)?.focus({ preventScroll: true });
}
function openDefinitionMenu() {
    showSourceEditor(false);
    definitionMenu.hidden = false;
    $('#edit-source').setAttribute('aria-expanded', 'true');
    renderDefinitionMenu();
    if (frequencyPairs === undefined)
        void loadFrequencyPairs().then(() => { if (!definitionMenu.hidden)
            renderDefinitionMenu(); });
    (definitionMenu.querySelector('.definition-filter') ?? definitionMenu.querySelector('[aria-pressed=true]') ?? definitionMenu.querySelector('button,a'))?.focus({ preventScroll: true });
}
function closeDefinitionMenu(focus = true) { definitionMenu.hidden = true; $('#edit-source').setAttribute('aria-expanded', 'false'); if (focus)
    $('#edit-source').focus(); }
definitionMenu.addEventListener('keydown', event => { if (event.key === 'Escape') {
    event.preventDefault();
    event.stopPropagation();
    closeDefinitionMenu();
} });
definitionMenu.addEventListener('click', event => {
    const target = event.target;
    if (target.closest('[data-edit-source]')) {
        closeDefinitionMenu(false);
        openSourceEditor();
        return;
    }
    const button = target.closest('[data-definition]');
    if (!button)
        return;
    const pattern = button.dataset.definition || null, source = $('#source').value;
    searchLimit = { source, pattern, document: activeLimit()?.document ?? null };
    if (pattern)
        preferredPattern = pattern;
    closeDefinitionMenu();
    updateDraft();
    void search();
});
tokenRibbon.addEventListener('click', event => {
    const button = event.target.closest('[data-token]');
    if (!button || !inspecting)
        return;
    const index = Number(button.dataset.token);
    if (index !== inspecting.tokenIndex) {
        tokenRibbon.children[inspecting.tokenIndex].setAttribute('aria-pressed', 'false');
        button.setAttribute('aria-pressed', 'true');
        inspecting.tokenIndex = index;
        renderTokenDetails();
    }
    $('#token-attributes>details').open = true;
});
$('#token-attributes').addEventListener('click', event => {
    const button = event.target.closest('[data-attribute]');
    if (!button || !inspecting)
        return;
    inspecting.attributeKey = button.dataset.attribute;
    inspecting.attributeMember = button.dataset.member;
    const group = button.closest('.attribute-all') ? '.attribute-all' : '.attribute-basics';
    renderTokenDetails();
    $('#token-attributes').querySelector(`${group} [aria-pressed="true"]`)?.focus({ preventScroll: true });
});
$('#replay').addEventListener('click', () => { if (!session.activeId)
    void state.play(updateResults); });
document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && readerPanel.open) {
        readerPanel.close();
        event.preventDefault();
    }
    else if (event.key === 'Escape' && !event.defaultPrevented && inspecting && (tokenLab.contains(document.activeElement) || !document.activeElement?.closest('input,textarea,select,[contenteditable]:not([contenteditable=false]),dialog'))) {
        event.preventDefault();
        const close = $('#close-token');
        close.focus({ preventScroll: true });
        close.click();
    }
    if (!event.isComposing && (event.ctrlKey || event.metaKey || event.altKey) && event.key === 'Enter') {
        event.preventDefault();
        search();
    }
});
function selection() {
    const behavior = $('#behavior').value;
    return resultSelection(state, behavior, routes.evidence, inspecting?.run ?? null);
}
function concordanceFor(run, position) {
    const reading = resultView(run.id), pattern = reading.pattern ?? run.definitions[0] ?? '', documents = documentView(run, pattern);
    const fields = positionFields(position ?? documents.position(resultLayout(run)));
    return {
        kind: 'concordance', ...fields, pattern, scopeDocument: fields.layout === 'works' ? null : documents.scopeDocument,
        returnAfter: documents.returnAfter, document: null, filter: reading.filter,
        ...(fields.layout === 'works' && preferredWorkContext !== DEFAULT_WORK_CONTEXT ? { workContext: preferredWorkContext } : {}),
    };
}
function hitLocation(returnTo, row, kind) {
    const example = { kind: 'example', pattern: row.pattern, document: row.document_ordinal, sequence: row.sequence, returnTo };
    return kind === 'example' ? example : { ...example, kind: 'reader', returnTo: example };
}
function linksFor(run) {
    const limit = recipeFor(run);
    const params = { ...controls.entries(), behavior: $('#behavior').value };
    if (limit.pattern)
        params.pattern = limit.pattern;
    if (limit.document != null)
        params.document = limit.document;
    if (controls.where() !== run.where) {
        params.metadata = '{}';
        params.raw = run.where;
    }
    for (const [key, value] of Object.entries({ metadata: '{}', raw: '', context: 12, lines: 20, behavior: 'keep' }))
        if (String(params[key]) === String(value))
            delete params[key];
    return viewLinks(params, run.id);
}
function hrefFor(run, view) {
    return linksFor(run)(view);
}
async function readRun(identifier, signal) {
    const run = parseSnapshot(await request(`api/questions/runs/${encodeURIComponent(identifier)}`, { signal }));
    if (!Object.hasOwn(config.datasets, run.dataset) || run.contract_run && config.datasets[run.dataset].analysis_identity != null && config.datasets[run.dataset].analysis_identity !== run.contract_run.analysis_identity)
        throw new Error('The corpus for this saved question is unavailable.');
    return run;
}
function restoreDraft(run, params) {
    fillQuestion(params, run);
    const corpus = params.get('corpus');
    if (!Object.hasOwn(config.datasets, corpus))
        throw new Error('The corpus for this question is not registered.');
    const recipe = recipeFor(run);
    analysisExpectation = expectedAnalysis(params, run);
    vectorsExpectation = params.get('vectors_blake3') ?? recipe.vectors_blake3;
    draftOverlaps = overlapOverride(params.get('overlaps') ?? undefined) ?? recipe.overlaps;
    $('#corpus').value = corpus;
    setSource(params.get('source'));
    controls.restore(params);
    if (controls.where() === run.where)
        resultView(run.id).scope ??= scopeLabels(run.where);
}
function inspectedHit(run, target) {
    return inspecting?.run.id === run.id && matchesHit(inspecting.row, target) ? inspecting.row : undefined;
}
async function applyView(run, target, pin, navigation) {
    if (run.phase === 'complete' && target.pattern && !run.definitions.includes(target.pattern) && !Object.hasOwn(run.counts, target.pattern))
        throw new Error('This pattern is not part of the saved question.');
    routes.show(target, pin ? run : null);
    const { context, layout, position } = resolvePosition(target, resultLayout(run), entryShown(run));
    const changedLayout = layout !== resultLayout(run);
    const reading = resultView(run.id);
    reading.layout = layout;
    if (layout === 'works')
        preferredWorkContext = context.workContext ?? DEFAULT_WORK_CONTEXT;
    if (target.kind !== 'reader' && readerPanel.open)
        readerPanel.close();
    if (target.kind === 'reader' && target.returnTo.kind === 'example') {
        const origin = target.returnTo;
        if (!inspectedHit(run, origin)) {
            await applyView(run, origin, pin, navigation);
            if (navigation.aborted)
                return;
            routes.show(target);
        }
        const row = inspectedHit(run, target) ?? await documentView(run, target.pattern).lookup(target, 'reader', navigation);
        if (navigation.aborted)
            return;
        if (!row)
            throw new Error('This saved location has no match. Choose another document.');
        routes.resolveHit(target, row.sequence, inspecting?.row.sequence);
        await openReader(run, row);
        updateDraft();
        return;
    }
    const open = target.kind === 'concordance' ? undefined : inspectedHit(run, target);
    if (!changedLayout && target.kind !== 'concordance' && open) {
        $('#close-inspector').setAttribute('href', hrefFor(run, target.kind === 'reader' ? target.returnTo : target));
        if (target.kind === 'reader')
            await openReader(run, open);
        updateDraft();
        return;
    }
    const returnFocus = target.kind === 'concordance' && inspecting?.run.id === run.id && tokenLab.contains(document.activeElement) ? inspecting.row.sequence : null;
    inspectionFailure = null;
    if (target.kind === 'concordance' || inspecting?.run.id !== run.id) {
        tokenLab.hidden = true;
        inspecting = null;
        dependencies.clear();
    }
    const pattern = selectPattern(run, preferredPattern, target.pattern);
    const documents = documentView(run, pattern), scope = context.scopeDocument ?? null;
    const paged = run.phase === 'complete' && !(entryShown(run) && layout === 'works');
    const pending = documents.restorePosition(paged ? position : null, context, controls.state.lines, refreshResultPage);
    const work = paged && layout === 'works' ? documents.work : null;
    if (work && target.kind === 'concordance' && returnFocus === null)
        work.pinned = null;
    updateResults();
    const panel = panels.get(run.id);
    if (!panel)
        return;
    if (pending && !await pending)
        return;
    if (navigation.aborted)
        return;
    if (returnFocus != null && document.activeElement === document.body)
        (panel.querySelector(`[data-sequence="${returnFocus}"]`) ?? $('#results')).focus({ preventScroll: true });
    if (target.kind !== 'concordance') {
        const projection = work ? 'work' : 'reader';
        const inspected = inspectedHit(run, target);
        let row = documents.cachedHit(run, target, projection, inspected);
        if (!row && run.phase !== 'complete') {
            routes.defer(navigation, run.id, target);
            return;
        }
        row ??= await documents.lookup(target, projection, navigation);
        if (navigation.aborted)
            return;
        if (!row)
            throw new Error('This saved location has no match. Choose another document.');
        const entryRow = entryShown(run) && entryLines.lines[entryLines.at].sentence === row.corpus_sentence_ordinal ? panel.querySelector(`[data-entry-line="${entryLines.at}"]`) : null;
        let link = entryRow ?? panel.querySelector(`[data-sequence="${row.sequence}"]`);
        if (!link && work) {
            work.pinned = row;
            renderLines(panel, run);
            link = panel.querySelector(`[data-sequence="${row.sequence}"]`);
        }
        else if (!link) {
            reading.filter = '';
            if (paged && position.kind === 'sorted')
                renderLines(panel, run);
            else
                await loadDocumentPage(panel, documents, { document: scope == null ? null : row.document_ordinal, after: row.sequence - 1, scopeDocument: scope });
            link = panel.querySelector(`[data-sequence="${row.sequence}"]`);
        }
        if (navigation.aborted || !link)
            return;
        routes.resolveHit(target, row.sequence);
        await inspect(run, row, link, navigation);
        if (navigation.aborted)
            return;
        if (target.kind === 'reader')
            await openReader(run, row);
    }
    updateDraft();
}
async function navigateView(href, preserveDraft = false, historyMode = 'push', navigation = routes.begin()) {
    state.stopReplay();
    try {
        const url = new URL(href, location.href), params = new URLSearchParams(url.hash.slice(1)), identifier = params.get('evidence');
        if (!identifier)
            throw new Error('This link has no saved question.');
        const target = parseView(params.get('view'));
        const run = [routes.evidence, state.current, state.previous, state.completed, inspecting?.run, documentSections.get(identifier)].find(run => run?.id === identifier) ?? await readRun(identifier, navigation);
        if (navigation.aborted)
            return;
        if (!preserveDraft) {
            resolveCatalog(params, servedCatalog());
            restoreDraft(run, params);
            restoreLimit(params);
            updateCorpus();
        }
        if (historyMode !== 'none')
            window.history[historyMode === 'push' ? 'pushState' : 'replaceState'](null, '', url.href);
        await applyView(run, target, true, navigation);
    }
    catch (error) {
        if (navigation.aborted)
            return;
        $('#error').hidden = false;
        $('#error').textContent = errorMessage(error);
    }
}
document.addEventListener('click', event => {
    if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)
        return;
    const link = event.target?.closest('a[data-view]');
    if (link?.getAttribute('aria-disabled') === 'true') {
        event.preventDefault();
        return;
    }
    if (!link?.hasAttribute('href'))
        return;
    const url = new URL(link.href);
    if (url.origin !== location.origin || url.pathname !== location.pathname)
        return;
    event.preventDefault();
    const pending = navigateView(link.href, true), navigation = routes.signal;
    void pending.then(() => {
        if (!navigation.aborted && link.hasAttribute('data-section-origin') && inspecting) {
            const panel = panels.get(inspecting.run.id);
            const row = panel?.querySelector(`[data-sequence="${inspecting.row.sequence}"]`);
            row?.scrollIntoView({ block: 'center' });
            row?.focus({ preventScroll: true });
        }
        if (!navigation.aborted && link.hasAttribute('data-work-page')) {
            const panel = link.closest('.result-panel'), first = panel?.querySelector('.work-excerpts a[href]');
            panel?.querySelector('.result-modes')?.scrollIntoView({ block: 'start' });
            first?.focus({ preventScroll: true });
        }
    });
});
for (const skip of document.querySelectorAll('a.skip'))
    skip.addEventListener('click', event => {
        const target = document.getElementById(skip.hash.slice(1));
        if (!target)
            return;
        event.preventDefault();
        target.focus({ preventScroll: true });
        target.scrollIntoView({ block: 'start' });
    });
window.addEventListener('popstate', () => {
    const hash = location.hash.slice(1);
    if (!hash.includes('='))
        return;
    if (new URLSearchParams(hash).has('evidence'))
        void navigateView(location.href, false, 'none');
    else
        location.reload();
});
async function init() {
    config = await request('api/questions/config');
    const seed = document.querySelector('#question-seed');
    const open = new URLSearchParams(location.hash.slice(1)).get('open-question');
    const seeded = (hash) => seedParams(seed ? JSON.parse(seed.textContent ?? 'null') : null, hash);
    let params;
    if (open === null)
        params = seeded(location.hash);
    else
        try {
            params = questionOpenParams(savedQuestion(JSON.parse(open)));
        }
        catch (error) {
            const ja = locale === 'ja';
            const reason = error instanceof SyntaxError ? (ja ? 'この問いのリンクは不完全です。' : 'This question link is incomplete.') : errorMessage(error);
            params = seeded('');
            params.set('notice', `${reason}${ja ? '既定の問いを表示しています。' : ' The default question is shown instead.'}`);
        }
    preferredPattern = params.get('focus') ?? '';
    changedCatalog = resolveCatalog(params, servedCatalog()).changed;
    keptPresentation = params.get('presentation');
    $('#catalog-notice').hidden = changedCatalog === null;
    const initialView = preferredPattern && !params.has('view')
        ? { ...defaultView(), pattern: preferredPattern }
        : parseView(params.get('view'));
    routes.show(initialView);
    const seededQuestion = !!seed && !params.has('evidence') && !params.has('attempt') && !params.has('sections');
    if (params.get('fresh') === '1')
        for (const name of ['run', 'completed', 'replay', 'sections'])
            saveSession(`ling-questions-${name}`, null);
    $('#corpus').innerHTML = Object.entries(config.datasets).map(([key, dataset]) => `<option value="${escape(key)}">${escape(dataset.label)}</option>`).join('');
    const saved = params.get('sections') ?? (params.get('fresh') === '1' || seededQuestion ? null : readSession('ling-questions-sections'));
    savedManifest = indexSections(parseSections(saved));
    const recipe = savedManifest.get(params.get('evidence') ?? '')?.recipe;
    const addressed = params.get('attempt') ?? params.get('evidence');
    const link = savedManifest.get(addressed ?? '');
    if (link && !link.recipe) {
        const recovered = recipeFromAddress(params, Object.keys(config.datasets)[0], link.id);
        if (recovered)
            savedManifest.set(link.id, { ...link, recipe: recovered });
    }
    if (recipe) {
        fillQuestion(params, recipe);
        if (!params.has('analysis') && params.get('corpus') === recipe.dataset)
            params.set('analysis', recipe.analysis ?? '');
        if (recipe.vectors_blake3 && !params.has('vectors_blake3'))
            params.set('vectors_blake3', recipe.vectors_blake3);
        if (recipe.overlaps && !params.has('overlaps'))
            params.set('overlaps', recipe.overlaps);
    }
    const corpus = params.get('corpus') ?? Object.keys(config.datasets)[0];
    if (!corpus || !Object.hasOwn(config.datasets, corpus))
        throw new Error('The corpus for this question is not registered.');
    $('#corpus').value = corpus;
    analysisExpectation = params.get('analysis') || null;
    vectorsExpectation = params.get('vectors_blake3') ?? undefined;
    draftOverlaps = overlapOverride(params.get('overlaps') ?? undefined);
    setSource(params.get('source') ?? config.source);
    controls = initQuestion(config, { changed: updateDraft, viewChanged: readingChanged, search: () => search(), getLocale: () => locale }, params);
    if (['keep', 'live', 'compare'].includes(params.get('behavior') ?? ''))
        $('#behavior').value = params.get('behavior');
    const explicit = params.get('evidence'), attemptId = params.get('attempt') ?? (!explicit && !seededQuestion ? readSession('ling-questions-run') : null), completedId = params.get('completed') ?? (!explicit && !seededQuestion ? readSession('ling-questions-completed') : null);
    const ids = [...new Set([explicit, attemptId, completedId].filter((id) => !!id))];
    let expired = false;
    const loaded = new Map();
    for (const id of ids) {
        try {
            loaded.set(id, await readRun(id));
        }
        catch (error) {
            const expiry = expiredSearch(error);
            expired ||= expiry;
            unavailableSearches.set(id, { expired: expiry, message: errorMessage(error) });
            if (!savedManifest.has(id)) {
                const recovered = recipeFromAddress(params, corpus, id, { where: controls.where(), attempt: attemptId });
                savedManifest.set(id, { id, origin: null, recipe: recovered });
            }
        }
    }
    const restored = restoreSearch(loaded, { explicit, attemptId, completedId });
    const { evidence } = restored;
    const initial = restored.state.current;
    if (initial) {
        const limit = addressLimit(params);
        if (!savedRecipe(initial.id) && (limit.pattern || limit.document != null)
            && (addressed === initial.id || params.get('source') === initial.source)) {
            resultView(initial.id).recipe = { ...recipeFor(initial), ...limit };
        }
        restoreDraft(initial, params);
    }
    state.restore(restored.state, readSession('ling-questions-replay'));
    if (initial) {
        if (savedManifest.size > 1)
            documentSections.set(initial.id, initial);
        if (initial.phase === 'running')
            connect(initial);
    }
    const follow = params.get('follow') === '1' || !explicit;
    routes.show(routes.view, follow ? null : evidence);
    for (const link of savedManifest.values()) {
        const run = loaded.get(link.id);
        if (run && savedManifest.size > 1)
            documentSections.set(link.id, run);
    }
    const navigation = routes.begin();
    await loadSavedSections(recovery().load);
    storeSections(sectionLinks());
    restoreLimit(params);
    translate();
    renderSavedSearches();
    if (params.get('notice')) {
        $('#error').hidden = false;
        $('#error').textContent = params.get('notice');
    }
    const returnHref = frequencyReturn(params.get('return'));
    if (returnHref) {
        $('#frequency-return').href = returnHref;
        $('#frequency-return').hidden = false;
    }
    const occurrence = parseOccurrence(params.get('occurrence')), entry = parseEntryLines(params.get('entry'));
    if (occurrence && entry)
        entryLines = { ...entry, pattern: occurrence.pattern, analysis: occurrence.analysis, fingerprint: occurrence.fingerprint };
    window.__probe = { get state() { return state.snapshot; }, get recorded() { return Array.from({ length: state.recorded.length }, (_, i) => state.recorded.at(i)); }, get controls() { return controls; }, get view() { return routes.view; }, search, questionDocument };
    if (navigation.aborted)
        return;
    const current = state.current;
    if (current) {
        const { run, view } = restoredView(current, evidence, follow, initialView);
        try {
            await applyView(run, view, !follow, navigation);
        }
        catch (error) {
            if (navigation.aborted)
                return;
            $('#error').hidden = false;
            $('#error').textContent = errorMessage(error);
            return;
        }
        if (navigation.aborted)
            return;
    }
    if (changedCatalog === null && !expired && !recovery().missing.length && params.get('run') === '1' && (!current || !sameQueryInputs(draftRecipe(), recipeFor(current)))) {
        await search(undefined, undefined, occurrence ?? (current ? defaultView() : initialView));
    }
    else if (occurrence && current?.phase === 'complete')
        await openOccurrence(current, occurrence);
}
init().catch(error => { $('#status').textContent = errorMessage(error); $('#run').disabled = true; $('#retry').hidden = true; });
