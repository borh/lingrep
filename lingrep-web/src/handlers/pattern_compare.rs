//! `POST /api/pattern/compare`: the occurrences the editor's pattern and the
//! last searched pattern share over the selected corpus, and those only one
//! of them has.
//!
//! The companion `ling` binary runs each pattern with `ling matches` and
//! compares the two streams with `ling diff`, so the page and the command
//! line report one comparison. Each run stops at [`RECORD_LIMIT`] records;
//! `ling diff` then compares the sentences both runs completed and states
//! that bound.

use std::path::Path;
use std::time::Duration;

use askama::Template;
use axum::{Form, Router, extract::State, response::Response, routing::post};
use lingrep_cli_common::protocol::diff::{
    Coverage, DiffEnvelope, DiffEvent, DiffRun, Level, Side, UnpairedDefinition,
};
use lingrep_core::fsm::policy_program::Overlaps;
use serde::Deserialize;

use super::live_summary::scope_clause;
use crate::ling_invocation::{LingInvocation, LingOutput, LingRunError, program, run_ling};
use crate::search_scope::SearchScope;
use crate::state::RequestStore;

const RECORD_LIMIT: &str = "20000";
/// Differing occurrences listed per definition and side.
const EXAMPLES: &str = "20";
const DIFF_BYTES: u64 = 4 * 1024 * 1024;
const MATCH_STREAM_BYTES: u64 = 64 * 1024 * 1024;

pub fn routes() -> Router<RequestStore> {
    Router::new().route("/compare", post(compare))
}

#[derive(Deserialize)]
struct Request {
    /// The pattern of the last search.
    a: String,
    /// The editor's pattern.
    b: String,
    corpus: Option<String>,
    level: Option<String>,
    search_scope: Option<String>,
    overlaps: Option<String>,
}

#[derive(Template)]
#[template(path = "fragments/pattern_compare.html")]
struct CompareFragment {
    outcome: Outcome,
}

enum Outcome {
    /// An i18n key and its English text.
    Failed(&'static str, &'static str),
    /// A comparison and the language tag of the corpus text it quotes.
    Compared(Box<Comparison>, String),
}

struct Comparison {
    level: &'static str,
    scoped: bool,
    /// Sentences scanned, for full coverage.
    sentences_scanned: Option<u64>,
    /// The corpus sentence a run stopped before, for prefix coverage.
    before_corpus_sentence: Option<u64>,
    pairs: Vec<PairView>,
    a_only_definitions: Vec<(String, u64)>,
    b_only_definitions: Vec<(String, u64)>,
    differences_found: bool,
    a_only: u64,
    b_only: u64,
}

struct PairView {
    name: String,
    shared: u64,
    a_only: u64,
    b_only: u64,
    occurrences: Vec<OccurrenceView>,
}

struct OccurrenceView {
    a_only: bool,
    /// The reader address `sentence.start.end`, when the sentence has a
    /// corpus ordinal.
    read: Option<String>,
    surface: String,
    source_name: String,
    unit: String,
}

fn render(outcome: Outcome) -> Response {
    super::render_or_500(CompareFragment { outcome })
}

fn failed(key: &'static str, text: &'static str) -> Response {
    render(Outcome::Failed(key, text))
}

async fn compare(State(store): State<RequestStore>, Form(request): Form<Request>) -> Response {
    let level = match request.level.as_deref() {
        None | Some("span") => Level::Span,
        Some("roles") => Level::Roles,
        Some("record") => Level::Record,
        Some(_) => return failed("diff.failed", "The comparison could not be run."),
    };
    let Some(permit) = store.coordinators.try_acquire_scan_permit() else {
        return failed(
            "diff.busy",
            "Another scan is running. Compare again when it finishes.",
        );
    };
    let (a, b) = (request.a.clone(), request.b.clone());
    let (permit, fingerprints) = match store
        .coordinators
        .pattern_task(move || {
            let fingerprint = |source: &str| {
                crate::patterns::compile_web_pattern(source)
                    .ok()
                    .map(|output| {
                        crate::patterns::compiled_catalog_fingerprint(source, &output.matcher)
                    })
            };
            let fingerprints = fingerprint(&a).zip(fingerprint(&b));
            (permit, fingerprints)
        })
        .await
    {
        Ok(result) => result,
        Err(_) => {
            return failed(
                "diff.busy",
                "Another scan is running. Compare again when it finishes.",
            );
        }
    };
    let Some((a_fingerprint, b_fingerprint)) = fingerprints else {
        return failed(
            "diff.invalid",
            "Both patterns must compile before they can be compared.",
        );
    };
    let Ok(scope) = SearchScope::parse(request.search_scope.as_deref()) else {
        return failed("diff.failed", "The comparison could not be run.");
    };
    let not_ready = || {
        failed(
            "diff.corpus_not_ready",
            "The corpus is not ready to be searched.",
        )
    };
    let Some(slot) = store.corpora.resolve(request.corpus.as_deref()) else {
        return not_ready();
    };
    slot.runtime.start_or_observe().await;
    let Some(ready) = slot.runtime.ready().await else {
        return not_ready();
    };
    let Ok(clause) = scope_clause(&ready, &scope).await else {
        return failed(
            "diff.scope",
            "The scope cannot be applied to this comparison.",
        );
    };
    let (Ok(artifact), Ok(program)) = (
        std::fs::canonicalize(ready.artifact.directory()),
        std::env::current_exe().and_then(|path| program(&path)),
    ) else {
        return failed("diff.failed", "The comparison could not be run.");
    };
    let expected = ExpectedComparison {
        analysis: lingrep_corpus::format_identity(ready.artifact.analysis_identity().as_bytes()),
        source: lingrep_corpus::format_identity(ready.artifact.source_identity().as_bytes()),
        a_fingerprint,
        b_fingerprint,
        level,
        clause: clause.as_deref(),
    };
    let overlaps = crate::snapshot::overlaps_of_form(request.overlaps.as_deref());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    let compared = async {
        let _permit = permit;
        let bytes = run(
            &program,
            &request.a,
            &request.b,
            &artifact,
            clause.as_deref(),
            overlaps,
            level,
            deadline,
        )
        .await?;
        comparison(&bytes, &expected).ok_or(LingRunError::Protocol)
    };
    match compared.await {
        Ok(comparison) => render(Outcome::Compared(
            Box::new(comparison),
            ready.language().to_owned(),
        )),
        Err(error) => {
            tracing::warn!(%error, "pattern comparison failed");
            match error {
                LingRunError::Timeout => failed(
                    "diff.timeout",
                    "The comparison took too long and was stopped.",
                ),
                _ => failed("diff.failed", "The comparison could not be run."),
            }
        }
    }
}

/// Runs both patterns and returns the `ling --json diff` stream.
async fn run(
    program: &Path,
    a: &str,
    b: &str,
    artifact: &Path,
    clause: Option<&str>,
    overlaps: Overlaps,
    level: Level,
    deadline: tokio::time::Instant,
) -> Result<Vec<u8>, LingRunError> {
    let directory = tempfile::tempdir().map_err(LingRunError::Io)?;
    for (name, source) in [("a", a), ("b", b)] {
        std::fs::write(directory.path().join(format!("{name}.lx")), source)
            .map_err(LingRunError::Io)?;
        let output = std::fs::File::create(directory.path().join(format!("{name}.jsonl")))
            .map_err(LingRunError::Io)?;
        let invocation = LingInvocation::new(["--json", "matches"])
            .setting("--patterns", format!("{name}.lx"))
            .setting("--limit", RECORD_LIMIT)
            .server_limits()
            .option("--corpus", artifact)
            .vectors()
            .scope(clause)
            .overlaps(overlaps);
        run_ling(
            program,
            directory.path(),
            &invocation,
            LingOutput::File {
                file: output,
                limit: MATCH_STREAM_BYTES,
            },
            deadline,
        )
        .await?;
    }
    let diff = LingInvocation::new(["--json", "diff", "a.jsonl", "b.jsonl"])
        .setting("--level", level_name(level))
        .setting("--examples", EXAMPLES);
    run_ling(
        program,
        directory.path(),
        &diff,
        LingOutput::Capture(DIFF_BYTES),
        deadline,
    )
    .await
}

struct ExpectedComparison<'a> {
    analysis: String,
    source: String,
    a_fingerprint: String,
    b_fingerprint: String,
    level: Level,
    clause: Option<&'a str>,
}

impl ExpectedComparison<'_> {
    fn accepts(&self, run: &DiffRun) -> bool {
        run.level == self.level
            && run.corpus_kind == "prepared"
            && run.analysis_identity == self.analysis
            && run.source_identity.as_deref() == Some(self.source.as_str())
            && run.a.catalog_fingerprint == self.a_fingerprint
            && run.b.catalog_fingerprint == self.b_fingerprint
            && run.sample.is_none()
            && match &run.scope {
                Some(scope) => self
                    .clause
                    .is_some_and(|clause| scope["clause"].as_str() == Some(clause)),
                None => self.clause.is_none(),
            }
    }
}

/// Reads a complete comparison of the corpus and catalogs admitted by the server.
fn comparison(bytes: &[u8], expected: &ExpectedComparison<'_>) -> Option<Comparison> {
    if !bytes.ends_with(b"\n") {
        return None;
    }
    let mut lines = std::str::from_utf8(bytes).ok()?.lines().peekable();
    let first: DiffEnvelope = serde_json::from_str(lines.next()?).ok()?;
    let DiffEvent::Run(run) = first.event else {
        return None;
    };
    if !expected.accepts(&run) {
        return None;
    }
    let mut pairs: Vec<PairView> = Vec::new();
    while let Some(line) = lines.next() {
        let envelope: DiffEnvelope = serde_json::from_str(line).ok()?;
        match envelope.event {
            DiffEvent::Run(_) => return None,
            DiffEvent::Definition(definition) => pairs.push(PairView {
                name: definition.b,
                shared: definition.shared,
                a_only: definition.a_only,
                b_only: definition.b_only,
                occurrences: Vec::new(),
            }),
            DiffEvent::Occurrence(occurrence) => {
                pairs.last_mut()?.occurrences.push(OccurrenceView {
                    a_only: occurrence.status == Side::AOnly,
                    read: occurrence.corpus_sentence_ordinal.map(|sentence| {
                        format!(
                            "{sentence}.{}.{}",
                            occurrence.span.start, occurrence.span.end
                        )
                    }),
                    surface: occurrence.surface,
                    source_name: occurrence.source_name,
                    unit: occurrence.unit,
                })
            }
            DiffEvent::Complete(complete) if lines.peek().is_none() => {
                let (sentences_scanned, before_corpus_sentence) = match run.coverage {
                    Coverage::Full { sentences_scanned } => (Some(sentences_scanned), None),
                    Coverage::Prefix {
                        before_corpus_sentence,
                    } => (None, Some(before_corpus_sentence)),
                };
                let unpaired = |definitions: Vec<UnpairedDefinition>| {
                    definitions
                        .into_iter()
                        .map(|definition| (definition.name, definition.records))
                        .collect()
                };
                return Some(Comparison {
                    level: level_name(run.level),
                    scoped: expected.clause.is_some(),
                    sentences_scanned,
                    before_corpus_sentence,
                    pairs,
                    a_only_definitions: unpaired(complete.a_only_definitions),
                    b_only_definitions: unpaired(complete.b_only_definitions),
                    differences_found: complete.differences_found,
                    a_only: complete.a_only,
                    b_only: complete.b_only,
                });
            }
            DiffEvent::Complete(_) => return None,
        }
    }
    None
}

const fn level_name(level: Level) -> &'static str {
    match level {
        Level::Span => "span",
        Level::Roles => "roles",
        Level::Record => "record",
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use crate::handlers::live_summary::tests::{argv_recorder, recorded_argv};
    #[cfg(target_os = "linux")]
    use serde_json::json;

    /// `ling --json diff --level span --examples 4` output for `noun := [upos=NOUN].`
    /// against `noun := [upos=NOUN] [upos=ADP].` and `verb := [upos=VERB].`
    const DIFF: &str = include_str!("../../tests/fixtures/ling/diff.jsonl");

    fn expected(level: Level) -> ExpectedComparison<'static> {
        let first: DiffEnvelope = serde_json::from_str(DIFF.lines().next().unwrap()).unwrap();
        let DiffEvent::Run(run) = first.event else {
            panic!("missing run fixture");
        };
        ExpectedComparison {
            analysis: run.analysis_identity,
            source: run.source_identity.unwrap(),
            a_fingerprint: run.a.catalog_fingerprint,
            b_fingerprint: run.b.catalog_fingerprint,
            level,
            clause: None,
        }
    }

    fn summary(comparison: &Comparison) -> Vec<String> {
        let mut lines = vec![format!(
            "{} scoped={} scanned={:?} before={:?} differences={} a_only={} b_only={} a_defs={:?} b_defs={:?}",
            comparison.level,
            comparison.scoped,
            comparison.sentences_scanned,
            comparison.before_corpus_sentence,
            comparison.differences_found,
            comparison.a_only,
            comparison.b_only,
            comparison.a_only_definitions,
            comparison.b_only_definitions,
        )];
        for pair in &comparison.pairs {
            lines.push(format!(
                "{} shared={} a_only={} b_only={}",
                pair.name, pair.shared, pair.a_only, pair.b_only
            ));
            lines.extend(pair.occurrences.iter().map(|occurrence| {
                format!(
                    "  a_only={} read={:?} {} {} {}",
                    occurrence.a_only,
                    occurrence.read,
                    occurrence.surface,
                    occurrence.source_name,
                    occurrence.unit
                )
            }));
        }
        lines
    }

    #[test]
    fn a_diff_stream_reads_into_the_comparison_view() {
        let comparison = comparison(DIFF.as_bytes(), &expected(Level::Span)).unwrap();
        assert_eq!(
            summary(&comparison),
            [
                r#"span scoped=false scanned=Some(3) before=None differences=true a_only=4 b_only=3 a_defs=[] b_defs=[("verb", 2)]"#,
                "noun shared=0 a_only=4 b_only=3",
                r#"  a_only=true read=Some("0.0.1") 猫 sample.txt 0..1"#,
                r#"  a_only=true read=Some("1.0.1") 犬 sample.txt 0..1"#,
                r#"  a_only=true read=Some("2.0.1") 猫 sample.txt 0..1"#,
                r#"  a_only=true read=Some("2.2.3") 犬 sample.txt 2..3"#,
                r#"  a_only=false read=Some("0.0.2") 猫が sample.txt 0..2"#,
                r#"  a_only=false read=Some("1.0.2") 犬が sample.txt 0..2"#,
                r#"  a_only=false read=Some("2.0.2") 猫と sample.txt 0..2"#,
            ]
        );
    }

    #[test]
    fn a_diff_stream_at_another_level_or_without_complete_is_not_read() {
        assert!(comparison(DIFF.as_bytes(), &expected(Level::Roles)).is_none());
        let truncated = DIFF.lines().take(8).collect::<Vec<_>>().join("\n");
        assert!(comparison(truncated.as_bytes(), &expected(Level::Span)).is_none());
        let foreign = DIFF.replace("lingrep.diff/v1", "lingrep.diff/v2");
        assert!(comparison(foreign.as_bytes(), &expected(Level::Span)).is_none());
        let trailing = format!("{DIFF}{DIFF}");
        assert!(comparison(trailing.as_bytes(), &expected(Level::Span)).is_none());
        let mut changed = expected(Level::Span);
        changed.analysis = "another corpus".into();
        assert!(comparison(DIFF.as_bytes(), &changed).is_none());
        let mut changed = expected(Level::Span);
        changed.clause = Some("@document.year = 1940");
        assert!(comparison(DIFF.as_bytes(), &changed).is_none());
        let mut changed = expected(Level::Span);
        changed.b_fingerprint = "another catalog".into();
        assert!(comparison(DIFF.as_bytes(), &changed).is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn each_pattern_runs_with_its_limit_and_the_two_streams_are_diffed() {
        let directory = tempfile::tempdir().unwrap();
        let (program, log) = argv_recorder(directory.path());
        let corpus = directory.path().join("unit.lingcorpus");
        let bytes = run(
            &program,
            "a := [].",
            "b := [].",
            &corpus,
            Some("@document.year >= 1940"),
            Overlaps::Longest,
            Level::Roles,
            tokio::time::Instant::now() + Duration::from_secs(10),
        )
        .await
        .unwrap();
        assert!(bytes.is_empty());
        let corpus = corpus.to_str().unwrap();
        let matches = |name: &str| {
            json!([
                true,
                "--json",
                "matches",
                "--patterns",
                format!("{name}.lx"),
                "--limit",
                "20000",
                "--workers",
                "8",
                "--max-temp-bytes",
                "1073741824",
                "--corpus",
                corpus,
                "--where",
                "@document.year >= 1940",
                "--overlaps",
                "longest",
            ])
        };
        assert_eq!(
            recorded_argv(&log),
            [
                matches("a"),
                matches("b"),
                json!([
                    true,
                    "--json",
                    "diff",
                    "a.jsonl",
                    "b.jsonl",
                    "--level",
                    "roles",
                    "--examples",
                    "20",
                ]),
            ]
        );
    }
}
