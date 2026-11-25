use super::types::*;
#[cfg(test)]
use crate::fsm::AttrValueType;
use compact_str::CompactString;

/// The recognition NFA, indexed by state id. State 0 is the shared start.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StateMachineData {
    /// Outgoing transitions of each state, in the order lowering added them.
    pub(crate) transitions: Vec<Vec<(TransitionLabel, usize)>>,
    /// The pattern each state accepts; the lowest name when several do.
    pub(crate) final_pattern: Vec<Option<CompactString>>,
}

/// Lowers `patterns` to the recognition NFA.
///
/// Empty input yields a machine with no states, not just a start state.
pub(crate) fn lower<'a>(
    patterns: impl IntoIterator<Item = (&'a CompactString, &'a Pattern)>,
) -> StateMachineData {
    let mut patterns = patterns.into_iter().peekable();
    if patterns.peek().is_none() {
        return StateMachineData::default();
    }
    let mut machine = StateMachineData {
        transitions: vec![Vec::new()],
        final_pattern: vec![None],
    };
    for (name, pattern) in patterns {
        machine.add_pattern(name, pattern);
    }
    machine
}

impl StateMachineData {
    fn add_pattern(&mut self, name: &CompactString, pattern: &Pattern) {
        // A dedicated start keeps different patterns' initial transitions independent.
        let pattern_start_state = self.allocate_state();
        self.add_epsilon(0, pattern_start_state);

        let element = if pattern.token_specs.len() == 1 {
            pattern.token_specs[0].clone()
        } else {
            PatternElement::And(pattern.token_specs.clone())
        };

        for state in self.lower_element(&element, pattern_start_state) {
            self.mark_final(state, name);
        }
    }

    fn mark_final(&mut self, state: usize, name: &CompactString) {
        let slot = &mut self.final_pattern[state];
        if slot.as_ref().is_none_or(|current| name < current) {
            *slot = Some(name.clone());
        }
    }

    fn allocate_state(&mut self) -> usize {
        self.transitions.push(Vec::new());
        self.final_pattern.push(None);
        self.transitions.len() - 1
    }

    fn push(&mut self, from: usize, label: TransitionLabel, to: usize) {
        self.transitions[from].push((label, to));
    }

    fn add_epsilon(&mut self, from: usize, to: usize) {
        self.push(from, TransitionLabel::epsilon(), to);
    }

    /// Lowers `element` from `start`, returning the states it can end in.
    fn lower_element(&mut self, element: &PatternElement, start: usize) -> Vec<usize> {
        match element {
            PatternElement::And(elements) => {
                elements.iter().fold(vec![start], |states, element| {
                    self.lower_from(element, &states)
                })
            }
            PatternElement::Or(elements) => elements
                .iter()
                .flat_map(|element| self.lower_element(element, start))
                .collect(),
            PatternElement::TokenSpec(token_spec) => {
                let next = self.allocate_state();
                self.push(start, TransitionLabel::consume(token_spec.clone()), next);
                vec![next]
            }
            PatternElement::Repeat { element, min, max } => {
                self.lower_repeat(element, start, *min, *max)
            }
            PatternElement::Assertion(assertion) => {
                let next = self.allocate_state();
                self.push(start, TransitionLabel::assertion(assertion.clone()), next);
                vec![next]
            }
        }
    }

    fn lower_from(&mut self, element: &PatternElement, states: &[usize]) -> Vec<usize> {
        states
            .iter()
            .flat_map(|&state| self.lower_element(element, state))
            .collect()
    }

    fn lower_repeat(
        &mut self,
        element: &PatternElement,
        start: usize,
        min: usize,
        max: Option<usize>,
    ) -> Vec<usize> {
        let mut current = vec![start];
        for _ in 0..min {
            current = self.lower_from(element, &current);
        }

        if let Some(maximum) = max {
            for _ in min..maximum {
                let join = self.allocate_state();
                for &state in &current {
                    self.add_epsilon(state, join);
                }
                for state in self.lower_from(element, &current) {
                    self.add_epsilon(state, join);
                }
                current = vec![join];
            }
            current
        } else {
            let loop_state = self.allocate_state();
            for state in current {
                self.add_epsilon(state, loop_state);
            }
            for state in self.lower_element(element, loop_state) {
                self.add_epsilon(state, loop_state);
            }
            vec![loop_state]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(pos: &str) -> TokenSpec {
        TokenSpec {
            attrs: vec![AttrValue {
                attr: crate::token_match::TokenAttributeIndex::Pos.into(),
                value: AttrValueType::Single(CompactString::from(pos)),
                complement: false,
            }],
        }
    }

    fn pattern(name: &str, element: PatternElement) -> (CompactString, Pattern) {
        (
            CompactString::from(name),
            Pattern {
                name: CompactString::from(name),
                token_specs: vec![element],
                metadata: Default::default(),
            },
        )
    }

    #[test]
    fn empty_input_has_no_states() {
        assert_eq!(lower([]), StateMachineData::default());
    }

    #[test]
    fn a_sequence_allocates_states_in_order_and_accepts_its_last() {
        let (name, pattern) = pattern(
            "p",
            PatternElement::And(vec![
                PatternElement::TokenSpec(spec("NOUN")),
                PatternElement::TokenSpec(spec("VERB")),
            ]),
        );
        assert_eq!(
            lower([(&name, &pattern)]),
            StateMachineData {
                transitions: vec![
                    vec![(TransitionLabel::epsilon(), 1)],
                    vec![(TransitionLabel::consume(spec("NOUN")), 2)],
                    vec![(TransitionLabel::consume(spec("VERB")), 3)],
                    vec![],
                ],
                final_pattern: vec![None, None, None, Some(name)],
            }
        );
    }

    #[test]
    fn a_state_accepting_two_patterns_keeps_the_lowest_name() {
        let mut machine = StateMachineData {
            transitions: vec![Vec::new(), Vec::new()],
            final_pattern: vec![None, None],
        };
        machine.mark_final(1, &CompactString::from("zeta"));
        machine.mark_final(1, &CompactString::from("alpha"));
        machine.mark_final(1, &CompactString::from("mu"));
        assert_eq!(machine.final_pattern[1].as_deref(), Some("alpha"));
    }
}
