//! Sample-debugger projection for a sentence's match constellation.
//!
//! The matcher owns raw-candidate identity and policy publication. This module
//! only gives those facts a research-facing shape: coincident spans become
//! alternatives, and strictly-contained spans become a forest.

use std::collections::BTreeMap;
use std::ops::Range;

use lingrep_core::fsm::{CompiledCatalog, SentenceExplanation};
use lingrep_core::token_match::TokenInfo;

use super::projector::TokenSummary;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlapCandidate {
    pub name: String,
    pub span: Range<usize>,
    pub published: bool,
}

pub fn overlapping_candidates(
    explanation: &SentenceExplanation,
    published_name: &str,
    span: Range<usize>,
) -> Vec<OverlapCandidate> {
    let mut skipped_selected = false;
    explanation
        .candidates
        .iter()
        .filter_map(|candidate| {
            if !skipped_selected
                && candidate.published.as_ref().is_some_and(|matched| {
                    matched.pattern == published_name
                        && matched.start == span.start
                        && matched.end == span.end
                })
            {
                skipped_selected = true;
                return None;
            }
            (candidate.raw.start < span.end && span.start < candidate.raw.end).then(|| {
                OverlapCandidate {
                    name: candidate.raw.pattern.to_string(),
                    span: candidate.raw.start..candidate.raw.end,
                    published: candidate.published.is_some(),
                }
            })
        })
        .collect()
}

/// Research-facing span groups for one sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Constellation {
    /// Groups in containment-preorder: a parent always precedes its children.
    pub groups: Box<[ConstellationGroup]>,
}

/// All pattern candidates that recognized one exact raw token span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstellationGroup {
    /// Document-global token span shared by every alternative in this group.
    pub span: Range<usize>,
    /// Index of the nearest strictly-containing group, if any.
    pub parent: Option<usize>,
    /// Containment depth (0 for root groups).
    pub depth: usize,
    /// Coincident raw candidates in canonical matching order.
    pub alternatives: Box<[ConstellationMatch]>,
}

/// What result policy published for one raw candidate.
///
/// Name and span travel together because a suppressed candidate has neither.
/// A published span may differ from its group's raw span (`detach`), and a
/// published name may differ from `raw_name` (`output_name`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedEvidence {
    /// Published pattern name.
    pub name: String,
    /// Document-global published token span.
    pub span: Range<usize>,
}

/// One raw candidate at a constellation span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstellationMatch {
    /// Authored pattern name, before output-name policy relabeling.
    pub raw_name: String,
    /// Policy's publication decision, or `None` when suppressed.
    pub published: Option<PublishedEvidence>,
    /// Optional catalog-specific research labels (such as `S2C`).
    pub classes: Box<[String]>,
}

/// One maximal component of strictly overlapping published spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositionRegion {
    /// Document-global union span of every occurrence in the component.
    pub span: Range<usize>,
    /// Count of published alternatives merged into this component; sums across
    /// regions to the sentence's published-alternative count.
    pub occurrence_count: usize,
    /// Display-only derivation of those alternatives' research classes,
    /// de-duplicated in first-occurrence order. Not a classification source.
    pub class_summary: Box<[String]>,
}

/// The literal tokens between two consecutive regions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositionGap {
    /// Document-global `left_region.end..right_region.start`. Empty when the
    /// two regions are adjacent.
    pub span: Range<usize>,
    /// Every intervening token, in order, never truncated.
    pub tokens: Box<[TokenSummary]>,
    /// True when `tokens.len() <= INITIAL_GAP_MAX_TOKENS`.
    pub within_initial_budget: bool,
}

/// One entry of the composition strip; sequences strictly alternate and start
/// and end with `Region`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompositionItem {
    Region(CompositionRegion),
    Gap(CompositionGap),
}

/// One sentence's raw-candidate constellation and its published composition,
/// derived from a single explanation pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentencePatternAnalysis {
    /// Raw recognition and policy evidence.
    pub constellation: Constellation,
    /// Regions and gaps alternating in document order. Empty when policy
    /// published nothing on this sentence.
    pub composition: Box<[CompositionItem]>,
}

/// Display-only token threshold (`[]{0,2}`) for marking gaps within the
/// initial layout budget.
const INITIAL_GAP_MAX_TOKENS: usize = 2;

/// Projects `explanation` into sentence-local coincident alternatives and a
/// containment forest; crossing or adjacent spans remain roots.
fn build_constellation(
    matcher: &CompiledCatalog,
    explanation: &SentenceExplanation,
) -> Constellation {
    let mut alternatives = BTreeMap::<(usize, usize), Vec<ConstellationMatch>>::new();
    for candidate in &explanation.candidates {
        let raw_name = candidate.raw.pattern.to_string();
        let classes = matcher
            .patterns()
            .get(raw_name.as_str())
            .and_then(|pattern| pattern.metadata.get("research_classes"))
            .and_then(serde_json::Value::as_array)
            .map_or_default(|classes| {
                classes
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });
        alternatives
            .entry((candidate.raw.start, candidate.raw.end))
            .or_default()
            .push(ConstellationMatch {
                raw_name,
                published: candidate
                    .published
                    .as_ref()
                    .map(|published| PublishedEvidence {
                        name: published.pattern.to_string(),
                        span: published.start..published.end,
                    }),
                classes,
            });
    }

    let mut groups = alternatives
        .into_iter()
        .map(|((start, end), alternatives)| ConstellationGroup {
            span: start..end,
            parent: None,
            depth: 0,
            alternatives: alternatives.into_boxed_slice(),
        })
        .collect::<Vec<_>>();
    groups.sort_by(|left, right| {
        left.span
            .start
            .cmp(&right.span.start)
            .then_with(|| right.span.end.cmp(&left.span.end))
    });

    for child in 0..groups.len() {
        let child_span = groups[child].span.clone();
        groups[child].parent = groups
            .iter()
            .enumerate()
            .filter(|(parent, candidate)| {
                *parent != child
                    && candidate.span.start <= child_span.start
                    && child_span.end <= candidate.span.end
                    && candidate.span != child_span
            })
            .min_by_key(|(_, candidate)| candidate.span.end - candidate.span.start)
            .map(|(parent, _)| parent);
        groups[child].depth = groups[child]
            .parent
            .map_or(0, |parent| groups[parent].depth + 1);
    }

    Constellation {
        groups: groups.into_boxed_slice(),
    }
}

/// Offsets every span in a sentence-local `Constellation` by `base_index` into
/// document-global coordinates.
fn shift(constellation: Constellation, base_index: usize) -> Constellation {
    Constellation {
        groups: constellation
            .groups
            .into_vec()
            .into_iter()
            .map(|group| ConstellationGroup {
                span: base_index + group.span.start..base_index + group.span.end,
                alternatives: group
                    .alternatives
                    .into_vec()
                    .into_iter()
                    .map(|alternative| ConstellationMatch {
                        published: alternative.published.map(|published| PublishedEvidence {
                            span: base_index + published.span.start
                                ..base_index + published.span.end,
                            ..published
                        }),
                        ..alternative
                    })
                    .collect(),
                ..group
            })
            .collect(),
    }
}

/// Builds alternating regions and gaps from sentence-local `constellation` and
/// `tokens`, offsetting published spans by `base_index`.
fn compose_published(
    constellation: &Constellation,
    tokens: &[TokenInfo],
    base_index: usize,
) -> Box<[CompositionItem]> {
    // `sort_by` is stable and preserves constellation order (start,
    // containment, canonical match order) as tiebreaker.
    let mut published = constellation
        .groups
        .iter()
        .flat_map(|group| group.alternatives.iter())
        .filter_map(|alternative| {
            alternative
                .published
                .as_ref()
                .map(|evidence| (evidence.span.clone(), &alternative.classes))
        })
        .collect::<Vec<_>>();
    published.sort_by(|left, right| {
        left.0
            .start
            .cmp(&right.0.start)
            .then_with(|| left.0.end.cmp(&right.0.end))
    });

    // Merge only strictly overlapping intervals (`span.start < union.end`) so
    // adjacent regions remain separated by a zero-token gap.
    let mut regions: Vec<(Range<usize>, usize, Vec<String>)> = Vec::new();
    for (span, classes) in published {
        match regions.last_mut() {
            Some((union, occurrences, summary)) if span.start < union.end => {
                union.end = union.end.max(span.end);
                *occurrences += 1;
                extend_summary(summary, classes);
            }
            _ => {
                let mut summary = Vec::new();
                extend_summary(&mut summary, classes);
                regions.push((span, 1, summary));
            }
        }
    }

    let mut items = Vec::with_capacity(regions.len().saturating_mul(2));
    let mut previous_end: Option<usize> = None;
    for (span, occurrence_count, class_summary) in regions {
        if let Some(previous_end) = previous_end {
            // Both endpoints come from matches over `tokens`, so the slice is in bounds.
            let gap_tokens = &tokens[previous_end..span.start];
            items.push(CompositionItem::Gap(CompositionGap {
                span: base_index + previous_end..base_index + span.start,
                tokens: gap_tokens.iter().map(TokenSummary::from).collect(),
                within_initial_budget: gap_tokens.len() <= INITIAL_GAP_MAX_TOKENS,
            }));
        }
        previous_end = Some(span.end);
        items.push(CompositionItem::Region(CompositionRegion {
            span: base_index + span.start..base_index + span.end,
            occurrence_count,
            class_summary: class_summary.into_boxed_slice(),
        }));
    }
    items.into_boxed_slice()
}

fn extend_summary(summary: &mut Vec<String>, classes: &[String]) {
    for class in classes {
        if !summary.iter().any(|seen| seen == class) {
            summary.push(class.clone());
        }
    }
}

/// Projects one sentence's raw constellation and its published composition
/// from a single explanation.
///
/// `tokens` is the sentence from which `explanation` was produced. `base_index`
/// shifts sentence-local spans into the sample's document-global token
/// coordinates.
pub fn project_sentence_patterns(
    matcher: &CompiledCatalog,
    explanation: &SentenceExplanation,
    tokens: &[TokenInfo],
    base_index: usize,
) -> SentencePatternAnalysis {
    let local = build_constellation(matcher, explanation);
    let composition = compose_published(&local, tokens, base_index);
    SentencePatternAnalysis {
        constellation: shift(local, base_index),
        composition,
    }
}
