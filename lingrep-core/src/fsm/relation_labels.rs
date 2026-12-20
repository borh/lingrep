//! The relation label terms a catalog's dependency clauses and measures name.

use std::collections::BTreeMap;

use compact_str::CompactString;

use super::compiler::model::{
    DependencyLayer, ExecutionDefinition, MeasureSource, PathOp, RelationLabel, RelationLabels,
    RelationStem,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Form {
    Exact,
    Subtypes,
    Family,
}

/// One relation label term and the definitions whose dependency clauses or
/// measures name it. A term with an `@feature` test is not listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelationLabelReference {
    enhanced: bool,
    base: CompactString,
    form: Form,
    definitions: Vec<CompactString>,
}

impl RelationLabelReference {
    /// Whether the term is tested against `dep.enhanced` edges rather than `dep.rel`.
    #[must_use]
    pub const fn is_enhanced(&self) -> bool {
        self.enhanced
    }

    /// The term in catalog syntax: `nsubj`, `nsubj:*`, or `family(nsubj)`.
    #[must_use]
    pub fn authored(&self) -> String {
        match self.form {
            Form::Exact => self.base.to_string(),
            Form::Subtypes => format!("{}:*", self.base),
            Form::Family => format!("family({})", self.base),
        }
    }

    /// The naming definitions in catalog order.
    #[must_use]
    pub fn definitions(&self) -> &[CompactString] {
        &self.definitions
    }

    pub(crate) fn matches(&self, label: &str) -> bool {
        let Some(rest) = label.strip_prefix(self.base.as_str()) else {
            return false;
        };
        let subtype = rest.len() > 1 && rest.starts_with(':');
        match self.form {
            Form::Exact => rest.is_empty(),
            Form::Subtypes => subtype,
            Form::Family => rest.is_empty() || subtype,
        }
    }
}

pub(crate) fn relation_label_references(
    definitions: &[ExecutionDefinition],
) -> Box<[RelationLabelReference]> {
    let mut references: BTreeMap<(bool, CompactString, Form), Vec<CompactString>> = BTreeMap::new();
    for definition in definitions {
        let mut add = |layer: DependencyLayer, labels: &RelationLabels<RelationLabel>| {
            let RelationLabels::Listed(labels) = labels else {
                return;
            };
            let names = |stem: RelationStem| labels.contains(&RelationLabel::Plain(stem));
            for label in labels {
                let RelationLabel::Plain(stem) = label else {
                    continue;
                };
                let form = match stem {
                    RelationStem::Exact(base) if names(RelationStem::SubtypeOf(base.clone())) => {
                        Form::Family
                    }
                    RelationStem::Exact(_) => Form::Exact,
                    RelationStem::SubtypeOf(base) if names(RelationStem::Exact(base.clone())) => {
                        continue;
                    }
                    RelationStem::SubtypeOf(_) => Form::Subtypes,
                };
                let key = (
                    layer == DependencyLayer::Enhanced,
                    stem.declaration_value().clone(),
                    form,
                );
                let referrers = references.entry(key).or_default();
                if referrers.last() != Some(&definition.name) {
                    referrers.push(definition.name.clone());
                }
            }
        };
        for relation in &definition.relations {
            add(DependencyLayer::Basic, &relation.labels);
        }
        for measure in &definition.measures {
            if let MeasureSource::Links { labels, .. } = &measure.source {
                add(DependencyLayer::Basic, labels);
            }
        }
        for relation in &definition.enhanced_relations {
            add(relation.layer, &relation.labels);
            if let Some(labels) = relation.extent.boundary() {
                add(relation.layer, labels);
            }
            for op in relation.regular.as_deref().unwrap_or_default() {
                if let PathOp::Step { labels, .. } = op {
                    add(relation.layer, labels);
                }
            }
        }
    }
    references
        .into_iter()
        .map(
            |((enhanced, base, form), definitions)| RelationLabelReference {
                enhanced,
                base,
                form,
                definitions,
            },
        )
        .collect()
}
