import { serviceURL, ServiceError, expiredSearch, workbenchLinkRequest, workbenchHref } from './service.js';
import { parseSections, restoreSections, searchRequest, recipeFromRun, replayQuestion } from './sections.js';
import { addCondition, patternSource } from './composer.js';
import { expectedAnalysis, defaultView, parseView, locationHash, locationURL, questionFile, savedQuestion, seedParams, catalogParams, resolveCatalog, parseOccurrence, parseEntryLines, frequencyReturn, entryContext } from './location.js';
import { begin, receive, receiveUpdate, visible } from './state.mjs';
import { initQuestion, questionSettings } from './document.js';
import { boundOutside, dependencyView, evidenceWords, matchValues, hasDependencies, annotatedBunsetsu, bunsetsuStarts, dependencyUnits, focusLayout, verticalArcs, headLabel, valueName, tokenDetails as detailsOf } from './dependency.js';
import { overlapOverride, element as $, definitionOffset, errorMessage, runError, runningSnapshot, parseUpdate, parseSnapshot, parseStoredSentence, surfaceOf, textOf, textAround, workExcerpts, attributeMembers, sourceSelection, documentTitle, sourceLinks, metadataValueLink, storedLocale, LOCALE_KEY, overflowingDefinitions, diagnosticText } from './model.js';
const escape = (value) => String(value ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c] ?? c));
const words = (tokens) => textOf(tokens ?? []);
const lineText = (row) => textOf([...(row.left_context ?? []), ...row.tokens, ...(row.right_context ?? [])]);
const count = (value) => Number(value ?? 0).toLocaleString(locale === 'ja' ? 'ja-JP' : 'en-US');
let locale = storedLocale(globalThis.localStorage, navigator.language);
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
const named = (attribute, value) => valueName(config?.value_names, attribute, value, locale);
let controls;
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
function inspectedSourceLinks(row) { return sourceLinks(row, tokenData && inspecting?.row === row ? textAround(tokenData.tokens, row.span.start, row.span.end) : undefined); }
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
function localizeExample() { exampleSteps.setAttribute('aria-label', locale === 'ja' ? '用例' : 'Matches'); tokenSummary.textContent = locale === 'ja' ? 'トークンを調べる' : 'Inspect tokens'; $('[data-example-step="-1"]', exampleSteps).textContent = locale === 'ja' ? '前の用例' : 'Previous match'; $('[data-example-step="1"]', exampleSteps).textContent = locale === 'ja' ? '次の用例' : 'Next match'; if (inspecting)
    renderSourceLinks(tokenSourceLinks, inspecting.row); const activeReader = readerTarget ?? inspecting; if (activeReader) {
    renderSourceLinks(readerSourceLinks, activeReader.row);
    if (readerContentKey === `${activeReader.run.id}:${activeReader.row.corpus_sentence_ordinal}`)
        renderReaderMetadata(activeReader.row);
} }
const readerStatus = document.createElement('p');
readerStatus.className = 'reader-status';
readerStatus.setAttribute('role', 'status');
$('#document-body').before(readerStatus);
let readerContentKey = null;
const readerDisabled = new WeakMap();
let readerTarget = null;
let tokenData = null;
let tokenIndex = 0;
let attributeKey = 'lemma';
let attributeMember;
let analysisExpectation = null;
/** The JSON text of the `presentation` entries of an opened v2 question that the page does not read, saved back with the question. */
let keptPresentation = null;
let vectorsExpectation;
let draftOverlaps;
let configRefresh;
const tokenCache = new Map();
let state = { current: null, completed: null, previous: null };
let stream;
let activeId = null;
let requestEpoch = 0;
let replayEpoch = 0;
let history = [];
let recorded = [];
let inspectionEpoch = 0;
let inspectionFailure = null;
let conditions = [];
let conditionSentence = '';
let inspecting;
const selection = new Map();
const filters = new Map();
const panels = new Map();
const documentSections = new Map();
let savedManifest = [];
let restoreController = null;
const unavailableSearches = new Map();
let loadingSaved = false;
const submittedRecipes = new Map();
const submittedScopes = new Map();
function savedRecipe(id) {
    return submittedRecipes.get(id) ?? savedManifest.find(link => link.id === id)?.recipe;
}
function draftVectors(source) {
    const completed = state.current?.source === source && state.current.phase === 'complete' ? state.current : null;
    if (completed && !completed.contract_run?.vectors_blake3)
        return undefined;
    return vectorsExpectation ?? completed?.contract_run?.vectors_blake3 ?? config.vectors_blake3;
}
function recipeFor(run) {
    return recipeFromRun(run, savedRecipe(run.id), config.datasets[run.dataset]?.analysis_identity ?? undefined);
}
function sectionLinks() {
    const links = savedManifest.map(link => { const live = documentSections.get(link.id); return live ? { ...link, recipe: recipeFor(live.run), origin: live.origin } : link; });
    for (const [id, section] of documentSections)
        if (!links.some(link => link.id === id))
            links.push({ id, origin: section.origin, recipe: recipeFor(section.run) });
    if (!links.length && state.current)
        links.push({ id: state.current.id, origin: null, recipe: recipeFor(state.current) });
    return links;
}
function availableRun(id) { return documentSections.get(id)?.run ?? [state.current, state.completed, state.previous].find(run => run?.id === id) ?? undefined; }
function saveSections() { if (restoreController)
    return; if (!documentSections.size && state.current && savedManifest.every(link => availableRun(link.id)))
    savedManifest = [{ id: state.current.id, origin: null, recipe: recipeFor(state.current) }];
else
    savedManifest = sectionLinks(); try {
    sessionStorage.setItem('ling-questions-sections', JSON.stringify(savedManifest));
}
catch { } renderSavedSearches(); }
function renderSavedSearches() {
    const missing = savedManifest.filter(link => !availableRun(link.id));
    $('#saved-searches').hidden = !missing.length && !restoreController;
    const notice = $('#saved-searches-note');
    notice.textContent = restoreError ?? (restoreController ? (locale === 'ja' ? '保存した検索を順番に実行しています。表示中の用例はそのまま残ります。' : 'Running saved questions in order. Completed results remain visible.') : (locale === 'ja' ? '検索結果の保存期間が終了しました。保存した検索条件と、検索どうしのつながりは残っています。' : 'Results expire with the server session. Saved questions and their relationships are retained.'));
    $('#saved-searches-list').replaceChildren(...missing.map(link => { const item = document.createElement('li'); const recipe = link.recipe; item.textContent = (recipe ? `${config.datasets[recipe.dataset]?.label ?? recipe.dataset} · ${recipe.source}${recipe.where ? ' · ' + recipe.where : ''}` : link.id) + ' · ' + (!recipe ? (locale === 'ja' ? '古い保存形式には検索のソースが含まれていません。' : 'This older saved question does not include its catalog source.') : (unavailableSearches.get(link.id)?.message ?? (locale === 'ja' ? '保存した検索' : 'Saved question'))); return item; }));
    const button = $('#restore-searches');
    button.disabled = !!restoreController || loadingSaved || !missing.some(link => link.recipe) && ![...unavailableSearches.values()].some(value => !value.expired);
    button.textContent = [...unavailableSearches.values()].some(value => !value.expired) ? (locale === 'ja' ? '保存した検索を再読み込み' : 'Retry loading saved questions') : (locale === 'ja' ? '保存した検索を実行' : 'Run saved questions');
}
let restoreError = null;
async function loadSavedSections() {
    loadingSaved = true;
    renderSavedSearches();
    try {
        for (const link of savedManifest) {
            if (availableRun(link.id))
                continue;
            try {
                const run = await readRun(link.id);
                documentSections.set(link.id, { run, origin: link.origin });
                unavailableSearches.delete(link.id);
            }
            catch (error) {
                unavailableSearches.set(link.id, { expired: expiredSearch(error), message: errorMessage(error) });
            }
        }
        const loaded = new Map(documentSections);
        documentSections.clear();
        for (const link of savedManifest) {
            const section = loaded.get(link.id);
            if (section) {
                documentSections.set(link.id, section);
                loaded.delete(link.id);
            }
        }
        for (const [id, section] of loaded)
            documentSections.set(id, section);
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
    const { id } = await post('api/questions/runs', searchRequest(recipe), signal);
    submittedRecipes.set(id, recipe);
    if (signal.aborted) {
        await post(`api/questions/runs/${id}/cancel`);
        throw new Error('Saved-question restore stopped. Run saved questions to continue.');
    }
    state = begin(state, runningSnapshot(id, recipe));
    viewEvidence = null;
    activeId = id;
    render();
    return new Promise((resolve, reject) => {
        const events = new EventSource(serviceURL(`api/questions/runs/${id}/events`));
        stream = events;
        const stop = () => { events.close(); signal.removeEventListener('abort', cancel); if (activeId === id)
            activeId = null; };
        const cancel = () => { stop(); void post(`api/questions/runs/${id}/cancel`).catch(() => { }); if (state.current?.id === id)
            state = { ...state, current: { ...state.current, phase: 'cancelled' } }; reject(new Error('Saved-question restore stopped. Run saved questions to continue.')); };
        signal.addEventListener('abort', cancel, { once: true });
        events.addEventListener('update', event => {
            if (signal.aborted || activeId !== id)
                return;
            try {
                state = receiveUpdate(state, parseUpdate(event.data));
                const run = state.current;
                render();
                if (run.phase === 'running')
                    return;
                stop();
                if (run.phase !== 'complete') {
                    reject(new Error(runError(run, t) ?? 'Saved question did not complete. Run saved questions to retry.'));
                    return;
                }
                documentSections.set(id, { run, origin: link.origin });
                sessionStorage.setItem('ling-questions-completed', id);
                sessionStorage.setItem('ling-questions-run', id);
                resolve(id);
            }
            catch (error) {
                stop();
                void post(`api/questions/runs/${id}/cancel`).catch(() => { });
                reject(error);
            }
        });
        events.onerror = () => { if (activeId === id)
            $('#status').textContent = locale === 'ja' ? '接続を再開しています。表示中の用例はそのまま残ります。' : 'Reconnecting. Completed results remain visible.'; };
    });
}
$('#restore-searches').addEventListener('click', async () => {
    if (restoreController)
        return;
    if ([...unavailableSearches.values()].some(value => !value.expired)) {
        await loadSavedSections();
        render();
        return;
    }
    if (activeId) {
        $('#saved-searches-note').textContent = locale === 'ja' ? '実行中の検索を停止してから再試行してください。' : 'Stop the current run before restoring saved questions.';
        return;
    }
    restoreError = null;
    restoreController = new AbortController();
    ++requestEpoch;
    ++navigationEpoch;
    viewLocation = defaultView();
    render();
    renderSavedSearches();
    try {
        await restoreSections(savedManifest, new Set(savedManifest.filter(link => availableRun(link.id)?.phase === 'complete').map(link => link.id)), link => executeSavedSection(link, restoreController.signal), manifest => {
            savedManifest = manifest;
            unavailableSearches.clear();
            for (const link of manifest) {
                const section = documentSections.get(link.id);
                if (section)
                    section.origin = link.origin;
            }
            try {
                sessionStorage.setItem('ling-questions-sections', JSON.stringify(savedManifest));
            }
            catch { }
            renderSavedSearches();
        });
    }
    catch (error) {
        restoreError = restoreController?.signal.aborted ? (locale === 'ja' ? '保存した検索の実行を停止しました。再実行すると続きから再開します。' : 'Saved-question restore stopped. Run saved questions to continue.') : errorMessage(error);
    }
    finally {
        restoreController = null;
        render();
        renderSavedSearches();
        updateDraft();
    }
});
const documentViews = new Map();
const resultLayouts = new Map();
const DEFAULT_WORK_CONTEXT = 4;
let preferredLayout = 'kwic', preferredWorkContext = DEFAULT_WORK_CONTEXT;
const resultLayout = (run) => resultLayouts.get(run.id) ?? preferredLayout;
const workViews = new WeakMap();
const workRows = new WeakMap();
function workView(page) {
    let view = workViews.get(page);
    if (!view) {
        view = { groups: [], total: null, after: -1, overview: false, start: 0, next: null, previous: null, loading: null, error: null, pinned: null };
        workViews.set(page, view);
    }
    return view;
}
const byWork = (run) => !isReplay && run.phase === 'complete' && resultLayout(run) === 'works';
let isReplay = false;
let viewLocation = defaultView();
let viewEvidence = null;
let navigationEpoch = 0;
let pendingView = null;
let pendingOccurrence = null;
let entryLines = null;
const entryLine = (at) => ({ ...entryLines.lines[at], pattern: entryLines.pattern, analysis: entryLines.analysis, fingerprint: entryLines.fingerprint });
function entryActive() { return !!entryLines && !!inspecting && !tokenLab.hidden && inspecting.row.pattern === entryLines.pattern && inspecting.row.corpus_sentence_ordinal === entryLines.lines[entryLines.at].sentence; }
const entryRuns = new Set();
const entryShown = (run) => !!entryLines && !!run && entryRuns.has(run.id);
let searchLimit = null;
const documentTitles = new Map();
let preferredPattern = '';
// Runs whose shown definition the page chose, so it may move to one that has matches.
const autoChosen = new Set();
function activeLimit() { const source = $('#source').value; return searchLimit && (searchLimit.source === source || !!searchLimit.pattern && definitionOffset(source, searchLimit.pattern) >= 0) && (searchLimit.pattern || searchLimit.document != null) ? searchLimit : null; }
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
async function request(path, options) {
    const response = await fetch(serviceURL(path), options);
    const result = await response.json();
    if (!response.ok)
        throw new ServiceError(response.status, result.error ?? `HTTP ${response.status}`);
    return result;
}
const post = (path, body = {}, signal) => request(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), signal });
function translate() {
    document.documentElement.lang = locale;
    document.title = locale === 'ja' ? '問い · lingrep' : 'Question · lingrep';
    void editorLocale?.(locale);
    localizeExample();
    renderMatchValues();
    renderDependencies();
    if (tokenData && inspecting)
        selectToken(tokenIndex);
    if (readerContentKey)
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
    render(true);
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
let workbenchMinted = null, workbenchShown = '', workbenchTimer;
const analysisLink = $('nav.routes [data-t="incumbentNav"]');
const workbenchBody = () => {
    const params = new URLSearchParams(workbenchLinkRequest($('#source').value, $('#corpus').value, draftOverlaps));
    const clause = controls?.where() || '', document = activeLimit()?.document;
    if (clause || document != null)
        params.set('search_scope', JSON.stringify(document != null ? { document } : { clause }));
    return params.toString();
};
function selectedLink(href) {
    const run = state.current;
    const pattern = activeLimit()?.pattern ?? (run?.source === $('#source').value ? selection.get(run.id) : null);
    return pattern ? href.split('#')[0] + '#' + new URLSearchParams({ pattern }) : href;
}
function mintWorkbenchLink() {
    clearTimeout(workbenchTimer);
    const body = workbenchBody();
    if (workbenchMinted?.body === body)
        return workbenchMinted.href;
    const href = fetch(serviceURL('api/permalink'), { method: 'POST', headers: { 'Content-Type': 'application/x-www-form-urlencoded' }, body }).then(response => response.json()).then(payload => workbenchHref(payload)).catch(() => null);
    const minted = workbenchMinted = { body, href };
    void href.then(value => {
        if (workbenchMinted === minted) {
            if (!value) {
                workbenchMinted = null;
                return;
            }
            analysisLink.href = $('#incumbent').href = selectedLink(value);
            workbenchShown = body;
        }
    });
    return href;
}
function scheduleWorkbenchLink() { clearTimeout(workbenchTimer); workbenchTimer = setTimeout(() => void mintWorkbenchLink(), 250); }
function showLinkError() {
    $('#error').hidden = false;
    $('#error').textContent = locale === 'ja' ? '検索を引き継げませんでした。もう一度お試しください。' : 'Could not open this search in Analysis tools. Try again.';
}
analysisLink.addEventListener('click', event => {
    if (event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || workbenchShown === workbenchBody())
        return;
    event.preventDefault();
    void mintWorkbenchLink().then(href => href ? location.assign(selectedLink(href)) : showLinkError());
});
$('#incumbent').addEventListener('click', event => {
    if (workbenchShown === workbenchBody() || event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey)
        return;
    event.preventDefault();
    const tab = window.open('about:blank', '_blank');
    if (tab)
        tab.opener = null;
    void mintWorkbenchLink().then(href => { if (!href) {
        tab?.close();
        showLinkError();
    }
    else if (tab)
        tab.location.href = selectedLink(href); });
});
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
function updateDraft(commit = true) {
    const source = $('#source').value;
    scheduleWorkbenchLink();
    const names = state.current?.source === source ? state.current.definitions : [];
    if (searchLimit?.document != null && (controls?.where() ?? $('#where').value))
        searchLimit = { ...searchLimit, document: null };
    const limit = activeLimit(), ranRecipe = state.current ? recipeFor(state.current) : undefined;
    $('#source-label').textContent = limit?.pattern ?? (names?.length === 1 ? names[0] : menuDefinitions().length ? (locale === 'ja' ? 'すべての定義' : 'every definition') : (locale === 'ja' ? 'パターンのソース' : 'pattern source'));
    if (!definitionMenu.hidden)
        renderDefinitionMenu();
    renderLimits(limit);
    const previewNames = menuDefinitions().filter(d => !d.count_only).map(d => d.name);
    const preview = $('#definition-preview');
    preview.hidden = !!state.current || !!limit?.pattern || !previewNames.length;
    preview.textContent = previewNames.slice(0, 4).join(' · ') + (previewNames.length > 4 ? ` +${previewNames.length - 4}` : '');
    const dirty = state.current && (source !== state.current.source || (controls?.where() ?? $('#where').value) !== state.current.where || $('#corpus').value !== state.current.dataset || draftOverlaps !== ranRecipe?.overlaps || (limit?.pattern ?? null) !== (ranRecipe?.pattern ?? null) || (limit?.document ?? null) !== (ranRecipe?.document ?? null));
    $('#draft-badge').hidden = !dirty;
    $('#draft-badge').textContent = state.completed ? t('edited') : (locale === 'ja' ? '変更あり・未検索' : 'Edited · not searched yet');
    if (commit)
        draftFeedback();
    if (!config || !controls)
        return;
    const evidence = displayedEvidence();
    const params = { ...questionDocument(), behavior: $('#behavior').value };
    delete params.format;
    delete params.question;
    delete params.sections;
    delete params.where;
    delete params.evidence;
    delete params.view;
    if (evidence && source === evidence.source)
        delete params.source;
    if (evidence && $('#corpus').value === evidence.dataset) {
        delete params.corpus;
        delete params.analysis;
    }
    params.follow = !viewEvidence && !inspecting ? '1' : '0';
    if (activeId) {
        params.attempt = activeId;
        if (state.completed)
            params.completed = state.completed.id;
    }
    const linked = catalogParams(params, servedCatalog());
    if (changedCatalog !== null && 'catalog' in linked)
        linked.catalog = changedCatalog;
    const url = locationURL(location.href, linked, evidence?.id ?? null, viewLocation);
    if (commit)
        window.history.replaceState(null, '', url);
}
const limitChips = document.createElement('div');
limitChips.className = 'scope-chips limit-chips';
$('#scope-chips').after(limitChips);
function renderLimits(limit) {
    const label = $('#scope-label'), dataset = $('#corpus').value;
    if (limit?.document != null) {
        label.textContent = documentName(dataset, limit.document);
        label.dataset.limited = '';
    }
    else if (label.dataset.limited !== undefined) {
        delete label.dataset.limited;
        label.textContent = locale === 'ja' ? 'すべての文書' : 'all documents';
    }
    const chips = [...(limit?.pattern ? [['pattern', locale === 'ja' ? `定義: ${limit.pattern}` : `Definition: ${limit.pattern}`]] : []), ...(limit?.document != null ? [['document', locale === 'ja' ? `文書: ${documentName(dataset, limit.document)}` : `Document: ${documentName(dataset, limit.document)}`]] : []), ...(entryShown(displayedEvidence()) ? [['entry', locale === 'ja' ? `用例: ${entryLines.words.join(' ')}` : `Matches: ${entryLines.words.join(' ')}`]] : [])];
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
function addressLimit(params) {
    const pattern = params.get('pattern'), ordinal = params.get('document');
    const document = ordinal && /^\d+$/.test(ordinal) ? Number(ordinal) : undefined;
    return {
        ...(pattern ? { pattern } : {}),
        ...(document !== undefined && Number.isSafeInteger(document) ? { document } : {}),
    };
}
function restoreLimit(params) {
    const { pattern, document } = addressLimit(params);
    searchLimit = pattern || document != null
        ? { source: $('#source').value, pattern: pattern ?? null, document: document ?? null }
        : null;
}
function saveReplay(final) {
    const frames = history.map(({ id, phase, received, counts, version, definitions }) => ({ id, phase, received, counts, version, definitions }));
    try {
        sessionStorage.setItem('ling-questions-replay', JSON.stringify({ final, frames }));
    }
    catch { }
}
function restoreReplay(final) {
    try {
        const saved = JSON.parse(sessionStorage.getItem('ling-questions-replay') ?? 'null');
        if (saved?.final.id !== final.id)
            return [];
        return saved.frames.map(frame => ({ ...final, ...frame, rows: Object.fromEntries(Object.entries(final.rows).map(([name, rows]) => [name, rows.slice(0, frame.counts[name] ?? 0)])) }));
    }
    catch {
        return [];
    }
}
async function search(event, derivedFrom, occurrence) {
    event?.preventDefault();
    if (restoreController)
        return;
    controls?.cancelPendingSearch();
    if (changedCatalog !== null)
        settleCatalog();
    const parent = displayedEvidence();
    const origin = derivedFrom ?? (documentSections.size && parent ? { parent: parent.id, view: viewLocation, label: locale === 'ja' ? '前の検索' : 'previous run' } : undefined);
    if (origin && parent && !documentSections.has(parent.id)) {
        documentSections.set(parent.id, { run: parent, origin: null });
        saveSections();
    }
    const epoch = ++requestEpoch;
    viewEvidence = null;
    pendingView = null;
    ++navigationEpoch;
    ++inspectionEpoch;
    const source = $('#source').value;
    if (occurrence)
        searchLimit = { source, pattern: occurrence.pattern, document: occurrence.document };
    const where = controls?.where() ?? $('#where').value;
    const labels = controls && where ? { en: controls.scopeSummary('en'), ja: controls.scopeSummary('ja') } : null;
    if (where && searchLimit?.document != null)
        searchLimit = { ...searchLimit, document: null };
    const limit = activeLimit();
    const digest = draftVectors(source);
    const recipe = {
        source, dataset: $('#corpus').value, where, analysis: analysisExpectation,
        ...(draftOverlaps ? { overlaps: draftOverlaps } : {}),
        ...(digest ? { vectors_blake3: digest } : {}),
        ...(limit?.pattern ? { pattern: limit.pattern } : {}),
        ...(limit?.document != null ? { document: limit.document } : {}),
    };
    ++replayEpoch;
    isReplay = false;
    $('#replay-note').hidden = true;
    $('#run').disabled = true;
    const prior = activeId;
    stream?.close();
    activeId = null;
    try {
        if (prior) {
            await post(`api/questions/runs/${prior}/cancel`);
            const section = documentSections.get(prior);
            if (section?.run.phase === 'running')
                section.run = { ...section.run, phase: 'cancelled' };
        }
        if (epoch !== requestEpoch)
            return;
        const result = await post('api/questions/runs', searchRequest(recipe));
        if (epoch !== requestEpoch) {
            await post(`api/questions/runs/${result.id}/cancel`);
            return;
        }
        submittedRecipes.set(result.id, recipe);
        if (labels)
            submittedScopes.set(result.id, { where, labels });
        activeId = result.id;
        if (occurrence)
            entryRuns.add(result.id);
        state = begin(state, runningSnapshot(result.id, recipe));
        if (origin && parent)
            documentSections.set(result.id, { run: state.current, origin });
        saveSections();
        history = [];
        sessionStorage.setItem('ling-questions-run', result.id);
        render(true);
        updateDraft();
        connect(result.id);
    }
    catch (error) {
        if (epoch !== requestEpoch)
            return;
        state = begin(state, runningSnapshot(`request-${epoch}`, recipe));
        state = { ...state, current: { ...runningSnapshot(`request-${epoch}`, recipe), phase: 'failed', error: errorMessage(error) } };
        render(true);
    }
    finally {
        if (epoch === requestEpoch)
            $('#run').disabled = false;
    }
}
function connect(id) {
    stream = new EventSource(serviceURL(`api/questions/runs/${id}/events`));
    stream.addEventListener('update', event => {
        if (id !== activeId)
            return;
        try {
            state = receiveUpdate(state, parseUpdate(event.data));
        }
        catch (error) {
            const failed = { ...state.current, phase: 'failed', error: locale === 'ja' ? '検索の更新を読み込めませんでした。もう一度検索してください。' : 'Run updates could not be read. Run the question again.' };
            state = receive(state, failed);
            stream?.close();
            activeId = null;
            post(`api/questions/runs/${id}/cancel`).catch(() => { });
            render(true);
            return;
        }
        const snapshot = state.current;
        if (viewEvidence?.id === snapshot.id)
            viewEvidence = snapshot;
        if (snapshot.phase !== 'running' || (history.length < 239 && (!history.length || snapshot.received !== history.at(-1).received)))
            history.push(snapshot);
        if (snapshot.phase !== 'running') {
            stream?.close();
            activeId = null;
            if (snapshot.phase === 'complete') {
                recorded = history;
                saveReplay(snapshot);
                const view = pendingView, occurrence = pendingOccurrence;
                pendingView = null;
                pendingOccurrence = null;
                if (view)
                    void navigateView(hrefFor(snapshot, view), true, 'replace');
                if (occurrence)
                    void openOccurrence(snapshot, occurrence);
                if (!state.previous && !$('#source-editor').contains(document.activeElement)) {
                    showSourceEditor(false);
                    $('#edit-source').setAttribute('aria-expanded', 'false');
                }
                sessionStorage.setItem('ling-questions-completed', snapshot.id);
                saveSections();
                void refreshConfiguration();
            }
        }
        render();
        updateDraft();
    });
    stream.onerror = () => {
        if (id !== activeId)
            return;
        $('#status').textContent = locale === 'ja' ? '接続を再開しています。結果はそのまま保持します。' : 'Reconnecting. Displayed results are retained.';
    };
}
function render(force = false) {
    if (!config || !controls)
        return;
    updateDraft(false);
    const current = state.current;
    if (current && documentSections.has(current.id))
        documentSections.get(current.id).run = current;
    $('#run').toggleAttribute('data-running', current?.phase === 'running');
    $('#timeline').max = String(Math.max(0, recorded.length - 1));
    if (!isReplay)
        $('#timeline').value = String(Math.max(0, recorded.length - 1));
    $('#cancel').hidden = !activeId && !isReplay && !restoreController;
    $('#cancel').textContent = restoreController ? (locale === 'ja' ? '保存した検索の実行を停止' : 'Stop saved questions') : t(isReplay ? 'stopReplay' : 'stop');
    $('#retry').hidden = !current || current.phase === 'running' || current.phase === 'complete' || overflowed(current) || current.error_code === 'analysis_changed' || !!patternFailure(current);
    $('#replay').disabled = !recorded.length || !!activeId || isReplay;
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
        const prefix = isReplay ? t('replayed') : t('real');
        const keeping = current.phase === 'running' && !isReplay && $('#behavior').value === 'keep' && !!state.completed && state.completed.id !== current.id;
        $('#status').textContent = current.phase === 'running' ? `${prefix} · ${t('running')} · ${current.definitions.length > 1 ? (locale === 'ja' ? `${count(current.definitions.length)} 定義の合計 ${count(current.received)} ${t('soFar')}` : `${count(current.received)} ${t('soFar')} across ${count(current.definitions.length)} definitions`) : `${count(current.received)} ${t('soFar')}`}${keeping ? ' · ' + t('keeping') : ''}` : current.phase === 'complete' ? `${isReplay ? t('replayed') + ' · ' : ''}${t('completed')}` : current.phase === 'cancelled' ? t('stopped') : overflowed(current) && !limitChoices.hidden ? t('chooseDefinition') : state.previous ? t('failedKeep') : t('errorRetry');
        $('#live-counts').innerHTML = Object.entries(current.counts).filter(([name]) => name === (selection.get(current.id) ?? current.definitions[0])).map(([name, total]) => `<span>${escape(name)} <strong>${count(total)}</strong>${current.phase === 'running' ? ` <span>${locale === 'ja' ? '件（途中）' : 'so far'}</span>` : locale === 'ja' ? ' 件' : ''}</span>`).join('');
    }
    else
        $('#status').textContent = t('ready');
    draftFeedback();
    const behavior = $('#behavior').value;
    const pinned = !documentSections.size && (!!viewEvidence && current?.phase === 'complete' && viewEvidence.id !== current.id || behavior === 'keep' && inspecting && tokenLab.isConnected && !tokenLab.hidden && state.current?.phase === 'complete' && inspecting.run.id !== state.current.id);
    $('#show-latest').hidden = !pinned;
    const earlier = isReplay ? state.previous : viewEvidence ?? state.previous;
    const compared = !documentSections.size && behavior === 'compare' && earlier && earlier.id !== current?.id;
    let visibleRuns = isReplay ? [current] : compared ? [earlier, current] : [viewEvidence ?? (pinned && inspecting ? inspecting.run : visible(state, behavior))];
    if (!isReplay && behavior === 'keep' && !viewEvidence && current?.phase === 'complete' && state.previous && state.previous.id !== current.id) {
        const pattern = selection.get(current.id) ?? current.definitions[0] ?? '', page = documentView(current, pattern);
        const grouped = byWork(current), work = workView(page);
        const preparing = grouped ? !!pattern && work.total === null && !work.error : page.documents === null && !page.error;
        if (preparing) {
            visibleRuns = [state.previous];
            $('#status').textContent = locale === 'ja' ? '検索完了 · 新しい用例を準備しています…' : 'Run complete · preparing the new matches…';
            if (grouped) {
                if (!work.loading)
                    void loadWorkPage(null, current, pattern, work);
            }
            else if (!page.loading)
                void loadDocumentPage(null, current, pattern);
        }
    }
    if (current?.phase === 'complete')
        $('#show-latest').setAttribute('href', hrefFor(current, defaultView()));
    $('.search-status').classList.toggle('has-update', !!pinned);
    if (pinned && current) {
        const shownRun = viewEvidence ?? inspecting?.run, label = config.datasets[current.dataset]?.label ?? current.dataset, other = shownRun && shownRun.dataset !== current.dataset ? config.datasets[shownRun.dataset]?.label ?? shownRun.dataset : null;
        $('#status').textContent = locale === 'ja' ? `${other ? `${label} の` : '新しい'}検索が完了しました。開いている用例は${other ? ` ${other} の` : ''}前回の検索結果です。` : `The ${other ? `run of ${label}` : 'new run'} is complete. The open match is from the previous run${other ? ` of ${other}` : ''}.`;
    }
    const shown = [...new Map([...documentSections.values()].map(section => section.run).concat(visibleRuns.filter((run) => run != null && !(run.phase === 'failed' && !Object.keys(run.counts).length))).map(run => [run.id, run])).values()];
    const lineRuns = shown.filter(run => !byWork(run) && !entryShown(run));
    const readingByWork = shown.some(run => byWork(run) && !entryShown(run)) && !lineRuns.length;
    document.body.classList.toggle('reading-by-work', readingByWork);
    $('#context-size').disabled = readingByWork;
    controls.setLineLimit(lineRuns.length > 0, lineRuns.some(run => run.phase !== 'complete' || (run.counts[selection.get(run.id) ?? run.definitions[0] ?? ''] ?? 0) > 0));
    $('#result-panels').className = compared ? 'comparing' : '';
    const ids = shown.map(run => run.id);
    for (const [id, panel] of panels) {
        if (!ids.includes(id)) {
            clearSortedView(id);
            if (panel.contains(readerPanel))
                document.body.append(readerPanel);
            if (panel.contains(tokenLab))
                document.body.append(tokenLab);
            panel.remove();
            panels.delete(id);
        }
    }
    for (const run of shown) {
        const limited = recipeFor(run).document, titled = limited == null ? undefined : Object.values(run.rows).flat()[0];
        if (titled && limited != null)
            documentTitles.set(`${run.dataset}:${limited}`, documentTitle(titled));
        let panel = panels.get(run.id);
        if (!panel) {
            panel = document.createElement('article');
            panel.className = 'result-panel';
            panel.dataset.run = run.id;
            panel.innerHTML = '<ul class="result-notices" hidden></ul><div class="panel-body"><div class="lines-area"><div class="result-modes" hidden><div class="result-layout" role="group"><button type="button" data-layout="works"></button><button type="button" data-layout="kwic"></button></div><label class="kwic-sort"><span></span><select><option value="original"></option><option value="left"></option><option value="match"></option><option value="right"></option></select></label><div class="work-controls" hidden><label><span class="work-context-label"></span> <input type="number" class="number-span" data-work-context min="0" max="24" step="1" required> <span class="work-context-unit"></span></label><label><input type="checkbox" data-work-overview> <span class="work-overview-label"></span></label></div></div><p class="result-scope"></p><div class="result-reading"><details class="pattern-picker"><summary></summary><p class="pattern-reach"></p><div class="pattern-list"></div></details> <span class="evidence-sentence"></span> <span class="document-scope" hidden></span> <span class="line-controls"><span></span> <input type="search"></span> <details class="document-nav" aria-label="Documents" hidden><summary class="document-jump"></summary><div class="document-finder" hidden></div><div class="document-choice"></div></details> <span class="result-header"></span> <span class="line-note" role="status" hidden></span></div><p class="match-navigation"></p><div class="kwic-list"></div><nav class="document-pages" aria-label="Match pages" hidden></nav><nav class="work-pages" hidden><a data-view data-work-page="previous"></a><a data-view data-work-page="next"></a><button type="button" data-work-retry hidden></button></nav></div></div><details class="query-tools-detail"><summary></summary><div class="query-tools"><button type="button" data-copy></button><button type="button" data-question></button></div><p class="cli-inputs"></p><pre></pre></details>';
            $('.result-scope', panel).id = `result-scope-${run.id}`;
            $('.match-navigation', panel).id = `match-navigation-${run.id}`;
            $('.document-nav', panel).open = false;
            bindResultModes(panel, run.id);
            $('.kwic-list', panel).addEventListener('click', event => { const row = event.target.closest('[data-entry-line]'); if (row)
                void openEntryLine(runFor(run.id), Number(row.dataset.entryLine)); });
            $('.line-controls input', panel).addEventListener('input', e => { filters.set(run.id, e.target.value); viewLocation = concordanceFor(runFor(run.id)); renderLines(panel, runFor(run.id), true); updateDraft(); });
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
                const question = replayQuestion(recipeFor(runFor(run.id)));
                if (question)
                    downloadQuestion(question, 'question.json');
            });
            panels.set(run.id, panel);
        }
        panel.id = `search-${run.id}`;
        const section = documentSections.get(run.id);
        if (section?.origin) {
            let landmark = panel.querySelector('.section-origin');
            if (!landmark) {
                landmark = document.createElement('p');
                landmark.className = 'section-origin';
                panel.prepend(landmark);
            }
            const parent = documentSections.get(section.origin.parent)?.run;
            const label = `${locale === 'ja' ? '派生元' : 'From'} ${escape(section.origin.label)}`;
            const markup = `${parent ? `<a data-view data-section-origin href="${escape(hrefFor(parent, section.origin.view))}">${label}</a>` : `<span>${label} · ${locale === 'ja' ? '結果は未読込' : 'results unavailable'}</span>`} · <code>${escape(run.source)}</code>${parent && parent.where !== run.where ? ` · ${escape(run.where || t('all'))}` : ''}`;
            if (renderSignatures.get(landmark) !== markup) {
                landmark.innerHTML = markup;
                renderSignatures.set(landmark, markup);
            }
        }
        panel.classList.toggle('is-running', run.phase === 'running');
        const root = $('#result-panels');
        const index = shown.indexOf(run);
        if (root.children[index] !== panel)
            root.insertBefore(panel, root.children[index] ?? null);
        const prior = run.id !== current?.id || (run === state.previous && current?.phase === 'running');
        const title = prior ? t('previous') : t('current');
        const phase = run.phase === 'complete' ? t('completed') : run.phase === 'running' ? t('partial') : run.phase === 'cancelled' ? t('cancelled') : t('failed');
        const submitted = submittedScopes.get(run.id);
        const conditions = submitted?.where === run.where ? submitted.labels[locale] : run.where;
        const scope = `${config.datasets[run.dataset]?.label ?? run.dataset} · ${limited != null ? documentName(run.dataset, limited) : conditions || t('all')}`;
        const identity = `${t('runNumber')} ${run.id} · ${phase} · ${scope}`;
        const headerHTML = `${compared || prior && current?.phase !== 'running' && current?.phase !== 'complete' ? `<span class="evidence-context">${title}</span>` : ''}${run.phase === 'complete' && Object.values(run.counts).some(total => total > 0) ? `<a href="api/questions/runs/${run.id}/export" aria-label="${locale === 'ja' ? '全結果を JSONL で保存' : 'Download all results as JSONL'}" aria-describedby="result-scope-${run.id}" title="${escape(identity)}">${t('download')}</a>` : ''}`;
        const header = $('.result-header', panel);
        header.hidden = !headerHTML;
        header.title = identity;
        if (renderSignatures.get(header) !== headerHTML) {
            header.innerHTML = headerHTML;
            renderSignatures.set(header, headerHTML);
        }
        const scopeRow = $('.result-scope', panel);
        setConcordanceText(scopeRow, prior ? `${title} · ${scope}` : scope);
        setConcordanceText($('.match-navigation', panel), locale === 'ja' ? '上下の矢印キーで移動します。' : 'Use the up and down arrow keys to move between results.');
        const notices = $('.result-notices', panel), noticeSignature = JSON.stringify(run.notices ?? []);
        notices.hidden = !run.notices?.length;
        if (renderSignatures.get(notices) !== noticeSignature) {
            notices.replaceChildren(...(run.notices ?? []).map(text => { const item = document.createElement('li'); item.textContent = text; return item; }));
            renderSignatures.set(notices, noticeSignature);
        }
        const definitionNames = run.definitions.length ? run.definitions : Object.keys(run.counts);
        let chosen = selection.get(run.id) ?? '';
        if (!definitionNames.includes(chosen)) {
            if (definitionNames.includes(preferredPattern))
                chosen = preferredPattern;
            else {
                chosen = definitionNames[0] ?? '';
                autoChosen.add(run.id);
            }
        }
        const matched = definitionNames.filter(name => (run.counts[name] ?? 0) > 0);
        if (autoChosen.has(run.id) && !matched.includes(chosen) && matched.length)
            chosen = matched.reduce((best, name) => run.counts[name] > run.counts[best] ? name : best);
        selection.set(run.id, chosen);
        if (run === state.current && workbenchShown)
            analysisLink.href = $('#incumbent').href = selectedLink(analysisLink.href);
        const rail = $('.pattern-list', panel);
        const picker = $('.pattern-picker', panel);
        picker.hidden = definitionNames.length < 2;
        const summary = $('summary', picker);
        const reach = run.phase === 'complete' ? (locale === 'ja' ? `${count(definitionNames.length)} 定義中 ${count(matched.length)} 定義に用例` : `${count(matched.length)} of ${count(definitionNames.length)} definitions have matches`) : '';
        const compact = definitionNames.length > 1 && definitionNames.length <= 4;
        if (definitionNames.length > 1 && !picker.hasAttribute('data-initialized')) {
            picker.open = compact;
            picker.dataset.initialized = '';
        }
        const total = count(Object.values(run.counts).reduce((sum, value) => sum + value, 0));
        const aggregate = locale === 'ja' ? `${definitionNames.length} 定義 · 合計 ${total} 件` : `${total} matches across ${definitionNames.length} definitions`;
        const updateSummary = () => setConcordanceText(summary, run.phase === 'complete' ? `${picker.open ? '' : chosen + ' · '}${aggregate}` : chosen);
        picker.ontoggle = updateSummary;
        updateSummary();
        const coverage = $('.pattern-reach', picker);
        setConcordanceText(coverage, reach);
        coverage.hidden = !reach || matched.length === definitionNames.length;
        // Once the counts are final, definitions with matches come first.
        const ordered = run.phase === 'complete' ? [...definitionNames].sort((a, b) => (run.counts[b] ?? 0) - (run.counts[a] ?? 0)) : definitionNames;
        if (renderSignatures.get(rail) !== JSON.stringify(ordered)) {
            rail.innerHTML = ordered.map(name => `<button class="pattern-button" type="button" data-pattern="${escape(name)}"><span>${escape(name)}</span><span class="count"></span></button>`).join('');
            renderSignatures.set(rail, JSON.stringify(ordered));
            for (const button of rail.querySelectorAll('button'))
                button.addEventListener('click', () => { autoChosen.delete(run.id); preferredPattern = button.dataset.pattern ?? ''; selection.set(run.id, preferredPattern); if (!compact) {
                    picker.open = false;
                    summary.focus({ preventScroll: true });
                } void navigateView(hrefFor(run, { ...defaultView(), layout: resultLayout(run), pattern: preferredPattern }), true); });
        }
        for (const button of rail.querySelectorAll('button')) {
            button.setAttribute('aria-pressed', String(button.dataset.pattern === chosen));
            const total = run.counts[button.dataset.pattern], partial = run.phase !== 'complete';
            $('.count', button).textContent = total == null ? '–' : count(total) + (partial ? '+' : '');
            button.classList.toggle('partial', partial);
            button.classList.toggle('empty', !partial && total === 0);
            button.setAttribute('aria-label', `${button.dataset.pattern} ${total == null ? '' : count(total)}${partial ? ' · ' + t('partialCount') : ''}`);
            button.title = partial ? t('partialCount') : '';
        }
        $('.query-tools-detail summary', panel).textContent = t('source');
        $('.query-tools-detail pre', panel).textContent = run.source;
        const recipe = recipeFor(run);
        const saved = savedRecipe(run.id);
        const canReplay = run.phase !== 'failed' && (run.phase === 'complete' || !!saved)
            && !!(run.contract_run?.selection ?? saved)
            && !!(run.contract_run?.analysis_identity ?? saved?.analysis);
        $('.query-tools', panel).hidden = !canReplay;
        const inputs = $('.cli-inputs', panel);
        inputs.hidden = !canReplay;
        inputs.textContent = [t('cliCorpus'), ...(recipe.vectors_blake3 ? [t('cliVectors')] : [])].join(' ');
        $('[data-copy]', panel).textContent = t(run.phase === 'complete' ? 'copy' : 'copyFull');
        $('[data-question]', panel).textContent = t('savedQuery');
        renderLines(panel, run, force);
    }
}
const runFor = (id) => { const run = [state.current, state.previous, state.completed, inspecting?.run, viewEvidence, documentSections.get(id)?.run].find(run => run?.id === id); if (!run)
    throw new Error('This run is no longer displayed.'); return run; };
function documentView(run, pattern) {
    const key = `${run.id}:${pattern}`;
    if (!documentViews.has(key))
        documentViews.set(key, { request: null, scopeDocument: null, returnAfter: -1, landmarks: [], start: 0, matchesTotal: 0, query: "", documentsTotal: 0, documentsOffset: 0, selectedDoc: null, position: null, previousDoc: null, nextDoc: null, documents: null, document: null, rows: [], after: -1, next: null, previousAfter: null, loading: false, error: null, epoch: 0, limit: 0 });
    return documentViews.get(key);
}
function loadWorkPage(panel, run, pattern, view, after = view.after, overview = view.overview) {
    if (view.loading && view.after === after && view.overview === overview)
        return view.loading;
    if (view.after !== after || view.overview !== overview) {
        Object.assign(view, { after, overview, groups: [], total: null, next: null, previous: null, pinned: null });
    }
    view.error = null;
    const params = new URLSearchParams({ pattern });
    if (overview)
        params.set('offset', String(Math.max(0, after)));
    else
        params.set('after', String(after));
    const route = overview ? 'work-samples' : 'work-results';
    const task = request(`api/questions/runs/${run.id}/${route}?${params}`)
        .then(page => {
        if (view.loading !== task)
            return;
        view.groups = overview ? page.groups.map(group => ({ ...group, rows: group.rows.slice(0, 1) })) : page.groups;
        view.total = page.total;
        view.next = page.next;
        view.start = 'start' in page ? page.start : Math.max(0, after);
        view.previous = 'previous' in page ? page.previous : after > 0 ? Math.max(0, after - 5) : null;
    })
        .catch(error => { if (view.loading === task)
        view.error = errorMessage(error); })
        .finally(() => {
        if (view.loading !== task)
            return;
        view.loading = null;
        if (panel?.isConnected)
            renderLines(panel, runFor(run.id));
        else if (!panel)
            render();
    });
    view.loading = task;
    if (panel)
        renderLines(panel, run);
    return task;
}
function bindResultModes(panel, id) {
    for (const button of panel.querySelectorAll('[data-layout]'))
        button.addEventListener('click', () => {
            const run = runFor(id), layout = button.dataset.layout;
            const previous = resultLayout(run);
            if (previous === layout)
                return;
            resultLayouts.set(id, previous);
            preferredLayout = layout;
            const active = inspecting?.run.id === id && !tokenLab.hidden ? inspecting.row : null;
            const top = active ? tokenLab.getBoundingClientRect().top : null;
            const parent = { ...concordanceFor(run), layout, sort: undefined, document: null, scopeDocument: null, after: -1,
                ...(layout === 'works' ? { workContext: preferredWorkContext } : {}),
            };
            const location = active ? { ...hitLocation(run, active, 'example'), returnTo: parent } : parent;
            void navigateView(hrefFor(run, location), true).then(() => {
                if (top != null && top >= 0 && top < innerHeight && inspecting?.run.id === id && !tokenLab.hidden) {
                    window.scrollBy(0, tokenLab.getBoundingClientRect().top - top);
                }
            });
        });
    $('.kwic-sort select', panel).addEventListener('change', event => {
        const run = runFor(id), value = event.currentTarget.value;
        const sort = value === 'original' ? undefined : value;
        void navigateView(hrefFor(run, { ...concordanceFor(run), sort, after: sort ? 0 : -1 }), true);
    });
    $('[data-work-context]', panel).addEventListener('change', event => {
        const input = event.currentTarget;
        if (!input.checkValidity()) {
            input.value = String(preferredWorkContext);
            return;
        }
        preferredWorkContext = input.valueAsNumber;
        const run = runFor(id);
        if (displayedEvidence()?.id === id) {
            viewLocation = inspecting?.run.id === id && !tokenLab.hidden
                ? hitLocation(run, inspecting.row, viewLocation.kind === 'reader' ? 'reader' : 'example')
                : concordanceFor(run);
            updateDraft();
        }
        render(true);
    });
    $('[data-work-overview]', panel).addEventListener('change', event => {
        const run = runFor(id), workOverview = event.currentTarget.checked;
        void navigateView(hrefFor(run, { ...concordanceFor(run), workOverview, after: -1 }), true);
    });
    $('[data-work-retry]', panel).addEventListener('click', () => {
        const run = runFor(id), pattern = selection.get(id) ?? '';
        void loadWorkPage(panel, run, pattern, workView(documentView(run, pattern)));
    });
}
function renderResultModes(panel, run, grouped) {
    const modes = $('.result-modes', panel);
    modes.hidden = isReplay || run.phase !== 'complete' || entryShown(run);
    modes.querySelector('.result-layout')?.setAttribute('aria-label', locale === 'ja' ? '結果の表示形式' : 'Results view');
    for (const button of modes.querySelectorAll('[data-layout]')) {
        const works = button.dataset.layout === 'works';
        setConcordanceText(button, works ? (locale === 'ja' ? '文書別' : 'By document') : 'KWIC');
        button.setAttribute('aria-pressed', String(works === grouped));
    }
    $('.work-controls', panel).hidden = !grouped;
    if (grouped) {
        const work = workView(documentView(run, selection.get(run.id) ?? ''));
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
    $('select', sort).value = resultOrders.get(run.id) ?? 'original';
    setConcordanceText($('span', sort), locale === 'ja' ? '並べ替え' : 'Sort');
    const orders = locale === 'ja' ? ['出現順', '左の文脈', '一致箇所', '右の文脈'] : ['Corpus order', 'Left context', 'Match', 'Right context'];
    sort.querySelectorAll('option').forEach((option, index) => setConcordanceText(option, orders[index]));
}
const resultOrders = new Map();
const sortedViews = new Map();
function clearSortedView(id) {
    sortedViews.get(id)?.controller.abort();
    sortedViews.delete(id);
}
function requestSortedPage(run, pattern, order, document, start, limit, signal) {
    const params = new URLSearchParams({ pattern, order, start: String(start), limit: String(limit) });
    if (document != null)
        params.set('document', String(document));
    return request(`api/questions/runs/${run.id}/sorted-documents?${params}`, { signal });
}
function loadSortedPage(run, pattern, order, document, start, force = false) {
    const limit = controls.state.lines, previous = sortedViews.get(run.id);
    if (!force && previous?.pattern === pattern && previous.document === document && previous.order === order
        && previous.limit === limit && (previous.start === start || previous.page?.start === start))
        return previous;
    clearSortedView(run.id);
    const controller = new AbortController();
    const view = { pattern, document, order, start, limit, controller, task: null, page: null, error: null };
    sortedViews.set(run.id, view);
    view.task = requestSortedPage(run, pattern, order, document, start, limit, controller.signal)
        .then(page => { view.page = page; }, error => { view.error = errorMessage(error); })
        .finally(() => {
        view.task = null;
        const panel = panels.get(run.id);
        if (panel?.isConnected && sortedViews.get(run.id) === view)
            renderLines(panel, runFor(run.id));
    });
    return view;
}
async function loadDocumentPage(panel, run, pattern, document = null, after = -1, documentsOffset = null, scopeDocument = documentView(run, pattern).scopeDocument) {
    const view = documentView(run, pattern), epoch = ++view.epoch, limit = controls.state.lines;
    view.request = { document, after, documentsOffset, scopeDocument, limit };
    view.loading = true;
    view.error = null;
    if (panel)
        renderLines(panel, run);
    const query = new URLSearchParams({ pattern, limit: String(limit), q: view.query, continuous: scopeDocument == null ? '1' : '0', after: String(after) });
    const selected = scopeDocument ?? document;
    if (selected != null)
        query.set('document', String(selected));
    if (documentsOffset != null)
        query.set('documents_offset', String(documentsOffset));
    try {
        const data = await request(`api/questions/runs/${run.id}/documents?${query}`);
        if (epoch !== view.epoch)
            return;
        Object.assign(view, { request: null, scopeDocument, limit, after: data.after, document: data.document, start: data.start, matchesTotal: data.matches_total, previousAfter: data.previous, documentsTotal: data.documents_total, documentsOffset: data.documents_offset, selectedDoc: data.selected, position: data.position, previousDoc: data.previous_document, nextDoc: data.next_document, documents: data.documents, landmarks: data.landmarks, rows: data.rows, next: data.next, loading: false });
    }
    catch (error) {
        if (epoch !== view.epoch)
            return;
        view.loading = false;
        view.error = errorMessage(error);
    }
    if (panel?.isConnected) {
        renderLines(panel, runFor(run.id));
    }
    else
        render();
}
function retryDocumentPage(panel, run, pattern, view) {
    const target = view.request ?? { document: view.document, after: view.after, documentsOffset: null, scopeDocument: view.scopeDocument };
    return loadDocumentPage(panel, run, pattern, target.document, target.after, target.documentsOffset, target.scopeDocument);
}
function renderDocumentNavigation(panel, run, pattern, view) {
    const wrapper = $('.document-nav', panel), nav = $('.document-choice', wrapper), finder = $('.document-finder', wrapper), paging = $('.document-pages', panel);
    wrapper.hidden = isReplay || run.phase !== 'complete' || (view.documents !== null && view.documentsTotal <= 1 && !view.query && !view.error);
    paging.hidden = true;
    if (isReplay || run.phase !== 'complete')
        return;
    if (!finder.children.length) {
        finder.innerHTML = '<input type="search"><button type="button" data-titles="-1"></button><button type="button" data-titles="1"></button><span></span>';
        let timer;
        $('input', finder).addEventListener('input', event => { clearTimeout(timer); const query = event.target.value; timer = setTimeout(() => { view.query = query; loadDocumentPage(panel, run, pattern, view.document, -1, 0); }, 150); });
        for (const button of finder.querySelectorAll('[data-titles]'))
            button.addEventListener('click', () => loadDocumentPage(panel, run, pattern, view.document, view.after, view.documentsOffset + Number(button.dataset.titles) * 100));
    }
    finder.hidden = view.documentsTotal <= 100 && !view.query;
    const searchInput = $('input', finder);
    searchInput.placeholder = locale === 'ja' ? '題名・著者を検索' : 'Find a document or author';
    searchInput.setAttribute('aria-label', searchInput.placeholder);
    $('[data-titles="-1"]', finder).textContent = locale === 'ja' ? '前の文書一覧' : 'Previous titles';
    $('[data-titles="1"]', finder).textContent = locale === 'ja' ? '次の文書一覧' : 'Next titles';
    $('[data-titles="-1"]', finder).disabled = view.documentsOffset === 0 || view.loading;
    $('[data-titles="1"]', finder).disabled = view.documentsOffset + 100 >= view.documentsTotal || view.loading;
    $('span', finder).textContent = `${count(view.documentsTotal ? view.documentsOffset + 1 : 0)}–${count(Math.min(view.documentsOffset + 100, view.documentsTotal))} / ${count(view.documentsTotal)}`;
    const jump = locale === 'ja' ? '文書へ移動' : 'Jump to document';
    $('.document-jump', wrapper).textContent = view.documents === null ? jump : `${jump} · ${count(view.documentsTotal)} ${locale === 'ja' ? '文書' : 'documents'}`;
    const documents = view.documents ?? [];
    const options = view.selectedDoc && !documents.some(d => d.ordinal === view.selectedDoc.ordinal) ? [view.selectedDoc, ...documents] : documents;
    if (!nav.children.length) {
        nav.innerHTML = '<select></select><a data-view data-document-step="-1"></a><a data-view data-document-step="1"></a><span role="status"></span><button type="button" data-document-retry hidden></button>';
        $('select', nav).addEventListener('change', event => {
            const value = event.target.value, document = value === '' ? null : Number(value);
            void navigateView(hrefFor(run, { ...concordanceFor(run), document, scopeDocument: view.scopeDocument != null ? document : null, after: -1 }), true);
        });
        $('[data-document-retry]', nav).addEventListener('click', () => retryDocumentPage(panel, run, pattern, view));
    }
    const select = $('select', nav), optionSignature = JSON.stringify([options, locale]);
    if (renderSignatures.get(select) !== optionSignature) {
        select.innerHTML = `<option value="">${locale === 'ja' ? 'すべての文書' : 'All documents'}</option>${options.map(d => `<option value="${d.ordinal}">${escape(d.title)}${d.author ? ' · ' + escape(d.author) : ''} (${count(d.matches)})</option>`).join('')}`;
        renderSignatures.set(select, optionSignature);
    }
    select.setAttribute('aria-label', locale === 'ja' ? '文書へ移動' : 'Jump to document');
    select.value = String(view.document ?? '');
    for (const link of nav.querySelectorAll('[data-document-step]')) {
        const direction = Number(link.dataset.documentStep), target = direction < 0 ? view.previousDoc : view.nextDoc;
        link.hidden = view.scopeDocument == null;
        link.textContent = locale === 'ja' ? (direction < 0 ? '前の文書' : '次の文書') : (direction < 0 ? 'Previous document' : 'Next document');
        updateNavigationLink(link, target == null ? null : hrefFor(run, { ...concordanceFor(run), scopeDocument: target, document: target, after: -1 }), view.loading);
    }
    $('span', nav).textContent = view.error ?? (view.loading ? (locale === 'ja' ? '読み込み中…' : 'Loading…') : view.position != null ? `${view.position + 1} / ${count(view.documentsTotal)}` : `${count(view.documentsTotal)} ${locale === 'ja' ? '文書に用例' : 'matching documents'}`);
    const retry = $('[data-document-retry]', nav);
    retry.hidden = !view.error;
    retry.textContent = locale === 'ja' ? 'もう一度読み込む' : 'Retry loading documents';
    renderPageNavigation(panel, run, view.previousAfter, view.next, view.loading, view.error, () => retryDocumentPage(panel, run, pattern, view));
}
function renderPageNavigation(panel, run, previous, next, busy, error, retry) {
    const paging = $('.document-pages', panel);
    if (!paging.children.length)
        paging.innerHTML = '<a data-view data-page-step="-1"></a><a data-view data-page-step="1"></a><button type="button" data-page-retry hidden></button>';
    paging.hidden = !error && previous == null && next == null;
    for (const link of paging.querySelectorAll('[data-page-step]')) {
        const direction = Number(link.dataset.pageStep), after = direction < 0 ? previous : next;
        const lines = count(controls.state.lines);
        link.textContent = locale === 'ja' ? (direction < 0 ? `前の${lines}件` : `次の${lines}件`) : (direction < 0 ? `Previous ${lines}` : `Next ${lines}`);
        updateNavigationLink(link, after == null ? null : hrefFor(run, { ...concordanceFor(run), after }), busy);
    }
    const button = $('[data-page-retry]', paging);
    button.hidden = !error;
    button.textContent = locale === 'ja' ? '用例を再読み込み' : 'Retry loading matches';
    button.onclick = retry;
}
function updateNavigationLink(link, href, busy) {
    if (href) {
        if (link.getAttribute('href') !== href)
            link.setAttribute('href', href);
    }
    else
        link.removeAttribute('href');
    const disabled = href == null || busy;
    link.setAttribute('aria-disabled', String(disabled));
    link.tabIndex = disabled ? -1 : 0;
}
let readerNavigationEpoch = 0;
function updateReaderNavigation() {
    const inspection = readerTarget ?? inspecting, epoch = ++readerNavigationEpoch;
    const nav = $('.reader-document-nav', readerPanel);
    const links = [...nav.querySelectorAll('[data-reader-document]')];
    nav.querySelector('[data-reader-retry]')?.remove();
    for (const link of links) {
        link.setAttribute('aria-disabled', 'true');
        link.removeAttribute('href');
    }
    if (!inspection || inspection.run.phase !== 'complete')
        return;
    const { run, row } = inspection;
    nav.setAttribute('aria-busy', 'true');
    void request(`api/questions/runs/${run.id}/documents?${new URLSearchParams({ pattern: row.pattern, document: String(row.document_ordinal), limit: '1' })}`).then(page => {
        if ((readerTarget ?? inspecting) !== inspection || epoch !== readerNavigationEpoch)
            return;
        nav.setAttribute('aria-busy', 'false');
        for (const link of links) {
            const target = Number(link.dataset.readerDocument) < 0 ? page.previous_document : page.next_document;
            link.setAttribute('aria-disabled', String(target == null));
            if (target != null)
                link.setAttribute('href', hrefFor(run, { kind: 'reader', pattern: row.pattern, document: target, sequence: null, returnTo: viewLocation.kind === 'reader' ? viewLocation.returnTo : { kind: 'example', pattern: row.pattern, document: row.document_ordinal, sequence: row.sequence, returnTo: concordanceFor(run) } }));
        }
    }).catch(error => {
        if ((readerTarget ?? inspecting) !== inspection || epoch !== readerNavigationEpoch)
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
const concordanceNodes = new WeakMap();
const concordanceContent = new WeakMap();
const concordanceHeadings = new WeakMap();
function setConcordanceText(element, text) {
    if (element.childNodes.length === 1 && element.firstChild.nodeType === Node.TEXT_NODE) {
        if (element.firstChild.nodeValue !== text)
            element.firstChild.nodeValue = text;
    }
    else
        element.replaceChildren(text);
}
function setContext(element, tokens, bound) {
    if (!tokens.some(token => bound.has(token.index))) {
        setConcordanceText(element, words(tokens));
        return;
    }
    element.replaceChildren(...tokens.flatMap((token, at) => { const space = at && token.space_before ? [document.createTextNode(' ')] : [], roles = bound.get(token.index); if (!roles)
        return [...space, document.createTextNode(surfaceOf(token))]; const mark = document.createElement('mark'); mark.className = 'bound-word'; mark.title = roles.join(', '); mark.textContent = surfaceOf(token); return [...space, mark]; }));
}
function mountResultNodes(parent, children) {
    const desired = new Set(children);
    for (const child of [...parent.children])
        if (!desired.has(child)) {
            if (child === tokenLab || child === readerPanel)
                document.body.append(child);
            else
                child.remove();
        }
    children.forEach((child, index) => { if (parent.children[index] !== child)
        parent.insertBefore(child, parent.children[index] ?? null); });
}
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
    const pageCount = work.groups.reduce((size, group) => size + group.rows.length, 0);
    const works = work.groups.length;
    const range = pageCount === 1 ? count(work.start + 1) : `${count(work.start + 1)}–${count(work.start + pageCount)}`;
    const workTotal = work.total ?? works;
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
    note.hidden = !note.textContent;
    list.setAttribute('aria-busy', String(!!work.loading));
    const pages = $('.work-pages', panel);
    pages.hidden = work.previous == null && work.next == null && !work.error;
    pages.setAttribute('aria-label', locale === 'ja' ? '用例のページ' : 'Match pages');
    for (const link of pages.querySelectorAll('[data-work-page]')) {
        const forward = link.dataset.workPage === 'next', after = forward ? work.next : work.previous;
        link.hidden = after == null;
        if (after != null)
            link.href = hrefFor(run, { ...concordanceFor(run), after });
        setConcordanceText(link, locale === 'ja' ? (forward ? '次へ' : '前へ') : (forward ? 'Next' : 'Previous'));
    }
    const retry = $('[data-work-retry]', pages);
    retry.hidden = !work.error;
    setConcordanceText(retry, locale === 'ja' ? 'もう一度読み込む' : 'Retry loading matches');
    let nodes = concordanceNodes.get(list);
    if (!nodes) {
        nodes = new Map();
        concordanceNodes.set(list, nodes);
    }
    const used = new Set();
    function node(key, tag, className) {
        used.add(key);
        let element = nodes.get(key);
        if (!element) {
            element = document.createElement(tag);
            element.className = className;
            nodes.set(key, element);
        }
        return element;
    }
    const desired = [], visible = [];
    const groups = [...work.groups];
    const active = inspecting?.run.id === run.id && !tokenLab.hidden ? inspecting.row : work.pinned;
    if (active && !groups.some(group => group.rows.some(row => row.sequence === active.sequence))) {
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
        mountResultNodes(heading, [workTitle, source, workCount]);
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
                mountResultNodes(label, [chapter, location]);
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
                mountResultNodes(link, [mark]);
                link.dataset.sequence = String(sequence);
                link.toggleAttribute('data-view', !omitted);
                link.classList.toggle('work-overlap', !omitted && !text);
                if (omitted) {
                    link.removeAttribute('href');
                    link.setAttribute('aria-disabled', 'true');
                }
                else {
                    const href = hrefFor(run, hitLocation(run, row, 'example'));
                    if (link.getAttribute('href') !== href)
                        link.setAttribute('href', href);
                    link.removeAttribute('aria-disabled');
                }
                const overlap = locale === 'ja' ? '重なる用例' : 'Overlapping match';
                const label = [title || documentTitle(row), workPosition(row).long, omitted ? omittedText : row.surface,
                    !text && !omitted ? overlap : '',
                ].filter(Boolean).join(', ');
                if (link.getAttribute('aria-label') !== label)
                    link.setAttribute('aria-label', label);
                const expanded = String(inspecting?.run.id === run.id && inspecting.row.sequence === sequence && !tokenLab.hidden);
                if (link.getAttribute('aria-expanded') !== expanded)
                    link.setAttribute('aria-expanded', expanded);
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
            if (inspecting?.run.id === run.id && !tokenLab.hidden
                && hits.some(({ row }) => row.sequence === inspecting?.row.sequence)) {
                excerpts.push(tokenLab);
                if (readerPanel.open)
                    excerpts.push(readerPanel);
            }
        }
        mountResultNodes(flow, excerpts);
        desired.push(flow);
        if (inspectionFailure?.runId === run.id) {
            const failed = group.rows.find(row => row.sequence === inspectionFailure?.sequence);
            if (failed) {
                const link = node(`work-hit:${failed.sequence}`, 'a', 'kwic-row');
                desired.push(analysisError(node(`error:${failed.sequence}`, 'p', 'line-note analysis-error'), run, failed, link, inspectionFailure.message));
            }
        }
    }
    if (work.total !== null && !visible.length && !work.error) {
        const empty = node('work-empty', 'p', 'line-note');
        setConcordanceText(empty, t('noMatches'));
        desired.push(empty);
    }
    workRows.set(panel, visible);
    mountResultNodes(list, desired);
    roveList(list);
    if (inspecting?.run.id === run.id && !tokenLab.hidden)
        renderExampleSteps();
    for (const key of nodes.keys())
        if (!used.has(key))
            nodes.delete(key);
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
function renderLines(panel, run, _force = false) {
    if (!run)
        return;
    panel.classList.toggle('listing-entry', entryShown(run));
    const grouped = byWork(run) && !entryShown(run);
    const list = $('.kwic-list', panel);
    panel.classList.toggle('work-results', grouped);
    list.classList.toggle('work-sample-list', grouped);
    $('.work-pages', panel).hidden = true;
    $('.document-pages', panel).hidden = true;
    renderResultModes(panel, run, grouped);
    if (entryShown(run)) {
        renderEntryList(panel, run);
        return;
    }
    const pattern = selection.get(run.id) ?? '', view = documentView(run, pattern);
    if (grouped) {
        const work = workView(view);
        if (pattern && work.total === null && !work.loading && !work.error)
            void loadWorkPage(panel, run, pattern, work);
        else
            renderWorkLines(panel, run, list, pattern, work);
        return;
    }
    const order = run.phase === 'complete' && !isReplay ? resultOrders.get(run.id) : undefined;
    const sortedMode = order !== undefined;
    let sorted;
    if (order) {
        const previous = sortedViews.get(run.id);
        const start = previous?.pattern === pattern && previous.order === order && previous.document === view.scopeDocument ? previous.start : 0;
        sorted = loadSortedPage(run, pattern, order, view.scopeDocument, start);
        $('.document-nav', panel).hidden = true;
        const page = sorted.page;
        renderPageNavigation(panel, run, page?.previous ?? null, page?.next ?? null, sorted.task !== null, sorted.error, () => {
            loadSortedPage(run, pattern, order, view.scopeDocument, start, true);
            renderLines(panel, run);
        });
    }
    else {
        if (!isReplay && run.phase === 'complete' && !view.loading && (!view.error && (view.documents === null || view.limit !== controls.state.lines) || view.error && view.request?.limit !== controls.state.lines)) {
            void loadDocumentPage(panel, run, pattern, view.document, view.after);
            return;
        }
        renderDocumentNavigation(panel, run, pattern, view);
    }
    $('.line-controls', panel).hidden = false;
    const sortedPage = sorted?.page;
    const pageReady = sortedMode ? sortedPage != null : !isReplay && run.phase === 'complete' && view.documents !== null;
    const prefixVisible = !view.request || view.request.after === -1 && view.request.document == null && view.request.scopeDocument == null;
    const allRows = sortedMode ? (sortedPage?.rows ?? []) : pageReady ? view.rows : prefixVisible ? (run.rows[pattern] ?? []) : [];
    const filter = filters.get(run.id) ?? '', limit = controls.state.lines, context = controls.state.context;
    const landmarks = new Map(view.landmarks.map(document => [document.ordinal, document]));
    const rows = allRows.filter(row => !filter || lineText(row).includes(filter)).slice(0, limit);
    const shownCounts = new Map();
    for (const row of rows)
        shownCounts.set(row.document_ordinal, (shownCounts.get(row.document_ordinal) ?? 0) + 1);
    const total = sortedMode ? (sortedPage?.matches_total ?? run.counts[pattern] ?? 0) : pageReady ? view.matchesTotal : run.counts[pattern] ?? 0;
    const shownLines = Math.min(allRows.length, limit), start = sortedMode ? (sortedPage?.start ?? 0) : view.start;
    const busy = sortedMode ? sorted?.task != null : view.loading, error = sortedMode ? sorted?.error : view.error;
    {
        const input = $('.line-controls input', panel), hint = locale === 'ja' ? `表示中の${count(shownLines)}件から絞り込む` : `Filter the ${count(shownLines)} lines shown`;
        input.placeholder = hint;
        input.setAttribute('aria-label', hint);
        $('.line-controls span', panel).textContent = run.phase === 'complete' && !isReplay
            ? filter ? (locale === 'ja' ? `表示中の ${count(shownLines)} 件のうち ${count(rows.length)} 件 · 全 ${count(total)} 件` : `${count(rows.length)} of the ${count(shownLines)} lines shown · ${count(total)} total matches`)
                : !rows.length ? '' : (locale === 'ja' ? `${count(start + 1)}–${count(start + rows.length)} 件を表示。` : `Reading ${count(rows.length ? start + 1 : 0)}–${count(start + rows.length)}.`)
            : locale === 'ja' ? `${count(total)} 件が見つかりました · ${count(rows.length)} 件を表示` : `${count(rows.length)} shown · ${count(total)} found`;
        if (busy && !rows.length)
            $('.line-controls span', panel).textContent = locale === 'ja' ? `全 ${count(total)} 件` : `${count(total)} total matches`;
    }
    const matchingDocuments = pageReady ? (view.scopeDocument != null ? (total ? 1 : 0) : sortedMode || view.query ? null : view.documentsTotal) : null;
    setConcordanceText($('.evidence-sentence', panel), run.phase !== 'complete' && !isReplay ? (run.definitions.length > 1 ? (locale === 'ja' ? `${pattern}：途中までに ${count(total)} 件。` : `${pattern}: ${count(total)} ${total === 1 ? 'match' : 'matches'} so far.`) : (locale === 'ja' ? `途中までに ${count(total)} 件。` : `${count(total)} ${total === 1 ? 'match' : 'matches'} so far.`)) : locale === 'ja' ? `${count(total)} 件${matchingDocuments == null ? '' : ` · ${count(matchingDocuments)} 文書`}。` : `${count(total)} ${total === 1 ? 'match' : 'matches'}${matchingDocuments == null ? '' : ` in ${count(matchingDocuments)} ${matchingDocuments === 1 ? 'document' : 'documents'}`}.`);
    const scope = $('.document-scope', panel);
    scope.hidden = view.scopeDocument == null;
    if (!scope.hidden) {
        const markup = `<a data-view href="${escape(hrefFor(run, { ...concordanceFor(run), scopeDocument: null, document: null, after: order ? 0 : view.returnAfter }))}">${locale === 'ja' ? 'すべての文書に戻る' : 'Return to all documents'}</a>`;
        if (renderSignatures.get(scope) !== markup) {
            scope.innerHTML = markup;
            renderSignatures.set(scope, markup);
        }
    }
    const note = $('.line-note', panel);
    note.setAttribute('role', 'status');
    note.textContent = sortedMode
        ? error ? (locale === 'ja' ? `用例を読み込めませんでした。${error}` : `Matches could not be loaded. ${error}`)
            : busy ? (locale === 'ja' ? '用例を並べ替えています…' : 'Sorting matches…') : ''
        : view.loading && (!rows.length || view.documents !== null) ? (locale === 'ja' ? '用例を読み込んでいます…' : 'Loading matches…') : view.loading ? '' : view.error ? (locale === 'ja' ? `用例を読み込めませんでした。${view.error}` : `Matches could not be loaded. ${view.error}`) : run.phase === 'running' ? t('notTotal') : '';
    note.hidden = !note.textContent;
    list.setAttribute('aria-busy', String(busy));
    let nodes = concordanceNodes.get(list);
    if (!nodes) {
        nodes = new Map();
        concordanceNodes.set(list, nodes);
    }
    const desired = [], used = new Set();
    const node = (key, tag, className) => { used.add(key); let value = nodes.get(key); if (!value) {
        value = document.createElement(tag);
        value.className = className;
        nodes.set(key, value);
    } return value; };
    const hrefScope = hrefFor(run, concordanceFor(run));
    let previousDocument;
    for (const row of rows) {
        if (!sortedMode && previousDocument !== row.document_ordinal) {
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
                const href = hrefFor(run, { ...concordanceFor(run), layout: 'kwic', scopeDocument: ordinal, returnAfter: view.scopeDocument == null ? view.after : view.returnAfter, document: ordinal, after: -1 });
                if (content.title.getAttribute('href') !== href)
                    content.title.setAttribute('href', href);
            }
            setConcordanceText(content.title, landmark?.title || documentTitle(row));
            const source = landmark?.author || row.source_metadata?.document?.author || '';
            content.author.hidden = !source;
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
        const ordinal = start + allRows.indexOf(row) + 1;
        const rowTitle = sortedMode ? documentTitle(row) : '';
        if (link.title !== rowTitle)
            link.title = rowTitle;
        const expanded = String(inspecting?.run.id === run.id && inspecting.row.sequence === row.sequence && !tokenLab.hidden);
        if (link.getAttribute('aria-expanded') !== expanded)
            link.setAttribute('aria-expanded', expanded);
        let content = concordanceContent.get(link);
        if (!content) {
            link.innerHTML = '<span class="line-number"></span><span class="context-left"><span></span></span><mark></mark><span class="context-right"></span>';
            content = { row: null, ordinal: -1, context: -1, hrefScope: '', number: link.children[0], left: link.children[1].firstElementChild, hit: link.children[2], right: link.children[3] };
            concordanceContent.set(link, content);
        }
        const rowChanged = content.row !== row;
        if (rowChanged || content.hrefScope !== hrefScope) {
            if (omitted)
                link.removeAttribute('href');
            else
                link.href = hrefFor(run, hitLocation(run, row, 'example'));
            content.hrefScope = hrefScope;
        }
        if (rowChanged || content.ordinal !== ordinal || omitted) {
            link.setAttribute('aria-label', `${documentTitle(row)}, ${ordinal}: ${omitted ? matchText : lineText(row)}`);
            setConcordanceText(content.number, String(ordinal));
            content.ordinal = ordinal;
        }
        if (rowChanged || content.context !== context || omitted) {
            const bound = boundOutside(row, row.span.end + (row.right_context?.length ?? 0));
            const lang = corpusLang(run.dataset);
            content.left.parentElement.lang = lang;
            content.hit.lang = omitted ? locale : lang;
            content.right.lang = lang;
            setConcordanceText(content.hit, matchText);
            const left = context ? (row.left_context ?? []).slice(-context) : [], right = (row.right_context ?? []).slice(0, context);
            setContext(content.left, left, bound);
            setContext(content.right, right, bound);
            content.row = row;
            content.context = context;
        }
        desired.push(link);
        if (inspectionFailure?.runId === run.id && inspectionFailure.sequence === row.sequence)
            desired.push(analysisError(node(`error:${row.sequence}`, 'p', 'line-note analysis-error'), run, row, link, inspectionFailure.message));
        if (inspecting?.run.id === run.id && inspecting.row.sequence === row.sequence && !tokenLab.hidden) {
            desired.push(tokenLab);
            if (readerPanel.open)
                desired.push(readerPanel);
        }
    }
    if (!rows.length && (!sortedMode || !busy && !error)) {
        const empty = node('empty', 'p', 'line-note');
        if (filter)
            filterEmpty(empty, run, pattern, filter, shownLines);
        else {
            renderSignatures.delete(empty);
            empty.textContent = t(run.phase === 'complete' ? 'noMatches' : 'noLines');
        }
        desired.push(empty);
    }
    mountResultNodes(list, desired);
    roveList(list);
    for (const key of nodes.keys())
        if (!used.has(key))
            nodes.delete(key);
}
const listStops = new WeakMap();
const listItems = (list) => [...list.querySelectorAll(':scope>.kwic-row[href],:scope>button.kwic-row,:scope>.work-excerpts>.kwic-row[href],:scope>.document-heading>a[href]')];
function roveList(list) {
    const items = listItems(list), remembered = listStops.get(list);
    const stop = remembered && items.includes(remembered) ? remembered :
        items.find(item => item.matches('.kwic-row[aria-expanded=true]')) ?? items.find(item => item.matches('.kwic-row')) ?? items[0];
    const instruction = list.previousElementSibling?.id;
    for (const item of items) {
        const index = item === stop ? '0' : '-1';
        if (item.getAttribute('tabindex') !== index)
            item.setAttribute('tabindex', index);
        if (instruction && item.getAttribute('aria-describedby') !== instruction)
            item.setAttribute('aria-describedby', instruction);
    }
}
$('#result-panels').addEventListener('focusin', event => { const list = event.target.closest('.kwic-list'); if (list && listItems(list).includes(event.target)) {
    listStops.set(list, event.target);
    roveList(list);
} });
$('#result-panels').addEventListener('keydown', event => {
    const list = event.target.closest('.kwic-list');
    if (!list || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || !['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key))
        return;
    const items = listItems(list), at = items.indexOf(event.target);
    if (at < 0)
        return;
    event.preventDefault();
    items[event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1 : Math.max(0, Math.min(items.length - 1, at + (event.key === 'ArrowDown' ? 1 : -1)))].focus();
});
const entryTexts = new Map();
let entryReading = false;
async function readEntryTexts(run) {
    if (entryReading || !entryLines)
        return;
    const keys = [...new Set(entryLines.lines.map(line => `${run.dataset}:${line.sentence}`))].filter(key => !entryTexts.has(key));
    if (!keys.length)
        return;
    entryReading = true;
    try {
        for (let at = 0; at < keys.length; at += 6)
            await Promise.all(keys.slice(at, at + 6).map(async (key) => {
                const sentence = key.slice(key.lastIndexOf(':') + 1);
                try {
                    const data = tokenCache.get(key) ?? parseStoredSentence(await request(`api/questions/data/${encodeURIComponent(run.dataset)}/tokens?sentence=${sentence}`));
                    entryTexts.set(key, entryLines && data.analysis_identity !== entryLines.analysis ? { error: t('occurrenceChanged') } : data.tokens);
                }
                catch (error) {
                    entryTexts.set(key, { error: errorMessage(error) });
                }
            }));
    }
    finally {
        entryReading = false;
    }
    render(true);
}
function renderEntryList(panel, run) {
    const entry = entryLines, pattern = entry.pattern, context = controls.state.context, list = $('.kwic-list', panel);
    void readEntryTexts(run);
    const works = entry.works ?? new Set(entry.lines.map(line => line.document)).size, name = entry.words.join('');
    $('.evidence-sentence', panel).textContent = locale === 'ja' ? `${name} · ${count(entry.total)} 件 · ${count(works)} 文書。` : `${name} · ${count(entry.total)} ${entry.total === 1 ? 'match' : 'matches'} in ${count(works)} ${works === 1 ? 'document' : 'documents'}.`;
    const note = $('.line-note', panel);
    note.textContent = entry.lines.length < entry.total ? (locale === 'ja' ? `頻度表に並んだ最初の ${count(entry.lines.length)} 件です。` : `The first ${count(entry.lines.length)} lines listed in Frequencies.`) : '';
    note.hidden = !note.textContent;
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
    let nodes = concordanceNodes.get(list);
    if (!nodes) {
        nodes = new Map();
        concordanceNodes.set(list, nodes);
    }
    const desired = [], used = new Set();
    const node = (key, tag, className) => { used.add(key); let value = nodes.get(key); if (!value) {
        value = document.createElement(tag);
        value.className = className;
        nodes.set(key, value);
    } return value; };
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
        const texts = entryTexts.get(`${run.dataset}:${line.sentence}`), expanded = String(open && index === entry.at);
        if (row.getAttribute('aria-expanded') !== expanded)
            row.setAttribute('aria-expanded', expanded);
        const failure = texts && 'error' in texts ? texts.error : null, read = texts && !('error' in texts) ? entryContext(texts, line, context) : null, signature = JSON.stringify([locale, context, read ? 0 : failure ?? null, title]);
        if (renderSignatures.get(row) !== signature) {
            row.innerHTML = '<span class="line-number"></span><span class="context-left"><span></span></span><mark></mark><span class="context-right"></span>';
            const [number, left, hit, right] = [row.children[0], row.children[1].firstElementChild, row.children[2], row.children[3]];
            const lang = corpusLang(run.dataset);
            left.parentElement.lang = lang;
            hit.lang = lang;
            right.lang = read ? lang : locale;
            number.textContent = String(index + 1);
            if (read) {
                setContext(left, read.left, read.bound);
                hit.textContent = read.hit;
                setContext(right, read.right, read.bound);
                row.setAttribute('aria-label', `${title}, ${index + 1}: ${read.text}`);
            }
            else {
                right.textContent = failure != null ? (locale === 'ja' ? `文を読み込めませんでした。${failure}` : `Could not load the sentence. ${failure}`) : (locale === 'ja' ? '読み込んでいます…' : 'Loading…');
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
    const desiredNodes = new Set(desired);
    for (const child of [...list.children])
        if (!desiredNodes.has(child)) {
            if (child === tokenLab || child === readerPanel)
                document.body.append(child);
            else
                child.remove();
        }
    desired.forEach((child, index) => { if (list.children[index] !== child)
        list.insertBefore(child, list.children[index] ?? null); });
    roveList(list);
    for (const key of nodes.keys())
        if (!used.has(key))
            nodes.delete(key);
    list.setAttribute('aria-busy', 'false');
}
function leaveEntry() {
    entryLines = null;
    for (const exit of document.querySelectorAll('.entry-exit'))
        exit.remove();
    renderExampleSteps();
    updateDraft();
    render(true);
    const open = inspecting;
    if (!open || tokenLab.hidden) {
        $('#results').focus({ preventScroll: true });
        return;
    }
    const panel = panels.get(open.run.id), view = documentView(open.run, open.row.pattern);
    if (panel && !view.rows.some(row => row.sequence === open.row.sequence))
        void loadDocumentPage(panel, open.run, open.row.pattern, open.row.document_ordinal, open.row.sequence - 1);
    $('#token-origin').focus({ preventScroll: true });
}
let frequencyPairs;
function loadFrequencyPairs() { frequencyPairs = null; return request('api/frequency/meta').then(meta => { frequencyPairs = meta.pairs ?? []; }, () => { frequencyPairs = []; }); }
function filterEmpty(element, run, pattern, filter, shown) {
    if (frequencyPairs === undefined)
        void loadFrequencyPairs().then(() => render(true));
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
async function inspect(run, row, button) {
    if (row.preview_omitted)
        return;
    const epoch = ++inspectionEpoch;
    inspectionFailure = null;
    button.setAttribute('aria-busy', 'true');
    try {
        const key = `${run.dataset}:${row.corpus_sentence_ordinal}`;
        let data = tokenCache.get(key);
        if (!data) {
            data = parseStoredSentence(await request(`api/questions/data/${encodeURIComponent(run.dataset)}/tokens?sentence=${row.corpus_sentence_ordinal}`));
            if (tokenCache.size >= 16)
                tokenCache.delete(tokenCache.keys().next().value);
            tokenCache.set(key, data);
        }
        if (epoch !== inspectionEpoch)
            return;
        if (data.analysis_identity !== run.contract_run.analysis_identity)
            throw new Error('The stored sentence belongs to another corpus realization. Run this question again.');
        if (conditionSentence !== key) {
            conditions = [];
            conditionSentence = key;
        }
        if (!inspecting)
            tokenDetails.open = !compactLayout.matches;
        inspecting = { run, row };
        tokenData = data;
        tokenIndex = row.span.start;
        const [before, hit, after] = textAround(data.tokens, row.span.start, row.span.end);
        for (const corpusText of [focusedSentence, $('#token-ribbon'), $('#dependency-diagram'), $('#dependency-evidence')])
            corpusText.lang = corpusLang(run.dataset);
        focusedSentence.innerHTML = escape(before) + '<mark>' + escape(hit) + '</mark>' + escape(after);
        renderSourceLinks(tokenSourceLinks, row);
        renderMatchValues();
        const roles = new Map(evidenceWords(row, data.tokens.length).filter(word => word.roles.length).map(word => [word.index, word.roles.join(' ')]));
        $('#token-ribbon').innerHTML = data.tokens.map(token => { const bound = roles.get(token.index); return `<button type="button" data-token="${token.index}" class="${token.index >= row.span.start && token.index < row.span.end ? 'is-hit' : ''}${bound ? ' bound' : ''}"${bound ? ` data-roles="${escape(bound)}"` : ''}>${escape(surfaceOf(token))}</button>`; }).join('');
        const keys = Object.keys(data.tokens[tokenIndex].attributes);
        attributeKey = keys.includes('lemma') ? 'lemma' : keys[0] ?? 'text';
        attributeMember = undefined;
        for (const token of $('#token-ribbon').querySelectorAll('button'))
            token.addEventListener('click', () => { selectToken(Number(token.dataset.token)); $('#token-attributes>details').open = true; });
        selectToken(tokenIndex);
        tokenLab.hidden = false;
        if (!byWork(run) || entryShown(run))
            button.after(tokenLab);
        button.setAttribute('aria-expanded', 'true');
        renderExampleSteps();
        renderDependencies();
        $('#document').setAttribute('href', hrefFor(run, hitLocation(run, row, 'reader')));
        $('#close-token').setAttribute('href', hrefFor(run, concordanceFor(run)));
        $('#close-inspector').setAttribute('href', hrefFor(run, viewLocation.kind === 'reader' ? viewLocation.returnTo : hitLocation(run, row, 'example')));
        const panel = panels.get(run.id);
        if (panel)
            renderLines(panel, run);
        if (readerPanel.open)
            updateReaderNavigation();
    }
    catch (error) {
        if (epoch === inspectionEpoch) {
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
    const page = documentView(run, row.pattern), sorted = sortedViews.get(run.id)?.page;
    const rows = sorted?.rows ?? page.rows, position = rows.findIndex(value => value.sequence === row.sequence);
    previous.disabled = !adjacentExample(rows, row.sequence, -1) && (sorted ? sorted.previous : page.previousAfter) == null;
    next.disabled = !adjacentExample(rows, row.sequence, 1) && (sorted ? sorted.next : page.next) == null;
    $('#token-origin').textContent = `${documentTitle(row)} · ${count(position < 0 ? row.sequence + 1 : (sorted?.start ?? page.start) + position + 1)}`;
}
async function openEntryLine(run, at) {
    const from = entryLines.at, target = entryLine(at), limited = recipeFor(run).document;
    entryLines = { ...entryLines, at };
    if (limited == null || limited === target.document) {
        if (!await openOccurrence(run, target) && entryLines)
            entryLines = { ...entryLines, at: from };
        return;
    }
    await search(undefined, undefined, target);
    pendingView = null;
    pendingOccurrence = target;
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
        const top = tokenLab.getBoundingClientRect().top, epoch = navigationEpoch, hadFocus = document.activeElement === control;
        let successor = null;
        control.disabled = true;
        try {
            const sorted = sortedViews.get(run.id);
            let next = adjacentExample(samples ?? sorted?.page?.rows ?? view.rows, row.sequence, step);
            let page;
            if (samples && !next)
                return;
            if (!next) {
                if (sorted) {
                    const start = step < 0 ? sorted.page?.previous : sorted.page?.next;
                    if (start == null)
                        return;
                    page = await requestSortedPage(run, row.pattern, sorted.order, sorted.document, start, sorted.limit, sorted.controller.signal);
                }
                else {
                    const query = new URLSearchParams({ pattern: row.pattern, limit: String(controls.state.lines), continuous: view.scopeDocument == null ? '1' : '0', after: String(step < 0 ? view.previousAfter ?? -1 : view.next ?? row.sequence), q: view.query });
                    if (view.scopeDocument != null)
                        query.set('document', String(view.scopeDocument));
                    page = await request(`api/questions/runs/${run.id}/documents?${query}`);
                }
                next = step < 0 ? page.rows.findLast(row => !row.preview_omitted) : page.rows.find(row => !row.preview_omitted);
            }
            if (!next || epoch !== navigationEpoch || inspecting !== origin)
                return;
            const target = hitLocation(run, next, 'example');
            successor = next.sequence;
            await navigateView(hrefFor(run, page ? { ...target, returnTo: { ...concordanceFor(run), after: page.after, document: page.document } } : target), true);
            if (inspecting?.run.id === run.id && inspecting.row.sequence === next.sequence)
                window.scrollBy(0, tokenLab.getBoundingClientRect().top - top);
        }
        catch (error) {
            if (epoch === navigationEpoch && inspecting === origin) {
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
function selectToken(index) {
    if (!tokenData)
        return;
    tokenIndex = index;
    const token = tokenData.tokens[index], field = attributeKey, members = attributeMembers(token.attributes[field]);
    attributeMember = attributeMember !== undefined && members.includes(attributeMember) ? attributeMember : members[0];
    for (const button of $('#token-ribbon').querySelectorAll('button')) {
        const token = tokenData.tokens[Number(button.dataset.token)], surface = surfaceOf(token);
        button.classList.toggle('selected', token.index === index);
        button.setAttribute('aria-pressed', String(token.index === index));
        if (!surface.trim()) {
            const name = surface === '' ? (locale === 'ja' ? '空のトークン' : 'Empty token')
                : /^\u3000+$/.test(surface) ? (locale === 'ja' ? '全角空白' : 'Ideographic space')
                    : (locale === 'ja' ? '空白' : 'Whitespace');
            button.lang = locale;
            button.setAttribute('aria-label', name);
        }
    }
    const details = detailsOf(tokenData.tokens, index, inspecting?.row ?? { span: { start: 0, end: 0 } }, config?.value_names, locale, t('root'));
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
        const unit = words(tokenData.tokens.slice(span.start, end)) + (end < span.end ? '…' : '');
        return [`<li><strong>${escape(span.kind)} #${id}</strong> ${escape(unit)}${span.label ? ` (${escape(span.label)})` : ''}${span.head != null ? ` · ${locale === 'ja' ? '主辞' : 'head'} ${escape(surfaceOf(tokenData.tokens[span.head]))}` : ''}${span.governor != null ? ` → #${span.governor}` : ''}</li>`];
    }).join('');
    attributes.innerHTML = `<details><summary>${locale === 'ja' ? '詳しく' : 'Details'}</summary><p class="attribute-span">${escape(place)}</p>${annotations ? `<ul>${annotations}</ul>` : ''}<div class="attribute-basics">${details.basics.map(row).join('')}</div>${details.all ? `<details class="attribute-more"><summary>${locale === 'ja' ? '全属性' : 'All attributes'} (${details.all.length})</summary><div class="attribute-all">${details.all.map(row).join('')}</div></details>` : ''}</details>`;
    attributes.querySelector(':scope>details').open = more;
    const all = attributes.querySelector('.attribute-more');
    if (all)
        all.open = expanded;
    $('#attribute-remix').disabled = attributeMember === undefined || conditions.some(condition => condition.tokenIndex === tokenIndex && condition.key === field && condition.value === attributeMember);
    renderComposer();
}
let dependencyChoice = null;
const ARC_STEP = 26, ARC_LABEL = 18, TREE_ROW = 26, TREE_COLUMN = 9;
const arcLayouts = new WeakMap();
const svgNode = (name, attributes) => { const node = document.createElementNS('http://www.w3.org/2000/svg', name); for (const [key, value] of Object.entries(attributes))
    node.setAttribute(key, String(value)); return node; };
function drawArcs(chips) {
    const arcs = arcLayouts.get(chips);
    if (!arcs)
        return;
    chips.querySelector(':scope>svg')?.remove();
    const items = [...chips.querySelectorAll(':scope>[data-item]')], top = parseFloat(chips.style.paddingTop);
    const x = (position) => items[position].offsetLeft + items[position].offsetWidth / 2;
    const svg = svgNode('svg', { width: chips.scrollWidth, height: top, 'aria-hidden': 'true' });
    for (const arc of [...arcs].sort((a, b) => Number(a.bound) - Number(b.bound))) {
        const x1 = x(arc.from), x2 = x(arc.to), offset = x1 < x2 ? 4 : -4, y = top - 1, h = arc.level * ARC_STEP, kind = arc.bound ? 'dependency-arc bound' : 'dependency-arc';
        svg.append(svgNode('path', { class: kind, d: `M${x1 + offset},${y} C${x1 + offset},${y - h} ${x2 - offset},${y - h} ${x2 - offset},${y} M${x2 - offset - 4},${y - 7} L${x2 - offset},${y} L${x2 - offset + 4},${y - 7}` }));
        const label = svgNode('text', { class: kind, x: (x1 + x2) / 2, y: y - h * 0.75 - 4, 'text-anchor': 'middle' });
        label.textContent = arc.rel;
        const gloss = named('dep.rel', arc.rel);
        if (gloss) {
            const title = svgNode('title', {});
            title.textContent = gloss;
            label.append(title);
        }
        svg.append(label);
    }
    chips.prepend(svg);
}
const arcObserver = new ResizeObserver(entries => { for (const entry of entries)
    drawArcs(entry.target); });
addEventListener('beforeprint', () => { for (const chips of document.querySelectorAll('.dependency-chips'))
    drawArcs(chips); });
function relationCell(rel) { const gloss = named('dep.rel', rel); return gloss ? `${escape(gloss)} <code>${escape(rel)}</code>` : escape(rel); }
function relationGloss(rel) { const gloss = named('dep.rel', rel); return gloss ? ` <span class="dependency-gloss">${escape(gloss)}</span>` : ''; }
function roleTags(roles) { return roles.map(role => `<span class="dependency-role">${escape(role)}</span>`).join(''); }
function renderMatchValues() {
    const values = inspecting ? matchValues(inspecting.row, locale) : [];
    valueList.hidden = !values.length;
    valueList.innerHTML = values.map(({ label, value }) => `<div><dt>${escape(label)}</dt><dd>${escape(value)}</dd></div>`).join('');
}
function renderDependencies() {
    const tokens = tokenData?.tokens, row = inspecting?.row;
    const storedChunks = annotatedBunsetsu(tokenData?.spans ?? [], tokens ?? []);
    const wordEdges = !!tokens && hasDependencies(tokens);
    dependencyPanel.hidden = !tokens || !row || (!wordEdges && !storedChunks.length);
    if (!tokens || !row || dependencyPanel.hidden)
        return;
    const words = evidenceWords(row, tokens.length), byIndex = new Map(words.map(word => [word.index, word])), starts = storedChunks.length ? null : bunsetsuStarts(tokens);
    const view = wordEdges ? dependencyView(dependencyChoice, !!storedChunks.length || !!starts, compactLayout.matches) : 'bunsetsu';
    for (const button of dependencyPanel.querySelectorAll('[data-dependency-view]')) {
        button.hidden = button.dataset.dependencyView === 'bunsetsu' ? !starts && !storedChunks.length : !wordEdges;
        button.setAttribute('aria-pressed', String(button.dataset.dependencyView === view));
    }
    const diagram = $('#dependency-diagram'), value = (index, key) => { const value = tokens[index].attributes[key]; return typeof value === 'string' ? value : ''; };
    arcObserver.disconnect();
    if (view === 'vertical') {
        const arcs = verticalArcs(tokens, words), gutter = Math.max(0, ...arcs.map(arc => arc.column)) * TREE_COLUMN + 14;
        const svg = svgNode('svg', { width: gutter, height: tokens.length * TREE_ROW, 'aria-hidden': 'true' });
        for (const arc of [...arcs].sort((a, b) => Number(a.bound) - Number(b.bound))) {
            const y1 = (arc.from + .5) * TREE_ROW, y2 = (arc.to + .5) * TREE_ROW, x = gutter - 6 - arc.column * TREE_COLUMN;
            svg.append(svgNode('path', { class: arc.bound ? 'dependency-arc bound' : 'dependency-arc', d: `M${gutter},${y1} H${x} V${y2} H${gutter - 3} M${gutter - 8},${y2 - 4} L${gutter - 3},${y2} L${gutter - 8},${y2 + 4}` }));
        }
        diagram.innerHTML = `<div class="dependency-tree" style="--tree-row:${TREE_ROW}px;--tree-gutter:${gutter}px">${tokens.map((token, index) => { const word = byIndex.get(index); return `<span class="dependency-word${word?.inSpan ? ' in-span' : ''}${word?.roles.length ? ' bound' : ''}">${roleTags(word?.roles ?? [])}${escape(surfaceOf(token))}</span><span class="dependency-meta" title="${escape(named('dep.rel', value(index, 'dep.rel')) ?? '')}">${index + 1}${value(index, 'dep.head') === '0' ? '' : '→' + escape(value(index, 'dep.head'))}${relationGloss(value(index, 'dep.rel'))} ${escape(value(index, 'upos'))} ${escape(value(index, 'dep.rel'))}</span>`; }).join('')}</div>`;
        diagram.firstElementChild.prepend(svg);
    }
    else {
        const units = view === 'bunsetsu' && storedChunks.length ? storedChunks : dependencyUnits(tokens, view === 'bunsetsu' ? starts : null), { items, arcs } = focusLayout(units, words);
        const gap = (count) => locale === 'ja' ? `… ${count}${view === 'bunsetsu' ? '文節' : '語'} …` : `… ${count} ${view === 'bunsetsu' ? 'bunsetsu' : count === 1 ? 'word' : 'words'} …`;
        const chips = document.createElement('div');
        chips.className = 'dependency-chips';
        chips.style.paddingTop = `${Math.max(0, ...arcs.map(arc => arc.level)) * ARC_STEP + ARC_LABEL}px`;
        chips.innerHTML = items.map((item, position) => {
            if (item.kind === 'gap')
                return `<span class="dependency-gap" data-item="${position}">${escape(gap(item.count))}</span>`;
            const unit = units[item.unit], held = [];
            let text = '';
            for (let index = unit.first; index <= unit.last; index++) {
                text += (index > unit.first && tokens[index].space_before ? ' ' : '') + surfaceOf(tokens[index]);
                const word = byIndex.get(index);
                if (word)
                    held.push(word);
            }
            const roles = held.flatMap(word => word.roles);
            return `<span class="dependency-chip${held.some(word => word.inSpan) ? ' in-span' : ''}${roles.length ? ' bound' : ''}" data-item="${position}"><span>${roleTags(roles)}${escape(text)}</span><small>${escape([...new Set(held.map(word => value(word.index, 'upos')))].join(' '))}</small></span>`;
        }).join('');
        diagram.replaceChildren(chips);
        arcLayouts.set(chips, arcs);
        arcObserver.observe(chips);
    }
    $('#dependency-evidence').innerHTML = words.map(word => `<tr${word.inSpan ? ' class="in-span"' : ''}><td>${word.index + 1}</td><td>${escape(named('upos', value(word.index, 'upos')) ?? value(word.index, 'upos'))}${word.roles.length ? ` <small class="role-names">${escape(word.roles.join(', '))}</small>` : ''}</td><td>${escape(surfaceOf(tokens[word.index]))}</td>${['lemma', 'upos'].map(key => `<td>${escape(value(word.index, key))}</td>`).join('')}<td>${escape(value(word.index, 'dep.head') === '0' ? t('root') : headLabel(tokens, word.index) ?? '—')}</td><td>${relationCell(value(word.index, 'dep.rel'))}</td></tr>`).join('');
    scrollCue();
}
compactLayout.addEventListener('change', () => { if (!dependencyChoice)
    renderDependencies(); });
const evidenceScroll = $('.dependency-evidence-scroll');
function scrollCue() { const { scrollLeft, scrollWidth, clientWidth } = evidenceScroll, left = scrollLeft > 1, right = scrollLeft + clientWidth < scrollWidth - 1; evidenceScroll.dataset.more = left && right ? 'both' : left ? 'left' : right ? 'right' : ''; }
evidenceScroll.addEventListener('scroll', scrollCue, { passive: true });
new ResizeObserver(scrollCue).observe(evidenceScroll);
dependencyPanel.addEventListener('click', event => { const button = event.target.closest('[data-dependency-view]'); if (!button)
    return; dependencyChoice = button.dataset.dependencyView; renderDependencies(); });
async function openOccurrence(run, target) {
    try {
        const query = new URLSearchParams({ pattern: target.pattern, sentence: String(target.sentence), roles: JSON.stringify(target.roles), analysis: target.analysis, fingerprint: target.fingerprint });
        const found = await request(`api/questions/runs/${run.id}/occurrence?${query}`);
        await navigateView(hrefFor(run, { kind: 'example', pattern: target.pattern, document: found.document, sequence: found.sequence, returnTo: { ...defaultView(), pattern: target.pattern } }), true, 'replace');
        if (!tokenLab.hidden && !tokenLab.contains(document.activeElement)) {
            const heading = $('#token-origin');
            heading.tabIndex = -1;
            heading.focus({ preventScroll: true });
            tokenLab.scrollIntoView({ block: 'nearest' });
        }
        return true;
    }
    catch (error) {
        const detail = error instanceof ServiceError && error.status === 404 ? t('occurrenceNotFound') : error instanceof ServiceError && error.status === 409 && /frequency table/.test(error.message) ? t('occurrenceChanged') : errorMessage(error);
        $('#error').hidden = false;
        $('#error').textContent = `${t('occurrenceMissing')} ${detail}`;
        return false;
    }
}
let readerEpoch = 0;
function openReader() { const reader = $('#inspector'); tokenLab.after(reader); reader.show(); reader.setAttribute('aria-modal', 'false'); tokenLab.classList.add('reading'); tokenLab.scrollIntoView({ block: 'start' }); }
readerPanel.addEventListener('close', () => tokenLab.classList.remove('reading'));
async function readDocument(scope, path = null) {
    const epoch = ++readerEpoch;
    const inspection = readerTarget ?? inspecting;
    if (!inspection)
        return;
    const { run, row } = inspection;
    renderSourceLinks(readerSourceLinks, row);
    const target = $('#document-body'), title = documentTitle(row);
    readerStatus.classList.remove('error');
    readerStatus.textContent = locale === 'ja' ? `${title}を読み込んでいます…` : `Loading ${title}…`;
    target.setAttribute('aria-busy', 'true');
    const targetKey = `${run.id}:${row.corpus_sentence_ordinal}`;
    for (const button of target.querySelectorAll('button')) {
        if (!readerDisabled.has(button))
            readerDisabled.set(button, button.disabled);
        button.disabled = readerContentKey !== targetKey || readerDisabled.get(button);
    }
    if (!readerContentKey) {
        $('#inspect-title').textContent = title;
        $('#inspect-origin').textContent = row.pattern;
        target.textContent = t('loadingRead');
    }
    try {
        const url = path ?? `api/read/${run.dataset}/${row.corpus_sentence_ordinal}/${row.span.start}/${row.span.end}/${scope}`;
        const response = await fetch(serviceURL(url));
        if (!response.ok)
            throw new Error(`HTTP ${response.status}`);
        const html = await response.text();
        if ((readerTarget ?? inspecting) !== inspection || epoch !== readerEpoch)
            return;
        const parsed = new DOMParser().parseFromString(html, 'text/html');
        parsed.querySelectorAll('script,style').forEach(element => element.remove());
        await localizeReader(parsed.body);
        if ((readerTarget ?? inspecting) !== inspection || epoch !== readerEpoch)
            return;
        const header = parsed.body.querySelector('header');
        header?.querySelector('h1,h2,h3')?.remove();
        header?.querySelector('.reading-source')?.remove();
        target.replaceChildren(...parsed.body.childNodes);
        renderReaderMetadata(row);
        readerContentKey = `${run.id}:${row.corpus_sentence_ordinal}`;
        $('#inspect-title').textContent = title;
        $('#inspect-origin').textContent = row.pattern;
        readerStatus.replaceChildren();
        for (const button of target.querySelectorAll('[hx-get]')) {
            const href = button.getAttribute('hx-get');
            button.removeAttribute('hx-get');
            button.addEventListener('click', event => { const owner = readerTarget ?? inspecting; if (!owner || `${owner.run.id}:${owner.row.corpus_sentence_ordinal}` !== targetKey) {
                event.preventDefault();
                return;
            } void readDocument(scope, href); });
        }
    }
    catch (error) {
        if ((readerTarget ?? inspecting) !== inspection || epoch !== readerEpoch)
            return;
        readerStatus.classList.add('error');
        readerStatus.textContent = (locale === 'ja' ? `${title}を読み込めませんでした。` : `Could not load ${title}. `) + errorMessage(error) + (readerContentKey ? (locale === 'ja' ? ' 前の原文を表示しています。' : ' Previous text remains visible. ') : ' ');
        if (!readerContentKey)
            target.replaceChildren();
        const retry = document.createElement('button');
        retry.type = 'button';
        retry.dataset.readRetry = '';
        retry.textContent = locale === 'ja' ? '原文を再読み込み' : 'Retry reading';
        retry.addEventListener('click', () => readDocument(scope, path));
        readerStatus.append(retry);
    }
    finally {
        if ((readerTarget ?? inspecting) === inspection && epoch === readerEpoch)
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
        const response = await fetch(serviceURL(`assets/i18n/${requested}.json`));
        dict = await response.json();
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
async function replay() {
    if (!recorded.length || activeId)
        return;
    const epoch = ++replayEpoch;
    isReplay = true;
    $('#replay-note').hidden = false;
    const frames = recorded.slice();
    const final = frames.at(-1);
    state = begin(state, runningSnapshot(final.id, final));
    for (const frame of frames) {
        if (epoch !== replayEpoch)
            return;
        state = receive(state, frame);
        render();
        await new Promise(resolve => setTimeout(resolve, Math.max(100, Math.min(700, 9000 / frames.length))));
    }
    isReplay = false;
    render();
}
function questionDocument(overrides = {}) {
    const source = $('#source').value;
    const digest = draftVectors(source);
    return { format: 'lingrep.question/v1', ...(draftOverlaps ? { overlaps: draftOverlaps } : {}), ...(digest ? { vectors_blake3: digest } : {}), evidence: displayedEvidence()?.id ?? '', view: JSON.stringify(viewLocation), question: '', sections: JSON.stringify(sectionLinks()), ...(documentSections.size && state.current ? { attempt: state.current.id } : {}), source, ...limitFields(), corpus: $('#corpus').value, analysis: analysisExpectation ?? config.datasets[$('#corpus').value].analysis_identity ?? '', where: controls.where(), ...controls.entries(), ...(keptPresentation !== null ? { presentation: keptPresentation } : {}), ...overrides };
}
function limitFields() { const limit = activeLimit(); return { ...(limit?.pattern ? { pattern: limit.pattern } : {}), ...(limit?.document != null ? { document: limit.document } : {}) }; }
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
    testBuilder.hidden = !conditions.length;
    if (!conditions.length)
        return;
    $('ol', testBuilder).innerHTML = conditions.map((condition, index) => `<li><span>${escape(tokenData?.tokens[condition.tokenIndex] ? surfaceOf(tokenData.tokens[condition.tokenIndex]) : '')} · <code>${escape(condition.key)}=${escape(condition.value)}</code></span> <button type="button" data-remove-condition="${index}" aria-label="${escape((locale === 'ja' ? '条件を削除: ' : 'Remove condition: ') + condition.key + '=' + condition.value)}">${locale === 'ja' ? '削除' : 'Remove'}</button></li>`).join('');
    for (const button of testBuilder.querySelectorAll('[data-remove-condition]'))
        button.addEventListener('click', () => { conditions = conditions.filter((_, index) => index !== Number(button.dataset.removeCondition)); selectToken(tokenIndex); });
    $('#pattern-preview').textContent = patternSource(conditions);
    $('#use-pattern').textContent = locale === 'ja' ? 'このパターンで検索' : 'Search this pattern';
    $('#clear-pattern').textContent = locale === 'ja' ? '条件を消去' : 'Clear conditions';
}
$('#attribute-remix').addEventListener('click', () => {
    if (!inspecting || !tokenData)
        return;
    const key = attributeKey, value = attributeMember;
    if (value === undefined)
        return;
    conditions = addCondition(conditions, { tokenIndex, key, value });
    selectToken(tokenIndex);
});
$('#clear-pattern').addEventListener('click', () => { conditions = []; selectToken(tokenIndex); });
$('#use-pattern').addEventListener('click', () => {
    if (!inspecting || !conditions.length)
        return;
    const run = inspecting.run, recipe = recipeFor(run);
    draftOverlaps = recipe.overlaps;
    vectorsExpectation = recipe.vectors_blake3;
    analysisExpectation = run.contract_run?.analysis_identity ?? null;
    const origin = { parent: run.id, view: hitLocation(run, inspecting.row, 'example'), label: `${documentTitle(inspecting.row)} · ${inspecting.row.surface}` };
    setSource(patternSource(conditions));
    $('#corpus').value = run.dataset;
    controls.restore(new URLSearchParams({ ...controls.entries(), metadata: '{}', raw: run.where }));
    updateCorpus();
    updateDraft();
    const pending = search(undefined, origin), navigation = navigationEpoch;
    void pending.then(() => { const current = state.current; if (navigation === navigationEpoch && current && documentSections.get(current.id)?.origin === origin) {
        viewEvidence = current;
        viewLocation = defaultView();
        window.history.pushState(null, '', hrefFor(current, viewLocation));
        updateDraft();
        const panel = panels.get(current.id);
        panel?.scrollIntoView({ block: 'start' });
        panel?.querySelector('.section-origin a')?.focus({ preventScroll: true });
    } });
});
$('#timeline').addEventListener('input', () => { if (activeId || !recorded.length)
    return; ++replayEpoch; isReplay = true; state = { ...state, previous: state.completed, current: recorded[Number($('#timeline').value)] }; $('#replay-note').hidden = false; render(); });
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
$('#behavior').addEventListener('change', () => { updateDraft(); render(true); });
$('#cancel').addEventListener('click', async () => {
    if (restoreController) {
        restoreController.abort();
        return;
    }
    if (isReplay) {
        ++replayEpoch;
        isReplay = false;
        state = { ...state, current: state.completed };
        $('#replay-note').hidden = true;
        render();
        return;
    }
    if (activeId) {
        $('#cancel').disabled = true;
        try {
            await post(`api/questions/runs/${activeId}/cancel`);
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
$('#token-attributes').addEventListener('click', event => { const button = event.target.closest('[data-attribute]'); if (!button)
    return; attributeKey = button.dataset.attribute; attributeMember = button.dataset.member; const all = !!button.closest('.attribute-all'); selectToken(tokenIndex); [...$('#token-attributes').querySelectorAll(all ? '.attribute-all [data-attribute]' : '.attribute-basics [data-attribute]')].find(item => item.dataset.attribute === attributeKey && item.dataset.member === attributeMember)?.focus({ preventScroll: true }); });
$('#inspector').addEventListener('close', () => { ++readerEpoch; if (viewLocation.kind === 'reader' && inspecting)
    void navigateView(hrefFor(inspecting.run, viewLocation.returnTo), true, 'replace'); if (document.activeElement === document.body)
    $('#results').focus({ preventScroll: true }); });
$('#replay').addEventListener('click', replay);
document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && $('#inspector').open) {
        $('#inspector').close();
        event.preventDefault();
    }
    else if (event.key === 'Escape' && !event.defaultPrevented && !tokenLab.hidden && (tokenLab.contains(document.activeElement) || !document.activeElement?.closest('input,textarea,select,[contenteditable]:not([contenteditable=false]),dialog'))) {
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
function displayedEvidence() {
    if (viewEvidence)
        return viewEvidence;
    if (inspecting && !tokenLab.hidden)
        return inspecting.run;
    return visible(state, $('#behavior').value);
}
function concordanceFor(run) {
    const pattern = selection.get(run.id) ?? run.definitions[0] ?? '', page = documentView(run, pattern);
    const layout = resultLayout(run), sort = layout === 'kwic' ? resultOrders.get(run.id) : undefined;
    const sorted = sortedViews.get(run.id);
    const work = workView(page);
    return {
        kind: 'concordance', layout, pattern, scopeDocument: layout === 'works' ? null : page.scopeDocument,
        returnAfter: page.returnAfter, document: null, after: layout === 'works' ? work.after : sort ? (sorted?.page?.start ?? sorted?.start ?? 0) : page.after,
        ...(sort ? { sort } : {}),
        filter: filters.get(run.id) ?? '',
        ...(layout === 'works' && work.overview ? { workOverview: true } : {}),
        ...(layout === 'works' && preferredWorkContext !== DEFAULT_WORK_CONTEXT ? { workContext: preferredWorkContext } : {}),
    };
}
function hitLocation(run, row, kind) {
    const example = { kind: 'example', pattern: row.pattern, document: row.document_ordinal, sequence: row.sequence, returnTo: concordanceFor(run) };
    return kind === 'example' ? example : { ...example, kind: 'reader', returnTo: example };
}
function hrefFor(run, view) {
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
    return locationHash(params, run.id, view);
}
async function readRun(identifier) {
    const run = parseSnapshot(await request(`api/questions/runs/${encodeURIComponent(identifier)}`));
    if (!Object.hasOwn(config.datasets, run.dataset) || run.contract_run && config.datasets[run.dataset].analysis_identity != null && config.datasets[run.dataset].analysis_identity !== run.contract_run.analysis_identity)
        throw new Error('The corpus for this saved question is unavailable.');
    return run;
}
function questionParams(url, run) {
    const params = new URLSearchParams(url.hash.slice(1));
    resolveCatalog(params, servedCatalog());
    const overlaps = recipeFor(run).overlaps;
    if (overlaps && !params.has('overlaps'))
        params.set('overlaps', overlaps);
    if (!params.has('source'))
        params.set('source', run.source);
    if (!params.has('corpus'))
        params.set('corpus', run.dataset);
    if (!Object.hasOwn(config.datasets, params.get('corpus')))
        throw new Error('The corpus for this question is not registered.');
    if (!params.has('metadata') && !params.has('raw')) {
        params.set('metadata', '{}');
        params.set('raw', run.where);
    }
    return params;
}
async function readLocatedMatch(run, pattern, target) {
    const params = new URLSearchParams({ pattern, document: String(target.document), after: String(target.sequence == null ? -1 : target.sequence - 1), limit: '1' });
    const row = byWork(run) && !entryShown(run)
        ? (await request(`api/questions/runs/${run.id}/work-results?${params}`)).groups[0]?.rows[0]
        : (await request(`api/questions/runs/${run.id}/documents?${params}`)).rows[0];
    return target.sequence === null || row?.sequence === target.sequence ? row : undefined;
}
async function applyView(run, target, pin = true, epoch = ++navigationEpoch) {
    if (run.phase === 'complete' && target.pattern && !run.definitions.includes(target.pattern) && !Object.hasOwn(run.counts, target.pattern))
        throw new Error('This pattern is not part of the saved question.');
    viewEvidence = pin ? run : null;
    viewLocation = target;
    const parent = target.kind === 'concordance' ? target : target.returnTo;
    const context = parent.kind === 'concordance' ? parent : parent.returnTo;
    const layout = context.scopeDocument != null || context.sort ? 'kwic' : context.layout ?? (target.kind !== 'concordance' || context.after >= 0 || context.document != null || context.filter ? 'kwic' : resultLayout(run));
    const changedLayout = layout !== resultLayout(run);
    resultLayouts.set(run.id, layout);
    if (layout === 'works')
        preferredWorkContext = context.workContext ?? DEFAULT_WORK_CONTEXT;
    if (target.kind !== 'reader' && $('#inspector').open)
        $('#inspector').close();
    if (target.kind === 'reader' && target.returnTo.kind === 'example') {
        const origin = target.returnTo;
        if (!inspecting || inspecting.run.id !== run.id || inspecting.row.sequence !== origin.sequence) {
            await applyView(run, origin, pin, epoch);
            if (epoch !== navigationEpoch)
                return;
            viewLocation = target;
        }
        const row = inspecting?.run.id === run.id && inspecting.row.sequence === target.sequence
            ? inspecting.row : await readLocatedMatch(run, target.pattern, target);
        if (epoch !== navigationEpoch)
            return;
        if (!row)
            throw new Error('This saved location has no match. Choose another document.');
        readerTarget = { run, row };
        viewLocation = { ...target, sequence: row.sequence, returnTo: origin.sequence == null && inspecting ? { ...origin, sequence: inspecting.row.sequence } : origin };
        if (!readerPanel.open)
            openReader();
        updateReaderNavigation();
        await readDocument('document');
        updateDraft();
        return;
    }
    if (!changedLayout && target.kind !== 'concordance' && inspecting?.run.id === run.id && target.sequence === inspecting.row.sequence && !tokenLab.hidden) {
        $('#close-inspector').setAttribute('href', hrefFor(run, target.kind === 'reader' ? target.returnTo : target));
        if (target.kind === 'reader') {
            readerTarget = inspecting;
            if (!$('#inspector').open)
                openReader();
            updateReaderNavigation();
            await readDocument('document');
        }
        updateDraft();
        return;
    }
    const returnFocus = target.kind === 'concordance' && inspecting?.run.id === run.id && tokenLab.contains(document.activeElement) ? inspecting.row.sequence : null;
    ++inspectionEpoch;
    inspectionFailure = null;
    if (target.kind === 'concordance' || inspecting?.run.id !== run.id) {
        tokenLab.hidden = true;
        inspecting = null;
    }
    const pattern = target.pattern || run.definitions[0] || '';
    selection.set(run.id, pattern);
    filters.set(run.id, context.filter);
    const page = documentView(run, pattern), scope = context.scopeDocument ?? null;
    const work = workView(page), grouped = byWork(run) && !entryShown(run);
    if (grouped && pattern && (work.after !== context.after || work.overview !== !!context.workOverview)) {
        void loadWorkPage(null, run, pattern, work, context.after, !!context.workOverview);
    }
    if (grouped && target.kind === 'concordance' && returnFocus === null)
        work.pinned = null;
    if (page.loading) {
        ++page.epoch;
        page.loading = false;
        page.request = null;
    }
    const order = layout === 'kwic' && !entryShown(run) && run.phase === 'complete' ? context.sort : undefined;
    const needsPage = !order && !byWork(run) && run.phase === 'complete' && (page.documents === null || page.scopeDocument !== scope || page.after !== context.after || context.document != null && context.document !== page.document);
    if (order) {
        resultOrders.set(run.id, order);
        if (page.scopeDocument !== scope) {
            page.scopeDocument = scope;
            page.documents = null;
            page.error = null;
        }
    }
    else {
        resultOrders.delete(run.id);
        clearSortedView(run.id);
    }
    const ordered = order ? loadSortedPage(run, pattern, order, scope, Math.max(0, context.after)) : null;
    page.returnAfter = context.returnAfter ?? -1;
    render();
    const panel = panels.get(run.id);
    if (!panel)
        return;
    if (ordered?.task)
        await ordered.task;
    else if (needsPage)
        await loadDocumentPage(panel, run, pattern, context.document, context.after, null, scope);
    else if (grouped && work.loading)
        await work.loading;
    if (epoch !== navigationEpoch)
        return;
    if (returnFocus != null && document.activeElement === document.body)
        (panel.querySelector(`[data-sequence="${returnFocus}"]`) ?? $('#results')).focus({ preventScroll: true });
    if (target.kind !== 'concordance') {
        const matchesTarget = (row) => target.sequence != null && row.sequence === target.sequence;
        let row = grouped ? work.groups.flatMap(group => group.rows).find(matchesTarget)
            : (ordered?.page?.rows ?? page.rows).find(matchesTarget) ?? run.rows[pattern]?.find(matchesTarget);
        if (!row && inspecting?.run.id === run.id && matchesTarget(inspecting.row) && (!grouped || inspecting.row.work_location))
            row = inspecting.row;
        if (!row && run.phase !== 'complete') {
            pendingView = target;
            return;
        }
        if (!row)
            row = await readLocatedMatch(run, pattern, target);
        if (epoch !== navigationEpoch)
            return;
        if (!row)
            throw new Error('This saved location has no match. Choose another document.');
        const entryRow = entryShown(run) && entryLines.lines[entryLines.at].sentence === row.corpus_sentence_ordinal ? panel.querySelector(`[data-entry-line="${entryLines.at}"]`) : null;
        let link = entryRow ?? panel.querySelector(`[data-sequence="${row.sequence}"]`);
        if (!link && grouped) {
            work.pinned = row;
            renderLines(panel, run);
            link = panel.querySelector(`[data-sequence="${row.sequence}"]`);
        }
        else if (!link) {
            filters.set(run.id, '');
            if (ordered)
                renderLines(panel, run);
            else
                await loadDocumentPage(panel, run, pattern, scope == null ? null : row.document_ordinal, row.sequence - 1, null, scope);
            link = panel.querySelector(`[data-sequence="${row.sequence}"]`);
        }
        if (epoch !== navigationEpoch || !link)
            return;
        viewLocation = target.kind === 'reader' && target.returnTo.kind === 'example' && target.returnTo.sequence == null ? { ...target, sequence: row.sequence, returnTo: { ...target.returnTo, sequence: row.sequence } } : { ...target, sequence: row.sequence };
        await inspect(run, row, link);
        if (epoch !== navigationEpoch)
            return;
        if (target.kind === 'reader') {
            readerTarget = { run, row };
            if (!$('#inspector').open)
                openReader();
            updateReaderNavigation();
            await readDocument('document');
        }
    }
    updateDraft();
}
async function navigateView(href, preserveDraft = false, historyMode = 'push') {
    const epoch = ++navigationEpoch;
    pendingView = null;
    pendingOccurrence = null;
    if (isReplay) {
        ++replayEpoch;
        isReplay = false;
        state = { ...state, current: state.completed };
        $('#replay-note').hidden = true;
    }
    try {
        const url = new URL(href, location.href), params = new URLSearchParams(url.hash.slice(1)), identifier = params.get('evidence');
        if (!identifier)
            throw new Error('This link has no saved question.');
        const target = parseView(params.get('view'));
        const run = [viewEvidence, state.current, state.previous, state.completed, inspecting?.run, documentSections.get(identifier)?.run].find(run => run?.id === identifier) ?? await readRun(identifier);
        if (epoch !== navigationEpoch)
            return;
        if (!preserveDraft) {
            analysisExpectation = run.contract_run?.analysis_identity ?? null;
            const question = questionParams(url, run);
            vectorsExpectation = question.get('vectors_blake3') ?? recipeFor(run).vectors_blake3;
            draftOverlaps = overlapOverride(question.get('overlaps') ?? undefined);
            setSource(question.get('source') ?? run.source);
            $('#corpus').value = question.get('corpus') ?? run.dataset;
            restoreLimit(question);
            controls.restore(question);
            updateCorpus();
        }
        if (historyMode !== 'none')
            window.history[historyMode === 'push' ? 'pushState' : 'replaceState'](null, '', url.href);
        await applyView(run, target, true, epoch);
    }
    catch (error) {
        if (epoch !== navigationEpoch)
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
    const pending = navigateView(link.href, true), navigation = navigationEpoch;
    void pending.then(() => {
        if (navigation === navigationEpoch && link.hasAttribute('data-section-origin') && inspecting) {
            const panel = panels.get(inspecting.run.id);
            const row = panel?.querySelector(`[data-sequence="${inspecting.row.sequence}"]`);
            row?.scrollIntoView({ block: 'center' });
            row?.focus({ preventScroll: true });
        }
        if (navigation === navigationEpoch && link.hasAttribute('data-work-page')) {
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
    viewLocation = initialView;
    const seededQuestion = !!seed && !params.has('evidence') && !params.has('attempt') && !params.has('sections');
    if (params.get('fresh') === '1')
        for (const name of ['run', 'completed', 'replay', 'sections'])
            sessionStorage.removeItem(`ling-questions-${name}`);
    $('#corpus').innerHTML = Object.entries(config.datasets).map(([key, dataset]) => `<option value="${escape(key)}">${escape(dataset.label)}</option>`).join('');
    savedManifest = parseSections(params.get('sections') ?? (params.get('fresh') === '1' || seededQuestion ? null : sessionStorage.getItem('ling-questions-sections')));
    const recipe = savedManifest.find(link => link.id === params.get('evidence'))?.recipe;
    const addressed = params.get('attempt') ?? params.get('evidence');
    const addressedSource = params.get('source');
    if (addressedSource !== null) {
        savedManifest = savedManifest.map(link => link.id === addressed && !link.recipe ? {
            ...link,
            recipe: {
                source: addressedSource,
                dataset: params.get('corpus') ?? Object.keys(config.datasets)[0],
                where: params.get('where') ?? params.get('raw') ?? '',
                analysis: params.get('analysis') || null,
                ...(params.get('vectors_blake3') ? { vectors_blake3: params.get('vectors_blake3') } : {}),
                ...(params.has('overlaps') ? { overlaps: overlapOverride(params.get('overlaps')) } : {}),
                ...addressLimit(params),
            },
        } : link);
    }
    if (recipe) {
        const settings = {
            source: recipe.source, corpus: recipe.dataset, raw: recipe.where, analysis: recipe.analysis ?? '',
            ...(recipe.vectors_blake3 ? { vectors_blake3: recipe.vectors_blake3 } : {}),
            ...(recipe.overlaps ? { overlaps: recipe.overlaps } : {}),
        };
        for (const [key, value] of Object.entries(settings)) {
            if (!params.has(key) && (key !== 'raw' || !params.has('metadata')))
                params.set(key, value);
        }
    }
    const corpus = params.get('corpus') ?? Object.keys(config.datasets)[0];
    if (!corpus || !Object.hasOwn(config.datasets, corpus))
        throw new Error('The corpus for this question is not registered.');
    $('#corpus').value = corpus;
    analysisExpectation = params.get('analysis') || null;
    vectorsExpectation = params.get('vectors_blake3') ?? undefined;
    draftOverlaps = overlapOverride(params.get('overlaps') ?? undefined);
    setSource(params.get('source') ?? config.source);
    controls = initQuestion(config, { changed: updateDraft, viewChanged: () => render(true), search: () => search(), getLocale: () => locale }, params);
    if (['keep', 'live', 'compare'].includes(params.get('behavior') ?? ''))
        $('#behavior').value = params.get('behavior');
    const explicit = params.get('evidence'), attemptId = params.get('attempt') ?? (!explicit && !seededQuestion ? sessionStorage.getItem('ling-questions-run') : null), completedId = params.get('completed') ?? (!explicit && !seededQuestion ? sessionStorage.getItem('ling-questions-completed') : null);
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
            if (!savedManifest.some(link => link.id === id)) {
                const source = params.get('source');
                const where = controls.where();
                savedManifest = [...savedManifest, { id, origin: null, ...(source !== null ? { recipe: {
                                source, dataset: corpus, where, analysis: analysisExpectation,
                                ...(vectorsExpectation ? { vectors_blake3: vectorsExpectation } : {}),
                                ...(draftOverlaps ? { overlaps: draftOverlaps } : {}),
                                ...(id === (attemptId ?? explicit) ? addressLimit(params) : {}),
                            } } : {}) }];
            }
        }
    }
    let evidence = explicit ? loaded.get(explicit) ?? null : null;
    const previous = completedId ? loaded.get(completedId) ?? null : null;
    if (!evidence && !explicit)
        evidence = previous;
    const attempt = attemptId ? loaded.get(attemptId) ?? null : null, current = attempt ?? evidence;
    if (current) {
        const limit = addressLimit(params);
        if (!savedRecipe(current.id) && (limit.pattern || limit.document != null)
            && (addressed === current.id || params.get('source') === current.source)) {
            submittedRecipes.set(current.id, { ...recipeFor(current), ...limit });
        }
        for (const [key, value] of new URLSearchParams({ source: current.source, corpus: current.dataset, raw: current.where }))
            if (!params.has(key) && (key !== 'raw' || !params.has('metadata')))
                params.set(key, value);
        analysisExpectation = expectedAnalysis(params, current);
        vectorsExpectation = params.get('vectors_blake3') ?? recipeFor(current).vectors_blake3;
        draftOverlaps = overlapOverride(params.get('overlaps') ?? undefined) ?? recipeFor(current).overlaps;
        $('#corpus').value = params.get('corpus');
        setSource(params.get('source'));
        controls.restore(params);
    }
    state = { current: null, previous: null, completed: previous?.phase === 'complete' ? previous : evidence?.phase === 'complete' ? evidence : null };
    if (current) {
        if (savedManifest.length > 1)
            documentSections.set(current.id, { run: current, origin: savedManifest.find(link => link.id === current.id)?.origin ?? null });
        state = receive(begin(state, runningSnapshot(current.id, current)), current);
        if (current.phase === 'running') {
            activeId = current.id;
            connect(current.id);
        }
        else if (current.phase === 'complete')
            recorded = restoreReplay(current);
    }
    if (!recorded.length && state.completed)
        recorded = restoreReplay(state.completed);
    const follow = params.get('follow') === '1' || !explicit;
    viewEvidence = follow ? null : evidence;
    for (const link of savedManifest) {
        const run = loaded.get(link.id);
        if (run && savedManifest.length > 1)
            documentSections.set(link.id, { run, origin: link.origin });
    }
    await loadSavedSections();
    savedManifest = sectionLinks();
    try {
        sessionStorage.setItem('ling-questions-sections', JSON.stringify(savedManifest));
    }
    catch { }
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
    window.__probe = { get state() { return state; }, get recorded() { return recorded; }, get controls() { return controls; }, get view() { return viewLocation; }, search, questionDocument };
    if (current)
        await applyView(follow && current.phase === 'complete' && initialView.kind === 'concordance' ? current : evidence ?? current, follow && current.phase === 'complete' && initialView.kind === 'concordance' ? defaultView() : initialView, !follow);
    if (changedCatalog === null && !expired && !savedManifest.some(link => !availableRun(link.id)) && params.get('run') === '1' && (!current || current.source !== $('#source').value || current.dataset !== $('#corpus').value || current.where !== controls.where())) {
        await search(undefined, undefined, occurrence ?? undefined);
        pendingView = current ? defaultView() : initialView;
        if (occurrence) {
            pendingView = null;
            pendingOccurrence = occurrence;
        }
    }
    else if (occurrence && current?.phase === 'complete')
        await openOccurrence(current, occurrence);
}
init().catch(error => { $('#status').textContent = errorMessage(error); $('#run').disabled = true; $('#retry').hidden = true; });
