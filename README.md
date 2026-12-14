# lingrep

lingrep is a linguistic `grep`: whereas standard `grep` matches characters and
regular expressions across plain text lines, lingrep searches token sequences
described by surface form, lemma, part of speech, morphological features, or
dependency relations. As with `grep`, you can pass patterns directly on the
command line, explore them interactively, or organize them into catalogs for
reuse across corpora. The command-line tool, `ling`, tokenizes raw text or reads
text that is already analyzed, then matches patterns, counts matches, and
presents matches in context.

Japanese is the main focus, and `ling` also reads CoNLL-U so you can search
Universal Dependencies treebanks and other analyzed data without a parser.

Capabilities:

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

The script installs `ling` on Linux and macOS (on Windows, in WSL) into
`~/.local/bin`, or `$XDG_BIN_HOME` when set. With Nix, run
`nix run github:borh/lingrep#ling -- --help` instead.
[Install ling](docs/installation.md) lists the installer options, manual
download steps, and [update instructions](docs/installation.md#install-script).

## Quick start

Patterns are written in the lingrep patterns language. A bracket matches one
token by its attributes, a bare word matches one token with that text, and a
pattern ends with `.`: `[upos=VERB].` matches any verb, and `[upos=NOUN] が.`
matches a noun followed by が. A catalog is a `.lx` file of definitions,
reused across corpora.

### CoNLL-U

CoNLL-U files already carry tokens and annotations, so matching requires no
dictionary download. This query over the UD Japanese GSD test set matches a noun
followed by a token whose dependency relation is `case`:

```bash
treebank_dir=$(mktemp -d)
curl -fL -o "$treebank_dir/ja_gsd-ud-test.conllu" \
  https://raw.githubusercontent.com/UniversalDependencies/UD_Japanese-GSD/r2.19/ja_gsd-ud-test.conllu
ling matches --pattern '[upos=NOUN] [dep.rel=case].' "$treebank_dir/ja_gsd-ud-test.conllu"
```

Matches appear in bold, or in brackets when color is disabled. For example:

```text
窓から ⟦風が⟧ 入った。
```

### Japanese with UniDic

`ling` analyzes Japanese with UniDic by default. Install the dictionary once
(a 412 MB download):

```bash
ling dictionary install
printf '猫が走る。\n犬が眠る。\n' > sample.txt
ling matches --pattern '[upos=VERB].' sample.txt
```

```text
猫が ⟦走る⟧ 。
犬が ⟦眠る⟧ 。
```

To count matches for every pattern in a catalog, save two patterns as
`patterns.lx`:

```text
verb := [upos=VERB].
subject := [upos=NOUN] が.
```

and summarize them:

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
dictionary (v20261015 or later), then pass `--analyzer sudachi`:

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
or installed. [Python guide](https://github.com/borh/lingrep/blob/main/docs/python-guide.md)

## Pattern catalogs

Choose a research question under [patterns/](patterns). Each file is a
standalone catalog. Paths use a topic directory and a lowercase filename
with words separated by hyphens. For an existing script, update the path
after moving from the flat catalog layout. Pattern names are unchanged.

| Topic | What to search for |
| --- | --- |
| [Argument structure](patterns/argument-structure) | Valency, passive agents, object realization and Japanese word order |
| [Constructions](patterns/constructions) | Relative clauses, alternations, collexemes, correlative concord and reduplication |
| [Dependency structure](patterns/dependency-structure) | Crossing edges, subtree shapes, enhanced arguments and propagation |
| [Discourse](patterns/discourse) | Japanese sentence endings and English comment register |
| [Lexicon](patterns/lexicon) | N-grams, POS distributions, content words and collocations |
| [Processing](patterns/processing) | English agreement environments and Japanese reading predictors |
| [Diagnostics](patterns/diagnostics) | Smoke tests and bounded counting probes |

### Three searches on annotated sentences

Run these on the corresponding Universal Dependencies CoNLL-U files.
Use `--json` to inspect the words bound to each role.

```sh
ling matches --input-format conllu --patterns patterns/processing/english-agreement.lx en_ewt-ud-test.conllu
ling matches --input-format conllu --patterns patterns/constructions/english-relative-clauses.lx en_ewt-ud-test.conllu
ling matches --input-format conllu --patterns patterns/argument-structure/japanese-word-order.lx ja_gsd-ud-test.conllu
```

- **Agreement.** In *The key to the rooms fits*, the singular subject
  and plural intervening noun give `verb_singular_plural`. Compare it with
  *The key to the room fits*. The catalog separates finite verbs from
  auxiliaries and copulas. Some carriers, including modals, have no overt
  number contrast. These counts describe [environments for agreement
  attraction](https://doi.org/10.1016/j.jml.2009.04.002), not error rates.
- **Relative clauses.** Compare *the book that I read* with *the book I
  read*. The [English UD analysis](https://universaldependencies.org/en/dep/acl-relcl.html)
  can attach *that* as the basic object and *book* as the enhanced object.
  A single clause can count in both series. Compare the two series by
  sentence and clause head. Missing DEPS cannot establish a gap.
- **Japanese word order.** Compare 彼が本を読む with 本を彼が読む.
  The catalog orders nominal heads that depend on the same verb and checks
  each [case particle](https://universaldependencies.org/ja/dep/case.html)
  on its own head. In `osv_ga_wo`, the suffix lists the subject marker
  first. A clause with an omitted argument falls outside the comparison.

## Documentation

- [Pattern language reference](docs/pattern-language-reference.md): writing
  `.lx` catalogs
- [CLI usage guide](docs/cli-usage-guide.md): commands, inputs, output
  formats, and analysis workflows
- [TUI guide](docs/tui-guide.md): interactive exploration in the terminal
- [Deployment guide](docs/deployment-guide.md): serving `lingrep-web`, including
  its NixOS module
- [N-gram analysis](docs/ngram-analysis.md) and
  [gravity analysis](docs/gravity-analysis.md): worked corpus analyses
- [Documentation index](docs/README.md): developer, testing, and performance
  references

`ling check --help` and `ling-check(1)` are the complete reference for the
pattern language.

## Development

```bash
nix develop
./ci.sh --fast
```

The [development environment guide](docs/development-environment.md) covers
toolchains and setup; [CONTRIBUTING.md](CONTRIBUTING.md) describes the change
workflow and verification.

## License

lingrep is licensed under the [MIT License](LICENSE), except files that state
another license. In release archives, `THIRD-PARTY-NOTICES.md` lists the
licenses of the Rust crates compiled into `ling` and of the NDC9 data it embeds;
[lingrep-web/assets/THIRD-PARTY-NOTICES.md](lingrep-web/assets/THIRD-PARTY-NOTICES.md)
lists the bundled browser libraries.
