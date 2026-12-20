# lingrep

lingrep is a linguistic `grep`. Search word sequences by spelling, lemma,
part of speech, morphology or dependency relations. Use `ling` to count
matches, see them in context or explore them interactively.

Analyze raw Japanese text or search annotated CoNLL-U files in any language.
Pass a pattern on the command line or save a catalog of patterns to reuse
across corpora.

- [Pattern language](docs/pattern-language-reference.md) with
  [lookaround](docs/pattern-language-reference.md#lookaround),
  [dependency constraints](docs/pattern-language-reference.md#dependency-constraints),
  and [lexicons](docs/pattern-language-reference.md#lexicons)
- Japanese analysis with [UniDic](https://clrd.ninjal.ac.jp/unidic/) through
  [Vibrato](https://github.com/daac-tools/vibrato) or with
  [Sudachi](https://github.com/WorksApplications/sudachi.rs)
- Input from plain text, JSONL, [Markdown](docs/markdown-corpus-dialect.md),
  [CoNLL-U](https://universaldependencies.org/format.html)
  ([UD treebanks](https://universaldependencies.org/)),
  [BCCWJ](https://clrd.ninjal.ac.jp/bccwj/en/) distributions, and
  [Soranoha](https://soranoha.org/) archives
- [Frequency summaries](docs/cli-usage-guide.md#what-summarize-groups-by),
  [attribute coverage](docs/cli-usage-guide.md#attribute-coverage-ling-coverage),
  [sampling](docs/cli-usage-guide.md#sampling-a-corpus-with---sample), and
  reusable [prepared corpora](docs/cli-usage-guide.md#prepared-v1-corpora)
- [N-gram](docs/ngram-analysis.md), [gravity](docs/gravity-analysis.md),
  [collexeme](patterns/constructions/collexemes.lx), and
  [distinctive collexeme](patterns/constructions/construction-alternations.lx) analyses
- Interactive [terminal explorer](docs/tui-guide.md) and
  [web interface](docs/deployment-guide.md)

> [!NOTE]
> lingrep is experimental software under active development. Pattern syntax and
> command-line interfaces change between releases.

## Install

```bash
curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSLO https://github.com/borh/lingrep/releases/latest/download/install.sh
sh install.sh
```

On Linux, macOS or Windows with WSL, the installer puts `ling` in
`~/.local/bin` by default. Set `XDG_BIN_HOME` to choose another directory.
With Nix, run `nix run github:borh/lingrep#ling -- --help`.
See [installation options](docs/installation.md) and
[upgrade instructions](docs/installation.md#upgrade-ling).

## Quick start

In LX, the pattern language for `ling`, brackets test one token and a bare
word matches its text. End each pattern with a period. For example,
`[upos=VERB].` matches a verb and `[upos=NOUN] が.` matches a noun followed by が.

### CoNLL-U

CoNLL-U includes tokens and annotations, so you can skip the dictionary
download. Find nouns followed by a token with the dependency relation
`case` in the UD Japanese GSD test set.

```bash
treebank_dir=$(mktemp -d)
curl -fL -o "$treebank_dir/ja_gsd-ud-test.conllu" \
  https://raw.githubusercontent.com/UniversalDependencies/UD_Japanese-GSD/r2.19/ja_gsd-ud-test.conllu
ling matches --pattern '[upos=NOUN] [dep.rel=case].' "$treebank_dir/ja_gsd-ud-test.conllu"
```

Matches appear in bold or, with color disabled, in brackets.

```text
窓から ⟦風が⟧ 入った。
```

### Japanese with UniDic

`ling` analyzes Japanese with UniDic by default. Install the dictionary once
(412 MB), then search two sentences for verbs.

```bash
ling dictionary install
printf '猫が走る。\n犬が眠る。\n' > sample.txt
ling matches --pattern '[upos=VERB].' sample.txt
```

```text
猫が ⟦走る⟧ 。
犬が ⟦眠る⟧ 。
```

Save both patterns in a catalog named `patterns.lx`.

```text
verb := [upos=VERB].
subject := [upos=NOUN] が.
```

Count matches for each pattern.

```bash
ling summarize --patterns patterns.lx sample.txt
```

```text
       1  verb  眠る
       1  verb  走る
       1  subject  犬が
       1  subject  猫が
```

[DICTIONARIES.md](DICTIONARIES.md) lists the other UniDic dictionaries, for
spoken, literary and historical Japanese, and their licenses.

### Japanese with Sudachi

`ling` also supports Sudachi. Download a
[SudachiDict](https://github.com/WorksApplications/SudachiDict/releases)
dictionary (v20261015 or later), then pass `--analyzer sudachi`.

```bash
curl -LO https://github.com/WorksApplications/SudachiDict/releases/download/v20261015/sudachi-dictionary-20261015-core.zip
unzip -q sudachi-dictionary-20261015-core.zip

ling matches --analyzer sudachi \
  --sudachi-dict sudachi-dictionary-20261015/system_core.dic \
  --pattern '[upos=VERB].' sample.txt
```

```text
猫が ⟦走る⟧ 。
犬が ⟦眠る⟧ 。
```

The [CLI usage guide](docs/cli-usage-guide.md#use-native-sudachi) describes the
split modes and the other Sudachi options.

### Python

```bash
python -m pip install lingrep
```

```python
from lingrep import Tokenizer

print(Tokenizer().tokenize("猫が眠る。"))  # ['猫', 'が', '眠る', '。']
```

On first use, `Tokenizer()` downloads UniDic CWJ if no dictionary is configured
or installed. See the [Python guide](docs/python-guide.md).

## Pattern catalogs

Browse [patterns/](patterns) by topic. Each `.lx` file is a standalone catalog.

| Topic | What to search for |
| --- | --- |
| [Argument structure](patterns/argument-structure) | Valency, passive agents, object realization and Japanese word order |
| [Constructions](patterns/constructions) | Relative clauses, alternations, collexemes, correlative concord and reduplication |
| [Dependency structure](patterns/dependency-structure) | Crossing edges, subtree shapes, enhanced arguments and propagation |
| [Discourse](patterns/discourse) | Japanese sentence endings and English comment register |
| [Lexicon](patterns/lexicon) | N-grams, POS distributions, content words and collocations |
| [Phrase structure](patterns/phrase-structure) | NPCMJ clause linkage, null arguments and relative-clause gaps |
| [Processing](patterns/processing) | English agreement environments and Japanese reading predictors |
| [Diagnostics](patterns/diagnostics) | Smoke tests and bounded counting probes |

### Three searches on annotated sentences

Run each command with the corresponding Universal Dependencies file.
Add `--json` to inspect the words bound to each role.

```sh
ling matches --input-format conllu --patterns patterns/processing/english-agreement.lx en_ewt-ud-test.conllu
ling matches --input-format conllu --patterns patterns/constructions/english-relative-clauses.lx en_ewt-ud-test.conllu
ling matches --input-format conllu --patterns patterns/argument-structure/japanese-word-order.lx ja_gsd-ud-test.conllu
```

- **Agreement.** In *The key to the rooms fits*, the singular subject
  and intervening plural noun match `verb_singular_plural`. Compare
  *The key to the room fits*. The catalog separates finite verbs from
  auxiliaries and copulas. Some forms, including modals, lack an overt
  number contrast. The counts measure [environments for agreement
  attraction](https://doi.org/10.1016/j.jml.2009.04.002). They do not measure error rates.
- **Relative clauses.** Compare *the book that I read* with *the book I
  read*. In [English UD](https://universaldependencies.org/en/dep/acl-relcl.html),
  *that* can be annotated as the basic object and *book* as the enhanced
  object. A single clause can count in both series. Compare the two series
  by sentence and clause head. An empty `DEPS` column cannot establish a gap.
- **Japanese word order.** Compare 彼が本を読む with 本を彼が読む.
  The catalog orders nominal heads that depend on the same verb and checks
  each [case particle](https://universaldependencies.org/ja/dep/case.html)
  on its own head. In `osv_ga_wo`, the suffix lists the subject marker
  first. A clause with an omitted argument falls outside the comparison.

## Documentation

- [Write LX patterns](docs/pattern-language-reference.md) or consult `ling check --help` and `ling-check(1)` offline.
- [Choose a CLI workflow](docs/cli-usage-guide.md) and check input and output formats.
- [Explore matches in the terminal](docs/tui-guide.md).
- [Serve the web interface](docs/deployment-guide.md), including on NixOS.
- Follow the [n-gram](docs/ngram-analysis.md) and [gravity](docs/gravity-analysis.md) examples.
- Browse the [documentation index](docs/README.md) for testing, development and performance guides.

## Development

```bash
nix develop
./ci.sh --fast
```

The [development environment guide](docs/development-environment.md) covers
toolchains and setup. See [CONTRIBUTING.md](CONTRIBUTING.md) for how to
submit and verify changes.

## License

lingrep is licensed under the [MIT License](LICENSE), except files that state
another license. In release archives, `THIRD-PARTY-NOTICES.md` lists the
licenses of the Rust crates compiled into `ling` and the embedded NDC9 data.
[lingrep-web/assets/THIRD-PARTY-NOTICES.md](lingrep-web/assets/THIRD-PARTY-NOTICES.md)
lists the bundled browser libraries.
