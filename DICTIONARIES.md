# UniDic dictionaries

`ling` analyzes Japanese text with seven UniDic 202512 dictionaries, converted
for Vibrato and published on the
[`unidic-202512` release](https://github.com/borh/lingrep/releases/tag/unidic-202512).

## Install

```bash
ling dictionary list               # available editions, licenses and install status
ling dictionary install            # cwj, the default
ling dictionary install novel      # any name from the table below
```

`ling dictionary install` downloads the dictionary, checks its BLAKE3 digest,
and writes it to `$XDG_DATA_HOME/lingrep/dictionaries/`
(`~/.local/share/lingrep/dictionaries/` when `XDG_DATA_HOME` is unset). `ling`
uses the installed `cwj` by default. For direct searches, `ling matches
--dictionary novel` selects the installed novel edition. Use `--dict-path`
for a file. Both override `LINGREP_DICTIONARY_PATH` and cannot be combined.

To use a mirror, pass `--download-base URL` or set `LING_DOWNLOAD_BASE`;
`URL/unidic-202512/` must contain the compressed dictionary assets from the
release linked above.

The installer copies upstream license notices into `licenses/<name>/` beside
the dictionaries, including when the dictionary is already installed. Treat
dictionary files as immutable: replace them with `ling dictionary install`
rather than editing them in place, especially while a process has them mapped.

| Name | File | Download | Installed | License |
| --- | --- | --- | --- | --- |
| `cwj` | `unidic-cwj-202512.dic` | 412 MB | 1.31 GB | BSD-3-Clause, GPL-2.0 or LGPL-2.1 |
| `csj` | `unidic-csj-202512.dic` | 430 MB | 1.33 GB | BSD-3-Clause, GPL-2.0 or LGPL-2.1 |
| `novel` | `unidic-novel-202512.dic` | 1.02 GB | 3.36 GB | CC BY-NC-SA 4.0 |
| `qkana` | `unidic-qkana-202512.dic` | 1.07 GB | 3.32 GB | CC BY-NC-SA 4.0 |
| `kindai-bungo` | `unidic-kindai-bungo-202512.dic` | 785 MB | 2.49 GB | CC BY-NC-SA 4.0 |
| `kinsei-edo` | `unidic-kinsei-edo-202512.dic` | 726 MB | 2.65 GB | CC BY-NC-SA 4.0 |
| `kinsei-bungo` | `unidic-kinsei-bungo-202512.dic` | 779 MB | 2.87 GB | CC BY-NC-SA 4.0 |

## Inspect and search

`ling dictionary list` shows the editions present in the install directory.
Use `ling --json dictionary list` for the install paths and pinned digests.
`ling dictionary inspect` reads the selected dictionary and identifies a
packaged edition by its digest. Inspection reports the digest over the
uncompressed dictionary and the size of the file on disk.

```bash
ling dictionary inspect
ling dictionary inspect --name novel
ling dictionary search はし
ling dictionary search 行う --field lemma --limit all
ling dictionary search ハシ --field reading --match prefix
ling --json dictionary search 猫 --dict-path /path/to/unidic.dic
```

Search defaults to the exact surface and returns up to 25 entries in
dictionary order, with separate word IDs for homographs. The `reading`
field uses the lexeme reading (`lForm`), and `pronunciation` uses the
stored form’s pronunciation (`pron`). Prefix and substring searches
are literal. Use `--limit all` to stream every matching entry and
`--json` to include the dictionary digest and named UniDic features.

### Move between dictionary entries and corpus matches

```bash
ling dictionary search はし --corpus essays
ling --json matches --corpus essays --pattern 'p := はし.' --evidence
ling dictionary candidates essays SENTENCE TOKEN
```

With `--corpus`, dictionary search shows a command for each entry. The
pattern uses `unidic.lemmaid` when the entry and corpus schema provide it,
or exact `surface` otherwise. Several homographs can share an exact
surface. Use the match record’s `corpus_sentence_ordinal` and a token index
such as a one-token match’s `span.start` for `dictionary candidates`. The
command lists candidates for the stored written form, including fold
variants, and marks which candidate lemma IDs match the token when
available. Use `NAME@ANALYSIS` if the name has changed since the match ran.

Both commands compare the dictionary file’s digest with the corpus’s
recorded digest. An installed packaged dictionary with that digest is used
when available. Pass the matching file with `--dict-path` for a custom
dictionary. Use JSONL to read `corpus_query` from search entries or
`corpus_token` and `matches_token_lemmaid` from candidate results.

## Licenses

UniDic is developed by the National Institute for Japanese Language and
Linguistics (NINJAL). `cwj` and `csj` are available under the BSD-3-Clause,
GPL-2.0 or LGPL-2.1 license, at the user's choice. The other five are licensed
under [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/):
they, and the converted files published here, may be used and redistributed
only for non-commercial purposes, with attribution to NINJAL, and under the
same license.

## Nix packages

`nix build .#vibrato-dict-cwj` (through `.#vibrato-dict-kinsei-bungo`) and the
aggregate `.#vibrato-dictionaries` download the same release files, so their
`share/vibrato/*.dic` outputs are identical to what `ling dictionary install`
writes. Nix fetches from GitHub first and falls back to the project homepage
if that download fails. Both archives must match the pinned checksum.
[GitHub CWJ archive](https://github.com/borh/lingrep/releases/download/unidic-202512/unidic-cwj-202512.dic.zst) ·
[Homepage CWJ archive](https://nlp.lang.osaka-u.ac.jp/lingrep/releases/download/unidic-202512/unidic-cwj-202512.dic.zst)

`nix develop` exports the CWJ path as `LINGREP_DICTIONARY_PATH`.
Each package includes upstream notices in `share/licenses/unidic-<name>-202512/`.

## Building from source

`nix build .#vibrato-dictionaries-from-source` converts each UniDic archive
from NINJAL with `mecab-dic-converter`. Each conversion can use several GiB of
memory. On hosts with limited RAM, pass `--max-jobs 1` to build one dictionary
at a time. The same flag applies to the digest check below.

`nix build .#vibrato-dictionaries.tests.digests` verifies the released files
and the conversion from source against the BLAKE3 digests pinned in `flake.nix`,
the same digests that `ling dictionary install` checks. Run this check after updating
`flake.lock`: a dictionary digest is part of the analysis identity of every
corpus prepared with it.

## Compressed dictionaries

`--dict-path` also accepts a `.dic.zst`. The loader expands it into
`~/.cache/vibrato-rkyv/` on first use and maps that copy, so the archive and
the expanded file both stay on disk. `dictionary_identity` is a digest over the
decompressed bytes, so a `.dic` and its `.zst` have the same identity and
prepared corpora remain valid with either.
