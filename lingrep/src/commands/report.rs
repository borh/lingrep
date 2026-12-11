use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use lingrep_cli_common::SafeText;
use lingrep_cli_common::protocol::diagnostic::{
    DiagnosticEnvelope, DiagnosticEvent, DiagnosticSeverity,
};
use lingrep_cli_common::protocol::question::{GroupBy, Question};
use lingrep_cli_common::protocol::{QueryStreamValidator, parse_query_record};

use super::CommandOutcome;
use crate::cli::{ReportBuildArgs, ReportRenderArgs};
use crate::error::CliError;
use crate::presentation::OutputMode;
use crate::protocol::query::{
    CompleteCorpus, Coverage, DirectCompletion, DocumentData, ProtocolKeyField, QueryComplete,
    QueryEvent, QueryMode, QueryRun, SummaryGroupData, Termination,
};
use crate::terminal::TerminalArbiter;

const LARGE_REPORT_ROWS: u64 = 50_000;

struct QueryStream {
    run: Box<QueryRun>,
    complete: QueryComplete,
    definitions: BTreeSet<String>,
}

pub(super) fn run(
    args: &ReportRenderArgs,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    require_human_output(output, "report render")?;
    render(args, terminal, Reproduction::SavedResults)
}

pub(super) fn build(
    args: &ReportBuildArgs,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    require_human_output(output, "report build")?;
    if args.output.try_exists()? {
        return Err(invalid(&args.output, "choose a new output path"));
    }
    let bytes = std::fs::read(&args.question)
        .map_err(|error| CliError::from(error).at_path(&args.question))?;
    let mut question =
        Question::from_json(&bytes).map_err(|error| invalid(&args.question, error))?;
    if question
        .corpus
        .as_ref()
        .and_then(|corpus| corpus.analysis.as_deref())
        .is_none_or(|analysis| blake3::Hash::from_hex(analysis).is_err())
    {
        return Err(invalid(
            &args.question,
            "the question must pin its corpus analysis",
        ));
    }
    if question.contrast.is_some() {
        return Err(invalid(
            &args.question,
            "a report requires a frequency question",
        ));
    }
    if matches!(
        question.group_by,
        Some(GroupBy::Section | GroupBy::Metadata { .. } | GroupBy::Window { .. })
    ) {
        return Err(invalid(
            &args.question,
            "use a corpus or per-document frequency summary",
        ));
    }
    let pattern = question
        .catalog
        .pattern
        .as_deref()
        .filter(|name| !name.is_empty());
    if crate::catalog_input::question_uses_vectors(
        &lingrep_core::fsm::normalize_inline_pattern(&question.catalog.source),
        pattern,
    )? && question.vectors_blake3.is_none()
    {
        return Err(invalid(
            &args.question,
            "pin the word-vector digest in the question",
        ));
    }

    let directory = tempfile::tempdir()?;
    let input = directory.path().join("question.json");
    let summary = directory.path().join("summary.jsonl");
    let mut shown = BTreeSet::new();
    let mut summary_options = vec!["--summarize".to_owned()];
    if let Some(top) = args.top {
        summary_options.extend(["--".to_owned(), format!("--top={top}")]);
    }
    let corpus = args.corpus.as_deref();
    let outcome = run_question(
        &question,
        &input,
        &summary,
        corpus,
        &summary_options,
        terminal,
        &mut shown,
    )?;
    if outcome != CommandOutcome::Success {
        return Ok(outcome);
    }

    let examples = if let Some(limit) = args.example_limit {
        let path = directory.path().join("examples.jsonl");
        question.group_by = None;
        let options = ["--".into(), "--evidence".into(), format!("--limit={limit}")];
        let outcome = run_question(
            &question, &input, &path, corpus, &options, terminal, &mut shown,
        )?;
        if outcome != CommandOutcome::Success {
            return Ok(outcome);
        }
        Some(path)
    } else {
        None
    };
    render(
        &ReportRenderArgs {
            summary,
            examples,
            output: args.output.clone(),
        },
        terminal,
        Reproduction::Question {
            args,
            vectors: question.vectors_blake3.as_deref(),
        },
    )
    .map_err(|error| match error {
        CliError::InvalidArgs(message) => CliError::InvalidArgs(message.replace(
            &directory.path().join("").display().to_string(),
            &format!("{}: ", args.question.display()),
        )),
        error => error,
    })
}

fn run_question(
    question: &Question,
    input: &Path,
    output: &Path,
    corpus: Option<&str>,
    options: &[String],
    terminal: &TerminalArbiter,
    shown: &mut BTreeSet<String>,
) -> Result<CommandOutcome, CliError> {
    if terminal.cancellation().is_cancelled() {
        return Ok(CommandOutcome::Cancelled);
    }
    let bytes = serde_json::to_vec(question).map_err(|error| CliError::Parse(error.to_string()))?;
    std::fs::write(input, bytes)?;
    let mut command = Command::new(std::env::current_exe()?);
    command.args(["--json", "question", "run"]).arg(input);
    if let Some(corpus) = corpus {
        command.args(["--corpus", corpus]);
    }
    let mut child = command
        .args(options)
        .stdin(Stdio::null())
        .stdout(File::create_new(output)?)
        .stderr(Stdio::piped())
        .spawn()?;
    let stderr = child.stderr.take();
    std::thread::scope(|scope| {
        if let Some(stderr) = stderr {
            scope.spawn(|| relay_diagnostics(stderr, shown));
        }
        super::query_support::wait_for_child(&mut child, terminal)
    })
}

/// Rewrites the child's JSON diagnostics as the lines a human-output command
/// prints, once per distinct diagnostic. Other lines pass through.
fn relay_diagnostics(stderr: impl Read, shown: &mut BTreeSet<String>) {
    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
        let text = match serde_json::from_str::<DiagnosticEnvelope>(&line) {
            Ok(envelope) => {
                let DiagnosticEvent::Diagnostic(diagnostic) = envelope.event;
                let severity = match diagnostic.severity {
                    DiagnosticSeverity::Error => "error",
                    DiagnosticSeverity::Warning => "warning",
                };
                let mut text = format!(
                    "{severity}[{}]: {}",
                    SafeText::from_untrusted(&diagnostic.code),
                    SafeText::from_untrusted(&diagnostic.message)
                );
                for suggestion in &diagnostic.suggestions {
                    text.push_str(&format!("\nhelp: {}", SafeText::from_untrusted(suggestion)));
                }
                if !shown.insert(text.clone()) {
                    continue;
                }
                text
            }
            Err(_) => SafeText::from_untrusted(&line).to_string(),
        };
        let _ = writeln!(io::stderr().lock(), "{text}");
    }
}

fn require_human_output(output: OutputMode, command: &'static str) -> Result<(), CliError> {
    if output != OutputMode::Human {
        return Err(CliError::UnsupportedOutput {
            command,
            output: if output == OutputMode::Jsonl {
                "json"
            } else {
                "tsv"
            },
        });
    }
    Ok(())
}

enum Reproduction<'a> {
    SavedResults,
    Question {
        args: &'a ReportBuildArgs,
        vectors: Option<&'a str>,
    },
}

fn render(
    args: &ReportRenderArgs,
    terminal: &TerminalArbiter,
    reproduction: Reproduction<'_>,
) -> Result<CommandOutcome, CliError> {
    let parent = args
        .output
        .parent()
        .filter(|path| !path.as_os_str().is_empty());
    let on_output = |error| CliError::from(error).at_path(&args.output);
    let mut staged = tempfile::Builder::new();
    #[cfg(unix)]
    staged.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let mut staged = staged
        .tempfile_in(parent.unwrap_or(Path::new(".")))
        .map_err(on_output)?;
    let rows = {
        let mut html = BufWriter::new(staged.as_file_mut());
        html.write_all(include_bytes!("../../templates/report.html"))
            .map_err(on_output)?;
        let Some(summary) = render_summary(&mut html, args, terminal)? else {
            return Ok(CommandOutcome::Cancelled);
        };
        if let Some(path) = &args.examples
            && !render_examples(&mut html, path, &summary, terminal)?
        {
            return Ok(CommandOutcome::Cancelled);
        }
        write_reproduction(&mut html, args.examples.is_some(), reproduction).map_err(on_output)?;
        html.write_all(b"</main>\n</body>\n</html>\n")
            .map_err(on_output)?;
        html.flush().map_err(on_output)?;
        summary.complete.counters.records_emitted
    };
    if !terminal.try_claim_completion() {
        return Ok(CommandOutcome::Cancelled);
    }
    lingrep_corpus::fs_capability::persist_noclobber(staged, &args.output).map_err(on_output)?;
    if rows > LARGE_REPORT_ROWS {
        let _ = writeln!(
            io::stderr().lock(),
            "warning[large_report]: the report has {rows} frequency rows; browsers load a report \
             over {LARGE_REPORT_ROWS} rows slowly. Lower --top to shorten it."
        );
    }
    Ok(CommandOutcome::Success)
}

fn write_reproduction(
    html: &mut impl Write,
    has_examples: bool,
    reproduction: Reproduction<'_>,
) -> io::Result<()> {
    html.write_all(b"<section id=\"reproduce\"><h2>Reproduce this report</h2>\n")?;
    match reproduction {
        Reproduction::SavedResults => {
            let (requirement, flag) = if has_examples {
                (
                    "Save the original query results as <code>summary.jsonl</code> and <code>examples.jsonl</code>.",
                    " --examples examples.jsonl",
                )
            } else {
                (
                    "Save the original summary as <code>summary.jsonl</code>.",
                    "",
                )
            };
            writeln!(
                html,
                "<p>{requirement}</p>\n<pre><code>ling report render summary.jsonl{flag} --output regenerated.html</code></pre>"
            )?;
        }
        Reproduction::Question { args, vectors } => {
            if args.corpus.is_some() {
                html.write_all(b"<p>Use the original <code>question.json</code> and name the matching local corpus <code>corpus.lingcorpus</code>.</p>\n")?;
            } else {
                html.write_all(b"<p>Save the original question as <code>question.json</code> and use the corpus recorded in it.</p>\n")?;
            }
            if vectors.is_some() {
                html.write_all(b"<p>Set <code>LINGREP_VECTORS_PATH</code> to the word vectors recorded in the question.</p>\n")?;
            }
            html.write_all(b"<pre><code>ling report build question.json")?;
            if args.corpus.is_some() {
                html.write_all(b" --corpus corpus.lingcorpus")?;
            }
            if let Some(top) = args.top {
                write!(html, " --top {top}")?;
            }
            if let Some(limit) = args.example_limit {
                write!(html, " --example-limit {limit}")?;
            }
            html.write_all(b" --output regenerated.html</code></pre>\n")?;
        }
    }
    html.write_all(b"</section>\n")
}

fn invalid(path: &Path, message: impl fmt::Display) -> CliError {
    CliError::InvalidArgs(format!("{}: {message}", path.display()))
}

fn read_query(
    path: &Path,
    mode: QueryMode,
    terminal: &TerminalArbiter,
    mut visit: impl FnMut(&QueryRun, QueryEvent) -> Result<(), CliError>,
) -> Result<Option<QueryStream>, CliError> {
    let read_error = |error| CliError::from(error).at_path(path);
    let mut reader = BufReader::new(File::open(path).map_err(read_error)?);
    let mut validator = QueryStreamValidator::default();
    let mut run = None;
    let mut complete = None;
    let mut definitions = BTreeSet::new();
    let mut result_rows = 0;
    let mut record = Vec::new();
    let mut line = 0;
    while reader.read_until(b'\n', &mut record).map_err(read_error)? != 0 {
        if terminal.cancellation().is_cancelled() {
            return Ok(None);
        }
        line += 1;
        let envelope = parse_query_record(&record, line).map_err(|error| invalid(path, error))?;
        record.clear();
        let Some(envelope) = envelope else { continue };
        validator
            .push(&envelope)
            .map_err(|error| invalid(path, error))?;
        match envelope.event {
            QueryEvent::Run(value) if value.mode == mode => run = Some(value),
            QueryEvent::Run(_) => {
                let expected = match mode {
                    QueryMode::Summarize => "ling --json summarize",
                    QueryMode::Matches => "ling --json matches --evidence",
                };
                return Err(invalid(
                    path,
                    format_args!("expected output from {expected}"),
                ));
            }
            QueryEvent::Definition(definition) => {
                let name = definition
                    .metadata
                    .get("output_name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(&definition.name);
                definitions.insert(name.to_owned());
            }
            QueryEvent::Complete(value) => complete = Some(value),
            event => {
                if matches!(event, QueryEvent::Match(_) | QueryEvent::Summary(_)) {
                    result_rows += 1;
                }
                let Some(run) = &run else {
                    return Err(invalid(path, "expected a run record first"));
                };
                visit(run, event)?;
            }
        }
    }
    validator.finish().map_err(|error| invalid(path, error))?;
    let (Some(run), Some(complete)) = (run, complete) else {
        return Err(invalid(path, "expected a run and a complete record"));
    };
    if result_rows != complete.counters.records_emitted {
        return Err(invalid(
            path,
            "result rows disagree with the complete record",
        ));
    }
    Ok(Some(QueryStream {
        run,
        complete,
        definitions,
    }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SummaryTable {
    Documents,
    Frequencies { by_document: bool },
}

impl SummaryTable {
    fn start(self, active: &mut Option<Self>, html: &mut impl Write) -> io::Result<()> {
        if *active == Some(self) {
            return Ok(());
        }
        if let Some(previous) = active.replace(self) {
            previous.close(html)?;
        }
        match self {
            Self::Documents => html.write_all(
                b"<details><summary>Admitted sentences and tokens by document</summary>\n\
                  <div class=\"table-scroll\" tabindex=\"0\" role=\"region\" aria-label=\"Document counts\"><table>\n\
                  <thead><tr><th scope=\"col\">Document ID</th><th scope=\"col\">Sentences</th>\
                  <th scope=\"col\">Tokens</th></tr></thead><tbody>\n",
            ),
            Self::Frequencies { by_document } => {
                html.write_all(
                    b"<section><h2>Frequencies</h2>\n\
                  <div class=\"table-scroll\" tabindex=\"0\" role=\"region\" aria-label=\"Frequency table\">\n\
                  <table class=\"frequencies\">\n\
                  <thead><tr><th scope=\"col\">Pattern</th><th scope=\"col\">Group</th>",
                )?;
                if by_document {
                    html.write_all(b"<th scope=\"col\">Document ID</th>")?;
                }
                html.write_all(
                    b"<th scope=\"col\">Rank</th>\
                  <th scope=\"col\">Count</th></tr></thead><tbody>\n",
                )
            }
        }
    }

    fn close(self, html: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Documents => html.write_all(b"</tbody></table></div></details>\n"),
            Self::Frequencies { .. } => html.write_all(b"</tbody></table></div></section>\n"),
        }
    }
}

#[derive(Default)]
struct DocumentAdmissions {
    last_document: Option<u64>,
    documents: u64,
    sentences: u64,
    tokens: u64,
}

impl DocumentAdmissions {
    fn push(&mut self, document: &DocumentData) -> Result<(), &'static str> {
        if self
            .last_document
            .is_some_and(|previous| previous >= document.document)
        {
            return Err("document IDs must increase");
        }
        self.last_document = Some(document.document);
        self.documents += 1;
        self.sentences = self
            .sentences
            .checked_add(document.sentences_admitted)
            .ok_or("admitted sentence count exceeds u64")?;
        self.tokens = self
            .tokens
            .checked_add(document.tokens_admitted)
            .ok_or("admitted token count exceeds u64")?;
        Ok(())
    }
}

fn render_summary(
    html: &mut impl Write,
    args: &ReportRenderArgs,
    terminal: &TerminalArbiter,
) -> Result<Option<QueryStream>, CliError> {
    let on_output = |error| CliError::from(error).at_path(&args.output);
    let mut active = None;
    let mut admitted = DocumentAdmissions::default();
    let summary = read_query(
        &args.summary,
        QueryMode::Summarize,
        terminal,
        |run, event| {
            match event {
                QueryEvent::Document(document) => {
                    if matches!(active, Some(SummaryTable::Frequencies { .. })) {
                        return Err(invalid(
                            &args.summary,
                            "document admissions must precede frequency rows",
                        ));
                    }
                    admitted
                        .push(&document)
                        .map_err(|reason| invalid(&args.summary, reason))?;
                    SummaryTable::Documents
                        .start(&mut active, html)
                        .map_err(on_output)?;
                    writeln!(
                        html,
                        "<tr><th scope=\"row\">{}</th><td>{}</td><td>{}</td></tr>",
                        document.document, document.sentences_admitted, document.tokens_admitted
                    )
                    .map_err(on_output)?;
                }
                QueryEvent::Summary(row) => {
                    if row.document.is_some() != admitted.last_document.is_some() {
                        return Err(invalid(
                            &args.summary,
                            "frequency rows disagree with document admissions",
                        ));
                    }
                    SummaryTable::Frequencies {
                        by_document: row.document.is_some(),
                    }
                    .start(&mut active, html)
                    .map_err(on_output)?;
                    write!(html, "<tr><th scope=\"row\">{}</th>", Html(&row.pattern))
                        .map_err(on_output)?;
                    write_group_cell(
                        html,
                        &row.group,
                        row.token_width,
                        &run.analyzer.language_policy,
                    )
                    .map_err(on_output)?;
                    if let Some(document) = row.document {
                        write!(html, "<td>{document}</td>").map_err(on_output)?;
                    }
                    writeln!(html, "<td>{}</td><td>{}</td></tr>", row.rank, row.count)
                        .map_err(on_output)?;
                }
                _ => {
                    return Err(invalid(
                        &args.summary,
                        "use a corpus or per-document frequency summary",
                    ));
                }
            }
            Ok(())
        },
    )?;
    let Some(summary) = summary else {
        return Ok(None);
    };
    if summary.complete.coverage != Coverage::Full {
        return Err(invalid(
            &args.summary,
            "expected a complete frequency summary",
        ));
    }
    let counts = &summary.complete.counters;
    let documents_agree = if summary.run.sample.is_some() {
        admitted.documents <= counts.documents_admitted
    } else {
        admitted.documents == counts.documents_admitted
    };
    if admitted.last_document.is_some()
        && !(documents_agree && admitted.sentences == counts.sentences_admitted)
    {
        return Err(invalid(
            &args.summary,
            "document admissions disagree with the complete record",
        ));
    }
    if let Some(table) = active {
        table.close(html).map_err(on_output)?;
    }
    if !matches!(active, Some(SummaryTable::Frequencies { .. })) {
        html.write_all(b"<p>No frequency rows.</p>\n")
            .map_err(on_output)?;
    }
    write_provenance(
        html,
        &summary,
        admitted.last_document.map(|_| admitted.tokens),
    )
    .map_err(on_output)?;
    Ok(Some(summary))
}

/// Writes the group cell of a frequency row. `lang` marks the corpus text and nothing else
/// in the cell.
fn write_group_cell(
    html: &mut impl Write,
    group: &SummaryGroupData,
    token_width: Option<impl fmt::Display>,
    lang: &str,
) -> io::Result<()> {
    let lang = Html(lang);
    match (group, &token_width) {
        (
            SummaryGroupData::Surface { value }
            | SummaryGroupData::Unit { value }
            | SummaryGroupData::Term { value },
            None,
        ) => return write!(html, "<td lang=\"{lang}\">{}</td>", Html(value)),
        (
            SummaryGroupData::Surface { value }
            | SummaryGroupData::Unit { value }
            | SummaryGroupData::Term { value },
            Some(_),
        ) => write!(html, "<td><span lang=\"{lang}\">{}</span>", Html(value))?,
        (SummaryGroupData::Key { fields }, _) => {
            html.write_all(b"<td>")?;
            for (index, field) in fields.iter().enumerate() {
                if index != 0 {
                    html.write_all(b"<br>")?;
                }
                match field {
                    ProtocolKeyField::Scalar { name, value } => {
                        write!(
                            html,
                            "{} = <q lang=\"{lang}\">{}</q>",
                            Html(name),
                            Html(value)
                        )?;
                    }
                    ProtocolKeyField::List { name, values } => {
                        write!(html, "{} = [", Html(name))?;
                        for (index, value) in values.iter().enumerate() {
                            if index != 0 {
                                html.write_all(b", ")?;
                            }
                            write!(html, "<q lang=\"{lang}\">{}</q>", Html(value))?;
                        }
                        html.write_all(b"]")?;
                    }
                }
            }
        }
    }
    if let Some(width) = token_width {
        write!(html, " ({width} tokens)")?;
    }
    html.write_all(b"</td>")
}

fn scope(stream: &QueryStream) -> Option<&str> {
    stream
        .complete
        .scope
        .as_ref()
        .map(|scope| scope.clause.as_str())
}

fn analysis(corpus: &CompleteCorpus) -> Option<&str> {
    match corpus {
        CompleteCorpus::Prepared {
            analysis_identity, ..
        }
        | CompleteCorpus::Direct {
            completion:
                DirectCompletion::Known {
                    analysis_identity, ..
                },
        } => Some(analysis_identity),
        _ => None,
    }
}

fn write_provenance(
    html: &mut impl Write,
    stream: &QueryStream,
    admitted_tokens: Option<u64>,
) -> io::Result<()> {
    let run = &stream.run;
    let counts = &stream.complete.counters;
    let scope = match (scope(stream), &run.selection) {
        (Some(clause), _) => Cow::Borrowed(clause),
        (None, Some(selection)) => match selection.document {
            Some(document) => Cow::Owned(format!("Document {document}")),
            None => Cow::Borrowed("All input"),
        },
        (None, None) => Cow::Borrowed("Unrecorded"),
    };
    writeln!(
        html,
        "<section id=\"run\"><h2>About this run</h2><dl>\n\
              <dt>Scope</dt><dd>{}</dd>\n\
              <dt>Admitted documents</dt><dd>{}</dd>\n\
              <dt>Admitted sentences</dt><dd>{}</dd>",
        Html(&scope),
        counts.documents_admitted,
        counts.sentences_admitted
    )?;
    if let Some(tokens) = admitted_tokens {
        writeln!(html, "<dt>Admitted tokens</dt><dd>{tokens}</dd>")?;
    }
    if let Some(top) = run.requested_top {
        writeln!(html, "<dt>Rank limit per partition</dt><dd>{top}</dd>")?;
    }
    if let Some(pattern) = run
        .selection
        .as_ref()
        .and_then(|selection| selection.pattern.as_deref())
    {
        writeln!(html, "<dt>Selected pattern</dt><dd>{}</dd>", Html(pattern))?;
    }
    if let Some(span) = &run.by_span {
        writeln!(html, "<dt>Grouping span</dt><dd>{}</dd>", Html(span))?;
    }
    if counts.records_unkeyed != 0 {
        writeln!(
            html,
            "<dt>Occurrences without a grouping key</dt><dd>{}</dd>",
            counts.records_unkeyed
        )?;
    }
    if let Some(sample) = &run.sample {
        use crate::protocol::query::SampleReport;
        let (unit, rate, seed) = match sample {
            SampleReport::Sentence {
                rate_per_million,
                seed,
            } => ("sentences", rate_per_million, seed),
            SampleReport::TokenBlock {
                rate_per_million,
                seed,
                ..
            } => ("token blocks", rate_per_million, seed),
        };
        writeln!(
            html,
            "<dt>Sample</dt><dd>{rate} {unit} per million, seed {seed}</dd>"
        )?;
    }
    if let Some(exclusions) = &run.sentence_exclusions {
        writeln!(
            html,
            "<dt>Listed sentence exclusions</dt><dd>{}</dd>",
            exclusions.listed_sentences
        )?;
    }
    if let Some(overlaps) = run.overlaps {
        use crate::protocol::query::OverlapsReport;
        let label = match overlaps {
            OverlapsReport::Keep => "Keep",
            OverlapsReport::Longest => "Longest",
        };
        writeln!(html, "<dt>Overlap override</dt><dd>{label}</dd>")?;
    }
    if let Some(identity) = analysis(&stream.complete.corpus) {
        writeln!(
            html,
            "<dt>Corpus analysis</dt><dd><code>{}</code></dd>",
            Html(identity)
        )?;
    }
    writeln!(
        html,
        "<dt>Catalog fingerprint</dt><dd><code>{}</code></dd>",
        Html(&run.catalog_fingerprint)
    )?;
    if !run.matcher_semantics_identity.is_empty() {
        writeln!(
            html,
            "<dt>Matcher revision</dt><dd><code>{}</code></dd>",
            Html(&run.matcher_semantics_identity)
        )?;
    }
    if let Some(vectors) = &run.word_vectors {
        writeln!(
            html,
            "<dt>Word vectors</dt><dd><code>{}</code></dd>",
            Html(&vectors.blake3)
        )?;
    }
    html.write_all(b"</dl></section>\n")
}

fn render_examples(
    html: &mut impl Write,
    path: &Path,
    summary: &QueryStream,
    terminal: &TerminalArbiter,
) -> Result<bool, CliError> {
    html.write_all(b"<section><h2>Concordance examples</h2>\n\
        <div class=\"table-scroll\" tabindex=\"0\" role=\"region\" aria-label=\"Concordance table\"><table>\n\
        <thead><tr><th scope=\"col\">Pattern</th><th scope=\"col\">Document ID</th>\
        <th scope=\"col\">Sentence ID</th><th scope=\"col\">Match</th><th scope=\"col\">Sentence</th>\
        </tr></thead><tbody>\n")?;
    let examples = read_query(path, QueryMode::Matches, terminal, |run, event| {
        let QueryEvent::Match(record) = event else {
            return Err(invalid(path, "expected a match record"));
        };
        let evidence = record
            .evidence
            .ok_or_else(|| invalid(path, "rerun matches with --evidence"))?;
        let lang = Html(&run.analyzer.language_policy);
        writeln!(
            html,
            "<tr><th scope=\"row\">{}</th><td>{}</td><td>{}</td><td lang=\"{lang}\">{}</td><td lang=\"{lang}\">{}</td></tr>",
            Html(&record.pattern),
            record.document_ordinal,
            record.document_sentence_ordinal,
            Html(&record.surface),
            Html(&evidence.sentence)
        )?;
        Ok(())
    })?;
    let Some(examples) = examples else {
        return Ok(false);
    };
    check_examples(path, summary, &examples)?;
    html.write_all(b"</tbody></table></div>\n")?;
    if examples.complete.termination == Termination::ResultLimit {
        html.write_all(b"<p>Stopped at the match limit.</p>\n")?;
    }
    if examples.complete.retained_matches.is_some() {
        html.write_all(b"<p>The match run retained a sample of its results.</p>\n")?;
    }
    if examples.complete.counters.records_emitted == 0 {
        html.write_all(b"<p>No examples.</p>\n")?;
    }
    html.write_all(b"</section>\n")?;
    Ok(true)
}

fn check_examples(
    path: &Path,
    summary: &QueryStream,
    examples: &QueryStream,
) -> Result<(), CliError> {
    let identity = analysis(&summary.complete.corpus);
    if identity.is_none() || identity != analysis(&examples.complete.corpus) {
        return Err(invalid(
            path,
            "examples and summary must use the same corpus analysis",
        ));
    }
    let a = &summary.run;
    let b = &examples.run;
    let (Some(a_selection), Some(b_selection)) = (&a.selection, &b.selection) else {
        return Err(invalid(
            path,
            "rerun the summary and matches with a version of Lingrep that records their selection",
        ));
    };
    if a_selection.raw_matches || b_selection.raw_matches {
        return Err(invalid(
            path,
            "report examples require matches published with catalog policy",
        ));
    }
    if a_selection.document != b_selection.document {
        return Err(invalid(
            path,
            "examples and summary must use the same selected document",
        ));
    }
    if a_selection.pattern != b_selection.pattern {
        return Err(invalid(
            path,
            "examples and summary must use the same selected pattern",
        ));
    }
    if a.catalog_fingerprint != b.catalog_fingerprint
        || a.matcher_semantics_identity != b.matcher_semantics_identity
        || summary.definitions != examples.definitions
    {
        return Err(invalid(
            path,
            "examples and summary must use the same catalog, definitions and matcher",
        ));
    }
    if scope(summary) != scope(examples)
        || a.sample != b.sample
        || a.sentence_exclusions != b.sentence_exclusions
        || a.overlaps != b.overlaps
        || a.word_vectors.as_ref().map(|vectors| &vectors.blake3)
            != b.word_vectors.as_ref().map(|vectors| &vectors.blake3)
    {
        return Err(invalid(
            path,
            "examples and summary must use the same scope, sample, exclusions, overlaps and vectors",
        ));
    }
    Ok(())
}

struct Html<'a>(&'a str);

impl fmt::Display for Html<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut start = 0;
        for (index, character) in self.0.match_indices(['&', '<', '>', '"', '\'']) {
            formatter.write_str(self.0.get(start..index).ok_or(fmt::Error)?)?;
            formatter.write_str(match character {
                "&" => "&amp;",
                "<" => "&lt;",
                ">" => "&gt;",
                "\"" => "&quot;",
                _ => "&#39;",
            })?;
            start = index + 1;
        }
        formatter.write_str(self.0.get(start..).ok_or(fmt::Error)?)
    }
}
