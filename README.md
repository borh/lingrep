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
  [collexeme](patterns/collexeme.lx), and
  [distinctive collexeme](patterns/alternation.lx) analyses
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

Each match appears in context, in bold or in brackets when color is disabled.
An authored example looks like this.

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
