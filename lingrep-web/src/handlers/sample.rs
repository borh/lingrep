//! The standalone Sample debugger and the sample form shared with the Analysis
//! tools page.
//!
//! The page holds no workbench and does not re-post the corpus search's live
//! pattern. A hit's debug link names a workbench revision, which the page
//! reads once to seed the pattern. A sentence reference opens its stored tokens.
//! For edited or pasted text, Automatic selects the live analyzer by its
//! recorded semantic identity when the request names a corpus.
//!
//! Admission runs in strict order so the cheapest checks reject first: size
//! caps (413) need no dictionary or worker slot; the semaphore (429) needs no
//! dictionary. The blocking task retains the worker slot until analysis ends,
//! including after request cancellation. `store.context.plan()` is resolved
//! *inside* the blocking closure because its first-call dictionary load is
//! synchronous I/O that must not run on the async executor; a load failure
//! surfaces as 503.

use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;

use askama::Template;
use axum::{
    Form, Router,
    extract::State,
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use lingrep_core::execution::SentenceAdmission;
use serde::Deserialize;
use tokio::sync::Semaphore;

use crate::corpus_runtime::{CacheReadiness, CorpusRuntime, ReadyCorpus};
use crate::sample::analyze_sample_for;
use crate::state::{RequestStore, TokenizerUnavailable};
use crate::templates::{SampleResults, render_error};

// Matches `handlers::search::MAX_PATTERN_BYTES` and the compiler's 1 MiB
// source-byte ceiling, so a real grammar file can also be tested on sample text.
const MAX_PATTERN_BYTES: usize = 1 << 20;
const MAX_SAMPLE_BYTES: usize = 64 * 1024;
const MAX_SAMPLE_LINES: usize = 2000;

// Process-wide bound on concurrent sample analyses (each is a blocking job).
static SAMPLE_SLOTS: LazyLock<Semaphore> = LazyLock::new(|| {
    Semaphore::new(std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2)))
});

#[derive(Deserialize)]
pub struct SampleForm {
    pub pattern: String,
    pub sample: String,
    #[serde(default)]
    example_definition: Option<String>,
    /// Corpus key for comparing the corpus and sample token schemas.
    #[serde(default)]
    pub corpus: Option<String>,
    #[serde(default)]
    analyzer: SampleAnalyzerChoice,
    /// Corpus sentence ordinal whose stored analysis replaces tokenizing
    /// `sample`. The page stops sending it once the text is edited.
    #[serde(default)]
    pub corpus_sentence: Option<u64>,
    workbench: Option<String>,
    revision: Option<u64>,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(try_from = "String")]
enum SampleAnalyzerChoice {
    #[default]
    Auto,
    Vibrato,
    Configured(usize),
}

impl TryFrom<String> for SampleAnalyzerChoice {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "auto" => Ok(Self::Auto),
            "vibrato" => Ok(Self::Vibrato),
            "configured" => Ok(Self::Configured(0)),
            value => value
                .strip_prefix("configured:")
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| index.checked_sub(1))
                .map(Self::Configured)
                .ok_or("unknown sample analyzer"),
        }
    }
}

async fn ready_corpus(runtime: &CorpusRuntime) -> Option<ReadyCorpus> {
    runtime.start_or_observe().await;
    let mut readiness = runtime.readiness();
    tokio::time::timeout(
        Duration::from_secs(2),
        readiness.wait_for(|state| {
            matches!(
                state,
                CacheReadiness::Ready { .. } | CacheReadiness::Failed { .. }
            )
        }),
    )
    .await
    .ok()?
    .ok()?;
    runtime.ready().await
}

async fn stored_text(ready: &ReadyCorpus, ordinal: u64) -> Option<String> {
    let provenance = ready.provenance().await.ok()?;
    let analysis = provenance
        .sentence_analysis_bounded(lingrep_corpus::SentenceId::new(ordinal), MAX_SAMPLE_BYTES)
        .await
        .ok()??;
    if !analysis.text.is_empty() {
        return Some(analysis.text);
    }
    let reader = ready.reader().ok()?.bind(&ready.identity)?;
    let words = tokio::task::spawn_blocking(move || {
        reader.sentence_attributes_bounded(ordinal, MAX_SAMPLE_BYTES)
    })
    .await
    .ok()?
    .ok()??;
    Some(lingrep_core::token_match::display_text(
        &words,
        0..words.len(),
    ))
}

pub(crate) fn debug_href(
    corpus: Option<&str>,
    search: Option<(&str, u64)>,
    sentence: u64,
) -> String {
    let sentence = sentence.to_string();
    let mut query = vec![("sentence", sentence.as_str())];
    query.extend(corpus.map(|corpus| ("corpus", corpus)));
    let revision;
    if let Some((workbench, id)) = search {
        revision = id.to_string();
        query.extend([("workbench", workbench), ("revision", &revision)]);
    }
    format!(
        "sample?{}",
        serde_urlencoded::to_string(query).unwrap_or_default()
    )
}

pub fn routes() -> Router<RequestStore> {
    Router::new().route("/sample", post(run_sample))
}

/// The `/sample` page, mounted outside `/api` beside the other pages.
pub fn page_routes() -> Router<RequestStore> {
    Router::new().route("/sample", get(sample_page))
}

#[derive(Deserialize)]
struct SampleQuery {
    corpus: Option<String>,
    sentence: Option<u64>,
    /// With `revision`, the Analysis tools run whose pattern seeds the page.
    workbench: Option<String>,
    revision: Option<u64>,
}

/// The corpus sentence the page opens with.
struct OpenedSentence {
    corpus: String,
    ordinal: u64,
    text: String,
    /// The language tag of the corpus the sentence is from.
    lang: String,
}

#[derive(Template)]
#[template(path = "sample.html")]
struct SamplePage {
    opened: Option<OpenedSentence>,
    opened_unavailable: bool,
    seed_pattern: String,
    current_page: &'static str,
    frequency_view: bool,
    catalog_keys: Vec<String>,
    corpus: Option<String>,
    analyzer_choice: bool,
    configured_analyzers: Vec<(String, String)>,
    scoped_revision: Option<(String, u64)>,
    vibrato_available: bool,
}

/// What the page opens with when nothing else seeds it: one definition with
/// one capture that matches two of the three default sample sentences, so the
/// first view shows a match, a capture and an unmatched sentence.
const STARTER_PATTERN: &str = "\
# A verb of thinking followed by a passive auxiliary: 考えられる, 思われる.
pattern thought := (?<verb> [lemma in {考える, 思う}]) [lemma in {られる, れる}].
";

/// Seeded from the pattern of the Analysis tools run that a match's debug link
/// names while that run is displayed, otherwise from the `--patterns` file when the
/// operator named one, and otherwise from [`STARTER_PATTERN`]. Each page's
/// pattern box then persists its own draft under its own id.
async fn sample_page(
    State(store): State<RequestStore>,
    axum::extract::Query(query): axum::extract::Query<SampleQuery>,
) -> Html<String> {
    let mut opened = None;
    let mut identity = None;
    if let Some(ordinal) = query.sentence
        && let Some(slot) = store.corpora.resolve(query.corpus.as_deref())
        && let Some(ready) = ready_corpus(&slot.runtime).await
        && let Some(text) = stored_text(&ready, ordinal).await
    {
        opened = Some(OpenedSentence {
            corpus: slot.name.as_str().to_owned(),
            ordinal,
            text,
            lang: ready.language().to_owned(),
        });
        identity = Some(ready.identity);
    }
    let mut seed_pattern = None;
    let mut scoped_revision = None;
    if let (Some(workbench), Some(revision)) = (query.workbench.as_deref(), query.revision)
        && let Ok(snapshot) = store
            .coordinators
            .displayed_snapshot(
                &crate::revision::WorkbenchId::new(workbench),
                crate::revision::RevisionId(revision),
            )
            .await
    {
        seed_pattern = Some(snapshot.source.to_string());
        if identity.as_ref() == Some(&snapshot.corpus_identity) {
            scoped_revision = Some((workbench.to_owned(), revision));
        }
    }
    let corpus = opened
        .as_ref()
        .map(|sentence| sentence.corpus.clone())
        .or(query.corpus);
    let configured_analyzers = store.sample_analyzers.choices();
    let analyzer_choice = !configured_analyzers.is_empty() || corpus.is_some();
    SamplePage {
        configured_analyzers,
        scoped_revision,
        vibrato_available: store.context.dict_path().is_some(),
        opened_unavailable: query.sentence.is_some() && opened.is_none(),
        opened,
        corpus,
        analyzer_choice,
        seed_pattern: seed_pattern.unwrap_or_else(|| {
            store
                .sample_seed
                .as_deref()
                .unwrap_or(STARTER_PATTERN)
                .to_owned()
        }),
        current_page: "sample",
        frequency_view: !store.frequency.is_empty(),
        catalog_keys: store.catalogs.keys().map(str::to_owned).collect(),
    }
    .render().map_or_else(|_| {
        Html(
            "<div class=\"alert alert-error\" role=\"status\">Unable to render page. Please retry.</div>"
                .to_string(),
        )
    }, Html)
}

fn fragment(status: StatusCode, key: &str, message: &str) -> Response {
    // Shared `ErrorFragment` markup with Askama escaping; the plain-text
    // fallback is unreachable for this static template but keeps the handler
    // panic-free. Messages are fixed literals — never interpolate user input.
    let html = render_error(key, message).unwrap_or_else(|_| message.to_owned());
    (status, Html(html)).into_response()
}

fn stored_unavailable() -> Response {
    fragment(
        StatusCode::NOT_FOUND,
        "sample.stored_unavailable",
        "This corpus sentence could not be read. Refresh the page or choose a live analyzer.",
    )
}

pub async fn run_sample(
    State(store): State<RequestStore>,
    Form(form): Form<SampleForm>,
) -> Response {
    if form.pattern.len() > MAX_PATTERN_BYTES
        || form.sample.len() > MAX_SAMPLE_BYTES
        || form.sample.lines().count() > MAX_SAMPLE_LINES
    {
        return fragment(
            StatusCode::PAYLOAD_TOO_LARGE,
            "sample.too_large",
            "The sample exceeds the test limits. Shorten it or search a corpus with this pattern.",
        );
    }
    let Ok(permit) = SAMPLE_SLOTS.try_acquire() else {
        return fragment(
            StatusCode::TOO_MANY_REQUESTS,
            "sample.busy",
            "Server busy analyzing samples. Try again in a moment.",
        );
    };
    let pattern = form.pattern;
    let definition = form.example_definition;
    let sample = if definition.is_some() {
        String::new()
    } else {
        form.sample
    };
    if let Some(sentence) = form
        .corpus_sentence
        .filter(|_| form.analyzer == SampleAnalyzerChoice::Auto && definition.is_none())
    {
        let Some(slot) = store.corpora.resolve(form.corpus.as_deref()) else {
            return stored_unavailable();
        };
        let Some(ready) = ready_corpus(&slot.runtime).await else {
            return stored_unavailable();
        };
        let mut admission = SentenceAdmission::All;
        let mut overlaps = None;
        if let (Some(workbench), Some(revision)) = (form.workbench, form.revision) {
            let snapshot = store
                .coordinators
                .displayed_snapshot(
                    &crate::revision::WorkbenchId::new(&workbench),
                    crate::revision::RevisionId(revision),
                )
                .await;
            let Some(snapshot) = snapshot
                .ok()
                .filter(|snapshot| snapshot.corpus_identity == ready.identity)
            else {
                return fragment(
                    StatusCode::CONFLICT,
                    "sample.scope_unavailable",
                    "This run is no longer available. Open a result from the current run.",
                );
            };
            admission = snapshot.admission.clone();
            overlaps = Some(snapshot.run_options.overlaps);
        }
        let lang = ready.language().to_owned();
        let report = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let schema = ready.artifact.token_schema().ok()?;
            let reader = ready.reader().ok()?.bind(&ready.identity)?;
            let words = reader
                .sentence_attributes_bounded(sentence, MAX_SAMPLE_BYTES)
                .ok()??;
            let analyzer = ready.artifact.analyzer();
            let name = format!("{} {}", analyzer.family, analyzer.profile);
            Some(crate::sample::analyze_stored_with(
                &pattern,
                &schema,
                &words,
                name,
                overlaps,
                |catalog, _| {
                    super::overlaps::explain_sample(catalog, &ready, &admission, sentence)
                        .map_err(str::to_owned)
                },
            ))
        })
        .await;
        return match report {
            Ok(Some(report)) => render_report(report, None, lang),
            Ok(None) => stored_unavailable(),
            Err(_) => fragment(
                StatusCode::INTERNAL_SERVER_ERROR,
                "sample.render_failed",
                "Could not render sample results.",
            ),
        };
    }
    let mut corpus_record = None;
    if let Some(name) = form.corpus.as_deref().filter(|name| !name.is_empty()) {
        if let Some(slot) = store.corpora.resolve(Some(name)) {
            corpus_record = ready_corpus(&slot.runtime)
                .await
                .map(|ready| ready.artifact.analyzer().clone());
        } else if form.analyzer == SampleAnalyzerChoice::Auto {
            return fragment(
                StatusCode::NOT_FOUND,
                "sample.corpus_unavailable",
                "This corpus is unavailable.",
            );
        }
    }
    let (permit, live) = match (form.analyzer, corpus_record.as_ref()) {
        (SampleAnalyzerChoice::Auto, Some(record)) => {
            let analyzers = Arc::clone(&store.sample_analyzers);
            let record = record.clone();
            let context = Arc::clone(&store.context);
            let claims_only = definition.is_some();
            match tokio::task::spawn_blocking(move || {
                let live = if record.family == "vibrato" {
                    (|| {
                        analyzers.matching_vibrato(
                            context.plan().ok()?.as_ref(),
                            context.dictionary_fingerprint().ok()?,
                            context.dict_path()?,
                            &record,
                            claims_only,
                        )
                    })()
                } else {
                    analyzers.matching(&record, claims_only)
                };
                (permit, live)
            })
            .await
            {
                Ok(selection) => selection,
                Err(_) => {
                    return fragment(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "sample.analysis_failed",
                        "The configured analyzer could not analyze this sample. Try again or choose another analyzer.",
                    );
                }
            }
        }
        (SampleAnalyzerChoice::Auto, None) if form.corpus.as_deref().is_none_or(str::is_empty) => {
            (permit, store.sample_analyzers.default_at(0))
        }
        (SampleAnalyzerChoice::Configured(index), _) => {
            (permit, store.sample_analyzers.default_at(index))
        }
        _ => (permit, None),
    };
    if let Some(analyzer) = live {
        let semantic_identity = analyzer.record.semantic_identity.clone();
        let lang = analyzer.record.language_policy.clone();
        let result = analyzer
            .analyze(pattern, sample, definition.clone(), permit)
            .await;
        return match result {
            Ok(mut report) => {
                if let Some(run) = &mut report.run {
                    run.compare_with_corpus(&semantic_identity, corpus_record.as_ref());
                }
                render_report(report, definition.as_deref(), lang)
            }
            Err(crate::sample_analyzer::LiveSampleError::TimedOut) => fragment(
                StatusCode::GATEWAY_TIMEOUT,
                "sample.analysis_timeout",
                "The analyzer took too long. Try a shorter sample.",
            ),
            Err(crate::sample_analyzer::LiveSampleError::Failed) => fragment(
                StatusCode::SERVICE_UNAVAILABLE,
                "sample.analysis_failed",
                "The configured analyzer could not analyze this sample. Try again or choose another analyzer.",
            ),
        };
    }
    if matches!(form.analyzer, SampleAnalyzerChoice::Configured(_)) {
        return fragment(
            StatusCode::SERVICE_UNAVAILABLE,
            "sample.analysis_unconfigured",
            "No live sample analyzer is configured.",
        );
    }
    if form.analyzer == SampleAnalyzerChoice::Auto
        && corpus_record
            .as_ref()
            .is_some_and(|corpus| corpus.family != "vibrato" || store.context.dict_path().is_none())
    {
        let differences = corpus_record
            .as_ref()
            .and_then(|corpus| store.sample_analyzers.diagnostic(corpus));
        return missing_corpus_analyzer(differences.as_deref());
    }
    if form.analyzer == SampleAnalyzerChoice::Auto
        && form.corpus.as_deref().is_some_and(|name| !name.is_empty())
        && corpus_record.is_none()
    {
        return fragment(
            StatusCode::SERVICE_UNAVAILABLE,
            "sample.corpus_unavailable",
            "This corpus is unavailable.",
        );
    }
    // The tokenizer's first-call dictionary load is synchronous I/O; resolve it
    // inside the blocking pool so the async executor never blocks. A load
    // failure returns `Err(TokenizerUnavailable)` (503); a genuine join failure
    // is the outer `Err` (500).
    let selected = definition.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let plan = store.context.plan()?;
        let analyzer = lingrep_corpus::AnalyzerRecord::from_descriptor(plan.descriptor());
        if form.analyzer == SampleAnalyzerChoice::Auto
            && let Some(corpus) = &corpus_record
            && corpus.semantic_identity != analyzer.semantic_identity
        {
            return Ok(Err(corpus.differing_settings(&analyzer)));
        }
        let dictionary = store
            .context
            .dict_path()
            .and_then(|path| path.file_name())
            .map_or_default(|name| format!(" · {}", name.to_string_lossy()));
        let mut report = analyze_sample_for(
            &pattern,
            &sample,
            &plan,
            format!("{} {}{dictionary}", analyzer.family, analyzer.profile),
            selected.as_deref(),
        );
        if let Some(run) = &mut report.run {
            run.compare_with_corpus(&analyzer.semantic_identity, corpus_record.as_ref());
        }
        Ok::<_, TokenizerUnavailable>(Ok((report, analyzer.language_policy)))
    })
    .await;
    match outcome {
        Ok(Ok(Ok((report, lang)))) => render_report(report, definition.as_deref(), lang),
        Ok(Ok(Err(settings))) => missing_corpus_analyzer(Some(&settings)),
        Ok(Err(TokenizerUnavailable::NoDictionary)) => fragment(
            StatusCode::SERVICE_UNAVAILABLE,
            "sample.unavailable",
            "Sample analysis requires a dictionary. Run `ling dictionary install` or pass \
             --dict-path, then restart the server.",
        ),
        Ok(Err(TokenizerUnavailable::LoadFailed)) => fragment(
            StatusCode::SERVICE_UNAVAILABLE,
            "sample.unavailable",
            "Sample analysis is unavailable because the tokenizer dictionary could not be loaded.",
        ),
        Err(_) => fragment(
            StatusCode::INTERNAL_SERVER_ERROR,
            "sample.failed",
            "Sample analysis failed.",
        ),
    }
}

#[derive(Template)]
#[template(path = "fragments/sample_analyzer_mismatch.html")]
struct AnalyzerMismatch {
    settings: String,
}

fn missing_corpus_analyzer(settings: Option<&[&str]>) -> Response {
    let Some(settings) = settings else {
        return fragment(
            StatusCode::CONFLICT,
            "sample.analyzer_unconfigured_for_corpus",
            "No live analyzer is configured for this corpus. Choose an analyzer or restore the original sentence.",
        );
    };
    AnalyzerMismatch {
        settings: settings.join(", "),
    }
    .render()
    .map_or_else(
        |_| {
            fragment(
                StatusCode::CONFLICT,
                "sample.analyzer_mismatch",
                "Analyzer settings differ from the corpus settings.",
            )
        },
        |html| (StatusCode::CONFLICT, Html(html)).into_response(),
    )
}

/// Renders `report`, marking the sample's text as `lang`, the language its analyzer records.
fn render_report(
    report: crate::sample::SampleReport,
    definition: Option<&str>,
    lang: String,
) -> Response {
    SampleResults {
        analysis: report.analysis,
        run: report.run,
        lang,
    }
    .render_for(definition)
    .map(Html)
    .map_or_else(
        |_| {
            fragment(
                StatusCode::INTERNAL_SERVER_ERROR,
                "sample.render_failed",
                "Could not render sample results.",
            )
        },
        IntoResponse::into_response,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_a_queued_sample_retains_its_worker_slot() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let (started, start) = std::sync::mpsc::channel();
        let blocker = runtime.spawn_blocking(move || {
            started.send(()).unwrap();
            wait.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        });
        start
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let before = SAMPLE_SLOTS.available_permits();
        let during = runtime.block_on(async {
            {
                let pending = run_sample(
                    State(RequestStore::default()),
                    Form(SampleForm {
                        pattern: "p := [].".into(),
                        sample: "猫".into(),
                        example_definition: None,
                        corpus: None,
                        corpus_sentence: None,
                        workbench: None,
                        revision: None,
                        analyzer: SampleAnalyzerChoice::Auto,
                    }),
                );
                tokio::pin!(pending);
                assert!(futures::poll!(&mut pending).is_pending());
            }
            SAMPLE_SLOTS.available_permits()
        });
        release.send(()).unwrap();
        runtime.block_on(blocker).unwrap();
        drop(runtime);
        assert_eq!(during, before - 1);
        assert_eq!(SAMPLE_SLOTS.available_permits(), before);
    }
}
