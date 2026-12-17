//! Public `ling` command tree and bounded-resource arguments.

use std::path::{Path, PathBuf};

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use lingrep_cli_common::{MarkdownReaderArgs, TerminalSafeText};
use lingrep_core::corpus::{CorpusFormat, TraversalLimits};
use lingrep_core::execution::{
    DEFAULT_MAX_INPUT_RECORD_BYTES, DEFAULT_MAX_STAGE_INPUT_BYTES, DEFAULT_MAX_STAGE_SENTENCES,
    DEFAULT_MAX_TOKENIZED_BYTES, ExecutionLimits,
};

use crate::error::CliError;
use crate::output::ContextColorTheme;
pub use crate::presentation::ProgressMode;
use crate::presentation::{ColorMode, ExplicitLimit, OutputMode};

const DEFAULT_MAX_TEMP_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// The flag that sets each [`ExecutionLimits`] field.
///
/// `ExecutionLimits` owns every rule relating one bound to another and names
/// the violated field in its own vocabulary. This is the only place that
/// vocabulary is translated back to the one a researcher typed.
fn limit_flag(field: &str) -> &str {
    match field {
        "max_sentence_bytes" => "--max-sentence-bytes",
        "max_input_record_bytes" => "--max-record-bytes",
        "max_stage_sentences" => "--batch-sentences",
        "max_stage_input_bytes" => "--batch-raw-bytes",
        "max_tokenized_bytes" => "--max-tokenized-bytes",
        other => other,
    }
}

/// Renders execution-limit errors using CLI flag names.
fn limit_diagnostic(error: &lingrep_core::execution::ExecutionError) -> String {
    match error {
        lingrep_core::execution::ExecutionError::InvalidLimit { field, message } => {
            format!("{} {message}", limit_flag(field))
        }
        other => other.to_string(),
    }
}

fn positive_u64(raw: &str) -> Result<u64, String> {
    raw.parse::<u64>()
        .map_err(|error| error.to_string())
        .and_then(|value| {
            (value > 0)
                .then_some(value)
                .ok_or_else(|| "must be greater than zero".into())
        })
}

fn cosine(raw: &str) -> Result<f32, String> {
    raw.parse::<f32>()
        .map_err(|error| error.to_string())
        .and_then(|value| {
            (-1.0..=1.0)
                .contains(&value)
                .then_some(value)
                .ok_or_else(|| "must be between -1 and 1".into())
        })
}

fn set_name(raw: &str) -> Result<String, String> {
    let japanese = |ch: char| matches!(ch, '\u{3040}'..='\u{30FF}' | '\u{4E00}'..='\u{9FFF}');
    let mut chars = raw.chars();
    let first = chars
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_' || japanese(ch));
    (first && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || japanese(ch)))
        .then(|| raw.to_owned())
        .ok_or_else(|| {
            "must start with a letter or `_` and continue with letters, digits or `_`".into()
        })
}

fn positive_usize(raw: &str) -> Result<usize, String> {
    raw.parse::<usize>()
        .map_err(|error| error.to_string())
        .and_then(|value| {
            (value > 0)
                .then_some(value)
                .ok_or_else(|| "must be greater than zero".into())
        })
}

/// The pool width a run uses when `--workers` is not given.
///
/// The smaller of what this process is *allowed* to run on and how many
/// physical cores exist. Neither bound alone is correct:
///
/// `available_parallelism` respects a cgroup CPU quota, which
/// `num_cpus::get_physical` does not — a container limited to four CPUs on a
/// large host must not be handed the host's core count. But on an SMT machine
/// it reports *logical* CPUs, and this workload does not want them. Measured on
/// a 16-core/32-thread 7950X3D over a 2,000-document corpus, 32
/// workers was the worst or near-worst point on every path — 3.91 s against
/// 3.59 s at 16 direct, 2.21 s against 2.12 s prepared, 2.47 s against 2.39 s
/// prepared record-emitting — while burning 30–35% more CPU and ~12% more
/// resident bytes for it. Matching and analysis are both memory-latency bound
/// and Rayon spin-waits, so an SMT sibling mostly contends with its twin.
fn default_workers() -> usize {
    let permitted = std::thread::available_parallelism().map_or(1, usize::from);
    permitted.min(num_cpus::get_physical()).max(1)
}

/// Search and analyze text and annotated corpora with patterns over words,
/// phrases, and linguistic relations.
#[derive(Debug, Parser)]
#[command(
    name = "ling", version, after_help = ROOT_AFTER_HELP,
    disable_help_flag = true,
    arg(help_argument(clap::ArgAction::HelpShort)),
    arg(clap::Arg::new("help_all").long("help-all").global(true)
        .action(clap::ArgAction::HelpLong)
        .help("Show all options, including advanced controls")),
    mut_subcommands(configure_help)
)]
pub struct Cli {
    /// Write results as JSON Lines (one JSON object per line).
    ///
    /// Diagnostics on stderr are also JSON; terminal styling is disabled.
    #[arg(long, global = true, help_heading = "Output")]
    pub json: bool,

    /// Color terminal output.
    #[arg(
        long,
        global = true,
        value_enum,
        default_value_t,
        help_heading = "Output"
    )]
    pub color: ColorMode,

    /// The output mode `--json`, `--tsv` and `--output-format` select, resolved by
    /// [`Cli::try_parse_from`].
    #[arg(skip = OutputMode::Human)]
    pub output: OutputMode,

    #[command(subcommand)]
    pub command: Command,
}

fn help_argument(action: clap::ArgAction) -> clap::Arg {
    clap::Arg::new("help")
        .short('h')
        .long("help")
        .action(action)
        .help("Show help")
}

fn configure_help(command: clap::Command) -> clap::Command {
    let command = match command.get_name() {
        "matches" => command.override_usage(concat!(
            "ling matches [OPTIONS] --pattern <PATTERN> [ROOT]\n",
            "       ling matches [OPTIONS] --patterns <FILE> [ROOT]"
        )),
        "summarize" => command.override_usage(concat!(
            "ling summarize [OPTIONS] --pattern <PATTERN> [ROOT]\n",
            "       ling summarize [OPTIONS] --patterns <FILE> [ROOT]"
        )),
        "explore" => command.override_usage(concat!(
            "ling explore [OPTIONS] --pattern <PATTERN> [ROOT]\n",
            "       ling explore [OPTIONS] --patterns <FILE> [ROOT]"
        )),
        "check" => command.override_usage(concat!(
            "ling check [OPTIONS] --pattern <PATTERN>\n",
            "       ling check [OPTIONS] --patterns <FILE>"
        )),
        "table" => command.override_usage(concat!(
            "ling table [OPTIONS] --pattern <PATTERN> --corpus <CORPUS> [TABLE]\n",
            "       ling table [OPTIONS] --patterns <FILE> --corpus <CORPUS> [TABLE]"
        )),
        "contrast" => command.override_usage(concat!(
            "ling contrast [OPTIONS] --pattern <PATTERN> --table <TABLE> --corpus <CORPUS>\n",
            "       ling contrast [OPTIONS] --patterns <FILE> --table <TABLE> --corpus <CORPUS>"
        )),
        _ => command,
    };
    let check = command.get_name() == "check";
    let action = if check {
        clap::ArgAction::Help
    } else {
        clap::ArgAction::HelpShort
    };
    command
        .disable_help_flag(true)
        .arg(help_argument(action))
        .mut_args(|arg| {
            if check
                && matches!(
                    arg.get_id().as_str(),
                    "workers"
                        | "progress"
                        | "max_traversal_depth"
                        | "max_source_entries"
                        | "max_directory_entries"
                        | "max_documents"
                        | "max_source_index_bytes"
                        | "max_temp_bytes"
                )
            {
                return arg.hide(true);
            }
            if arg.is_hide_short_help_set()
                && arg.get_long_help().is_none()
                && let Some(help) = arg.get_help().cloned()
            {
                arg.long_help(help)
            } else {
                arg
            }
        })
        .mut_subcommands(configure_help)
}

const ROOT_AFTER_HELP: &str = "\
Examples:
  ling check --pattern '[upos=VERB].'
  ling dictionary list
  ling dictionary install
  ling matches --pattern '[lemma=走る].' novel.txt
  ling summarize --patterns catalog.lx novel.txt
  ling matches --pattern '[upos=NOUN] [dep.rel=case].' treebank.conllu

Vibrato, the default analyzer for raw text, uses a Japanese UniDic dictionary.
Install one with `ling dictionary install` or specify one with --dict-path or
LINGREP_DICTIONARY_PATH. Use --analyzer-config for external analyzers, or
search annotated corpora such as CoNLL-U treebanks directly.
Pattern syntax: ling check --help. Command details: ling <COMMAND> --help.";

/// Top-level public operation.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Search a corpus and print each match with its context.
    Matches(MatchesArgs),
    /// Count matches per pattern, grouped by matched surface or declared key.
    ///
    /// If multiple input aliases name the same source, each alias contributes
    /// its own counts.
    Summarize(SummarizeArgs),
    /// Read per-pattern counts under --where, or one entry's counts per
    /// document-metadata value, from a saved count table.
    ///
    /// The table is written by `ling summarize --write-table`.
    Table(TableArgs),
    /// Rank each pattern's entries by how differently two document scopes use
    /// them, from a saved count table.
    ///
    /// The score is G², UCREL's two-cell log-likelihood, reported with each
    /// scope's rate per million tokens and document reach.
    Contrast(ContrastArgs),
    /// Discover or count token sequences or basic dependency subtrees in prepared corpora.
    Mine(MineArgs),
    /// Test a mining bundle's support against stratified label permutations.
    MineSignificance(MineSignificanceArgs),
    /// Run a saved question against its named corpus.
    Question(QuestionArgs),
    /// Render completed results as a standalone HTML report.
    Report(ReportArgs),
    /// Split text into tokens; --json includes linguistic attributes.
    Tokenize(TokenizeArgs),
    /// Count the tokens that carry each attribute.
    #[command(name = "coverage")]
    Attributes(AttributesArgs),
    /// Browse pattern counts and matches in an interactive terminal view.
    Explore(ExploreArgs),
    /// Serve the browser interface over one or more corpora.
    #[cfg(feature = "web")]
    #[command(name = "serve")]
    Serve(lingrep_web::Args),
    /// Save analyzed corpora for reuse, inspect them, and list corpus sources.
    Corpus(CorpusArgs),
    /// Validate patterns without reading a corpus; --help lists the syntax.
    #[command(
        after_help = "Run `ling check --help` for the complete lingrep patterns language reference.",
        after_long_help = crate::pattern_reference::PATTERN_REFERENCE
    )]
    Check(CheckArgs),
    /// Format a pattern file to stdout, or check formatting without writing.
    Fmt(FmtArgs),
    /// Print the values nearest a word in a word-vector file as a `set`
    /// definition.
    ///
    /// Similarity is the cosine between two values' vectors. Paste the printed
    /// definition into a catalog and test an attribute against it, as in
    /// `[lemma in @NEIGHBORS]`; --json reports each value with its similarity.
    Neighbors(NeighborsArgs),
    /// Compare the occurrences of two `ling matches --json` runs over one corpus.
    ///
    /// Reports, per definition, the occurrences both runs have and those only
    /// one has, with the first differing sentences. Run the two catalog
    /// revisions (or one catalog holding both definitions) over the same
    /// corpus with `ling --json matches`, then name the two files. --level
    /// states what identifies an occurrence. A run stopped at --limit is
    /// compared over the sentences both runs completed; the report states
    /// the sentences compared and never that the definitions are equivalent.
    Diff(DiffArgs),
    /// List and install UniDic dictionaries for Japanese analysis.
    Dictionary(DictionaryArgs),
    /// Manage this installation of ling.
    #[command(name = "self", subcommand)]
    SelfManage(SelfCommand),
    /// Prepare a Python analyzer in a directory you choose.
    Analyzer(AnalyzerArgs),
    /// Check the named dictionary, catalog and prepared corpus.
    Doctor(DoctorArgs),
    /// Show a command's arguments, examples and output formats.
    Describe(DescribeArgs),
    /// List or show the JSONL and TSV output formats.
    #[command(name = "contracts")]
    Schema(SchemaArgs),
    /// Print a shell completion script.
    Completions(CompletionsArgs),
    /// Write a manual page for every command to a directory.
    Manpages(ManpagesArgs),
}

#[derive(Debug, Subcommand)]
pub enum SelfCommand {
    /// Upgrade an install.sh installation to the latest stable release.
    ///
    /// Use the original package manager for Nix, Cargo and distribution packages.
    /// Set LING_DOWNLOAD_BASE to use a trusted release mirror.
    Upgrade {
        /// Compare versions without installing anything. Works for any installation.
        #[arg(long)]
        check: bool,
    },
}

#[derive(Debug, Args)]
pub struct ReportArgs {
    #[command(subcommand)]
    pub command: ReportCommand,
}

#[derive(Debug, Subcommand)]
pub enum ReportCommand {
    /// Render a frequency summary and optional concordance examples.
    Render(ReportRenderArgs),
    /// Run a saved question against its recorded analysis and render the results.
    Build(ReportBuildArgs),
}

#[derive(Debug, Args)]
pub struct ReportBuildArgs {
    /// A saved question with a recorded corpus analysis.
    #[arg(value_name = "QUESTION")]
    pub question: PathBuf,

    /// Use a local corpus with the recorded analysis, by name or path.
    #[arg(long, value_name = "CORPUS")]
    pub corpus: Option<String>,

    /// Limit frequency rows per partition.
    #[arg(long, value_name = "N", value_parser = positive_u64)]
    pub top: Option<u64>,

    /// Include up to N concordance examples from the same query.
    #[arg(long, value_name = "N", value_parser = positive_u64)]
    pub example_limit: Option<u64>,

    /// Write the HTML to a new file.
    #[arg(long, value_name = "HTML")]
    pub output: PathBuf,
}

#[derive(Debug, Args)]
pub struct ReportRenderArgs {
    /// JSONL from `ling --json summarize` or a saved summary question.
    #[arg(value_name = "SUMMARY")]
    pub summary: PathBuf,

    /// JSONL from `ling --json matches --evidence` for the same scope.
    #[arg(long, value_name = "MATCHES")]
    pub examples: Option<PathBuf>,

    /// Write the HTML to a new file.
    #[arg(long, value_name = "HTML")]
    pub output: PathBuf,
}

#[derive(Debug, Args)]
pub struct QuestionArgs {
    #[command(subcommand)]
    pub command: QuestionCommand,
}

#[derive(Debug, Subcommand)]
pub enum QuestionCommand {
    /// Write a starter question document to standard output.
    Init(QuestionInitArgs),
    /// Answer a `lingrep.question/v2` or v1 document with `matches`, `summarize`
    /// or `contrast`.
    ///
    /// When the question records an analysis identity, the answer is read
    /// from the artifact its corpus name was recorded at under that analysis;
    /// otherwise the corpus is resolved by name, as for `--corpus NAME`. The
    /// run fails when the corpus has another analysis.
    Run(QuestionRunArgs),
}

#[derive(Debug, Args)]
pub struct QuestionInitArgs {
    /// Inline catalog source to embed in the question.
    #[arg(long, value_name = "SOURCE", default_value = "noun := [upos=NOUN].")]
    pub pattern: String,
}

#[derive(Debug, Args)]
pub struct QuestionRunArgs {
    /// The saved question.
    #[arg(value_name = "FILE")]
    pub file: PathBuf,

    /// Use a corpus by name or path. Verify the saved analysis if present.
    #[arg(long, value_name = "CORPUS")]
    pub corpus: Option<String>,

    /// Accept a corpus whose analysis differs from the saved one. Document and
    /// sentence ordinals require the saved analysis.
    #[arg(long)]
    pub any_analysis: bool,

    /// Answer with `summarize` instead of `matches`.
    #[arg(long)]
    pub summarize: bool,

    /// Save the complete published answer from a prepared corpus at PATH.
    #[arg(long, value_name = "PATH", conflicts_with = "summarize")]
    pub save_match_set: Option<PathBuf>,

    /// Output options passed to `matches`, `summarize` or `contrast`, after `--`.
    ///
    /// They choose how the answer is written, such as --limit, --top or
    /// --context. An option that would change the answer, such as --where or
    /// --sample, is rejected: edit the question's field instead.
    #[arg(last = true, value_name = "OPTIONS")]
    pub options: Vec<String>,
}

#[derive(Debug, Args)]
pub struct FmtArgs {
    /// Shorten redundant expressions and literal text tests.
    #[arg(long, conflicts_with = "normalize")]
    pub simplify: bool,

    /// Simplify and standardize token predicates, sets and local value variables.
    #[arg(long)]
    pub normalize: bool,

    /// Print one standalone pattern with fragment, test and set references expanded.
    #[arg(
        long,
        requires = "normalize",
        conflicts_with = "check",
        value_name = "NAME"
    )]
    pub expand: Option<String>,

    /// Pattern file, or '-' to read stdin.
    #[arg(value_name = "FILE")]
    pub file: PathBuf,

    /// Write no source and exit with status 1 if formatting would change it.
    #[arg(long)]
    pub check: bool,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Dictionary to check; overrides LINGREP_DICTIONARY_PATH. Without it, the
    /// default dictionary is checked unless --corpus is given.
    #[arg(short = 'd', long, value_name = "PATH")]
    pub dict_path: Option<PathBuf>,
    /// Verify a trusted external analyzer bundle and compare it with the corpus.
    #[arg(long, value_name = "FILE")]
    pub analyzer_config: Option<PathBuf>,
    /// Run the analyzer on this text to check the runtime as well as the bundle.
    #[arg(long, value_name = "TEXT", requires = "analyzer_config")]
    pub probe_text: Option<String>,
    /// Extraction profile to resolve for the analyzer bundle.
    #[arg(long, value_enum, default_value_t, requires = "analyzer_config")]
    pub profile: ProfileArg,
    /// Sentence boundary policy to resolve for the analyzer bundle.
    #[arg(long, value_enum, default_value_t, requires = "analyzer_config")]
    pub segmentation: SegmentationArg,
    /// Unicode normalization to resolve for the analyzer bundle.
    #[arg(long, value_enum, default_value_t, requires = "analyzer_config")]
    pub normalization: NormalizationArg,
    /// Compile a catalog from a file or use `-` for stdin.
    #[arg(short = 'f', long, value_name = "FILE", help_heading = "Catalog")]
    pub patterns: Option<PathBuf>,
    /// Verify that this prepared artifact opens; do not hash stored content.
    /// A corpus name selects the artifact its record names and builds nothing.
    #[arg(long, value_name = "CORPUS")]
    pub corpus: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct DescribeArgs {
    /// Command to describe; omit to describe the complete command surface.
    #[arg(value_name = "COMMAND", num_args = 0..=2)]
    pub command: Vec<String>,
}

#[derive(Debug, Args)]
pub struct CompletionsArgs {
    /// Shell for which to generate a completion definition.
    #[arg(value_enum)]
    pub shell: CompletionShell,
}

#[derive(Debug, Args)]
pub struct DiffArgs {
    /// First `ling --json matches` stream.
    #[arg(value_name = "A")]
    pub a: PathBuf,

    /// Second stream; the same file compares two of its definitions.
    #[arg(value_name = "B")]
    pub b: PathBuf,

    /// Definition to read from A. Without --a-pattern and --b-pattern, every
    /// pattern name both runs define is compared with itself.
    #[arg(long, value_name = "NAME", help_heading = "Selection")]
    pub a_pattern: Option<String>,

    /// Definition to read from B; defaults to the --a-pattern name.
    #[arg(long, value_name = "NAME", help_heading = "Selection")]
    pub b_pattern: Option<String>,

    /// What identifies an occurrence within its sentence: `span` is the
    /// match's token span; `roles` is the tokens each compared capture or
    /// graph binding occupies, whatever the span; `record` is the published
    /// record (span, captures, graph bindings, interpretations, lexical
    /// identity, unit and key).
    #[arg(long, value_enum, default_value_t = DiffLevel::Span, help_heading = "Selection")]
    pub level: DiffLevel,

    /// Comma-separated role names compared at --level roles; the default is
    /// the names every compared record of a definition pair binds.
    #[arg(
        long,
        value_name = "NAMES",
        value_delimiter = ',',
        help_heading = "Selection"
    )]
    pub roles: Vec<String>,

    /// Differing occurrences shown per definition pair and side, the first in
    /// corpus order.
    #[arg(
        long,
        value_name = "COUNT",
        default_value_t = 3,
        help_heading = "Output"
    )]
    pub examples: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DiffLevel {
    Span,
    Roles,
    Record,
}

#[derive(Debug, Args)]
pub struct NeighborsArgs {
    /// Value whose neighbors are listed; it must have a vector in the file.
    #[arg(value_name = "WORD")]
    pub word: String,

    /// Word2vec text file or word-vector bundle directory.
    #[arg(long, value_name = "PATH", help_heading = "Input")]
    pub vectors: PathBuf,

    #[command(flatten)]
    pub cut: NeighborsCut,

    /// Name of the printed set.
    #[arg(long, value_name = "NAME", default_value = "NEIGHBORS", value_parser = set_name)]
    pub name: String,
}

#[derive(Debug, Args)]
pub struct NeighborsCut {
    /// Keep the values whose cosine similarity to WORD is at least this, from
    /// -1 to 1. At least one of --min-similarity and --top is required.
    #[arg(long, value_name = "COSINE", value_parser = cosine, help_heading = "Selection")]
    pub min_similarity: Option<f32>,

    /// Keep at most this many values, the most similar first.
    #[arg(long, value_name = "COUNT", value_parser = positive_usize, help_heading = "Selection")]
    pub top: Option<usize>,
}

#[derive(Debug, Args)]
pub struct DictionaryArgs {
    #[command(subcommand)]
    pub command: DictionaryCommand,
}

#[derive(Debug, Subcommand)]
pub enum DictionaryCommand {
    /// List packaged UniDic editions and their local installation status.
    List,
    /// Inspect the selected Vibrato dictionary file.
    Inspect(DictionarySelection),
    /// Search stored UniDic entries by surface, lemma, reading or pronunciation.
    Search(DictionarySearchArgs),
    /// List dictionary candidates for a token in a prepared match.
    Candidates(DictionaryCandidatesArgs),
    /// Download a UniDic dictionary, check its digest, and install it.
    ///
    /// Dictionaries are installed in `$XDG_DATA_HOME/lingrep/dictionaries`
    /// (`~/.local/share/lingrep/dictionaries` when `XDG_DATA_HOME` is unset).
    /// The installed `cwj` dictionary is used when neither `--dict-path` nor
    /// `LINGREP_DICTIONARY_PATH` names one. Use `ling matches --dictionary NAME` to select an installed edition.
    Install(DictionaryInstallArgs),
}

#[derive(Debug, Args)]
pub struct DictionarySelection {
    #[command(flatten)]
    pub dictionary: lingrep_cli_common::DictArgs,
    /// Select an installed UniDic edition by name.
    #[arg(long, value_enum, conflicts_with = "dict_path")]
    pub name: Option<crate::packaged_dictionaries::DictionaryName>,
}

#[derive(Debug, Args)]
pub struct DictionarySearchArgs {
    #[command(flatten)]
    pub selection: DictionarySelection,
    /// Literal text to find in the selected field.
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    pub query: String,
    /// Generate a pattern for each entry against this prepared corpus.
    #[arg(long, value_name = "CORPUS")]
    pub corpus: Option<PathBuf>,
    /// Stored field to search. Reading is the UniDic lemma reading (lForm).
    #[arg(long, value_enum, default_value_t = crate::protocol::dictionary::SearchField::Surface)]
    pub field: crate::protocol::dictionary::SearchField,
    /// Match the whole field, its prefix, or a substring.
    #[arg(long = "match", value_enum, default_value_t = crate::protocol::dictionary::SearchMatch::Exact)]
    pub comparison: crate::protocol::dictionary::SearchMatch,
    /// Maximum entries to return, or all.
    #[arg(long, default_value = "25", value_name = "COUNT|all")]
    pub limit: ExplicitLimit<u64>,
}

#[derive(Debug, Args)]
pub struct DictionaryCandidatesArgs {
    #[command(flatten)]
    pub selection: DictionarySelection,
    /// Prepared artifact path or corpus name.
    #[arg(value_name = "CORPUS")]
    pub corpus: PathBuf,
    /// Zero-based corpus sentence ordinal from a match record.
    #[arg(value_name = "SENTENCE")]
    pub sentence: u64,
    /// Zero-based token index within the sentence.
    #[arg(value_name = "TOKEN")]
    pub token: usize,
    /// Maximum candidates to return, or all.
    #[arg(long, default_value = "25", value_name = "COUNT|all")]
    pub limit: ExplicitLimit<u64>,
}

#[derive(Debug, Args)]
pub struct DictionaryInstallArgs {
    /// Dictionary to install.
    #[arg(value_enum, default_value = "cwj")]
    pub name: crate::packaged_dictionaries::DictionaryName,
    /// Base URL containing the `unidic-202512/` dictionary release directory.
    #[arg(
        long,
        env = "LING_DOWNLOAD_BASE",
        hide_env_values = true,
        value_name = "URL",
        default_value = crate::release_download::DEFAULT_DOWNLOAD_BASE
    )]
    pub download_base: String,
}

#[derive(Debug, Args)]
pub struct AnalyzerArgs {
    #[command(subcommand)]
    pub command: AnalyzerCommand,
}

#[derive(Debug, Subcommand)]
pub enum AnalyzerCommand {
    /// List language and package choices for an analyzer.
    ///
    /// Stanza requires tokenize, adds mwt where the tokenizer needs it,
    /// and uses pos and lemma together for morphology. Pass --resources
    /// to read a local catalog without fetching metadata.
    Packages(AnalyzerPackagesArgs),
    /// Download Python, dependencies and a model for CPU analysis.
    #[command(
        after_help = "Each output contains a separate Python runtime and model. Delete that directory to remove the analyzer. Locate shared downloads with `uv cache dir`; clear them with `uv cache clean`."
    )]
    Prepare(AnalyzerPrepareArgs),
}

#[derive(Debug, Args)]
pub struct AnalyzerPackagesArgs {
    /// Analyzer whose choices to show.
    #[arg(value_enum)]
    pub provider: AnalyzerProvider,
    /// Language code. Omit to list languages.
    #[arg(long, value_name = "LANGUAGE")]
    pub language: Option<String>,
    /// Existing Stanza resources.json to read instead of fetching the versioned catalog.
    #[arg(long, value_name = "FILE")]
    pub resources: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum OverlapsArg {
    /// Apply the catalog's policy block as written.
    #[default]
    Catalog,
    /// Skip the block's `resolve` statements; its other statements still apply.
    Keep,
    /// Keep the longest of overlapping records when the block has no `resolve`.
    Longest,
}

impl From<OverlapsArg> for lingrep_core::fsm::policy_program::Overlaps {
    fn from(overlaps: OverlapsArg) -> Self {
        match overlaps {
            OverlapsArg::Catalog => Self::Catalog,
            OverlapsArg::Keep => Self::Keep,
            OverlapsArg::Longest => Self::Longest,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum AnalyzerProvider {
    Ginza,
    Stanza,
}

#[derive(Debug, Args)]
pub struct AnalyzerPrepareArgs {
    /// GiNZA for Japanese; Stanza for the selected language and packages.
    #[arg(value_enum)]
    pub provider: AnalyzerProvider,
    /// Directory for the Python runtime, model and analyzer.toml.
    #[arg(long, value_name = "DIR")]
    pub output: PathBuf,
    /// Stanza language code.
    #[arg(long, required_if_eq("provider", "stanza"))]
    pub language: Option<String>,
    /// Stanza processor and package; repeat for each processor.
    #[arg(
        long = "package",
        value_name = "PROCESSOR=PACKAGE",
        required_if_eq("provider", "stanza")
    )]
    pub packages: Vec<String>,
    /// Use this CPython 3.14 executable with venv and pip instead of uv.
    #[arg(long, value_name = "EXECUTABLE")]
    pub python: Option<PathBuf>,
    /// Text used to verify model preparation.
    #[arg(long, value_name = "TEXT")]
    pub probe_text: Option<String>,
    /// Read release wheels and SHA256SUMS from this directory.
    #[arg(long, value_name = "DIR", hide_short_help = true)]
    pub wheels: Option<PathBuf>,
    /// HTTPS base URL containing this release's `v<version>/` adapter wheels.
    #[arg(
        long,
        env = "LING_DOWNLOAD_BASE",
        hide_env_values = true,
        value_name = "URL",
        default_value = crate::release_download::DEFAULT_DOWNLOAD_BASE
    )]
    pub download_base: String,
}

#[derive(Debug, Args)]
pub struct ManpagesArgs {
    /// Create this directory and write all section-1 manual pages into it.
    #[arg(long, value_name = "DIRECTORY")]
    pub output: PathBuf,
}

#[derive(Debug, Args)]
pub struct SchemaArgs {
    /// Contract to describe; omit to list the compact index.
    #[arg(value_enum, value_name = "CONTRACT", hide_short_help = true)]
    pub contract: Option<crate::protocol::ContractId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
    Elvish,
    Powershell,
}

#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("named_check").args(["diagram", "verify_examples"])))]
pub struct CheckArgs {
    /// Compare --pattern with one expression, or compare two named patterns in this catalog.
    #[arg(long, num_args = 1..=2, value_name = "EXPR_OR_NAME", conflicts_with = "diagram", help_heading = "Diagnostics")]
    pub equivalent: Vec<String>,
    /// Group emitting patterns with identical resolved bodies and pattern policies.
    #[arg(long, conflicts_with = "diagram", help_heading = "Diagnostics")]
    pub duplicates: bool,

    /// Suggest the edits that ling fmt --simplify would make.
    #[arg(long, conflicts_with = "diagram", help_heading = "Diagnostics")]
    pub lint: bool,

    /// Show recognition flow instead of the check report; references stay named unless --expand is set.
    #[arg(long, conflicts_with_all = ["json", "compare_with", "verify_examples", "schema"], help_heading = "Diagrams")]
    pub diagram: bool,
    /// Select a definition for diagrams or example verification. Repeat for multiple definitions.
    #[arg(long = "name", requires = "named_check", value_name = "NAME")]
    pub names: Vec<String>,
    /// Diagram output format. SVG on stdout requires exactly one selected definition.
    #[arg(
        long,
        requires = "diagram",
        value_enum,
        default_value = "unicode",
        help_heading = "Diagrams"
    )]
    pub diagram_format: DiagramFormat,
    /// Layout columns (32–240). Defaults to terminal width, or 80 when piped or with --output-dir.
    #[arg(long = "width", requires = "diagram", value_name = "COLUMNS", value_parser = clap::value_parser!(u16).range(32..=240), help_heading = "Diagrams")]
    pub diagram_width: Option<u16>,
    /// Substitute references in diagrams, including named token tests and sets.
    #[arg(long, requires = "diagram", help_heading = "Diagrams")]
    pub expand: bool,
    /// Write one SVG file per selected definition into DIR, which must not exist, and list each name with its file.
    #[arg(
        long,
        requires = "diagram",
        value_name = "DIR",
        help_heading = "Diagrams"
    )]
    pub output_dir: Option<PathBuf>,
    /// Execute examples and counterexamples with the selected analyzer.
    #[arg(long, conflicts_with = "schema")]
    pub verify_examples: bool,
    /// List pairs of definitions of which one publishes only spans the other also publishes, on every token sequence.
    #[arg(long)]
    pub containment: bool,
    /// With --verify-examples: read one sentence per line from FILE and list, per definition, sentences it does not match and would match with one constraint removed.
    #[arg(long, requires = "verify_examples", value_name = "FILE")]
    pub propose_counterexamples: Option<PathBuf>,
    /// Vibrato dictionary for example verification; overrides LINGREP_DICTIONARY_PATH.
    #[arg(long, requires = "verify_examples", value_name = "PATH")]
    pub dict_path: Option<PathBuf>,
    #[command(flatten)]
    pub resources: ResourceArgs,

    #[command(flatten)]
    pub catalog: CatalogArgs,

    /// Word2vec text file or word-vector bundle directory for the catalog's `near` tests.
    ///
    /// Overrides LINGREP_VECTORS_PATH. See `ling neighbors` to inspect a threshold.
    #[arg(
        long,
        value_name = "PATH",
        env = "LINGREP_VECTORS_PATH",
        help_heading = "Catalog"
    )]
    pub vectors: Option<PathBuf>,

    /// Compare another catalog with the primary catalog. Repeat for more files.
    /// Differences are reported without causing the check to fail.
    #[arg(long = "compare-with", value_name = "FILE", action = clap::ArgAction::Append)]
    pub compare_with: Vec<PathBuf>,

    /// Return a failure status when `--compare-with` finds definition drift.
    #[arg(long, requires = "compare_with", help_heading = "Diagnostics")]
    pub fail_on_drift: bool,

    /// Report binding findings against a named token schema without reading a
    /// corpus: referenced attributes absent from the schema are listed, and
    /// catalogs that require unsupported attributes (such as dependency `where`
    /// clauses on a schema without `dep.*`) fail the check.
    #[arg(long, value_enum, value_name = "SCHEMA", help_heading = "Diagnostics")]
    pub schema: Option<CheckSchemaArg>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum DiagramFormat {
    Unicode,
    Ascii,
    Svg,
}

/// The declared token schemas `check --schema` can bind against.
///
/// These name **schemas**, not analyzers. A morphology layout belongs to the
/// dictionary that supplies the columns, so `unidic-morphology` is what
/// Vibrato produces over any of the packaged UniDic dictionaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum CheckSchemaArg {
    /// UniDic morphology, as Vibrato reads it: the portable keys plus `unidic.*`.
    UnidicMorphology,
    /// Sudachi morphology: the portable keys plus `sudachi.*`.
    SudachiMorphology,
    /// Surface-only tokenization: `text` alone.
    Tokenize,
    /// Pretokenized CoNLL-U: portable keys, `feat.*`, `conllu.*`, `dep.*`.
    Conllu,
}

#[derive(Debug, Args)]
pub struct MatchesArgs {
    /// Select an installed UniDic edition for direct text, overriding LINGREP_DICTIONARY_PATH.
    #[arg(long, value_enum, value_name = "EDITION", conflicts_with_all = ["dict_path", "corpus"], help_heading = "Input")]
    pub dictionary: Option<crate::packaged_dictionaries::DictionaryName>,
    #[command(flatten)]
    pub catalog: CatalogArgs,
    /// Word2vec text file or word-vector bundle directory for the catalog's `near` tests.
    ///
    /// Overrides LINGREP_VECTORS_PATH. See `ling neighbors` to inspect a threshold.
    #[arg(
        long,
        value_name = "PATH",
        env = "LINGREP_VECTORS_PATH",
        help_heading = "Catalog"
    )]
    pub vectors: Option<PathBuf>,
    #[command(flatten)]
    pub input: QueryInputArgs,
    #[command(flatten)]
    pub selection: ScopeArgs,
    /// Skip zero-based corpus sentence ordinals listed in a prepared-corpus JSON file.
    /// The file must name the artifact's analysis identity.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["plan", "serve", "link"], help_heading = "Selection")]
    pub exclude_sentences: Option<PathBuf>,

    #[command(flatten)]
    pub sample: SampleArgs,
    #[command(flatten)]
    pub cache: CacheArgs,
    #[command(flatten)]
    pub resources: ResourceArgs,

    /// Save a report of sentence endings unexplained by published matches.
    ///
    /// Includes exact counts and bounded token examples after a full scan.
    /// Fails above 4096 groups or 32 MiB; never replaces an existing report.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["limit", "raw_matches", "retain"], help_heading = "Output")]
    pub ending_report: Option<PathBuf>,

    /// Write tab-separated match rows for spreadsheets or shell tools.
    ///
    /// Headerless `lingrep.matches-tsv/v1` columns: sequence, pattern,
    /// source, document and sentence ordinals, match span, and context surfaces.
    #[arg(long, conflicts_with = "json", help_heading = "Output")]
    pub tsv: bool,

    /// Add each match's sentence and the words it rests on (requires --json or --tsv).
    ///
    /// The words are the span, its captures, and every word a `where` clause
    /// binds, even outside the span or --context, each with its lemma, POS,
    /// head and relation. With --tsv, writes one `lingrep.evidence-tsv/v1` row
    /// per word instead of `lingrep.matches-tsv/v1`.
    #[arg(long, help_heading = "Output")]
    pub evidence: bool,

    /// Include this token attribute in matches (repeatable; requires --json).
    #[arg(
        long,
        value_name = "KEY",
        help_heading = "Output",
        hide_short_help = true
    )]
    pub publish_attribute: Vec<lingrep_core::token_match::AttributeKey>,

    /// Include every token-schema attribute in matches (requires --json).
    #[arg(long, help_heading = "Output", hide_short_help = true)]
    pub publish_all_attributes: bool,

    /// Color the nearest N context tokens on each side of the match.
    #[arg(
        long,
        value_name = "N",
        default_value_t = 5,
        help_heading = "Output",
        hide_short_help = true
    )]
    pub context_color_depth: usize,

    /// Adapt the context color ramp to the terminal background.
    #[arg(
        long,
        value_enum,
        value_name = "THEME",
        default_value_t,
        help_heading = "Output",
        hide_short_help = true
    )]
    pub context_color_theme: ContextColorTheme,

    /// Align every match at a fixed display column in human output.
    #[arg(long, help_heading = "Output", hide_short_help = true)]
    pub align_hits: bool,

    /// Insert this printable text between displayed tokens.
    #[arg(
        long,
        value_name = "TEXT",
        default_value = "",
        help_heading = "Output",
        hide_short_help = true
    )]
    pub morpheme_separator: TerminalSafeText,

    /// Publish @document.KEY, @sentence.KEY or @division(KIND).KEY in JSONL matches (repeatable).
    #[arg(
        long = "source-metadata",
        value_name = "KEY",
        help_heading = "Output",
        hide_short_help = true
    )]
    pub source_metadata: Vec<String>,

    /// Context tokens on each side (text default: 5; JSON/TSV default: 0).
    #[arg(long, help_heading = "Output")]
    pub context: Option<usize>,

    /// Show at most N matches (text default: 100); `all` shows every match.
    ///
    /// Default: 100 in terminal output, unlimited with --json or --tsv.
    /// Stops scanning at the limit; --retain samples from a full scan instead.
    #[arg(long, value_name = "N|all", help_heading = "Output")]
    pub limit: Option<ExplicitLimit<u64>>,

    /// Scan the full scope and return a random sample of N matches (--json).
    ///
    /// Retained output is limited to 64 MiB.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=100_000), conflicts_with = "limit", help_heading = "Output")]
    pub retain: Option<u32>,

    /// Seed for reproducible retained-match selection.
    #[arg(
        long,
        default_value_t = 0,
        requires = "retain",
        help_heading = "Output",
        hide_short_help = true
    )]
    pub retain_seed: u64,

    /// Publish matcher output before applying the catalog's policy block.
    #[arg(long, help_heading = "Matching", hide_short_help = true)]
    pub raw_matches: bool,

    /// Emit shorter and nested accepted spans before selection (JSON only).
    #[arg(long, requires = "raw_matches", conflicts_with_all = ["plan", "serve", "link"], help_heading = "Matching")]
    pub candidates: bool,
    /// Label successful branches, inclusions, assertions and bindings (JSON only).
    #[arg(long, requires = "raw_matches", conflicts_with_all = ["plan", "serve", "link"], help_heading = "Matching")]
    pub witnesses: bool,
    /// Keep distinct witness histories tied at a selected span.
    #[arg(long, requires = "witnesses", help_heading = "Matching")]
    pub derivations: bool,
    /// Count distinct UNIT spans containing at least one HIT (JSON only).
    #[arg(long, value_name = "HIT/UNIT", conflicts_with_all = ["limit", "retain", "plan", "serve", "link"], help_heading = "Output")]
    pub opportunities: Option<String>,

    /// Print an Analysis tools link and exit without reading the corpus.
    ///
    /// NAME is the server's declared corpus name; URL is its address, e.g.
    /// `--link science=http://127.0.0.1:3000/`. The link includes the catalog,
    /// --where and --overlaps.
    #[cfg(feature = "web")]
    #[arg(
        long,
        value_name = "NAME=URL",
        group = "search_link",
        help_heading = "Output"
    )]
    pub link: Option<String>,

    /// Start Analysis tools for this corpus, print and open its link,
    /// and serve until interrupted.
    ///
    /// The link includes the catalog, --where and --overlaps. Uses BROWSER
    /// or the system's default browser. Defaults to a free loopback port;
    /// `--serve=HOST:PORT` sets the address, with port 0 selecting a free port.
    #[cfg(feature = "web")]
    #[arg(
        long,
        value_name = "HOST:PORT",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "127.0.0.1:0",
        conflicts_with = "link",
        group = "search_link",
        help_heading = "Output"
    )]
    pub serve: Option<String>,

    /// Turn off compound derivation when opening Analysis tools with --serve or --link.
    #[cfg(feature = "web")]
    #[arg(long, requires = "search_link", help_heading = "Output")]
    pub no_compounds: bool,

    /// Choose which of several overlapping records of different patterns are
    /// published.
    #[arg(
        long,
        value_enum,
        value_name = "MODE",
        default_value_t,
        conflicts_with = "raw_matches",
        help_heading = "Matching"
    )]
    pub overlaps: OverlapsArg,

    /// Run the query, report per-statement policy totals, and explain the policy
    /// decisions for at most N published records; 0 reports the totals only.
    /// `--plan` only validates and prints the invocation.
    #[arg(
        long,
        value_name = "N",
        conflicts_with = "raw_matches",
        help_heading = "Diagnostics",
        hide_short_help = true
    )]
    pub trace_policy: Option<usize>,

    /// Validate inputs and print the execution plan without reading corpus records.
    #[arg(long, help_heading = "Diagnostics", hide_short_help = true)]
    pub plan: bool,
}

#[derive(Debug, Args)]
pub struct SummarizeArgs {
    /// Count the published records in a saved match set. Use --corpus to verify its artifact.
    #[arg(long, value_name = "PATH", group = "CatalogArgs", requires = "corpus", conflicts_with_all = ["clause", "exclude_sentences", "rate", "blocks", "cache", "by_span", "by_document", "by_section", "by_metadata", "by_window", "by_token_width", "grouping_coverage", "pattern_filter", "group_patterns_by", "write_table", "plan", "trace_policy"], help_heading = "Input")]
    #[cfg_attr(feature = "web", arg(conflicts_with_all = ["link", "serve"]))]
    pub match_set: Option<PathBuf>,

    #[command(flatten)]
    pub catalog: CatalogArgs,
    /// Word2vec text file or word-vector bundle directory for the catalog's `near` tests.
    ///
    /// Overrides LINGREP_VECTORS_PATH. See `ling neighbors` to inspect a threshold.
    #[arg(
        long,
        value_name = "PATH",
        env = "LINGREP_VECTORS_PATH",
        help_heading = "Catalog"
    )]
    pub vectors: Option<PathBuf>,
    #[command(flatten)]
    pub input: QueryInputArgs,
    #[command(flatten)]
    pub selection: ScopeArgs,
    /// Skip zero-based corpus sentence ordinals listed in a prepared-corpus JSON file.
    /// The file must name the artifact's analysis identity.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["plan", "serve", "link", "write_table"], help_heading = "Selection")]
    pub exclude_sentences: Option<PathBuf>,

    #[command(flatten)]
    pub sample: SampleArgs,
    #[command(flatten)]
    pub cache: CacheArgs,
    #[command(flatten)]
    pub resources: ResourceArgs,

    /// Write tab-separated counts for spreadsheets or shell tools.
    ///
    /// Headerless `lingrep.summarize-tsv/v1` columns: pattern,
    /// rank, typed group, and exact count columns.
    #[arg(long, conflicts_with = "json", help_heading = "Output")]
    pub tsv: bool,

    /// Group matches by the surface of the smallest enclosing span of KIND.
    /// Count matches outside every such span as unkeyed.
    #[arg(
        long,
        value_name = "KIND",
        conflicts_with = "write_table",
        help_heading = "Output"
    )]
    pub by_span: Option<String>,

    /// Report exact match token widths in groups or window counts.
    /// With --top, rank groups separately for each width.
    #[arg(long, conflicts_with_all = ["write_table", "by_section", "by_metadata", "plan", "serve", "link"], help_heading = "Output")]
    pub by_token_width: bool,

    /// Count each group per admitted document, and publish each document's
    /// admitted sentences and tokens as a `document` record (requires --json).
    #[arg(long, help_heading = "Output")]
    pub by_document: bool,

    /// Count each pattern in sentence-aligned document windows of N tokens.
    /// Requires --json and a prepared corpus.
    #[arg(
        long,
        value_name = "N",
        conflicts_with_all = [
            "by_span", "by_document", "by_section", "by_metadata",
            "grouping_coverage", "write_table", "top", "clause", "rate", "trace_policy",
        ],
        help_heading = "Output"
    )]
    pub by_window: Option<std::num::NonZeroU64>,

    /// Choose which tokens advance window positions (default: admitted-tokens).
    /// With all-tokens, excluded sentences advance positions but contribute no counts.
    #[arg(long, value_enum, requires = "by_window", help_heading = "Output")]
    pub window_position_basis: Option<crate::protocol::window_counts::WindowPositionBasis>,

    /// Report per-pattern grouped and unkeyed records after publication policy
    /// (requires --json). With --by-document, also report each document's coverage.
    #[arg(long, help_heading = "Output", hide_short_help = true)]
    pub grouping_coverage: bool,

    /// Count each pattern's matches and matched sentences under every section
    /// label of a prepared corpus, and publish them as `section` records
    /// (requires --json and --corpus or --cache).
    #[arg(long, conflicts_with = "by_document", help_heading = "Output")]
    pub by_section: bool,

    /// Include only published patterns whose string metadata equals KEY=VALUE.
    /// Applies after catalog policy; requires --by-section.
    #[arg(
        long,
        value_name = "KEY=VALUE",
        requires = "by_section",
        help_heading = "Output",
        hide_short_help = true
    )]
    pub pattern_filter: Option<String>,

    /// Aggregate section counts by a string metadata key, retaining each pattern's contribution.
    #[arg(
        long,
        value_name = "KEY",
        requires = "by_section",
        help_heading = "Output",
        hide_short_help = true
    )]
    pub group_patterns_by: Option<String>,

    /// Count each pattern's matches and matched sentences, and the admitted
    /// documents, sentences and tokens, under every value of @document.KEY in a
    /// prepared corpus, and publish them as `metadata_value` records (requires
    /// --json and --corpus or --cache).
    #[arg(
        long,
        value_name = "@document.KEY",
        conflicts_with_all = ["by_document", "by_section"],
        help_heading = "Output"
    )]
    pub by_metadata: Option<String>,

    /// Count each group per admitted document, as --by-document does, and
    /// write the counts to a new count table at PATH instead of publishing
    /// summary records (requires --corpus or --cache). `ling table` reads it.
    /// The table also records each group's sentences and its count in each.
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with_all = ["by_document", "by_section", "by_metadata", "top"],
        help_heading = "Output"
    )]
    pub write_table: Option<PathBuf>,

    /// Publish @document.KEY on each `document` record (repeatable).
    #[arg(
        long = "source-metadata",
        value_name = "KEY",
        requires = "by_document",
        help_heading = "Output",
        hide_short_help = true
    )]
    pub source_metadata: Vec<String>,

    /// Show N groups per pattern (text default: 20); `all` shows every group.
    ///
    /// Default: 20 in terminal output, unlimited with --json or --tsv.
    /// All input is counted before selecting the most frequent groups.
    #[arg(long, value_name = "N|all", help_heading = "Output")]
    pub top: Option<ExplicitLimit<u64>>,

    /// Print an Analysis tools link and exit without reading the corpus.
    ///
    /// NAME is the server's declared corpus name; URL is its address, e.g.
    /// `--link science=http://127.0.0.1:3000/`. The link includes the catalog,
    /// --where and --overlaps.
    #[cfg(feature = "web")]
    #[arg(
        long,
        value_name = "NAME=URL",
        group = "search_link",
        help_heading = "Output"
    )]
    pub link: Option<String>,

    /// Start Analysis tools for this corpus, print and open its link,
    /// and serve until interrupted.
    ///
    /// The link includes the catalog, --where and --overlaps. Uses BROWSER
    /// or the system's default browser. Defaults to a free loopback port;
    /// `--serve=HOST:PORT` sets the address, with port 0 selecting a free port.
    #[cfg(feature = "web")]
    #[arg(
        long,
        value_name = "HOST:PORT",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "127.0.0.1:0",
        conflicts_with = "link",
        group = "search_link",
        help_heading = "Output"
    )]
    pub serve: Option<String>,

    /// Turn off compound derivation when opening Analysis tools with --serve or --link.
    #[cfg(feature = "web")]
    #[arg(long, requires = "search_link", help_heading = "Output")]
    pub no_compounds: bool,

    /// Choose which of several overlapping records of different patterns are
    /// counted.
    #[arg(
        long,
        value_enum,
        value_name = "MODE",
        default_value_t,
        conflicts_with = "write_table",
        help_heading = "Matching"
    )]
    pub overlaps: OverlapsArg,

    /// Run the query, report per-statement policy totals, and explain the policy
    /// decisions for at most N published records; 0 reports the totals only.
    /// `--plan` only validates and prints the invocation.
    #[arg(
        long,
        value_name = "N",
        help_heading = "Diagnostics",
        hide_short_help = true
    )]
    pub trace_policy: Option<usize>,

    /// Include corpus-wide policy drop attribution in the JSON completion record.
    #[arg(long, conflicts_with_all = ["match_set", "by_window"], help_heading = "Diagnostics", hide_short_help = true)]
    #[cfg_attr(feature = "web", arg(conflicts_with_all = ["serve", "link"]))]
    pub policy_drops: bool,

    /// Validate inputs and print the execution plan without reading corpus records.
    #[arg(long, help_heading = "Diagnostics", hide_short_help = true)]
    pub plan: bool,
}

fn parse_count_table_key(value: &str) -> Result<lingrep_corpus::CountTableKey, serde_json::Error> {
    serde_json::from_str(value)
}

const COUNT_SOURCE_GROUP: &str = "count_source";

#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new(COUNT_SOURCE_GROUP).required(true).args(["table", "table_option", "recompute"])))]
pub struct TableArgs {
    /// Count table written by `ling summarize --write-table`.
    #[arg(value_name = "TABLE")]
    pub table: Option<PathBuf>,

    /// Count table, as an alternative to the positional TABLE.
    #[arg(long = "table", value_name = "TABLE", help_heading = "Input")]
    pub table_option: Option<PathBuf>,

    /// Recompute counts from the corpus and catalog matching this recorded binding.
    #[arg(long, value_name = "BINDING", value_parser = parse_count_table_key, help_heading = "Input")]
    pub recompute: Option<lingrep_corpus::CountTableKey>,

    #[command(flatten)]
    pub catalog: CatalogArgs,

    /// The prepared corpus used to write the table, as an artifact path or a
    /// corpus name; --where restricts the scope by its metadata.
    #[arg(long, value_name = "CORPUS", help_heading = "Input")]
    pub corpus: PathBuf,

    /// Count only documents that match this clause. Only document metadata
    /// conditions apply: the table holds counts per document.
    #[arg(long = "where", value_name = "CLAUSE", help_heading = "Selection")]
    pub clause: Option<String>,

    /// Show N groups per pattern; `all` shows every group.
    ///
    /// Default: 20 in terminal output, unlimited with --json.
    #[arg(long, value_name = "N|all", help_heading = "Output")]
    pub top: Option<ExplicitLimit<u64>>,

    /// Export every document, typed entry and nonzero count cell (requires --json).
    #[arg(long, conflicts_with_all = ["top", "select", "key", "entry", "by_metadata"], help_heading = "Output")]
    pub by_document: bool,

    /// Publish selected @document.KEY values on exported documents. Repeatable.
    #[arg(
        long,
        value_name = "SELECTOR",
        requires = "by_document",
        help_heading = "Output"
    )]
    pub source_metadata: Vec<String>,

    /// Count one entry of one pattern under --by-metadata. KEY is the `group`
    /// of the entry's JSON row, or its key as human rows print it.
    #[arg(
        long,
        value_name = "PATTERN=KEY",
        requires = "by_metadata",
        conflicts_with = "top",
        help_heading = "Output"
    )]
    pub entry: Option<String>,

    /// Count the --entry under every value of @document.NAME, one
    /// `metadata_value` record per value (requires --json).
    #[arg(
        long,
        value_name = "@document.NAME",
        requires = "entry",
        help_heading = "Output"
    )]
    pub by_metadata: Option<String>,

    /// Show only PATTERN: its total, then its rows.
    #[arg(
        long,
        value_name = "PATTERN",
        conflicts_with = "entry",
        help_heading = "Selection"
    )]
    pub select: Option<String>,

    /// Keep only the --select rows whose key field FIELD is exactly VALUE,
    /// such as `--key '$n.lemma=坂'`; repeat for more fields. A `subset`
    /// total, summed before --top, precedes the rows, and each row gives its
    /// share of it.
    #[arg(
        long = "key",
        value_name = "FIELD=VALUE",
        requires = "select",
        help_heading = "Selection"
    )]
    pub key: Vec<String>,

    /// Maximum bytes of temporary storage for ordering every group.
    #[arg(
        long,
        default_value_t = DEFAULT_MAX_TEMP_BYTES,
        value_parser = positive_u64,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_temp_bytes: u64,
}

#[derive(Debug, Args)]
pub struct MineArgs {
    /// Prepared corpus, as an artifact path or a corpus name. Repeat to pool
    /// corpora in argument order.
    #[arg(long, value_name = "CORPUS", required = true)]
    pub corpus: Vec<PathBuf>,

    /// Scalar token attribute stored in the corpus. Repeat in tuple order.
    #[arg(long, value_name = "KEY", required = true)]
    pub attribute: Vec<String>,

    /// Maximum number of skipped tokens between adjacent selected tokens.
    #[arg(long, default_value_t = 0, conflicts_with = "dependency_subtrees")]
    pub max_gap: u16,

    /// Mine rooted subtrees using the basic HEAD and DEPREL columns.
    #[arg(long, conflicts_with_all = ["lexical_attribute", "class_labels"])]
    pub dependency_subtrees: bool,

    /// Use this scalar attribute in place of the selected fields for values listed in --lexical-values.
    #[arg(long, value_name = "KEY", requires = "lexical_values")]
    pub lexical_attribute: Option<String>,

    /// Scalar attribute qualifying the lexical value in each [qualifier, value] pair.
    #[arg(long, value_name = "KEY", requires = "lexical_values")]
    pub lexical_by: Option<String>,

    /// JSONL of exact strings, or [qualifier, value] pairs with --lexical-by.
    #[arg(long, value_name = "FILE", requires = "lexical_attribute")]
    pub lexical_values: Option<PathBuf>,

    /// Scalar attribute in the class key. Repeat in the order of each key array in --class-labels.
    #[arg(long, value_name = "KEY", requires = "class_labels")]
    pub class_key: Vec<String>,

    /// JSONL of [key, label] rows. A token whose class key is listed counts as its label unless --lexical-values lists it.
    #[arg(long, value_name = "FILE", requires = "class_key")]
    pub class_labels: Option<PathBuf>,

    /// Count these JSONL patterns per unit, using their zero-based line order as IDs.
    ///
    /// Parsed patterns stay in memory. Each row may be up to 8 MiB.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["bitmaps", "min_support"])]
    pub sequences: Option<PathBuf>,

    /// Count fixed sequences in sentence-aligned windows of this many tokens.
    #[arg(long, value_name = "TOKENS", requires = "sequences")]
    pub by_window: Option<std::num::NonZeroU64>,

    /// Token positions used to assign sentences to windows.
    #[arg(long, value_enum, requires = "by_window")]
    pub window_position_basis: Option<crate::protocol::window_counts::WindowPositionBasis>,

    /// Optional byte limit for the input file supplied with --sequences.
    #[arg(long, requires = "sequences", value_parser = positive_u64)]
    pub max_sequence_list_bytes: Option<u64>,

    /// New directory for the counts and manifest.
    #[arg(long, value_name = "DIRECTORY")]
    pub output: PathBuf,

    /// Maximum number of selected tokens. Lexical values or class labels allow up to 53 and dependency subtrees up to 5.
    #[arg(long, default_value_t = lingrep_corpus::mining::DEFAULT_WIDTH, value_parser = clap::value_parser!(u8).range(1..=i64::from(lingrep_corpus::mining::MAX_WIDTH)))]
    pub max_width: u8,

    /// Minimum number of distinct support units containing a sequence.
    #[arg(long, default_value_t = 1, value_parser = positive_u64)]
    pub min_support: u64,

    /// Artifact-bound document-to-unit JSONL. When used, supply one per corpus in order.
    #[arg(long, value_name = "FILE")]
    pub unit_map: Vec<PathBuf>,

    /// JSONL of global support unit ordinals to scan.
    #[arg(long, value_name = "FILE")]
    pub include_units: Option<PathBuf>,

    /// Include portable Roaring bitmaps of the units containing each sequence.
    #[arg(long)]
    pub bitmaps: bool,

    /// Artifact-bound JSON of sentence ordinals to skip. When used, supply one per corpus in order.
    #[arg(long, value_name = "FILE")]
    pub exclude_sentences: Vec<PathBuf>,

    /// Worker threads for prepared token decoding.
    #[arg(long, default_value_t = default_workers(), value_parser = positive_usize)]
    pub workers: usize,

    /// Maximum bytes of temporary storage for sort and merge runs.
    #[arg(long, default_value_t = DEFAULT_MAX_TEMP_BYTES, value_parser = positive_u64)]
    pub max_temp_bytes: u64,
}

#[derive(Debug, Args)]
pub struct MineSignificanceArgs {
    /// Mining bundle written with --bitmaps.
    #[arg(long, value_name = "BUNDLE")]
    pub bundle: PathBuf,

    /// JSONL with the bundle selection identity and one label and stratum per unit.
    #[arg(long, value_name = "FILE")]
    pub unit_labels: PathBuf,

    /// New output directory for scores, permutation maxima, and the manifest.
    #[arg(long, value_name = "DIRECTORY")]
    pub output: PathBuf,

    /// Number of within-stratum shuffles.
    #[arg(long, default_value_t = 999, value_parser = positive_usize)]
    pub permutations: usize,

    /// Seed for reproducible permutations.
    #[arg(long, default_value_t = 0)]
    pub seed: u64,

    /// Family-wise significance level used for the critical values.
    #[arg(long, default_value_t = 0.05)]
    pub alpha: f64,

    /// Score used to rank observed presence counts and calibrate the permutation family.
    #[arg(long, value_enum, default_value_t)]
    pub statistic: MineStatistic,

    /// Reuse a fixed Pearson III testability cut from 0 to 30 in steps of 0.02.
    #[arg(long)]
    pub testability_cut: Option<f64>,

    /// Worker threads for permutation and pattern scoring.
    #[arg(long, default_value_t = default_workers(), value_parser = positive_usize)]
    pub workers: usize,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum MineStatistic {
    #[default]
    NormalZ,
    #[value(name = "pearson-iii")]
    PearsonIii,
}

#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new(COUNT_SOURCE_GROUP).required(true).args(["table", "recompute"])))]
pub struct ContrastArgs {
    /// Count table written by `ling summarize --write-table`.
    #[arg(long, value_name = "TABLE", help_heading = "Input")]
    pub table: Option<PathBuf>,

    /// Recompute counts from the corpus and catalog matching this recorded binding.
    #[arg(long, value_name = "BINDING", value_parser = parse_count_table_key, help_heading = "Input")]
    pub recompute: Option<lingrep_corpus::CountTableKey>,

    #[command(flatten)]
    pub catalog: CatalogArgs,

    /// The prepared corpus used to write the table, as an artifact path or a
    /// corpus name; the clauses filter its metadata.
    #[arg(long, value_name = "CORPUS", help_heading = "Input")]
    pub corpus: PathBuf,

    /// The first scope: documents that match this clause; omit for every
    /// document. Only document metadata conditions apply.
    #[arg(long = "where", value_name = "CLAUSE", help_heading = "Selection")]
    pub clause: Option<String>,

    /// The second scope, as --where; omit for every document. The scopes may
    /// share documents; the shared documents and tokens are reported.
    #[arg(long, value_name = "CLAUSE", help_heading = "Selection")]
    pub versus: Option<String>,

    /// Show only PATTERN and its ranked entries.
    #[arg(long, value_name = "PATTERN", help_heading = "Selection")]
    pub select: Option<String>,

    /// Show the N highest-scoring entries per pattern; `all` shows every
    /// entry.
    ///
    /// Default: 20 in terminal output, unlimited with --json.
    #[arg(long, value_name = "N|all", help_heading = "Output")]
    pub top: Option<ExplicitLimit<u64>>,

    /// Maximum bytes of temporary storage for ranking every entry.
    #[arg(
        long,
        default_value_t = DEFAULT_MAX_TEMP_BYTES,
        value_parser = positive_u64,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_temp_bytes: u64,
}

#[derive(Debug, Args)]
pub struct CorpusArgs {
    #[command(subcommand)]
    pub command: CorpusCommand,
}

#[derive(Debug, Subcommand)]
pub enum CorpusCommand {
    /// List saved corpus names and their last recorded artifacts.
    List,
    /// List recorded analyses of a named corpus or compare two of them.
    History(CorpusHistoryArgs),
    /// Analyze a corpus once and save it for repeated searches.
    Build(Box<CorpusBuildArgs>),
    /// Show the contents of a saved, analyzed corpus.
    Inspect(CorpusInspectArgs),
    /// Inventory sources discovered under a corpus root.
    #[command(name = "inventory")]
    Sources(CorpusSourcesArgs),
    /// List prepared artifacts stored beside one source.
    Variants(CorpusVariantsArgs),
    /// Report the disk use of prepared artifacts, count tables and build leftovers.
    Disk(Box<CorpusDiskArgs>),
    /// Delete superseded prepared artifacts and the count tables bound only to them.
    Prune(Box<CorpusPruneArgs>),
    /// Render a Markdown artifact's documents into a reading sidecar.
    Render(CorpusRenderArgs),
    /// Give an existing artifact a name, for a machine without its source.
    Name(CorpusNameArgs),
}

#[derive(Debug, Args)]
pub struct CorpusHistoryArgs {
    /// Registered corpus name.
    #[arg(value_name = "NAME")]
    pub name: String,

    /// Compare two recorded analyses by identity or unique hexadecimal prefix.
    #[arg(long, num_args = 2, value_names = ["BEFORE", "AFTER"], value_parser = parse_analysis_prefix)]
    pub compare: Option<Vec<String>>,
}

fn parse_analysis_prefix(text: &str) -> Result<String, String> {
    if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(text.to_ascii_lowercase())
    } else {
        Err("expected a hexadecimal analysis identity or prefix".into())
    }
}

#[derive(Debug, Args)]
pub struct CorpusNameArgs {
    /// The name `--corpus NAME` will read.
    #[arg(value_name = "NAME")]
    pub name: String,

    /// The prepared artifact the name stands for.
    #[arg(value_name = "ARTIFACT")]
    pub artifact: PathBuf,
}

#[derive(Debug, Args)]
pub struct CorpusRenderArgs {
    /// Prepared artifact built from Markdown.
    #[arg(value_name = "ARTIFACT", help_heading = "Input")]
    pub artifact: PathBuf,

    /// The Markdown tree the artifact was built from; its source identity
    /// must equal the artifact's.
    #[arg(long, value_name = "DIR", help_heading = "Input")]
    pub source_root: PathBuf,

    /// Write the sidecar to this new directory. Never replaces an existing path.
    #[arg(long, value_name = "PATH", help_heading = "Output")]
    pub output: PathBuf,

    /// The Markdown reader options the artifact was built with.
    #[command(flatten)]
    pub markdown: MarkdownReaderArgs,
}

#[derive(Debug, Args)]
pub struct CorpusBuildArgs {
    /// Tokenizer dictionary used to prepare the artifact.
    #[arg(short = 'd', long, value_name = "PATH", help_heading = "Input")]
    pub dict_path: Option<PathBuf>,

    /// Save the analyzed corpus in this new directory.
    ///
    /// Never replaces an existing path. By default, saves beside ROOT under
    /// an automatically generated name; naming requires an extra read of the source.
    #[arg(long, value_name = "ARTIFACT", help_heading = "Output")]
    pub output: Option<PathBuf>,

    /// Input filesystem file or directory.
    #[arg(value_name = "ROOT", help_heading = "Input")]
    pub root: PathBuf,

    /// Name this corpus so `--corpus NAME` finds it.
    ///
    /// Records ROOT and these build options under NAME. A query that names
    /// the corpus reuses the artifact that matches the source, or prepares
    /// one when the source has changed.
    #[arg(
        long,
        value_name = "NAME",
        conflicts_with_all = ["output", "plan"],
        help_heading = "Output"
    )]
    pub name: Option<String>,

    /// Override the inferred corpus format. Directories default to `markdown`.
    /// The selected format becomes part of the artifact identity.
    #[arg(long = "input-format", value_enum, help_heading = "Input")]
    pub input_format: Option<CorpusFormat>,

    /// Import sorted document-relative token labels from a headerless TSV file.
    #[arg(
        long,
        value_name = "ATTRIBUTE=FILE",
        conflicts_with = "plan",
        help_heading = "Input"
    )]
    pub token_labels: Option<String>,

    /// External CPU adapter processes to run concurrently (default: one).
    #[arg(
        long,
        value_name = "N",
        value_parser = positive_usize,
        requires = "analyzer_config",
        help_heading = "Analysis"
    )]
    pub adapter_workers: Option<usize>,

    #[command(flatten)]
    pub resources: ResourceArgs,

    /// Section selection for Markdown input. These determine which lines the
    /// artifact records, defining the artifact identity.
    #[command(flatten)]
    pub markdown: MarkdownReaderArgs,

    /// Validate inputs and print the execution plan without traversing ROOT.
    #[arg(long, help_heading = "Diagnostics", hide_short_help = true)]
    pub plan: bool,
}

#[derive(Debug, Args)]
pub struct CorpusInspectArgs {
    /// Count values for one @document.KEY or @sentence.KEY field.
    #[arg(long, value_name = "FIELD", conflicts_with_all = ["metadata", "annotations", "verify", "documents", "plan"])]
    pub field: Option<String>,

    /// Discover document and sentence metadata with exact counts and bounded examples.
    #[arg(long)]
    pub metadata: bool,

    /// List observed span kinds and document annotations.
    #[arg(long)]
    pub annotations: bool,
    /// Continue the span kind inventory after KIND.
    #[arg(long, value_name = "KIND", requires = "annotations")]
    pub after_span_kind: Option<String>,

    /// Hash and cross-check all content stored in the artifact.
    #[arg(long)]
    pub verify: bool,

    /// Include the stored document inventory in `lingrep.sources/v1` form.
    #[arg(long)]
    pub documents: bool,

    /// Prepared artifact directory or saved corpus name to inspect.
    #[arg(value_name = "CORPUS")]
    pub artifact: PathBuf,

    /// Validate inputs and print the execution plan without opening corpus data.
    #[arg(long, hide_short_help = true)]
    pub plan: bool,
}

/// Discovery of prepared artifacts. Reads manifests and reports; never builds,
/// selects, or deletes artifacts.
#[derive(Debug, Args)]
pub struct CorpusVariantsArgs {
    /// Source root or prepared artifact used as the comparison point.
    ///
    /// With an artifact, differences are relative to that artifact. With a
    /// source, artifacts are grouped by the source content they record.
    #[arg(value_name = "SOURCE-OR-ARTIFACT")]
    pub target: PathBuf,

    /// Report at most N prepared artifacts; `all` removes the limit.
    ///
    /// The completion record reports the total count even when output is limited.
    #[arg(long, value_name = "N|all")]
    pub limit: Option<ExplicitLimit<u64>>,

    /// Delete the artifacts of this source that are marked prunable.
    ///
    /// Prunable artifacts were written in an earlier format than this build
    /// reads, so only a rebuild from source can replace them. Every artifact
    /// this build can open is kept, as are newer formats, damaged artifacts,
    /// other sources and symbolic links. Run without `--prune` first to see
    /// what would be deleted.
    #[arg(long)]
    pub prune: bool,

    /// Validate inputs and print the execution plan without scanning artifacts.
    #[arg(long, hide_short_help = true)]
    pub plan: bool,
}

/// The inputs `corpus build` derives a realization from, used to select the
/// current realization of a source.
#[derive(Debug, Args)]
pub struct CurrentInputArgs {
    /// Tokenizer dictionary, as for `corpus build`.
    #[arg(
        short = 'd',
        long,
        value_name = "PATH",
        help_heading = "Analysis inputs"
    )]
    pub dict_path: Option<PathBuf>,

    /// Override the inferred corpus format, as for `corpus build`.
    #[arg(long = "input-format", value_enum, help_heading = "Analysis inputs")]
    pub input_format: Option<CorpusFormat>,

    #[command(flatten)]
    pub resources: ResourceArgs,

    #[command(flatten)]
    pub markdown: MarkdownReaderArgs,

    /// The `--token-labels` a corpus name recorded; not a command-line flag.
    #[arg(skip)]
    pub token_labels: Option<String>,
}

impl CurrentInputArgs {
    /// Whether any input differs from what `corpus build` assumes when the
    /// flag is omitted.
    pub(crate) fn any_given(&self) -> bool {
        let resources = &self.resources;
        let markdown = &self.markdown;
        self.dict_path.is_some()
            || self.input_format.is_some()
            || resources.analyzer != AnalyzerArg::default()
            || resources.profile != ProfileArg::default()
            || resources.segmentation != SegmentationArg::default()
            || resources.normalization() != ResourceArgs::default().normalization()
            || resources.analyzer_config.is_some()
            || resources.sudachi_dict.is_some()
            || resources.sudachi_resources.is_some()
            || resources.sudachi_split.is_some()
            || resources.sudachi_edition.is_some()
            || markdown.md_include_sections.is_some()
            || markdown.md_exclude_sections.is_some()
            || markdown.md_self_labels.is_some()
            || markdown.md_recover_conversion_artifacts
    }
}

/// Report disk use for prepared artifacts, count tables, and cleanup leftovers.
#[derive(Debug, Args)]
pub struct CorpusDiskArgs {
    /// Scan the immediate entries in this directory.
    #[arg(
        value_name = "DIR",
        required_unless_present = "source",
        conflicts_with = "source"
    )]
    pub directory: Option<PathBuf>,

    /// Report one source's artifacts, count tables, and leftovers in its parent directory.
    #[arg(long, value_name = "SOURCE")]
    pub source: Option<PathBuf>,

    /// Classify artifacts as current or superseded using the analysis inputs
    /// `corpus build` uses by default.
    ///
    /// To classify using other inputs, pass the same analysis flags as `corpus build`.
    #[arg(long)]
    pub current: bool,

    #[command(flatten)]
    pub inputs: CurrentInputArgs,

    /// Also report the dictionary cache, which holds decompressed copies of
    /// `.dic.zst` dictionaries.
    #[arg(long)]
    pub caches: bool,

    /// Report the size of an analyzer directory. May be repeated.
    #[arg(long, value_name = "DIR")]
    pub analyzer_dir: Vec<PathBuf>,
}

/// List removable prepared artifacts and count tables. Pass `--execute` to delete them.
#[derive(Debug, Args)]
pub struct CorpusPruneArgs {
    /// Scan the immediate entries in this directory.
    #[arg(
        value_name = "DIR",
        required_unless_present_any = ["source", "name"],
        conflicts_with = "source"
    )]
    pub directory: Option<PathBuf>,

    /// Prune one source's artifacts, which sit beside it.
    #[arg(long, value_name = "SOURCE")]
    pub source: Option<PathBuf>,

    /// Prune a named corpus's artifacts, selecting the current one with the
    /// options recorded by `corpus build --name`.
    #[arg(long, value_name = "NAME", conflicts_with_all = ["directory", "source"])]
    pub name: Option<String>,

    /// Keep this artifact in addition to the current one. May be repeated.
    ///
    /// Required before removing artifacts for a source without a current artifact.
    #[arg(long, value_name = "ARTIFACT")]
    pub keep: Vec<PathBuf>,

    /// Delete the selected artifacts and count tables.
    #[arg(long)]
    pub execute: bool,

    /// Include artifacts from other or unknown source revisions and artifacts
    /// that differ only in reader or admission policy.
    ///
    /// Artifacts in a different trust class remain protected.
    #[arg(long)]
    pub include_all_superseded: bool,

    /// The analysis inputs that select each source's current artifact; the
    /// `corpus build` defaults apply to every omitted flag.
    #[command(flatten)]
    pub inputs: CurrentInputArgs,
}

impl CorpusDiskArgs {
    pub(crate) fn classifies_current(&self) -> bool {
        self.current || self.inputs.any_given()
    }
}

#[derive(Debug, Args)]
pub struct CorpusSourcesArgs {
    #[command(flatten)]
    pub traversal: TraversalArgs,

    #[command(flatten)]
    pub markdown: MarkdownReaderArgs,

    /// Show progress while a command runs.
    ///
    /// Progress is written to stderr, separately from the results. `auto` shows
    /// delayed status for deferred human output on capable terminals; `always`
    /// also enables progress for streaming and redirected output; `never`
    /// disables progress, and warnings remain visible.
    #[arg(long, value_enum, default_value_t)]
    pub progress: ProgressMode,

    /// Write tab-separated document rows for spreadsheets or shell tools.
    ///
    /// Headerless `lingrep.sources-tsv/v1` columns: source ordinal,
    /// logical name, target group, external-target flag, and multiplicity.
    #[arg(long, conflicts_with = "json", help_heading = "Output")]
    pub tsv: bool,

    /// Filesystem file or directory to inventory.
    #[arg(value_name = "ROOT", help_heading = "Input")]
    pub root: PathBuf,

    /// Override the inferred corpus format. Directories default to `markdown`.
    #[arg(long = "input-format", value_enum, help_heading = "Input")]
    pub input_format: Option<CorpusFormat>,

    /// Validate inputs and print the execution plan without traversing ROOT.
    #[arg(long, help_heading = "Diagnostics", hide_short_help = true)]
    pub plan: bool,
}

#[derive(Debug, Args)]
pub struct TokenizeArgs {
    #[command(flatten)]
    pub input: QueryInputArgs,
    #[command(flatten)]
    pub cache: CacheArgs,
    #[command(flatten)]
    pub resources: ResourceArgs,

    /// Write tab-separated token rows for spreadsheets or shell tools.
    ///
    /// Headerless `lingrep.tokenize-tsv/v1` columns:
    /// `corpus_sentence_ordinal`, `source_name`, `document_ordinal`,
    /// `document_sentence_ordinal`, `token_index`, `orth`, `lemma`, `pos`, `cform`.
    #[arg(long, conflicts_with = "json", help_heading = "Output")]
    pub tsv: bool,

    /// Write a CoNLL-U stream, unlimited by default.
    #[arg(long, value_enum, conflicts_with_all = ["json", "tsv"], help_heading = "Output")]
    pub output_format: Option<TokenizeOutputFormat>,

    /// Match each JSONL record's reading with a complete UniDic analysis.
    #[arg(long, requires = "input_format", conflicts_with_all = ["corpus", "cache", "output_format", "tsv", "plan"], help_heading = "Input")]
    pub match_reading: bool,

    /// Supplement the dictionary with a UniDic CSV lexicon for reading matching.
    #[arg(
        long,
        requires = "match_reading",
        value_name = "CSV",
        help_heading = "Input"
    )]
    pub user_lexicon: Option<PathBuf>,

    /// Publish at most N sentences (text default: 100); `all` removes the limit.
    /// JSON and TSV output are unlimited by default.
    #[arg(long, value_name = "N|all", help_heading = "Output")]
    pub limit: Option<ExplicitLimit<u64>>,

    /// Validate inputs and print the execution plan without reading corpus records.
    #[arg(long, help_heading = "Diagnostics", hide_short_help = true)]
    pub plan: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum TokenizeOutputFormat {
    Conllu,
}

#[derive(Debug, Args)]
pub struct ExploreArgs {
    /// External analyzer bundle for edited Playground text in a prepared corpus.
    #[arg(long, value_name = "FILE", requires = "corpus")]
    pub sample_analyzer_config: Option<PathBuf>,
    #[command(flatten)]
    pub query: InteractiveQueryArgs,
}

#[derive(Debug, Args)]
pub struct InteractiveQueryArgs {
    #[command(flatten)]
    pub catalog: CatalogArgs,
    #[command(flatten)]
    pub input: QueryInputArgs,
    #[command(flatten)]
    pub resources: InteractiveResourceArgs,
}

/// Select a catalog from a file, stdin, or inline source.
#[derive(Debug, Args)]
#[group(required = true, multiple = false)]
pub struct CatalogArgs {
    /// Load patterns from a .lx file or use `-` for stdin.
    ///
    /// For pattern syntax, run `ling check --help`.
    #[arg(short = 'f', long, value_name = "FILE", help_heading = "Catalog")]
    pub patterns: Option<PathBuf>,

    /// Use an inline expression or catalog, such as `a := 猫. b := 犬.`.
    ///
    /// For syntax, run `ling check --help`.
    #[arg(long, value_name = "PATTERN", help_heading = "Catalog")]
    pub pattern: Option<String>,

    /// A complete catalog's text, which `ling question run` sets in place of
    /// `pattern`.
    #[arg(skip)]
    pub catalog_text: Option<String>,
    #[arg(skip)]
    pub(crate) question_pattern: Option<String>,
    #[arg(skip)]
    pub(crate) question_vectors: Option<blake3::Hash>,
}

impl CatalogArgs {
    pub(crate) fn catalog_input(
        &self,
    ) -> Result<crate::catalog_input::CatalogInput, crate::error::CliError> {
        if let Some(text) = &self.catalog_text {
            return Ok(crate::catalog_input::CatalogInput::Question {
                text: text.clone(),
                pattern: self.question_pattern.clone(),
                vectors: self.question_vectors,
            });
        }
        match (&self.patterns, &self.pattern) {
            (Some(path), None) => Ok(crate::catalog_input::CatalogInput::File(path.clone())),
            (None, Some(pattern)) => {
                Ok(crate::catalog_input::CatalogInput::Inline(pattern.clone()))
            }
            _ => Err(crate::error::CliError::InvalidArgs(
                "exactly one of --patterns or --pattern is required".into(),
            )),
        }
    }
}

/// [`CatalogArgs`] without `required = true`.
///
/// Other commands require a catalog, so `CatalogArgs` marks the argument
/// required. Here a bare coverage run is the common case — checking attribute
/// coverage before writing patterns — while the two options remain mutually
/// exclusive.
#[derive(Debug, Args)]
#[group(required = false, multiple = false)]
pub struct OptionalCatalogArgs {
    /// Load patterns from a .lx file or use `-` for stdin.
    ///
    /// For pattern syntax, run `ling check --help`.
    #[arg(short = 'f', long, value_name = "FILE", help_heading = "Catalog")]
    pub patterns: Option<PathBuf>,

    /// Use an inline expression or catalog, such as `a := 猫. b := 犬.`.
    ///
    /// For syntax, run `ling check --help`.
    #[arg(long, value_name = "PATTERN", help_heading = "Catalog")]
    pub pattern: Option<String>,
}

impl OptionalCatalogArgs {
    /// `None` when no catalog was given, which is not an error here.
    pub(crate) fn catalog_input(&self) -> Option<crate::catalog_input::CatalogInput> {
        match (&self.patterns, &self.pattern) {
            (Some(path), None) => Some(crate::catalog_input::CatalogInput::File(path.clone())),
            (None, Some(pattern)) => {
                Some(crate::catalog_input::CatalogInput::Inline(pattern.clone()))
            }
            _ => None,
        }
    }
}

/// `coverage` reads tokens and counts, so it takes the same input and
/// resource groups as `tokenize`; the catalog is optional because coverage is
/// worth having on its own.
#[derive(Debug, Args)]
pub struct AttributesArgs {
    #[command(flatten)]
    pub catalog: OptionalCatalogArgs,
    #[command(flatten)]
    pub input: QueryInputArgs,
    #[command(flatten)]
    pub selection: ScopeArgs,
    #[command(flatten)]
    pub cache: CacheArgs,
    #[command(flatten)]
    pub resources: ResourceArgs,

    /// Write only the headerless `lingrep.attributes-tsv/v1` coverage table:
    /// attribute, present, unspecified, absent, and admitted-token counts.
    ///
    /// This cannot be combined with `--patterns` or `--pattern`, because
    /// catalog analysis adds a second table with different columns. Use
    /// `--json` to receive both record types.
    ///
    // The catalog conflict is checked after parsing so its diagnostic can
    // name `--json` as the recovery.
    #[arg(long, conflicts_with = "json", help_heading = "Output")]
    pub tsv: bool,

    /// Validate inputs and print the execution plan without reading corpus records.
    #[arg(long, help_heading = "Diagnostics", hide_short_help = true)]
    pub plan: bool,
}

/// Direct root/stdin or immutable prepared corpus.
#[derive(Debug, Args)]
pub struct QueryInputArgs {
    /// Japanese dictionary file; normally selected automatically.
    ///
    /// Overrides `LINGREP_DICTIONARY_PATH` for Vibrato. Not accepted with
    /// `--corpus`, which already contains analyzed tokens.
    #[arg(
        short = 'd',
        long,
        value_name = "PATH",
        conflicts_with = "corpus",
        help_heading = "Input"
    )]
    pub dict_path: Option<PathBuf>,

    /// Search a saved, analyzed corpus: an artifact path, or a name given
    /// with `ling corpus build --name`.
    #[arg(
        long,
        value_name = "CORPUS",
        conflicts_with = "root",
        help_heading = "Input"
    )]
    pub corpus: Option<PathBuf>,

    /// Section filters for Markdown input. These filters determine which lines
    /// enter the corpus; `--where '@section …'` restricts the scope within the admitted text.
    #[command(flatten)]
    pub markdown: MarkdownReaderArgs,

    /// Direct input file or directory. Use `-` to read stdin.
    #[arg(
        value_name = "ROOT",
        conflicts_with = "corpus",
        required_unless_present = "corpus",
        help_heading = "Input"
    )]
    pub root: Option<PathBuf>,

    /// Override the inferred corpus format. Directories default to `markdown`.
    /// Not accepted with `--corpus`: a prepared artifact records its own format.
    #[arg(
        long = "input-format",
        value_enum,
        conflicts_with = "corpus",
        help_heading = "Input"
    )]
    pub input_format: Option<CorpusFormat>,
}

/// Document selection for commands that apply scope predicates.
#[derive(Debug, Default, Args)]
pub struct ScopeArgs {
    /// Restrict the scope by document, sentence, or section metadata.
    ///
    /// Select @document.KEY, @sentence.KEY, @section or within(KIND, KEY=value).
    ///
    /// Use `&` for conjunction and parentheses around disjunctions:
    /// `@document.subject_area = 社会学 & (@document.year >= 2010 | @document.keywords contains 農学)`.
    #[arg(long = "where", value_name = "CLAUSE", help_heading = "Selection")]
    pub clause: Option<String>,
    #[arg(skip)]
    pub(crate) document: Option<u64>,
}

/// Sentence subsampling for commands that report over a corpus.
///
/// Separate from [`ScopeArgs`] although both select sentences: a scope clause
/// restricts counting to a named subset, so its counts are a census of that
/// subset, while a sample's counts estimate the whole corpus. Sharing a group
/// would put those two on the same footing.
#[derive(Clone, Debug, Default, Args)]
pub struct SampleArgs {
    /// Analyze this fraction of input; for example, 0.1 selects 10%.
    ///
    /// By default, sentences are selected by a hash of `--sample-seed` and the corpus
    /// sentence ordinal, so the sample is a property of the corpus rather than
    /// of the run: batching, worker count and where a `--limit` stopped cannot
    /// move it, and two runs at one seed look at the same sentences.
    ///
    /// Match and summary counts describe the sample. The `run`
    /// record states the sampling rate and seed. TSV output has no field for
    /// them, so `--sample` is not accepted with `--tsv`.
    #[arg(long = "sample", value_name = "RATE", help_heading = "Selection")]
    pub rate: Option<f64>,

    /// Sample whole prepared token blocks; adjacent sentences are correlated.
    #[arg(long = "sample-blocks", requires_all = ["rate", "corpus"], help_heading = "Selection", hide_short_help = true)]
    pub blocks: bool,

    /// Seed for `--sample`; repeat with the same sampling unit and corpus.
    #[arg(
        long = "sample-seed",
        value_name = "N",
        default_value_t = 0,
        requires = "rate",
        help_heading = "Selection",
        hide_short_help = true
    )]
    pub seed: u64,
}

impl SampleArgs {
    /// The sample these flags describe, or `None` when unsampled.
    ///
    /// # Errors
    ///
    /// Returns a message when the rate is not a number in `(0, 1]`, or when it
    /// is positive but too small to select anything at this resolution.
    pub fn resolve(&self) -> Result<Option<lingrep_core::execution::CorpusSample>, String> {
        let Some(rate) = self.rate else {
            return Ok(None);
        };
        if !rate.is_finite() || rate <= 0.0 || rate > 1.0 {
            return Err(format!(
                "--sample takes a fraction greater than 0 and at most 1, not `{rate}`"
            ));
        }
        let scale = f64::from(lingrep_core::execution::RATE_SCALE);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "bounded to (0, RATE_SCALE] by the range check above"
        )]
        let per_million = (rate * scale).round() as u32;
        let sample = lingrep_core::execution::CorpusSample::new(per_million, self.seed)
            .ok_or_else(|| {
                format!(
                    "--sample {rate} rounds to zero; use a rate of at least {:.7}",
                    1.0 / scale
                )
            })?;
        Ok(Some(sample))
    }
}

/// Optional prepared-artifact behavior for non-interactive corpus commands.
#[derive(Clone, Debug, Default, Args)]
pub struct CacheArgs {
    /// Save analyzed input beside ROOT and reuse it on later runs.
    ///
    /// Reusing an artifact scans ROOT to verify its exact source identity.
    /// Specify a known artifact with `--corpus` to skip source verification.
    ///
    /// By default, ROOT is analyzed directly without reading or writing an
    /// artifact. Stdin cannot be cached.
    #[arg(long, conflicts_with = "corpus", help_heading = "Input")]
    pub cache: bool,
}

/// The two formats whose root shape is part of the format: `bccwj` is a
/// distribution root (a directory containing `C-XML/` and `DOC/`), and
/// `soranoha` is one bulk archive file. Every command that declares
/// `--input-format` calls this before opening any input, so a directory or
/// stdin given for these formats is reported as a format mismatch. Returns the
/// message; each caller wraps it in its own error type.
pub(crate) fn validate_format_root(
    format: CorpusFormat,
    root: Option<&Path>,
    stdin: bool,
) -> Result<(), String> {
    match format {
        CorpusFormat::Bccwj if stdin || root.is_none_or(|root| !root.is_dir()) => Err(
            "bccwj input must be a distribution root (a directory containing C-XML/ and DOC/)"
                .to_owned(),
        ),
        CorpusFormat::Soranoha | CorpusFormat::SoranohaTei if stdin || root.is_none_or(|root| !root.is_file()) => Err(
            "soranoha input must be a bulk archive file (the .zip downloaded from soranoha.org)"
                .to_owned(),
        ),
        _ => Ok(()),
    }
}

impl QueryInputArgs {
    pub(crate) fn direct_format(&self) -> CorpusFormat {
        let root = self.root.as_deref().filter(|path| *path != Path::new("-"));
        lingrep_core::corpus::resolve_input_format(root, self.input_format)
    }

    /// Resolve the dictionary for a direct-input execution.
    ///
    /// Environment fallback is resolved here rather than by
    /// clap: a prepared artifact ignores `LINGREP_DICTIONARY_PATH` entirely,
    /// including when the inherited value is invalid.
    pub fn direct_dictionary_path(&self) -> Result<PathBuf, CliError> {
        crate::analyzer_selection::select_vibrato_dictionary(self.dict_path.as_deref())
            .map(|(path, _)| path)
            .ok_or_else(|| {
                CliError::InvalidArgs(format!(
                    "direct input requires a dictionary: {}",
                    crate::packaged_dictionaries::MISSING_DICTIONARY_HINT
                ))
            })
    }
}

/// Recursive source-admission bounds.
#[derive(Debug, Clone, Args)]
pub struct TraversalArgs {
    /// Maximum number of nested directories below ROOT.
    #[arg(
        long,
        default_value_t = 64,
        value_parser = positive_usize,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_traversal_depth: usize,
    /// Maximum number of filesystem entries examined under ROOT.
    #[arg(
        long,
        default_value_t = 100_000_000,
        value_parser = positive_u64,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_source_entries: u64,
    /// Maximum number of entries accepted from any one directory.
    #[arg(
        long,
        default_value_t = 1_000_000,
        value_parser = positive_usize,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_directory_entries: usize,
    /// Maximum number of documents discovered under ROOT.
    #[arg(
        long,
        default_value_t = 10_000_000,
        value_parser = positive_u64,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_documents: u64,
    /// Maximum bytes used to retain the discovered source index.
    #[arg(
        long,
        default_value_t = 536_870_912,
        value_parser = positive_usize,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_source_index_bytes: usize,
}

impl Default for TraversalArgs {
    fn default() -> Self {
        Self {
            max_traversal_depth: 64,
            max_source_entries: 100_000_000,
            max_directory_entries: 1_000_000,
            max_documents: 10_000_000,
            max_source_index_bytes: 536_870_912,
        }
    }
}

impl From<&TraversalArgs> for TraversalLimits {
    fn from(args: &TraversalArgs) -> Self {
        Self {
            max_depth: args.max_traversal_depth,
            max_source_entries: args.max_source_entries,
            max_directory_entries: args.max_directory_entries,
            max_documents: args.max_documents,
            max_index_bytes: args.max_source_index_bytes,
        }
    }
}

/// Analysis choices for commands that can build tokens from direct input.
#[derive(Clone, Debug, Args)]
pub struct ResourceArgs {
    /// Normalize input text before analysis; `none`, the default, reads the
    /// source unchanged.
    #[arg(
        long,
        value_enum,
        default_value_t,
        help_heading = "Analysis",
        hide_short_help = true
    )]
    pub normalization: NormalizationArg,

    /// Built-in analyzer for direct text input. Use --analyzer-config for external adapters.
    #[arg(long, value_enum, default_value_t, help_heading = "Analysis")]
    pub analyzer: AnalyzerArg,

    /// Extract token text only (`text`) or full morphology (the default).
    #[arg(
        long,
        value_enum,
        default_value_t,
        help_heading = "Analysis",
        hide_short_help = true
    )]
    pub profile: ProfileArg,

    /// Treat each input record as one sentence (the default), or let the analyzer segment it.
    #[arg(
        long,
        value_enum,
        default_value_t,
        help_heading = "Analysis",
        hide_short_help = true
    )]
    pub segmentation: SegmentationArg,

    /// Sudachi dictionary file; valid only with `--analyzer sudachi`.
    #[arg(
        long,
        value_name = "PATH",
        help_heading = "Analyzer-specific",
        hide_short_help = true
    )]
    pub sudachi_dict: Option<PathBuf>,

    /// Sudachi resource directory holding `char.def`; without it, the copy
    /// built into `ling` is used. Sudachi's input-text plugins are not loaded,
    /// so `rewrite.def` and `sudachi.json` do not affect analysis.
    #[arg(
        long,
        value_name = "DIRECTORY",
        help_heading = "Analyzer-specific",
        hide_short_help = true
    )]
    pub sudachi_resources: Option<PathBuf>,

    /// Sudachi split mode; `c` when omitted.
    #[arg(
        long,
        value_enum,
        help_heading = "Analyzer-specific",
        hide_short_help = true
    )]
    pub sudachi_split: Option<SudachiSplitArg>,

    /// Sudachi dictionary edition, recorded in the analysis identity; read
    /// from a `system_small.dic`, `system_core.dic` or `system_full.dic` file
    /// name when omitted.
    #[arg(
        long,
        value_enum,
        help_heading = "Analyzer-specific",
        hide_short_help = true
    )]
    pub sudachi_edition: Option<SudachiEditionArg>,

    /// Analyzer settings file, including a spaCy or Stanza setup output.
    ///
    /// Paths in the TOML file are relative to that file.
    #[arg(long, value_name = "FILE", help_heading = "Analysis", conflicts_with_all = ["analyzer", "sudachi_dict", "sudachi_resources", "sudachi_split", "sudachi_edition"])]
    pub analyzer_config: Option<PathBuf>,

    #[command(flatten)]
    pub runtime: RuntimeArgs,
}

/// Resource bounds and execution controls shared by direct and prepared input.
#[derive(Clone, Debug, Args)]
pub struct RuntimeArgs {
    #[command(flatten)]
    pub traversal: TraversalArgs,

    /// Reject raw sentences above this byte limit; otherwise use the input-record memory bound.
    #[arg(
        long,
        value_parser = positive_usize,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_sentence_bytes: Option<usize>,

    /// Maximum bytes accepted for one physical input record: a JSONL document,
    /// or a plaintext or Markdown line. Independent of `--batch-raw-bytes`,
    /// which limits a batch of admitted sentences rather than a document.
    #[arg(
        long,
        default_value_t = DEFAULT_MAX_INPUT_RECORD_BYTES,
        value_parser = positive_usize,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_record_bytes: usize,

    /// Maximum sentence count retained in one physical batch.
    #[arg(
        long,
        default_value_t = DEFAULT_MAX_STAGE_SENTENCES,
        value_parser = positive_usize,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub batch_sentences: usize,

    /// Target raw UTF-8 bytes per batch; a larger sentence runs alone.
    #[arg(
        long,
        default_value_t = DEFAULT_MAX_STAGE_INPUT_BYTES,
        value_parser = positive_usize,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub batch_raw_bytes: usize,

    /// Maximum estimated memory bytes retained for tokenized execution.
    #[arg(
        long,
        default_value_t = DEFAULT_MAX_TOKENIZED_BYTES,
        value_parser = positive_usize,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_tokenized_bytes: usize,

    /// Maximum bytes of temporary storage created by this process.
    #[arg(
        long,
        default_value_t = DEFAULT_MAX_TEMP_BYTES,
        value_parser = positive_u64,
        help_heading = "Safety limits",
        hide_short_help = true
    )]
    pub max_temp_bytes: u64,

    /// Number of worker threads used for analysis and matching.
    ///
    /// Default: auto, the smaller of the process's available CPU count and the
    /// number of physical cores.
    #[arg(
        long,
        default_value_t = default_workers(),
        hide_default_value = true,
        value_parser = positive_usize,
        help_heading = "Execution", hide_short_help = true)]
    pub workers: usize,

    /// Show progress while a command runs.
    ///
    /// Progress is written to stderr, separately from the results. `auto` shows
    /// delayed status for deferred human output on capable terminals; `always`
    /// also enables progress for streaming and redirected output; `never`
    /// disables progress, and warnings remain visible.
    #[arg(long, value_enum, default_value_t, help_heading = "Execution")]
    pub progress: ProgressMode,
}

/// Resource controls used by interactive Vibrato workflows.
#[derive(Clone, Debug, Args)]
pub struct InteractiveResourceArgs {
    /// Normalize direct input text before analysis; `none`, the default,
    /// reads the source unchanged.
    #[arg(
        long,
        value_enum,
        default_value_t,
        help_heading = "Analysis",
        hide_short_help = true
    )]
    pub normalization: NormalizationArg,

    #[command(flatten)]
    pub runtime: RuntimeArgs,
}

impl InteractiveResourceArgs {
    pub(crate) fn as_resource_args(&self) -> ResourceArgs {
        ResourceArgs {
            normalization: self.normalization,
            runtime: self.runtime.clone(),
            ..ResourceArgs::default()
        }
    }
}

impl std::ops::Deref for ResourceArgs {
    type Target = RuntimeArgs;

    fn deref(&self) -> &Self::Target {
        &self.runtime
    }
}

impl std::ops::Deref for InteractiveResourceArgs {
    type Target = RuntimeArgs;

    fn deref(&self) -> &Self::Target {
        &self.runtime
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum DiagnosticFormat {
    #[default]
    Human,
    Json,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum NormalizationArg {
    Nfc,
    #[default]
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum AnalyzerArg {
    #[default]
    Vibrato,
    Sudachi,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum ProfileArg {
    Text,
    #[default]
    Morphology,
}

impl From<ProfileArg> for lingrep_core::analysis::ExtractionProfile {
    fn from(value: ProfileArg) -> Self {
        match value {
            ProfileArg::Text => Self::Tokenize,
            ProfileArg::Morphology => Self::Morphology,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum SegmentationArg {
    #[default]
    Input,
    Analyzer,
}

impl From<SegmentationArg> for lingrep_core::analysis::SegmentationMode {
    fn from(value: SegmentationArg) -> Self {
        match value {
            SegmentationArg::Input => Self::Input,
            SegmentationArg::Analyzer => Self::Analyzer,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SudachiSplitArg {
    A,
    B,
    C,
}

impl From<SudachiSplitArg> for lingrep_core::analysis::SudachiSplit {
    fn from(value: SudachiSplitArg) -> Self {
        match value {
            SudachiSplitArg::A => Self::A,
            SudachiSplitArg::B => Self::B,
            SudachiSplitArg::C => Self::C,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SudachiEditionArg {
    Small,
    Core,
    Full,
}

impl SudachiEditionArg {
    /// Reads the edition from SudachiDict's file names, `system_<edition>.dic`.
    fn from_dictionary_file_name(dictionary: &std::path::Path) -> Option<Self> {
        match dictionary.file_name()?.to_str()? {
            "system_small.dic" => Some(Self::Small),
            "system_core.dic" => Some(Self::Core),
            "system_full.dic" => Some(Self::Full),
            _ => None,
        }
    }
}

impl From<SudachiEditionArg> for lingrep_core::analysis::SudachiEdition {
    fn from(value: SudachiEditionArg) -> Self {
        match value {
            SudachiEditionArg::Small => Self::Small,
            SudachiEditionArg::Core => Self::Core,
            SudachiEditionArg::Full => Self::Full,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnalyzerCliConfig {
    ConfiguredExternal {
        path: PathBuf,
    },
    Vibrato,
    Sudachi {
        dictionary: PathBuf,
        resources: Option<PathBuf>,
        split: lingrep_core::analysis::SudachiSplit,
        edition: lingrep_core::analysis::SudachiEdition,
    },
}

impl From<NormalizationArg> for lingrep_core::analysis::NormalizationPolicy {
    fn from(value: NormalizationArg) -> Self {
        match value {
            NormalizationArg::Nfc => Self::Nfc,
            NormalizationArg::None => Self::None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExecutionCliConfig {
    pub traversal: TraversalLimits,
    pub normalization: lingrep_core::analysis::NormalizationPolicy,
    pub analyzer: AnalyzerCliConfig,
    pub profile: lingrep_core::analysis::ExtractionProfile,
    pub segmentation: lingrep_core::analysis::SegmentationMode,
    /// Every resource bound this run executes under, in one owned value. The
    /// bounds are not re-derived per command: a command reads `limits` and
    /// passes it through.
    pub limits: ExecutionLimits,
    pub max_temp_bytes: u64,
    pub workers: usize,
    pub adapter_workers: Option<usize>,
    pub progress: ProgressMode,
    pub diagnostic_format: DiagnosticFormat,
    pub(crate) stderr: crate::terminal::RunStderr,
}

fn prepared_input_conflict(matches: &clap::ArgMatches) -> Option<&'static str> {
    let (command, args) = matches.subcommand()?;
    if !matches!(
        command,
        "matches" | "summarize" | "tokenize" | "coverage" | "explore"
    ) || args.get_one::<PathBuf>("corpus").is_none()
    {
        return None;
    }

    let mut candidates = vec![
        "md_include_sections",
        "md_exclude_sections",
        "md_self_labels",
        "md_recover_conversion_artifacts",
        "normalization",
    ];
    if matches!(command, "matches" | "summarize" | "tokenize" | "coverage") {
        candidates.extend([
            "analyzer",
            "profile",
            "segmentation",
            "sudachi_dict",
            "sudachi_resources",
            "sudachi_split",
            "sudachi_edition",
            "analyzer_config",
        ]);
    }
    candidates
        .into_iter()
        .find(|id| args.value_source(id) == Some(clap::parser::ValueSource::CommandLine))
}

const JSONL_ONLY: &[OutputMode] = &[OutputMode::Jsonl];
const MACHINE_ONLY: &[OutputMode] = &[OutputMode::Jsonl, OutputMode::Tsv];
const HUMAN_ONLY: &[OutputMode] = &[OutputMode::Human];

/// Arguments that apply only under some output modes: the subcommand path,
/// the clap argument id, and the modes that accept the argument.
const OUTPUT_MODE_REQUIREMENTS: &[(&str, &str, &[OutputMode])] = &[
    ("matches", "retain", JSONL_ONLY),
    ("matches", "publish_attribute", JSONL_ONLY),
    ("matches", "publish_all_attributes", JSONL_ONLY),
    ("matches", "evidence", MACHINE_ONLY),
    ("matches", "source_metadata", JSONL_ONLY),
    ("matches", "blocks", JSONL_ONLY),
    ("matches", "align_hits", HUMAN_ONLY),
    ("matches", "morpheme_separator", HUMAN_ONLY),
    ("matches", "context_color_depth", HUMAN_ONLY),
    ("matches", "context_color_theme", HUMAN_ONLY),
    ("summarize", "grouping_coverage", JSONL_ONLY),
    ("summarize", "by_document", JSONL_ONLY),
    ("summarize", "by_section", JSONL_ONLY),
    ("summarize", "by_metadata", JSONL_ONLY),
    ("summarize", "by_window", JSONL_ONLY),
    ("summarize", "blocks", JSONL_ONLY),
    (
        "summarize",
        "write_table",
        &[OutputMode::Jsonl, OutputMode::Human],
    ),
    ("table", "by_document", JSONL_ONLY),
    ("table", "by_metadata", JSONL_ONLY),
];

/// The innermost subcommand's space-separated path and its matches.
fn leaf_subcommand(matches: &clap::ArgMatches) -> (String, &clap::ArgMatches) {
    let mut path = Vec::new();
    let mut leaf = matches;
    while let Some((name, sub)) = leaf.subcommand() {
        path.push(name);
        leaf = sub;
    }
    (path.join(" "), leaf)
}

/// The first argument in [`OUTPUT_MODE_REQUIREMENTS`] given on the command
/// line that `output` does not accept: its long flag and an error message.
fn output_mode_violation(
    path: &str,
    command: &clap::Command,
    leaf: &clap::ArgMatches,
    output: OutputMode,
) -> Option<(String, String)> {
    let (_, id, allowed) = OUTPUT_MODE_REQUIREMENTS
        .iter()
        .find(|(name, id, allowed)| {
            *name == path
                && !allowed.contains(&output)
                && leaf
                    .value_source(id)
                    .is_some_and(|source| source != clap::parser::ValueSource::DefaultValue)
        })?;
    let flag = command
        .get_arguments()
        .find(|argument| argument.get_id() == *id)
        .and_then(clap::Arg::get_long)
        .map_or_else(|| (*id).to_owned(), |long| format!("--{long}"));
    let message = if *allowed == JSONL_ONLY {
        format!("{flag} requires --json")
    } else if *allowed == MACHINE_ONLY {
        format!("{flag} requires --json or --tsv")
    } else {
        let selector = match output {
            OutputMode::Jsonl => "--json",
            OutputMode::Tsv => "--tsv",
            OutputMode::Human => "human output",
        };
        format!("{flag} cannot be used with {selector}")
    };
    Some((flag, message))
}

impl Cli {
    /// Parse and apply cross-command constraints involving global selectors.
    pub fn try_parse_from<I, T>(args: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        Self::parse_with(Self::command(), args)
    }

    pub(crate) fn try_parse_question_contrast(
        args: Vec<std::ffi::OsString>,
    ) -> Result<Self, clap::Error> {
        let command = Self::command().mut_subcommand("contrast", |command| {
            command.mut_group(COUNT_SOURCE_GROUP, |group| group.required(false))
        });
        Self::parse_with(command, args)
    }

    fn parse_with<I, T>(command: clap::Command, args: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        let matches = command.try_get_matches_from(args)?;
        if let Some(option) = prepared_input_conflict(&matches) {
            return Err(Self::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                format!(
                    "--{} applies only to direct input; a prepared artifact already records its reader and analysis settings",
                    option.replace('_', "-")
                ),
            ));
        }
        let mut cli = Self::from_arg_matches(&matches)?;
        if let Command::Matches(args) = &mut cli.command
            && let Some(name) = args.dictionary.take()
        {
            args.input.dict_path = Some(
                crate::packaged_dictionaries::installed_path(name).map_err(|error| {
                    Self::command().error(clap::error::ErrorKind::ValueValidation, error)
                })?,
            );
        }
        let (path, leaf) = leaf_subcommand(&matches);
        if ["patterns", "root"].iter().all(|id| {
            leaf.try_get_one::<PathBuf>(id)
                .ok()
                .flatten()
                .is_some_and(|path| path == Path::new("-"))
        }) {
            return Err(Self::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                "--patterns - and the corpus cannot both read stdin",
            ));
        }
        let tsv = leaf.try_get_one::<bool>("tsv").ok().flatten() == Some(&true);
        let output_format = leaf.try_contains_id("output_format").unwrap_or(false);
        if cli.json && tsv {
            return Err(Self::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                "--json cannot be used with --tsv",
            ));
        }
        if cli.json && output_format {
            return Err(Self::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                "--json cannot be used with --output-format",
            ));
        }
        if cli.json && cli.color == ColorMode::Always {
            return Err(Self::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                "--color=always cannot be used with machine output",
            ));
        }
        cli.output = if cli.json {
            OutputMode::Jsonl
        } else if tsv || output_format {
            OutputMode::Tsv
        } else {
            OutputMode::Human
        };
        let mut command = Self::command();
        command.build();
        let leaf_command = path.split(' ').try_fold(&mut command, |command, name| {
            command.find_subcommand_mut(name)
        });
        if let Some(leaf_command) = leaf_command
            && let Some((flag, message)) =
                output_mode_violation(&path, leaf_command, leaf, cli.output)
        {
            let mut error = leaf_command.error(clap::error::ErrorKind::ArgumentConflict, message);
            error.insert(
                clap::error::ContextKind::InvalidArg,
                clap::error::ContextValue::String(flag),
            );
            return Err(error);
        }
        Ok(cli)
    }

    #[must_use]
    pub fn diagnostic_format(&self) -> DiagnosticFormat {
        if self.json {
            DiagnosticFormat::Json
        } else {
            DiagnosticFormat::Human
        }
    }

    /// Return `corpus inventory` arguments without exposing command-tree matching
    /// to every consumer.
    pub fn corpus_sources(&self) -> Option<&CorpusSourcesArgs> {
        match &self.command {
            Command::Corpus(CorpusArgs {
                command: CorpusCommand::Sources(args),
            }) => Some(args),
            _ => None,
        }
    }

    /// Validate cross-field resource relationships before
    /// any command is allowed to publish output.
    pub fn execution_config(&self) -> Result<ExecutionCliConfig, CliError> {
        let resources = match &self.command {
            Command::Check(args) => args.resources.clone(),
            Command::Matches(args) => args.resources.clone(),
            Command::Summarize(args) => args.resources.clone(),
            Command::Corpus(CorpusArgs {
                command: CorpusCommand::Build(args),
            }) => args.resources.clone(),
            Command::Corpus(CorpusArgs {
                command: CorpusCommand::Disk(args),
            }) => args.inputs.resources.clone(),
            Command::Corpus(CorpusArgs {
                command: CorpusCommand::Prune(args),
            }) => args.inputs.resources.clone(),
            Command::Tokenize(args) => args.resources.clone(),
            Command::Attributes(args) => args.resources.clone(),
            Command::Explore(args) => args.query.resources.as_resource_args(),
            Command::Corpus(CorpusArgs {
                command: CorpusCommand::Sources(args),
            }) => ResourceArgs::with_traversal(args.traversal.clone(), args.progress),
            Command::Doctor(args) => ResourceArgs {
                analyzer_config: args.analyzer_config.clone(),
                profile: args.profile,
                segmentation: args.segmentation,
                normalization: args.normalization,
                ..ResourceArgs::default()
            },
            Command::SelfManage(_)
            | Command::Dictionary(_)
            | Command::Fmt(_)
            | Command::Neighbors(_)
            | Command::Diff(_)
            | Command::Analyzer(_)
            | Command::Table(_)
            | Command::Contrast(_)
            | Command::Mine(_)
            | Command::MineSignificance(_)
            | Command::Question(_)
            | Command::Report(_)
            | Command::Corpus(CorpusArgs {
                command:
                    CorpusCommand::List
                    | CorpusCommand::History(_)
                    | CorpusCommand::Inspect(_)
                    | CorpusCommand::Variants(_)
                    | CorpusCommand::Render(_)
                    | CorpusCommand::Name(_),
            })
            | Command::Describe(_)
            | Command::Completions(_)
            | Command::Manpages(_)
            | Command::Schema(_) => ResourceArgs::default(),
            #[cfg(feature = "web")]
            Command::Serve(_) => ResourceArgs::default(),
        };

        let limits = ExecutionLimits {
            max_sentence_bytes: resources
                .max_sentence_bytes
                .unwrap_or(resources.max_record_bytes),
            max_input_record_bytes: resources.max_record_bytes,
            max_stage_sentences: resources.batch_sentences,
            max_stage_input_bytes: resources.batch_raw_bytes,
            max_tokenized_bytes: resources.max_tokenized_bytes,
        };
        // `ExecutionLimits::validate` checks every rule that relates one bound to
        // another; this function does not repeat those checks.
        limits
            .validate()
            .map_err(|error| CliError::InvalidArgs(limit_diagnostic(&error)))?;

        let has_sudachi_options = resources.sudachi_dict.is_some()
            || resources.sudachi_resources.is_some()
            || resources.sudachi_split.is_some()
            || resources.sudachi_edition.is_some();
        let analyzer = if let Some(path) = resources.analyzer_config.as_ref() {
            AnalyzerCliConfig::ConfiguredExternal { path: path.clone() }
        } else {
            match resources.analyzer {
                AnalyzerArg::Vibrato => {
                    if has_sudachi_options {
                        return Err(CliError::InvalidArgs(
                            "Sudachi options require --analyzer sudachi".into(),
                        ));
                    }
                    AnalyzerCliConfig::Vibrato
                }
                AnalyzerArg::Sudachi => {
                    let dictionary = resources.sudachi_dict.clone().ok_or_else(|| {
                        CliError::InvalidArgs(
                            "--sudachi-dict is required with --analyzer sudachi".into(),
                        )
                    })?;
                    let edition = resources
                        .sudachi_edition
                        .or_else(|| SudachiEditionArg::from_dictionary_file_name(&dictionary))
                        .ok_or_else(|| {
                            CliError::InvalidArgs(format!(
                                "the Sudachi edition cannot be read from the file name {}; \
                             pass --sudachi-edition small, core or full",
                                dictionary.display()
                            ))
                        })?;
                    AnalyzerCliConfig::Sudachi {
                        dictionary,
                        resources: resources.sudachi_resources.clone(),
                        split: resources.sudachi_split.unwrap_or(SudachiSplitArg::C).into(),
                        edition: edition.into(),
                    }
                }
            }
        };
        let direct_dictionary = match &self.command {
            Command::Check(args) => args.dict_path.as_ref(),
            Command::Matches(args) => args.input.dict_path.as_ref(),
            Command::Summarize(args) => args.input.dict_path.as_ref(),
            Command::Tokenize(args) => args.input.dict_path.as_ref(),
            Command::Attributes(args) => args.input.dict_path.as_ref(),
            Command::Explore(args) => args.query.input.dict_path.as_ref(),
            Command::Corpus(CorpusArgs {
                command: CorpusCommand::Build(args),
            }) => args.dict_path.as_ref(),
            _ => None,
        };
        if !matches!(&analyzer, AnalyzerCliConfig::Vibrato) && direct_dictionary.is_some() {
            return Err(CliError::InvalidArgs(
                "--dict-path is valid only with --analyzer vibrato".into(),
            ));
        }

        let adapter_workers = match &self.command {
            Command::Corpus(CorpusArgs {
                command: CorpusCommand::Build(args),
            }) => args.adapter_workers,
            _ => None,
        };
        Ok(ExecutionCliConfig {
            traversal: TraversalLimits::from(&resources.traversal),
            normalization: resources.normalization.into(),
            analyzer,
            profile: resources.profile.into(),
            segmentation: resources.segmentation.into(),
            limits,
            max_temp_bytes: resources.max_temp_bytes,
            workers: resources.workers,
            adapter_workers,
            progress: resources.progress,
            diagnostic_format: self.diagnostic_format(),
            stderr: crate::terminal::RunStderr::new(std::io::stderr()),
        })
    }
}

impl ExecutionCliConfig {
    /// CoNLL-U preserves the FORM column regardless of `--normalization`.
    pub(crate) fn reader_normalization(
        &self,
        format: lingrep_core::corpus::CorpusFormat,
    ) -> lingrep_core::analysis::NormalizationPolicy {
        if format == lingrep_core::corpus::CorpusFormat::Conllu {
            lingrep_core::analysis::NormalizationPolicy::None
        } else {
            self.normalization
        }
    }
}

impl ResourceArgs {
    pub(crate) fn normalization(&self) -> lingrep_core::analysis::NormalizationPolicy {
        self.normalization.into()
    }

    fn with_traversal(traversal: TraversalArgs, progress: ProgressMode) -> Self {
        Self {
            runtime: RuntimeArgs {
                traversal,
                progress,
                ..RuntimeArgs::default()
            },
            ..Self::default()
        }
    }
}

impl Default for RuntimeArgs {
    fn default() -> Self {
        Self {
            traversal: TraversalArgs::default(),
            max_sentence_bytes: None,
            max_record_bytes: DEFAULT_MAX_INPUT_RECORD_BYTES,
            batch_sentences: DEFAULT_MAX_STAGE_SENTENCES,
            batch_raw_bytes: DEFAULT_MAX_STAGE_INPUT_BYTES,
            max_tokenized_bytes: DEFAULT_MAX_TOKENIZED_BYTES,
            max_temp_bytes: DEFAULT_MAX_TEMP_BYTES,
            workers: default_workers(),
            progress: ProgressMode::Auto,
        }
    }
}

impl Default for ResourceArgs {
    fn default() -> Self {
        Self {
            normalization: NormalizationArg::None,
            analyzer: AnalyzerArg::Vibrato,
            profile: ProfileArg::Morphology,
            segmentation: SegmentationArg::Input,
            sudachi_dict: None,
            sudachi_resources: None,
            sudachi_split: None,
            sudachi_edition: None,
            analyzer_config: None,
            runtime: RuntimeArgs::default(),
        }
    }
}

#[cfg(test)]
mod analyzer_selection_tests {
    use super::*;

    #[test]
    fn every_output_mode_requirement_names_an_argument_of_its_subcommand() {
        let command = Cli::command();
        for (path, id, _) in OUTPUT_MODE_REQUIREMENTS {
            let subcommand = command
                .find_subcommand(path)
                .unwrap_or_else(|| panic!("{path}"));
            assert!(
                subcommand
                    .get_arguments()
                    .any(|argument| argument.get_id() == *id),
                "{path} {id}"
            );
        }
    }

    #[test]
    fn output_mode_is_resolved_from_the_selector_flags() {
        for (args, expected) in [
            (
                &["ling", "--json", "matches", "--pattern", "[]", "-"][..],
                OutputMode::Jsonl,
            ),
            (
                &["ling", "matches", "--tsv", "--pattern", "[]", "-"][..],
                OutputMode::Tsv,
            ),
            (
                &["ling", "matches", "--pattern", "[]", "-"][..],
                OutputMode::Human,
            ),
            (
                &["ling", "tokenize", "--output-format", "conllu", "-"][..],
                OutputMode::Tsv,
            ),
            (
                &["ling", "corpus", "inventory", "--tsv", "."][..],
                OutputMode::Tsv,
            ),
        ] {
            assert_eq!(
                Cli::try_parse_from(args).unwrap().output,
                expected,
                "{args:?}"
            );
        }
    }

    #[test]
    fn catalog_usage_lists_separate_invocations_and_requires_one_source() {
        for name in [
            "matches",
            "summarize",
            "explore",
            "check",
            "table",
            "contrast",
        ] {
            let mut cli = Cli::command();
            cli.build();
            let command = cli.find_subcommand_mut(name).unwrap();
            for help in [command.render_help(), command.render_long_help()] {
                let help = help.to_string();
                assert!(!help.contains("<--"), "{name}: {help}");
                let usage = command.render_usage().to_string();
                assert_eq!(usage.lines().count(), 2, "{name}: {usage}");
                assert!(help.contains("--pattern <PATTERN>"), "{name}: {help}");
                assert!(help.contains("--patterns <FILE>"), "{name}: {help}");
            }
            let required = match name {
                "table" => vec!["--corpus", "corpus", "table"],
                "contrast" => vec!["--corpus", "corpus", "--table", "table"],
                "matches" | "summarize" | "explore" => vec!["input.txt"],
                _ => vec![],
            };
            let mut args = vec!["ling", name];
            args.extend(required);
            assert!(Cli::try_parse_from(&args).is_err(), "{name}");
            for source in [["--pattern", "[]."], ["--patterns", "catalog.lx"]] {
                let mut invocation = args.clone();
                invocation.extend(source);
                Cli::try_parse_from(invocation).unwrap_or_else(|error| panic!("{name}: {error}"));
            }
            args.extend(["--pattern", "[].", "--patterns", "catalog.lx"]);
            assert!(Cli::try_parse_from(args).is_err(), "{name}");
        }
    }

    #[test]
    fn direct_analysis_defaults_to_vibrato_unnormalized_morphology_input() {
        let cli = Cli::try_parse_from(["ling", "matches", "--pattern", "[]", "input.txt"]).unwrap();
        let config = cli.execution_config().unwrap();
        assert_eq!(config.analyzer, AnalyzerCliConfig::Vibrato);
        assert_eq!(
            config.normalization,
            lingrep_core::analysis::NormalizationPolicy::None
        );
        assert_eq!(
            config.profile,
            lingrep_core::analysis::ExtractionProfile::Morphology
        );
        assert_eq!(
            config.segmentation,
            lingrep_core::analysis::SegmentationMode::Input
        );
    }

    #[test]
    fn sudachi_requires_its_complete_native_selection_and_rejects_dict_path() {
        let incomplete = Cli::try_parse_from([
            "ling",
            "matches",
            "--pattern",
            "[]",
            "--analyzer",
            "sudachi",
            "input.txt",
        ])
        .unwrap();
        assert!(incomplete.execution_config().is_err());

        let conflicting = Cli::try_parse_from([
            "ling",
            "matches",
            "--pattern",
            "[]",
            "--analyzer",
            "sudachi",
            "--sudachi-dict",
            "system_core.dic",
            "--sudachi-resources",
            "resources",
            "--sudachi-split",
            "b",
            "--dict-path",
            "vibrato.dic",
            "input.txt",
        ])
        .unwrap();
        assert!(conflicting.execution_config().is_err());
    }

    #[test]
    fn normalization_defaults_to_none_for_every_analyzer_and_an_explicit_choice_wins() {
        use lingrep_core::analysis::NormalizationPolicy::{Nfc, None as Raw};
        let normalization = |extra: &[&str]| {
            let mut args = vec!["ling", "matches", "--pattern", "[]"];
            args.extend_from_slice(extra);
            args.push("input.txt");
            Cli::try_parse_from(args)
                .unwrap()
                .execution_config()
                .unwrap()
                .normalization
        };
        let sudachi = ["--analyzer", "sudachi", "--sudachi-dict", "system_core.dic"];
        assert_eq!(normalization(&[]), Raw);
        assert_eq!(normalization(&["--normalization", "nfc"]), Nfc);
        assert_eq!(normalization(&sudachi), Raw);
        assert_eq!(
            normalization(&[&sudachi[..], &["--normalization", "nfc"]].concat()),
            Nfc
        );
    }

    #[test]
    fn sudachi_defaults_split_c_built_in_resources_and_the_file_name_edition() {
        use lingrep_core::analysis::{SudachiEdition, SudachiSplit};
        let select = |extra: &[&str]| {
            let mut args = vec![
                "ling",
                "matches",
                "--pattern",
                "[]",
                "--analyzer",
                "sudachi",
            ];
            args.extend_from_slice(extra);
            args.push("input.txt");
            Cli::try_parse_from(args)
                .unwrap()
                .execution_config()
                .map(|config| config.analyzer)
        };
        let sudachi = |dictionary: &str, edition, split, resources: Option<&str>| {
            AnalyzerCliConfig::Sudachi {
                dictionary: dictionary.into(),
                resources: resources.map(PathBuf::from),
                split,
                edition,
            }
        };
        for (args, expected) in [
            (
                vec!["--sudachi-dict", "d/system_small.dic"],
                sudachi(
                    "d/system_small.dic",
                    SudachiEdition::Small,
                    SudachiSplit::C,
                    None,
                ),
            ),
            (
                vec!["--sudachi-dict", "system_full.dic", "--sudachi-split", "a"],
                sudachi(
                    "system_full.dic",
                    SudachiEdition::Full,
                    SudachiSplit::A,
                    None,
                ),
            ),
            (
                vec![
                    "--sudachi-dict",
                    "custom.dic",
                    "--sudachi-edition",
                    "core",
                    "--sudachi-resources",
                    "r",
                ],
                sudachi(
                    "custom.dic",
                    SudachiEdition::Core,
                    SudachiSplit::C,
                    Some("r"),
                ),
            ),
            (
                vec![
                    "--sudachi-dict",
                    "system_full.dic",
                    "--sudachi-edition",
                    "small",
                ],
                sudachi(
                    "system_full.dic",
                    SudachiEdition::Small,
                    SudachiSplit::C,
                    None,
                ),
            ),
        ] {
            assert_eq!(select(&args).unwrap(), expected, "{args:?}");
        }

        let unnamed = select(&["--sudachi-dict", "custom.dic"]).unwrap_err();
        assert!(
            unnamed.to_string().contains("--sudachi-edition"),
            "{unnamed}"
        );

        let edition_without_sudachi = Cli::try_parse_from([
            "ling",
            "matches",
            "--pattern",
            "[]",
            "--sudachi-edition",
            "core",
            "input.txt",
        ])
        .unwrap();
        assert!(edition_without_sudachi.execution_config().is_err());
    }

    #[test]
    fn prepared_corpus_rejects_every_markdown_reader_flag() {
        use clap::Args as _;

        let markdown_command = MarkdownReaderArgs::augment_args(clap::Command::new("markdown"));
        let markdown_args: Vec<_> = markdown_command
            .get_arguments()
            .filter_map(|arg| {
                let long = arg.get_long()?.to_owned();
                let takes_value = arg.get_action().takes_values();
                Some((long, takes_value))
            })
            .collect();
        assert!(
            markdown_args
                .iter()
                .any(|(long, _)| long == "md-recover-conversion-artifacts"),
            "expected MarkdownReaderArgs to expose --md-recover-conversion-artifacts: {markdown_args:?}"
        );

        let subcommands: &[(&str, &[&str])] = &[
            ("matches", &["--pattern", "[]."]),
            ("summarize", &["--pattern", "[]."]),
            ("tokenize", &[]),
            ("coverage", &[]),
            ("explore", &["--pattern", "[]."]),
        ];

        for &(subcommand, required) in subcommands {
            let mut base = vec!["ling", subcommand];
            base.extend_from_slice(required);
            base.extend(["--corpus", "corpus.lingcorpus"]);
            Cli::try_parse_from(&base)
                .unwrap_or_else(|error| panic!("{subcommand} with --corpus should parse: {error}"));

            for (long, takes_value) in &markdown_args {
                let flag = format!("--{long}");
                let mut args = base.clone();
                args.push(&flag);
                if *takes_value {
                    args.push("methods");
                }
                let error = Cli::try_parse_from(&args)
                    .expect_err(&format!("{subcommand} --corpus should reject {flag}"));
                assert_eq!(
                    error.kind(),
                    clap::error::ErrorKind::ArgumentConflict,
                    "{subcommand} {flag}: {error}"
                );
                assert!(
                    error.to_string().contains(&flag),
                    "{subcommand} {flag}: {error}"
                );
            }
        }
    }
}
