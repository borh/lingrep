use std::collections::BTreeMap;
use std::sync::Arc;

use compact_str::CompactString;
use unicode_normalization::UnicodeNormalization as _;

use super::diagnostic::{CompileError, Diagnostic, DiagnosticCode, DiagnosticSeverity};
use super::limits::CompileLimits;
use super::model::{
    ExprTree, LiteralArgument, LiteralComparison, MeasureSource, ParsedAttrValue, ParsedDefinition,
    ParsedDefinitionBody, ParsedEnhancedEndpoint, ParsedExpr, ParsedProgram, ParsedRelationTarget,
    ParsedTest, SourceRegistry, SourceSpan,
};
use crate::analysis::text_key;
use crate::fsm::AttrValueType;

#[derive(Default)]
struct Template {
    arguments: BTreeMap<CompactString, usize>,
    nodes: usize,
    bytes: usize,
}

struct Instantiations<'a> {
    fragments: BTreeMap<CompactString, Template>,
    tests: BTreeMap<CompactString, Template>,
    limits: &'a CompileLimits,
    sources: &'a SourceRegistry,
    nodes: usize,
    bytes: usize,
}

pub(super) fn instantiate(
    program: &mut ParsedProgram,
    limits: &CompileLimits,
) -> Result<(usize, usize), CompileError> {
    if !program.has_literal_bindings {
        return Ok((0, 0));
    }
    let templates = |span: SourceSpan, nodes| Template {
        nodes,
        bytes: span.byte_range().len(),
        ..Template::default()
    };
    let mut instances = Instantiations {
        fragments: program
            .definitions
            .iter()
            .filter_map(|definition| {
                let expr = definition.expr()?;
                definition.parameter.as_ref()?;
                Some((
                    definition.name.clone(),
                    templates(
                        definition.span,
                        expr.descendants()
                            .map(|node| {
                                1 + match node {
                                    ParsedExpr::Token(test, _) => test_nodes(test),
                                    _ => 0,
                                }
                            })
                            .sum(),
                    ),
                ))
            })
            .collect(),
        tests: program
            .tests
            .iter()
            .filter(|test| test.parameter.is_some())
            .map(|test| {
                (
                    test.name.clone(),
                    templates(test.span, test_nodes(&test.body)),
                )
            })
            .collect(),
        limits,
        sources: &program.sources,
        nodes: 0,
        bytes: 0,
    };
    for definition in &mut program.definitions {
        definition_calls(definition, &mut instances)?;
    }
    for test in &mut program.tests {
        test_calls(&mut test.body, &mut instances)?;
    }
    let original_definitions = program.definitions.len();
    for index in 0..original_definitions {
        let definition = &program.definitions[index];
        let Some(parameter) = &definition.parameter else {
            continue;
        };
        let template = &instances.fragments[&definition.name];
        let mut specialized = Vec::new();
        for (literal, number) in arguments(template) {
            let mut instance = definition.clone();
            instance.name = instance_name(&definition.name, number);
            instance.parameter = None;
            let ParsedDefinitionBody::Pattern { expr, .. } = &mut instance.body else {
                continue;
            };
            let mut substitution = Substitution::new(instances.sources, parameter, literal);
            substitute_expr(expr, &mut substitution)?;
            substitution.finish(definition.span)?;
            specialized.push((number, instance));
        }
        for (number, instance) in specialized {
            if number == 0 {
                program.definitions[index] = instance;
            } else {
                program.definitions.push(instance);
            }
        }
    }
    let original_tests = program.tests.len();
    for index in 0..original_tests {
        let test = &program.tests[index];
        let Some(parameter) = &test.parameter else {
            continue;
        };
        let template = &instances.tests[&test.name];
        let mut specialized = Vec::new();
        for (literal, number) in arguments(template) {
            let mut instance = test.clone();
            instance.name = instance_name(&test.name, number);
            instance.parameter = None;
            let mut substitution = Substitution::new(instances.sources, parameter, literal);
            substitution.test(&mut instance.body)?;
            substitution.finish(test.span)?;
            specialized.push((number, instance));
        }
        for (number, instance) in specialized {
            if number == 0 {
                program.tests[index] = instance;
            } else {
                program.tests.push(instance);
            }
        }
    }
    Ok((instances.nodes, instances.bytes))
}

fn arguments(template: &Template) -> impl Iterator<Item = (&str, usize)> {
    template
        .arguments
        .iter()
        .map(|(value, number)| (value.as_str(), *number))
        .chain(template.arguments.is_empty().then_some(("", 0)))
}

fn instance_name(name: &CompactString, number: usize) -> CompactString {
    if number == 0 {
        name.clone()
    } else {
        format!("{name}\0{number}").into()
    }
}

pub(super) fn authored_name(name: &CompactString) -> &str {
    name.split_once('\0')
        .map_or(name.as_str(), |(name, _)| name)
}

impl Instantiations<'_> {
    fn call(
        &mut self,
        fragment: bool,
        name: &mut CompactString,
        argument: &mut Option<LiteralArgument>,
        span: SourceSpan,
    ) -> Result<(), CompileError> {
        let templates = if fragment {
            &mut self.fragments
        } else {
            &mut self.tests
        };
        let Some(template) = templates.get_mut(name) else {
            return match argument {
                Some(argument) => Err(error(
                    self.sources,
                    argument.span,
                    DiagnosticCode::Syntax,
                    format!("`@{name}` does not declare a scalar literal parameter"),
                )),
                None => Ok(()),
            };
        };
        let argument = argument.take().ok_or_else(|| {
            error(
                self.sources,
                span,
                DiagnosticCode::Syntax,
                format!("`@{name}` requires a scalar literal argument"),
            )
        })?;
        let next = template.arguments.len();
        let number = if let Some(&number) = template.arguments.get(&argument.value) {
            number
        } else {
            self.nodes = self.nodes.saturating_add(template.nodes);
            self.bytes = self.bytes.saturating_add(template.bytes).saturating_add(
                template.nodes.saturating_mul(
                    size_of::<ParsedExpr>().saturating_add(argument.value.len().saturating_mul(3)),
                ),
            );
            if self.nodes > self.limits.max_expansion_work()
                || self.bytes > self.limits.max_generated_owned_bytes()
            {
                return Err(error(
                    self.sources,
                    argument.span,
                    DiagnosticCode::LimitExceeded,
                    "literal parameter instantiations exceed the compile expansion budget",
                ));
            }
            template.arguments.insert(argument.value, next);
            next
        };
        *name = instance_name(name, number);
        Ok(())
    }
}

fn definition_calls(
    definition: &mut ParsedDefinition,
    instances: &mut Instantiations<'_>,
) -> Result<(), CompileError> {
    if let ParsedDefinitionBody::Pattern {
        expr,
        relations,
        enhanced_relations,
        annotation_constraints,
        ..
    } = &mut definition.body
    {
        expression_calls(expr, instances)?;
        for constraint in annotation_constraints.iter_mut() {
            if let super::model::AnnotationConstraint::Relation {
                peer_test: Some(test),
                ..
            }
            | super::model::AnnotationConstraint::SharedEntity {
                peer_test: Some(test),
                ..
            } = constraint
            {
                test_calls(test, instances)?;
            }
        }
        for relation in relations {
            if let ParsedRelationTarget::Predicate { test, .. } = &mut relation.target {
                test_calls(test, instances)?;
            }
        }
        for relation in enhanced_relations {
            for op in relation.regular.as_deref_mut().unwrap_or_default() {
                if let super::model::PathOp::Test { predicates, .. } = op {
                    test_calls(predicates, instances)?;
                }
            }
            for endpoint in [&mut relation.head, &mut relation.dependent] {
                if let ParsedEnhancedEndpoint::Binding { test, .. } = endpoint {
                    test_calls(test, instances)?;
                }
            }
        }
    }
    for measure in &mut definition.measures {
        if let MeasureSource::Links { test, .. } | MeasureSource::Words(test) = &mut measure.source
        {
            test_calls(test, instances)?;
        }
    }
    Ok(())
}

fn expression_calls(
    expr: &mut ParsedExpr,
    instances: &mut Instantiations<'_>,
) -> Result<(), CompileError> {
    match expr {
        ParsedExpr::Reference {
            name,
            argument,
            span,
            ..
        } => instances.call(true, name, argument, *span),
        ParsedExpr::Token(test, _) => test_calls(test, instances),
        _ => children(expr)
            .iter_mut()
            .try_for_each(|child| expression_calls(child, instances)),
    }
}

fn children(expr: &mut ParsedExpr) -> &mut [ParsedExpr] {
    match expr {
        ParsedExpr::Sequence(parts)
        | ParsedExpr::Alternation(parts)
        | ParsedExpr::Intersection {
            operands: parts, ..
        }
        | ParsedExpr::AnyOrder {
            operands: parts, ..
        } => parts,
        ParsedExpr::Repeat { expr, .. }
        | ParsedExpr::Group(expr)
        | ParsedExpr::NamedGroup { expr, .. } => std::slice::from_mut(expr.as_mut()),
        ParsedExpr::Lookaround(lookaround) => std::slice::from_mut(lookaround.body.as_mut()),
        _ => &mut [],
    }
}

fn test_calls(
    test: &mut ParsedTest,
    instances: &mut Instantiations<'_>,
) -> Result<(), CompileError> {
    match test {
        ParsedTest::Reference {
            name,
            argument,
            span,
        } => instances.call(false, name, argument, *span),
        ParsedTest::And(parts) | ParsedTest::Or(parts) => parts
            .iter_mut()
            .try_for_each(|part| test_calls(part, instances)),
        ParsedTest::Not(inner) => test_calls(inner, instances),
        ParsedTest::Attr(_) => Ok(()),
    }
}

fn test_nodes(test: &ParsedTest) -> usize {
    1 + match test {
        ParsedTest::And(parts) | ParsedTest::Or(parts) => parts.iter().map(test_nodes).sum(),
        ParsedTest::Not(inner) => test_nodes(inner),
        _ => 0,
    }
}

struct Substitution<'a> {
    sources: &'a SourceRegistry,
    parameter: &'a str,
    literal: &'a str,
    used: bool,
}

impl<'a> Substitution<'a> {
    fn new(sources: &'a SourceRegistry, parameter: &'a str, literal: &'a str) -> Self {
        Self {
            sources,
            parameter,
            literal,
            used: false,
        }
    }

    fn finish(self, span: SourceSpan) -> Result<(), CompileError> {
        if !self.used {
            return Err(error(
                self.sources,
                span,
                DiagnosticCode::Syntax,
                format!("literal parameter `${{{}}}` is unused", self.parameter),
            ));
        }
        Ok(())
    }

    fn test(&mut self, test: &mut ParsedTest) -> Result<(), CompileError> {
        match test {
            ParsedTest::And(parts) | ParsedTest::Or(parts) => {
                parts.iter_mut().try_for_each(|part| self.test(part))
            }
            ParsedTest::Not(inner) => self.test(inner),
            ParsedTest::Attr(attribute) => {
                let ParsedAttrValue::LiteralParameter {
                    name,
                    comparison,
                    span,
                } = &attribute.value
                else {
                    return Ok(());
                };
                if name != self.parameter {
                    return Err(error(
                        self.sources,
                        *span,
                        DiagnosticCode::Syntax,
                        format!("unknown literal parameter `${{{name}}}`"),
                    ));
                }
                self.used = true;
                let literal = match attribute.attr.as_str() {
                    "surface" => self.literal.into(),
                    "text" => text_key(&self.literal.nfc().collect::<String>()).into(),
                    _ => self.literal.nfc().collect::<String>().into(),
                };
                attribute.value = ParsedAttrValue::Resolved(match comparison {
                    LiteralComparison::Equal => AttrValueType::Single(literal),
                    LiteralComparison::NotEqual => AttrValueType::NotIn(Arc::from([literal])),
                    LiteralComparison::Contains => AttrValueType::Contains(literal),
                    LiteralComparison::NotContains => AttrValueType::NotContains(literal),
                });
                Ok(())
            }
            ParsedTest::Reference { .. } => Ok(()),
        }
    }
}

fn substitute_expr(
    expr: &mut ParsedExpr,
    substitution: &mut Substitution<'_>,
) -> Result<(), CompileError> {
    match expr {
        ParsedExpr::Token(test, _) => substitution.test(test),
        _ => children(expr)
            .iter_mut()
            .try_for_each(|child| substitute_expr(child, substitution)),
    }
}

fn error(
    sources: &SourceRegistry,
    span: SourceSpan,
    code: DiagnosticCode,
    message: impl Into<String>,
) -> CompileError {
    CompileError::from_diagnostics(vec![Diagnostic::new(
        code,
        DiagnosticSeverity::Error,
        sources.location(span),
        message.into(),
    )])
}
