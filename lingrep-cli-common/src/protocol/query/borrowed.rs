use lingrep_core::corpus::conllu::EnhancedNodeId;
use lingrep_core::fsm::{self, GraphNodeAttribute};
use lingrep_core::token_match::{AttributeKey, TokenSequence};
use serde::{Serialize, Serializer};

use super::{CharSpan, GraphNodeId, SourceSpan};

pub struct Captures<'a> {
    pub captures: &'a [fsm::Capture],
    pub sentence: &'a dyn TokenSequence,
    pub omit_absent_char_span: bool,
}

#[derive(Serialize)]
struct Capture<'a> {
    name: &'a str,
    hygienic_path: &'a str,
    span: SourceSpan,
    #[serde(skip_serializing_if = "Option::is_none")]
    char_span: Option<Option<CharSpan>>,
}

impl Serialize for Captures<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.captures.iter().map(|capture| {
            let char_span = self
                .sentence
                .char_span_for(capture.start..capture.end)
                .map(Into::into);
            Capture {
                name: &capture.name,
                hygienic_path: &capture.path,
                span: SourceSpan {
                    start: capture.start as u64,
                    end: capture.end as u64,
                },
                char_span: if self.omit_absent_char_span {
                    char_span.map(Some)
                } else {
                    Some(char_span)
                },
            }
        }))
    }
}

#[derive(Serialize)]
pub struct LexicalMatch<'a> {
    term: &'a str,
    matched_by: &'a [AttributeKey],
}

impl<'a> From<&'a fsm::LexicalMatch> for LexicalMatch<'a> {
    fn from(value: &'a fsm::LexicalMatch) -> Self {
        Self {
            term: &value.term,
            matched_by: &value.matched_by,
        }
    }
}

pub struct GraphBindings<'a> {
    pub bindings: &'a [fsm::GraphBinding],
    pub published: Option<&'a [AttributeKey]>,
}

impl GraphBindings<'_> {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }
}

impl Serialize for GraphBindings<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(
            self.bindings
                .iter()
                .map(|binding| graph_binding(binding, self.published)),
        )
    }
}

struct NodeAttributes<'a> {
    node: EnhancedNodeId,
    attributes: &'a [GraphNodeAttribute],
    published: Option<&'a [AttributeKey]>,
}

#[derive(Serialize)]
struct NodeAttribute<'a> {
    name: &'a str,
    value: &'a str,
}

impl Serialize for NodeAttributes<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Evidence may widen the projected word attributes. Empty nodes
        // carry their own scalars and always keep them.
        let keys = match self.node {
            EnhancedNodeId::Word { .. } => self.published,
            EnhancedNodeId::Empty { .. } => None,
        };
        serializer.collect_seq(
            self.attributes
                .iter()
                .filter(|attribute| {
                    keys.is_none_or(|keys| {
                        attribute.name.as_str().starts_with("node.")
                            || keys.contains(&attribute.name)
                    })
                })
                .map(|attribute| NodeAttribute {
                    name: attribute.name.pattern_key(),
                    value: attribute.value.as_str(),
                }),
        )
    }
}

#[derive(Serialize)]
#[serde(tag = "binding_kind", rename_all = "snake_case")]
enum Binding<'a> {
    Measure {
        name: &'a str,
        value: Option<f64>,
        status: &'static str,
    },
    Count {
        name: &'a str,
        value: Option<usize>,
    },
    Node {
        name: &'a str,
        node: GraphNodeId,
        attributes: NodeAttributes<'a>,
    },
    Edge {
        name: &'a str,
        head: GraphNodeId,
        dependent: GraphNodeId,
        relation: &'a str,
    },
    Document {
        name: &'a str,
        value: &'a lingrep_core::corpus::document_relations::DocumentBinding,
    },
}

pub fn graph_binding<'a>(
    binding: &'a fsm::GraphBinding,
    published: Option<&'a [AttributeKey]>,
) -> impl Serialize + 'a {
    match binding {
        fsm::GraphBinding::Measure { name, value } => Binding::Measure {
            name: name.as_str(),
            value: value.number(),
            status: value.status(),
        },
        fsm::GraphBinding::Count { name, value } => Binding::Count {
            name: name.as_str(),
            value: *value,
        },
        fsm::GraphBinding::Node {
            name,
            node,
            attributes,
        } => Binding::Node {
            name: name.as_str(),
            node: GraphNodeId::from(*node),
            attributes: NodeAttributes {
                node: *node,
                attributes,
                published,
            },
        },
        fsm::GraphBinding::Document { name, value } => Binding::Document { name, value },
        fsm::GraphBinding::Edge {
            name,
            head,
            dependent,
            relation,
        } => Binding::Edge {
            name: name.as_str(),
            head: GraphNodeId::from(*head),
            dependent: GraphNodeId::from(*dependent),
            relation: relation.as_str(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::Captures;
    use lingrep_core::fsm::Capture;
    use lingrep_core::token_match::TokenInfo;

    #[test]
    fn missing_capture_offsets_are_omitted_from_cli_json_and_null_in_python() {
        let captures = [Capture {
            name: "a".into(),
            path: "p/a".into(),
            start: 0,
            end: 1,
        }];
        let sentence = vec![TokenInfo::default()];
        let project = |omit_absent_char_span| {
            serde_json::json!(Captures {
                captures: &captures,
                sentence: &sentence,
                omit_absent_char_span,
            })
        };
        let mut expected =
            serde_json::json!([{"name":"a","hygienic_path":"p/a","span":{"start":0,"end":1}}]);
        assert_eq!(project(true), expected);
        expected[0]["char_span"] = serde_json::Value::Null;
        assert_eq!(project(false), expected);
    }
}
