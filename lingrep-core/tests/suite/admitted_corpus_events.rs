//! Complete admitted event streams over Markdown and TEI readers and over
//! hand-built reader streams, including the items an iterator yields after an
//! error.

use std::io::{BufReader, Cursor};

use lingrep_core::corpus::tei::TeiEvents;
use lingrep_core::corpus::{
    AdmittedCorpus, AdmittedCorpusEvent, CorpusEvent, DivisionObservation, MarkdownDiagnostics,
    MarkdownReaderConfig, Metadata, SectionPolicy, read_markdown_events,
};
use lingrep_core::scope::ScopeClause;

/// Every item `events` yields, with each error replaced by its message, up to
/// a bound that stops a stream that never ends.
fn admitted<I>(events: I) -> Vec<Result<AdmittedCorpusEvent, String>>
where
    I: Iterator<Item = std::io::Result<AdmittedCorpusEvent>>,
{
    events
        .take(200)
        .map(|event| event.map_err(|error| error.to_string()))
        .collect()
}

const MARKDOWN: &str = concat!(
    "---\n",
    "year: '2013'\n",
    "keywords: [社会学, 農学]\n",
    "---\n",
    "# 題 {.title}\n",
    "序文。\n",
    "## 方法 {.methods}\n",
    "第一文。第二文。\n",
    "\n",
    "### 小見出し\n",
    "第三文。\n",
    "::: {.caption}\n",
    "図の説明。\n",
    "::: {.note}\n",
    "入れ子。\n",
    ":::\n",
    ":::\n",
    "## 結果 {.results}\n",
    "第四文。\n",
    "# 付録\n",
    "末尾。\n",
);

fn markdown(
    source: &'static str,
    name: &str,
) -> impl Iterator<Item = std::io::Result<CorpusEvent>> {
    read_markdown_events(
        BufReader::new(Cursor::new(source)),
        MarkdownReaderConfig::new(SectionPolicy::new(None, Default::default())),
        MarkdownDiagnostics::default(),
        name.into(),
    )
}

#[test]
fn markdown_documents_admit_to_snapshot() {
    insta::assert_debug_snapshot!(admitted(AdmittedCorpus::new(
        markdown(MARKDOWN, "first.md").chain(markdown("二番目。\n", "second.md"))
    )));
}

#[test]
fn scoped_markdown_documents_admit_to_snapshot() {
    let clause = ScopeClause::parse("@section in {methods, results}").unwrap();
    let mut corpus = AdmittedCorpus::new(
        markdown(MARKDOWN, "first.md").chain(markdown("二番目。\n", "second.md")),
    )
    .with_scope(clause);
    let events = admitted(&mut corpus);
    let (_, counts) = corpus.into_parts();
    insta::assert_debug_snapshot!((events, counts));
}

#[test]
fn tei_documents_admit_to_snapshot() {
    let tei = |body: &str, name: &str| {
        TeiEvents::new(
            Cursor::new(format!(
                "<TEI xmlns='http://www.tei-c.org/ns/1.0'><text><body>{body}</body></text></TEI>"
            )),
            name.into(),
            1024 * 1024,
        )
        .unwrap()
    };
    insta::assert_debug_snapshot!(admitted(AdmittedCorpus::new(
        tei(
            "<head>題</head><p><ruby><rb>山</rb><rt>やま</rt></ruby>に登る。次の文。</p><p>二段落目。</p>",
            "first.xml",
        )
        .chain(tei("<p>別の文書。</p>", "second.xml"))
    )));
}

fn document_start(name: &str) -> CorpusEvent {
    CorpusEvent::DocumentStart {
        source_name: name.into(),
        metadata: Metadata::default(),
    }
}

fn sentence(text: &str) -> CorpusEvent {
    CorpusEvent::Sentence {
        text: text.into(),
        words: None,
        document_relations: None,
        enhanced_graph: None,
        active_labels: Box::new([]),
        metadata: Metadata::default(),
    }
}

fn division_start(source_ordinal: u64, parent: Option<u64>) -> CorpusEvent {
    CorpusEvent::DivisionStart {
        source_ordinal,
        source_id: None,
        kind: "region".into(),
        parent_source_ordinal: parent,
        metadata: Metadata::default(),
    }
}

fn heading(level: u8, text: &str) -> CorpusEvent {
    CorpusEvent::Heading {
        level,
        text: text.into(),
        classes: Box::new([]),
    }
}

fn observation(kind: &str, observation: DivisionObservation) -> CorpusEvent {
    CorpusEvent::DivisionObservation {
        kind: kind.into(),
        observation,
    }
}

#[test]
fn hand_built_streams_admit_to_snapshot() {
    use CorpusEvent::{DivisionEnd, DocumentEnd, ParagraphEnd, ParagraphStart};
    let paragraph = || ParagraphStart {
        metadata: Metadata::default(),
    };
    let streams: Vec<(&str, Vec<CorpusEvent>)> = vec![
        (
            "observations and divisions change the structure between sentences",
            vec![
                document_start("a"),
                sentence("前。"),
                observation(
                    "paragraph",
                    DivisionObservation::Unavailable {
                        reason: "none".into(),
                    },
                ),
                sentence("観察後。"),
                heading(1, "一"),
                sentence("見出し後。"),
                division_start(4, None),
                division_start(7, Some(4)),
                sentence("入れ子。"),
                DivisionEnd { source_ordinal: 7 },
                sentence("外側。"),
                DivisionEnd { source_ordinal: 4 },
                heading(2, "二"),
                heading(1, "三"),
                sentence("   "),
                sentence("後。"),
                DocumentEnd,
                document_start("b"),
                sentence("次文書。"),
                DocumentEnd,
            ],
        ),
        ("sentence outside a document", vec![sentence("外。")]),
        ("paragraph outside a document", vec![paragraph()]),
        ("heading outside a document", vec![heading(1, "外")]),
        ("division outside a document", vec![division_start(0, None)]),
        (
            "division with a parent outside a document",
            vec![division_start(1, Some(0))],
        ),
        (
            "observation outside a document",
            vec![observation("paragraph", DivisionObservation::Observed)],
        ),
        ("paragraph end without a paragraph", vec![ParagraphEnd]),
        ("document end without a document", vec![DocumentEnd]),
        (
            "nested document start",
            vec![document_start("a"), document_start("b")],
        ),
        (
            "nested paragraph start",
            vec![document_start("a"), paragraph(), paragraph()],
        ),
        (
            "document end with an open paragraph, then more events",
            vec![
                document_start("a"),
                paragraph(),
                DocumentEnd,
                sentence("続き。"),
                ParagraphEnd,
                DocumentEnd,
            ],
        ),
        (
            "document end with an open reader division, then another document",
            vec![
                document_start("a"),
                division_start(3, None),
                DocumentEnd,
                document_start("b"),
                sentence("文。"),
                DocumentEnd,
            ],
        ),
        (
            "reader division ordinals restart only at a document start",
            vec![
                document_start("a"),
                division_start(5, None),
                DivisionEnd { source_ordinal: 5 },
                DocumentEnd,
                division_start(2, None),
                document_start("b"),
                division_start(2, None),
                DivisionEnd { source_ordinal: 2 },
                DocumentEnd,
            ],
        ),
        (
            "decreasing reader division ordinals",
            vec![
                document_start("a"),
                division_start(5, None),
                division_start(4, None),
            ],
        ),
        (
            "unknown division end and close before child",
            vec![
                document_start("a"),
                DivisionEnd { source_ordinal: 9 },
                division_start(1, None),
                division_start(2, Some(1)),
                DivisionEnd { source_ordinal: 1 },
            ],
        ),
        (
            "heading level out of range",
            vec![document_start("a"), heading(7, "七")],
        ),
        (
            "stream ends with an open document",
            vec![document_start("a"), paragraph(), sentence("文。")],
        ),
    ];
    let rendered: Vec<_> = streams
        .into_iter()
        .map(|(name, events)| {
            (
                name,
                admitted(AdmittedCorpus::new(events.into_iter().map(Ok))),
            )
        })
        .collect();
    insta::assert_debug_snapshot!(rendered);
}

#[test]
fn divisions_left_open_by_a_failed_document_end_stay_out_of_later_documents() {
    let events = vec![
        document_start("a"),
        division_start(3, None),
        CorpusEvent::DocumentEnd,
        document_start("b"),
        sentence("文。"),
        CorpusEvent::DocumentEnd,
    ];
    let foreign: Vec<_> = AdmittedCorpus::new(events.into_iter().map(Ok))
        .take(200)
        .filter_map(Result::ok)
        .filter_map(|event| match event {
            AdmittedCorpusEvent::Sentence(sentence) => Some(sentence),
            _ => None,
        })
        .flat_map(|sentence| {
            sentence
                .structure
                .divisions
                .iter()
                .filter(|division| division.document_id != sentence.document_id)
                .map(|division| (sentence.document_id, division.document_id))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(foreign, []);
}
