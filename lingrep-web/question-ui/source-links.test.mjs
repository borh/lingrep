import assert from 'node:assert/strict';
import test from 'node:test';
import { metadataValueLink, sourceLinks } from './model.js';

const RELEASE = 'c373bb085971c6a88d8aa1c164788c53ebf304ab501a6f5188c3077ac5482916';
const fragmentPart = text => encodeURIComponent(text).replace(/-/g, '%2D');
const fragment = (before, hit, after) => `#:~:text=${fragmentPart(before)}-,${fragmentPart(hit)},-${fragmentPart(after)}`;
const withDocument = document => ({ surface: '猫', source_metadata: { document } });

test('a Soranoha work gets reader, release-pinned plaintext and TEI, and release DOI links', () => {
  const row = {
    surface: '腰を抜かし',
    sentence_text: ['一週間ほど', '腰を抜かし', 'た事がある。'],
    source_metadata: {
      document: {
        title: '坊っちゃん',
        identifier: '000752_000148',
        release: RELEASE,
        url: 'https://soranoha.org/works/000752_000148/',
        doi: '10.5281/zenodo.23469644',
      },
    },
  };
  const text = fragment('一週間ほど', '腰を抜かし', 'た事がある。');
  assert.deepEqual(sourceLinks(row), {
    source: [
      { kind: 'soranoha-reader', href: `https://soranoha.org/works/000752_000148/read${text}`, atMatch: true },
      { kind: 'release-doi', href: 'https://doi.org/10.5281/zenodo.23469644', text: '10.5281/zenodo.23469644' },
    ],
    files: [
      { kind: 'plaintext', href: `https://soranoha.org/releases/${RELEASE}/works/000752_000148/plaintext${text}`, atMatch: true },
      { kind: 'tei', href: `https://soranoha.org/releases/${RELEASE}/works/000752_000148/tei`, atMatch: false },
    ],
    filesPinned: true,
  });
});

test('Soranoha text fragments are built from the given sentence, with hyphens escaped and context cut at code points', () => {
  const doc = { identifier: '000092_000879', url: 'https://soranoha.org/works/000092_000879/' };
  // In each context, the tenth UTF-16 code unit counted from the match is half of the surrogate pair for 𠮟 (U+20B9F).
  for (const [sentence, expected] of [
    [['前-文', 'D-7', '後-文'], fragment('前-文', 'D-7', '後-文')],
    [['𠮟いうえおかきくけこ', '叱る', 'あいうえおかきくけ𠮟こ'], fragment('𠮟いうえおかきくけこ', '叱る', 'あいうえおかきくけ𠮟')],
  ]) {
    assert.deepEqual(sourceLinks(withDocument(doc), sentence), {
      source: [{ kind: 'soranoha-reader', href: `https://soranoha.org/works/000092_000879/read${expected}`, atMatch: true }],
      files: [
        { kind: 'plaintext', href: `https://soranoha.org/works/000092_000879/plaintext${expected}`, atMatch: true },
        { kind: 'tei', href: 'https://soranoha.org/works/000092_000879/tei', atMatch: false },
      ],
      filesPinned: false,
    });
  }
});

test('a Soranoha work without its matched sentence gets links with no text fragment', () => {
  const doc = { identifier: '000092_000879', url: 'https://soranoha.org/works/000092_000879/' };
  assert.deepEqual(sourceLinks(withDocument(doc)), {
    source: [{ kind: 'soranoha-reader', href: 'https://soranoha.org/works/000092_000879/read', atMatch: false }],
    files: [
      { kind: 'plaintext', href: 'https://soranoha.org/works/000092_000879/plaintext', atMatch: false },
      { kind: 'tei', href: 'https://soranoha.org/works/000092_000879/tei', atMatch: false },
    ],
    filesPinned: false,
  });
});

test('any other document gets links for an http(s) url and a DOI, and none for other values', () => {
  for (const [document, expected] of [
    [{ title: 'Test' }, []],
    [
      { identifier: '000092_000879', url: 'https://example.org/works/000092_000879/#p3' },
      [{ kind: 'source', href: 'https://example.org/works/000092_000879/#p3', text: 'example.org' }],
    ],
    [
      { identifier: '000092_000879', release: RELEASE, url: 'https://example.org/a' },
      [{ kind: 'source', href: 'https://example.org/a', text: 'example.org' }],
    ],
    [{ url: 'http://www.example.org/a' }, [{ kind: 'source', href: 'http://www.example.org/a', text: 'example.org' }]],
    [{ url: 'javascript:alert(1)' }, []],
    [{ url: 'example.org/a' }, []],
    [{ url: 42 }, []],
    [{ url: ['https://example.org/a'] }, []],
    [{ doi: 'https://doi.org/10.1000/a#b' }, [{ kind: 'doi', href: 'https://doi.org/10.1000/a%23b', text: '10.1000/a#b' }]],
    [{ doi: 'doi:10.1000/xyz' }, [{ kind: 'doi', href: 'https://doi.org/10.1000/xyz', text: '10.1000/xyz' }]],
    [{ doi: 'not a doi' }, []],
    [{ doi: 10.1 }, []],
  ]) {
    assert.deepEqual(sourceLinks(withDocument(document)), { source: expected, files: [], filesPinned: false }, JSON.stringify(document));
  }
  assert.deepEqual(sourceLinks({ surface: '猫' }), { source: [], files: [], filesPinned: false });
});

test('a url or doi metadata value links to its address, and no other value does', () => {
  for (const [key, value, expected] of [
    ['url', 'https://example.org/a b', 'https://example.org/a%20b'],
    ['url', 'javascript:alert(1)', null],
    ['doi', 'doi:10.1000/xyz', 'https://doi.org/10.1000/xyz'],
    ['doi', 'not a doi', null],
    ['title', 'https://example.org/a', null],
  ]) {
    assert.equal(metadataValueLink(key, value), expected, `${key}=${value}`);
  }
});

test('DOI URLs preserve encoded suffixes in source links and metadata', () => {
  const name = '10.1000/a#b';
  const url = 'https://doi.org/10.1000/a%23b';
  assert.equal(metadataValueLink('doi', url), url);
  assert.deepEqual(sourceLinks(withDocument({ doi: url })).source, [
    { kind: 'doi', href: url, text: name },
  ]);
  assert.equal(metadataValueLink('doi', 'doi:10.1000/a%23b'), 'https://doi.org/10.1000/a%2523b');
});
