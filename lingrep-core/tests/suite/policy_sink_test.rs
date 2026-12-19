use std::sync::{Arc, OnceLock};

use crate::policy_helpers::record;
use compact_str::CompactString;
use lingrep_core::corpus::DocumentId;
use lingrep_core::execution::{
    CancellationFlag, ExecutionError, MatchSink, PolicySink, SentenceLocation, SinkControl,
};
use lingrep_core::fsm::{
    AnchorEvaluator, CatalogPolicy, CompileLimits, CompiledCatalog, Match, PatternSource,
    ProjectedKeyField, PublishedRecord, compile_catalog,
};
use lingrep_core::testing::token;
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo, TokenSequence};

fn location() -> SentenceLocation {
    SentenceLocation {
        lookaround_divisions: None,
        source_metadata: None,
        corpus_sentence_ordinal: 0,
        document_id: DocumentId::new(0),
        document_ordinal: 0,
        document_sentence_ordinal: 0,
        source_name: Arc::from("policy-sink-test"),
    }
}

#[derive(Default)]
struct Recording {
    pushed: Vec<Vec<Match>>,
    batches_finished: usize,
}

impl MatchSink for Recording {
    type Error = ExecutionError;

    fn push(
        &mut self,
        _location: &SentenceLocation,
        _sentence: &dyn TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        self.pushed.push(matches.to_vec());
        Ok(SinkControl::Continue {
            records_emitted: matches.len(),
        })
    }

    fn finish_batch(&mut self) -> Result<(), ExecutionError> {
        self.batches_finished += 1;
        Ok(())
    }
}

fn anchor_free() -> AnchorEvaluator<'static> {
    static MATCHER: OnceLock<CompiledCatalog> = OnceLock::new();
    MATCHER
        .get_or_init(|| {
            compile_catalog(
                PatternSource::named("<anchor-free>", "pattern plain := [text=x].\n"),
                CompileLimits::default(),
            )
            .expect("the anchor-free catalog compiles")
            .matcher
        })
        .anchor_evaluator()
}

const DECORATED: &str = r#"
fragment copula := [text=zzz].

output_name: "published"
pattern renamed := [text=a].
pattern other := [text=b].
pattern carrier := [text=c].

policy
  admit @renamed terminal: {exact: true, anchor: sentence_end}.
  detach @carrier with: @copula, relation: at_end, evidence: raw.
end
"#;

fn catalog() -> CatalogPolicy {
    compile_catalog(
        PatternSource::named("<decorated>", DECORATED),
        CompileLimits::default(),
    )
    .expect("the decorated catalog compiles")
    .matcher
    .catalog_policy()
    .clone()
}

fn dropped_by_admit<S: MatchSink>(sink: &PolicySink<'_, S>) -> u64 {
    sink.program_stats()
        .per_operation()
        .first()
        .expect("the decorated catalog declares two statements")
        .dropped
}

#[test]
fn the_inner_sink_sees_published_records_only() {
    let mut sink = PolicySink::new(Recording::default(), catalog(), anchor_free());
    let sentence = [token("a"), token("b"), token("c")];
    let matches = [
        record("renamed", 0, 3),
        record("renamed", 0, 2),
        record("__policy__copula", 2, 3),
        record("other", 1, 2),
    ];

    sink.push(&location(), &sentence, &matches)
        .expect("push succeeds");

    assert_eq!(
        dropped_by_admit(&sink),
        1,
        "the record ending one token short must be rejected by `admit`"
    );

    let sink = sink.into_inner();
    assert_eq!(
        sink.pushed,
        vec![vec![record("published", 0, 3), record("other", 1, 2)]],
        "relabeled, terminal-filtered, synthetics stripped, raw order kept"
    );
}

#[test]
fn raw_mode_strips_synthetics_and_applies_nothing_else() {
    let mut sink = PolicySink::raw(Recording::default(), catalog(), anchor_free());
    let sentence = [token("a"), token("b"), token("c")];
    let matches = [record("renamed", 0, 2), record("__policy__copula", 2, 3)];

    sink.push(&location(), &sentence, &matches)
        .expect("push succeeds");
    assert!(sink.is_raw());
    assert_eq!(sink.stats(), Default::default());

    let sink = sink.into_inner();
    assert_eq!(
        sink.pushed,
        vec![vec![record("renamed", 0, 2)]],
        "raw output is the catalog's own canonical matches, unrenamed"
    );
}

#[test]
fn finish_batch_reaches_the_inner_sink() {
    let mut sink = PolicySink::new(Recording::default(), catalog(), anchor_free());
    sink.finish_batch().expect("batch finishes");
    assert_eq!(sink.into_inner().batches_finished, 1);
}

#[test]
fn a_policy_free_catalog_publishes_the_canonical_stream_unchanged() {
    let mut sink = PolicySink::new(
        Recording::default(),
        CatalogPolicy::default(),
        anchor_free(),
    );
    let sentence = [token("a"), token("b")];
    let matches = [record("a", 0, 1), record("b", 1, 2)];

    sink.push(&location(), &sentence, &matches)
        .expect("push succeeds");
    assert_eq!(sink.stats(), Default::default());
    assert_eq!(sink.into_inner().pushed, vec![matches.to_vec()]);
}

#[derive(Default)]
struct PartitionRecording {
    partitions: Vec<Vec<Vec<Match>>>,
}

impl MatchSink for PartitionRecording {
    type Error = ExecutionError;

    fn push(
        &mut self,
        _location: &SentenceLocation,
        _sentence: &dyn TokenSequence,
        _matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        Err(ExecutionError::Sink(
            "the partition must arrive whole".into(),
        ))
    }

    fn push_partition<V: TokenSequence + Sync>(
        &mut self,
        _pool: &rayon::ThreadPool,
        _locations: &[SentenceLocation],
        _sentences: &[V],
        found: &[Vec<Match>],
        _cancel: &CancellationFlag,
    ) -> Result<(Vec<SinkControl>, bool), ExecutionError> {
        self.partitions.push(found.to_vec());
        let controls = found
            .iter()
            .map(|matches| SinkControl::Continue {
                records_emitted: matches.len(),
            })
            .collect();
        Ok((controls, false))
    }
}

#[test]
fn a_policy_free_catalog_hands_its_partition_to_the_inner_sink() {
    let mut sink = PolicySink::new(
        PartitionRecording::default(),
        CatalogPolicy::default(),
        anchor_free(),
    );
    let sentences = vec![vec![token("a"), token("b")]; 2];
    let found = vec![vec![record("a", 0, 1), record("b", 1, 2)], Vec::new()];
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();

    let (controls, cancelled) = sink
        .push_partition(
            &pool,
            &[location(), location()],
            &sentences,
            &found,
            &CancellationFlag::new(),
        )
        .expect("the partition publishes");

    assert!(!cancelled);
    assert_eq!(
        controls,
        [
            SinkControl::Continue { records_emitted: 2 },
            SinkControl::Continue { records_emitted: 0 },
        ]
    );
    assert_eq!(sink.stats(), Default::default());
    assert_eq!(sink.into_inner().partitions, vec![found]);
}

#[derive(Default, Debug, PartialEq, Eq)]
struct ReadingRecords {
    pushed: Vec<PublishedRecord>,
    projected: Vec<Vec<Match>>,
}

#[derive(Default)]
struct PartitionReadingRecords {
    pushed: Vec<Vec<PublishedRecord>>,
    partition_calls: usize,
    serial_record_calls: usize,
}

impl MatchSink for PartitionReadingRecords {
    type Error = ExecutionError;

    fn wants_parallel_records_partition(&self) -> bool {
        true
    }

    fn push(
        &mut self,
        _location: &SentenceLocation,
        _sentence: &dyn TokenSequence,
        _matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        Err(ExecutionError::Sink(
            "the applying path must retain derived records".into(),
        ))
    }

    fn push_records(
        &mut self,
        _location: &SentenceLocation,
        _sentence: &dyn TokenSequence,
        records: Vec<PublishedRecord>,
    ) -> Result<SinkControl, ExecutionError> {
        self.serial_record_calls += 1;
        let records_emitted = records.len();
        self.pushed.push(records);
        Ok(SinkControl::Continue { records_emitted })
    }

    fn push_records_partition<V: TokenSequence + Sync>(
        &mut self,
        _pool: &rayon::ThreadPool,
        _locations: &[SentenceLocation],
        _sentences: &[V],
        records: Vec<Vec<PublishedRecord>>,
        _cancel: &CancellationFlag,
    ) -> Result<(Vec<SinkControl>, bool), ExecutionError> {
        self.partition_calls += 1;
        let controls = records
            .iter()
            .map(|records| SinkControl::Continue {
                records_emitted: records.len(),
            })
            .collect();
        self.pushed.extend(records);
        Ok((controls, false))
    }
}

impl MatchSink for ReadingRecords {
    type Error = ExecutionError;

    fn wants_parallel_records_partition(&self) -> bool {
        true
    }

    fn push(
        &mut self,
        _location: &SentenceLocation,
        _sentence: &dyn TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        self.projected.push(matches.to_vec());
        Ok(SinkControl::Continue {
            records_emitted: matches.len(),
        })
    }

    fn push_records(
        &mut self,
        _location: &SentenceLocation,
        _sentence: &dyn TokenSequence,
        records: Vec<PublishedRecord>,
    ) -> Result<SinkControl, ExecutionError> {
        let records_emitted = records.len();
        self.pushed.extend(records);
        Ok(SinkControl::Continue { records_emitted })
    }
}

fn deriving() -> (CatalogPolicy, Vec<TokenInfo>, Vec<Match>) {
    let source = r#"
key: [$noun.lemma]
transform: [{op: "drop_edge", edge: "trailing", drop: "[upos=AUX]"}, {op: "join"}]
tags: {origin: "fixture"}
derived := (?<noun> [upos=NOUN]) [upos=AUX]*.
"#;
    let matcher = compile_catalog(
        PatternSource::named("<test>", source),
        CompileLimits::default(),
    )
    .expect("the catalog compiles")
    .matcher;
    let sentence = vec![
        attributed("研究", "研究", "NOUN"),
        attributed("です", "です", "AUX"),
    ];
    let matches = matcher.find_matches(&sentence);
    (matcher.catalog_policy().clone(), sentence, matches)
}

fn attributed(orth: &str, lemma: &str, pos: &str) -> TokenInfo {
    let mut token = TokenInfo::default();
    token.set(TokenAttributeIndex::Orth, orth.into());
    token.set(TokenAttributeIndex::Surface, orth.into());
    token.set(TokenAttributeIndex::Lemma, lemma.into());
    token.set(TokenAttributeIndex::Pos, pos.into());
    token
}

#[test]
fn a_sink_that_reads_records_receives_what_policy_derived() {
    let (policy, sentence, matches) = deriving();
    let mut sink = PolicySink::new(ReadingRecords::default(), policy, anchor_free());

    sink.push(&location(), &sentence, &matches)
        .expect("push succeeds");

    let inner = sink.into_inner();
    assert!(
        inner.projected.is_empty(),
        "the applying mode must not fall back to the projecting default"
    );
    let [published] = inner.pushed.as_slice() else {
        panic!("exactly one published record: {:?}", inner.pushed);
    };
    assert_eq!(published.name, "derived");
    assert_eq!((published.start, published.end), (0, 1));
    assert_eq!(published.unit.as_deref(), Some("研究"));
    assert_eq!(
        published.key.as_deref(),
        Some(
            [ProjectedKeyField {
                name: "$noun.lemma".into(),
                value: "研究".to_owned(),
            }]
            .as_slice()
        )
    );
    assert_eq!(
        published.tags,
        vec![(CompactString::new("origin"), "fixture".to_owned())]
    );
    assert_eq!(
        (
            published.raw.pattern.as_str(),
            published.raw.start,
            published.raw.end
        ),
        ("derived", 0, 2),
        "raw identity survives the transform that shortened the published span"
    );
}

#[test]
fn a_sink_that_reads_only_matches_sees_the_published_projection() {
    let (policy, sentence, matches) = deriving();
    let mut sink = PolicySink::new(Recording::default(), policy, anchor_free());

    sink.push(&location(), &sentence, &matches)
        .expect("push succeeds");

    let pushed = sink.into_inner().pushed;
    let [sentence_records] = pushed.as_slice() else {
        panic!("exactly one pushed sentence");
    };
    let [published] = sentence_records.as_slice() else {
        panic!("exactly one published match");
    };
    assert_eq!(
        (published.pattern.as_str(), published.start, published.end),
        ("derived", 0, 1),
        "the derived fields are dropped, the published span and name are not"
    );
}

#[test]
fn applied_partition_matches_serial_records_and_statistics() {
    let sentence = vec![token("a"), token("b"), token("c")];
    let sentences = vec![sentence.clone(), sentence.clone(), sentence.clone()];
    let locations = vec![located(3), located(4), located(5)];
    let found = vec![
        vec![record("renamed", 0, 3), record("renamed", 0, 2)],
        vec![record("other", 1, 2)],
        vec![record("renamed", 0, 2)],
    ];

    let mut serial = PolicySink::new(ReadingRecords::default(), catalog(), anchor_free());
    for ((location, sentence), matches) in locations.iter().zip(&sentences).zip(&found) {
        serial.push(location, sentence, matches).unwrap();
    }

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(3)
        .build()
        .unwrap();
    let mut parallel =
        PolicySink::new(PartitionReadingRecords::default(), catalog(), anchor_free());
    let (controls, cancelled) = parallel
        .push_partition(
            &pool,
            &locations,
            &sentences,
            &found,
            &CancellationFlag::new(),
        )
        .unwrap();

    assert!(!cancelled);
    assert_eq!(controls.len(), sentences.len());
    assert_eq!(parallel.stats(), serial.stats());
    assert_eq!(parallel.program_stats(), serial.program_stats());

    let serial_records = serial.into_inner().pushed;
    let parallel = parallel.into_inner();
    assert_eq!(parallel.partition_calls, 1);
    assert_eq!(parallel.serial_record_calls, 0);
    assert_eq!(
        parallel.pushed.into_iter().flatten().collect::<Vec<_>>(),
        serial_records
    );
}

#[test]
fn trace_keeps_an_opted_in_sink_on_the_serial_partition_path() {
    let sentence = vec![token("a"), token("b"), token("c")];
    let sentences = vec![sentence.clone(), sentence];
    let locations = vec![located(7), located(8)];
    let found = vec![vec![record("other", 1, 2)], vec![record("other", 0, 1)]];
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    let mut sink = PolicySink::new(PartitionReadingRecords::default(), catalog(), anchor_free())
        .with_trace(64);

    let (controls, cancelled) = sink
        .push_partition(
            &pool,
            &locations,
            &sentences,
            &found,
            &CancellationFlag::new(),
        )
        .unwrap();

    assert!(!cancelled);
    assert_eq!(controls.len(), 2);
    assert_eq!(
        sink.trace()
            .unwrap()
            .records()
            .iter()
            .map(|record| record.sentence.as_str())
            .collect::<Vec<_>>(),
        vec!["policy-sink-test:7", "policy-sink-test:8"]
    );
    let inner = sink.into_inner();
    assert_eq!(inner.partition_calls, 0);
    assert_eq!(inner.serial_record_calls, 2);
}

#[test]
fn raw_mode_never_offers_records_because_it_derived_none() {
    let mut sink = PolicySink::raw(ReadingRecords::default(), catalog(), anchor_free());
    let sentence = [token("a"), token("b"), token("c")];

    sink.push(
        &location(),
        &sentence,
        &[record("renamed", 0, 2), record("__policy__copula", 2, 3)],
    )
    .expect("push succeeds");

    let inner = sink.into_inner();
    assert!(
        inner.pushed.is_empty(),
        "raw mode must not synthesize records"
    );
    assert_eq!(inner.projected, vec![vec![record("renamed", 0, 2)]]);
}

#[test]
fn terminal_is_measured_against_the_sentence_not_the_retained_tokens() {
    let mut sink = PolicySink::new(Recording::default(), catalog(), anchor_free());
    let sentence = [token("a"), token("b"), token("c"), token("d"), token("e")];
    let matches = [record("renamed", 0, 3)];

    sink.push(&location(), &sentence, &matches)
        .expect("push succeeds");
    assert_eq!(dropped_by_admit(&sink), 1);
    assert_eq!(sink.into_inner().pushed, vec![Vec::<Match>::new()]);
}

fn located(document_sentence_ordinal: u64) -> SentenceLocation {
    SentenceLocation {
        lookaround_divisions: None,
        source_metadata: None,
        corpus_sentence_ordinal: document_sentence_ordinal + 100,
        document_sentence_ordinal,
        ..location()
    }
}

#[test]
fn a_traced_record_carries_its_sentence_label() {
    let mut sink = PolicySink::new(Recording::default(), catalog(), anchor_free()).with_trace(64);
    let sentence = [token("a"), token("b"), token("c")];

    sink.push(&located(7), &sentence, &[record("other", 1, 2)])
        .expect("push succeeds");
    sink.push(&located(8), &sentence, &[record("other", 0, 1)])
        .expect("push succeeds");

    let labels: Vec<&str> = sink
        .trace()
        .expect("a trace was installed")
        .records()
        .iter()
        .map(|traced| traced.sentence.as_str())
        .collect();
    assert_eq!(
        labels,
        vec!["policy-sink-test:7", "policy-sink-test:8"],
        "traced label must use source_name:document_sentence_ordinal"
    );
}

#[test]
fn a_trace_on_a_raw_sink_collects_nothing() {
    let mut sink = PolicySink::raw(Recording::default(), catalog(), anchor_free()).with_trace(64);

    sink.push(
        &located(7),
        &[token("a"), token("b"), token("c")],
        &[record("renamed", 0, 2), record("__policy__copula", 2, 3)],
    )
    .expect("push succeeds");

    assert!(
        sink.trace()
            .expect("a trace was installed")
            .records()
            .is_empty(),
        "raw mode must emit no trace entries"
    );
    assert!(
        !sink.trace().expect("a trace was installed").truncated(),
        "collecting nothing is not a truncation"
    );
}

const FIXED_WIDTH_ANCHOR: &str = r#"
anchor: {name: "propositional_end", exclude: "LAST_TWO"}
max_nesting: {depth: 0, witness: ["これは重要で|ある。"], divergence: ["これは重要である|（田中）。"]}
fragment LAST_TWO := [] [].

pattern toiu := [text=という].

policy
  admit @toiu terminal: {exact: true, anchor: propositional_end}.
end
"#;

#[test]
fn the_sink_admits_against_the_declared_anchor() {
    let matcher = compile_catalog(
        PatternSource::named("<anchored>", FIXED_WIDTH_ANCHOR),
        CompileLimits::default(),
    )
    .expect("the anchored catalog compiles")
    .matcher;
    let sentence = crate::policy_helpers::tokens_with_orth_and_pos(&[
        ("研究", "NOUN"),
        ("という", "NOUN"),
        ("もの", "NOUN"),
        ("。", "PUNCT"),
    ]);
    let matches = matcher.find_matches(&sentence);
    let mut sink = PolicySink::new(
        Recording::default(),
        matcher.catalog_policy().clone(),
        matcher.anchor_evaluator(),
    );

    sink.push(&location(), &sentence, &matches)
        .expect("push succeeds");

    assert_eq!(dropped_by_admit(&sink), 0);
    assert_eq!(
        sink.into_inner().pushed,
        vec![vec![record("toiu", 1, 2)]],
        "the record ends at the anchor, two tokens short of the raw end"
    );
}

#[test]
fn the_sink_rejects_positions_from_a_different_catalog() {
    let punct = crate::policy_helpers::punct_anchor_matcher();
    let sym = crate::policy_helpers::sym_anchor_matcher();
    let sentence =
        crate::policy_helpers::tokens_with_orth_and_pos(&[("という", "NOUN"), ("。", "PUNCT")]);
    let matches = punct.find_matches(&sentence);
    let mut sink = PolicySink::new(
        Recording::default(),
        punct.catalog_policy().clone(),
        sym.anchor_evaluator(),
    );

    let error = sink
        .push(&location(), &sentence, &matches)
        .expect_err("mismatched positions must be rejected");

    match error {
        ExecutionError::PolicyAnchor(inner) => {
            assert_eq!(inner.anchor, "propositional_end");
            assert_eq!(inner.cause, lingrep_core::fsm::AnchorError::CatalogMismatch);
        }
        other => panic!("expected a policy-anchor failure, got {other:?}"),
    }
    assert!(
        sink.into_inner().pushed.is_empty(),
        "nothing must be published after an anchor error"
    );
}

mod routes {
    use super::*;
    use lingrep_core::execution::{
        BlockMatcher, BlockSentenceRecords, PolicySelection, Publication,
    };
    use lingrep_core::fsm::{BoundCatalog, BoundExecutionError, MatchResourceError};
    use lingrep_core::token_match::{BoundTokenSentence, TokenSchema};
    use proptest::prelude::*;

    fn bound(source: &str) -> BoundCatalog {
        let schema = TokenSchema::from_keys(["text", "dep.head", "dep.rel"])
            .expect("valid dependency schema");
        crate::policy_helpers::matcher_for(source)
            .bind(&schema)
            .expect("valid policy catalog")
    }

    fn sentence(catalog: &BoundCatalog, words: &[&str]) -> BoundTokenSentence {
        let values = words
            .iter()
            .enumerate()
            .flat_map(|(index, word)| {
                catalog.projection().keys().iter().map(move |key| {
                    let value = match (key.as_str(), index) {
                        ("dep.head", 0) => "0",
                        ("dep.head", _) => "1",
                        ("dep.rel", 0) => "root",
                        ("dep.rel", _) => "obj",
                        _ => *word,
                    };
                    Some(value.into())
                })
            })
            .collect();
        BoundTokenSentence::from_projected_values(catalog.projection(), words.len(), values)
            .expect("sentence fits the bound projection")
    }

    const SOURCE: &str = r#"
        fragment tail := [text=z].
        key: [$h.text]
        linked := h:[text=a] where $h -[obj]-> d:[].
        lexicon words by [text] := {"a", "ab"}.
        carrier := [text=c] [text=z].
        policy
          admit @carrier terminal: {exact: true, anchor: sentence_end}.
          detach @carrier with: @tail, relation: at_end, evidence: raw.
        end
    "#;

    fn pool() -> rayon::ThreadPool {
        rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .expect("create a two-worker pool")
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]
        #[test]
        fn partition_and_block_publication_match_serial_records_and_stats(
            batch in prop::collection::vec(
                prop::collection::vec(prop::sample::select(vec!["a", "b", "c", "z", "という"]), 1..8),
                1..9,
            ),
        ) {
            let pool = pool();
            for source in [SOURCE, FIXED_WIDTH_ANCHOR, "a := [text=a]."] {
                let catalog = bound(source);
                for selection in [PolicySelection::Apply, PolicySelection::Raw] {
                    compare_routes(&pool, &catalog, &batch, selection);
                }
            }
        }
    }

    fn compare_routes(
        pool: &rayon::ThreadPool,
        catalog: &BoundCatalog,
        batch: &[Vec<&str>],
        selection: PolicySelection,
    ) {
        let sentences: Vec<_> = batch.iter().map(|words| sentence(catalog, words)).collect();
        let locations: Vec<_> = (0..sentences.len() as u64).map(located).collect();
        let found: Vec<_> = sentences
            .iter()
            .map(|s| {
                catalog
                    .find_matches(s)
                    .expect("match each generated sentence")
            })
            .collect();
        let sink = || {
            PolicySink::with_selection(
                ReadingRecords::default(),
                catalog.catalog_policy().clone(),
                catalog.anchor_evaluator(),
                selection,
            )
        };
        let mut serial = sink().with_trace(2);
        let mut expected = Vec::new();
        for ((location, sentence), matches) in locations.iter().zip(&sentences).zip(&found) {
            expected.push(
                serial
                    .push(location, sentence, matches)
                    .expect("serial publication"),
            );
        }

        let cancel = CancellationFlag::new();
        let mut parallel = sink();
        let (controls, cancelled) = parallel
            .push_partition(pool, &locations, &sentences, &found, &cancel)
            .expect("partition publication");
        assert!(!cancelled);
        assert_eq!(&controls, &expected);
        assert_eq!(parallel.inner(), serial.inner());
        assert_eq!(parallel.stats(), serial.stats());
        assert_eq!(parallel.program_stats(), serial.program_stats());

        let cancelled = CancellationFlag::new();
        cancelled.cancel();
        let skipped = parallel
            .push_partition(pool, &locations, &sentences, &found, &cancelled)
            .expect("cancelled partition");
        assert_eq!(skipped, (Vec::new(), true));
        assert_eq!(parallel.inner(), serial.inner());
        assert_eq!(parallel.stats(), serial.stats());
        assert_eq!(parallel.program_stats(), serial.program_stats());

        let block =
            BlockMatcher::new(catalog, selection.into(), &cancel).expect("block-eligible catalog");
        let mut received = ReadingRecords::default();
        let mut controls = Vec::new();
        let summary = block
            .evaluate_block(
                &sentences,
                &block.new_batch_budget(),
                |index, sentence, records| {
                    controls.push(match records {
                        BlockSentenceRecords::Raw(matches) => {
                            received.push(&locations[index], sentence, &matches)?
                        }
                        BlockSentenceRecords::Published(records) => {
                            received.push_records(&locations[index], sentence, records)?
                        }
                    });
                    Ok::<_, ExecutionError>(())
                },
            )
            .expect("block publication");
        assert_eq!(controls, expected);
        assert_eq!(&received, serial.inner());
        assert_eq!(summary.policy_stats, serial.stats());
        assert_eq!(&summary.program_stats, serial.program_stats());
        assert_eq!(
            summary.matches_found,
            found.iter().map(Vec::len).sum::<usize>()
        );
    }

    #[test]
    fn partition_anchor_failure_leaves_output_and_statistics_unchanged() {
        let catalog = bound(FIXED_WIDTH_ANCHOR);
        let sentences = [sentence(&catalog, &["という", "x", "x"])];
        let found = [catalog
            .find_matches(&sentences[0])
            .expect("match the anchored sentence")];
        let mut sink = PolicySink::new(
            ReadingRecords::default(),
            catalog.catalog_policy().clone(),
            anchor_free(),
        );
        let before = sink.program_stats().clone();
        let pool = pool();
        let result = sink.push_partition(
            &pool,
            &[location()],
            &sentences,
            &found,
            &CancellationFlag::new(),
        );
        assert!(matches!(result, Err(ExecutionError::PolicyAnchor(_))));
        assert_eq!(sink.stats(), Default::default());
        assert_eq!(sink.program_stats(), &before);
        assert_eq!(sink.inner(), &ReadingRecords::default());
    }

    #[test]
    fn cancellation_and_policy_diagnostics_preclude_block_publication() {
        let catalog = bound(SOURCE);
        let cancel = CancellationFlag::new();
        let apply = Publication::from(PolicySelection::Apply);
        assert!(BlockMatcher::new(&catalog, apply.with_trace(1), &cancel).is_none());
        assert!(BlockMatcher::new(&catalog, apply.with_policy_drops(true), &cancel).is_none());
        let block = BlockMatcher::new(&catalog, apply, &cancel).expect("block-eligible catalog");
        cancel.cancel();
        let result = block.evaluate_block(
            &[sentence(&catalog, &["a", "b"])],
            &block.new_batch_budget(),
            |_, _, _| -> Result<(), ExecutionError> { panic!("published after cancellation") },
        );
        assert!(matches!(
            result,
            Err(ExecutionError::Matching(BoundExecutionError::Resource(
                MatchResourceError::Cancelled
            )))
        ));
    }
}
