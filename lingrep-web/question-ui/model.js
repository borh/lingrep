export function overlapOverride(value) {
    if (value === undefined)
        return undefined;
    if (value === 'keep' || value === 'longest')
        return value;
    throw new Error('The overlap override must be keep or longest.');
}
/** The token's exact source text where the corpus carries `surface`, else its `text`. */
export const surfaceOf = (token) => { const surface = token.attributes.surface; return typeof surface === 'string' ? surface : token.attributes.text; };
/** The tokens as one text: their surfaces, with a space before each token after the first that the source separates from the one before it. */
export const textOf = (tokens) => tokens.map((token, at) => (at && token.space_before ? ' ' : '') + surfaceOf(token)).join('');
/** A sentence's text before, inside and after the tokens `start..end`. The three concatenate to `textOf(tokens)`: a space at either edge of the span belongs to the text outside it. */
export const textAround = (tokens, start, end) => [textOf(tokens.slice(0, start)) + (start > 0 && start < end && tokens[start]?.space_before ? ' ' : ''), textOf(tokens.slice(start, end)), (end > start && tokens[end]?.space_before ? ' ' : '') + textOf(tokens.slice(end))];
export const attributeMembers = (value) => value === undefined ? [] : typeof value === 'string' ? [value] : value;
export function workExcerpts(rows, context) {
    const windows = [];
    for (const row of rows) {
        const left = context ? row.left_context?.slice(-context) ?? [] : [];
        const tokens = row.preview_omitted ? [] : [...left, ...row.tokens, ...(row.right_context ?? []).slice(0, context)];
        const first = tokens[0]?.index, end = tokens.at(-1)?.index;
        let window = windows.at(-1);
        if (!window || first === undefined || window.end < 0 || first > window.end + 1
            || window.rows[0].corpus_sentence_ordinal !== row.corpus_sentence_ordinal) {
            window = { rows: [], tokens: new Map(), end: -1 };
            windows.push(window);
        }
        window.rows.push(row);
        for (const token of tokens)
            window.tokens.set(token.index, token);
        window.end = Math.max(window.end, end ?? -1);
    }
    return windows.map(({ rows, tokens }) => {
        const ordered = [...tokens.values()].sort((a, b) => a.index - b.index);
        const start = ordered[0]?.index ?? rows[0].span.start;
        const text = (from, to) => textOf(ordered.slice(from - start, to - start));
        const space = (at) => at > start && ordered[at - start]?.space_before ? ' ' : '';
        let written = start;
        const hits = rows.map(row => {
            const from = Math.max(written, row.span.start);
            const before = written < from ? space(written) + text(written, from) : '';
            const match = from < row.span.end ? text(from, row.span.end) : '';
            written = Math.max(written, row.span.end);
            return { row, before: before + (match ? space(from) : ''), text: match };
        });
        const end = start + ordered.length;
        return {
            hits,
            after: space(written) + text(written, end),
            cutBefore: ordered.length > 0 && start > 0,
            cutAfter: ordered.length > 0 && rows.some(row => (row.right_context?.at(-1)?.index ?? -1) >= end),
        };
    });
}
/** A run's failure text, translated when the server reports a known failure code. */
export const runError = (run, t) => run.error_code === 'analysis_changed' ? t('analysisChanged') : run.error_code === 'result_limit' ? t('resultLimit') : run.error;
export const errorMessage = (error) => error instanceof Error ? error.message : String(error);
export function element(selector, root = document) {
    const node = root.querySelector(selector);
    if (!node)
        throw new Error(`Missing interface element: ${selector}`);
    return node;
}
export function runningSnapshot(id, question) {
    return { ...question, id, phase: 'running', counts: {}, rows: {}, definitions: [], received: 0, version: 0, error: null, error_code: null, diagnostics: [], notices: [], contract_run: null };
}
const objectValue = (value) => typeof value === 'object' && value !== null && !Array.isArray(value);
const finiteNumber = (value) => typeof value === 'number' && Number.isFinite(value);
const tokenValue = (value) => objectValue(value) && Number.isSafeInteger(value.index) && Number(value.index) >= 0 && objectValue(value.attributes) && typeof value.attributes.text === 'string' && (value.space_before === undefined || typeof value.space_before === 'boolean') && Object.values(value.attributes).every(v => typeof v === 'string' || Array.isArray(v) && v.every(member => typeof member === 'string'));
function diagnosticValue(value) {
    if (!objectValue(value) || value.schema !== 'lingrep.diagnostic/v1' || value.type !== 'diagnostic' || !objectValue(value.data))
        return false;
    const data = value.data;
    if (!['stage', 'severity', 'message'].every(key => typeof data[key] === 'string'))
        return false;
    if (data.location == null)
        return true;
    if (!objectValue(data.location))
        return false;
    const location = data.location;
    if (!['line', 'column'].every(key => location[key] == null || Number.isSafeInteger(location[key]) && Number(location[key]) > 0))
        return false;
    const span = location.source_span;
    return span == null || objectValue(span) && Number.isSafeInteger(span.start) && Number.isSafeInteger(span.end) && Number(span.start) >= 0 && Number(span.end) >= Number(span.start);
}
function matchValue(value) {
    if (!objectValue(value) || !objectValue(value.span))
        return false;
    if (value.preview_omitted !== undefined && typeof value.preview_omitted !== 'boolean')
        return false;
    if (!['sequence', 'corpus_sentence_ordinal', 'document_ordinal'].every(key => finiteNumber(value[key])))
        return false;
    if (!['pattern', 'source_name', 'surface'].every(key => typeof value[key] === 'string'))
        return false;
    if (!finiteNumber(value.span.start) || !finiteNumber(value.span.end) || value.span.end < value.span.start)
        return false;
    return ['tokens', 'left_context', 'right_context'].every(key => value[key] === undefined && key !== 'tokens' || Array.isArray(value[key]) && value[key].every(tokenValue));
}
export const validVectorDigest = (value) => typeof value === 'string' && /^[0-9a-f]{64}$/.test(value);
const snapshotChecks = {
    id: v => typeof v === 'string', source: v => typeof v === 'string', dataset: v => typeof v === 'string', where: v => typeof v === 'string',
    phase: v => typeof v === 'string' && ['running', 'complete', 'failed', 'cancelled'].includes(v),
    received: finiteNumber, version: finiteNumber,
    diagnostics: v => Array.isArray(v) && v.every(diagnosticValue),
    notices: v => Array.isArray(v) && v.every(value => typeof value === 'string'),
    error: v => v === null || typeof v === 'string', error_code: v => v === null || v === 'analysis_changed' || v === 'vectors_changed' || v === 'result_limit', definitions: v => Array.isArray(v) && v.every(x => typeof x === 'string'),
    counts: v => objectValue(v) && Object.values(v).every(finiteNumber),
    contract_run: v => v === null || objectValue(v) && typeof v.analysis_identity === 'string' && (v.vectors_blake3 === undefined || validVectorDigest(v.vectors_blake3)) && (v.overlaps === undefined || v.overlaps === 'keep' || v.overlaps === 'longest'),
};
/** Every field of a run snapshot except `rows`, which an update carries as `append`. */
export const SNAPSHOT_FIELDS = Object.keys(snapshotChecks);
export function parseUpdate(text) {
    const value = JSON.parse(text);
    if (!objectValue(value) || typeof value.id !== 'string' || typeof value.reset !== 'boolean' || !objectValue(value.patch) || !objectValue(value.append))
        throw new Error('Invalid run update envelope.');
    if (value.patch.id !== undefined && value.patch.id !== value.id)
        throw new Error('Run update identity mismatch.');
    for (const [key, field] of Object.entries(value.patch))
        if (!Object.hasOwn(snapshotChecks, key) || !snapshotChecks[key](field))
            throw new Error(`Invalid run update field: ${key}.`);
    for (const rows of Object.values(value.append))
        if (!Array.isArray(rows) || !rows.every(matchValue))
            throw new Error('Invalid match records in run update.');
    if (Object.values(value.append).some(rows => rows.length) && !finiteNumber(value.patch.version))
        throw new Error('Match update has no version.');
    return value;
}
export function parseSnapshot(value) {
    if (!objectValue(value) || !objectValue(value.rows) || !SNAPSHOT_FIELDS.every(key => Object.hasOwn(value, key)))
        throw new Error('The saved result could not be read. Run the question again.');
    parseUpdate(JSON.stringify({ id: value.id, reset: true, patch: Object.fromEntries(Object.entries(value).filter(([key]) => key !== 'rows')), append: value.rows }));
    return value;
}
export function sourceSelection(source, span) {
    const bytes = new TextEncoder().encode(source);
    if (!Number.isSafeInteger(span.start) || !Number.isSafeInteger(span.end) || span.start < 0 || span.end < span.start || span.end > bytes.length)
        return null;
    const decoder = new TextDecoder('utf-8', { fatal: true });
    try {
        return [decoder.decode(bytes.subarray(0, span.start)).length, decoder.decode(bytes.subarray(0, span.end)).length];
    }
    catch {
        return null;
    }
}
const BASIC_ATTRIBUTES = ['surface', 'text', 'lemma', 'norm', 'upos', 'xpos', 'dep.head', 'dep.rel', 'unidic.cform', 'unidic.ctype', 'unidic.kana', 'unidic.pron', 'unidic.orthbase', 'unidic.lform', 'unidic.goshu', 'unidic.pos1', 'unidic.pos2', 'unidic.pos3', 'unidic.pos4', 'unidic.pronbase', 'unidic.kanabase'];
/** The token-detail rows' keys, at most 18, in reading order: the portable keys and the dependency, then UniDic's, then the token's others except raw CoNLL-U fields. A narrow panel shows the first rows only. */
export function basicAttributeKeys(attributes) {
    return [...BASIC_ATTRIBUTES.filter(key => key in attributes), ...Object.keys(attributes).filter(key => !BASIC_ATTRIBUTES.includes(key) && !key.startsWith('conllu.'))].slice(0, 18);
}
/** The offset of the line defining `name` in a catalog source (`name :=`, after an optional definition keyword), or -1. */
export function definitionOffset(source, name) {
    const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    return source.search(new RegExp(`^[ \\t]*(?:(?:pattern|fragment|lexicon|set)[ \\t]+)?${escaped}[ \\t]*:=`, 'm'));
}
export function parseStoredSentence(value) {
    if (!objectValue(value) || typeof value.analysis_identity !== 'string' || !Number.isSafeInteger(value.sentence) || Number(value.sentence) < 0 || !Array.isArray(value.tokens) || !value.tokens.every(tokenValue))
        throw new Error('The stored token analysis could not be read.');
    if (value.spans !== undefined) {
        const spans = value.spans, length = value.tokens.length;
        const validIndex = (index, limit) => Number.isSafeInteger(index) && Number(index) >= 0 && Number(index) < limit;
        if (!Array.isArray(spans) || !spans.every(span => objectValue(span) && typeof span.kind === 'string'
            && validIndex(span.start, length) && validIndex(span.end, length + 1) && Number(span.end) > Number(span.start)
            && (span.head == null || validIndex(span.head, Number(span.end)) && Number(span.head) >= Number(span.start))
            && (span.label == null || typeof span.label === 'string') && (span.governor == null || validIndex(span.governor, spans.length)))) {
            throw new Error('The stored sentence spans could not be read.');
        }
    }
    return value;
}
/** Returns definitions with counts at least half the largest positive count. */
export function overflowingDefinitions(counts) {
    const largest = Math.max(0, ...Object.values(counts));
    return largest > 0 ? Object.keys(counts).filter(name => counts[name] * 2 >= largest) : [];
}
const shellWord = (value) => "'" + value.replaceAll("'", "'\\''") + "'";
/** Builds a command that applies the scope clause and filters JSONL records by definition and document. */
export function cliCommand(where, limit, overlaps) {
    let command = 'ling --json matches --corpus CORPUS.lingcorpus --patterns query.lx --context 24';
    if (where)
        command += ' --where ' + shellWord(where);
    if (overlaps)
        command += ' --overlaps ' + overlaps;
    const tests = [
        ...(limit?.pattern ? [`.data.pattern == ${JSON.stringify(limit.pattern)}`] : []),
        ...(limit?.document != null ? [`.data.document_ordinal == ${limit.document}`] : []),
    ];
    if (tests.length)
        command += ' | jq -c ' + shellWord(`select(.type == "match" and ${tests.join(' and ')})`);
    return command;
}
const diagnosticMessages = {
    'invalid lingrep patterns syntax': {
        en: 'The pattern is not written correctly. Check that every bracket is closed and every definition ends with a period.',
        ja: 'パターンの書き方に誤りがあります。括弧が閉じているか、各定義がピリオドで終わっているかを確認してください。',
    },
};
/** Japanese for the compiler's full-width-character notes, matched on the note text the compiler writes. */
const noteMessages = [
    [/^`(.+)` \(U\+[0-9A-F]{4}\) is full-width; write the ASCII `(.)` instead$/u, found => `「${found[1]}」は全角文字です。半角の「${found[2]}」を入力してください。`],
    [/^`.+` \(U\+[0-9A-F]{4}\) is a full-width space; write an ASCII space instead$/u, () => '全角スペースではなく半角スペースで区切ってください。'],
];
function noteText(message, locale) {
    if (locale === 'ja')
        for (const [pattern, text] of noteMessages) {
            const found = message.match(pattern);
            if (found)
                return text(found);
        }
    return `${message}.`;
}
/** A catalog diagnostic as one located sentence in `locale`, followed by its notes; messages without a translation stay as the compiler wrote them. */
export function diagnosticText(diagnostic, locale) {
    const { line, column } = diagnostic.data.location ?? {};
    const message = [diagnosticMessages[diagnostic.data.message]?.[locale] ?? diagnostic.data.message, ...(diagnostic.data.related_locations ?? []).map(note => noteText(note.message, locale))].join(' ');
    if (!line)
        return message;
    const place = locale === 'ja' ? `${line} 行${column ? ` ${column} 文字目` : ''}` : `Line ${line}${column ? `, column ${column}` : ''}`;
    return `${place}: ${message}`;
}
export const LOCALE_KEY = 'lingrep-web:locale:v1';
/** The saved page language, shared with the other lingrep-web pages: that key, else this page's former `ling-questions-locale` key, else the browser language. */
export function storedLocale(storage, language) {
    for (const key of [LOCALE_KEY, 'ling-questions-locale']) {
        try {
            const stored = storage?.getItem(key);
            if (stored === 'ja' || stored === 'en')
                return stored;
        }
        catch { /* Fall through to the browser language. */ }
    }
    return language.toLowerCase().startsWith('ja') ? 'ja' : 'en';
}
/** The name a match's document is shown by: its metadata title, else its source name without a corpus file extension. */
export function documentTitle(row) {
    return row.source_metadata?.document?.title ?? row.source_name.replace(/\.(conllu|jsonl|txt|md|xml)$/i, '');
}
const DOI = /^(?:doi:|https?:\/\/(?:dx\.)?doi\.org\/)?(10\.\d{4,9}\/\S+)$/i;
const SORANOHA_ID = /^\d{6}_\d{6}$/;
const RELEASE_HASH = /^[0-9a-f]{64}$/;
function encodeFragmentPart(text) {
    return encodeURIComponent(text).replace(/-/g, '%2D');
}
function soranohaTextFragment(before, hit, after) {
    const cleanHit = hit.split(/[\r\n]/, 1)[0].trim();
    if (!cleanHit)
        return '';
    const prefix = [...(before.split(/[\r\n]/).at(-1) ?? '')].slice(-10).join('').trimStart();
    const suffix = [...(after.split(/[\r\n]/, 1)[0] ?? '')].slice(0, 10).join('').trimEnd();
    const parts = [];
    if (prefix)
        parts.push(`${encodeFragmentPart(prefix)}-`);
    parts.push(encodeFragmentPart(cleanHit));
    if (suffix)
        parts.push(`-${encodeFragmentPart(suffix)}`);
    return `#:~:text=${parts.join(',')}`;
}
function webUrl(value) {
    if (typeof value !== 'string')
        return null;
    try {
        const url = new URL(value);
        return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
    }
    catch {
        return null;
    }
}
function soranohaWorkLinks(doc, row, sentence) {
    const identifier = typeof doc.identifier === 'string' && SORANOHA_ID.test(doc.identifier) ? doc.identifier : null;
    const release = typeof doc.release === 'string' && RELEASE_HASH.test(doc.release) ? doc.release : null;
    if (!identifier || doc.url !== `https://soranoha.org/works/${identifier}/`)
        return null;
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
function doiLink(value) {
    const doi = typeof value === 'string' ? DOI.exec(value.trim())?.[1] : undefined;
    return doi ? { href: `https://doi.org/${doi.split('/').map(encodeURIComponent).join('/')}`, doi } : null;
}
/** The address a document metadata value links to: an http(s) `url` value, or a `doi` value resolved through doi.org; `null` for any other key or value. */
export function metadataValueLink(key, value) {
    if (key === 'url')
        return webUrl(value);
    if (key === 'doi')
        return doiLink(value)?.href ?? null;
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
export function sourceLinks(row, sentence) {
    const doc = row.source_metadata?.document;
    if (!doc)
        return { source: [], files: [], filesPinned: false };
    const soranoha = soranohaWorkLinks(doc, row, sentence);
    const source = soranoha ? [soranoha.reader] : [];
    const url = soranoha ? null : webUrl(doc.url);
    if (url)
        source.push({ kind: 'source', href: url, text: new URL(url).hostname.replace(/^www\./, '') });
    const doi = doiLink(doc.doi);
    if (doi)
        source.push({ kind: soranoha ? 'release-doi' : 'doi', href: doi.href, text: doi.doi });
    return { source, files: soranoha?.files ?? [], filesPinned: soranoha?.filesPinned ?? false };
}
