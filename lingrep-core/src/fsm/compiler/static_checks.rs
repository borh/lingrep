//! Static checks over the bound program, independent of any corpus.

use super::model::ExprTree as _;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Range;

use compact_str::CompactString;

use super::model::{
    BoundDefinition, BoundExpr, BoundProgram, DefinitionId, DefinitionVisibility, LookPolarity,
};
use super::no_match::{ElementLocation, NoMatchExplainer, render_test, value_test};
use crate::fsm::{AttrValueType, CatalogPolicy, SymbolicAttrValue};
use crate::token_match::{AttributeKey, AttributeValueRef};

/// Substring needles or set members per attribute above which candidate values
/// are not enumerated completely.
const MAX_ENUMERATED_OPERANDS: usize = 5;
/// Candidate tokens per product state above which containment is not decided.
const MAX_TOKENS_PER_STATE: usize = 4_096;
/// Automaton states per definition above which containment is not decided.
const MAX_AUTOMATON_STATES: usize = 20_000;
/// Product states per pair above which containment is not decided.
const MAX_PRODUCT_STATES: usize = 50_000;
const MAX_REFERENCE_DEPTH: usize = 64;
const MAX_SHARED_SPAN_WORK: usize = 50_000;

/// A token test, or a whole definition, that no token sequence satisfies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsatisfiable {
    pub definition: String,
    pub kind: UnsatisfiableKind,
    pub location: ElementLocation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnsatisfiableKind {
    /// One conjunction of attribute tests, rendered as `[a=x & a=y]`. A token
    /// test with several alternatives reports each failing alternative.
    TokenTest { test: String },
    /// The body matches no token sequence.
    Definition,
}

/// Whether every span that one definition publishes is also published by another.
///
/// The comparison uses the longest match from each start and excludes spans
/// that start strictly later and end strictly earlier than another selected
/// span of the same definition. Definitions with `where`, span annotations,
/// or any-order groups are outside the comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Containment {
    Contained,
    /// The first definition publishes `span` on this sentence and the second
    /// does not. The check reports a witness with an earlier-starting,
    /// later-ending match only when it finds neither an absent span nor a
    /// longer match from the same start. A regex or an enumeration limit
    /// can prevent the check from finding a shortest witness.
    Distinguished {
        tokens: Vec<WitnessToken>,
        span: Range<usize>,
    },
    /// The bodies use a form that the check does not model.
    NotDecided {
        construct: &'static str,
    },
    UnknownDefinition,
}

/// One token of a distinguishing sequence: the attributes that the compared tests
/// read at this position. An attribute that is not listed is absent.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WitnessToken {
    pub attributes: Vec<WitnessAttribute>,
}

impl WitnessToken {
    fn satisfies(&self, predicate: &[&SymbolicAttrValue]) -> bool {
        predicate.iter().all(|atom| {
            let actual = self
                .attributes
                .iter()
                .find(|attribute| attribute.key == atom.attr)
                .map(|attribute| match &attribute.value {
                    WitnessValue::Named(value) | WitnessValue::Unnamed(value) => {
                        AttributeValueRef::Scalar(value)
                    }
                    WitnessValue::Set(values) => AttributeValueRef::StringSet(values),
                });
            match actual {
                None => atom.complement,
                Some(actual) => value_test(&atom.value, actual) != atom.complement,
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WitnessAttribute {
    pub key: AttributeKey,
    pub value: WitnessValue,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WitnessValue {
    /// A value that one of the compared tests names.
    Named(CompactString),
    /// A constructed value that no compared test names. It contains exactly
    /// the substrings that the tests required of it.
    Unnamed(CompactString),
    Set(Box<[CompactString]>),
}

/// Two emitting definitions of which the first publishes only spans that the
/// second also publishes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainedPair {
    pub contained: String,
    pub containing: String,
    /// The second is also contained in the first. Such a pair is listed once,
    /// in name order.
    pub equivalent: bool,
}

/// The result of comparing every pair of emitting definitions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContainmentReport {
    pub pairs: Vec<ContainedPair>,
    /// Emitting definitions left out because their body uses a form that the
    /// check does not model, with that form.
    pub not_decided: Vec<(String, &'static str)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedOutputSpan {
    pub first: String,
    pub second: String,
    pub output_name: String,
    pub location: ElementLocation,
}

impl NoMatchExplainer {
    /// Token tests and definitions that no token sequence satisfies.
    ///
    /// A test is reported only when every value of one attribute fails it. A
    /// regex is not analysed: it is assumed satisfiable by any value that the
    /// other tests do not name.
    #[must_use]
    pub fn unsatisfiable(&self) -> Vec<Unsatisfiable> {
        let program = self.program();
        let mut empty = Emptiness {
            program,
            memo: HashMap::new(),
        };
        let mut findings = Vec::new();
        for definition in &program.definitions {
            if crate::fsm::policy::is_hidden(&definition.name) {
                continue;
            }
            let Some(expr) = definition.expr() else {
                continue;
            };
            let spans = program
                .token_spans
                .get(&definition.id)
                .map_or(&[][..], |spans| spans);
            let mut predicates = Vec::new();
            own_token_tests(expr, &mut predicates);
            // The spans are recorded in the same pre-order; a body whose spans
            // were not recorded reports its definition instead.
            let located = predicates.len() == spans.len();
            for (index, predicate) in predicates.iter().enumerate() {
                if !predicate_unsatisfiable(predicate) {
                    continue;
                }
                let span = if located {
                    spans[index]
                } else {
                    definition.span
                };
                findings.push(Unsatisfiable {
                    definition: definition.name.to_string(),
                    kind: UnsatisfiableKind::TokenTest {
                        test: render_predicate(predicate),
                    },
                    location: self.location(span),
                });
            }
            if empty.definition(definition, 0) {
                findings.push(Unsatisfiable {
                    definition: definition.name.to_string(),
                    kind: UnsatisfiableKind::Definition,
                    location: self.location(definition.span),
                });
            }
        }
        findings
    }

    /// Whether every span that `contained` publishes is also published by
    /// `containing`.
    ///
    /// Spans are compared, not records: captures, keys and the result policy
    /// are not part of the comparison.
    #[must_use]
    pub fn containment(&self, contained: &str, containing: &str) -> Containment {
        self.containment_against(contained, self, containing)
    }

    /// Compare spans with a pattern in a separately compiled catalog.
    #[must_use]
    pub fn containment_against(
        &self,
        contained: &str,
        other: &Self,
        containing: &str,
    ) -> Containment {
        fn find<'a>(program: &'a BoundProgram, name: &str) -> Option<&'a BoundDefinition> {
            program
                .definitions
                .iter()
                .find(|candidate| candidate.name == name && candidate.expr().is_some())
        }
        let (Some(left), Some(right)) = (
            find(self.program(), contained),
            find(other.program(), containing),
        ) else {
            return Containment::UnknownDefinition;
        };
        match (self.automaton(left), other.automaton(right)) {
            (Ok(left), Ok(right)) => compare(&left, &right),
            (Err(construct), _) | (_, Err(construct)) => Containment::NotDecided { construct },
        }
    }

    /// Compares every ordered pair of emitting definitions.
    #[must_use]
    pub fn containments(&self) -> ContainmentReport {
        let program = self.program();
        let mut report = ContainmentReport::default();
        let mut automata = Vec::new();
        for definition in &program.definitions {
            if definition.visibility() != Some(DefinitionVisibility::Pattern)
                || definition
                    .name
                    .starts_with(crate::fsm::policy::HIDDEN_PREFIX)
            {
                continue;
            }
            match self.automaton(definition) {
                Ok(automaton) => automata.push((definition.name.as_str(), automaton)),
                Err(construct) => report
                    .not_decided
                    .push((definition.name.to_string(), construct)),
            }
        }
        let contained = |left: &Automaton<'_>, right: &Automaton<'_>| {
            compare(left, right) == Containment::Contained
        };
        for (index, (left_name, left)) in automata.iter().enumerate() {
            for (right_name, right) in &automata[index + 1..] {
                let forward = contained(left, right);
                let backward = contained(right, left);
                let pair = |contained: &str, containing: &str, equivalent| ContainedPair {
                    contained: contained.to_owned(),
                    containing: containing.to_owned(),
                    equivalent,
                };
                match (forward, backward) {
                    (true, true) => {
                        let (first, second) = if left_name <= right_name {
                            (left_name, right_name)
                        } else {
                            (right_name, left_name)
                        };
                        report.pairs.push(pair(first, second, true));
                    }
                    (true, false) => report.pairs.push(pair(left_name, right_name, false)),
                    (false, true) => report.pairs.push(pair(right_name, left_name, false)),
                    (false, false) => {}
                }
            }
        }
        report
            .pairs
            .sort_by(|a, b| (&a.contained, &a.containing).cmp(&(&b.contained, &b.containing)));
        report.not_decided.sort();
        report
    }

    /// Finds common spans before publication policy for definitions with the same
    /// output name. Returns the findings collected within the static work limit.
    #[must_use]
    pub fn shared_output_spans(&self, policy: &CatalogPolicy) -> Vec<SharedOutputSpan> {
        let mut by_name: BTreeMap<&str, Vec<&BoundDefinition>> = BTreeMap::new();
        for definition in &self.program().definitions {
            if definition.is_ordinary_pattern() && !crate::fsm::policy::is_hidden(&definition.name)
            {
                by_name
                    .entry(policy.published_name(&definition.name))
                    .or_default()
                    .push(definition);
            }
        }

        let mut findings = Vec::new();
        let mut work = MAX_SHARED_SPAN_WORK;
        for (output_name, definitions) in by_name {
            if definitions.len() < 2 {
                continue;
            }
            let mut previous: Vec<(&BoundDefinition, Automaton<'_>)> = Vec::new();
            for definition in definitions {
                let Ok(automaton) = self.automaton(definition) else {
                    continue;
                };
                let Some(remaining) = work.checked_sub(automaton.epsilon.len()) else {
                    return findings;
                };
                work = remaining;
                for (first, left) in &previous {
                    match left.accepts_common_span(&automaton, &mut work) {
                        Some(true) => findings.push(SharedOutputSpan {
                            first: first.name.to_string(),
                            second: definition.name.to_string(),
                            output_name: output_name.to_owned(),
                            location: self.location(definition.span),
                        }),
                        Some(false) => {}
                        None => return findings,
                    }
                }
                previous.push((definition, automaton));
            }
        }
        findings
    }

    fn automaton<'p>(
        &'p self,
        definition: &'p BoundDefinition,
    ) -> Result<Automaton<'p>, &'static str> {
        Automaton::of(self.program(), definition)
    }
}

/// The token tests written in `expr`, in pre-order, without following
/// references: a referenced definition reports its own.
fn own_token_tests<'p>(expr: &'p BoundExpr, out: &mut Vec<&'p [SymbolicAttrValue]>) {
    out.extend(expr.descendants().filter_map(|node| match node {
        BoundExpr::Token(predicate) => Some(&predicate[..]),
        _ => None,
    }));
}

fn render_predicate(predicate: &[SymbolicAttrValue]) -> String {
    let atoms = predicate
        .iter()
        .map(|atom| {
            let test = render_test(&atom.value);
            let separator = if test.starts_with(|first: char| first.is_alphabetic()) {
                " "
            } else {
                ""
            };
            let test = format!("{}{separator}{test}", atom.attr);
            if atom.complement {
                format!("!({test})")
            } else {
                test
            }
        })
        .collect::<Vec<_>>();
    format!("[{}]", atoms.join(" & "))
}

struct Emptiness<'p> {
    program: &'p BoundProgram,
    memo: HashMap<DefinitionId, bool>,
}

impl<'p> Emptiness<'p> {
    fn definition(&mut self, definition: &'p BoundDefinition, depth: usize) -> bool {
        if let Some(known) = self.memo.get(&definition.id) {
            return *known;
        }
        let empty = definition
            .expr()
            .is_some_and(|expr| depth < MAX_REFERENCE_DEPTH && self.expr(expr, depth));
        self.memo.insert(definition.id, empty);
        empty
    }

    /// Whether `expr` certainly matches no token sequence.
    fn expr(&mut self, expr: &'p BoundExpr, depth: usize) -> bool {
        match expr {
            BoundExpr::Token(predicate) | BoundExpr::ValueTest { predicate, .. } => {
                predicate_unsatisfiable(predicate)
            }
            BoundExpr::Sequence(children)
            | BoundExpr::Intersection {
                operands: children, ..
            }
            | BoundExpr::AnyOrder {
                operands: children, ..
            } => children.iter().any(|child| self.expr(child, depth)),
            BoundExpr::Alternation(children) => {
                !children.is_empty() && children.iter().all(|child| self.expr(child, depth))
            }
            BoundExpr::Repeat { expr, min, .. } => *min > 0 && self.expr(expr, depth),
            BoundExpr::Capture { expr, .. } => self.expr(expr, depth),
            BoundExpr::Lookaround(lookaround) => {
                lookaround.polarity == LookPolarity::Positive && self.expr(&lookaround.body, depth)
            }
            BoundExpr::Definition { id, .. } => self
                .program
                .definitions
                .iter()
                .find(|candidate| candidate.id == *id)
                .is_some_and(|definition| self.definition(definition, depth + 1)),
            BoundExpr::Assertion(_) | BoundExpr::SameAs { .. } => false,
        }
    }
}

/// One value an attribute can take on a candidate token.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Value {
    Absent,
    Named(CompactString),
    Unnamed(CompactString),
    Set(Box<[CompactString]>),
}

impl Value {
    fn as_ref(&self) -> Option<AttributeValueRef<'_>> {
        match self {
            Self::Absent => None,
            Self::Named(value) | Self::Unnamed(value) => Some(AttributeValueRef::Scalar(value)),
            Self::Set(values) => Some(AttributeValueRef::StringSet(values)),
        }
    }
}

fn is_set_test(value: &AttrValueType) -> bool {
    matches!(
        value,
        AttrValueType::SetHas(_)
            | AttrValueType::SetHasAny(_)
            | AttrValueType::SetNotHas(_)
            | AttrValueType::SetNotHasAny(_)
    )
}

fn is_regex_test(value: &AttrValueType) -> bool {
    matches!(value, AttrValueType::Regex(_) | AttrValueType::NotRegex(_))
}

/// The values of one attribute that the tests in `atoms` can tell apart.
struct Candidates {
    values: Vec<Value>,
    /// Every value the tests can tell apart is listed. False when an operand
    /// count exceeds [`MAX_ENUMERATED_OPERANDS`].
    complete: bool,
    /// `complete`, and every test has a definite result on every listed value
    /// that also holds for the unlisted values the listed one stands for.
    exact: bool,
}

/// Every subset of `items` when there are at most
/// [`MAX_ENUMERATED_OPERANDS`]; otherwise the empty set, each single item and
/// the whole set.
fn subsets<T: Clone>(items: &[T]) -> (Vec<Vec<T>>, bool) {
    if items.len() <= MAX_ENUMERATED_OPERANDS {
        let all = (0..1_usize << items.len())
            .map(|mask| {
                items
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| mask >> index & 1 == 1)
                    .map(|(_, item)| item.clone())
                    .collect()
            })
            .collect();
        return (all, true);
    }
    let mut some = vec![Vec::new(), items.to_vec()];
    some.extend(items.iter().map(|item| vec![item.clone()]));
    (some, false)
}

fn candidates(atoms: &[&SymbolicAttrValue]) -> Candidates {
    let mut literals = BTreeSet::new();
    let mut needles = BTreeSet::new();
    let mut members = BTreeSet::new();
    let mut regex = false;
    for atom in atoms {
        match &atom.value {
            AttrValueType::Single(value) => {
                literals.insert(value.clone());
            }
            AttrValueType::OneOf(values) | AttrValueType::NotIn(values) => {
                literals.extend(values.iter().cloned());
            }
            AttrValueType::Contains(value) | AttrValueType::NotContains(value) => {
                needles.insert(value.clone());
            }
            AttrValueType::SetHas(value) | AttrValueType::SetNotHas(value) => {
                members.insert(value.clone());
            }
            AttrValueType::SetHasAny(values) | AttrValueType::SetNotHasAny(values) => {
                members.extend(values.iter().cloned());
            }
            AttrValueType::Regex(_) | AttrValueType::NotRegex(_) => regex = true,
        }
    }
    let mut values = vec![Value::Absent];
    if atoms.iter().any(|atom| is_set_test(&atom.value)) {
        let members = members.into_iter().collect::<Vec<_>>();
        let (sets, complete) = subsets(&members);
        values.extend(sets.into_iter().map(|set| Value::Set(set.into())));
        let only_set_tests = atoms.iter().all(|atom| is_set_test(&atom.value));
        return Candidates {
            values,
            complete,
            exact: complete && only_set_tests,
        };
    }
    values.extend(literals.iter().cloned().map(Value::Named));
    // A separator that occurs in no operand, so that a constructed value
    // equals no literal and contains a needle only inside one of its parts.
    let separator = ('\u{E000}'..='\u{F8FF}')
        .find(|candidate| {
            literals
                .iter()
                .chain(&needles)
                .all(|operand| !operand.contains(*candidate))
        })
        .unwrap_or('\u{E000}');
    let needles = needles.into_iter().collect::<Vec<_>>();
    let (parts, complete) = subsets(&needles);
    for parts in parts {
        let mut value = String::from(separator);
        for part in parts {
            value.push_str(&part);
            value.push(separator);
        }
        values.push(Value::Unnamed(value.into()));
    }
    Candidates {
        values,
        complete,
        exact: complete && !regex,
    }
}

/// Whether `atom` holds on `value`, or `None` when the listed value does not
/// determine the result for the values it represents.
fn atom_holds(atom: &SymbolicAttrValue, value: &Value) -> Option<bool> {
    let Some(actual) = value.as_ref() else {
        return Some(atom.complement);
    };
    let undecided = match value {
        Value::Unnamed(_) => is_regex_test(&atom.value),
        Value::Set(_) => !is_set_test(&atom.value),
        Value::Absent | Value::Named(_) => false,
    };
    (!undecided).then(|| value_test(&atom.value, actual) != atom.complement)
}

/// Whether no token satisfies the conjunction `predicate`: some attribute has
/// no value on which all of its tests can hold.
fn predicate_unsatisfiable(predicate: &[SymbolicAttrValue]) -> bool {
    let mut by_attribute: BTreeMap<&AttributeKey, Vec<&SymbolicAttrValue>> = BTreeMap::new();
    for atom in predicate {
        by_attribute.entry(&atom.attr).or_default().push(atom);
    }
    by_attribute.values().any(|atoms| {
        let candidates = candidates(atoms);
        candidates.complete
            && candidates.values.iter().all(|value| {
                atoms
                    .iter()
                    .any(|atom| atom_holds(atom, value) == Some(false))
            })
    })
}

fn predicates_share_token(
    left: &Predicate<'_>,
    right: &Predicate<'_>,
    work: &mut usize,
) -> Option<bool> {
    let mut by_attribute: BTreeMap<&AttributeKey, Vec<&SymbolicAttrValue>> = BTreeMap::new();
    for &atom in left.iter().chain(right) {
        by_attribute.entry(&atom.attr).or_default().push(atom);
    }
    for atoms in by_attribute.values() {
        let values = candidates(atoms).values;
        *work = work.checked_sub(values.len().saturating_mul(atoms.len()))?;
        if !values.iter().any(|value| {
            atoms
                .iter()
                .all(|atom| atom_holds(atom, value) == Some(true))
        }) {
            return Some(false);
        }
    }
    Some(true)
}

type Predicate<'p> = Vec<&'p SymbolicAttrValue>;

/// An ε-NFA over token predicates for one definition body.
struct Automaton<'p> {
    epsilon: Vec<Vec<usize>>,
    steps: Vec<Vec<(Predicate<'p>, usize)>>,
    start: usize,
    accept: usize,
}

struct Builder<'p> {
    program: &'p BoundProgram,
    epsilon: Vec<Vec<usize>>,
    steps: Vec<Vec<(Predicate<'p>, usize)>>,
}

impl<'p> Automaton<'p> {
    fn of(
        program: &'p BoundProgram,
        definition: &'p BoundDefinition,
    ) -> Result<Self, &'static str> {
        let mut builder = Builder {
            program,
            epsilon: Vec::new(),
            steps: Vec::new(),
        };
        let start = builder.state()?;
        let accept = builder.definition(definition, start, 0)?;
        Ok(Self {
            epsilon: builder.epsilon,
            steps: builder.steps,
            start,
            accept,
        })
    }

    fn accepts_common_span(&self, other: &Self, work: &mut usize) -> Option<bool> {
        let mut pending = vec![(self.start, other.start)];
        let mut seen = BTreeSet::new();
        while let Some((left, right)) = pending.pop() {
            if !seen.insert((left, right)) {
                continue;
            }
            *work = work.checked_sub(1)?;
            if left == self.accept && right == other.accept {
                return Some(true);
            }
            pending.extend(self.epsilon[left].iter().map(|&next| (next, right)));
            pending.extend(other.epsilon[right].iter().map(|&next| (left, next)));
            for (left_test, left_next) in &self.steps[left] {
                for (right_test, right_next) in &other.steps[right] {
                    *work = work.checked_sub(1)?;
                    if predicates_share_token(left_test, right_test, work)? {
                        pending.push((*left_next, *right_next));
                    }
                }
            }
        }
        Some(false)
    }

    fn matches(&self, tokens: &[WitnessToken]) -> bool {
        let mut states = self.closure([self.start]);
        for token in tokens {
            let targets = states
                .iter()
                .flat_map(|state| &self.steps[*state])
                .filter(|(predicate, _)| token.satisfies(predicate))
                .map(|(_, target)| *target)
                .collect::<Vec<_>>();
            states = self.closure(targets);
        }
        states.contains(&self.accept)
    }

    fn closure(&self, states: impl IntoIterator<Item = usize>) -> BTreeSet<usize> {
        let mut closed = BTreeSet::new();
        let mut pending = states.into_iter().collect::<Vec<_>>();
        while let Some(state) = pending.pop() {
            if closed.insert(state) {
                pending.extend(&self.epsilon[state]);
            }
        }
        closed
    }
}

impl<'p> Builder<'p> {
    fn state(&mut self) -> Result<usize, &'static str> {
        if self.epsilon.len() >= MAX_AUTOMATON_STATES {
            return Err("a body too large to expand");
        }
        self.epsilon.push(Vec::new());
        self.steps.push(Vec::new());
        Ok(self.epsilon.len() - 1)
    }

    fn definition(
        &mut self,
        definition: &'p BoundDefinition,
        from: usize,
        depth: usize,
    ) -> Result<usize, &'static str> {
        if depth > MAX_REFERENCE_DEPTH {
            return Err("references nested too deeply");
        }
        let expr = definition.expr().ok_or("a reference to a lexicon")?;
        if !definition.relations().is_empty()
            || !definition.enhanced_relations().is_empty()
            || !definition.node_constraints().is_empty()
            || !definition.annotation_constraints().is_empty()
        {
            return Err("a `where` clause");
        }
        if ["within_span", "span_dependency"]
            .iter()
            .any(|key| definition.metadata.contains_key(*key))
        {
            return Err("a span annotation");
        }
        self.expr(expr, from, depth)
    }

    /// Adds `expr` starting at `from` and returns the state it ends in.
    fn expr(
        &mut self,
        expr: &'p BoundExpr,
        from: usize,
        depth: usize,
    ) -> Result<usize, &'static str> {
        match expr {
            BoundExpr::Token(predicate) => {
                let to = self.state()?;
                self.steps[from].push((predicate.iter().collect(), to));
                Ok(to)
            }
            BoundExpr::Sequence(children) => children
                .iter()
                .try_fold(from, |at, child| self.expr(child, at, depth)),
            BoundExpr::Alternation(children) => {
                let end = self.state()?;
                for child in children {
                    let start = self.state()?;
                    self.epsilon[from].push(start);
                    let child_end = self.expr(child, start, depth)?;
                    self.epsilon[child_end].push(end);
                }
                Ok(end)
            }
            BoundExpr::Repeat { expr, min, max } => {
                let mut at = from;
                for _ in 0..*min {
                    at = self.expr(expr, at, depth)?;
                }
                let end = self.state()?;
                self.epsilon[at].push(end);
                match max {
                    None => {
                        let body_end = self.expr(expr, end, depth)?;
                        self.epsilon[body_end].push(end);
                    }
                    Some(max) => {
                        for _ in *min..*max {
                            at = self.expr(expr, at, depth)?;
                            self.epsilon[at].push(end);
                        }
                    }
                }
                Ok(end)
            }
            BoundExpr::Capture { expr, .. } => self.expr(expr, from, depth),
            BoundExpr::Definition { id, .. } => {
                let definition = self
                    .program
                    .definitions
                    .iter()
                    .find(|candidate| candidate.id == *id)
                    .ok_or("an unresolved reference")?;
                self.definition(definition, from, depth + 1)
            }
            BoundExpr::Intersection { operands, .. } => self.intersection(operands, from, depth),
            BoundExpr::Assertion(_) => Err("a position assertion"),
            BoundExpr::Lookaround(_) => Err("a lookaround"),
            BoundExpr::AnyOrder { .. } => Err("an any-order group"),
            BoundExpr::SameAs { .. } => Err("a `same_as` reference"),
            BoundExpr::ValueTest { .. } => Err("a value variable"),
        }
    }

    /// The synchronous product of the operands: a step is taken when every
    /// operand takes one, on a token that satisfies all of their predicates.
    fn intersection(
        &mut self,
        operands: &'p [BoundExpr],
        from: usize,
        depth: usize,
    ) -> Result<usize, &'static str> {
        let mut starts = Vec::new();
        let mut ends = Vec::new();
        for operand in operands {
            let start = self.state()?;
            ends.push(self.expr(operand, start, depth)?);
            starts.push(start);
        }
        let end = self.state()?;
        let first = self.state()?;
        self.epsilon[from].push(first);
        let mut product = HashMap::from([(starts.clone(), first)]);
        let mut pending = vec![starts];
        while let Some(tuple) = pending.pop() {
            let state = product[&tuple];
            if tuple == ends {
                self.epsilon[state].push(end);
            }
            let mut successors: Vec<(Option<Predicate<'p>>, Vec<usize>)> = Vec::new();
            for (index, component) in tuple.iter().enumerate() {
                for target in &self.epsilon[*component] {
                    let mut next = tuple.clone();
                    next[index] = *target;
                    successors.push((None, next));
                }
            }
            let mut joint: Vec<(Predicate<'p>, Vec<usize>)> = vec![(Vec::new(), Vec::new())];
            for component in &tuple {
                let mut extended = Vec::new();
                for (predicate, targets) in &joint {
                    for (step, target) in &self.steps[*component] {
                        let mut predicate = predicate.clone();
                        predicate.extend(step);
                        let mut targets = targets.clone();
                        targets.push(*target);
                        extended.push((predicate, targets));
                    }
                }
                joint = extended;
            }
            successors.extend(
                joint
                    .into_iter()
                    .map(|(predicate, targets)| (Some(predicate), targets)),
            );
            for (predicate, next) in successors {
                let target = if let Some(target) = product.get(&next) {
                    *target
                } else {
                    let target = self.state()?;
                    product.insert(next.clone(), target);
                    pending.push(next);
                    target
                };
                match predicate {
                    None => self.epsilon[state].push(target),
                    Some(predicate) => self.steps[state].push((predicate, target)),
                }
            }
        }
        Ok(end)
    }
}

/// Where a product state stands relative to the span that the left definition
/// publishes. The right definition is followed from the first token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Phase {
    /// No token read. A body that accepts here matches a zero-width span,
    /// which is not published.
    Start,
    /// The left definition is followed from the first token and can still
    /// match a longer span.
    Reading,
    /// The left definition is followed from the latest token and from every
    /// earlier one.
    Prefix,
    /// The left definition is followed as in [`Phase::Prefix`], from no token
    /// after `start`.
    Held { start: usize },
    /// A followed left match ended at `end`, and none has ended since.
    Past { start: usize, end: usize },
}

impl Phase {
    /// States that differ only in the positions a witness reports are
    /// searched once.
    const fn kind(self) -> u8 {
        match self {
            Self::Start | Self::Reading => 0,
            Self::Prefix => 1,
            Self::Held { .. } => 2,
            Self::Past { .. } => 3,
        }
    }
}

type ProductState = (BTreeSet<usize>, BTreeSet<usize>, u8);

struct Reached {
    left: BTreeSet<usize>,
    right: BTreeSet<usize>,
    phase: Phase,
    length: usize,
    via: Option<(usize, WitnessToken)>,
}

/// Searches breadth-first for a sentence on which `left` publishes a span
/// that `right` does not, determinizing both on the tokens their next steps
/// can tell apart.
///
/// Neither body reads its left context, so a difference between the matches
/// from one start is found on a sentence that begins there: `left` matches a
/// sequence that `right` does not match, or both match it and `right` alone
/// matches a longer one that extends it. The remaining difference comes from
/// the nested-match drop: `right` matches from the first token past the end of
/// a span that `left` publishes from a later one. `left` publishes that span
/// only when none of its own matches from an earlier token ends later.
/// Sentences of this kind are searched after the others are exhausted because
/// most pairs differ from one start.
fn compare(left: &Automaton<'_>, right: &Automaton<'_>) -> Containment {
    let left_initial = left.closure([left.start]);
    let mut reached = vec![Reached {
        left: left_initial.clone(),
        right: right.closure([right.start]),
        phase: Phase::Start,
        length: 0,
        via: None,
    }];
    let mut index_of: HashMap<ProductState, usize> = HashMap::new();
    let mut pending = VecDeque::from([0_usize]);
    let mut prefixed = VecDeque::new();
    let mut exact = true;
    while let Some(index) = pending.pop_front().or_else(|| prefixed.pop_front()) {
        let node = &reached[index];
        let (left_states, right_states) = (node.left.clone(), node.right.clone());
        let (phase, length) = (node.phase, node.length);
        let left_accepts = left_states.contains(&left.accept);
        let right_accepts = right_states.contains(&right.accept);
        let found = match phase {
            Phase::Start | Phase::Prefix | Phase::Held { .. } => None,
            Phase::Reading => (left_accepts && !right_accepts).then_some((0, length)),
            Phase::Past { start, end } => right_accepts.then_some((start, end)),
        };
        if let Some((latest, end)) = found {
            let mut tokens = Vec::new();
            let mut at = index;
            while let Some((parent, token)) = &reached[at].via {
                tokens.push(token.clone());
                at = *parent;
            }
            tokens.reverse();
            // Each followed start whose match ends at `end` is published.
            let start = (0..=latest)
                .find(|start| left.matches(&tokens[*start..end]))
                .unwrap_or(latest);
            return Containment::Distinguished {
                tokens,
                span: start..end,
            };
        }
        let left_steps = left_states
            .iter()
            .flat_map(|state| &left.steps[*state])
            .collect::<Vec<_>>();
        let right_steps = right_states
            .iter()
            .flat_map(|state| &right.steps[*state])
            .collect::<Vec<_>>();
        let productive = match phase {
            // Once `left` has matched a span, `right` alone can extend it.
            Phase::Start | Phase::Reading => {
                !left_steps.is_empty() || (left_accepts && !right_steps.is_empty())
            }
            Phase::Prefix | Phase::Held { .. } | Phase::Past { .. } => !right_steps.is_empty(),
        };
        if !productive {
            continue;
        }
        let mut by_attribute: BTreeMap<&AttributeKey, Vec<&SymbolicAttrValue>> = BTreeMap::new();
        for (predicate, _) in left_steps.iter().chain(&right_steps) {
            for atom in predicate {
                by_attribute.entry(&atom.attr).or_default().push(atom);
            }
        }
        let mut choices = Vec::new();
        let mut combinations = 1_usize;
        for (key, atoms) in &by_attribute {
            let candidates = candidates(atoms);
            exact &= candidates.exact;
            combinations = combinations.saturating_mul(candidates.values.len());
            choices.push((*key, candidates.values));
        }
        if combinations > MAX_TOKENS_PER_STATE {
            return Containment::NotDecided {
                construct: "token tests with too many value combinations",
            };
        }
        let mut selection = vec![0_usize; choices.len()];
        loop {
            let token = choices
                .iter()
                .zip(&selection)
                .map(|((key, values), chosen)| (*key, &values[*chosen]))
                .collect::<BTreeMap<_, _>>();
            let holds = |predicate: &Predicate<'_>| {
                predicate.iter().all(|atom| {
                    let value = token[&atom.attr];
                    match value.as_ref() {
                        None => atom.complement,
                        Some(actual) => value_test(&atom.value, actual) != atom.complement,
                    }
                })
            };
            let targets = |steps: &[&(Predicate<'_>, usize)]| {
                steps
                    .iter()
                    .filter(|(predicate, _)| holds(predicate))
                    .map(|(_, target)| *target)
                    .collect::<Vec<_>>()
            };
            let next_left = left.closure(targets(&left_steps));
            let next_right = right.closure(targets(&right_steps));
            let mut successors = Vec::new();
            match phase {
                Phase::Start | Phase::Reading if !next_left.is_empty() => {
                    successors.push((Phase::Reading, next_left.clone()));
                }
                Phase::Held { .. } if !next_left.is_empty() && !next_right.is_empty() => {
                    successors.push((phase, next_left.clone()));
                }
                _ => {}
            }
            if matches!(phase, Phase::Start | Phase::Prefix) && !next_right.is_empty() {
                let mut followed = left_initial.clone();
                followed.extend(&next_left);
                successors.push((Phase::Prefix, followed));
                if phase == Phase::Prefix && !next_left.is_empty() {
                    successors.push((Phase::Held { start: length }, next_left.clone()));
                }
            }
            // Past a span `left` matched, only sentences on which `left`
            // matches nothing longer and `right` may still match are followed.
            let ended = match phase {
                Phase::Past { start, end } => Some((start, end)),
                Phase::Reading if left_accepts => Some((0, length)),
                Phase::Held { start } if left_accepts => Some((start, length)),
                Phase::Start | Phase::Reading | Phase::Prefix | Phase::Held { .. } => None,
            };
            if let Some((start, end)) = ended
                && !next_left.contains(&left.accept)
                && !next_right.is_empty()
            {
                successors.push((Phase::Past { start, end }, next_left.clone()));
            }
            for (next_phase, next_left) in successors {
                let key = (next_left, next_right.clone(), next_phase.kind());
                if index_of.contains_key(&key) {
                    continue;
                }
                if reached.len() >= MAX_PRODUCT_STATES {
                    return Containment::NotDecided {
                        construct: "bodies with too many states to compare",
                    };
                }
                let witness = WitnessToken {
                    attributes: token
                        .iter()
                        .filter_map(|(key, value)| {
                            let value = match value {
                                Value::Absent => return None,
                                Value::Named(value) => WitnessValue::Named(value.clone()),
                                Value::Unnamed(value) => WitnessValue::Unnamed(value.clone()),
                                Value::Set(values) => WitnessValue::Set(values.clone()),
                            };
                            Some(WitnessAttribute {
                                key: (*key).clone(),
                                value,
                            })
                        })
                        .collect(),
                };
                reached.push(Reached {
                    left: key.0.clone(),
                    right: key.1.clone(),
                    phase: next_phase,
                    length: length + 1,
                    via: Some((index, witness)),
                });
                index_of.insert(key, reached.len() - 1);
                if phase == Phase::Start && next_phase == Phase::Prefix {
                    prefixed.push_back(reached.len() - 1);
                } else {
                    pending.push_back(reached.len() - 1);
                }
            }
            // Advance to the next combination of candidate values.
            let mut position = 0;
            while position < selection.len() {
                selection[position] += 1;
                if selection[position] < choices[position].1.len() {
                    break;
                }
                selection[position] = 0;
                position += 1;
            }
            if position == selection.len() {
                break;
            }
        }
    }
    if exact {
        Containment::Contained
    } else {
        Containment::NotDecided {
            construct: "a regex test, or a test with too many operands to enumerate",
        }
    }
}
