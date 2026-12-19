//! Authored-catalog static analysis: absence-sensitive exclusions, lexicon
//! projections, attribute references, and single-token definitions.
//!
//! Carried on [`super::CompileOutput`] because [`crate::fsm::CompiledCatalog`]
//! retains no source provenance.

use super::model::ExprTree as _;
use std::collections::{BTreeMap, BTreeSet};

use compact_str::CompactString;

use super::model::{
    BoundDefinitionBody, BoundEnhancedEndpoint, BoundExpr, BoundProgram, DefinitionId,
    DependencyLayer, RelationTarget, TokenPredicate,
};
use crate::fsm::types::AttrValueType;
use crate::token_match::AttributeKey;

/// One definition's use of an attribute under an operator that is false when
/// the attribute is absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExclusionSite {
    /// The definition whose body contains the operator, never a referrer.
    pub definition: CompactString,
    pub attribute: AttributeKey,
    pub source_name: CompactString,
    /// 1-indexed line of the definition's declaration.
    pub declaration_line: usize,
    /// Number of absence-sensitive occurrences over this attribute in the definition.
    pub site_count: usize,
    /// Whether this definition is evaluated; unreferenced fragments are `false`.
    pub reachable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LexiconProjectionSite {
    pub definition: CompactString,
    pub attribute: AttributeKey,
    pub source_name: CompactString,
    pub declaration_line: usize,
    pub reachable: bool,
}

/// One definition's use of an attribute under any operator or polarity.
///
/// Covers token predicates (including lookaround bodies), `same_as`
/// projections, `where`-clause edge attributes, and lexicon `by` keys.
/// Excludes publication-policy projections (`key:`, `transform:`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttributeReferenceSite {
    /// The definition whose body contains the reference, never a referrer.
    pub definition: CompactString,
    pub attribute: AttributeKey,
    pub source_name: CompactString,
    /// 1-indexed line of the definition's declaration.
    pub declaration_line: usize,
    /// Number of references to this attribute in the definition.
    pub site_count: usize,
    /// Whether this definition is evaluated.
    pub reachable: bool,
}

/// Static analysis of the authored catalog collected during compilation.
#[derive(Clone, Debug, Default)]
pub struct CatalogAnalysis {
    absence_sensitive_exclusions: Box<[ExclusionSite]>,
    lexicon_projections: Box<[LexiconProjectionSite]>,
    attribute_references: Box<[AttributeReferenceSite]>,
    single_token_definitions: Box<[CompactString]>,
}

impl CatalogAnalysis {
    /// Sorted by `(source_name, declaration_line, definition, attribute)`, so a
    /// report's row order is stable across runs and platforms.
    #[must_use]
    pub fn absence_sensitive_exclusions(&self) -> &[ExclusionSite] {
        &self.absence_sensitive_exclusions
    }

    #[must_use]
    pub fn lexicon_projections(&self) -> &[LexiconProjectionSite] {
        &self.lexicon_projections
    }

    /// Sorted like [`Self::absence_sensitive_exclusions`].
    #[must_use]
    pub fn attribute_references(&self) -> &[AttributeReferenceSite] {
        &self.attribute_references
    }

    /// Definitions whose whole pattern is one token test, captured or not,
    /// with no lookaround and no `where` or order constraint, in catalog
    /// order. Each match of one is a single word, as in `pos := [].`.
    #[must_use]
    pub fn single_token_definitions(&self) -> &[CompactString] {
        &self.single_token_definitions
    }

    /// The reference sites naming one attribute, in stored order.
    pub fn references_to<'analysis>(
        &'analysis self,
        attribute: &'analysis AttributeKey,
    ) -> impl Iterator<Item = &'analysis AttributeReferenceSite> {
        self.attribute_references
            .iter()
            .filter(move |site| &site.attribute == attribute)
    }
}

/// Returns `true` when the atom's operator is false on a missing attribute;
/// complemented operators (`!(A!=x)`) match on absence and return `false`.
fn is_absence_sensitive(value: &AttrValueType, complement: bool) -> bool {
    !complement
        && matches!(
            value,
            AttrValueType::NotIn(_) | AttrValueType::NotContains(_) | AttrValueType::NotRegex(_)
        )
}

fn collect_predicate(predicate: &TokenPredicate, into: &mut BTreeMap<AttributeKey, usize>) {
    for atom in predicate {
        if is_absence_sensitive(&atom.value, atom.complement) {
            *into.entry(atom.attr.clone()).or_default() += 1;
        }
    }
}

/// Walks one definition's own body without following
/// [`BoundExpr::Definition`]: a reference belongs to the definition that
/// declares it, and following it would report a fragment's operator once per
/// referrer.
fn collect_exclusions(expr: &BoundExpr, into: &mut BTreeMap<AttributeKey, usize>) {
    for node in expr.descendants() {
        if let BoundExpr::Token(predicate) | BoundExpr::ValueTest { predicate, .. } = node {
            collect_predicate(predicate, into);
        }
    }
}

/// Walks one definition's own body for *every* attribute use, whatever the
/// operator or polarity. Shares [`collect_exclusions`]'s referrer rule: a
/// reference belongs to the definition that declares it.
fn collect_references(expr: &BoundExpr, into: &mut BTreeMap<AttributeKey, usize>) {
    for node in expr.descendants() {
        if let BoundExpr::ValueTest { attribute, .. } = node {
            *into.entry(attribute.clone()).or_default() += 1;
        }
        match node {
            BoundExpr::Token(predicate) | BoundExpr::ValueTest { predicate, .. } => {
                for atom in predicate {
                    *into.entry(atom.attr.clone()).or_default() += 1;
                }
            }
            BoundExpr::SameAs { projection, .. } => {
                *into.entry(projection.attribute().clone()).or_default() += 1;
            }
            _ => {}
        }
    }
}

/// `evaluated` must include both emitting definitions and referenced fragments.
pub(crate) fn analyze(bound: &BoundProgram, evaluated: &BTreeSet<DefinitionId>) -> CatalogAnalysis {
    let mut sites = Vec::new();
    let mut projections = Vec::new();
    let mut references = Vec::new();
    let mut single_token = Vec::new();
    let mut has_specializations = false;
    for definition in &bound.definitions {
        if let BoundDefinitionBody::Pattern {
            expr,
            relations,
            enhanced_relations,
            node_constraints,
            ..
        } = &definition.body
            && relations.is_empty()
            && enhanced_relations.is_empty()
            && node_constraints.is_empty()
            && definition.annotation_constraints().is_empty()
            && definition.measures.is_empty()
            && definition.interpretation.is_none()
            && !definition.metadata.contains_key("within_span")
            && !definition.metadata.contains_key("span_dependency")
            && is_single_token(expr)
        {
            single_token.push(definition.name.clone());
        }
        let mut per_attribute = BTreeMap::new();
        let mut referenced = BTreeMap::new();
        if let Some(expr) = definition.expr() {
            collect_exclusions(expr, &mut per_attribute);
            collect_references(expr, &mut referenced);
        }
        // A `where` clause reads both edge attributes per constraint, and a
        // lexicon scans each `by` projection — references exactly as a
        // predicate's are, just not written inside an expression.
        for constraint in definition.node_constraints() {
            if let super::model::NodeComparison::Attributes { keys, .. } = &constraint.comparison {
                for key in keys {
                    *referenced.entry(key.clone()).or_default() += 1;
                }
            }
        }
        for m in &definition.measures {
            use super::model::MeasureSource;
            if !matches!(m.source, MeasureSource::Words(_)) {
                for key in ["dep.head", "dep.rel"] {
                    *referenced
                        .entry(AttributeKey::new(key).expect("dependency key"))
                        .or_default() += 1;
                }
            }
            if let Some(test) = m.source.test() {
                for predicate in test {
                    collect_predicate(predicate, &mut per_attribute);
                    for atom in predicate {
                        *referenced.entry(atom.attr.clone()).or_default() += 1;
                    }
                }
            }
        }
        if !definition.relations().is_empty() {
            for key in ["dep.head", "dep.rel"] {
                let key = AttributeKey::new(key).expect("dependency keys are canonical");
                *referenced.entry(key).or_default() += definition.relations().len();
            }
            for relation in definition.relations() {
                if let RelationTarget::Predicate { predicates, .. } = &relation.target {
                    for predicate in predicates {
                        collect_predicate(predicate, &mut per_attribute);
                        for atom in predicate {
                            *referenced.entry(atom.attr.clone()).or_default() += 1;
                        }
                    }
                }
            }
        }
        if !definition.enhanced_relations().is_empty() {
            for relation in definition.enhanced_relations() {
                let keys: &[&str] = match relation.layer {
                    DependencyLayer::Basic => &["dep.head", "dep.rel"],
                    DependencyLayer::Enhanced => &["dep.enhanced"],
                };
                for key in keys {
                    let key = AttributeKey::new(key).expect("dependency keys are canonical");
                    *referenced.entry(key).or_default() += 1;
                }
                for op in relation.regular.as_deref().unwrap_or_default() {
                    if let super::model::PathOp::Test { predicates, .. } = op {
                        for predicate in predicates {
                            collect_predicate(predicate, &mut per_attribute);
                            for atom in predicate {
                                *referenced.entry(atom.attr.clone()).or_default() += 1;
                            }
                        }
                    }
                }
                for endpoint in [&relation.head, &relation.dependent] {
                    match endpoint {
                        BoundEnhancedEndpoint::Binding { predicates, .. } => {
                            for predicate in predicates {
                                collect_predicate(predicate, &mut per_attribute);
                                for atom in predicate {
                                    *referenced.entry(atom.attr.clone()).or_default() += 1;
                                }
                            }
                        }
                        BoundEnhancedEndpoint::BasicHead { .. } => {
                            let key = AttributeKey::new("dep.head")
                                .expect("basic dependency head key is canonical");
                            *referenced.entry(key).or_default() += 1;
                        }
                        BoundEnhancedEndpoint::Reference { .. } => {}
                    }
                }
            }
        }
        for constraint in definition.annotation_constraints() {
            for predicate in constraint.peer_test().into_iter().flatten() {
                collect_predicate(predicate, &mut per_attribute);
                for atom in predicate {
                    *referenced.entry(atom.attr.clone()).or_default() += 1;
                }
            }
        }
        let authored_name = super::parameters::authored_name(&definition.name);
        has_specializations |= authored_name.len() != definition.name.len();
        let definition_name = CompactString::from(authored_name);
        let (line, _column) = bound.sources.line_column(definition.span);
        let source_name =
            CompactString::from(&*bound.sources.source_label(definition.span.source()));
        if let BoundDefinitionBody::Lexicon { by, .. } = &definition.body {
            for attribute in by.as_ref() {
                *referenced.entry(attribute.clone()).or_default() += 1;
            }
            projections.extend(by.iter().cloned().map(|attribute| LexiconProjectionSite {
                definition: definition_name.clone(),
                attribute,
                source_name: source_name.clone(),
                declaration_line: line,
                reachable: true,
            }));
        }
        // Lexicons are always scanned; patterns and fragments are reachable iff in `evaluated`.
        let reachable = matches!(&definition.body, BoundDefinitionBody::Lexicon { .. })
            || evaluated.contains(&definition.id);
        for (attribute, site_count) in referenced {
            references.push(AttributeReferenceSite {
                definition: definition_name.clone(),
                attribute,
                source_name: source_name.clone(),
                declaration_line: line,
                site_count,
                reachable,
            });
        }
        if per_attribute.is_empty() {
            continue;
        }
        for (attribute, site_count) in per_attribute {
            sites.push(ExclusionSite {
                definition: definition_name.clone(),
                attribute,
                source_name: source_name.clone(),
                declaration_line: line,
                site_count,
                reachable: evaluated.contains(&definition.id),
            });
        }
    }
    sites.sort_by(|left, right| {
        left.source_name
            .cmp(&right.source_name)
            .then_with(|| left.declaration_line.cmp(&right.declaration_line))
            .then_with(|| left.definition.cmp(&right.definition))
            .then_with(|| left.attribute.cmp(&right.attribute))
    });
    projections.sort_by(|left, right| {
        left.source_name
            .cmp(&right.source_name)
            .then_with(|| left.declaration_line.cmp(&right.declaration_line))
            .then_with(|| left.definition.cmp(&right.definition))
            .then_with(|| left.attribute.cmp(&right.attribute))
    });
    references.sort_by(|left, right| {
        left.source_name
            .cmp(&right.source_name)
            .then_with(|| left.declaration_line.cmp(&right.declaration_line))
            .then_with(|| left.definition.cmp(&right.definition))
            .then_with(|| left.attribute.cmp(&right.attribute))
    });
    if has_specializations {
        sites.dedup_by(|left, right| {
            let same_site = left.source_name == right.source_name
                && left.declaration_line == right.declaration_line
                && left.definition == right.definition
                && left.attribute == right.attribute;
            if same_site {
                right.reachable |= left.reachable;
            }
            same_site
        });
        references.dedup_by(|left, right| {
            let same_site = left.source_name == right.source_name
                && left.declaration_line == right.declaration_line
                && left.definition == right.definition
                && left.attribute == right.attribute;
            if same_site {
                right.reachable |= left.reachable;
            }
            same_site
        });
    }
    CatalogAnalysis {
        absence_sensitive_exclusions: sites.into_boxed_slice(),
        lexicon_projections: projections.into_boxed_slice(),
        attribute_references: references.into_boxed_slice(),
        single_token_definitions: single_token.into_boxed_slice(),
    }
}

fn is_single_token(expr: &BoundExpr) -> bool {
    match expr {
        BoundExpr::Token(_) | BoundExpr::ValueTest { .. } => true,
        BoundExpr::Capture { expr, .. } => is_single_token(expr),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::fsm::{CompileLimits, FsmBuilder, PatternSource, compile_catalog};

    fn sites(text: &str) -> Vec<(String, String, usize)> {
        compile_catalog(PatternSource::named("t.lx", text), CompileLimits::default())
            .expect("catalog compiles")
            .analysis
            .absence_sensitive_exclusions()
            .iter()
            .map(|site| {
                (
                    site.definition.to_string(),
                    site.attribute.pattern_key().to_owned(),
                    site.site_count,
                )
            })
            .collect()
    }

    #[test]
    fn every_absence_sensitive_operator_is_recorded() {
        for operator in ["p := [text!=x].", "p := [text!~x].", "p := [text!~ /x/]."] {
            assert_eq!(
                sites(operator),
                vec![("p".to_owned(), "text".to_owned(), 1)],
                "{operator} must be recorded"
            );
        }
    }

    #[test]
    fn a_complemented_operator_is_not_recorded() {
        for operator in [
            "p := [!(text!=x)].",
            "p := [!(text!~x)].",
            "p := [!(text!~ /x/)].",
        ] {
            assert_eq!(sites(operator), vec![], "{operator} must not be recorded");
        }
    }

    #[test]
    fn positive_operators_are_not_recorded() {
        for operator in ["p := [text=x].", "p := [text in {x}].", "p := [text~x]."] {
            assert_eq!(sites(operator), vec![], "{operator} must not be recorded");
        }
    }

    #[test]
    fn repeated_sites_collapse_with_a_count() {
        assert_eq!(
            sites("p := [text!=x] [text!=y]."),
            vec![("p".to_owned(), "text".to_owned(), 2)]
        );
    }

    #[test]
    fn an_exclusion_inside_a_lookaround_is_recorded() {
        assert_eq!(
            sites("p := [] followed_by([text!=x])."),
            vec![("p".to_owned(), "text".to_owned(), 1)]
        );
    }

    #[test]
    fn a_site_is_keyed_by_the_definition_containing_it_not_the_referrer() {
        assert_eq!(
            sites("fragment f := [text!=x].\npattern p := @f."),
            vec![("f".to_owned(), "text".to_owned(), 1)]
        );
    }

    #[test]
    fn an_exclusion_written_directly_in_a_pattern_is_reachable() {
        let output = compile_catalog(
            PatternSource::named("t.lx", "pattern p := [text!=x]."),
            CompileLimits::default(),
        )
        .expect("catalog compiles");

        let site = &output.analysis.absence_sensitive_exclusions()[0];
        assert!(site.reachable, "a pattern is always evaluated");
    }

    fn builder_sites(documents: &[(&str, &str)]) -> Vec<crate::fsm::ExclusionSite> {
        let mut builder = FsmBuilder::new();
        for (name, text) in documents {
            builder
                .add_document(PatternSource::named(name, text))
                .expect("document compiles");
        }
        builder
            .build()
            .expect("catalog compiles")
            .analysis
            .absence_sensitive_exclusions()
            .to_vec()
    }

    #[test]
    fn each_site_carries_the_source_it_was_written_in() {
        let sites = builder_sites(&[
            ("first.lx", "fragment f := [text!=x]."),
            ("second.lx", "pattern p := @f [lemma!=y]."),
        ]);

        let located: Vec<(String, String)> = sites
            .iter()
            .map(|site| (site.source_name.to_string(), site.definition.to_string()))
            .collect();
        assert_eq!(
            located,
            vec![
                ("first.lx".to_owned(), "f".to_owned()),
                ("second.lx".to_owned(), "p".to_owned()),
            ]
        );
        assert!(sites.iter().all(|site| site.declaration_line == 1));
    }

    #[test]
    fn an_unreferenced_fragment_is_recorded_but_not_reachable() {
        let sites = builder_sites(&[(
            "t.lx",
            "fragment orphan := [text!=x].\npattern p := [lemma!=y].",
        )]);

        let reachability: Vec<(String, bool)> = sites
            .iter()
            .map(|site| (site.definition.to_string(), site.reachable))
            .collect();
        assert_eq!(
            reachability,
            vec![("orphan".to_owned(), false), ("p".to_owned(), true)]
        );
    }

    fn references(text: &str) -> Vec<(String, String, usize, bool)> {
        compile_catalog(PatternSource::named("t.lx", text), CompileLimits::default())
            .expect("catalog compiles")
            .analysis
            .attribute_references()
            .iter()
            .map(|site| {
                (
                    site.definition.to_string(),
                    site.attribute.pattern_key().to_owned(),
                    site.site_count,
                    site.reachable,
                )
            })
            .collect()
    }

    #[test]
    fn every_operator_and_polarity_is_a_reference() {
        assert_eq!(
            references("p := [text=x] [!(lemma=y)] [upos!=z]."),
            vec![
                ("p".to_owned(), "lemma".to_owned(), 1, true),
                ("p".to_owned(), "text".to_owned(), 1, true),
                ("p".to_owned(), "upos".to_owned(), 1, true),
            ]
        );
    }

    #[test]
    fn a_same_as_projection_is_a_reference() {
        assert_eq!(
            references("p := (?<u> [upos=ADV]) same_as($u, by=unidic.kana)."),
            vec![
                ("p".to_owned(), "unidic.kana".to_owned(), 1, true),
                ("p".to_owned(), "upos".to_owned(), 1, true),
            ]
        );
    }

    #[test]
    fn where_edges_and_lookaround_bodies_are_references() {
        assert_eq!(
            references(
                "pattern p := (?<s> [upos=NOUN]) followed_by([lemma=だ]) (?<v> [upos=VERB]) \
                 where $v -[nsubj]-> $s."
            ),
            vec![
                ("p".to_owned(), "dep.head".to_owned(), 1, true),
                ("p".to_owned(), "dep.rel".to_owned(), 1, true),
                ("p".to_owned(), "lemma".to_owned(), 1, true),
                ("p".to_owned(), "upos".to_owned(), 2, true),
            ]
        );
    }

    #[test]
    fn anonymous_dependent_predicates_are_attribute_sites() {
        assert_eq!(
            references(
                "pattern p := (?<v> [upos=VERB]) \
                 where $v -[obj]-> [lemma!=x | xpos=名詞]."
            ),
            vec![
                ("p".to_owned(), "dep.head".to_owned(), 1, true),
                ("p".to_owned(), "dep.rel".to_owned(), 1, true),
                ("p".to_owned(), "lemma".to_owned(), 1, true),
                ("p".to_owned(), "upos".to_owned(), 1, true),
                ("p".to_owned(), "xpos".to_owned(), 1, true),
            ]
        );
        assert_eq!(
            sites(
                "pattern p := (?<v> [upos=VERB]) \
                 where $v -[obj]-> [lemma!=x | xpos=名詞]."
            ),
            vec![("p".to_owned(), "lemma".to_owned(), 1)],
        );
    }

    #[test]
    fn lexicon_by_keys_are_references() {
        assert_eq!(
            references("lexicon terms by [text, norm] := {\"大学院\"}."),
            vec![
                ("terms".to_owned(), "norm".to_owned(), 1, true),
                ("terms".to_owned(), "text".to_owned(), 1, true),
            ]
        );
    }

    #[test]
    fn an_orphan_fragments_references_are_not_reachable() {
        assert_eq!(
            references("fragment orphan := [text=x].\npattern p := [lemma=y]."),
            vec![
                ("orphan".to_owned(), "text".to_owned(), 1, false),
                ("p".to_owned(), "lemma".to_owned(), 1, true),
            ]
        );
    }

    #[test]
    fn references_to_filters_by_attribute() {
        let output = compile_catalog(
            PatternSource::named("t.lx", "p := [text=x].\nq := [text=y] [lemma=z]."),
            CompileLimits::default(),
        )
        .expect("catalog compiles");
        let attribute = crate::token_match::AttributeKey::new("text").unwrap();

        let referrers: Vec<String> = output
            .analysis
            .references_to(&attribute)
            .map(|site| site.definition.to_string())
            .collect();
        assert_eq!(referrers, vec!["p".to_owned(), "q".to_owned()]);
    }

    #[test]
    fn single_token_definitions_are_a_lone_token_test_in_catalog_order() {
        let text = "noun := (?<n> [upos=NOUN]).\n\
                    pair := [upos=NOUN] [upos=ADP].\n\
                    every := [].\n\
                    looked := [upos=NOUN] not_followed_by([upos=ADP]).\n\
                    linked := (?<n> [upos=NOUN]) where (?<v> [upos=VERB]) -[obj]-> $n.\n";
        let analysis =
            compile_catalog(PatternSource::named("t.lx", text), CompileLimits::default())
                .expect("catalog compiles")
                .analysis;
        assert_eq!(analysis.single_token_definitions(), ["noun", "every"]);
    }
}
