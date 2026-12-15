//! The projection of a match's graph binding shared by the question API,
//! which serializes it, and the workbench hit detail, which displays it.

use lingrep_core::corpus::conllu::EnhancedNodeId;
use lingrep_core::corpus::document_relations::DocumentBinding;
use lingrep_core::fsm::{GraphBinding, GraphNodeAttribute};
use serde::{Serialize, Serializer};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyWord {
    pub id: String,
    pub text: String,
    pub focused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyView {
    pub head: DependencyWord,
    pub dependent: DependencyWord,
    pub relation: String,
    pub enhanced: bool,
}

impl DependencyView {
    pub(crate) fn new(
        basic: Option<&lingrep_core::fsm::BasicDependency>,
        bindings: &[GraphBinding],
        focus: std::ops::Range<usize>,
        text: impl Fn(usize) -> String,
    ) -> Option<Self> {
        let word = |node: EnhancedNodeId| {
            let (text, focused) = match node {
                EnhancedNodeId::Word { token_index } => {
                    (text(token_index), focus.contains(&token_index))
                }
                EnhancedNodeId::Empty { .. } => (String::new(), false),
            };
            DependencyWord {
                id: node.spelling(),
                text,
                focused,
            }
        };
        if let Some(edge) = basic {
            return Some(Self {
                head: word(EnhancedNodeId::Word {
                    token_index: edge.head,
                }),
                dependent: word(EnhancedNodeId::Word {
                    token_index: edge.dependent,
                }),
                relation: edge.relation.to_string(),
                enhanced: false,
            });
        }
        bindings.iter().find_map(|binding| match binding {
            GraphBinding::Edge {
                head,
                dependent,
                relation,
                ..
            } => Some(Self {
                head: word(*head),
                dependent: word(*dependent),
                relation: relation.to_string(),
                enhanced: true,
            }),
            _ => None,
        })
    }
}

/// Serializes as one `graph_bindings` entry of a question-run row, in its
/// `lingrep.query/v2` form.
#[derive(Clone, Copy)]
pub struct GraphBindingView<'a>(pub &'a GraphBinding);

impl Serialize for GraphBindingView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        lingrep_cli_common::protocol::query::GraphBinding::new(self.0, |_, _| true)
            .serialize(serializer)
    }
}

impl GraphBindingView<'_> {
    pub fn name(&self) -> &str {
        self.0.name()
    }

    pub fn word_id(&self) -> Option<usize> {
        match self.0 {
            GraphBinding::Node {
                node: EnhancedNodeId::Word { token_index },
                ..
            } => Some(token_index + 1),
            _ => None,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self.0 {
            GraphBinding::Node { .. } => "node",
            GraphBinding::Measure { .. } => "measure",
            GraphBinding::Count { .. } => "count",
            GraphBinding::Edge { .. } => "edge",
            GraphBinding::Document { value, .. } => match value.as_ref() {
                DocumentBinding::Endpoint { .. } => "node",
                DocumentBinding::Edge { .. } => "edge",
            },
        }
    }

    /// The bound node, edge endpoints, measurement or count as the hit
    /// detail displays it.
    pub fn identity(&self) -> String {
        match self.0 {
            GraphBinding::Node { node, .. } => node.spelling(),
            GraphBinding::Document { value, .. } => value.to_string(),
            GraphBinding::Measure { value, .. } => value
                .number()
                .map_or_else(|| value.status().to_owned(), |n| n.to_string()),
            GraphBinding::Count { value, .. } => {
                value.map_or_else(|| "—".to_owned(), |count| count.to_string())
            }
            GraphBinding::Edge {
                head, dependent, ..
            } => format!("{} → {}", head.spelling(), dependent.spelling()),
        }
    }

    pub fn missing_value(&self) -> Option<&'static str> {
        match self.0 {
            GraphBinding::Measure { value, .. } if value.number().is_none() => Some(value.status()),
            GraphBinding::Count { value: None, .. } => Some("unknown"),
            _ => None,
        }
    }

    pub fn relation(&self) -> Option<&str> {
        match self.0 {
            GraphBinding::Edge { relation, .. } => Some(relation),
            _ => None,
        }
    }

    pub fn attributes(&self) -> &[GraphNodeAttribute] {
        match self.0 {
            GraphBinding::Node { attributes, .. } => attributes,
            _ => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use lingrep_core::corpus::conllu::EnhancedNodeId;
    use lingrep_core::corpus::document_relations::{DocumentBinding, DocumentEndpoint};
    use lingrep_core::fsm::{GraphBinding, GraphNodeAttribute, Measurement};
    use lingrep_core::token_match::AttributeKey;
    use serde_json::json;

    use super::GraphBindingView;

    fn bindings() -> [GraphBinding; 7] {
        [
            GraphBinding::Node {
                name: "predicate".into(),
                node: EnhancedNodeId::Empty {
                    boundary: 14,
                    subindex: 1,
                },
                attributes: Box::new([GraphNodeAttribute {
                    name: AttributeKey::new("lemma").unwrap(),
                    value: "have".into(),
                }]),
            },
            GraphBinding::Measure {
                name: "mean_distance".into(),
                value: Measurement::Number {
                    sum: 3,
                    count: NonZeroU64::new(2).unwrap(),
                },
            },
            GraphBinding::Measure {
                name: "spread".into(),
                value: Measurement::Empty,
            },
            GraphBinding::Count {
                name: "dependents".into(),
                value: Some(4),
            },
            GraphBinding::Count {
                name: "unbounded".into(),
                value: None,
            },
            GraphBinding::Edge {
                name: "role".into(),
                head: EnhancedNodeId::Empty {
                    boundary: 14,
                    subindex: 1,
                },
                dependent: EnhancedNodeId::Word { token_index: 7 },
                relation: "obl".into(),
            },
            GraphBinding::Document {
                name: "author".into(),
                value: Box::new(DocumentBinding::Endpoint {
                    endpoint: DocumentEndpoint::Referent {
                        referent: "著者".into(),
                    },
                }),
            },
        ]
    }

    #[test]
    fn graph_bindings_serialize_as_tagged_json() {
        let expected = [
            json!({"binding_kind":"node","name":"predicate","node":{"node_kind":"empty","boundary":14,"subindex":1},"attributes":[{"name":"lemma","value":"have"}]}),
            json!({"binding_kind":"measure","name":"mean_distance","value":1.5,"status":"ok"}),
            json!({"binding_kind":"measure","name":"spread","value":null,"status":"empty"}),
            json!({"binding_kind":"count","name":"dependents","value":4}),
            json!({"binding_kind":"count","name":"unbounded","value":null}),
            json!({"binding_kind":"edge","name":"role","head":{"node_kind":"empty","boundary":14,"subindex":1},"dependent":{"node_kind":"word","token_index":7},"relation":"obl"}),
            json!({"binding_kind":"document","name":"author","value":{"kind":"endpoint","endpoint":{"kind":"referent","referent":"著者"}}}),
        ];
        for (binding, expected) in bindings().iter().zip(expected) {
            assert_eq!(
                serde_json::to_string(&GraphBindingView(binding)).unwrap(),
                expected.to_string()
            );
        }
    }

    #[test]
    fn graph_bindings_display_their_kind_identity_relation_and_attributes() {
        let rows: Vec<_> = bindings()
            .iter()
            .map(|binding| {
                let view = GraphBindingView(binding);
                let attributes: Vec<_> = view
                    .attributes()
                    .iter()
                    .map(|attribute| format!("{}={}", attribute.name.as_str(), attribute.value))
                    .collect();
                format!(
                    "{} {} {} {:?} {attributes:?}",
                    view.name(),
                    view.kind(),
                    view.identity(),
                    view.relation()
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                r#"predicate node 14.1 None ["lemma=have"]"#,
                "mean_distance measure 1.5 None []",
                "spread measure empty None []",
                "dependents count 4 None []",
                "unbounded count — None []",
                r#"role edge 14.1 → 8 Some("obl") []"#,
                "author node 著者 None []",
            ]
        );
    }
}
