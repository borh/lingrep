//! Reader for the Markdown corpus dialect.
//!
//! - one sentence per line; a blank line separates paragraphs
//! - a leading `---` block is YAML frontmatter and becomes document metadata
//! - `:::+ {.classes}` opens a region; a bare `:::+` closes it
//! - `#{1,6} text {.classes}` labels the section it introduces
//! - `{.class}` spans are structure; every other `{...}` is content
//! - `<!-- ... -->` is skipped; every other raw HTML form is an error
//!
//! Callers ingesting converter-produced documents may explicitly enable a
//! bounded recovery policy. Strict parsing remains the default.

use super::section_policy::SectionPolicy;
use super::structured::{AdmittedCorpus, CorpusEvent, metadata_from_json, sentence_texts};
use regex::Regex;
use std::collections::{BTreeSet, VecDeque};
use std::io::{self, BufRead, BufReader, BufWriter, Seek, Write};
use std::sync::LazyLock;
use std::sync::{Arc, Mutex};
use xxhash_rust::xxh3::xxh3_64;

/// Pandoc attribute spans. The leading `\.` is what distinguishes structure
/// (`{.results}`) from mathematics (`{T \to \infty}`).
static ATTRIBUTE_SPAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\.[^}]*\}").expect("attribute span regex"));
static PRESENTATION_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)</?(?:center|p|div|sup|sub)(?:\s+[^>]*)?/?>").expect("presentation tag regex")
});
static BREAK_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<br\s*/?>").expect("break tag regex"));
static SI_NOTATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<si(?:\s+[^>]*)?>").expect("si notation regex"));
static SIGNIFICANCE_MARK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\*+)([ \t]*:?[ \t]*[pP][ \t]*[<=>])").expect("significance mark regex")
});

#[derive(Debug, PartialEq, Eq)]
pub enum DivLine {
    Open(BTreeSet<String>),
    Close,
    /// A colon fence that the dialect does not define; causes a parse error.
    Malformed,
}

/// Collect dot-prefixed class names from the first attribute span in `text`.
pub fn parse_classes(text: &str) -> BTreeSet<String> {
    let Some(span) = ATTRIBUTE_SPAN.find(text) else {
        return BTreeSet::new();
    };
    span.as_str()
        .trim_matches(['{', '}'])
        .split_whitespace()
        .filter_map(|token| token.strip_prefix('.'))
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Remove pandoc attribute spans, leaving every other brace untouched.
pub fn strip_attribute_spans(line: &str) -> String {
    ATTRIBUTE_SPAN.replace_all(line, "").into_owned()
}

/// Classifies a colon fence line (`:::+`).
///
/// Returns [`DivLine::Open`] only when the remainder after the colons is a single
/// attribute span containing at least one `.class`; returns [`DivLine::Close`] for a
/// bare fence and [`DivLine::Malformed`] for any other trailing content.
pub fn parse_div(line: &str) -> Option<DivLine> {
    let colons = line
        .chars()
        .take_while(|character| *character == ':')
        .count();
    if colons < 3 {
        return None;
    }
    #[expect(
        clippy::string_slice,
        reason = "`colons` counts leading ASCII ':' bytes, a char boundary"
    )]
    let rest = line[colons..].trim();
    if rest.is_empty() {
        return Some(DivLine::Close);
    }
    let Some(span) = ATTRIBUTE_SPAN.find(rest) else {
        return Some(DivLine::Malformed);
    };
    if span.start() != 0 || span.end() != rest.len() {
        return Some(DivLine::Malformed);
    }
    let classes = parse_classes(rest);
    if classes.is_empty() {
        return Some(DivLine::Malformed);
    }
    Some(DivLine::Open(classes))
}

pub fn parse_heading(line: &str) -> Option<(usize, BTreeSet<String>)> {
    let level = line
        .chars()
        .take_while(|character| *character == '#')
        .count();
    #[expect(
        clippy::string_slice,
        reason = "`level` counts leading ASCII '#' bytes, a char boundary"
    )]
    if level == 0 || level > 6 || !line[level..].starts_with(' ') {
        return None;
    }
    #[expect(
        clippy::string_slice,
        reason = "`level` counts leading ASCII '#' bytes, a char boundary"
    )]
    let heading = &line[level..];
    Some((level, parse_classes(heading)))
}

/// Returns the opening raw HTML construct on `line` if rejected by the dialect.
///
/// Covers element openers and closers, declarations, processing instructions, and
/// CDATA, excluding `<!-- ... -->` comments and autolinks (`<https://...>`, `<a@b.c>`).
pub fn raw_html_form(line: &str) -> Option<&str> {
    if line.starts_with("<!--") {
        return None;
    }
    if line.starts_with("<![CDATA[") {
        return Some("![CDATA[");
    }
    if line.starts_with("<?") {
        return Some("?");
    }
    if let Some(declaration) = line.strip_prefix("<!") {
        let end = declaration
            .find(|character: char| !character.is_ascii_alphabetic())
            .unwrap_or(declaration.len());
        #[expect(
            clippy::string_slice,
            reason = "`<!` plus `end` ASCII alphabetic bytes ends on a char boundary"
        )]
        let form = &line[1..2 + end];
        return Some(form);
    }
    let rest = line.strip_prefix('<')?;
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    let end = rest
        .find(|character: char| !character.is_ascii_alphanumeric() && character != '-')
        .unwrap_or(rest.len());
    #[expect(
        clippy::string_slice,
        reason = "`end` is the length of a run of ASCII tag-name bytes"
    )]
    let tag = &rest[..end];
    if tag.is_empty() || !tag.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    // Autolinks continue with `:` or `@` rather than whitespace, `>`, or `/`.
    #[expect(
        clippy::string_slice,
        reason = "`end` is the length of a run of ASCII tag-name bytes"
    )]
    match rest[end..].chars().next() {
        None | Some('>' | '/') => Some(tag),
        Some(character) if character.is_ascii_whitespace() => Some(tag),
        _ => None,
    }
}

/// Classifies a backtick or tilde code fence opener on a left-trimmed line.
///
/// Matches fences regardless of original indentation; pass left-trimmed lines
/// to both `opens_fence` and [`closes_fence`].
pub fn opens_fence(trimmed: &str) -> Option<(char, usize)> {
    let marker = trimmed.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    let length = trimmed
        .chars()
        .take_while(|character| *character == marker)
        .count();
    (length >= 3).then_some((marker, length))
}

pub(super) fn opens_display_math(trimmed: &str) -> bool {
    trimmed
        .strip_prefix("$$")
        .is_some_and(|body| !body.contains("$$"))
}

pub(super) fn closes_display_math(trimmed: &str) -> bool {
    trimmed.trim_end().ends_with("$$")
}

/// Reports whether a left-trimmed line closes a code fence opened with `marker`
/// and `minimum_length`.
pub fn closes_fence(trimmed: &str, marker: char, minimum_length: usize) -> bool {
    let Some((found_marker, length)) = opens_fence(trimmed) else {
        return false;
    };
    found_marker == marker
        && length >= minimum_length
        && trimmed.chars().skip(length).all(char::is_whitespace)
}

pub(super) fn row_cells(line: &str) -> Vec<(usize, &str)> {
    let body_start = line.len() - line.trim_start().len();
    let first = body_start + usize::from(line.trim_start().starts_with('|'));
    let mut start = first;
    let mut cells = Vec::new();
    let mut escaped = false;
    for (offset, character) in line
        .char_indices()
        .skip_while(|(offset, _)| *offset < first)
    {
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == '|' {
            cells.push((start, offset));
            start = offset + 1;
        }
    }
    if line
        .get(start..)
        .is_some_and(|rest| !rest.trim().is_empty())
    {
        cells.push((start, line.len()));
    }
    cells
        .into_iter()
        .filter_map(|(start, end)| {
            let cell = line.get(start..end)?;
            let leading = cell.len() - cell.trim_start().len();
            Some((start + leading, cell.trim()))
        })
        .collect()
}

/// Return one line's text with inline code and HTML omitted and paired math spans
/// replaced by spaces; a `$` followed by an ASCII digit does not close inline math.
pub fn inline_text(line: &str) -> String {
    use pulldown_cmark::{Event, Options, Parser, Tag};

    let trimmed = line.trim_start();
    let line = if trimmed.len() < line.len()
        && matches!(
            Parser::new(trimmed).next(),
            Some(Event::Start(Tag::List(_)))
        ) {
        trimmed
    } else {
        line
    };

    let line = escape_math_closed_before_digit(line);
    let mut text = String::with_capacity(line.len());
    for event in Parser::new_ext(&line, Options::ENABLE_MATH) {
        match event {
            Event::Text(chunk) => text.push_str(&chunk),
            Event::InlineMath(_) | Event::DisplayMath(_) => text.push(' '),
            Event::SoftBreak | Event::HardBreak => text.push(' '),
            _ => {}
        }
    }
    text
}

fn escape_math_closed_before_digit(line: &str) -> std::borrow::Cow<'_, str> {
    use pulldown_cmark::{Event, Options, Parser};

    let mut line = std::borrow::Cow::Borrowed(line);
    loop {
        let rejected = Parser::new_ext(&line, Options::ENABLE_MATH)
            .into_offset_iter()
            .find_map(|(event, range)| {
                (matches!(event, Event::InlineMath(_))
                    && line.as_bytes().get(range.start) == Some(&b'$')
                    && line
                        .as_bytes()
                        .get(range.end)
                        .is_some_and(u8::is_ascii_digit))
                .then_some(range.start)
            });
        let Some(opening) = rejected else {
            return line;
        };
        line.to_mut().insert(opening, '\\');
    }
}

fn recover_known_conversion_artifacts(line: &str) -> String {
    let line = BREAK_TAG.replace_all(line, " ");
    let line = PRESENTATION_TAG.replace_all(&line, "");
    let line = SI_NOTATION
        .replace_all(&line, |captures: &regex::Captures<'_>| {
            let notation = captures.get(0).expect("whole regex capture").as_str();
            #[expect(
                clippy::string_slice,
                reason = "SI_NOTATION capture begins with ASCII '<' and ends with ASCII '>'"
            )]
            let notation_body = &notation[1..notation.len() - 1];
            format!("&lt;{notation_body}&gt;")
        })
        .into_owned();
    if !SIGNIFICANCE_MARK.is_match(&line) {
        return line;
    }
    use pulldown_cmark::{Event, LinkType, Parser, Tag};
    let mut autolinks = Vec::new();
    let mut emphasis = Vec::new();
    for (event, range) in Parser::new(&line).into_offset_iter() {
        match event {
            Event::Start(Tag::Link {
                link_type: LinkType::Autolink | LinkType::Email,
                ..
            }) => autolinks.push(range),
            Event::Start(Tag::Emphasis | Tag::Strong) => emphasis.push(range),
            _ => {}
        }
    }
    let opens_emphasis = |mark: std::ops::Range<usize>| {
        emphasis
            .iter()
            .filter(|span| mark.contains(&span.start))
            .any(|span| {
                let shift = mark.len() * ("&#42;".len() - 1);
                let neutralised = format!(
                    "{}{}{}",
                    line.get(..mark.start).unwrap_or_default(),
                    "&#42;".repeat(mark.len()),
                    line.get(mark.end..).unwrap_or_default()
                );
                !Parser::new(&neutralised)
                    .into_offset_iter()
                    .any(|(event, range)| {
                        matches!(event, Event::Start(Tag::Emphasis | Tag::Strong))
                            && range.start < mark.start
                            && range.end == span.end + shift
                    })
            })
    };
    SIGNIFICANCE_MARK
        .replace_all(&line, |captures: &regex::Captures<'_>| {
            let mark = captures.get(1).expect("asterisk capture");
            let index = autolinks.partition_point(|range| range.end <= mark.start());
            if autolinks
                .get(index)
                .is_some_and(|range| range.contains(&mark.start()))
                || opens_emphasis(mark.range())
            {
                return captures
                    .get(0)
                    .expect("whole significance capture")
                    .as_str()
                    .to_owned();
            }
            let prefix = line
                .as_bytes()
                .get(..mark.start())
                .expect("capture lies inside input");
            let escaped = prefix
                .iter()
                .rev()
                .take_while(|&&byte| byte == b'\\')
                .count()
                % 2
                == 1;
            format!(
                "{}{}{}",
                if escaped { "*" } else { "" },
                "&#42;".repeat(mark.len() - usize::from(escaped)),
                captures.get(2).expect("comparison capture").as_str()
            )
        })
        .into_owned()
}

/// Tracks active section labels from open Pandoc divs and the heading hierarchy independently.
#[derive(Debug, Default)]
pub struct LabelStacks {
    divs: Vec<BTreeSet<String>>,
    headings: Vec<(usize, BTreeSet<String>)>,
    active: BTreeSet<String>,
}

impl LabelStacks {
    pub fn open_div(&mut self, classes: BTreeSet<String>) {
        self.divs.push(classes);
        self.refresh();
    }

    /// Closes the innermost div, returning `false` if no div is open.
    pub fn close_div(&mut self) -> bool {
        let closed = self.divs.pop().is_some();
        if closed {
            self.refresh();
        }
        closed
    }

    pub fn open_div_count(&self) -> usize {
        self.divs.len()
    }

    /// Replace any heading at or below `level`, then record this one.
    pub fn push_heading(&mut self, level: usize, classes: BTreeSet<String>) {
        while self
            .headings
            .last()
            .is_some_and(|(existing, _)| *existing >= level)
        {
            self.headings.pop();
        }
        self.headings.push((level, classes));
        self.refresh();
    }

    /// Returns labels currently in force: all open divs plus the nearest labeled ancestor heading.
    pub fn active(&self) -> &BTreeSet<String> {
        &self.active
    }

    fn refresh(&mut self) {
        let mut labels: BTreeSet<String> = self.divs.iter().flatten().cloned().collect();
        if let Some((_, classes)) = self
            .headings
            .iter()
            .rev()
            .find(|(_, classes)| !classes.is_empty())
        {
            labels.extend(classes.iter().cloned());
        }
        self.active = labels;
    }
}

/// Shared set of labels observed during a stream for unused-label diagnostics.
pub type ObservedLabels = Arc<Mutex<BTreeSet<String>>>;

/// Default heading classes that describe the heading itself rather than the section below it.
pub const DEFAULT_SELF_LABELS: &str = "title,subtitle";
pub const DEFAULT_MAX_FRONTMATTER_BYTES: usize = 128 * 1024;
/// Schema revision for the canonical Markdown reader-tag encoding.
pub const MARKDOWN_READER_SCHEMA_REVISION: u32 = 13;
const MARKDOWN_READER_TAG_DOMAIN: &[u8] = b"lingrep-core/markdown-reader-tag";

/// Encodes `labels` with little-endian u64 count and byte-length prefixes in sorted order.
fn encode_labels(encoded: &mut Vec<u8>, labels: &BTreeSet<String>) {
    encoded.extend_from_slice(&(labels.len() as u64).to_le_bytes());
    for label in labels {
        encoded.extend_from_slice(&(label.len() as u64).to_le_bytes());
        encoded.extend_from_slice(label.as_bytes());
    }
}

/// Reusable configuration for reading a Markdown corpus dialect stream.
///
/// Observed section labels are written into a per-stream [`MarkdownDiagnostics`] sink
/// passed to [`read_markdown_events`] so the configuration holds no mutable state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownReaderConfig {
    pub policy: SectionPolicy,
    /// Heading classes that label only their own heading. Empty means every heading class introduces a section.
    pub self_labels: BTreeSet<String>,
    recover_conversion_artifacts: bool,
    max_frontmatter_bytes: usize,
}

/// Per-stream sink recording section labels observed during reading.
///
/// Callers retain a clone and read [`Self::observed_labels`] after the stream finishes.
///
/// ```compile_fail,E0369
/// use lingrep_core::corpus::MarkdownDiagnostics;
/// let _ = MarkdownDiagnostics::default() == MarkdownDiagnostics::default();
/// ```
#[derive(Debug, Clone, Default)]
pub struct MarkdownDiagnostics(ObservedLabels);

impl MarkdownDiagnostics {
    /// Returns the labels recorded by this sink.
    pub fn observed_labels(&self) -> BTreeSet<String> {
        self.0.lock().expect("observed labels lock").clone()
    }

    /// Records one observed label for unused-label diagnostics.
    pub fn observe_label(&self, label: &str) {
        self.0
            .lock()
            .expect("observed labels lock")
            .insert(label.to_owned());
    }
}

impl MarkdownReaderConfig {
    pub fn new(policy: SectionPolicy) -> Self {
        Self::with_self_labels(policy, SectionPolicy::parse_labels(DEFAULT_SELF_LABELS))
    }

    pub fn with_self_labels(policy: SectionPolicy, self_labels: BTreeSet<String>) -> Self {
        Self {
            policy,
            recover_conversion_artifacts: false,
            self_labels,
            max_frontmatter_bytes: DEFAULT_MAX_FRONTMATTER_BYTES,
        }
    }

    /// Recovers converter HTML, `<si ...>` notation, significance marks, boundary
    /// div imbalance, and unmatched bare `$$` lines.
    #[must_use]
    pub fn recovers_conversion_artifacts(&self) -> bool {
        self.recover_conversion_artifacts
    }

    #[must_use]
    pub fn recover_conversion_artifacts(mut self) -> Self {
        self.recover_conversion_artifacts = true;
        self
    }

    /// Set the cumulative YAML frontmatter byte limit, including one logical
    /// newline byte for every retained physical line.
    #[must_use]
    pub fn with_max_frontmatter_bytes(mut self, max_frontmatter_bytes: usize) -> Self {
        self.max_frontmatter_bytes = max_frontmatter_bytes;
        self
    }

    /// Returns a nonzero hash identifying the semantic configuration of this reader.
    ///
    /// Covers `policy`, `self_labels`, `recover_conversion_artifacts`, and
    /// [`MARKDOWN_READER_SCHEMA_REVISION`]; excludes `max_frontmatter_bytes` because
    /// resource limits do not alter emitted sentences on a completed read.
    pub fn reader_tag(&self) -> u64 {
        self.reader_tag_at(MARKDOWN_READER_SCHEMA_REVISION)
    }

    /// Computes [`Self::reader_tag`] using an explicit schema `revision`.
    #[must_use]
    pub fn reader_tag_at(&self, revision: u32) -> u64 {
        let Self {
            policy,
            self_labels,
            recover_conversion_artifacts,
            max_frontmatter_bytes: _max_frontmatter_bytes,
        } = self;

        let (include, exclude) = policy.canonical_fields();
        let mut encoded = Vec::new();
        encoded.extend_from_slice(MARKDOWN_READER_TAG_DOMAIN);
        encoded.extend_from_slice(&revision.to_le_bytes());
        encoded.push(u8::from(*recover_conversion_artifacts));
        // Distinguish `include = None` (admit all) from `Some(empty)` (admit none).
        match include {
            None => encoded.push(0u8),
            Some(include) => {
                encoded.push(1u8);
                encode_labels(&mut encoded, include);
            }
        }
        encode_labels(&mut encoded, exclude);
        encode_labels(&mut encoded, self_labels);

        let tag = xxh3_64(&encoded);
        // Zero is reserved for untagged caches.
        if tag == 0 { 1 } else { tag }
    }
}

/// Active multiline construct and the 1-based line that opened it.
#[derive(Debug, Clone, Copy)]
enum Block {
    Frontmatter {
        opened_at: usize,
    },
    FencedCode {
        marker: char,
        minimum_length: usize,
        opened_at: usize,
    },
    Comment {
        opened_at: usize,
    },
    DisplayMath {
        opened_at: usize,
    },
    Body,
}

impl Block {
    fn unterminated(self) -> Option<(&'static str, usize)> {
        match self {
            Block::Frontmatter { opened_at } => Some(("YAML frontmatter", opened_at)),
            Block::FencedCode { opened_at, .. } => Some(("code fence", opened_at)),
            Block::Comment { opened_at } => Some(("`<!--` comment", opened_at)),
            Block::DisplayMath { opened_at } => Some(("display math", opened_at)),
            Block::Body => None,
        }
    }
}

struct PipeTable {
    header: String,
    leading_pipe: bool,
    delimiter_pending: bool,
}

impl PipeTable {
    fn new(header: &str, delimiter: &str) -> Option<Self> {
        use pulldown_cmark::{Event, Options, Parser, Tag};
        let header = strip_attribute_spans(header);
        let prefix = format!("{header}\n{delimiter}\n");
        let table = Parser::new_ext(&prefix, Options::ENABLE_TABLES)
            .any(|event| matches!(event, Event::Start(Tag::Table(_))));
        table.then(|| Self {
            header,
            leading_pipe: delimiter.trim_start().starts_with('|'),
            delimiter_pending: true,
        })
    }

    fn text(&self, row: Option<&str>) -> String {
        let source = row.unwrap_or(&self.header);
        row_cells(source)
            .into_iter()
            .map(|(_, cell)| inline_text(&strip_attribute_spans(cell)))
            .filter(|cell| !cell.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Clone, Copy, Debug)]
struct OpenDiv {
    opened_at: usize,
    source_ordinal: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StreamPhase {
    BeforeStart,
    Active,
    Drained,
}

struct DialectIterator<R: BufRead> {
    lines: std::iter::Peekable<std::io::Lines<R>>,
    replay: Option<std::iter::Peekable<std::io::Lines<BufReader<std::fs::File>>>>,
    table: Option<PipeTable>,
    block: Block,
    stacks: LabelStacks,
    /// Open divs (outermost first), parallel to `stacks`.
    open_divs: Vec<OpenDiv>,
    next_division_id: u64,
    config: MarkdownReaderConfig,
    diagnostics: MarkdownDiagnostics,
    line_number: usize,
    phase: StreamPhase,
    unmatched_close_at_end: bool,
    source_name: String,
    frontmatter: String,
    document_started: bool,
    paragraph_open: bool,
    pending: VecDeque<CorpusEvent>,
}

pub fn read_markdown_events<R>(
    reader: R,
    config: MarkdownReaderConfig,
    diagnostics: MarkdownDiagnostics,
    source_name: String,
) -> impl Iterator<Item = io::Result<CorpusEvent>> + Send
where
    R: BufRead + Send + 'static,
{
    dialect_iterator(reader, config, diagnostics, source_name)
}

fn dialect_iterator<R: BufRead>(
    reader: R,
    config: MarkdownReaderConfig,
    diagnostics: MarkdownDiagnostics,
    source_name: String,
) -> DialectIterator<R> {
    DialectIterator {
        lines: reader.lines().peekable(),
        replay: None,
        table: None,
        block: Block::Body,
        stacks: LabelStacks::default(),
        open_divs: Vec::new(),
        next_division_id: 0,
        config,
        diagnostics,
        line_number: 0,
        phase: StreamPhase::BeforeStart,
        unmatched_close_at_end: false,
        source_name,
        frontmatter: String::new(),
        document_started: false,
        paragraph_open: false,
        pending: VecDeque::new(),
    }
}

/// An admitted Markdown sentence and its 1-based source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentenceLine {
    pub line: usize,
    /// The admitted text, before normalization.
    pub text: String,
}

/// Reads a Markdown document and returns admitted sentences with their 1-based source lines.
pub fn read_markdown_sentence_lines<R: BufRead>(
    reader: R,
    config: MarkdownReaderConfig,
) -> io::Result<Vec<SentenceLine>> {
    struct Tracked<R: BufRead> {
        inner: DialectIterator<R>,
        line: std::rc::Rc<std::cell::Cell<usize>>,
    }
    impl<R: BufRead> Iterator for Tracked<R> {
        type Item = io::Result<CorpusEvent>;
        fn next(&mut self) -> Option<Self::Item> {
            let event = self.inner.next();
            if let Some(Ok(CorpusEvent::Sentence { .. })) = &event {
                self.line.set(self.inner.line_number);
            }
            event
        }
    }
    let line = std::rc::Rc::new(std::cell::Cell::new(0));
    let events = Tracked {
        inner: dialect_iterator(
            reader,
            config,
            MarkdownDiagnostics::default(),
            "<markdown>".into(),
        ),
        line: line.clone(),
    };
    let mut sentences = Vec::new();
    for event in AdmittedCorpus::new(events) {
        if let super::structured::AdmittedCorpusEvent::Sentence(sentence) = event? {
            sentences.push(SentenceLine {
                line: line.get(),
                text: sentence.text,
            });
        }
    }
    Ok(sentences)
}

pub fn read_markdown_dialect<R>(
    reader: R,
    config: MarkdownReaderConfig,
    diagnostics: MarkdownDiagnostics,
) -> impl Iterator<Item = io::Result<String>> + Send
where
    R: BufRead + Send + 'static,
{
    sentence_texts(AdmittedCorpus::new(read_markdown_events(
        reader,
        config,
        diagnostics,
        "<markdown>".into(),
    )))
}

impl<R: BufRead> Iterator for DialectIterator<R> {
    type Item = io::Result<CorpusEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.queued_event() {
                return Some(Ok(event));
            }
            let line = match &mut self.replay {
                Some(lines) => lines.next(),
                None => self.lines.next(),
            };
            let Some(line) = line else {
                return self.finish();
            };
            let line = match line {
                Ok(line) => line,
                Err(error) => return Some(Err(error)),
            };
            self.line_number += 1;
            match self.consume(&line) {
                Ok(Some(event)) => {
                    self.pending.push_back(event);
                    return self.queued_event().map(Ok);
                }
                Ok(None) => continue,
                Err(error) => return Some(Err(error)),
            }
        }
    }
}

impl<R: BufRead> DialectIterator<R> {
    fn complete_math_block(&mut self) -> io::Result<bool> {
        let mut spool = BufWriter::new(tempfile::tempfile()?);
        let mut skipped = 0;
        for line in self.lines.by_ref() {
            let line = line?;
            skipped += 1;
            if closes_display_math(line.trim_start()) {
                self.line_number += skipped;
                return Ok(true);
            }
            writeln!(spool, "{line}")?;
        }
        let mut file = spool
            .into_inner()
            .map_err(std::io::IntoInnerError::into_error)?;
        file.rewind()?;
        self.replay = Some(BufReader::new(file).lines().peekable());
        Ok(false)
    }

    /// Reports any unclosed block or div using its opening line (preferring unclosed
    /// blocks over divs), or closes the document.
    fn finish(&mut self) -> Option<io::Result<CorpusEvent>> {
        if self.phase == StreamPhase::Drained {
            return self.queued_event().map(Ok);
        }
        self.phase = StreamPhase::Drained;
        if let Some((construct, opened_at)) = self.block.unterminated() {
            let hint = if !self.config.recover_conversion_artifacts
                && matches!(self.block, Block::DisplayMath { .. })
            {
                "; for an unmatched bare '$$' line, rerun with --md-recover-conversion-artifacts"
            } else {
                ""
            };
            return Some(Err(self.at(
                opened_at,
                format!(
                    "unclosed {construct} at end of input; \
                     the rest of the document was not read{hint}"
                ),
            )));
        }
        let open = self.stacks.open_div_count();
        debug_assert_eq!(
            self.open_divs.len(),
            open,
            "a tracked opening record per open div"
        );
        if !self.config.recover_conversion_artifacts
            && let Some(&OpenDiv { opened_at, .. }) = self.open_divs.first()
        {
            return Some(Err(self.at(
                opened_at,
                format!(
                    "Markdown input ended with {open} unclosed ':::' fenced {}. \
                     Add a closing ':::' line for each open block, or rerun the same command \
                     with --md-recover-conversion-artifacts to recover conversion artifacts",
                    if open == 1 { "block" } else { "blocks" },
                ),
            )));
        }
        if !self.document_started {
            self.document_started = true;
            self.pending.push_back(CorpusEvent::DocumentStart {
                source_name: self.source_name.clone(),
                metadata: Box::new([]),
            });
        }
        if self.paragraph_open {
            self.paragraph_open = false;
            self.pending.push_back(CorpusEvent::ParagraphEnd);
        }
        while let Some(OpenDiv { source_ordinal, .. }) = self.open_divs.pop() {
            self.pending
                .push_back(CorpusEvent::DivisionEnd { source_ordinal });
        }
        self.pending.push_back(CorpusEvent::DocumentEnd);
        self.queued_event().map(Ok)
    }

    fn queued_event(&mut self) -> Option<CorpusEvent> {
        let event = self.pending.pop_front()?;
        if matches!(event, CorpusEvent::DocumentStart { .. }) {
            for kind in ["paragraph", "section", "region"].into_iter().rev() {
                self.pending.push_front(CorpusEvent::DivisionObservation {
                    kind: kind.into(),
                    observation: super::DivisionObservation::Observed,
                });
            }
        }
        Some(event)
    }

    fn invalid(&self, message: String) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }

    fn at(&self, line: usize, message: String) -> io::Error {
        self.invalid(format!("line {line}: {message}"))
    }

    fn at_line(&self, message: String) -> io::Error {
        self.at(self.line_number, message)
    }

    fn observe(&self, classes: &BTreeSet<String>) {
        if classes.is_empty() {
            return;
        }
        if let Ok(mut observed) = self.diagnostics.0.lock() {
            observed.extend(classes.iter().cloned());
        }
    }

    fn consume(&mut self, line: &str) -> io::Result<Option<CorpusEvent>> {
        // Frontmatter exists only when the document opens with `---`. A `---`
        // anywhere else is a thematic break.
        if self.phase == StreamPhase::BeforeStart {
            self.phase = StreamPhase::Active;
            if line.trim_end() == "---" {
                self.block = Block::Frontmatter {
                    opened_at: self.line_number,
                };
                return Ok(None);
            }
            let document = self.start_document(Box::new([]));
            self.pending.push_back(document);
        }

        match self.block {
            Block::Frontmatter { .. } => {
                if line.trim_end() == "---" {
                    self.block = Block::Body;
                    let value = serde_saphyr::from_str::<serde_json::Value>(&self.frontmatter)
                        .map_err(|error| {
                            self.at_line(format!("failed to parse YAML frontmatter: {error}"))
                        })?;
                    let metadata = metadata_from_json(value, &self.source_name)?;
                    return Ok(Some(self.start_document(metadata)));
                }
                let additional = line
                    .len()
                    .checked_add(1)
                    .ok_or_else(|| self.at_line("YAML frontmatter byte count overflow".into()))?;
                let observed = self
                    .frontmatter
                    .len()
                    .checked_add(additional)
                    .ok_or_else(|| self.at_line("YAML frontmatter byte count overflow".into()))?;
                if observed > self.config.max_frontmatter_bytes {
                    return Err(self.at_line(format!(
                        "YAML frontmatter is at least {observed} bytes; limit is {}; rerun with --batch-raw-bytes {observed} or higher",
                        self.config.max_frontmatter_bytes
                    )));
                }
                self.frontmatter.push_str(line);
                self.frontmatter.push('\n');
                return Ok(None);
            }
            Block::Comment { .. } => {
                if line.contains("-->") {
                    self.block = Block::Body;
                }
                return Ok(None);
            }
            Block::FencedCode {
                marker,
                minimum_length,
                ..
            } => {
                if closes_fence(line.trim_start(), marker, minimum_length) {
                    self.block = Block::Body;
                }
                return Ok(None);
            }
            Block::DisplayMath { .. } => {
                if closes_display_math(line.trim_start()) {
                    self.block = Block::Body;
                }
                return Ok(None);
            }
            Block::Body => {}
        }

        if let Some(table) = &mut self.table
            && table.delimiter_pending
        {
            table.delimiter_pending = false;
            return Ok(None);
        }

        let mut content = line;
        let mut trimmed = content.trim_start();
        if trimmed.is_empty() {
            self.table = None;
            return Ok(self.close_paragraph());
        }

        if self.unmatched_close_at_end && !matches!(parse_div(trimmed), Some(DivLine::Close)) {
            return Err(self.at_line(
                "content follows an unmatched pandoc div close; only trailing closes can be recovered"
                    .to_owned(),
            ));
        }

        // Strip leading comments one at a time at the first `-->` so trailing prose or markup is still classified.
        while trimmed.starts_with("<!--") {
            let Some(end) = trimmed.find("-->") else {
                self.table = None;
                self.block = Block::Comment {
                    opened_at: self.line_number,
                };
                return Ok(None);
            };
            #[expect(
                clippy::string_slice,
                reason = "`end` is a char boundary and '-->' is 3 ASCII bytes"
            )]
            let tail = &trimmed[end + "-->".len()..];
            trimmed = tail.trim_start();
            if trimmed.is_empty() {
                self.table = None;
                return Ok(None);
            }
            content = trimmed;
        }

        let recovered;
        let (content, trimmed) = if self.config.recover_conversion_artifacts {
            recovered = recover_known_conversion_artifacts(content);
            let recovered_trimmed = recovered.trim_start();
            if recovered_trimmed.is_empty() {
                self.table = None;
                return Ok(None);
            }
            (recovered.as_str(), recovered_trimmed)
        } else {
            (content, trimmed)
        };

        if let Some(table) = &self.table
            && (!trimmed.contains('|') || (table.leading_pipe && !trimmed.starts_with('|')))
        {
            self.table = None;
        }

        if let Some(form) = raw_html_form(trimmed) {
            return Err(self.at_line(format!(
                "raw HTML `<{form}>` is not part of the Markdown corpus dialect; \
                 only `<!-- ... -->` comments are supported. For supported presentational HTML and <si ...> notation, rerun with --md-recover-conversion-artifacts; otherwise convert the HTML to Markdown"
            )));
        }

        if opens_display_math(trimmed) {
            self.table = None;
            if self.config.recover_conversion_artifacts && trimmed.trim_end() == "$$" {
                if self.complete_math_block()? {
                    return Ok(None);
                }
            } else {
                self.block = Block::DisplayMath {
                    opened_at: self.line_number,
                };
                return Ok(None);
            }
        }

        if let Some((marker, minimum_length)) = opens_fence(trimmed) {
            self.table = None;
            self.block = Block::FencedCode {
                marker,
                minimum_length,
                opened_at: self.line_number,
            };
            return Ok(None);
        }

        if let Some(div) = parse_div(trimmed) {
            self.table = None;
            match div {
                DivLine::Open(classes) => {
                    self.observe(&classes);
                    let metadata = metadata_from_json(
                        serde_json::json!({"classes":classes.iter().collect::<Vec<_>>()}),
                        "Markdown region",
                    )?;
                    let source_ordinal = self.next_division_id;
                    self.next_division_id = source_ordinal
                        .checked_add(1)
                        .ok_or_else(|| self.at_line("division ID overflow".into()))?;
                    let parent_source_ordinal = self.open_divs.last().map(|div| div.source_ordinal);
                    self.open_divs.push(OpenDiv {
                        opened_at: self.line_number,
                        source_ordinal,
                    });
                    self.pending.push_back(CorpusEvent::DivisionStart {
                        source_id: None,
                        source_ordinal,
                        kind: "region".into(),
                        parent_source_ordinal,
                        metadata,
                    });
                    self.stacks.open_div(classes);
                }
                DivLine::Close => {
                    if !self.stacks.close_div() {
                        if self.config.recover_conversion_artifacts {
                            self.unmatched_close_at_end = true;
                        } else {
                            return Err(self.at_line(
                                "pandoc div fence closes a div that was never opened; if this is an extra trailing close, rerun with --md-recover-conversion-artifacts; otherwise correct the div fences".to_owned(),
                            ));
                        }
                    }
                    if let Some(OpenDiv { source_ordinal, .. }) = self.open_divs.pop() {
                        self.pending
                            .push_back(CorpusEvent::DivisionEnd { source_ordinal });
                    }
                }
                DivLine::Malformed => {
                    return Err(self.at_line(
                        "colon fence is neither `:::+ {.class}` nor a bare closing fence"
                            .to_owned(),
                    ));
                }
            }
            return Ok(None);
        }

        // Filter self-labels before pushing so they do not propagate to following sentences.
        if let Some((level, classes)) = parse_heading(trimmed) {
            self.table = None;
            self.observe(&classes);
            let introduces = classes
                .difference(&self.config.self_labels)
                .cloned()
                .collect();
            self.stacks.push_heading(level, introduces);
            #[expect(
                clippy::string_slice,
                reason = "`level` counts leading ASCII '#' bytes of `trimmed`"
            )]
            let text = inline_text(&strip_attribute_spans(trimmed[level..].trim_start()))
                .trim()
                .to_owned();
            return Ok(Some(CorpusEvent::Heading {
                level: level as u8,
                text,
                classes: classes.into_iter().collect(),
            }));
        }

        let mut table_header = false;
        if self.table.is_none() && content.contains('|') {
            let next = match &mut self.replay {
                Some(lines) => lines.peek(),
                None => self.lines.peek(),
            };
            self.table = next
                .and_then(|line| line.as_ref().ok())
                .and_then(|delimiter| {
                    let mut delimiter = delimiter.trim_start();
                    while delimiter.starts_with("<!--") {
                        delimiter = delimiter.split_once("-->")?.1.trim_start();
                    }
                    let delimiter = if self.config.recover_conversion_artifacts {
                        recover_known_conversion_artifacts(delimiter)
                    } else {
                        delimiter.to_owned()
                    };
                    PipeTable::new(content, &delimiter)
                });
            table_header = self.table.is_some();
        }
        let mut table_sections;
        let sections = if self.table.is_some() {
            table_sections = self.stacks.active().clone();
            table_sections.insert("table".to_owned());
            self.observe(&table_sections);
            &table_sections
        } else {
            self.stacks.active()
        };
        if !self.config.policy.admits(sections) {
            return Ok(None);
        }

        let sentence = match &self.table {
            Some(table) => table.text((!table_header).then_some(content)),
            None => inline_text(&strip_attribute_spans(content)),
        };
        let event = CorpusEvent::Sentence {
            text: sentence,
            words: None,
            document_relations: None,
            enhanced_graph: None,
            active_labels: sections.iter().cloned().collect(),
            metadata: Box::new([]),
        };
        if !self.paragraph_open {
            self.paragraph_open = true;
            self.pending.push_back(CorpusEvent::ParagraphStart {
                metadata: Box::new([]),
            });
        }
        Ok(Some(event))
    }

    fn start_document(&mut self, metadata: super::structured::Metadata) -> CorpusEvent {
        self.document_started = true;
        CorpusEvent::DocumentStart {
            source_name: self.source_name.clone(),
            metadata,
        }
    }

    fn close_paragraph(&mut self) -> Option<CorpusEvent> {
        if self.paragraph_open {
            self.paragraph_open = false;
            Some(CorpusEvent::ParagraphEnd)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod reader_tag_tests {
    use super::*;
    use proptest::prelude::*;

    fn labels(spec: &str) -> BTreeSet<String> {
        SectionPolicy::parse_labels(spec)
    }

    fn default_self_labels() -> BTreeSet<String> {
        labels(DEFAULT_SELF_LABELS)
    }

    fn raw_labels<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn strict_tag(policy: SectionPolicy, self_labels: BTreeSet<String>) -> u64 {
        let options = MarkdownReaderConfig::with_self_labels(policy, self_labels);
        assert!(
            !options.recover_conversion_artifacts,
            "strict_tag must describe a strict read"
        );
        options.reader_tag()
    }

    fn recovering_tag(policy: SectionPolicy, self_labels: BTreeSet<String>) -> u64 {
        MarkdownReaderConfig::with_self_labels(policy, self_labels)
            .recover_conversion_artifacts()
            .reader_tag()
    }

    fn reference_encode_labels(encoded: &mut Vec<u8>, labels: &BTreeSet<String>) {
        encoded.extend_from_slice(&(labels.len() as u64).to_le_bytes());
        for label in labels {
            encoded.extend_from_slice(&(label.len() as u64).to_le_bytes());
            encoded.extend_from_slice(label.as_bytes());
        }
    }

    fn reference_tag(
        include: Option<&BTreeSet<String>>,
        exclude: &BTreeSet<String>,
        self_labels: &BTreeSet<String>,
        recovery: bool,
    ) -> u64 {
        let mut encoded = b"lingrep-core/markdown-reader-tag".to_vec();
        encoded.extend_from_slice(&13u32.to_le_bytes());
        encoded.push(u8::from(recovery));
        match include {
            None => encoded.push(0),
            Some(labels) => {
                encoded.push(1);
                reference_encode_labels(&mut encoded, labels);
            }
        }
        reference_encode_labels(&mut encoded, exclude);
        reference_encode_labels(&mut encoded, self_labels);
        match xxh3_64(&encoded) {
            0 => 1,
            tag => tag,
        }
    }

    fn bounded_label_set() -> impl Strategy<Value = BTreeSet<String>> {
        proptest::collection::btree_set(
            prop::sample::select(vec![
                String::new(),
                "a".to_owned(),
                "ab".to_owned(),
                "bc".to_owned(),
                "title".to_owned(),
                "references".to_owned(),
                "]\nself=[".to_owned(),
                "]\nexclude=[".to_owned(),
            ]),
            0..4,
        )
    }

    #[test]
    fn semantic_reader_fields_have_distinct_tags_in_named_bounded_examples() {
        let baseline = strict_tag(
            SectionPolicy::new(None, labels("references")),
            labels("title"),
        );
        let variants = [
            recovering_tag(
                SectionPolicy::new(None, labels("references")),
                labels("title"),
            ),
            strict_tag(
                SectionPolicy::new(Some(labels("methods")), labels("references")),
                labels("title"),
            ),
            strict_tag(SectionPolicy::new(None, labels("caption")), labels("title")),
            strict_tag(
                SectionPolicy::new(None, labels("references")),
                labels("subtitle"),
            ),
        ];
        for variant in variants {
            assert_ne!(baseline, variant);
        }
        assert_ne!(baseline, 0, "zero is reserved for untagged caches");
    }

    #[test]
    fn default_strict_and_recovering_readers_remain_distinct_nonzero() {
        let strict = strict_tag(SectionPolicy::default(), default_self_labels());
        let recovering = recovering_tag(SectionPolicy::default(), default_self_labels());
        assert_ne!(strict, 0);
        assert_ne!(recovering, 0);
        assert_ne!(strict, recovering);
    }

    #[test]
    fn canonical_encoding_resists_historical_separator_forgeries() {
        let pairs = [
            (
                strict_tag(
                    SectionPolicy::new(None, raw_labels(["ab"])),
                    raw_labels(["c"]),
                ),
                strict_tag(
                    SectionPolicy::new(None, raw_labels(["a"])),
                    raw_labels(["bc"]),
                ),
            ),
            (
                strict_tag(
                    SectionPolicy::new(None, raw_labels(["a", "bc"])),
                    default_self_labels(),
                ),
                strict_tag(
                    SectionPolicy::new(None, raw_labels(["ab", "c"])),
                    default_self_labels(),
                ),
            ),
            (
                strict_tag(
                    SectionPolicy::new(None, raw_labels(["a"])),
                    raw_labels(["b]\nself=[c"]),
                ),
                strict_tag(
                    SectionPolicy::new(None, raw_labels(["a]\nself=[b"])),
                    raw_labels(["c"]),
                ),
            ),
            (
                strict_tag(
                    SectionPolicy::new(Some(raw_labels(["x]\nexclude=[y"])), BTreeSet::new()),
                    default_self_labels(),
                ),
                strict_tag(
                    SectionPolicy::new(Some(raw_labels(["x"])), raw_labels(["y]\nexclude=["])),
                    default_self_labels(),
                ),
            ),
        ];
        for (left, right) in pairs {
            assert_ne!(left, right);
        }
    }

    #[test]
    fn option_and_policy_fields_have_distinct_tags_in_named_bounded_examples() {
        let self_labels = default_self_labels();
        let admit_all = strict_tag(
            SectionPolicy::new(None, BTreeSet::new()),
            self_labels.clone(),
        );
        let admit_none = strict_tag(
            SectionPolicy::new(Some(BTreeSet::new()), BTreeSet::new()),
            self_labels.clone(),
        );
        assert_ne!(admit_all, admit_none);

        let include_side = strict_tag(
            SectionPolicy::new(Some(labels("references")), BTreeSet::new()),
            self_labels.clone(),
        );
        let exclude_side = strict_tag(SectionPolicy::new(None, labels("references")), self_labels);
        assert_ne!(include_side, exclude_side);
    }

    #[test]
    fn the_frontmatter_resource_bound_is_not_part_of_semantic_reader_identity() {
        let default = MarkdownReaderConfig::new(SectionPolicy::default()).reader_tag();
        let tighter = MarkdownReaderConfig::new(SectionPolicy::default())
            .with_max_frontmatter_bytes(DEFAULT_MAX_FRONTMATTER_BYTES - 1)
            .reader_tag();

        assert_ne!(default, 0);
        assert_ne!(tighter, 0);
        assert_eq!(default, tighter);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn bounded_reader_tags_match_the_canonical_encoding(
            include in prop_oneof![Just(None), bounded_label_set().prop_map(Some)],
            exclude in bounded_label_set(),
            self_labels in bounded_label_set(),
            recovery in any::<bool>(),
            max_frontmatter_bytes in 0usize..(DEFAULT_MAX_FRONTMATTER_BYTES * 2),
        ) {
            let policy = SectionPolicy::new(include.clone(), exclude.clone());
            let mut config = MarkdownReaderConfig::with_self_labels(policy, self_labels.clone())
                .with_max_frontmatter_bytes(max_frontmatter_bytes);
            if recovery {
                config = config.recover_conversion_artifacts();
            }
            prop_assert_eq!(
                config.reader_tag(),
                reference_tag(include.as_ref(), &exclude, &self_labels, recovery)
            );
            prop_assert_ne!(config.reader_tag(), 0);
        }
    }
}

#[cfg(test)]
mod primitive_tests {
    use super::*;

    fn labels(spec: &str) -> BTreeSet<String> {
        spec.split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn parse_classes_reads_dot_prefixed_names_including_underscores() {
        assert_eq!(
            parse_classes("{.literature_review}"),
            labels("literature_review")
        );
        assert_eq!(
            parse_classes("{.literature_review .methods}"),
            labels("literature_review,methods")
        );
        assert_eq!(parse_classes("no attributes here"), labels(""));
    }

    #[test]
    fn attribute_span_stripping_table() {
        let cases = [
            ("見出し {.methods}", "見出し "),
            ("x {.a .b} y", "x  y"),
            ("値は {ij} です", "値は {ij} です"),
            ("{T \\to \\infty}", "{T \\to \\infty}"),
        ];
        for (input, expected) in cases {
            assert_eq!(strip_attribute_spans(input), expected, "{input:?}");
        }
    }

    #[test]
    fn div_line_classification_table() {
        let cases = [
            ("::::: {.author}", Some(DivLine::Open(labels("author")))),
            ("::: {.a .b}", Some(DivLine::Open(labels("a,b")))),
            (":::::", Some(DivLine::Close)),
            ("::", None),
            ("普通の文です。", None),
            ("::: nonsense", Some(DivLine::Malformed)),
            ("::: {#id}", Some(DivLine::Malformed)),
            ("::: {.a} trailing", Some(DivLine::Malformed)),
        ];
        for (input, expected) in cases {
            assert_eq!(parse_div(input), expected, "{input:?}");
        }
    }

    #[test]
    fn a_div_fence_with_several_attribute_spans_is_malformed_not_half_read() {
        assert!(matches!(
            parse_div("::: {.a} {.b}"),
            Some(DivLine::Malformed)
        ));

        assert!(matches!(parse_div("::: {.a}"), Some(DivLine::Open(_))));
        assert!(matches!(parse_div("::: {.a .b}"), Some(DivLine::Open(_))));

        assert!(matches!(parse_div("::: x{.a}"), Some(DivLine::Malformed)));

        assert!(matches!(
            parse_div("::: {.a name=\"x}y\"}"),
            Some(DivLine::Malformed)
        ));
    }

    #[test]
    fn parse_heading_reads_level_and_classes() {
        assert_eq!(
            parse_heading("## 2. 方法 {.methods}"),
            Some((2, labels("methods")))
        );
        assert_eq!(parse_heading("### (1) 課題"), Some((3, labels(""))));
        assert_eq!(parse_heading("#hashtag"), None);
        assert_eq!(parse_heading("####### too deep"), None);
    }

    #[test]
    fn raw_html_classification_table() {
        let cases = [
            ("<div class=\"x\">", Some("div")),
            ("</div>", Some("div")),
            ("<br/>", Some("br")),
            ("<!DOCTYPE html>", Some("!DOCTYPE")),
            ("<?xml version=\"1.0\"?>", Some("?")),
            ("<![CDATA[x]]>", Some("![CDATA[")),
            ("<!-- TABLE REMOVED START -->", None),
            ("<https://example.com/a>", None),
            ("<user@example.com>", None),
            ("普通の文です。", None),
            ("5 < 6 です", None),
        ];
        for (input, expected) in cases {
            assert_eq!(raw_html_form(input), expected, "{input:?}");
        }
    }

    #[test]
    fn inline_text_joins_events_into_one_unit() {
        assert_eq!(
            inline_text("これは**強調**された文です。"),
            "これは強調された文です。"
        );
        assert_eq!(
            inline_text("次の行は[リンク](http://x)を含む文です。"),
            "次の行はリンクを含む文です。"
        );
    }

    #[test]
    fn fence_predicate_table_and_indentation_invariant() {
        let open_cases = [
            ("```rust", Some(('`', 3))),
            ("~~~~", Some(('~', 4))),
            ("``", None),
            ("普通の文", None),
        ];
        for (input, expected) in open_cases {
            assert_eq!(opens_fence(input), expected, "{input:?}");
        }
        let close_cases = [
            ("```", true),
            ("```   ", true),
            ("~~~", false),
            ("``` x", false),
            ("``", false),
        ];
        for (input, expected) in close_cases {
            assert_eq!(closes_fence(input, '`', 3), expected, "{input:?}");
        }

        for indentation in ["", " ", "   ", "        "] {
            let fence = format!("{indentation}```");
            let trimmed = fence.trim_start();
            assert_eq!(opens_fence(trimmed), Some(('`', 3)), "{fence:?}");
            assert!(closes_fence(trimmed, '`', 3), "{fence:?}");
        }
    }
}

#[cfg(test)]
mod stack_tests {
    use super::*;
    use proptest::prelude::*;

    fn labels(spec: &str) -> BTreeSet<String> {
        spec.split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn closing_a_div_keeps_a_label_an_enclosing_div_still_carries() {
        let mut stacks = LabelStacks::default();
        stacks.open_div(labels("figure"));
        stacks.open_div(labels("caption,figure"));
        assert_eq!(*stacks.active(), labels("caption,figure"));
        assert!(stacks.close_div());
        assert_eq!(*stacks.active(), labels("figure"));
    }

    #[test]
    fn an_unmatched_close_is_reported_not_ignored() {
        let mut stacks = LabelStacks::default();
        assert!(!stacks.close_div(), "an unmatched close must be reportable");
    }

    #[test]
    fn classless_subheadings_inherit_the_nearest_labeled_ancestor() {
        let mut stacks = LabelStacks::default();
        stacks.push_heading(2, labels("methods"));
        stacks.push_heading(3, labels(""));
        assert_eq!(*stacks.active(), labels("methods"));
    }

    #[test]
    fn a_level_one_title_does_not_label_the_whole_document() {
        let mut stacks = LabelStacks::default();
        stacks.push_heading(1, labels("title"));
        assert_eq!(*stacks.active(), labels("title"));
        stacks.push_heading(2, labels("introduction"));
        assert_eq!(*stacks.active(), labels("introduction"));
    }

    fn labels_from_mask(mask: u8) -> BTreeSet<String> {
        ["caption", "figure", "results"]
            .into_iter()
            .enumerate()
            .filter(|(index, _)| mask & (1 << index) != 0)
            .map(|(_, label)| label.to_owned())
            .collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn label_stacks_match_a_reference_model(
            operations in proptest::collection::vec((0u8..3, 1usize..7, 0u8..8), 0..48),
        ) {
            let mut actual = LabelStacks::default();
            let mut divs: Vec<BTreeSet<String>> = Vec::new();
            let mut headings: Vec<(usize, BTreeSet<String>)> = Vec::new();

            for (operation, level, mask) in operations {
                let classes = labels_from_mask(mask);
                match operation {
                    0 => {
                        actual.open_div(classes.clone());
                        divs.push(classes);
                    }
                    1 => {
                        prop_assert_eq!(actual.close_div(), divs.pop().is_some());
                    }
                    _ => {
                        actual.push_heading(level, classes.clone());
                        while headings.last().is_some_and(|(existing, _)| *existing >= level) {
                            headings.pop();
                        }
                        headings.push((level, classes));
                    }
                }

                let mut expected: BTreeSet<String> = divs.iter().flatten().cloned().collect();
                if let Some((_, classes)) = headings.iter().rev().find(|(_, set)| !set.is_empty()) {
                    expected.extend(classes.iter().cloned());
                }
                prop_assert_eq!(actual.active(), &expected);
                prop_assert_eq!(actual.open_div_count(), divs.len());
            }
        }
    }
}

#[cfg(test)]
mod reader_tests {
    use super::*;
    use std::io::{BufReader, Cursor, Read};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn permissive() -> SectionPolicy {
        SectionPolicy::new(None, BTreeSet::new())
    }

    fn read(markdown: &str, policy: SectionPolicy) -> io::Result<Vec<String>> {
        read_markdown_dialect(
            BufReader::new(Cursor::new(markdown.to_owned())),
            MarkdownReaderConfig::new(policy),
            MarkdownDiagnostics::default(),
        )
        .collect()
    }

    fn read_all(markdown: &str, policy: SectionPolicy) -> Vec<String> {
        read(markdown, policy).expect("dialect read")
    }

    fn read_recovering(markdown: &str) -> Vec<String> {
        read_markdown_dialect(
            BufReader::new(Cursor::new(markdown.to_owned())),
            MarkdownReaderConfig::new(permissive()).recover_conversion_artifacts(),
            MarkdownDiagnostics::default(),
        )
        .collect::<io::Result<Vec<_>>>()
        .expect("dialect read")
    }

    #[test]
    fn sentence_lines_pair_each_admitted_sentence_with_its_source_line() {
        let markdown = "---\ntitle: t\n---\n# 見出し {.intro}\n\n一文目。\n二文目。\n\n```\ncode\n```\n::: {.note}\n<!-- c --> 三文目。\n:::\n\n   \n四文目。\n";
        let lines = read_markdown_sentence_lines(
            Cursor::new(markdown.to_owned()),
            MarkdownReaderConfig::new(permissive()),
        )
        .expect("dialect read");
        let found: Vec<(usize, &str)> = lines
            .iter()
            .map(|sentence| (sentence.line, sentence.text.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                (6, "一文目。"),
                (7, "二文目。"),
                (13, "三文目。"),
                (17, "四文目。")
            ]
        );
        let texts: Vec<String> = lines.into_iter().map(|sentence| sentence.text).collect();
        assert_eq!(texts, read_all(markdown, permissive()));
    }

    #[test]
    fn recovery_normalizes_the_comment_tail_and_not_the_raw_line() {
        assert_eq!(
            read_recovering("<!-- FIGURE REMOVED --> <sup>1</sup> 本文です。\n"),
            ["1 本文です。"]
        );
    }

    #[test]
    fn a_comment_tail_that_recovery_empties_is_not_emitted() {
        assert_eq!(read_recovering("<!-- c --> <br>\n"), Vec::<String>::new());
    }

    #[test]
    fn frontmatter_never_reaches_the_corpus() {
        let markdown = "---\ntitle: SECRET TITLE\nauthor: SECRET AUTHOR\n---\n\n本文です。\n";
        assert_eq!(read_all(markdown, permissive()), ["本文です。"]);
    }

    #[test]
    fn duplicate_frontmatter_keys_are_rejected() {
        let error = read(
            "---\ntitle: first\ntitle: second\n---\n本文です。\n",
            permissive(),
        )
        .expect_err("duplicate YAML metadata key");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error.to_string().to_lowercase().contains("duplicate"),
            "{error}"
        );
    }

    #[test]
    fn a_body_thematic_break_is_not_frontmatter() {
        let markdown = "本文です。\n\n---\n\n続きです。\n";
        assert_eq!(
            read_all(markdown, permissive()),
            ["本文です。", "続きです。"]
        );
    }

    #[test]
    fn pipe_tables_follow_the_table_section_policy() {
        let input = "前文。\n| 区分 | 数 |\n| :--- | ---: |\n| 甲 | 2 |\n後文。\n";
        assert_eq!(
            read_all(input, SectionPolicy::default()),
            ["前文。", "後文。"]
        );
        assert_eq!(
            read_all(input, permissive()),
            ["前文。", "区分 数", "甲 2", "後文。"]
        );
    }

    #[test]
    fn table_cells_preserve_inline_text_and_source_lines() {
        let input = "a | b\n--- | ---\n**甲** {.label} | 乙\\|丙 | 余分\n\n普通の | 文。\n";
        let found = read_markdown_sentence_lines(
            Cursor::new(input),
            MarkdownReaderConfig::new(permissive()),
        )
        .unwrap();
        let rows = found
            .iter()
            .map(|line| (line.line, line.text.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [(1, "a b"), (3, "甲 乙|丙 余分"), (5, "普通の | 文。")]
        );
    }

    #[hegel::test(test_cases = 100, derandomize = true)]
    fn normalized_table_rows_follow_the_section_policy(tc: hegel::TestCase) {
        use hegel::generators as g;
        let recovering = tc.draw(g::booleans());
        let include = tc.draw(g::booleans());
        let prefix = if recovering {
            tc.draw(g::sampled_from(vec![
                "",
                "<!-- note --> ",
                "<p>",
                "<center>",
            ]))
        } else {
            tc.draw(g::sampled_from(vec![
                "",
                "<!-- note --> ",
                "<!-- a --><!-- b --> ",
            ]))
        };
        let mut values = tc.draw(g::vecs(g::integers::<u64>()));
        values.truncate(16);
        let mut input = format!("{prefix}| a | b |\n{prefix}| --- | --- |\n");
        let mut expected = if include {
            vec!["a b".to_owned()]
        } else {
            Vec::new()
        };
        for value in values {
            input.push_str(&format!("{prefix}| {value} | 文 |\n"));
            if include {
                expected.push(format!("{value} 文"));
            }
        }
        let mut config = MarkdownReaderConfig::new(if include {
            permissive()
        } else {
            SectionPolicy::default()
        });
        if recovering {
            config = config.recover_conversion_artifacts();
        }
        let found =
            read_markdown_dialect(Cursor::new(input), config, MarkdownDiagnostics::default())
                .collect::<io::Result<Vec<_>>>()
                .unwrap();
        assert_eq!(found, expected);
    }

    #[test]
    fn excluded_tables_preserve_structural_errors() {
        for (tail, error) in [
            ("::: bad\n", "colon fence"),
            ("```\n", "unclosed code fence"),
            (":::\n", "never opened"),
            ("<p>|x|\n", "raw HTML"),
        ] {
            let input = format!("| a | b |\n| --- | --- |\n{tail}");
            assert!(
                read(&input, SectionPolicy::default())
                    .unwrap_err()
                    .to_string()
                    .contains(error)
            );
        }
    }

    #[test]
    fn nested_list_markers_do_not_enter_sentence_text() {
        for marker in ["*", "-", "+", "1.", "2)"] {
            for indent in ["", "  ", "    ", "\t"] {
                let input = format!("* 親。\n{indent}{marker} **子**。\n");
                assert_eq!(
                    read_all(&input, permissive()),
                    ["親。", "子。"],
                    "{input:?}"
                );
            }
        }
    }

    #[test]
    fn display_math_with_content_on_delimiter_lines_does_not_enter_prose_or_divisions() {
        for input in [
            "$$ x=1\nx=2 $$\n本文。\n",
            "$$ x=1\n::: {.note}\nx=2 $$\n本文。\n",
        ] {
            assert_eq!(read_all(input, permissive()), ["本文。"]);
            assert_eq!(read_recovering(input), ["本文。"]);
        }
    }

    #[test]
    fn marked_math_is_omitted_without_joining_prose() {
        let input = "前$x^2$後。\n$x$\n$$x=1$$\n値は {ij} です。\n価格は\\$5です。\n金額は$5です。\n前`$x$`後。\n";
        assert_eq!(
            read_all(input, permissive()),
            [
                "前 後。",
                "値は {ij} です。",
                "価格は$5です。",
                "金額は$5です。",
                "前後。"
            ]
        );
    }

    #[test]
    fn dollar_amounts_remain_text_in_strict_and_recovery_modes() {
        let input = "価格は$5から$10です。\n";
        assert_eq!(read_all(input, permissive()), ["価格は$5から$10です。"]);
        assert_eq!(read_recovering(input), ["価格は$5から$10です。"]);
    }

    #[hegel::test(test_cases = 100, derandomize = true)]
    fn a_dollar_followed_by_an_ascii_digit_does_not_close_inline_math(tc: hegel::TestCase) {
        use hegel::generators as g;
        let recovering = tc.draw(g::booleans());
        let body = tc.draw(g::sampled_from(vec!["x", "5から", "x^2", "T \\to \\infty"]));
        let follower = tc.draw(g::sampled_from(vec!["0", "1", "9", "a", "。", " ", "後"]));
        let input = format!("前${body}${follower}後。\n");
        let expected = if follower.starts_with(|c: char| c.is_ascii_digit()) {
            input.trim_end().to_owned()
        } else {
            format!("前 {follower}後。")
        };
        let read = if recovering {
            read_recovering(&input)
        } else {
            read_all(&input, permissive())
        };
        assert_eq!(read, [expected]);
    }

    #[test]
    fn display_math_blocks_do_not_admit_their_source() {
        let input = "前文。\n$$\nx = 1\n# not a heading\n::: not a div\n$$\n後文。\n";
        assert_eq!(read_all(input, permissive()), ["前文。", "後文。"]);
        assert_eq!(read_recovering(input), ["前文。", "後文。"]);
    }

    #[test]
    fn display_math_preserves_source_lines_and_rejects_an_unclosed_block() {
        let found = read_markdown_sentence_lines(
            Cursor::new("前文。\n$$\nx=1\n$$\n後文。\n"),
            MarkdownReaderConfig::new(permissive()),
        )
        .unwrap();
        assert_eq!(
            found
                .iter()
                .map(|line| (line.line, line.text.as_str()))
                .collect::<Vec<_>>(),
            [(1, "前文。"), (5, "後文。")]
        );
        assert!(
            read("$$\nx=1\n", permissive())
                .unwrap_err()
                .to_string()
                .contains("unclosed display math")
        );
    }

    #[test]
    fn unmatched_display_math_recovers_literal_text_and_source_lines() {
        for (input, expected) in [
            ("$$\n本文。\n", vec![(1, "$$"), (2, "本文。")]),
            ("前文。\n$$\n", vec![(1, "前文。"), (2, "$$")]),
            (
                "$$\n::: {.note}\n注。\n:::\n本文。\n",
                vec![(1, "$$"), (3, "注。"), (5, "本文。")],
            ),
            (
                "$$\na | b\n--- | ---\n1 | 2\n本文。\n",
                vec![(1, "$$"), (2, "a b"), (4, "1 2"), (5, "本文。")],
            ),
            (
                "$$\nx=1\n$$\n前文。\n$$\n後文。\n",
                vec![(4, "前文。"), (5, "$$"), (6, "後文。")],
            ),
        ] {
            assert!(read(input, permissive()).is_err(), "strict: {input}");
            let found = read_markdown_sentence_lines(
                Cursor::new(input),
                MarkdownReaderConfig::new(permissive()).recover_conversion_artifacts(),
            )
            .unwrap();
            assert_eq!(
                found
                    .iter()
                    .map(|line| (line.line, line.text.as_str()))
                    .collect::<Vec<_>>(),
                expected,
                "{input}"
            );
        }
    }

    #[test]
    fn significance_marks_are_recovered_only_with_the_recovery_flag() {
        let input = "*注) ***p<.001, **:p<.01, *:p<.05. VIF はすべて2未満.*\n";
        assert_eq!(
            read_all(input, permissive()),
            ["*注) ***p<.001, **:p<.01, :p<.05. VIF はすべて2未満."]
        );
        assert_eq!(
            read_recovering(input),
            ["注) ***p<.001, **:p<.01, *:p<.05. VIF はすべて2未満."]
        );
    }

    #[test]
    fn recovery_preserves_escaped_marks_and_ordinary_emphasis() {
        assert_eq!(
            read_recovering("注) \\*:p<.05。 **強調**と*pH*。\n"),
            ["注) *:p<.05。 強調とpH。"]
        );
    }

    #[hegel::test(test_cases = 100, derandomize = true)]
    fn recovery_retains_significance_runs_before_comparisons(tc: hegel::TestCase) {
        use hegel::generators as g;
        let count = tc.draw(g::integers::<usize>()).min(1024);
        let mark = "*".repeat(count);
        let separator = tc.draw(g::sampled_from(vec!["", ":", " : "]));
        let comparison = tc.draw(g::sampled_from(vec!["<", ">", "="]));
        let name = tc.draw(g::sampled_from(vec!["p", "P"]));
        let number = tc.draw(g::integers::<u64>());
        let content = format!("注) {mark}{separator}{name}{comparison}{number}.");
        assert_eq!(read_recovering(&format!("*{content}*\n")), [content]);
    }

    #[test]
    fn recovery_reads_emphasised_p_values_as_emphasis() {
        for (input, expected) in [
            ("**p < 0.05** で有意。\n", "p < 0.05 で有意。"),
            ("*p<.05*\n", "p<.05"),
        ] {
            assert_eq!(read_all(input, permissive()), [expected]);
            assert_eq!(read_recovering(input), [expected]);
        }
    }

    #[hegel::test(test_cases = 100, derandomize = true)]
    fn recovery_and_strict_produce_identical_text_for_emphasised_p_values(tc: hegel::TestCase) {
        use hegel::generators as g;
        let mark = "*".repeat(tc.draw(g::integers::<usize>().min_value(1).max_value(3)));
        let name = tc.draw(g::sampled_from(vec!["p", "P"]));
        let space = tc.draw(g::sampled_from(vec!["", " "]));
        let comparison = tc.draw(g::sampled_from(vec!["<", ">", "="]));
        let value = tc.draw(g::sampled_from(vec!["0.05", ".05", "0.001", "1"]));
        let tail = tc.draw(g::sampled_from(vec!["", " で有意。", "であった。"]));
        let input = format!("前{mark}{name}{space}{comparison}{space}{value}{mark}{tail}\n");
        let strict = read_all(&input, permissive());
        assert_eq!(read_recovering(&input), strict);
        assert_eq!(
            strict,
            [format!("前{name}{space}{comparison}{space}{value}{tail}")]
        );
    }

    #[hegel::test(test_cases = 100, derandomize = true)]
    fn recovery_retains_escaped_significance_runs(tc: hegel::TestCase) {
        use hegel::generators as g;
        let count = usize::from(tc.draw(g::integers::<u8>())) + 1;
        let escapes = tc.draw(g::sampled_from(vec![0usize, 1, 2, 3, 4]));
        let mark = "*".repeat(count);
        let input = format!("*注) {}{mark}:p<.05.*\n", "\\".repeat(escapes));
        let expected = format!("注) {}{mark}:p<.05.", "\\".repeat(escapes / 2));
        assert_eq!(read_recovering(&input), [expected]);
    }

    #[test]
    fn significance_recovery_preserves_autolink_text() {
        for (input, expected) in [
            ("<https://example.org/*p=1>\n", "https://example.org/*p=1"),
            ("<a*p=1@example.org>\n", "a*p=1@example.org"),
            ("[ラベル](https://example.org/*p=1)\n", "ラベル"),
        ] {
            assert_eq!(read_recovering(input), [expected]);
        }
    }

    #[hegel::test(test_cases = 100, derandomize = true)]
    fn recovery_retains_autolink_comparisons(tc: hegel::TestCase) {
        use hegel::generators as g;
        let stars = "*".repeat(usize::from(tc.draw(g::integers::<u8>())));
        let number = tc.draw(g::integers::<u64>());
        let url = format!("https://example.org/{stars}p={number}");
        assert_eq!(read_recovering(&format!("<{url}>\n")), [url]);
    }

    #[test]
    fn inline_markup_does_not_shatter_a_sentence() {
        let markdown = "これは**強調**された文です。\n次の行は[リンク](http://x)を含む文です。\n";
        assert_eq!(
            read_all(markdown, permissive()),
            ["これは強調された文です。", "次の行はリンクを含む文です。"]
        );
    }

    #[test]
    fn pandoc_structure_never_reaches_the_corpus() {
        let markdown = "::: {.abstract}\n要旨です。\n:::\n\n## 2. 方法 {.methods}\n\n本文です。\n";
        assert_eq!(
            read_all(markdown, permissive()),
            ["要旨です。", "本文です。"]
        );
    }

    #[test]
    fn latex_braces_survive() {
        let markdown = "極限は {T \\to \\infty} です。\n";
        assert_eq!(
            read_all(markdown, permissive()),
            ["極限は {T \\to \\infty} です。"]
        );
    }

    #[test]
    fn comments_are_skipped_including_multiline() {
        let markdown = "前です。\n<!-- TABLE REMOVED START -->\n<!--\nhidden\n-->\n後です。\n";
        assert_eq!(read_all(markdown, permissive()), ["前です。", "後です。"]);
    }

    #[test]
    fn prose_after_a_closing_comment_is_not_dropped() {
        let markdown = "<!-- TABLE REMOVED --> 本文です。\n";
        assert_eq!(read_all(markdown, permissive()), ["本文です。"]);
    }

    #[test]
    fn a_comment_tail_is_classified_not_emitted_blind() {
        let fence = "<!-- x --> ::: {.abstract}\n要旨です。\n:::\n";
        assert_eq!(read_all(fence, permissive()), ["要旨です。"]);

        let heading = "<!-- x --> ## 2. 方法 {.methods}\n本文です。\n";
        assert_eq!(read_all(heading, permissive()), ["本文です。"]);
    }

    #[test]
    fn raw_html_in_a_comment_tail_is_still_an_error() {
        let markdown = "<!-- x --> <div class=\"y\">\n";
        let error = read(markdown, permissive()).expect_err("raw HTML in a comment tail");
        assert!(
            error.to_string().contains("raw HTML"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn a_line_that_closes_and_reopens_a_comment_stays_open() {
        let markdown = "前です。\n<!-- a --> <!-- b\nhidden\n-->\n後です。\n";
        assert_eq!(read_all(markdown, permissive()), ["前です。", "後です。"]);
    }

    #[test]
    fn a_comment_ends_at_its_first_close_not_its_last() {
        let between = "<!-- a --> 本文です。 <!-- b -->\n";
        assert_eq!(read_all(between, permissive()), ["本文です。 "]);

        let chained = "<!-- a --> <!-- b --> 本文です。\n";
        assert_eq!(read_all(chained, permissive()), ["本文です。"]);
    }

    #[test]
    fn fenced_code_is_skipped() {
        let markdown = "前です。\n\n```rust\nlet hidden = 1;\n```\n\n後です。\n";
        assert_eq!(read_all(markdown, permissive()), ["前です。", "後です。"]);
    }

    #[test]
    fn a_fence_indented_within_the_limit_still_opens_and_closes() {
        let markdown = "前です。\n\n   ```rust\nlet hidden = 1;\n   ```\n\n後です。\n";
        assert_eq!(read_all(markdown, permissive()), ["前です。", "後です。"]);
    }

    #[test]
    fn an_over_indented_fence_still_closes() {
        let markdown = "前です。\n\n        ```\nlet hidden = 1;\n        ```\n\n後です。\n";
        assert_eq!(read_all(markdown, permissive()), ["前です。", "後です。"]);
    }

    #[test]
    fn a_fence_closes_however_the_two_sides_are_indented() {
        let markdown = "前です。\n\n        ```\nlet hidden = 1;\n```\n\n後です。\n";
        assert_eq!(read_all(markdown, permissive()), ["前です。", "後です。"]);
    }

    #[test]
    fn the_policy_selects_by_active_label() {
        let markdown =
            "## 参考文献 {.references}\n\n書誌です。\n\n## 方法 {.methods}\n\n本文です。\n";
        let policy = SectionPolicy::new(None, SectionPolicy::parse_labels("references"));
        assert_eq!(read_all(markdown, policy), ["本文です。"]);
    }

    #[test]
    fn observed_labels_record_what_the_input_carried() {
        let markdown = "## 方法 {.methods}\n\n本文です。\n\n::: {.caption}\n図です。\n:::\n";
        let config = MarkdownReaderConfig::new(permissive());
        let diagnostics = MarkdownDiagnostics::default();
        read_markdown_dialect(
            BufReader::new(Cursor::new(markdown.to_owned())),
            config,
            diagnostics.clone(),
        )
        .collect::<io::Result<Vec<_>>>()
        .expect("read");

        let seen = diagnostics.observed_labels();
        assert!(seen.contains("methods"));
        assert!(seen.contains("caption"));
    }

    #[test]
    fn raw_html_blocks_are_a_loud_error() {
        let error = read("前です。\n<div>\nhidden\n</div>\n", permissive())
            .expect_err("raw HTML must be rejected");
        assert!(
            error
                .to_string()
                .contains("--md-recover-conversion-artifacts"),
            "{error}"
        );
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("div"), "{error}");
        assert!(error.to_string().contains("line 2"), "{error}");
    }

    #[test]
    fn a_doctype_is_a_loud_error_too() {
        let error = read("<!DOCTYPE html>\n", permissive()).expect_err("declarations are raw HTML");
        assert!(error.to_string().contains("DOCTYPE"), "{error}");
    }

    #[test]
    fn a_malformed_div_fence_is_a_loud_error() {
        let error = read("::: nonsense\n本文です。\n", permissive())
            .expect_err("a structural-looking fence must not be swallowed");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("line 1"), "{error}");
    }

    #[test]
    fn an_unmatched_close_is_a_loud_error() {
        let error = read("本文です。\n:::\n", permissive()).expect_err("unmatched div close");
        assert!(
            error.to_string().contains("extra trailing close"),
            "{error}"
        );
        assert!(
            error
                .to_string()
                .contains("--md-recover-conversion-artifacts"),
            "{error}"
        );
        assert!(error.to_string().contains("line 2"), "{error}");
    }

    #[test]
    fn an_unclosed_block_error_reports_its_opening_line() {
        let error =
            read("本文です。\n\n```rust\ncode\n", permissive()).expect_err("unclosed fence");
        let message = error.to_string();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(message.contains("fence"), "{message}");
        assert!(message.contains("line 3"), "{message}");
    }

    #[test]
    fn an_unclosed_frontmatter_error_reports_its_opening_line() {
        let error =
            read("---\ntitle: X\n本文です。\n", permissive()).expect_err("unclosed frontmatter");
        let message = error.to_string();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(message.contains("frontmatter"), "{message}");
        assert!(message.contains("line 1"), "{message}");
        assert!(!message.contains("line 3"), "{message}");
    }

    #[test]
    fn an_unclosed_comment_error_reports_its_opening_line() {
        let error = read("前です。\n<!--\nhidden\n", permissive()).expect_err("unclosed comment");
        let message = error.to_string();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(message.contains("comment"), "{message}");
        assert!(message.contains("line 2"), "{message}");
        assert!(!message.contains("line 3"), "{message}");
    }

    #[test]
    fn an_unclosed_div_error_reports_its_opening_line() {
        let error = read("::: {.caption}\n図です。\n", permissive()).expect_err("unclosed div");
        let message = error.to_string();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(message.contains("unclosed"), "{message}");
        assert!(message.contains("line 1"), "{message}");
    }

    #[test]
    fn an_unclosed_div_error_reports_the_outermost_open_div() {
        let markdown = "本文です。\n\n::: {.outer}\n::: {.inner}\n図です。\n";
        let error = read(markdown, permissive()).expect_err("two unclosed divs");
        let message = error.to_string();
        assert!(
            message.contains("2 unclosed ':::' fenced blocks"),
            "{message}"
        );
        assert!(message.contains("line 3"), "{message}");
        assert!(!message.contains("line 4"), "{message}");
    }

    #[test]
    fn closing_an_inner_div_still_reports_the_outer_opening_line() {
        let markdown = "::: {.outer}\n::: {.inner}\n図です。\n:::\n";
        let error = read(markdown, permissive()).expect_err("outer div never closed");
        let message = error.to_string();
        assert!(
            message.contains("1 unclosed ':::' fenced block"),
            "{message}"
        );
        assert!(message.contains("line 1"), "{message}");
        assert!(!message.contains("line 2"), "{message}");
    }

    #[test]
    fn an_open_block_is_reported_ahead_of_a_div_it_hides() {
        let markdown = "::: {.caption}\n\n```rust\n::: {.inner}\ncode\n";
        let error = read(markdown, permissive()).expect_err("unclosed fence");
        let message = error.to_string();
        assert!(message.contains("code fence"), "{message}");
        assert!(message.contains("line 3"), "{message}");
        assert!(!message.contains("line 1"), "{message}");
    }

    #[test]
    fn a_well_formed_document_still_ends_cleanly() {
        let markdown = "---\ntitle: X\n---\n\n本文です。\n\n::: {.caption}\n図です。\n:::\n";
        assert_eq!(read_all(markdown, permissive()), ["本文です。", "図です。"]);
    }

    #[test]
    fn empty_input_is_not_an_error() {
        assert_eq!(read_all("", permissive()), Vec::<String>::new());
    }

    #[test]
    fn the_error_is_emitted_once_not_forever() {
        let mut source = read_markdown_dialect(
            BufReader::new(Cursor::new("---\ntitle: X\n".to_owned())),
            MarkdownReaderConfig::new(permissive()),
            MarkdownDiagnostics::default(),
        );
        assert!(source.next().expect("first").is_err());
        assert!(source.next().is_none(), "the error must not repeat forever");
    }

    #[test]
    fn a_self_label_does_not_propagate_to_the_section_below_it() {
        let markdown = "# 論文題目 {.title}\n\n::: {.abstract}\n要旨です。\n:::\n";
        let policy = SectionPolicy::new(None, SectionPolicy::parse_labels("title"));
        assert_eq!(read_all(markdown, policy), ["要旨です。"]);
    }

    #[test]
    fn a_section_label_still_propagates() {
        let markdown = "## 2. 方法 {.methods}\n\n本文です。\n";
        let policy = SectionPolicy::new(None, SectionPolicy::parse_labels("methods"));
        assert_eq!(read_all(markdown, policy), Vec::<String>::new());
    }

    #[test]
    fn a_self_label_is_still_observed_for_diagnostics() {
        let markdown = "# 論文題目 {.title}\n\n本文です。\n";
        let config = MarkdownReaderConfig::new(permissive());
        let diagnostics = MarkdownDiagnostics::default();
        read_markdown_dialect(
            BufReader::new(Cursor::new(markdown.to_owned())),
            config,
            diagnostics.clone(),
        )
        .collect::<io::Result<Vec<_>>>()
        .expect("read");

        assert!(diagnostics.observed_labels().contains("title"));
    }

    #[test]
    fn the_self_label_set_is_caller_declared_not_hardcoded() {
        let markdown = "# 見出し {.banner}\n\n本文です。\n";
        let config = MarkdownReaderConfig::with_self_labels(
            SectionPolicy::new(None, SectionPolicy::parse_labels("banner")),
            SectionPolicy::parse_labels("banner"),
        );
        let text = read_markdown_dialect(
            BufReader::new(Cursor::new(markdown.to_owned())),
            config,
            MarkdownDiagnostics::default(),
        )
        .collect::<io::Result<Vec<_>>>()
        .expect("read");

        assert_eq!(text, ["本文です。"]);
    }

    #[test]
    fn a_div_class_is_never_treated_as_a_self_label() {
        let markdown = "::: {.title}\n題目です。\n:::\n\n本文です。\n";
        let policy = SectionPolicy::new(None, SectionPolicy::parse_labels("title"));
        assert_eq!(read_all(markdown, policy), ["本文です。"]);
    }

    #[test]
    fn a_heading_carrying_only_self_labels_leaves_the_section_unlabeled() {
        let markdown = "# 論文題目 {.title}\n\n本文です。\n";
        let policy =
            SectionPolicy::new(Some(SectionPolicy::parse_labels("title")), BTreeSet::new());
        assert_eq!(read_all(markdown, policy), Vec::<String>::new());
    }

    #[test]
    fn declaring_no_self_labels_lets_every_heading_class_introduce_a_section() {
        let markdown = "# 論文題目 {.title}\n\n本文です。\n";
        let config = MarkdownReaderConfig::with_self_labels(
            SectionPolicy::new(Some(SectionPolicy::parse_labels("title")), BTreeSet::new()),
            BTreeSet::new(),
        );
        let text = read_markdown_dialect(
            BufReader::new(Cursor::new(markdown.to_owned())),
            config,
            MarkdownDiagnostics::default(),
        )
        .collect::<io::Result<Vec<_>>>()
        .expect("read");

        assert_eq!(text, ["本文です。"]);
    }

    #[test]
    fn a_heading_mixing_a_self_label_and_a_section_label_keeps_the_section_label() {
        let markdown = "# 見出し {.title .methods}\n\n本文です。\n";
        let policy = SectionPolicy::new(
            Some(SectionPolicy::parse_labels("methods")),
            BTreeSet::new(),
        );
        assert_eq!(read_all(markdown, policy), ["本文です。"]);
    }

    #[test]
    fn reading_is_bounded_by_the_current_line() {
        struct CountingReader {
            inner: Cursor<Vec<u8>>,
            consumed: Arc<AtomicUsize>,
        }
        impl Read for CountingReader {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let mut one = [0];
                let read = self.inner.read(&mut one)?;
                if read != 0 {
                    buffer[0] = one[0];
                    self.consumed.fetch_add(read, Ordering::SeqCst);
                }
                Ok(read)
            }
        }

        let markdown = format!("最初の文です。\n{}", "後の文です。\n".repeat(1_000));
        let consumed = Arc::new(AtomicUsize::new(0));
        let reader = CountingReader {
            inner: Cursor::new(markdown.clone().into_bytes()),
            consumed: Arc::clone(&consumed),
        };
        let mut source = read_markdown_dialect(
            BufReader::new(reader),
            MarkdownReaderConfig::new(permissive()),
            MarkdownDiagnostics::default(),
        );

        assert_eq!(
            source.next().transpose().unwrap().as_deref(),
            Some("最初の文です。")
        );
        assert!(
            consumed.load(Ordering::SeqCst) < markdown.len(),
            "the dialect reader must not consume the corpus to yield its first sentence"
        );
    }
}
