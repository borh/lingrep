//! Verification of a catalog's documented claims against the catalog itself.
//!
//! Example claims check whether a definition matches a sentence. Pattern
//! claims also check publication when policy is declared. Anchor nesting
//! claims check the position of a derived anchor.

use crate::fsm::CompiledCatalog;
use crate::fsm::policy::NestingEntry;
use crate::token_match::{TokenAttributeIndex, TokenInfoTrait};
use compact_str::CompactString;

/// Reason one documented claim failed.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExampleFailureKind {
    /// An `examples:` entry that its own definition does not match.
    ExpectedMatch,
    /// A `counterexamples:` entry that its own definition matches.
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
    /// The example text, or a formatted rendering of the offending value for
    /// [`ExampleFailureKind::Malformed`].
    pub example: String,
    pub kind: ExampleFailureKind,
}

/// Summary of one verification pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExampleReport {
    /// Entries tokenized and matched; distinguishes passing runs from catalogs
    /// with no claims.
    pub checked: usize,
    pub failures: Vec<ExampleFailure>,
    /// Entries re-checked against published records; zero when the catalog
    /// declares no result policy.
    pub post_policy_checked: usize,
    /// Claims that hold against raw canonical matches but fail against
    /// published records after result policy runs.
    pub post_policy_failures: Vec<ExampleFailure>,
    /// Valid entries skipped after reaching the `limit` of
    /// [`try_verify_examples_within`].
    pub unchecked: usize,
}

/// Metadata keys checked by example verification and whether each requires a match.
///
/// Counterexample non-matches are not checked for vacuity here; use
/// `CompileOutput::relax_counterexamples`.
pub(super) const VERIFIED_KEYS: &[(&str, bool)] = &[("examples", true), ("counterexamples", false)];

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

/// Reason one `max_nesting` entry failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimFailureKind {
    /// Derived anchor of a `witness` entry differs from its sentinel.
    WitnessMissedAnchor,
    /// Derived anchor of a `divergence` entry matches its sentinel.
    DivergenceAgreed,
    /// Entry nesting depth differs from `depth` (for a witness) or `depth + 1`
    /// (for a divergence).
    WrongNestingDepth,
    /// Sentinel offset falls inside a token rather than on a token boundary.
    SentinelSplitsAToken,
}

/// One `max_nesting` entry that the compiled catalog contradicts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimFailure {
    /// Anchor declaring the claim (multiple anchors may share one `exclude`
    /// fragment).
    pub anchor: String,
    /// Entry as written in the catalog, including its sentinel.
    pub entry: String,
    pub kind: ClaimFailureKind,
    /// Human-readable positions or depths for display; assert on [`Self::kind`].
    pub detail: String,
}

/// Summary of one `max_nesting` verification pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaimReport {
    /// Entries tokenized and executed; distinguishes passing runs from catalogs
    /// with no claims.
    pub checked: usize,
    pub failures: Vec<ClaimFailure>,
}

/// Verifies every declared anchor's `max_nesting` claim.
///
/// A `witness` asserts that the bounded recognizer lands at the sentinel; a
/// `divergence` asserts that it lands elsewhere. Failures are returned in
/// anchor order, with witnesses before divergences in declaration order.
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
    // `nesting_claims` is keyed by `CatalogPolicy::anchors`, matching `anchor_positions`.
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

// Measures `Surface` characters because entry sentinel offsets index the surface string.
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
    // Sort independently of catalog source order so CLI diffs stay stable.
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

    #[test]
    fn token_index_at_char_measures_the_surface_not_the_orthography() {
        let token = |text: &str, orth: &str| {
            let mut token = TokenInfo::default();
            token.set(TokenAttributeIndex::Surface, text.into());
            token.set(TokenAttributeIndex::Orth, orth.into());
            token
        };
        let tokens = [token("ある", "あ"), token("。", "まる。")];

        assert_eq!(token_index_at_char(&tokens, 0), Some(0));
        assert_eq!(token_index_at_char(&tokens, 2), Some(1), "after `ある`");
        assert_eq!(token_index_at_char(&tokens, 3), Some(2), "the sentence end");
        assert_eq!(token_index_at_char(&tokens, 1), None, "inside `ある`");
        assert_eq!(token_index_at_char(&tokens, 4), None, "past the end");
    }
}
