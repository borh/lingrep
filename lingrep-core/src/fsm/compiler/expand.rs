//! Expands definition references into source that can be compiled independently.
//! For named inclusions and literal arguments, retain the authored declaration
//! to preserve its scope.

use tree_sitter::{Node, Parser};
use tree_sitter_lingrep::LANGUAGE;

use super::format::{RewriteMode, format_pattern_source, rewrite_pattern_source};
use super::limits::CompileLimits;
use super::lower::lower_document;
use super::source_text::parser_text;
use super::{CompileError, PatternSource};

/// A definition and its reference-free equivalent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionExpansion {
    /// The definition's authored name, without any sigil.
    pub name: String,
    pub kind: ExpandedDefinitionKind,
    /// The definition exactly as the catalog spells it, whitespace included.
    /// Not reformatted: this is the text the reader is looking at elsewhere.
    pub declaration: String,
    /// The same definition with every reference substituted, present only when
    /// there was at least one reference to substitute. Re-spaced by the
    /// formatter and valid lingrep patterns.
    pub expanded: Option<String>,
    /// The names substituted, in first-appearance order, each once.
    pub references: Box<[String]>,
    /// A recognition-flow SVG of the expanded pattern or fragment, using
    /// application theme styles.
    pub diagram: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpandedDefinitionKind {
    /// An emitting definition: `pattern x := …` or the bare `x := …`.
    Pattern,
    Fragment,
    Lexicon,
    Set,
    Test,
    Group,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ExpandError {
    #[error("invalid lingrep patterns syntax at {line}:{column}")]
    Syntax { line: usize, column: usize },
    #[error("lingrep patterns source uses {actual} bytes; maximum is {maximum}")]
    SourceTooLarge { actual: usize, maximum: usize },
    #[error("expanding {name} exceeds {maximum} bytes")]
    ExpansionTooLarge { name: String, maximum: usize },
    #[error("expanding {name} exceeds {maximum} reference levels")]
    ExpansionTooDeep { name: String, maximum: usize },
    #[error("undefined reference @{name}")]
    UnresolvedReference { name: String },
    #[error("reference cycle: {}", names.join(" -> "))]
    ReferenceCycle { names: Vec<String> },
    #[error("cannot expand @{name} without changing capture paths or reference scope")]
    ScopedReference { name: String },
    #[error("lingrep patterns parser initialization failed")]
    Parser,
}

/// Print one emitting pattern as a normalized declaration that compiles on its own.
/// Reject expansions that lose capture paths, skip rules or publication constraints.
pub fn normalize_expanded_pattern(
    source: PatternSource<'_>,
    limits: CompileLimits,
    name: &str,
) -> Result<String, CompileError> {
    let lowered = super::lower::lower_document_with_stats(&source, &limits)?;
    let program = lowered.program;
    let definition = program
        .definitions
        .iter()
        .find(|definition| definition.name == name)
        .ok_or_else(|| CompileError::new(source.name, format!("no pattern named {name}")))?;
    let unsupported = if program.policy.is_some() {
        Some("policy")
    } else if definition.skip_test.is_some() {
        Some("skip")
    } else if definition.key.is_some() {
        Some("key")
    } else {
        crate::fsm::policy::POLICY_KEYS
            .iter()
            .copied()
            .chain(["within_span", "span_dependency"])
            .find(|key| definition.metadata.contains_key(*key))
    };
    if let Some(feature) = unsupported {
        return Err(CompileError::new(
            source.name,
            format!("cannot expand {name} without its {feature}"),
        ));
    }
    let skipped: std::collections::BTreeSet<_> = program
        .definitions
        .iter()
        .filter(|definition| definition.skip_test.is_some())
        .map(|definition| definition.name.clone())
        .collect();
    super::compile_program(
        program,
        &limits,
        lowered.stats,
        lowered.warnings,
        super::InspectionPlan::default(),
        None,
    )?;

    let tree =
        parse(&parser_text(source.text)).map_err(|error| CompileError::new(source.name, error))?;
    let index = index_definitions(tree.root_node(), source.text);
    let entry = index
        .iter()
        .find(|entry| entry.name == name && entry.kind == ExpandedDefinitionKind::Pattern)
        .ok_or_else(|| {
            CompileError::new(source.name, format!("{name} is not an emitting pattern"))
        })?;
    let mut state = Expansion {
        subject: entry.name,
        out: String::new(),
        path: vec![entry.name],
        references: Vec::new(),
        has_scoped_reference: false,
        standalone: true,
        max_reference_depth: limits.max_nesting_depth(),
    };
    for line in &entry.analytical_entries {
        state.out.push_str(line);
        state.out.push('\n');
    }
    render_definition(entry, &index, source.text, limits, &mut state)
        .map_err(|error| CompileError::new(source.name, error))?;
    if let Some(reference) = state
        .references
        .iter()
        .find(|name| skipped.contains(name.as_str()))
    {
        return Err(CompileError::new(
            source.name,
            format!("cannot expand @{reference} without its skip rule"),
        ));
    }
    let (normalized, _) = rewrite_pattern_source(
        PatternSource::named(source.name, &state.out),
        limits,
        RewriteMode::Normalize,
    )
    .map_err(|error| CompileError::new(source.name, error))?;
    super::compile_catalog(
        PatternSource::named(source.name, &normalized.source),
        limits,
    )?;
    Ok(normalized.source)
}

/// Expand one definition of `source`, by name.
///
/// `Ok(None)` means the catalog compiles and holds no definition of that name —
/// a caller's stale pattern list, not a defect in the source.
pub fn expand_pattern_definition(
    source: PatternSource<'_>,
    limits: CompileLimits,
    name: &str,
) -> Result<Option<DefinitionExpansion>, ExpandError> {
    let actual =
        source
            .text
            .len()
            .checked_add(source.name.len())
            .ok_or(ExpandError::SourceTooLarge {
                actual: usize::MAX,
                maximum: limits.max_source_bytes(),
            })?;
    if actual > limits.max_source_bytes() {
        return Err(ExpandError::SourceTooLarge {
            actual,
            maximum: limits.max_source_bytes(),
        });
    }

    let parser_source = parser_text(source.text);
    let text = parser_source.as_ref();
    let tree = parse(text)?;
    if let Some(node) = first_error(tree.root_node()) {
        let point = node.start_position();
        return Err(ExpandError::Syntax {
            line: point.row + 1,
            column: point.column + 1,
        });
    }
    if let Err(error) = lower_document(&source, &limits) {
        let location = error
            .diagnostics
            .first()
            .map(super::diagnostic::Diagnostic::location);
        return Err(ExpandError::Syntax {
            line: location.map_or(1, super::diagnostic::DiagnosticLocation::line),
            column: location.map_or(1, super::diagnostic::DiagnosticLocation::column),
        });
    }

    let index = index_definitions(tree.root_node(), text);
    let Some(entry) = index.iter().find(|entry| entry.name == name) else {
        return Ok(None);
    };

    let mut authored = String::new();
    for line in &entry.analytical_entries {
        authored.push_str(line);
        authored.push('\n');
    }
    let mut state = Expansion {
        subject: entry.name,
        out: authored.clone(),
        path: vec![entry.name],
        references: Vec::new(),
        has_scoped_reference: false,
        standalone: false,
        max_reference_depth: usize::MAX,
    };
    render_definition(entry, &index, text, limits, &mut state)?;

    // The splice carries whatever spacing the referenced body happened to have,
    // so hand the result to the formatter rather than shipping `@A`'s
    // indentation in the middle of `@B`'s line.
    if state.has_scoped_reference {
        state.references.clear();
    }
    let expanded = (!state.references.is_empty()).then(|| {
        format_pattern_source(PatternSource::named(name, &state.out), limits)
            .map_or_else(|_| state.out.clone(), |outcome| outcome.source)
            .trim_end()
            .to_owned()
    });

    authored.push_str(entry.declaration);
    let expanded_source = expanded.as_deref().unwrap_or(&authored);
    let diagram = render_definition_diagram(expanded_source);

    Ok(Some(DefinitionExpansion {
        name: entry.name.to_owned(),
        kind: entry.kind,
        declaration: authored,
        expanded,
        references: state.references.into_boxed_slice(),
        diagram,
    }))
}

/// One definition's place in the source: what it is called, what kind it is,
/// where its whole declaration sits, and where the body after `:=` sits.
struct Entry<'tree, 'source> {
    name: &'source str,
    kind: ExpandedDefinitionKind,
    /// The authored text of the whole declaration.
    declaration: &'source str,
    analytical_entries: Vec<&'source str>,
    /// The declaration's own node, which is what the renderer walks: a
    /// reference is resolved by descending into the referent's subtree, so the
    /// tree has to outlive the index.
    node: Node<'tree>,
}

fn index_definitions<'tree, 'source>(
    root: Node<'tree>,
    text: &'source str,
) -> Vec<Entry<'tree, 'source>> {
    let mut entries = Vec::new();
    let mut analytical_entries = Vec::new();
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        let kind = match child.kind() {
            "interpret_entry" | "classify_entry" => {
                analytical_entries.push(slice(text, span(child)));
                continue;
            }
            "pattern_definition" => pattern_kind(child, text),
            "lexicon_definition" => ExpandedDefinitionKind::Lexicon,
            "set_definition" => ExpandedDefinitionKind::Set,
            "test_definition" => ExpandedDefinitionKind::Test,
            "group_definition" => ExpandedDefinitionKind::Group,
            _ => continue,
        };
        let Some(name) = child_of_kind(child, "identifier").map(|node| slice(text, span(node)))
        else {
            continue;
        };
        entries.push(Entry {
            name,
            kind,
            declaration: slice(text, span(child)),
            analytical_entries: std::mem::take(&mut analytical_entries),
            node: child,
        });
    }
    entries
}

pub(super) fn expand_indexed_declaration(
    root: Node<'_>,
    text: &str,
    limits: CompileLimits,
    name: &str,
    max_reference_depth: usize,
) -> Result<String, ExpandError> {
    let index = index_definitions(root, text);
    let entry = index
        .iter()
        .find(|entry| entry.name == name)
        .ok_or_else(|| ExpandError::UnresolvedReference {
            name: name.to_owned(),
        })?;
    let mut state = Expansion {
        subject: entry.name,
        out: String::new(),
        path: vec![entry.name],
        references: Vec::new(),
        has_scoped_reference: false,
        standalone: false,
        max_reference_depth,
    };
    render_definition(entry, &index, text, limits, &mut state)?;
    if state.out.len() > limits.max_source_bytes() {
        return Err(ExpandError::ExpansionTooLarge {
            name: name.to_owned(),
            maximum: limits.max_source_bytes(),
        });
    }
    if state.has_scoped_reference {
        Ok(entry.declaration.to_owned())
    } else {
        Ok(state.out)
    }
}

/// A `pattern_definition` carries an optional `definition_kind`; a bare
/// definition has none and emits, exactly like an explicit `pattern`.
fn pattern_kind(node: Node<'_>, text: &str) -> ExpandedDefinitionKind {
    match child_of_kind(node, "definition_kind").map(|kind| slice(text, span(kind))) {
        Some("fragment") => ExpandedDefinitionKind::Fragment,
        _ => ExpandedDefinitionKind::Pattern,
    }
}

/// A definition's body: every child after `:=`, without the terminating `.`.
fn body_nodes<'tree>(node: Node<'tree>) -> Vec<Node<'tree>> {
    let mut cursor = node.walk();
    let all: Vec<Node<'tree>> = node.children(&mut cursor).collect();
    let Some(assign) = all.iter().position(|child| child.kind() == ":=") else {
        return Vec::new();
    };
    all.get(assign + 1..)
        .unwrap_or_default()
        .iter()
        .filter(|child| child.kind() != ".")
        .copied()
        .collect()
}

/// Whether a substituted body has to be parenthesized where it lands.
///
/// A `set_reference` stands where a braced set does and never is. The other two
/// stand where an expression does, and a *composite* one re-associates against
/// whatever surrounds it unless it is bracketed: `@A+` with `A := [x] [y]`
/// means `([x] [y])+`, never `[x] [y]+`. An atomic body is already a unit and
/// gets no parentheses, which is most of them — the tracked catalogs' fragments
/// are overwhelmingly a single `[…]`, and wrapping every one of those turned an
/// expansion into a hedge.
///
/// The one case that is atomic and still needs the brackets is a test behind
/// `!`, because `!` takes `(…)` or `@name` and nothing else, so `[!@T]` with
/// `T := text=x` cannot become `[!text=x]`.
fn needs_parentheses(kind: ReferenceKind, at: Node<'_>, body: &[Node<'_>]) -> bool {
    if kind == ReferenceKind::Set {
        return false;
    }
    // A reference that IS the whole body has nothing around it to re-associate
    // against, so it never needs brackets. This is the common shape of a thin
    // alias — `ている := @VERB_TEIRU.` — and wrapping it put a redundant pair
    // of parentheses around the entire expansion of the first pattern a reader
    // opens.
    if at
        .parent()
        .is_some_and(|parent| parent.kind().ends_with("_definition"))
    {
        return false;
    }
    let [only] = body else {
        return true;
    };
    match kind {
        ReferenceKind::Set => false,
        ReferenceKind::Pattern => !matches!(
            only.kind(),
            "node_pattern"
                | "parenthesized_pattern"
                | "bare_element"
                | "preceded_by"
                | "followed_by"
                | "not_preceded_by"
                | "not_followed_by"
        ),
        ReferenceKind::Test => {
            only.kind() != "attribute"
                || at
                    .parent()
                    .is_some_and(|parent| parent.kind() == "test_negation")
        }
    }
}

/// Render a definition with every reference resolved, depth first.
///
/// Recursive rather than pass-based because the recursion *is* the cycle check:
/// `path` holds the names currently being expanded, so `@A` reaching itself is
/// caught at the reference that closes the loop and named there. Nothing else
/// in this module would catch it — the preflight lowers the document, which
/// checks syntax and shape, and leaves reference resolution to `bind`.
fn render_definition<'source>(
    entry: &Entry<'_, 'source>,
    index: &[Entry<'_, 'source>],
    text: &'source str,
    limits: CompileLimits,
    state: &mut Expansion<'source>,
) -> Result<(), ExpandError> {
    let mut cursor = entry.node.walk();
    let children: Vec<Node<'_>> = entry.node.children(&mut cursor).collect();
    render_children(&children, index, text, limits, false, state)
}

/// The body alone: everything after `:=`, without the terminating `.`.
fn render_body<'source>(
    entry: &Entry<'_, 'source>,
    index: &[Entry<'_, 'source>],
    text: &'source str,
    limits: CompileLimits,
    state: &mut Expansion<'source>,
) -> Result<(), ExpandError> {
    render_children(&body_nodes(entry.node), index, text, limits, true, state)
}

fn render_children<'source>(
    children: &[Node<'_>],
    index: &[Entry<'_, 'source>],
    text: &'source str,
    limits: CompileLimits,
    inlined: bool,
    state: &mut Expansion<'source>,
) -> Result<(), ExpandError> {
    let mut previous: Option<usize> = None;
    for child in children {
        if let Some(end) = previous {
            let gap = slice(text, (end, child.start_byte()));
            if inlined {
                // A substituted body is collapsed to one line. It carried the
                // line breaks and indentation of wherever it was *declared*,
                // which mean nothing at the point it is spliced into — the
                // ragged result is the whole reason this is not the author's
                // gap. The emitting definition's own line structure survives,
                // because it is rendered with `inlined` false.
                if !gap.is_empty() {
                    state.out.push(' ');
                }
            } else {
                state.out.push_str(gap);
            }
        }
        render_node(*child, index, text, limits, inlined, state)?;
        previous = Some(child.end_byte());
    }
    Ok(())
}

fn render_node<'source>(
    node: Node<'_>,
    index: &[Entry<'_, 'source>],
    text: &'source str,
    limits: CompileLimits,
    inlined: bool,
    state: &mut Expansion<'source>,
) -> Result<(), ExpandError> {
    if state.out.len() > limits.max_source_bytes() {
        return Err(ExpandError::ExpansionTooLarge {
            name: state.subject.to_owned(),
            maximum: limits.max_source_bytes(),
        });
    }

    if inlined && state.standalone {
        match node.kind() {
            "named_group" | "where_clause" | "focused_dependency" | "measure_clause" => {
                return Err(ExpandError::ScopedReference {
                    name: state.path.last().unwrap_or(&state.subject).to_string(),
                });
            }
            "comment" => return Ok(()),
            _ => {}
        }
    }
    let path_step = node.kind() == "path_step";
    let reference = if path_step {
        node.child_by_field_name("label").unwrap_or(node)
    } else {
        node
    };
    if let Some(kind) = reference_kind(reference) {
        state.has_scoped_reference |= node.kind() == "named_pattern_reference"
            || node.child_by_field_name("argument").is_some();
        let name =
            child_of_kind(reference, "identifier").map(|identifier| slice(text, span(identifier)));
        let Some(name) = name else {
            state.out.push_str(slice(text, span(node)));
            return Ok(());
        };
        let Some(entry) = index.iter().find(|entry| entry.name == name) else {
            return Err(ExpandError::UnresolvedReference {
                name: name.to_owned(),
            });
        };
        if state.standalone && state.has_scoped_reference {
            return Err(ExpandError::ScopedReference {
                name: name.to_owned(),
            });
        }
        if state.path.contains(&name) {
            let mut names: Vec<String> = state.path.iter().map(|open| (*open).to_owned()).collect();
            names.push(name.to_owned());
            return Err(ExpandError::ReferenceCycle { names });
        }
        if state.path.len() >= state.max_reference_depth {
            return Err(ExpandError::ExpansionTooDeep {
                name: state.subject.to_owned(),
                maximum: state.max_reference_depth,
            });
        }

        if !state.references.iter().any(|seen| seen == name) {
            state.references.push(name.to_owned());
        }
        state.path.push(entry.name);
        if kind == ReferenceKind::Set && (in_label_set(node) || path_step) {
            if path_step {
                state.out.push('(');
            }
            render_label_terms(
                entry,
                text,
                state,
                path_step,
                node.child_by_field_name("inverse").is_some(),
            );
            if path_step {
                state.out.push(')');
            }
            state.path.pop();
            return Ok(());
        }
        let body = body_nodes(entry.node);
        let parenthesize = if state.standalone
            && node
                .parent()
                .is_some_and(|parent| parent.kind() == "node_pattern")
        {
            false
        } else if state.standalone
            && let [word] = body.as_slice()
            && word.kind() == "bare_element"
        {
            matches!(slice(text, span(*word)), "where" | "measure")
        } else {
            needs_parentheses(kind, node, &body)
        };
        if state.standalone
            && kind == ReferenceKind::Pattern
            && !state.out.ends_with(char::is_whitespace)
        {
            state.out.push(' ');
        }
        if parenthesize {
            state.out.push('(');
        }
        render_body(entry, index, text, limits, state)?;
        if parenthesize {
            state.out.push(')');
        }
        state.path.pop();
        return Ok(());
    }

    if node.child_count() == 0 || matches!(node.kind(), "relation_label" | "deep_relation_label") {
        state.out.push_str(slice(text, span(node)));
        return Ok(());
    }
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
    render_children(&children, index, text, limits, inlined, state)
}

/// Whether this reference sits in a `where` clause's relation bracket.
fn in_label_set(node: Node<'_>) -> bool {
    node.parent()
        .is_some_and(|parent| parent.kind() == "label_set")
}

/// A `set` spliced into a relation bracket: its members, joined by `|`.
///
/// Everywhere else a `set_reference` stands exactly where a braced set stands,
/// so the declaration's own `{…}` *is* the substitution and
/// [`needs_parentheses`] says so. A relation bracket is the one place that is
/// not true: `-[@S|obl]->` holds `|`-separated **terms**, so splicing the
/// braces would give `-[{nsubj, obj}|obl]->`, which does not parse — and this
/// module's contract is that an expansion re-compiles. The members joined by
/// `|` do parse, and they are what `bind` expands the reference to anyway, so
/// the text and the compiled meaning stay the same thing.
fn render_label_terms(
    entry: &Entry<'_, '_>,
    text: &str,
    state: &mut Expansion<'_>,
    path: bool,
    inverse: bool,
) {
    let Some(members) = child_of_kind(entry.node, "value_set") else {
        return;
    };
    let mut cursor = members.walk();
    let mut first = true;
    for member in members.named_children(&mut cursor) {
        if !first {
            state.out.push('|');
        }
        first = false;
        if inverse {
            state.out.push('^');
        }
        let term = slice(text, span(member));
        if path
            && let Some(base) = term.strip_suffix('*')
            && !base.ends_with(':')
        {
            state.out.push_str("family(");
            state.out.push_str(base);
            state.out.push(')');
        } else {
            state.out.push_str(term);
        }
    }
}

/// What is being expanded, what has been substituted, and which names are open.
struct Expansion<'source> {
    subject: &'source str,
    out: String,
    path: Vec<&'source str>,
    references: Vec<String>,
    has_scoped_reference: bool,
    standalone: bool,
    max_reference_depth: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReferenceKind {
    Pattern,
    Test,
    Set,
}

fn reference_kind(node: Node<'_>) -> Option<ReferenceKind> {
    match node.kind() {
        "pattern_reference" | "named_pattern_reference" => Some(ReferenceKind::Pattern),
        "test_reference" => Some(ReferenceKind::Test),
        "set_reference" => Some(ReferenceKind::Set),
        _ => None,
    }
}

fn parse(text: &str) -> Result<tree_sitter::Tree, ExpandError> {
    let mut parser = Parser::new();
    parser
        .set_language(&LANGUAGE.into())
        .map_err(|_| ExpandError::Parser)?;
    parser.parse(text, None).ok_or(ExpandError::Parser)
}

fn first_error(node: Node<'_>) -> Option<Node<'_>> {
    if node.is_error() || node.is_missing() {
        return Some(node);
    }
    let mut cursor = node.walk();
    node.children(&mut cursor).find_map(first_error)
}

fn child_of_kind<'tree>(node: Node<'tree>, kind: &str) -> Option<Node<'tree>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| child.kind() == kind)
}

fn span(node: Node<'_>) -> (usize, usize) {
    (node.start_byte(), node.end_byte())
}

#[expect(
    clippy::string_slice,
    reason = "tree-sitter byte offsets are always char boundaries"
)]
fn slice(text: &str, at: (usize, usize)) -> &str {
    // Tree-sitter byte offsets are always char boundaries, and `at` only ever
    // comes from one.
    &text[at.0..at.1]
}

/// Returns an SVG using application theme styles, chaining definitions in source
/// order, or `None` if parsing or rendering fails.
pub fn render_definition_diagram(source: &str) -> Option<String> {
    super::diagram::render_embedded_definition_diagram(source).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsm::compiler::compile_catalog;

    #[test]
    fn expansion_keeps_the_authored_declaration_when_inlining_would_change_scope() {
        let source =
            "fragment F := (?<v> []).\nfragment G := @F::left same_as($left::v).\np := @G @G.";
        let result = expansion(source, "p");
        assert_eq!(result.declaration, "p := @G @G.");
        assert_eq!(result.expanded, None);
        assert!(result.references.is_empty());
    }

    #[test]
    fn expansion_keeps_references_with_literal_arguments_in_their_authored_scope() {
        let source = concat!(
            "test t(x) := lemma=${x}.\n",
            "fragment F := [@t(=猫)].\n",
            "p := @F.\n",
        );
        let result = expansion(source, "p");
        assert_eq!(result.declaration, "p := @F.");
        assert_eq!(result.expanded, None);
    }

    fn expansion(source: &str, name: &str) -> DefinitionExpansion {
        expand_pattern_definition(
            PatternSource::named("test.lx", source),
            CompileLimits::default(),
            name,
        )
        .expect("source must expand")
        .expect("definition must be present")
    }

    #[test]
    fn a_chain_of_fragments_resolves_to_one_self_contained_definition() {
        let source = concat!(
            "fragment INNER := [upos=VERB] [upos=NOUN].\n",
            "fragment OUTER := @INNER [text=を].\n",
            "pattern top := @OUTER [lemma=する].\n",
        );
        let expansion = expansion(source, "top");

        assert_eq!(expansion.kind, ExpandedDefinitionKind::Pattern);
        assert_eq!(expansion.declaration, "pattern top := @OUTER [lemma=する].");
        assert_eq!(
            expansion.expanded.as_deref(),
            Some("pattern top := (([upos=VERB] [upos=NOUN]) [text=を]) [lemma=する].")
        );
        // First-appearance order, each once: `OUTER` is reached first even
        // though `INNER` is the deeper of the two.
        assert_eq!(&*expansion.references, ["OUTER", "INNER"]);
    }

    #[test]
    fn expanding_a_pattern_preserves_only_its_own_analytical_preamble() {
        let source = concat!(
            "interpret $old as helper {unused: true}\nbase := (?<old> [text=x]).\n",
            "interpret $ending as tense {past: true}\nnote: \"description\"\nclassify by tense\n",
            "p := (?<ending> @base).\n"
        );
        let expanded = expansion(source, "p");
        let preamble = "interpret $ending as tense {past: true}\nclassify by tense\n";
        assert!(expanded.declaration.starts_with(preamble));
        let text = expanded.expanded.unwrap();
        assert!(text.starts_with(preamble));
        assert!(!text.contains("as helper"));
        compile_catalog(
            PatternSource::named("expansion", &text),
            CompileLimits::default(),
        )
        .unwrap();
    }

    /// The output is lingrep patterns, not a description of it. This is the property the
    /// whole textual approach rests on, so it is asserted against the compiler
    /// rather than against a string.
    #[test]
    fn an_expansion_compiles_and_needs_no_further_expansion() {
        let source = concat!(
            "fragment A := [upos=VERB] | [upos=ADJ].\n",
            "test T := unidic.pos1=助詞.\n",
            "set S := {動詞, 助動詞}.\n",
            "pattern p := @A+ [!@T] [unidic.pos1 in @S].\n",
        );
        let expansion = expansion(source, "p");
        let expanded = expansion.expanded.expect("references must be substituted");

        assert!(!expanded.contains('@'), "{expanded}");
        compile_catalog(
            PatternSource::named("expanded.lx", &expanded),
            CompileLimits::default(),
        )
        .expect("an expansion must compile on its own");
    }

    /// `@A+` with `A := [x] [y]` is `([x] [y])+`. Splicing the body bare would
    /// quantify only its last element, which is a different pattern that still
    /// compiles — the failure mode a parenthesis-free splice hides.
    #[test]
    fn a_quantified_reference_keeps_the_whole_body_under_its_quantifier() {
        let source = "fragment A := [upos=VERB] [upos=NOUN].\npattern p := @A+.\n";
        assert_eq!(
            expansion(source, "p").expanded.as_deref(),
            Some("pattern p := ([upos=VERB] [upos=NOUN])+.")
        );
    }

    /// An atomic body is spliced bare. Wrapping every reference turned an
    /// expansion into a hedge — the tracked catalogs' fragments are
    /// overwhelmingly a single `[…]`, so nearly every parenthesis in the output
    /// was noise around something already a unit.
    #[test]
    fn an_atomic_body_is_substituted_without_parentheses() {
        let source = concat!(
            "fragment ONE := [upos=VERB].\n",
            "fragment GROUPED := ([upos=NOUN] | [upos=ADJ]).\n",
            "fragment SEQ := [upos=ADV] [upos=PART].\n",
            "pattern p := @ONE @GROUPED @SEQ.\n",
        );
        assert_eq!(
            expansion(source, "p").expanded.as_deref(),
            Some("pattern p := [upos=VERB] ([upos=NOUN] | [upos=ADJ]) ([upos=ADV] [upos=PART]).")
        );
    }

    /// A thin alias expands to its referent, not to a bracketed copy of it.
    #[test]
    fn a_reference_that_is_the_whole_body_needs_no_parentheses() {
        let source = "fragment SEQ := [text in {て, で}] [lemma=居る].\nている := @SEQ.\n";
        assert_eq!(
            expansion(source, "ている").expanded.as_deref(),
            Some("ている := [text in {て, で}] [lemma=居る].")
        );
    }

    /// A substituted body is collapsed to one line, and the emitting
    /// definition's own line structure is kept.
    ///
    /// A fragment carries the indentation of wherever it was *declared*, which
    /// means nothing where it is spliced: keeping it produced output ragged
    /// enough to be unreadable on `patterns/argument-structure/double-wo.lx`, whose fragments run
    /// four hand-indented lines each.
    #[test]
    fn a_multi_line_body_is_collapsed_where_it_lands() {
        let source = concat!(
            "fragment WIDE :=\n    [upos=NOUN]\n  | [upos=ADJ].\n",
            "pattern p :=\n  @WIDE\n  [lemma=だ].\n",
        );
        assert_eq!(
            expansion(source, "p").expanded.as_deref(),
            Some("pattern p :=\n  ([upos=NOUN] | [upos=ADJ])\n  [lemma=だ].")
        );
    }

    /// A set reference stands where a braced set does, so it is substituted
    /// bare — parenthesizing it would not parse.
    #[test]
    fn a_set_reference_is_substituted_without_parentheses() {
        let source = "set CONTENT := {動詞, 助動詞}.\npattern p := [unidic.pos1 in @CONTENT].\n";
        assert_eq!(
            expansion(source, "p").expanded.as_deref(),
            Some("pattern p := [unidic.pos1 in {動詞, 助動詞}].")
        );
    }

    #[test]
    fn regular_path_expansion_preserves_direction_and_scope() {
        let source = "set C := {xcomp, ccomp}. p := v:[] where $v -[path(^@C+ @C obj)]-> o:[].";
        let expanded = expansion(source, "p").expanded.unwrap();
        assert!(
            expanded.contains("path((^xcomp | ^ccomp)+ (xcomp | ccomp) obj)"),
            "{expanded}"
        );
        compile_catalog(
            PatternSource::named("expanded", &expanded),
            CompileLimits::default(),
        )
        .unwrap();
    }

    /// The one place the braces are the wrong substitution.
    ///
    /// A relation bracket holds `|`-separated terms, not a braced set, so the
    /// splice the test above pins would produce `-[{nsubj, obj}|obl]->` and
    /// break this module's contract that an expansion re-compiles. The
    /// compilation is half the assertion for exactly that reason.
    #[test]
    fn a_set_reference_in_a_relation_bracket_is_substituted_as_label_terms() {
        let source = concat!(
            "set CORE := {nsubj, obj}.\n",
            "pattern p := (?<a> [upos=NOUN]) (?<v> [upos=VERB])\n",
            "  where $v -[@CORE|obl]-> $a.\n",
        );
        let expanded = expansion(source, "p")
            .expanded
            .expect("the set reference must be substituted");
        assert!(
            // Joined by `|` here and re-spaced by the formatter, which gives
            // `|` the spacing it gives every other `|`.
            expanded.contains("-[nsubj | obj | obl]->"),
            "the members must be joined as terms: {expanded}"
        );
        compile_catalog(
            PatternSource::named("expanded.lx", &expanded),
            CompileLimits::default(),
        )
        .expect("a label-set expansion must compile");
    }

    /// A test reference is parenthesized, which is what keeps `!` in front of
    /// an operand it accepts: `!` takes `(…)` or `@name` and nothing else, so
    /// a bare splice of `text=x` into `[!@T]` would not compile.
    #[test]
    fn a_negated_test_reference_keeps_the_parentheses_its_operand_needs() {
        let source = "test T := unidic.pos1=助詞.\npattern p := [!@T].\n";
        let expanded = expansion(source, "p")
            .expanded
            .expect("the test reference must be substituted");
        assert_eq!(expanded, "pattern p := [!(unidic.pos1=助詞)].");
        compile_catalog(
            PatternSource::named("expanded.lx", &expanded),
            CompileLimits::default(),
        )
        .expect("a negated test expansion must compile");
    }

    #[test]
    fn a_definition_standing_on_nothing_reports_no_expansion() {
        let expansion = expansion("pattern p := [upos=VERB].\n", "p");
        assert_eq!(expansion.expanded, None);
        assert!(expansion.references.is_empty());
    }

    #[test]
    fn every_definition_kind_is_named() {
        let source = concat!(
            "pattern p := [upos=VERB].\n",
            "bare := [upos=NOUN].\n",
            "fragment f := [upos=ADJ].\n",
            "set s := {a}.\n",
            "test t := text=x.\n",
            "layer: \"S1\"\n",
            "pattern q := [upos=ADV].\n",
            "group g := layer = \"S1\".\n",
            "lexicon l by [text] := {\"語\"}.\n",
        );
        for (name, kind) in [
            ("p", ExpandedDefinitionKind::Pattern),
            ("bare", ExpandedDefinitionKind::Pattern),
            ("f", ExpandedDefinitionKind::Fragment),
            ("s", ExpandedDefinitionKind::Set),
            ("t", ExpandedDefinitionKind::Test),
            ("g", ExpandedDefinitionKind::Group),
            ("l", ExpandedDefinitionKind::Lexicon),
        ] {
            assert_eq!(expansion(source, name).kind, kind, "definition {name}");
        }
    }

    #[test]
    fn an_absent_name_is_not_an_error() {
        let outcome = expand_pattern_definition(
            PatternSource::named("test.lx", "pattern p := [upos=VERB].\n"),
            CompileLimits::default(),
            "absent",
        )
        .expect("the catalog compiles");
        assert_eq!(outcome, None);
    }

    #[test]
    fn a_source_that_does_not_parse_is_refused_by_location() {
        let error = expand_pattern_definition(
            PatternSource::named("test.lx", "pattern p := [upos=VERB].\nq := [upos=].\n"),
            CompileLimits::default(),
            "p",
        )
        .expect_err("a syntax error must be refused");
        assert!(
            matches!(error, ExpandError::Syntax { line: 2, .. }),
            "{error}"
        );
    }

    #[test]
    fn an_undefined_reference_is_refused_only_when_the_expansion_reaches_it() {
        let source = "pattern p := [upos=VERB].\nq := @missing.\n";
        assert!(
            expansion(source, "p").expanded.is_none(),
            "p stands on nothing and must expand"
        );

        let error = expand_pattern_definition(
            PatternSource::named("test.lx", source),
            CompileLimits::default(),
            "q",
        )
        .expect_err("q stands on a name that does not exist");
        assert!(
            matches!(error, ExpandError::UnresolvedReference { ref name } if name == "missing"),
            "{error}"
        );
    }

    #[test]
    fn a_reference_cycle_is_refused_with_the_path_that_closes_it() {
        let error = expand_pattern_definition(
            PatternSource::named(
                "test.lx",
                "fragment a := [upos=VERB] @b.\nfragment b := @a.\npattern p := @a.\n",
            ),
            CompileLimits::default(),
            "p",
        )
        .expect_err("a cycle must be refused");
        assert!(
            matches!(error, ExpandError::ReferenceCycle { ref names } if names == &["p", "a", "b", "a"]),
            "{error}"
        );
    }

    #[test]
    fn expansion_preserves_dependency_family_matches() {
        use crate::corpus::conllu;

        let words = "1\tI\tI\tPRON\t_\t_\t2\tnsubj\t_\t_\n\
                     2\tsee\tsee\tVERB\t_\t_\t0\troot\t_\t_\n\
                     3\tit\tit\tPRON\t_\t_\t2\tobj:main\t_\t_\n";
        let sentence = conllu::Reader::new(words.as_bytes(), "test")
            .next()
            .expect("one sentence")
            .expect("valid CoNLL-U");
        let limits = CompileLimits::default();
        let run = |source: &str| {
            let catalog = compile_catalog(PatternSource::named("test.lx", source), limits)
                .expect("valid pattern")
                .matcher;
            let bound = catalog.bind(&conllu::token_schema()).expect("valid schema");
            let tokens = sentence.project(bound.projection()).expect("project");
            bound.find_matches(&tokens).expect("match")
        };
        for source in [
            "p := [] <-[obj*]- [].",
            "p := [] -[obj*|iobj]-> (?<o> []).",
            "p := (?<v> []) where count($v -[obj*]-> []) as $n.",
        ] {
            let expanded =
                normalize_expanded_pattern(PatternSource::named("test.lx", source), limits, "p")
                    .expect("valid expansion");
            let expected = run(source);
            assert!(!expected.is_empty(), "{source}");
            assert_eq!(run(&expanded), expected, "{source} expanded to {expanded}");
        }
    }

    #[test]
    fn standalone_expansion_keeps_clause_keywords_in_expression_position() {
        let source = "fragment f := where. fragment g := measure. p := 猫 @f @g.";
        let expanded = normalize_expanded_pattern(
            PatternSource::named("test.lx", source),
            CompileLimits::default(),
            "p",
        )
        .expect("keyword literals must remain legal");
        assert_eq!(expanded, "p := 猫 (where) (measure).\n");
    }

    #[test]
    fn an_expansion_past_the_source_budget_is_refused_by_name() {
        let source = concat!(
            "fragment a := [upos=VERB] [upos=NOUN] [upos=ADJ] [upos=ADV].\n",
            "fragment b := @a @a @a @a.\n",
            "fragment c := @b @b @b @b.\n",
            "pattern wide := @c @c @c @c.\n",
        );
        let limits = CompileLimits::default()
            .tightened(|draft| draft.max_source_bytes = 512)
            .expect("512 bytes is a valid budget");
        let refusal =
            normalize_expanded_pattern(PatternSource::named("test.lx", source), limits, "wide")
                .expect_err("standalone source must fit the budget");
        assert!(
            refusal.to_string().contains("exceeds 512 bytes"),
            "{refusal}"
        );
        let error =
            expand_pattern_definition(PatternSource::named("test.lx", source), limits, "wide")
                .expect_err("the expansion must exceed the budget");
        assert!(
            matches!(error, ExpandError::ExpansionTooLarge { ref name, .. } if name == "wide"),
            "{error}"
        );
    }

    /// The declaration is the authored text, whitespace and all — it is what
    /// the reader is looking at in the editor, and reformatting it would put a
    /// second spelling of the same definition on screen beside the first.
    #[test]
    fn the_declaration_is_returned_exactly_as_authored() {
        let source = "fragment A := [upos=NOUN].\npattern p :=\n    @A\n  | [upos=VERB].\n";
        assert_eq!(
            expansion(source, "p").declaration,
            "pattern p :=\n    @A\n  | [upos=VERB]."
        );
    }
}
