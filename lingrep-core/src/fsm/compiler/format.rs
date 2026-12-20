mod rewrite;

pub use rewrite::{PatternEdit, RewriteMode, rewrite_pattern_source};

use tree_sitter::{Node, Parser, Point};
use tree_sitter_lingrep::LANGUAGE;

use super::PatternSource;
use super::limits::CompileLimits;
use super::lower::lower_document;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatOutcome {
    pub source: String,
    pub changed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    #[error("invalid lingrep patterns syntax at {line}:{column}")]
    Syntax { line: usize, column: usize },
    #[error("lingrep patterns source uses {actual} bytes; maximum is {maximum}")]
    SourceTooLarge { actual: usize, maximum: usize },
    #[error("lingrep patterns parser initialization failed")]
    Parser,
}

pub fn format_pattern_source(
    source: PatternSource<'_>,
    limits: CompileLimits,
) -> Result<FormatOutcome, FormatError> {
    let tree = validated_tree(source, limits)?;
    let formatted = render(tree.root_node(), source.text);
    Ok(FormatOutcome {
        changed: formatted != source.text,
        source: formatted,
    })
}

fn validated_tree(
    source: PatternSource<'_>,
    limits: CompileLimits,
) -> Result<tree_sitter::Tree, FormatError> {
    let actual =
        source
            .text
            .len()
            .checked_add(source.name.len())
            .ok_or(FormatError::SourceTooLarge {
                actual: usize::MAX,
                maximum: limits.max_source_bytes(),
            })?;
    if actual > limits.max_source_bytes() {
        return Err(FormatError::SourceTooLarge {
            actual,
            maximum: limits.max_source_bytes(),
        });
    }

    let mut parser = Parser::new();
    parser
        .set_language(&LANGUAGE.into())
        .map_err(|_| FormatError::Parser)?;
    let tree = parser.parse(source.text, None).ok_or(FormatError::Parser)?;
    if let Some(point) = first_error(tree.root_node()) {
        return Err(FormatError::Syntax {
            line: point.row + 1,
            column: point.column + 1,
        });
    }
    if let Err(error) = lower_document(&source, &limits) {
        let location = error
            .diagnostics
            .first()
            .map(super::diagnostic::Diagnostic::location);
        return Err(FormatError::Syntax {
            line: location.map_or(1, super::diagnostic::DiagnosticLocation::line),
            column: location.map_or(1, super::diagnostic::DiagnosticLocation::column),
        });
    }

    Ok(tree)
}

#[derive(Clone, Copy)]
struct Leaf<'a> {
    text: &'a str,
    start: usize,
    end: usize,
    starts_statement: bool,
    needs_leading_space: bool,
    tight_after: bool,
    tight_before: bool,
    is_comment: bool,
    /// Fallback indentation in two-space units used when the leaf opens a
    /// line without authored indentation.
    fallback_indent: usize,
}

fn is_block(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "defaults_block" | "bundle_block" | "schema_block" | "policy_block"
    )
}

fn closes_a_level(text: &str) -> bool {
    matches!(text, ")" | "]" | "}")
}

fn render(root: Node<'_>, source: &str) -> String {
    let mut leaves = Vec::new();
    collect_document(root, source, 0, &mut leaves);
    let mut output = String::with_capacity(source.len() + 1);
    let mut previous: Option<Leaf<'_>> = None;

    for index in 0..leaves.len() {
        let leaf = leaves[index];
        let next = leaves.get(index + 1).map(|leaf| leaf.text);
        if let Some(previous) = previous {
            #[expect(
                clippy::string_slice,
                reason = "tree-sitter byte offsets are always char boundaries"
            )]
            let original_gap = &source[previous.end..leaf.start];
            if previous.is_comment || original_gap.contains('\n') {
                trim_end_spaces(&mut output);
                if !output.ends_with('\n') {
                    output.push('\n');
                }
                // Collapse runs of blank lines to one blank line while preserving paragraph breaks.
                let line_breaks = original_gap.matches('\n').count();
                if line_breaks > 1 && !output.ends_with("\n\n") {
                    output.push('\n');
                }
                output.push_str(&indentation_for(original_gap, leaf));
            } else if leaf.starts_statement && previous.text == "." {
                output.push('\n');
                output.push_str(&indentation_for("", leaf));
            } else if leaf.needs_leading_space
                || (!previous.tight_after
                    && !leaf.tight_before
                    && needs_space(previous.text, leaf.text, next, leaf.is_comment))
            {
                output.push(' ');
            }
        }
        output.push_str(leaf.text);
        previous = Some(leaf);
    }
    trim_end_spaces(&mut output);
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    output
}

/// Returns authored leading whitespace if present, or derives fallback
/// indentation from the parse tree.
fn indentation_for(original_gap: &str, leaf: Leaf<'_>) -> String {
    let authored = original_gap
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .trim_end_matches(|c| c != ' ' && c != '\t');
    if !authored.is_empty() {
        return authored.to_owned();
    }
    let level = leaf
        .fallback_indent
        .saturating_sub(usize::from(closes_a_level(leaf.text)));
    " ".repeat(level * 2)
}

/// Walks the document assigning each leaf its fallback indentation level
/// (0 top-level, 1 block entry, +1 continuation).
fn collect_document<'source>(
    node: Node<'_>,
    source: &'source str,
    base: usize,
    leaves: &mut Vec<Leaf<'source>>,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if is_block(child) {
            let mut block = child.walk();
            for entry in child.children(&mut block) {
                if entry.child_count() == 0 && entry.kind() != "comment" {
                    // The block keyword and its `end`.
                    push_leaf(entry, source, base, leaves);
                } else {
                    collect_statement(entry, source, base + 1, leaves);
                }
            }
        } else {
            collect_statement(child, source, base, leaves);
        }
    }
}

/// Emit one statement: its first leaf opens a line at `base`, and every later
/// line it spans is a continuation, one level further in.
fn collect_statement<'source>(
    node: Node<'_>,
    source: &'source str,
    base: usize,
    leaves: &mut Vec<Leaf<'source>>,
) {
    let first = leaves.len();
    collect_leaves(node, source, base + 1, leaves);
    if let Some(leaf) = leaves.get_mut(first) {
        leaf.starts_statement = !leaf.is_comment;
        leaf.fallback_indent = base;
    }
}

fn collect_leaves<'source>(
    node: Node<'_>,
    source: &'source str,
    fallback_indent: usize,
    leaves: &mut Vec<Leaf<'source>>,
) {
    if node.child_count() == 0
        || matches!(
            node.kind(),
            "relation_label" | "deep_relation_label" | "any_relation"
        )
    {
        push_leaf(node, source, fallback_indent, leaves);
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let first = leaves.len();
        collect_leaves(child, source, fallback_indent, leaves);
        if (node.kind() == "path_sequence"
            || node.kind() == "path_choice" && child.kind() == "path_sequence")
            && child.prev_sibling().is_some()
            && let Some(leaf) = leaves.get_mut(first)
        {
            leaf.needs_leading_space = true;
        }
    }
}

fn push_leaf<'source>(
    node: Node<'_>,
    source: &'source str,
    fallback_indent: usize,
    leaves: &mut Vec<Leaf<'source>>,
) {
    let mut start = node.start_byte();
    let end = node.end_byte();
    if start == end {
        return;
    }
    #[expect(
        clippy::string_slice,
        reason = "tree-sitter byte offsets are always char boundaries"
    )]
    let raw = &source[start..end];
    let is_comment = node.kind() == "comment";
    let text = if is_comment {
        raw
    } else {
        raw.trim_start_matches([' ', '\t'])
    };
    start += raw.len() - text.len();
    leaves.push(Leaf {
        text,
        start,
        end,
        starts_statement: false,
        tight_after: node.kind() == "^" && node.parent().is_some_and(|p| p.kind() == "path_step")
            || text == ":"
                && node
                    .parent()
                    .is_some_and(|p| matches!(p.kind(), "named_group" | "graph_node_binding"))
            || node.parent().is_some_and(|p| {
                matches!(
                    (node.kind(), p.kind()),
                    ("span", "span_constraint")
                        | ("relation", "document_relation_constraint")
                        | ("same_entity", "same_entity_constraint")
                        | ("alternate", "alternate_reading_constraint")
                        | ("basic_head", "basic_head_endpoint")
                )
            }),
        tight_before: node.kind() == "@"
            && node.parent().is_some_and(|p| p.kind() == "span_operand"),
        needs_leading_space: (node.kind() == "+"
            && node
                .prev_sibling()
                .is_some_and(|prev| prev.kind() == "relation_kind"))
            || (node.kind() == "any_relation"
                && node
                    .parent()
                    .and_then(|set| set.prev_sibling())
                    .is_some_and(|prev| {
                        matches!(prev.kind(), "relation_kind" | "first" | "last" | "+")
                    }))
            || text == "{"
                && node
                    .parent()
                    .and_then(|map| map.parent())
                    .is_some_and(|p| p.kind() == "interpret_entry"),
        is_comment,
        fallback_indent,
    });
}

fn needs_space(
    previous: &str,
    current: &str,
    next: Option<&str>,
    current_is_comment: bool,
) -> bool {
    if current_is_comment {
        return true;
    }
    if previous == "path(" {
        return false;
    }
    if current == "(=" || previous == "(=" {
        return false;
    }
    // Space `~` and `!~` around regex operands so the operator does not abut `/`.
    if matches!(previous, "~" | "!~") && is_regex(current) {
        return true;
    }
    if matches!(current, "~" | "!~") && next.is_some_and(is_regex) {
        return true;
    }
    // Relation brackets `-[`, `<-[`, `]->`, `]-` bind tightly to their interior like `[` and `]`.
    if matches!(
        current,
        "." | "," | ")" | "]" | "}" | "+" | "*" | "?" | "]->" | "]-"
    ) || matches!(previous, "(" | "[" | "{" | "-[" | "<-[")
    {
        return false;
    }
    // Scalar attribute operators bind tightly to non-regex literals.
    if matches!(current, "=" | "!=" | "~" | "!~") || matches!(previous, "=" | "!=" | "~" | "!~") {
        return false;
    }
    if matches!(current, "-[" | "<-[") {
        return true;
    }
    if current == "::" || previous == "::" {
        return false;
    }
    if current == ":" {
        return false;
    }
    if previous == ":" || previous == "," {
        return true;
    }
    if current == "(" || current == "(?<" {
        // Keep `(` tight only for call-like constructs and `!`; otherwise
        // separate a group from the preceding token.
        return !matches!(
            previous,
            "same_as"
                | "count"
                | "preceded_by"
                | "followed_by"
                | "!preceded_by"
                | "!followed_by"
                | "next_word"
                | "not_preceded_by"
                | "not_followed_by"
                | "segments"
                | "!"
        );
    }
    if current == "[" {
        return !matches!(previous, "(" | "[");
    }
    if current == "{" {
        return matches!(previous, "in" | "any" | ":=");
    }
    // Keep named capture headers `(?<name>` without internal spaces.
    if current == ">" || previous == "(?<" {
        return false;
    }
    // Sigils `@`, `%`, and `$` bind forward to their name; `$` is also the
    // standalone end anchor, so only the trailing edge is tight.
    if matches!(previous, "@" | "%" | "$") {
        return false;
    }
    // `!` binds forward to `(` or `@` while keeping a leading space.
    if previous == "!" {
        return false;
    }
    // Always separate leading sigils from a preceding closing bracket or quantifier.
    if matches!(current, "@" | "%" | "$") {
        return true;
    }
    // Separate a closing delimiter or quantifier from a following word without
    // breaking braced quantifiers such as `(@gap){0,4}`.
    if is_closing(previous) && starts_a_word(current) {
        return true;
    }
    matches!(current, ":=" | "|" | "&" | "in" | "not")
        || matches!(previous, ":=" | "|" | "&" | "in" | "not")
        || (!is_punctuation(previous) && !is_punctuation(current))
}

fn is_regex(text: &str) -> bool {
    text.len() >= 2 && text.starts_with('/') && text.ends_with('/')
}

fn is_closing(text: &str) -> bool {
    matches!(text, ")" | "]" | "}" | "+" | "*" | "?")
        || (text.starts_with('{') && text.ends_with('}'))
}

fn starts_a_word(text: &str) -> bool {
    text.chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
}

fn is_punctuation(text: &str) -> bool {
    matches!(
        text,
        ":=" | "|"
            | "&"
            | "="
            | "!="
            | "~"
            | "!~"
            | ":"
            | ","
            | "."
            | "("
            | ")"
            | "["
            | "]"
            | "{"
            | "}"
            | "+"
            | "*"
            | "?"
    )
}

fn trim_end_spaces(output: &mut String) {
    while output.ends_with([' ', '\t']) {
        output.pop();
    }
}

fn first_error(node: Node<'_>) -> Option<Point> {
    if node.is_error() || node.is_missing() {
        return Some(node.start_position());
    }
    let mut cursor = node.walk();
    node.children(&mut cursor).find_map(first_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formatted(source: &str) -> String {
        format_pattern_source(
            PatternSource::named("lingrep-web.lx", source),
            CompileLimits::default(),
        )
        .expect("test source formats")
        .source
    }

    #[test]
    fn format_preserves_literal_argument_boundaries() {
        let source = r"
test t(x) := lemma = ${x}.
fragment f(x) := [@t(= 犬)] [lemma = ${x}].
p := @f(= 猫)::ending.
";
        let formatted = format_pattern_source(
            PatternSource::named("parameter-format.lx", source),
            CompileLimits::default(),
        )
        .unwrap();
        assert!(formatted.source.contains("[@t(=犬)]"));
        assert!(formatted.source.contains("@f(=猫)::ending"));
        crate::fsm::compiler::compile_catalog(
            PatternSource::named("parameter-format.lx", &formatted.source),
            CompileLimits::default(),
        )
        .unwrap();
    }

    #[test]
    fn crlf_metadata_is_accepted_and_emits_lf() {
        let source = "category: \"test\"\r\n# 語\r\nitem := [upos=VERB].\r\n";
        let output = format_pattern_source(
            PatternSource::named("lingrep-web.lx", source),
            CompileLimits::default(),
        )
        .unwrap();
        assert_eq!(
            output.source,
            "category: \"test\"\n# 語\nitem := [upos=VERB].\n"
        );
    }

    #[test]
    fn expression_intersection_is_spaced_like_its_attribute_namesake() {
        let output = format_pattern_source(
            PatternSource::named(
                "lingrep-web.lx",
                "pattern p := ([text=a&lemma=A]&[text=b])[text=c].\n",
            ),
            CompileLimits::default(),
        )
        .unwrap();
        assert_eq!(
            output.source,
            "pattern p := ([text=a & lemma=A] & [text=b]) [text=c].\n"
        );
    }

    #[test]
    fn ordered_key_paths_keep_source_order_and_canonical_spacing() {
        assert_eq!(
            formatted("key:[$head.span.norm,$collocate.norm]\np:=x."),
            "key: [$head.span.norm, $collocate.norm]\np := x.\n"
        );
    }

    #[test]
    fn named_inclusions_and_qualified_captures_format_without_internal_spaces() {
        assert_eq!(
            formatted("fragment F := (?<v> []).\nkey:[$left :: v.unidic.lemma]\np := @F :: left."),
            "fragment F := (?<v> []).\nkey: [$left::v.unidic.lemma]\np := @F::left.\n"
        );
    }

    #[test]
    fn malformed_source_reports_first_tree_sitter_location() {
        let error = format_pattern_source(
            PatternSource::named("lingrep-web.lx", "ok := [upos=VERB].\nbad := [upos=]."),
            CompileLimits::default(),
        )
        .unwrap_err();
        assert!(matches!(error, FormatError::Syntax { line: 2, .. }));
    }

    #[test]
    fn diagnostic_name_is_charged_to_the_source_budget() {
        let limits = CompileLimits::default()
            .tightened(|draft| draft.max_source_bytes = "lingrep-web.lx".len() + 5)
            .unwrap();
        let error = format_pattern_source(PatternSource::named("lingrep-web.lx", "123456"), limits)
            .unwrap_err();
        assert!(matches!(error, FormatError::SourceTooLarge { .. }));
    }

    #[test]
    fn formats_definition_spacing_without_touching_regex_or_comments() {
        let source =
            "# /not syntax/\n猫 :=([text~/疑う\\/べく/]|犬)+ [upos not in { NOUN,VERB } ] .";
        let output = format_pattern_source(
            PatternSource::named("lingrep-web.lx", source),
            CompileLimits::default(),
        )
        .unwrap();
        assert_eq!(
            output.source,
            "# /not syntax/\n猫 := ([text ~ /疑う\\/べく/] | 犬)+ [upos not in {NOUN, VERB}].\n"
        );
    }

    #[test]
    fn match_mode_operators_are_set_tight_around_a_literal_and_spaced_around_a_regex() {
        let output = format_pattern_source(
            PatternSource::named(
                "lingrep-web.lx",
                "x := [text ~ ない] [unidic.cform !~ /終止形/] [upos = VERB].",
            ),
            CompileLimits::default(),
        )
        .unwrap();
        assert_eq!(
            output.source,
            "x := [text~ない] [unidic.cform !~ /終止形/] [upos=VERB].\n"
        );
    }

    #[test]
    fn adjacent_tokens_keep_the_spacing_that_tells_them_apart() {
        for (input, expected) in [
            (
                "p := (?<t1> []) (?<t2> []).",
                "p := (?<t1> []) (?<t2> []).\n",
            ),
            (
                "p := @KOTO ( [text=が] | [text=も] ) [lemma=知る].",
                "p := @KOTO ([text=が] | [text=も]) [lemma=知る].\n",
            ),
            (
                "p := [text=決して] followed_by([]* @NEG).",
                "p := [text=決して] followed_by([]* @NEG).\n",
            ),
            (
                "p := (?<unit> [unidic.pos1=副詞]) same_as($unit, by=unidic.kana).",
                "p := (?<unit> [unidic.pos1=副詞]) same_as($unit, by=unidic.kana).\n",
            ),
            (
                "p := [unidic.cform~/\\A終止形/] [text~ない].",
                "p := [unidic.cform ~ /\\A終止形/] [text~ない].\n",
            ),
            ("p := (@gap){0,4} [] {1,8}.", "p := (@gap){0,4} []{1,8}.\n"),
        ] {
            assert_eq!(formatted(input), expected, "input: {input}");
        }
    }

    #[test]
    fn line_structure_survives_and_bare_continuations_gain_a_fallback_indent() {
        assert_eq!(
            formatted("a := 猫.\n\n\n\nb := 犬.\n"),
            "a := 猫.\n\nb := 犬.\n"
        );
        assert_eq!(
            formatted("p :=\n      [upos=VERB]\n    | [upos=NOUN].\n"),
            "p :=\n      [upos=VERB]\n    | [upos=NOUN].\n"
        );
        assert_eq!(
            formatted("p :=\n[upos=VERB]\n| [upos=NOUN].\n"),
            "p :=\n  [upos=VERB]\n  | [upos=NOUN].\n"
        );
        assert_eq!(
            formatted("schema\nlayer: string required\nend\n"),
            "schema\n  layer: string required\nend\n"
        );
        assert_eq!(
            formatted("policy\nresolve all rank: [longest, start, end, pattern].\nend\n"),
            "policy\n  resolve all rank: [longest, start, end, pattern].\nend\n"
        );
        assert_eq!(
            formatted(
                "bundle family\nslot: \"one\"\nend\nuse @family\noverride slot: \"two\"\np := x.\n"
            ),
            "bundle family\n  slot: \"one\"\nend\nuse @family\noverride slot: \"two\"\np := x.\n"
        );
        assert_eq!(
            formatted("set S := {\n猫, 犬\n}.\n"),
            "set S := {\n  猫, 犬\n}.\n"
        );
    }

    #[test]
    fn formatting_is_idempotent_for_representative_documents() {
        for source in [
            "x:=[upos=VERB].",
            r#"pair := a:[] []* b:[] where span(phrase, $a.head[feature!="hidden" & memo ~ /a\/b/ & feature not in {"x", y}] <- @S -> $b.head)."#,
            r#"missing := p:[] where not relation(pas, $p.head -["agent"]-> _)."#,
            "x := [text ~ ない] [unidic.cform !~ /終止形/].",
            "category: \"test\"\r\nx := (猫|犬)?.\r\n",
            "defaults\r\n  status: \"experimental\"\r\nend\r\n\r\nx := 猫.\r\n",
            "schema\r\n  layer: string required in {\"S1\"}\r\nend\r\n\r\nlayer: \"S1\"\r\nx := 猫.\r\n",
            "x := preceded_by(猫) [text~/疑う\\/べく/]. # tail",
        ] {
            let once = format_pattern_source(
                PatternSource::named("lingrep-web.lx", source),
                CompileLimits::default(),
            )
            .unwrap()
            .source;
            let twice = format_pattern_source(
                PatternSource::named("lingrep-web.lx", &once),
                CompileLimits::default(),
            )
            .unwrap()
            .source;
            assert_eq!(once, twice, "source: {source}");
        }
    }

    #[hegel::test(test_cases = 300, derandomize = true)]
    fn generated_valid_documents_are_idempotent_and_preserve_catalog(tc: hegel::TestCase) {
        let gap = tc.draw(hegel::generators::sampled_from(vec![" ", "\t", "  "]));
        let eol = tc.draw(hegel::generators::sampled_from(vec!["\n", "\r\n"]));
        let term = tc.draw(hegel::generators::sampled_from(vec![
            "猫",
            "[upos=VERB&unidic.cform!=連用形]",
            "[upos not in {NOUN,VERB}]",
            "(猫|犬)?",
            "preceded_by(猫)",
            "[text~/疑う\\/べく/]",
        ]));
        let source = format!("# 日本語 comment{eol}対象{gap}:={gap}{term}{gap}猫{gap}.{eol}");
        let once = format_pattern_source(
            PatternSource::named("generated.lx", &source),
            CompileLimits::default(),
        )
        .expect("constructed lingrep patterns must format")
        .source;
        let twice = format_pattern_source(
            PatternSource::named("generated.lx", &once),
            CompileLimits::default(),
        )
        .expect("formatted lingrep patterns must format")
        .source;
        assert_eq!(once, twice);

        let original = super::super::compile_catalog(
            PatternSource::named("generated.lx", &source),
            CompileLimits::default(),
        )
        .expect("constructed lingrep patterns must compile");
        let formatted = super::super::compile_catalog(
            PatternSource::named("generated.lx", &once),
            CompileLimits::default(),
        )
        .expect("formatted lingrep patterns must compile");
        assert_eq!(
            original.matcher.patterns().keys().collect::<Vec<_>>(),
            formatted.matcher.patterns().keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_any_token_predicate_formats_as_an_empty_bracket_pair() {
        let output = format_pattern_source(
            PatternSource::named("any-token.lx", "x := [ ] [upos=NOUN] [] ."),
            CompileLimits::default(),
        )
        .unwrap();
        assert_eq!(output.source, "x := [] [upos=NOUN] [].\n");
    }

    #[test]
    fn a_set_declaration_keeps_the_space_after_its_assignment() {
        let output = format_pattern_source(
            PatternSource::named("sets.lx", "set IU := {言う, いう}.\nx := [text in @IU].\n"),
            CompileLimits::default(),
        )
        .expect("formats");
        assert_eq!(
            output.source,
            "set IU := {言う, いう}.\nx := [text in @IU].\n"
        );
    }

    #[test]
    fn regular_path_rewrites_preserve_step_boundaries() {
        let source = "p := v:[] where $v -[path((xcomp | ^conj)* . [upos=VERB] obj)]-> o:[].\n";
        assert_eq!(formatted(source), source);
        let anchor = "p := ^ [upos=VERB].\n";
        assert_eq!(formatted(anchor), anchor);
        let dots = "p := a:[] where $a -[path(. ^. . obj .* | .)]-> b:[].\n";
        assert_eq!(formatted(dots), dots);
        for mode in [RewriteMode::Simplify, RewriteMode::Normalize] {
            let (out, _) = rewrite_pattern_source(
                PatternSource::named("path", source),
                CompileLimits::default(),
                mode,
            )
            .unwrap();
            assert_eq!(out.source, source);
        }
    }

    #[test]
    fn a_relation_bracket_binds_tight_to_its_labels() {
        let source = concat!(
            "pattern p := (?<s> [upos=NOUN]) (?<v> [upos=VERB])\n",
            "  where $v -[nsubj|obl:*]-> $s.\n",
        );
        let output = format_pattern_source(
            PatternSource::named("where.lx", source),
            CompileLimits::default(),
        )
        .expect("formats");
        assert_eq!(
            output.source,
            concat!(
                "pattern p := (?<s> [upos=NOUN]) (?<v> [upos=VERB])\n",
                "  where $v -[nsubj | obl:*]-> $s.\n",
            ),
            "the delimiters bracket; `|` keeps this file's spacing for `|`"
        );
    }

    #[test]
    fn annotation_forms_and_enhanced_paths_keep_their_reference_spacing() {
        let source = concat!(
            "a := v:[] where span(bunsetsu, $v.head@VP -> $v.head@NP).\n",
            "b := a:[] []* b:[] where span(phrase, $a.head@NP <- @S -> $b.head@VP).\n",
            "c := x:[] where relation(pas, $x.head -[\"ガ\"]-> _), same_entity($x.head, _).\n",
            "d := x:[] where alternate($x, [lemma=b]).\n",
            "e := v:[] where $v -[enhanced + obj]-> d:[], $d -[enhanced obj]-> basic_head($v).\n",
            "f := span relation (alternate) same_entity ([]).\n",
        );
        let output = format_pattern_source(
            PatternSource::named("annotation.lx", source),
            CompileLimits::default(),
        )
        .unwrap();
        assert_eq!(output.source, source);
    }

    #[test]
    fn focused_arrows_and_counts_keep_their_delimiters() {
        let source = concat!(
            "p := [] <-[obj*]- [].\n",
            "q := (?<v> []) where count($v -[obj]-> []) as $n.\n",
            "r := (?<v> []) where $v -[enhanced * as $r]-> (?<d> []).\n",
            "s := [] -[comp*@pass]-> _.\n",
        );
        let output = format_pattern_source(
            PatternSource::named("focus.lx", source),
            CompileLimits::default(),
        )
        .unwrap();
        assert_eq!(output.source, source);
    }

    #[test]
    fn a_sigil_binds_tight_to_its_name() {
        let source = "fragment ARU := [text=ある].\n\
                      pattern p := @ARU (?<unit> [upos=ADV]) same_as($unit, by=unidic.kana).\n";
        let output = format_pattern_source(
            PatternSource::named("sigils.lx", source),
            CompileLimits::default(),
        )
        .expect("formats");
        assert!(
            output.source.contains("@ARU"),
            "a reference keeps its sigil tight: {}",
            output.source
        );
        assert!(
            output.source.contains("$unit"),
            "a capture reference keeps its sigil tight: {}",
            output.source
        );
        assert!(
            !output.source.contains("@ "),
            "no sigil is followed by a space: {}",
            output.source
        );
    }

    #[test]
    fn a_sigil_suppresses_only_the_space_after_it() {
        let source = "pattern result := ^ [text=そう] @ARU $.\npattern two := @ARU @DA.\n";
        let output = format_pattern_source(
            PatternSource::named("anchors.lx", source),
            CompileLimits::default(),
        )
        .expect("formats");
        assert!(
            output.source.contains("@ARU $."),
            "the sentence-end anchor keeps the space before it: {}",
            output.source
        );
        assert!(
            output.source.contains("[text=そう] @ARU"),
            "a reference keeps the space before it: {}",
            output.source
        );
        assert!(
            output.source.contains("@ARU @DA"),
            "two adjacent references stay apart: {}",
            output.source
        );
    }

    #[test]
    fn complement_binds_to_its_operand() {
        assert_eq!(
            formatted("test t := text=a.\nfragment f := [unidic.pos1=名詞 &!@t]."),
            "test t := text=a.\nfragment f := [unidic.pos1=名詞 & !@t].\n"
        );
        assert_eq!(
            formatted("fragment f := [!(text=a)]."),
            "fragment f := [!(text=a)].\n"
        );
    }
}
