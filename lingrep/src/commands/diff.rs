//! `diff`: the occurrences two `ling matches --json` runs share, and those
//! only one of them has.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

use serde_json::Value;

use crate::cli::{DiffArgs, DiffLevel};
use crate::error::CliError;
use crate::presentation::OutputMode;
use crate::protocol::diff::{
    Coverage, DefinitionDiff, DiffComplete, DiffEnvelope, DiffEvent, DiffRun, Level, Occurrence,
    RunSide, Side, Span, UnpairedDefinition,
};
use crate::protocol::query::{
    CompleteCorpus, DirectCompletion, GraphBinding, GraphNodeId, MatchData, QueryComplete,
    QueryEvent, QueryMode, QueryRun, SourceSpan,
};
use crate::protocol::{ProtocolError, write_jsonl};
use lingrep_cli_common::SafeText;
use lingrep_cli_common::protocol::{QueryStreamValidator, parse_query_record};

use super::CommandOutcome;

pub fn run(args: &DiffArgs, mode: OutputMode) -> Result<CommandOutcome, CliError> {
    if mode == OutputMode::Tsv {
        return Err(CliError::UnsupportedOutput {
            command: "diff",
            output: "tsv",
        });
    }
    let a = read_stream(&args.a, "A", args.level)?;
    let b = (args.b != args.a)
        .then(|| read_stream(&args.b, "B", args.level))
        .transpose()?;
    let comparison = compare(&a, b.as_ref().unwrap_or(&a), args).map_err(CliError::InvalidArgs)?;
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    if mode == OutputMode::Jsonl {
        for event in comparison.events() {
            write_jsonl(&mut writer, &DiffEnvelope::new(event))?;
        }
    } else {
        comparison
            .write_text(&mut writer)
            .map_err(CliError::stdout)?;
    }
    Ok(CommandOutcome::Success)
}

/// One match record, reduced to what a comparison reads.
#[derive(Debug)]
struct Record {
    pattern: String,
    source_name: String,
    document_ordinal: u64,
    document_sentence_ordinal: u64,
    corpus_sentence_ordinal: u64,
    span: Span,
    /// Each capture's and graph binding's position, by name.
    roles: BTreeMap<String, String>,
    /// The published record in a canonical text form.
    published: String,
    surface: String,
    sentence: Option<String>,
}

#[derive(Debug)]
struct Stream {
    run: Box<QueryRun>,
    complete: QueryComplete,
    patterns: Vec<String>,
    records: Vec<Record>,
}

fn read_stream(path: &Path, label: &str, level: DiffLevel) -> Result<Stream, CliError> {
    let read_error = |error| CliError::from(error).at_path(path);
    let invalid = |message: String| CliError::InvalidArgs(format!("{label}: {message}"));
    let mut reader = BufReader::new(std::fs::File::open(path).map_err(read_error)?);
    let mut validator = QueryStreamValidator::default();
    let mut run = None;
    let mut complete = None;
    let mut patterns = Vec::new();
    let mut names = BTreeSet::new();
    let mut records = Vec::new();
    let mut bytes = Vec::new();
    let mut line = 0;
    while reader.read_until(b'\n', &mut bytes).map_err(read_error)? != 0 {
        line += 1;
        // Accept a saved stream without a final LF.
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        let envelope =
            parse_query_record(&bytes, line).map_err(|error| invalid(error.to_string()))?;
        bytes.clear();
        let Some(envelope) = envelope else { continue };
        validator
            .push(&envelope)
            .map_err(|error| invalid(error.to_string()))?;
        match envelope.event {
            QueryEvent::Run(event) => {
                if event.mode != QueryMode::Matches {
                    return Err(invalid(
                        "the stream must begin with a `ling --json matches` run event".into(),
                    ));
                }
                run = Some(event);
            }
            QueryEvent::Definition(definition) => {
                // Records carry the published name, which several
                // definitions can share.
                let name = definition
                    .metadata
                    .get("output_name")
                    .and_then(Value::as_str)
                    .unwrap_or(&definition.name);
                if names.insert(name.to_owned()) {
                    patterns.push(name.to_owned());
                }
            }
            QueryEvent::Match(data) => {
                if !names.contains(&data.pattern) {
                    return Err(invalid(format!(
                        "the match names `{}`, which no definition event of the stream publishes",
                        data.pattern
                    )));
                }
                records.push(record(data, level).map_err(invalid)?);
            }
            QueryEvent::Complete(event) => complete = Some(event),
            other => {
                return Err(invalid(format!("unexpected `{}` event", other.type_name())));
            }
        }
    }
    validator.finish().map_err(|error| match error {
        ProtocolError::MissingComplete => {
            invalid("no complete event; the run failed or was interrupted".into())
        }
        error => invalid(error.to_string()),
    })?;
    Ok(Stream {
        run: run.ok_or_else(|| invalid("no run event".into()))?,
        complete: complete.ok_or_else(|| invalid("no complete event".into()))?,
        patterns,
        records,
    })
}

fn record(mut data: MatchData, level: DiffLevel) -> Result<Record, String> {
    if data.span.end.checked_sub(data.span.start) != Some(data.tokens.len() as u64) {
        return Err("the match span does not agree with its token count".into());
    }
    if let Some(capture) = data.captures.iter().find(|capture| {
        capture.span.start < data.span.start
            || capture.span.end < capture.span.start
            || capture.span.end > data.span.end
    }) {
        return Err(format!(
            "capture `{}` is outside the match span",
            capture.name
        ));
    }
    let mut record = Record {
        span: Span {
            start: data.span.start,
            end: data.span.end,
        },
        roles: BTreeMap::new(),
        published: String::new(),
        sentence: data.evidence.take().map(|evidence| evidence.sentence),
        pattern: std::mem::take(&mut data.pattern),
        source_name: std::mem::take(&mut data.source_name),
        document_ordinal: data.document_ordinal,
        document_sentence_ordinal: data.document_sentence_ordinal,
        corpus_sentence_ordinal: data.corpus_sentence_ordinal,
        surface: std::mem::take(&mut data.surface),
    };
    match level {
        DiffLevel::Span => {}
        DiffLevel::Roles => record.roles = role_positions(&data),
        DiffLevel::Record => {
            record.roles = role_positions(&data);
            data.sequence = 0;
            data.definition = None;
            data.char_span = None;
            data.tokens.clear();
            data.left_context = None;
            data.right_context = None;
            data.corpus_sentence_ordinal = 0;
            data.document_ordinal = 0;
            data.document_sentence_ordinal = 0;
            data.source_metadata = None;
            for capture in &mut data.captures {
                capture.char_span = None;
                if let Some((_, path)) = capture.hygienic_path.split_once('/') {
                    capture.hygienic_path = path.to_owned();
                }
            }
            let value = serde_json::to_value(data).map_err(|error| error.to_string())?;
            canonical(&value, &mut record.published);
        }
    }
    Ok(record)
}

fn role_positions(data: &MatchData) -> BTreeMap<String, String> {
    let positions = |span: &SourceSpan| {
        (span.start..span.end)
            .map(|index| (index + 1).to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    let captures = data
        .captures
        .iter()
        .map(|capture| (capture.name.clone(), positions(&capture.span)));
    let bindings = data
        .graph_bindings
        .iter()
        .filter_map(|binding| match binding {
            GraphBinding::Node { name, node: id, .. } => Some((name.clone(), node(id))),
            GraphBinding::Edge {
                name,
                head,
                dependent,
                ..
            } => Some((name.clone(), format!("{}>{}", node(head), node(dependent)))),
            GraphBinding::Document { name, value } => Some((name.clone(), value.to_string())),
            GraphBinding::Measure { .. } | GraphBinding::Count { .. } => None,
        });
    captures.chain(bindings).collect()
}

/// A word's number, or an empty node as `boundary.subindex`.
fn node(id: &GraphNodeId) -> String {
    match id {
        GraphNodeId::Word { token_index } => (u128::from(*token_index) + 1).to_string(),
        GraphNodeId::Empty { boundary, subindex } => format!("{boundary}.{subindex}"),
    }
}

/// JSON with object keys in bytewise order, so equal values have equal text.
fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(object) => {
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                canonical(&object[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// A complete event's corpus kind, source identity and analysis identity.
type CorpusIdentity<'a> = (&'static str, Option<&'a str>, &'a str);

/// The corpus identities a stream's complete event records, when it records
/// an analysis identity.
fn corpus_identity(corpus: &CompleteCorpus) -> Option<CorpusIdentity<'_>> {
    match corpus {
        CompleteCorpus::Prepared {
            source_identity,
            analysis_identity,
        } => Some(("prepared", Some(source_identity), analysis_identity)),
        CompleteCorpus::Direct {
            completion:
                DirectCompletion::Known {
                    source_identity,
                    analysis_identity,
                },
        } => Some(("direct", Some(source_identity), analysis_identity)),
        CompleteCorpus::Direct {
            completion: DirectCompletion::PrefixUnavailable,
        }
        | CompleteCorpus::Stdin { .. } => None,
    }
}

/// The corpus a stream ran over and the sentence bound its records are
/// complete below, or `None` for a run that read every admitted sentence.
fn comparable_extent<'a>(
    stream: &'a Stream,
    label: &str,
) -> Result<(CorpusIdentity<'a>, Option<u64>), String> {
    let complete = &stream.complete;
    if complete.retained_matches.is_some() {
        return Err(format!(
            "{label}: the run kept a --retain sample of its matches, which another run's matches cannot be compared with; rerun without --retain"
        ));
    }
    let identity = corpus_identity(&complete.corpus).ok_or_else(|| {
        format!(
            "{label}: the run records no corpus analysis identity, as with standard input or direct input stopped at --limit; run over files with --limit all, or over a prepared corpus (`ling corpus build`)"
        )
    })?;
    // A full run has no committed prefix and a prefix run has one, as
    // `validate_query_stream` checks. Records are published in corpus order,
    // so the sentence holding the last published record may be incomplete
    // and every earlier one is complete.
    let bound = complete
        .committed_prefix
        .as_ref()
        .map(|prefix| prefix.corpus_sentence_ordinal);
    Ok((identity, bound))
}

struct Pair {
    diff: DefinitionDiff,
    occurrences: Vec<Occurrence>,
}

struct Comparison {
    run: DiffRun,
    pairs: Vec<Pair>,
    complete: DiffComplete,
}

fn grouped_records(stream: &Stream, bound: Option<u64>) -> BTreeMap<&str, Vec<&Record>> {
    let mut groups: BTreeMap<&str, Vec<&Record>> = BTreeMap::new();
    for record in &stream.records {
        if bound.is_none_or(|bound| record.corpus_sentence_ordinal < bound) {
            groups.entry(&record.pattern).or_default().push(record);
        }
    }
    groups
}

fn compare(a: &Stream, b: &Stream, args: &DiffArgs) -> Result<Comparison, String> {
    let ((corpus, a_bound), (b_corpus, b_bound)) =
        (comparable_extent(a, "A")?, comparable_extent(b, "B")?);
    let bound = match (a_bound, b_bound) {
        (None, None) => None,
        (Some(bound), None) | (None, Some(bound)) => Some(bound),
        (Some(left), Some(right)) => Some(left.min(right)),
    };
    if (corpus, &a.complete.scope, &a.run.sample) != (b_corpus, &b.complete.scope, &b.run.sample) {
        return Err(
            "A and B differ in corpus, analysis, --where scope or --sample; compare runs over the same corpus and selection"
                .into(),
        );
    }
    if a.run.sentence_exclusions != b.run.sentence_exclusions {
        return Err(
            "A and B differ in --exclude-sentences; use the same exclusion file for both runs"
                .into(),
        );
    }
    let a_records = grouped_records(a, bound);
    let b_records = grouped_records(b, bound);
    let coverage = match bound {
        Some(before_corpus_sentence) => Coverage::Prefix {
            before_corpus_sentence,
        },
        None => Coverage::Full {
            sentences_scanned: a.complete.counters.sentences_admitted,
        },
    };

    let defined = |stream: &Stream, name: &str, label: &str| {
        if stream.patterns.iter().any(|pattern| pattern == name) {
            Ok(())
        } else {
            Err(format!("{label}: the run has no pattern `{name}`"))
        }
    };
    let mut unpaired = (Vec::new(), Vec::new());
    let names: Vec<(String, String)> = match (&args.a_pattern, &args.b_pattern) {
        (None, None) => {
            for name in &a.patterns {
                if !b.patterns.contains(name) {
                    unpaired.0.push(UnpairedDefinition {
                        name: name.clone(),
                        records: a_records
                            .get(name.as_str())
                            .map_or(0, |records| records.len() as u64),
                    });
                }
            }
            for name in &b.patterns {
                if !a.patterns.contains(name) {
                    unpaired.1.push(UnpairedDefinition {
                        name: name.clone(),
                        records: b_records
                            .get(name.as_str())
                            .map_or(0, |records| records.len() as u64),
                    });
                }
            }
            let mut shared = a
                .patterns
                .iter()
                .filter(|name| b.patterns.contains(name))
                .map(|name| (name.clone(), name.clone()))
                .collect::<Vec<_>>();
            shared.sort();
            shared
        }
        (left, right) => {
            let left = left.clone().or_else(|| right.clone()).unwrap_or_default();
            let right = right.clone().unwrap_or_else(|| left.clone());
            defined(a, &left, "A")?;
            defined(b, &right, "B")?;
            vec![(left, right)]
        }
    };

    let level = match args.level {
        DiffLevel::Span => Level::Span,
        DiffLevel::Roles => Level::Roles,
        DiffLevel::Record => Level::Record,
    };
    let mut pairs = Vec::new();
    for (left, right) in names {
        pairs.push(compare_pair(
            &left,
            &right,
            a_records.get(left.as_str()).map_or(&[], Vec::as_slice),
            b_records.get(right.as_str()).map_or(&[], Vec::as_slice),
            level,
            &args.roles,
            args.examples,
        )?);
    }

    let total =
        |field: fn(&DefinitionDiff) -> u64| pairs.iter().map(|pair| field(&pair.diff)).sum();
    let (shared, a_only, b_only): (u64, u64, u64) = (
        total(|diff| diff.shared),
        total(|diff| diff.a_only),
        total(|diff| diff.b_only),
    );
    let differences_found = a_only > 0
        || b_only > 0
        || unpaired
            .0
            .iter()
            .chain(&unpaired.1)
            .any(|definition| definition.records > 0);
    let side = |stream: &Stream| RunSide {
        run_id: stream.run.run_id.clone(),
        catalog_fingerprint: stream.run.catalog_fingerprint.clone(),
    };
    fn json<T: serde::Serialize>(value: Option<&T>) -> Result<Option<Value>, String> {
        value
            .map(serde_json::to_value)
            .transpose()
            .map_err(|error| error.to_string())
    }
    let (corpus_kind, source_identity, analysis_identity) = corpus;
    Ok(Comparison {
        run: DiffRun {
            level,
            a: side(a),
            b: side(b),
            corpus_kind: corpus_kind.to_owned(),
            source_identity: source_identity.map(str::to_owned),
            analysis_identity: analysis_identity.to_owned(),
            scope: json(a.complete.scope.as_ref())?,
            sample: json(a.run.sample.as_ref())?,
            coverage,
        },
        complete: DiffComplete {
            definitions_compared: pairs.len() as u64,
            definitions_differing: pairs
                .iter()
                .filter(|pair| pair.diff.a_only > 0 || pair.diff.b_only > 0)
                .count() as u64,
            shared,
            a_only,
            b_only,
            a_only_definitions: unpaired.0,
            b_only_definitions: unpaired.1,
            differences_found,
        },
        pairs,
    })
}

type Key = (u64, u64, String, String);

fn compare_pair(
    left: &str,
    right: &str,
    a: &[&Record],
    b: &[&Record],
    level: Level,
    requested: &[String],
    examples: usize,
) -> Result<Pair, String> {
    let roles: Vec<String> = if level != Level::Roles {
        Vec::new()
    } else if !requested.is_empty() {
        requested.to_vec()
    } else {
        let mut common: Option<BTreeSet<&String>> = None;
        for record in a.iter().chain(b) {
            let names = record.roles.keys().collect::<BTreeSet<_>>();
            common = Some(match common {
                Some(common) => common.intersection(&names).copied().collect(),
                None => names,
            });
        }
        let common = common.unwrap_or_default();
        if common.is_empty() && !(a.is_empty() && b.is_empty()) {
            return Err(format!(
                "`{left}` and `{right}` bind no role name in every record; name roles with --roles or compare at --level span"
            ));
        }
        common.into_iter().cloned().collect()
    };
    let unit = |record: &Record, label: &str| -> Result<String, String> {
        Ok(match level {
            Level::Span => format!("{}..{}", record.span.start, record.span.end),
            Level::Record => record.published.clone(),
            Level::Roles => roles
                .iter()
                .map(|role| {
                    record
                        .roles
                        .get(role)
                        .map(|position| format!("{role}={position}"))
                        .ok_or_else(|| {
                            format!(
                                "{label}: a record of `{}` has no role `{role}`; name roles every record binds with --roles",
                                record.pattern
                            )
                        })
                })
                .collect::<Result<Vec<_>, _>>()?
                .join(" "),
        })
    };
    // Keyed by sentence, then the unit.
    let mut counts: BTreeMap<Key, ([u64; 2], &Record)> = BTreeMap::new();
    for (side, records, label) in [(0, a, "A"), (1, b, "B")] {
        for &record in records {
            let key = (
                record.document_ordinal,
                record.document_sentence_ordinal,
                record.source_name.clone(),
                unit(record, label)?,
            );
            counts.entry(key).or_insert(([0, 0], record)).0[side] += 1;
        }
    }
    let mut diff = DefinitionDiff {
        a: left.to_owned(),
        b: right.to_owned(),
        roles,
        shared: 0,
        a_only: 0,
        b_only: 0,
    };
    let mut one_sided = (Vec::new(), Vec::new());
    for (key, (count, record)) in &counts {
        match count {
            [0, records] => one_sided.1.push((key, *records, *record)),
            [records, 0] => one_sided.0.push((key, *records, *record)),
            _ => diff.shared += 1,
        }
    }
    diff.a_only = one_sided.0.len() as u64;
    diff.b_only = one_sided.1.len() as u64;
    let mut shown = Vec::new();
    for (status, mut list) in [(Side::AOnly, one_sided.0), (Side::BOnly, one_sided.1)] {
        // Corpus order: within a sentence the token span, which the unit's
        // text does not order.
        list.sort_by_key(|(key, _, record)| {
            (key.0, key.1, &key.2, record.span.start, record.span.end)
        });
        for (key, records, record) in list.into_iter().take(examples) {
            shown.push(Occurrence {
                a: left.to_owned(),
                b: right.to_owned(),
                status,
                records,
                source_name: record.source_name.clone(),
                document_ordinal: record.document_ordinal,
                document_sentence_ordinal: record.document_sentence_ordinal,
                corpus_sentence_ordinal: Some(record.corpus_sentence_ordinal),
                span: record.span,
                unit: match level {
                    // The canonical record is long; its span and roles name it.
                    Level::Record => {
                        std::iter::once(format!("{}..{}", record.span.start, record.span.end))
                            .chain(
                                record
                                    .roles
                                    .iter()
                                    .map(|(role, position)| format!("{role}={position}")),
                            )
                            .collect::<Vec<_>>()
                            .join(" ")
                    }
                    Level::Span | Level::Roles => key.3.clone(),
                },
                surface: record.surface.clone(),
                sentence: record.sentence.clone(),
            });
        }
    }
    Ok(Pair {
        diff,
        occurrences: shown,
    })
}

impl Comparison {
    fn events(self) -> impl Iterator<Item = DiffEvent> {
        std::iter::once(DiffEvent::Run(self.run))
            .chain(self.pairs.into_iter().flat_map(|pair| {
                std::iter::once(DiffEvent::Definition(pair.diff))
                    .chain(pair.occurrences.into_iter().map(DiffEvent::Occurrence))
            }))
            .chain(std::iter::once(DiffEvent::Complete(self.complete)))
    }

    /// The sentences compared, as the closing line states them.
    fn scanned(&self) -> String {
        let sampled = if self.run.sample.is_some() {
            " of the --sample selection"
        } else {
            ""
        };
        let scoped = if self.run.scope.is_some() {
            " within the --where scope"
        } else {
            ""
        };
        match self.run.coverage {
            Coverage::Full { sentences_scanned } => {
                format!("{sentences_scanned} sentences scanned{sampled}{scoped}")
            }
            Coverage::Prefix {
                before_corpus_sentence,
            } => format!(
                "the sentences before corpus sentence {before_corpus_sentence}{sampled}{scoped}, where a run stopped at --limit"
            ),
        }
    }

    fn write_text<W: Write>(&self, writer: &mut W) -> io::Result<()> {
        let level = match self.run.level {
            Level::Span => "span (the match's token span)",
            Level::Roles => "roles (the tokens each compared role occupies)",
            Level::Record => "record (the published record)",
        };
        writeln!(writer, "level: {level}")?;
        writeln!(writer, "compared: {}", self.scanned())?;
        for pair in &self.pairs {
            let diff = &pair.diff;
            let safe = |text: &str| SafeText::from_untrusted(text).to_string();
            let names = if diff.a == diff.b {
                safe(&diff.a)
            } else {
                format!("{} (A) / {} (B)", safe(&diff.a), safe(&diff.b))
            };
            let roles = if diff.roles.is_empty() {
                String::new()
            } else {
                format!(" [roles {}]", safe(&diff.roles.join(",")))
            };
            writeln!(
                writer,
                "{names}{roles}: shared {}, a_only {}, b_only {}",
                diff.shared, diff.a_only, diff.b_only
            )?;
            for occurrence in &pair.occurrences {
                let status = match occurrence.status {
                    Side::AOnly => "a_only",
                    Side::BOnly => "b_only",
                };
                writeln!(
                    writer,
                    "  {status}\t{} {}:{}\t{}\t{}\t{}",
                    safe(&occurrence.source_name),
                    occurrence.document_ordinal,
                    occurrence.document_sentence_ordinal,
                    safe(&occurrence.unit),
                    safe(&occurrence.surface),
                    safe(occurrence.sentence.as_deref().unwrap_or_default()),
                )?;
            }
        }
        for (side, definitions) in [
            ("A", &self.complete.a_only_definitions),
            ("B", &self.complete.b_only_definitions),
        ] {
            for definition in definitions {
                writeln!(
                    writer,
                    "{} is defined only in {side}: {} record(s)",
                    SafeText::from_untrusted(&definition.name),
                    definition.records
                )?;
            }
        }
        if self.complete.differences_found {
            writeln!(
                writer,
                "{} occurrence(s) only in A and {} only in B, in {}",
                self.complete.a_only,
                self.complete.b_only,
                self.scanned()
            )
        } else {
            writeln!(writer, "no difference in {}", self.scanned())
        }
    }
}
