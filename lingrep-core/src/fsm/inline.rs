//! Utilities for compiling inline lingrep patterns source.

use tree_sitter::{Node, Parser};
use tree_sitter_lingrep::LANGUAGE;

use crate::fsm::compiler::source_text::parser_text;

/// Normalizes an inline `--pattern` value into a complete lingrep patterns document.
///
/// If `input` parses as a top-level definition (normal or `fragment`), returns
/// `input` unchanged, or inserts a missing `.` terminator before trailing
/// whitespace so the original suffix survives. Otherwise trims surrounding
/// whitespace and wraps the body as `inline := <body>.`.
pub fn normalize_inline_pattern(input: &str) -> String {
    let parser_source = parser_text(input);
    let mut parser = Parser::new();
    let Ok(()) = parser.set_language(&LANGUAGE.into()) else {
        return wrap_body(input.trim());
    };
    let tree = match parser.parse(parser_source.as_ref(), None) {
        Some(tree) => tree,
        None => return wrap_body(input.trim()),
    };

    if has_definition_child(tree.root_node()) {
        if has_missing_dot(tree.root_node()) {
            insert_terminator_before_trailing_ws(input)
        } else {
            input.to_string()
        }
    } else {
        wrap_body(input.trim())
    }
}

fn insert_terminator_before_trailing_ws(input: &str) -> String {
    let end = input.trim_end().len();
    let mut out = String::with_capacity(input.len() + 1);
    #[expect(
        clippy::string_slice,
        reason = "`trim_end().len()` ends a whole trimmed str, a char boundary"
    )]
    let head = &input[..end];
    out.push_str(head);
    if !out.ends_with('.') {
        out.push('.');
    }
    #[expect(
        clippy::string_slice,
        reason = "same `trim_end().len()` char boundary as `head` above"
    )]
    let tail = &input[end..];
    out.push_str(tail);
    out
}

fn wrap_body(trimmed: &str) -> String {
    let mut out = String::with_capacity(trimmed.len() + 12);
    out.push_str("inline := ");
    out.push_str(trimmed);
    if !trimmed.ends_with('.') {
        out.push('.');
    }
    out
}

// `tree-sitter-lingrep` emits `pattern_definition` directly under `source_file`
// for both normal and `fragment` definitions.
fn has_definition_child(root: Node) -> bool {
    let mut cursor = root.walk();
    root.children(&mut cursor)
        .any(|child| child.kind() == "pattern_definition")
}

fn has_missing_dot(node: Node) -> bool {
    if node.is_missing() && node.kind() == "." {
        return true;
    }
    let mut cursor = node.walk();
    node.children(&mut cursor).any(has_missing_dot)
}

#[cfg(test)]
mod normalize_tests {
    use super::normalize_inline_pattern;

    #[test]
    fn bare_body_gets_header_and_terminator() {
        assert_eq!(
            normalize_inline_pattern("[text=を]"),
            "inline := [text=を]."
        );
    }

    #[test]
    fn bare_body_with_terminator_gets_header_only() {
        assert_eq!(
            normalize_inline_pattern("[text=を]."),
            "inline := [text=を]."
        );
    }

    #[test]
    fn bare_body_with_trailing_newline_is_trimmed_to_body() {
        assert_eq!(
            normalize_inline_pattern("[text=を]\n"),
            "inline := [text=を]."
        );
    }

    #[test]
    fn multi_token_body() {
        assert_eq!(
            normalize_inline_pattern("[upos=VERB] [upos=AUX]+"),
            "inline := [upos=VERB] [upos=AUX]+.",
        );
    }

    #[test]
    fn full_definition_passes_through_byte_for_byte() {
        assert_eq!(
            normalize_inline_pattern("p := [text=を]."),
            "p := [text=を]."
        );
    }

    #[test]
    fn full_definition_preserves_trailing_newline() {
        assert_eq!(
            normalize_inline_pattern("p := [text=を].\n"),
            "p := [text=を].\n"
        );
    }

    #[test]
    fn full_definition_preserves_leading_whitespace() {
        assert_eq!(
            normalize_inline_pattern("  p := [text=を]."),
            "  p := [text=を]."
        );
    }

    #[test]
    fn full_definition_missing_terminator_inserts_dot_before_trailing_newline() {
        assert_eq!(
            normalize_inline_pattern("p := [text=を]\n"),
            "p := [text=を].\n"
        );
    }

    #[test]
    fn fragment_leading_document_is_not_wrapped() {
        let src = "fragment 動詞終止形 := [upos in {VERB, AUX}]+.";
        assert_eq!(normalize_inline_pattern(src), src);
    }

    #[test]
    fn fragment_missing_terminator_keeps_comment_after_inserted_dot() {
        let src = "fragment X := [upos=VERB] # note";
        assert_eq!(
            normalize_inline_pattern(src),
            "fragment X := [upos=VERB] # note."
        );
    }

    #[test]
    fn comment_leading_document_is_not_wrapped() {
        let src = "# header\np := [upos=VERB].";
        assert_eq!(normalize_inline_pattern(src), src);
    }

    #[test]
    fn annotated_document_returned_unchanged_including_trailing_newline() {
        let src = "category: \"x\"\np := [upos=VERB].\n";
        assert_eq!(normalize_inline_pattern(src), src);
    }

    #[test]
    fn one_character_definition_name_is_a_document() {
        assert_eq!(
            normalize_inline_pattern("a := [upos=VERB]."),
            "a := [upos=VERB]."
        );
    }

    #[test]
    fn one_character_definition_missing_terminator_inserts_dot_preserving_suffix() {
        assert_eq!(
            normalize_inline_pattern("a := [upos=VERB]\n"),
            "a := [upos=VERB].\n"
        );
    }

    #[test]
    fn cjk_identifier_definition_is_a_document() {
        assert_eq!(
            normalize_inline_pattern("がある := [upos=VERB]."),
            "がある := [upos=VERB]."
        );
    }

    #[test]
    fn regex_body_with_an_operator_is_a_body() {
        assert_eq!(
            normalize_inline_pattern("[text~/^(a)$/]"),
            "inline := [text~/^(a)$/].",
        );
    }

    #[test]
    fn multiline_document_intact() {
        let src = "a := [upos=VERB].\nb := [upos=NOUN].\n";
        assert_eq!(normalize_inline_pattern(src), src);
    }

    #[test]
    fn multiline_document_missing_final_terminator_inserts_dot_before_newline() {
        assert_eq!(
            normalize_inline_pattern("a := [upos=VERB].\nb := [upos=NOUN]\n"),
            "a := [upos=VERB].\nb := [upos=NOUN].\n",
        );
    }

    #[test]
    fn surrounding_whitespace_trimmed_for_body_only() {
        assert_eq!(
            normalize_inline_pattern("  [text=を]  \n"),
            "inline := [text=を]."
        );
    }

    #[test]
    fn empty_input_yields_empty_inline_definition() {
        assert_eq!(normalize_inline_pattern("   "), "inline := .");
    }
}
