//! Verification of a catalog's documented claims against the catalog itself.
//!
//! Example claims check whether a definition matches a sentence. Pattern
//! claims also check publication when policy is declared. Anchor nesting
//! claims check the position of a derived anchor.

use crate::fsm::CompiledCatalog;
use crate::fsm::policy::NestingEntry;
use crate::token_match::{TokenAttributeIndex, TokenInfoTrait};
use compact_str::CompactString;

/// Why one documented claim failed.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExampleFailureKind {
    /// An `examples:` entry its own definition does not match.
    ExpectedMatch,
    /// A `counterexamples:` entry its own definition does match.
    UnexpectedMatch,
    /// The metadata does not describe an executable claim.
    Malformed,
    /// Distinct half-open token intervals, in sentence order.
    SpanMismatch {
        expected: Vec<[usize; 2]>,
        actual: Vec<[usize; 2]>,
    },
}

/// One documented claim that the compiled catalog contradicts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExampleFailure {
    pub definition: String,
    /// The example text, or — for [`ExampleFailureKind::Malformed`] — a
    /// rendering of the offending value, so a report can say what it found.
    pub example: String,
    pub kind: ExampleFailureKind,
}

/// What one verification pass executed, and what it found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExampleReport {
    /// Entries actually tokenized and matched.
    ///
    /// Carried separately from `failures` because an empty failure list is the
    /// same value whether every claim held or none were found, and those are
    /// opposite outcomes. A caller that reports only failures cannot tell a
    /// working check from a vacuous one.
    pub checked: usize,
    pub failures: Vec<ExampleFailure>,
    /// Entries re-checked against the records the catalog actually publishes.
    ///
    /// Zero when the catalog declares no result policy — there is nothing for
    /// a second pass to disagree with, and running one would only claim
    /// coverage that means nothing.
    pub post_policy_checked: usize,
    /// Claims that hold against the canonical stream but not against what is
    /// published.
    ///
    /// This is the gap the raw pass cannot see: a definition can match its own
    /// example perfectly and still publish nothing for it, because `terminal`
    /// dropped the record or a neighbour suppressed it. Before this, such a
    /// catalog documented behaviour its own output contradicted, and every
    /// check passed.
    pub post_policy_failures: Vec<ExampleFailure>,
    /// Entries beyond the limit of [`try_verify_examples_within`]: declared,
    /// well-formed, and neither tokenized nor matched.
    pub unchecked: usize,
}

/// The metadata keys this verifies, and what a match means for each.
///
/// A caveat that applies only to the `must_match == false` half: a
/// counterexample passes whenever the definition does not match it, including
/// when the text could never have matched *anything* in the catalog. Such a
/// claim is vacuous — it would pass against any definition — and this pass
/// does not detect that; `CompileOutput::relax_counterexamples` does. Measured, not hypothetical: `をいずれ近いうちに実現を目指す`
/// was first proposed for `double_wo_exclude_directional_frame` and matches no
/// pattern in that catalog at all, because its final token is a 動詞 and every
/// anchor excludes 動詞.
///
/// Writing a counterexample as the *minimal pair* of an example is what avoids
/// this, and is what that bucket now carries: one token apart from a string
/// that does match, so it necessarily reaches the same language and can only
/// fail on the constraint under test.
pub(super) const VERIFIED_KEYS: &[(&str, bool)] = &[
    // (key, must_match)
    ("examples", true),
    ("counterexamples", false),
];

pub(super) fn has_examples(mut contains_key: impl FnMut(&str) -> bool) -> bool {
    VERIFIED_KEYS.iter().any(|(key, _)| contains_key(key))
}

/// Checks examples on the selected definitions, with a private matcher for
/// fragments and the original catalog for pattern publication.
pub struct ExampleVerifier<'a> {
    matcher: &'a CompiledCatalog,
    fragments: Option<CompiledCatalog>,
    selected: &'a dyn Fn(&str) -> bool,
}

impl crate::fsm::CompileOutput {
    /// Prepares the selected definitions for verification. A fragment with
    /// example metadata is compiled only when selected.
    ///
    /// # Errors
    ///
    /// Selected fragments can exceed the compile limits when they are compiled
    /// as standalone matchers.
    pub fn example_verifier<'a>(
        &'a self,
        selected: &'a dyn Fn(&str) -> bool,
    ) -> Result<ExampleVerifier<'a>, crate::fsm::CompileError> {
        Ok(ExampleVerifier {
            matcher: &self.matcher,
            fragments: self.fragment_example_matcher(selected)?,
            selected,
        })
    }
}

impl ExampleVerifier<'_> {
    /// Whether any selected definition carries an example or counterexample key.
    #[must_use]
    pub fn has_claims(&self) -> bool {
        std::iter::once(self.matcher)
            .chain(self.fragments.iter())
            .any(|matcher| {
                matcher.patterns().iter().any(|(name, pattern)| {
                    (self.selected)(name) && has_examples(|key| pattern.metadata.contains_key(key))
                })
            })
    }

    /// Claim texts in verification order, with a Boolean for the expected match.
    pub fn claims(&self) -> impl Iterator<Item = (&CompactString, bool, &str)> {
        std::iter::once(self.matcher)
            .chain(self.fragments.iter())
            .flat_map(declared_claims)
            .filter(|(name, _, _)| (self.selected)(name))
    }

    /// Validates the selected matchers against the schema. `additional` names
    /// attributes needed for publication when verifying emitting patterns.
    ///
    /// # Errors
    ///
    /// The schema cannot bind to one of the matchers.
    pub fn unavailable_attributes(
        &self,
        schema: &crate::token_match::TokenSchema,
        additional: impl IntoIterator<Item = crate::token_match::AttributeKey>,
    ) -> Result<Vec<crate::token_match::AttributeKey>, crate::fsm::SchemaBindError> {
        let main = (self.fragments.is_none()
            || self
                .matcher
                .patterns()
                .keys()
                .any(|name| (self.selected)(name)))
        .then_some(self.matcher);
        let mut unavailable = Vec::new();
        if let Some(matcher) = main {
            unavailable.extend(
                matcher
                    .bind_with_projection(schema, additional)?
                    .unavailable_attributes()
                    .iter()
                    .cloned(),
            );
        }
        if let Some(matcher) = &self.fragments {
            unavailable.extend(
                matcher
                    .bind(schema)?
                    .unavailable_attributes()
                    .iter()
                    .cloned(),
            );
        }
        unavailable.sort_unstable();
        unavailable.dedup();
        Ok(unavailable)
    }

    /// Executes at most `limit` valid claims and reports malformed metadata.
    ///
    /// # Errors
    ///
    /// Matching or result-policy execution failed.
    pub fn verify<S: crate::token_match::TokenSequence>(
        &self,
        analyze: &dyn Fn(&str) -> S,
        limit: usize,
    ) -> Result<ExampleReport, crate::fsm::MatchPublicationError> {
        verify(
            self.matcher,
            self.fragments.as_ref(),
            analyze,
            limit,
            self.selected,
        )
    }
}

/// Why one `max_nesting` entry failed.
///
/// Keyed on rather than matched by message text, following this crate's
/// diagnostic convention: the prose is presentation and the kind is the fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimFailureKind {
    /// A `witness` whose derived anchor is not the sentinel it marks. The
    /// bounded recognizer does not reach where an unbounded scanner would, so
    /// the claim of agreement is false.
    WitnessMissedAnchor,
    /// A `divergence` whose derived anchor *is* the sentinel. It records a
    /// disagreement that does not happen, and so records nothing.
    DivergenceAgreed,
    /// The entry does not nest to the depth its role requires — `depth` for a
    /// witness, `depth + 1` for a divergence. Without this the number is
    /// decorative: `depth: 0` could be written `depth: 42` and nothing would
    /// contradict it.
    WrongNestingDepth,
    /// The sentinel falls **inside** a token, so it names no boundary. An
    /// authoring mistake rather than a rounding case: silently moving it to the
    /// nearest boundary would accept a claim about a position the tokenizer
    /// cannot express.
    SentinelSplitsAToken,
}

/// One `max_nesting` entry the compiled catalog contradicts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimFailure {
    /// The anchor whose claim this is, not the `exclude` fragment carrying it:
    /// two anchors may share one `exclude`, and the claim is verified per
    /// anchor.
    pub anchor: String,
    /// The entry as the author wrote it, sentinel included, so a report quotes
    /// a line the catalog contains.
    pub entry: String,
    pub kind: ClaimFailureKind,
    /// The measurement that failed, in words — the positions or depths
    /// involved. Presentation; assert on [`Self::kind`].
    pub detail: String,
}

/// What one `max_nesting` verification pass executed, and what it found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaimReport {
    /// Entries actually tokenized and executed.
    ///
    /// Carried for the same reason [`ExampleReport::checked`] is: an empty
    /// failure list is the same value whether every entry held or none was
    /// found, and those are opposite outcomes.
    pub checked: usize,
    pub failures: Vec<ClaimFailure>,
}

/// Verifies every declared anchor's `max_nesting` claim.
///
/// The claim states where an *unbounded* scanner would land — upstream's
/// answer. A `witness` asserts the bounded recognizer reaches it; a
/// `divergence` asserts, and thereby records, that it does not. A must-not-match
/// test cannot express the second: at depth N+1 the `exclude` fragment still
/// matches, and what fails is *where the anchor lands*.
///
/// Uses the matcher's own interned anchor program, so no synthetic probe is
/// needed. Tokenization is injected for the reason this module's doc states.
///
/// Failures come out in anchor order, then witnesses before divergences, then
/// declaration order — all three deterministic, so unlike [`verify_examples`]
/// this needs no final sort to keep a CLI diff stable.
pub fn verify_anchor_claims<T: TokenInfoTrait>(
    matcher: &CompiledCatalog,
    tokenize: &dyn Fn(&str) -> Vec<T>,
) -> ClaimReport {
    let mut report = ClaimReport::default();
    for (anchor, claim) in matcher.nesting_claims() {
        for (entries, must_equal) in [(&claim.witness, true), (&claim.divergence, false)] {
            for entry in entries {
                report.checked += 1;
                if let Some((kind, detail)) =
                    check_entry(matcher, tokenize, anchor, claim.depth, entry, must_equal)
                {
                    report.failures.push(ClaimFailure {
                        anchor: anchor.to_string(),
                        entry: entry.to_string(),
                        kind,
                        detail,
                    });
                }
            }
        }
    }
    report
}

/// One entry, checked: its nesting depth first, then where the anchor lands.
///
/// The depth is checked first and returns on failure, because an entry that
/// does not nest as claimed is not evidence about the anchor either way — and
/// reporting both would tell the author two things about one mistake.
fn check_entry<T: TokenInfoTrait>(
    matcher: &CompiledCatalog,
    tokenize: &dyn Fn(&str) -> Vec<T>,
    anchor: &str,
    depth: u32,
    entry: &NestingEntry,
    must_equal: bool,
) -> Option<(ClaimFailureKind, String)> {
    let tokens = tokenize(entry.sentence());

    let required = if must_equal {
        depth
    } else {
        depth.saturating_add(1)
    };
    let actual = bracket_depth(&tokens);
    if actual != required {
        return Some((
            ClaimFailureKind::WrongNestingDepth,
            format!("nests to {actual}, not to the required {required}"),
        ));
    }

    let Some(expected) = token_index_at_char(&tokens, entry.sentinel()) else {
        return Some((
            ClaimFailureKind::SentinelSplitsAToken,
            format!(
                "the sentinel at char {} falls inside a token, so it names no boundary",
                entry.sentinel()
            ),
        ));
    };
    // The positions come from the same `CompiledCatalog` whose claims are being
    // verified, so the digest matches by construction; and `nesting_claims` is
    // keyed by exactly `CatalogPolicy::anchors`, which is what `anchor_programs`
    // — and so `AnchorPositions` — is keyed by. Both halves are structural, so
    // there is no state in which this can be `Err`.
    let derived = matcher
        .anchor_positions(&tokens)
        .get(anchor, matcher.anchor_digest())
        .expect("a matcher resolves the anchors it declares claims for");
    if (derived == expected) == must_equal {
        return None;
    }
    let kind = if must_equal {
        ClaimFailureKind::WitnessMissedAnchor
    } else {
        ClaimFailureKind::DivergenceAgreed
    };
    Some((
        kind,
        format!("anchor derived at token {derived}, sentinel at token {expected}"),
    ))
}

fn bracket_depth<T: TokenInfoTrait>(tokens: &[T]) -> u32 {
    let mut depth = 0u32;
    let mut deepest = 0u32;
    for token in tokens {
        match token
            .get(TokenAttributeIndex::Pos2)
            .map(CompactString::as_str)
        {
            Some("括弧開") => {
                depth = depth.saturating_add(1);
                deepest = deepest.max(depth);
            }
            Some("括弧閉") => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// The token boundary at char offset `offset`, or `None` if it splits a token.
///
/// Boundaries are counted the way an anchor position is: `0` is before the
/// first token and `tokens.len()` is the sentence end, so an offset equal to
/// the whole sentence's length is the final boundary rather than out of range.
///
/// Reads [`TokenAttributeIndex::Surface`], the surface text, because that is what
/// the offsets in the entry are offsets into. `Orth` is the normalized
/// orthography and agrees with the surface only by accident.
///
/// One rejection, not two: an offset that splits a token and one past the end
/// both fall out of the same final check, because `seen` only ever grows and so
/// never returns to `offset` once it has passed it. An early `seen > offset`
/// exit would read like a distinct case while changing no answer.
fn token_index_at_char<T: TokenInfoTrait>(tokens: &[T], offset: usize) -> Option<usize> {
    let mut seen = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        if seen == offset {
            return Some(index);
        }
        seen += token
            .get(TokenAttributeIndex::Surface)
            .map_or(0, |text| text.chars().count());
    }
    (seen == offset).then_some(tokens.len())
}

/// Check every documented claim against the definition that carries it.
///
/// Tokenization is injected because claim checking requires a dictionary
/// while pattern compilation does not.
///
/// Use [`crate::fsm::CompileOutput::example_verifier`] to include fragments.
/// # Panics
/// Panics on graph-enumeration or publication failure; use [`try_verify_examples`] to handle these errors.
pub fn verify_examples<T: TokenInfoTrait>(
    matcher: &CompiledCatalog,
    tokenize: &dyn Fn(&str) -> Vec<T>,
) -> ExampleReport {
    try_verify_examples(matcher, tokenize).expect("example matching or publication failed")
}

/// As [`verify_examples`], with matching and publication failures returned as errors.
pub fn try_verify_examples<T: TokenInfoTrait>(
    matcher: &CompiledCatalog,
    tokenize: &dyn Fn(&str) -> Vec<T>,
) -> Result<ExampleReport, crate::fsm::MatchPublicationError> {
    try_verify_examples_within(matcher, tokenize, usize::MAX)
}

pub(super) struct Claim<'a> {
    text: &'a str,
    expected: Expectation,
}

enum Expectation {
    Any,
    None,
    Spans(Vec<[usize; 2]>),
}

impl<'a> Claim<'a> {
    pub(super) fn parse(entry: &'a serde_json::Value, positive: bool) -> Option<Self> {
        if let Some(text) = entry.as_str() {
            return Some(Self {
                text,
                expected: if positive {
                    Expectation::Any
                } else {
                    Expectation::None
                },
            });
        }
        if !positive || entry.as_object()?.len() != 2 {
            return None;
        }
        let text = entry.get("text")?.as_str()?;
        let mut spans = Vec::new();
        for pair in entry.get("spans")?.as_array()? {
            let [start, end] = pair.as_array()?.as_slice() else {
                return None;
            };
            let start = usize::try_from(start.as_u64()?).ok()?;
            let end = usize::try_from(end.as_u64()?).ok()?;
            if start >= end {
                return None;
            }
            spans.push([start, end]);
        }
        spans.sort_unstable();
        if spans.is_empty() || spans.windows(2).any(|pair| pair.first() == pair.last()) {
            return None;
        }
        Some(Self {
            text,
            expected: Expectation::Spans(spans),
        })
    }

    fn failure(
        self,
        definition: &str,
        name: &str,
        matches: &[super::Match],
    ) -> Option<ExampleFailure> {
        let mut hits = matches.iter().filter(|hit| hit.pattern == name);
        let kind = match self.expected {
            Expectation::Any if hits.next().is_none() => ExampleFailureKind::ExpectedMatch,
            Expectation::None if hits.next().is_some() => ExampleFailureKind::UnexpectedMatch,
            Expectation::Spans(expected) => {
                let mut actual: Vec<_> = hits.map(|hit| [hit.start, hit.end]).collect();
                actual.sort_unstable();
                actual.dedup();
                if actual == expected {
                    return None;
                }
                ExampleFailureKind::SpanMismatch { expected, actual }
            }
            _ => return None,
        };
        Some(ExampleFailure {
            definition: definition.to_owned(),
            example: self.text.to_owned(),
            kind,
        })
    }
}

fn parsed_claims(matcher: &CompiledCatalog) -> impl Iterator<Item = (&CompactString, Claim<'_>)> {
    matcher.patterns().iter().flat_map(|(name, pattern)| {
        VERIFIED_KEYS.iter().flat_map(move |(key, must_match)| {
            pattern
                .metadata
                .get(*key)
                .and_then(|value| value.as_array())
                .into_iter()
                .flatten()
                .filter_map(move |entry| Claim::parse(entry, *must_match))
                .map(move |claim| (name, claim))
        })
    })
}

/// Valid claims as (definition, must match, text) in verification order.
pub fn declared_claims(
    matcher: &CompiledCatalog,
) -> impl Iterator<Item = (&CompactString, bool, &str)> {
    parsed_claims(matcher).map(|(name, claim)| {
        (
            name,
            !matches!(claim.expected, Expectation::None),
            claim.text,
        )
    })
}

/// Checks the first `limit` entries in catalog order and counts the remaining
/// entries in [`ExampleReport::unchecked`]. Malformed values are reported
/// independently of the limit.
pub fn try_verify_examples_within<T: TokenInfoTrait>(
    matcher: &CompiledCatalog,
    tokenize: &dyn Fn(&str) -> Vec<T>,
    limit: usize,
) -> Result<ExampleReport, crate::fsm::MatchPublicationError> {
    try_verify_analyzed_examples_within(matcher, tokenize, limit)
}

pub fn try_verify_analyzed_examples_within<S: crate::token_match::TokenSequence>(
    matcher: &CompiledCatalog,
    analyze: &dyn Fn(&str) -> S,
    limit: usize,
) -> Result<ExampleReport, crate::fsm::MatchPublicationError> {
    try_verify_analyzed_examples_for(matcher, analyze, limit, &|_| true)
}

/// Checks claims from the selected definitions against the full compiled catalog.
pub fn try_verify_analyzed_examples_for<S: crate::token_match::TokenSequence>(
    matcher: &CompiledCatalog,
    analyze: &dyn Fn(&str) -> S,
    limit: usize,
    selected: &dyn Fn(&str) -> bool,
) -> Result<ExampleReport, crate::fsm::MatchPublicationError> {
    verify(matcher, None, analyze, limit, selected)
}

fn verify<S: crate::token_match::TokenSequence>(
    matcher: &CompiledCatalog,
    fragments: Option<&CompiledCatalog>,
    analyze: &dyn Fn(&str) -> S,
    limit: usize,
    selected: &dyn Fn(&str) -> bool,
) -> Result<ExampleReport, crate::fsm::MatchPublicationError> {
    let mut report = ExampleReport::default();
    for target in std::iter::once(matcher).chain(fragments) {
        verify_raw(target, analyze, limit, selected, &mut report)?;
    }
    verify_post_policy(matcher, analyze, limit, selected, &mut report)?;
    // `patterns()` is an IndexMap in source order, which is stable, but the
    // sort makes the report independent of it so a reordering in the catalog
    // cannot reorder a CLI diff.
    let order = |left: &ExampleFailure, right: &ExampleFailure| {
        left.definition
            .cmp(&right.definition)
            .then_with(|| left.example.cmp(&right.example))
            .then_with(|| left.kind.cmp(&right.kind))
    };
    report.failures.sort_by(order);
    report.post_policy_failures.sort_by(order);
    Ok(report)
}

fn verify_raw<S: crate::token_match::TokenSequence>(
    matcher: &CompiledCatalog,
    analyze: &dyn Fn(&str) -> S,
    limit: usize,
    selected: &dyn Fn(&str) -> bool,
    report: &mut ExampleReport,
) -> Result<(), crate::fsm::MatchPublicationError> {
    for (name, pattern) in matcher.patterns().iter().filter(|(name, _)| selected(name)) {
        for (key, must_match) in VERIFIED_KEYS {
            let Some(value) = pattern.metadata.get(*key) else {
                continue;
            };
            let Some(entries) = value.as_array() else {
                report.failures.push(ExampleFailure {
                    definition: name.to_string(),
                    example: format!("{key}: {value}"),
                    kind: ExampleFailureKind::Malformed,
                });
                continue;
            };
            for entry in entries {
                let Some(claim) = Claim::parse(entry, *must_match) else {
                    report.failures.push(ExampleFailure {
                        definition: name.to_string(),
                        example: format!("{key}: {entry}"),
                        kind: ExampleFailureKind::Malformed,
                    });
                    continue;
                };
                if report.checked == limit {
                    report.unchecked += 1;
                    continue;
                }
                let tokens = analyze(claim.text);
                let matches = matcher.try_find_matches(&tokens)?;
                report.checked += 1;
                if let Some(failure) = claim.failure(name, name, &matches) {
                    report.failures.push(failure);
                }
            }
        }
    }
    Ok(())
}

/// Re-check every claim against the published records.
///
/// The raw pass asks "does this definition match its example?". This asks the
/// question a reader of the output actually has: "does this example produce a
/// published record?" They differ exactly where policy acts — an `admit` that
/// drops the record, an `exclude` that removes it, an `output_name` that
/// renames it.
///
/// A claim is judged against the name the definition *publishes* under, so a
/// rename is not itself a failure. Synthesized emitters carry no metadata and
/// are absent from `patterns()`, so they are not claim-carriers here either.
fn verify_post_policy<S: crate::token_match::TokenSequence>(
    matcher: &CompiledCatalog,
    analyze: &dyn Fn(&str) -> S,
    limit: usize,
    selected: &dyn Fn(&str) -> bool,
    report: &mut ExampleReport,
) -> Result<(), crate::fsm::MatchPublicationError> {
    let policy = matcher.catalog_policy();
    if !policy.declared() {
        return Ok(());
    }
    for (name, claim) in parsed_claims(matcher)
        .filter(|(name, _)| selected(name))
        .take(limit)
    {
        let tokens = analyze(claim.text);
        let published = matcher.try_find_published_matches(&tokens)?;
        report.post_policy_checked += 1;
        if let Some(failure) = claim.failure(name, policy.published_name(name), &published) {
            report.post_policy_failures.push(failure);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::token_index_at_char;
    use crate::token_match::{TokenAttributeIndex, TokenInfo};

    /// The sentinel is an offset into the sentence, so the boundary walk must
    /// measure the **surface**.
    ///
    /// Not reachable through a claim fixture: `Orth` and `Text` agree in char
    /// count on every one of the 1,996,911 tokens of a UniDic-analyzed corpus
    /// — UniDic's `orth` is the entry's own written form, which is what matched
    /// the surface — so a verifier reading `Orth` gives identical answers on
    /// real material and only diverges on data this dictionary does not
    /// contain. Hand-built tokens are the only thing that can separate them,
    /// which is why this is a unit test rather than another entry in
    /// `anchor_claim_test`.
    #[test]
    fn token_index_at_char_measures_the_surface_not_the_orthography() {
        let token = |text: &str, orth: &str| {
            let mut token = TokenInfo::default();
            token.set(TokenAttributeIndex::Surface, text.into());
            token.set(TokenAttributeIndex::Orth, orth.into());
            token
        };
        // Surfaces of 2 and 1 chars; orthographies of 1 and 3. Every boundary
        // has a different answer under the two readings.
        let tokens = [token("ある", "あ"), token("。", "まる。")];

        assert_eq!(token_index_at_char(&tokens, 0), Some(0));
        assert_eq!(token_index_at_char(&tokens, 2), Some(1), "after `ある`");
        assert_eq!(token_index_at_char(&tokens, 3), Some(2), "the sentence end");
        assert_eq!(token_index_at_char(&tokens, 1), None, "inside `ある`");
        assert_eq!(token_index_at_char(&tokens, 4), None, "past the end");
    }
}
