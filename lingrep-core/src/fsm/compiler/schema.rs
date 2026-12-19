//! Catalog-declared metadata key schema.
//!
//! A `schema` block closes the descriptive key set for its catalog; a catalog
//! without one is unconstrained. Compiler-owned keys
//! ([`POLICY_KEYS`](crate::fsm::policy::POLICY_KEYS),
//! [`ANCHOR_KEY`](crate::fsm::policy::ANCHOR_KEY), and
//! [`MAX_NESTING_KEY`](crate::fsm::policy::MAX_NESTING_KEY)) are allowed
//! without declaration and rejected if declared; `examples` and
//! `counterexamples` may be declared. Requiredness is scoped by visibility.

use compact_str::CompactString;
use serde_json::Value;
use std::collections::HashMap;

use super::model::{DefinitionVisibility, ParsedDefinition, SourceSpan};

/// The value shapes a catalog may declare.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MetadataType {
    String,
    Number,
    Boolean,
    List,
    Map,
}

impl MetadataType {
    pub(crate) const ALL: [Self; 5] = [
        Self::String,
        Self::Number,
        Self::Boolean,
        Self::List,
        Self::Map,
    ];

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|declared| declared.name() == text)
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::List => "list",
            Self::Map => "map",
        }
    }

    fn admits(self, value: &Value) -> bool {
        match self {
            Self::String => value.is_string(),
            Self::Number => value.is_number(),
            Self::Boolean => value.is_boolean(),
            Self::List => value.is_array(),
            Self::Map => value.is_object(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SchemaEntry {
    pub(crate) visibility: Option<DefinitionVisibility>,
    pub(crate) declared: MetadataType,
    pub(crate) required: bool,
    pub(crate) members: Option<Vec<String>>,
    pub(crate) span: SourceSpan,
}

/// Schema declarations for a single catalog.
#[derive(Clone, Debug, Default)]
pub(crate) struct CatalogSchema {
    // Keyed by (key, visibility) so a key may be declared once per visibility;
    // `insert` rejects overlap with an unprefixed entry.
    entries: HashMap<(CompactString, Option<DefinitionVisibility>), SchemaEntry>,
}

enum Declaration<'a> {
    Applies(&'a SchemaEntry),
    WrongVisibility(DefinitionVisibility),
    Undeclared,
}

pub(crate) struct SchemaViolation {
    pub(crate) span: SourceSpan,
    pub(crate) message: String,
}

/// Returns whether the compiler owns `key`'s schema rather than the catalog.
pub(crate) use crate::fsm::policy::compiler_owned_key as compiler_owned;

impl CatalogSchema {
    /// Records a schema declaration, rejecting compiler-owned keys, non-string
    /// `in` enumerations, and overlapping visibility declarations.
    pub(crate) fn insert(
        &mut self,
        key: CompactString,
        entry: SchemaEntry,
    ) -> Result<(), SchemaViolation> {
        if compiler_owned(&key) {
            return Err(SchemaViolation {
                span: entry.span,
                message: format!(
                    "`{key}` is owned by the compiler, whose own grammar types it; a catalog \
                     does not declare it"
                ),
            });
        }
        if entry.members.is_some() && entry.declared != MetadataType::String {
            return Err(SchemaViolation {
                span: entry.span,
                message: format!(
                    "`in {{…}}` enumerates only a `string` declaration; `{key}` is declared \
                     `{}`",
                    entry.declared.name()
                ),
            });
        }
        let conflicts = self.entries.keys().any(|(name, visibility)| {
            *name == key && (visibility.is_none() || entry.visibility.is_none())
        }) || self.entries.contains_key(&(key.clone(), entry.visibility));
        if conflicts {
            return Err(SchemaViolation {
                span: entry.span,
                message: format!(
                    "every definition takes exactly one declaration of `{key}`; declare it once \
                     without a prefix, or once per visibility"
                ),
            });
        }
        self.entries.insert((key, entry.visibility), entry);
        Ok(())
    }

    fn lookup(&self, key: &str, visibility: Option<DefinitionVisibility>) -> Declaration<'_> {
        if let Some(visibility) = visibility
            && let Some(entry) = self
                .entries
                .get(&(CompactString::from(key), Some(visibility)))
        {
            return Declaration::Applies(entry);
        }
        if let Some(entry) = self.entries.get(&(CompactString::from(key), None)) {
            return Declaration::Applies(entry);
        }
        self.entries
            .iter()
            .find(|((name, _), _)| name.as_str() == key)
            .and_then(|((_, declared), _)| declared.map(Declaration::WrongVisibility))
            .unwrap_or(Declaration::Undeclared)
    }
}

/// Validates every definition's effective metadata against `schema`.
///
/// Must run after defaults materialization so keys supplied by `defaults`
/// satisfy `required` declarations.
pub(crate) fn check_definitions(
    schema: &CatalogSchema,
    definitions: &[ParsedDefinition],
) -> Vec<SchemaViolation> {
    let mut violations = Vec::new();
    for definition in definitions {
        for (key, entry) in definition.metadata.iter() {
            if compiler_owned(key) {
                continue;
            }
            let declaration = match schema.lookup(key, definition.visibility()) {
                Declaration::Applies(declaration) => declaration,
                Declaration::Undeclared => {
                    violations.push(SchemaViolation {
                        span: entry.span,
                        message: format!(
                            "`{key}` is not declared by this catalog's `schema` block"
                        ),
                    });
                    continue;
                }
                Declaration::WrongVisibility(declared_for) => {
                    violations.push(SchemaViolation {
                        span: entry.span,
                        message: format!(
                            "`{key}` is declared for `{}` definitions, and `{}` is not one",
                            declared_for.name(),
                            definition.name
                        ),
                    });
                    continue;
                }
            };
            if !declaration.declared.admits(&entry.value) {
                violations.push(SchemaViolation {
                    span: entry.span,
                    message: format!(
                        "`{key}` is declared `{}`, but carries {}",
                        declaration.declared.name(),
                        entry.value
                    ),
                });
                continue;
            }
            if let Some(members) = &declaration.members
                && let Some(text) = entry.value.as_str()
                && !members.iter().any(|member| member == text)
            {
                violations.push(SchemaViolation {
                    span: entry.span,
                    message: format!(
                        "`{key}` is `{text}`, which is not one of the declared values"
                    ),
                });
            }
        }

        for ((key, visibility), declaration) in &schema.entries {
            if !declaration.required {
                continue;
            }
            if visibility.is_some_and(|declared| Some(declared) != definition.visibility()) {
                continue;
            }
            if definition.metadata.contains_key(key) {
                continue;
            }
            violations.push(SchemaViolation {
                // Point at the schema requirement because an absent key has no annotation span.
                span: declaration.span,
                message: format!(
                    "this catalog requires `{key}`, and `{}` does not carry it",
                    definition.name
                ),
            });
        }
    }
    violations
}

#[cfg(test)]
mod tests {
    // Slice test fixtures directly by compiler-reported byte ranges.
    #![allow(clippy::string_slice)]

    use super::super::PatternSource;
    use super::super::limits::CompileLimits;
    use super::super::lower::lower_document;

    fn reject(source: &str) -> String {
        lower_document(
            &PatternSource::named("t.lx", source),
            &CompileLimits::default(),
        )
        .expect_err("source is rejected")
        .to_string()
    }

    fn reject_range(source: &str) -> std::ops::Range<usize> {
        lower_document(
            &PatternSource::named("t.lx", source),
            &CompileLimits::default(),
        )
        .expect_err("source is rejected")
        .diagnostics
        .first()
        .expect("a diagnostic is present")
        .location()
        .byte_range()
    }

    fn reject_at(source: &str) -> &str {
        &source[reject_range(source)]
    }

    fn accept(source: &str) {
        lower_document(
            &PatternSource::named("t.lx", source),
            &CompileLimits::default(),
        )
        .unwrap_or_else(|error| panic!("source must lower: {error}"));
    }

    #[test]
    fn an_undeclared_key_is_rejected_under_a_closed_schema() {
        const SOURCE: &str = "schema\n  layer: string\nend\n\nlayr: \"S1\"\np := x.\n";
        let message = reject(SOURCE);
        assert!(message.contains("`layr` is not declared"), "{message}");
        assert_eq!(reject_at(SOURCE), "layr", "points at the undeclared key");
    }

    #[test]
    fn a_compiler_owned_key_requires_no_declaration() {
        accept("schema\n  layer: string\nend\n\nlayer: \"S1\"\noutput_name: \"pub\"\np := x.\n");
    }

    #[test]
    fn declaring_a_compiler_owned_key_is_an_error() {
        for key in ["output_name", "anchor", "max_nesting"] {
            let source = format!("schema\n  {key}: string\nend\np := x.\n");
            let message = reject(&source);
            assert!(
                message.contains("owned by the compiler"),
                "{key}: {message}"
            );
            assert_eq!(reject_at(&source), key, "points at the schema entry");
        }
    }

    #[test]
    fn examples_and_counterexamples_stay_declarable() {
        accept("schema\n  examples: list\nend\n\nexamples: [\"a\"]\np := x.\n");
        accept("schema\n  counterexamples: list\nend\n\ncounterexamples: [\"a\"]\np := x.\n");
    }

    #[test]
    fn a_type_violation_is_rejected_at_the_offending_key() {
        const SOURCE: &str = "schema\n  layer: string\nend\n\nlayer: 1\np := x.\n";
        let message = reject(SOURCE);
        assert!(message.contains("declared `string`"), "{message}");
        let range = reject_range(SOURCE);
        assert_eq!(&SOURCE[range.clone()], "layer");
        assert!(
            range.start > SOURCE.find("\nend").expect("block ends"),
            "the annotation is reported, not the declaration"
        );
    }

    #[test]
    fn a_map_declaration_admits_a_map_value() {
        accept(
            "schema\n  mining: map required\nend\n\nmining: {corpus: \"a\", tokens: 3}\np := x.\n",
        );
    }

    #[test]
    fn a_map_declaration_rejects_a_non_map_value_at_the_key() {
        const SOURCE: &str = "schema\n  mining: map\nend\n\nmining: [1]\np := x.\n";
        let message = reject(SOURCE);
        assert!(message.contains("declared `map`"), "{message}");
        assert_eq!(reject_at(SOURCE), "mining");
    }

    #[test]
    fn an_unknown_metadata_type_is_named_at_the_type() {
        const SOURCE: &str = "schema\n  layer: strng\nend\np := x.\n";
        let message = reject(SOURCE);
        assert!(
            message.contains("unknown metadata type `strng`"),
            "{message}"
        );
        assert_eq!(reject_at(SOURCE), "strng");
    }

    #[test]
    fn a_value_outside_a_declared_set_is_rejected_at_the_offending_key() {
        const SOURCE: &str = "schema\n  layer: string in {\"S1\"}\nend\n\nlayer: \"S9\"\np := x.\n";
        let message = reject(SOURCE);
        assert!(message.contains("not one of"), "{message}");
        assert_eq!(reject_at(SOURCE), "layer");
    }

    #[test]
    fn in_on_a_non_string_declaration_is_a_schema_error() {
        let message = reject("schema\n  depth: number in {\"1\"}\nend\np := x.\n");
        assert!(message.contains("only a `string`"), "{message}");
    }

    #[test]
    fn a_missing_required_key_reports_the_schema_entry_span() {
        const SOURCE: &str = "schema\n  pattern layer: string required\nend\n\np := x.\n";
        let message = reject(SOURCE);
        assert!(message.contains("requires `layer`"), "{message}");
        let range = reject_range(SOURCE);
        assert_eq!(&SOURCE[range.clone()], "layer");
        assert!(
            range.start < SOURCE.find("\nend").expect("block ends"),
            "the span is inside the schema block, not on the definition"
        );
    }

    #[test]
    fn a_visibility_mismatch_reports_the_offending_annotation() {
        const SOURCE: &str =
            "schema\n  pattern layer: string\nend\n\nlayer: \"S1\"\nfragment f := y.\n";
        let message = reject(SOURCE);
        assert!(message.contains("declared for `pattern`"), "{message}");
        let range = reject_range(SOURCE);
        assert_eq!(&SOURCE[range.clone()], "layer");
        assert!(
            range.start > SOURCE.find("\nend").expect("block ends"),
            "the annotation is reported, not the declaration that constrains it"
        );
    }

    #[test]
    fn a_pattern_scoped_key_is_not_required_of_a_fragment() {
        accept(
            "schema\n  pattern layer: string required\nend\n\nlayer: \"S1\"\np := x.\n\
             fragment f := y.\n",
        );
    }

    #[test]
    fn a_key_may_be_declared_once_per_visibility() {
        accept(
            "schema\n  pattern confidence: string\n  fragment confidence: number\nend\n\n\
             confidence: \"high\"\np := x.\n\nconfidence: 3\nfragment f := y.\n",
        );
    }

    #[test]
    fn an_unprefixed_entry_overlapping_a_prefixed_one_is_an_error() {
        let message = reject("schema\n  layer: string\n  pattern layer: string\nend\np := x.\n");
        assert!(message.contains("exactly one declaration"), "{message}");
    }

    #[test]
    fn a_duplicate_schema_entry_is_an_error() {
        let message = reject("schema\n  layer: string\n  layer: string\nend\np := x.\n");
        assert!(message.contains("exactly one declaration"), "{message}");
    }

    #[test]
    fn a_catalog_without_a_schema_is_unconstrained() {
        accept("anything: \"goes\"\np := x.\n");
    }

    #[test]
    fn an_empty_schema_closes_the_catalog_to_compiler_owned_keys() {
        accept("schema\nend\n\noutput_name: \"pub\"\np := x.\n");
        let message = reject("schema\nend\n\nlayer: \"S1\"\np := x.\n");
        assert!(message.contains("`layer` is not declared"), "{message}");
    }

    #[test]
    fn a_second_schema_block_is_an_error() {
        let message = reject("schema\n  a: string\nend\nschema\n  b: string\nend\np := x.\n");
        assert!(message.contains("one `schema` block"), "{message}");
    }

    #[test]
    fn a_schema_block_after_a_definition_is_an_error() {
        let message = reject("p := x.\nschema\n  a: string\nend\n");
        assert!(message.contains("must precede"), "{message}");
    }

    #[test]
    fn a_default_satisfies_a_requirement() {
        accept(
            "defaults\n  status: \"experimental\"\nend\n\
             schema\n  status: string required\nend\n\np := x.\n",
        );
    }
}
