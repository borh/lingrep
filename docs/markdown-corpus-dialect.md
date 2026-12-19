# The Markdown corpus dialect

`--input-format markdown` reads a specific dialect, not general Markdown.
`lingrep-core` structured-corpus tests and `ling`
direct/prepared protocol tests enforce it against repository fixtures.

## Flags

`ling` (every input-taking subcommand) and `lingrep-web` accept the same
reader flags:

| Flag | Meaning |
|---|---|
| `--input-format markdown` | Read the input as the Markdown corpus dialect. Without it, the format is inferred from the path; directories and extensionless files default to `markdown`. |
| `--md-include-sections`, `--md-exclude-sections` | Select lines by section label; see [Selecting sections](#selecting-sections). |
| `--md-self-labels` | Declare heading classes that label only their own heading; see [Self-labels](#self-labels). |
| `--md-recover-conversion-artifacts` | Accept a fixed set of converter artifacts; see [Conversion-artifact recovery](#conversion-artifact-recovery). `ling` disables recovery by default. `lingrep-web` always enables recovery, so the flag has no effect there. |

These flags control admission: they determine which lines become sentences and
are part of the reader configuration (`MarkdownReaderConfig::reader_tag`), so
two runs that differ in any of them read different corpora and produce
different prepared artifacts. Query-time selection is separate and uses
`--where '@section …'`; see
[the CLI usage guide](cli-usage-guide.md#scope-conditioning-with---where).

The default exclusion list removes `references` and ten other labels before a
line becomes a sentence, so `--where '@section = references'` over a corpus
read with the defaults is always empty. A run whose `--where` clause references
such a label prints a warning identifying the admitting flag.

## Contract

- **One sentence per line.** The input is pre-split by the corpus author. The
  reader never splits or joins across lines. Unsegmented text is read with the
  plain-text reader, not with this dialect.
- **A blank line separates paragraphs.** The structured stream assigns stable
  paragraph identity; a paragraph may span heading or div boundaries because
  blank lines, not presentation structure, define it.
- **A leading `---` block is YAML frontmatter.** It is parsed as typed document
  metadata with unique mapping keys. A `---` anywhere else is a thematic break.
- **`:::+ {.classes}` opens a region; a bare `:::+` closes it.** This rule follows
  pandoc's rule that a fence without attributes is always a closing fence. A
  colon fence that is neither is an error, not an open region.
- **`#{1,6} text {.classes}` labels the section that it introduces.** A heading
  is structural and is never emitted as a sentence.
- **`{.class}` spans are structure; every other `{...}` is content.** Unmarked
  braces such as `{T \to \infty}` are preserved.
- **Dollar-delimited math is excluded from analysis.** Paired `$…$` and
  `$$…$$` spans are replaced by a single space so surrounding words remain
  separated.
  Inline `$…$` requires a non-space character after the opening `$` and before
  the closing `$`. A `$` followed by an ASCII digit does not close inline math,
  so `$5から$10` remains text in both strict and recovery modes.
  A line beginning with `$$` and no closing `$$` on that line opens a
  display-math block; a subsequent line ending in `$$` closes it. Delimiter
  lines may contain math source. All block lines are skipped for analysis,
  and `:::` inside the block does not open or close a region. An unclosed
  block is an error in strict mode; recovery mode treats an unmatched bare `$$`
  line and its following text as ordinary Markdown. Escaped dollar signs
  remain text. Document rendering preserves the math source.
- **`<!-- ... -->` is skipped. Every other raw HTML form is an error**:
  elements, declarations, processing instructions and CDATA alike. Autolinks
  (`<https://…>`) are prose.
- **Fenced code is skipped.**
- **List markers are removed at every indentation level.** Each physical item
  line remains one sentence.
- **Pipe tables carry the `table` section label**, so the default policy excludes
  them. When included, each header or data row is one sentence of cell text
  separated by spaces; delimiter rows are structure. A table ends at the first
  line without `|`. If the delimiter row begins with `|`, body rows must also
  begin with `|`. Reader and renderer apply the same termination rules.
- **Unbalanced structure is an error**, at the fence and at end of input.

## Conversion-artifact recovery

`--md-recover-conversion-artifacts` accepts a fixed set of artifacts that
Markdown converters emit and that the strict reader rejects:

- Presentational HTML and `<si ...>` linguistic notation, which the strict
  reader rejects as raw HTML.
- Unescaped asterisk runs before `p` or `P` comparisons (`<`, `>` or `=`), with
  an optional colon and spaces. Recovery mode treats these as literal
  significance marks rather than emphasis delimiters. When Markdown pairs a run
  with a closing delimiter, recovery preserves that emphasis if replacing the
  run with a literal mark would leave the closing delimiter unpaired with
  earlier openers. For example, `**p < 0.05**` and `*p<.05*` lose their
  asterisks in both modes. Strict mode uses the Markdown interpretation.
- An unmatched bare `$$` line. Recovery mode leaves it as literal text and
  retains Markdown structure for following lines; complete math blocks remain
  excluded. Recovery spools candidate blocks to temporary files instead of
  retaining their text in memory.
- Div imbalance at the physical document boundary: an unclosed div at end of
  input, and a closing fence that matches no open div.

A malformed colon fence, an unterminated fenced code block, and unbalanced
structure anywhere other than the document boundary remain errors under both
readings, because each of them would absorb the lines that follow it.

Recovery is part of `reader_tag`, so a recovered read and a strict read of one
tree are two different corpora with two different prepared artifacts.
`lingrep-web` always reads with recovery and `ling` defaults to the strict
read, so the same `.md` tree prepared by each has two artifacts.

## Section labels

Section labels are opaque strings from an open vocabulary. Two carriers
contribute, tracked independently:

| carrier | opens | closes |
|---|---|---|
| `:::` div | a fence with a class attribute | a bare fence |
| heading | `#{n} … {.class}` | the next heading at level ≤ n |

The active labels of a line are every open div's labels plus the labels of the
nearest labeled ancestor heading. Only section labels contribute;
[self-labels](#self-labels) do not.

Heading resolution skips classless headings: `### (1) 課題` under
`## 方法 {.methods}` leaves `methods` active. Labels of outer labeled headings
are not accumulated: a `## 引用文献 {.references}` under `# 5. 結語 {.conclusion}`
makes `references`, not `conclusion`, active. Heading level does not affect
label interpretation.

### Self-labels

A heading class is either a section label or a self-label:

- a section label, which identifies the section that the heading introduces and
  applies to every line until the next labeled heading (`{.references}` on an
  H2);
- a self-label, which describes the heading's own text and applies to no other
  line (`{.title}` on an H1).

A heading is never emitted as a sentence, so a self-label labels no emitted
line. The reader removes declared self-labels from a heading's classes before
the heading opens a section.

    --md-self-labels LIST   default: title, subtitle

The list replaces the default rather than adding to it, so a corpus that uses
`title` as a section label can omit `title` from the self-label list. An empty
list is valid and declares that every heading class introduces a section.
(Contrast `--md-include-sections ""`, which is an error.)

A self-label applies only to headings. `::: {.title}` still labels its content,
and that content is selected or excluded by `title` like any other div label.
A heading that carries both a self-label and a section label keeps the section label: `{.title .methods}`
labels its section `methods`.

Self-labels cannot be inferred from structure: `results` and `title` are both
carried mostly by headings, at every heading level, so the distinction is
declared.

## Selecting sections

    --md-include-sections LIST   default: every label
    --md-exclude-sections LIST   default: see below

A line is emitted when any active label is included and none is excluded.
Exclusion takes precedence.

An empty list has different effects for inclusion and exclusion:

- `--md-exclude-sections ""` disables exclusion. Use it to read unfiltered
  text.
- `--md-include-sections ""` is an error reported before the run starts. An
  empty include list would admit no line and read an empty corpus while
  exiting successfully, which can occur when an unset variable is passed in
  `--md-include-sections "$SECTIONS"`. Omit the flag to admit every label. A
  list that contains no label after trimming (`"  ,  "`) is the same error.

A non-empty include list drops unlabeled lines: a line with no active label
matches no listed label.

If a `--where '@section …'` clause references a label that never appears in the
input, `ling` reports that label at the end of the run. Labels passed to
`--md-include-sections` or `--md-exclude-sections` are not checked against the
input.

The default exclusion list removes bibliographic matter and figure or table
apparatus: `references, caption, figure, table, notes, author, author_bio,
keywords, submission_date, acknowledgments, toc`. Pass
`--md-exclude-sections ""` for unfiltered text.

`--md-exclude-sections` replaces this list rather than adding to it, so
`--md-exclude-sections foo` excludes `foo` and admits `references`. List the
defaults explicitly to extend them.

### Selecting a self-label is a reported no-op

A self-label never labels an emitted line, so passing one to
`--md-include-sections` or `--md-exclude-sections` matches nothing. The run
prints a warning identifying the labels and referencing `--md-self-labels`.
