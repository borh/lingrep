use std::ops::Range;

use tree_sitter::{Node, Parser};
use tree_sitter_lingrep::LANGUAGE;

use super::{
    CompileLimits, FormatError, FormatOutcome, PatternSource, format_pattern_source, validated_tree,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RewriteMode {
    Simplify,
    Normalize,
}

pub struct PatternEdit {
    pub span: Range<usize>,
    pub replacement: String,
}

/// Returns formatted source and non-overlapping suggestions in the original byte coordinates.
pub fn rewrite_pattern_source(
    source: PatternSource<'_>,
    limits: CompileLimits,
    mode: RewriteMode,
) -> Result<(FormatOutcome, Vec<PatternEdit>), FormatError> {
    let tree = validated_tree(source, limits)?;
    let mut parser = Parser::new();
    parser
        .set_language(&LANGUAGE.into())
        .map_err(|_| FormatError::Parser)?;
    let mut pass = Pass {
        source: source.text,
        mode,
        parser,
        edits: Vec::new(),
        variables: Default::default(),
    };
    pass.visit(tree.root_node());
    let mut rewritten = String::new();
    let mut start = 0;
    for edit in &pass.edits {
        rewritten.push_str(
            source
                .text
                .get(start..edit.span.start)
                .expect("ordered tree ranges"),
        );
        // Removing brackets or a group can join adjacent identifiers into one token.
        if !rewritten.ends_with(char::is_whitespace) {
            rewritten.push(' ');
        }
        rewritten.push_str(&edit.replacement);
        if source
            .text
            .get(edit.span.end..)
            .is_some_and(|tail| !tail.starts_with(char::is_whitespace))
        {
            rewritten.push(' ');
        }
        start = edit.span.end;
    }
    rewritten.push_str(source.text.get(start..).expect("tree boundary"));
    let mut formatted =
        format_pattern_source(PatternSource::named(source.name, &rewritten), limits)?;
    formatted.changed = formatted.source != source.text;
    Ok((formatted, pass.edits))
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Term<'a> {
    Equality(&'a str, &'a str),
    Other(String),
}

impl Term<'_> {
    fn source(self) -> String {
        match self {
            Self::Equality(key, value) => format!("{key}={value}"),
            Self::Other(text) => text,
        }
    }
}

struct Pass<'a> {
    variables: std::collections::BTreeMap<&'a str, usize>,
    source: &'a str,
    mode: RewriteMode,
    parser: Parser,
    edits: Vec<PatternEdit>,
}

impl<'a> Pass<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        self.source.get(node.byte_range()).expect("tree byte range")
    }

    fn variable(&mut self, node: Node<'_>) -> String {
        let next = self.variables.len() + 1;
        let name = self.text(node);
        let slot = self.variables.entry(name).or_insert(next);
        format!("${{?v{slot}}}")
    }
    fn visit(&mut self, node: Node<'_>) {
        if node.kind() == "pattern_definition" {
            self.variables.clear();
        }
        if let Some(replacement) = self.replace(node) {
            if replacement != self.text(node) {
                self.edits.push(PatternEdit {
                    span: node.byte_range(),
                    replacement,
                });
            }
            return;
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.visit(child);
        }
    }

    fn replace(&mut self, node: Node<'_>) -> Option<String> {
        let normalize = self.mode == RewriteMode::Normalize;
        let mut changed = normalize;
        match node.kind() {
            "quantifier" => Some(
                match self.text(node) {
                    "{1}" | "{1,1}" => "",
                    "{0,1}" => "?",
                    "{0,}" => "*",
                    "{1,}" => "+",
                    _ => return None,
                }
                .into(),
            ),
            "value_variable" if normalize => Some(self.variable(node)),
            "parenthesized_pattern" | "node_pattern" => {
                if self.text(node).contains('#') {
                    return None;
                }
                let mut atom = node;
                while atom.kind() == "parenthesized_pattern" {
                    atom = atom.named_child(0)?;
                }
                let body = match atom.kind() {
                    "bare_element" if !matches!(self.text(atom), "where" | "measure") => {
                        self.text(atom).to_owned()
                    }
                    "node_pattern" => {
                        let test = atom.named_child(0)?;
                        let predicate = self.predicate(test, &mut changed)?;
                        if expression_position(node)
                            && let Term::Equality("text", word) = predicate
                            && self.bare_word(word)
                        {
                            return Some(word.to_owned());
                        }
                        format!("[{}]", predicate.source())
                    }
                    _ => return None,
                };
                (atom != node || changed).then_some(body)
            }
            "attribute" | "attribute_conjunction" | "test_disjunction"
                if !self.text(node).contains('#') =>
            {
                let term = self.predicate(node, &mut changed)?;
                changed.then(|| term.source())
            }
            "value_set"
                if normalize
                    && !self.text(node).contains('#')
                    && matches!(node.parent()?.kind(), "set_definition" | "attribute") =>
            {
                let mut values = self.values(node);
                values.sort_unstable();
                Some(format!("{{{}}}", values.join(", ")))
            }
            _ => None,
        }
    }

    fn values(&self, set: Node<'_>) -> Vec<&'a str> {
        let mut cursor = set.walk();
        set.named_children(&mut cursor)
            .map(|child| self.text(child))
            .collect()
    }

    fn predicate(&mut self, node: Node<'_>, changed: &mut bool) -> Option<Term<'a>> {
        let normalize = self.mode == RewriteMode::Normalize;
        let first = || node.named_child(0);
        match node.kind() {
            "attribute" => {
                let key = self.text(node.child_by_field_name("attribute")?);
                let op = self.text(node.child_by_field_name("operator")?);
                if let Some(set) = node.child_by_field_name("values") {
                    let mut values = self.values(set);
                    if op == "in"
                        && let [value] = values.as_slice()
                    {
                        *changed = true;
                        return Some(Term::Equality(key, value));
                    }
                    if normalize {
                        values.sort_unstable();
                    }
                    return Some(Term::Other(format!("{key} {op} {{{}}}", values.join(", "))));
                }
                if let Some(value) = node.child_by_field_name("value")
                    && op == "="
                {
                    if value.kind() == "value" {
                        return Some(Term::Equality(key, self.text(value)));
                    }
                    if normalize && value.kind() == "value_variable" {
                        return Some(Term::Other(format!("{key}={}", self.variable(value))));
                    }
                }
                Some(Term::Other(
                    super::render(node, self.source, self.source)
                        .trim_end()
                        .to_owned(),
                ))
            }
            "test_reference" => Some(Term::Other(
                super::render(node, self.source, self.source)
                    .trim_end()
                    .to_owned(),
            )),
            "test_negation" | "parenthesized_test" => {
                let inner = self.predicate(first()?, changed)?.source();
                Some(Term::Other(if node.kind() == "test_negation" {
                    format!("!{inner}")
                } else {
                    format!("({inner})")
                }))
            }
            "test_disjunction" | "attribute_conjunction" => {
                let mut cursor = node.walk();
                let mut terms = node
                    .named_children(&mut cursor)
                    .map(|child| self.predicate(child, changed))
                    .collect::<Option<Vec<_>>>()?;
                let mut seen = std::collections::BTreeSet::new();
                terms.retain(|term| seen.insert(term.clone()));
                *changed |= terms.len() != node.named_child_count();
                if terms.len() == 1 {
                    return terms.pop();
                }
                let disjunction = node.kind() == "test_disjunction";
                if disjunction
                    && let Some(Term::Equality(key, _)) = terms.first()
                    && let Some(mut values) = terms
                        .iter()
                        .map(|term| match term {
                            // Set members must remain unique after escape decoding and NFC.
                            Term::Equality(k, value)
                                if k == key
                                    && !value.contains('\\')
                                    && unicode_normalization::is_nfc(value) =>
                            {
                                Some(*value)
                            }
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()
                {
                    *changed = true;
                    if normalize {
                        values.sort_unstable();
                    }
                    return Some(Term::Other(format!("{key} in {{{}}}", values.join(", "))));
                }
                let mut terms = terms.into_iter().map(Term::source).collect::<Vec<_>>();
                if normalize {
                    terms.sort_unstable();
                }
                Some(Term::Other(terms.join(if disjunction {
                    " | "
                } else {
                    " & "
                })))
            }
            _ => None,
        }
    }

    fn bare_word(&mut self, word: &str) -> bool {
        // Probe after a token so contextual clause keywords are reserved too.
        let probe = format!("p := [] {word}.");
        let Some(tree) = self.parser.parse(&probe, None) else {
            return false;
        };
        let root = tree.root_node();
        !root.has_error()
            && root
                .named_child(0)
                .and_then(|n| n.child_by_field_name("pattern"))
                .and_then(|n| n.named_child(1))
                .is_some_and(|n| n.kind() == "bare_element" && n.byte_range().len() == word.len())
    }
}

fn expression_position(node: Node<'_>) -> bool {
    node.parent().is_some_and(|parent| {
        matches!(
            parent.kind(),
            "pattern_definition"
                | "pattern_sequence"
                | "quantified_pattern"
                | "alternation"
                | "intersection"
                | "named_group"
                | "parenthesized_pattern"
                | "any_order"
                | "preceded_by"
                | "not_preceded_by"
                | "followed_by"
                | "not_followed_by"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsm::compile_catalog;
    use crate::token_match::{TokenAttributeIndex, TokenInfo};

    #[test]
    fn rewrites_keep_full_matches_and_capture_priority() {
        let original = concat!(
            "p := (?<first> ([text=猫]){1}) | (?<second> 猫).\n",
            "q := [upos=NOUN | upos=VERB] [text in {犬}]{0,1}.\n",
            "r := [upos=NOUN & lemma=${?word}] [lemma=${?word}].\n",
            "s := [!(lemma=猫) & text=犬].\n"
        );
        let mut cat = TokenInfo::default();
        cat.set(TokenAttributeIndex::Orth, "猫".into());
        cat.set(TokenAttributeIndex::Pos, "NOUN".into());
        cat.set(TokenAttributeIndex::Lemma, "猫".into());
        let mut dog = TokenInfo::default();
        dog.set(TokenAttributeIndex::Orth, "犬".into());
        let tokens = vec![cat.clone(), cat, dog];
        let matches = |text: &str| {
            compile_catalog(
                PatternSource::named("test.lx", text),
                CompileLimits::default(),
            )
            .expect("valid catalog")
            .matcher
            .try_find_matches(&tokens)
            .expect("matches")
        };
        let before = matches(original);
        assert!(!before.is_empty());
        for mode in [RewriteMode::Simplify, RewriteMode::Normalize] {
            let (after, _) = rewrite_pattern_source(
                PatternSource::named("test.lx", original),
                CompileLimits::default(),
                mode,
            )
            .expect("valid rewrite");
            assert_eq!(matches(&after.source), before);
        }
    }
}
