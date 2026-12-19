//! Disjunctive normal form for a token test.
//!
//! Single-branch conjunctions keep their source attribute order so catalog
//! fingerprints remain unchanged; multi-branch results sort atoms within each
//! branch and sort and deduplicate branches.

#[cfg(test)]
use super::super::AttrValueType;
use super::super::SymbolicAttrValue;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedTest {
    Atom(SymbolicAttrValue),
    And(Vec<ResolvedTest>),
    Or(Vec<ResolvedTest>),
    Not(Box<ResolvedTest>),
}

/// A test whose distribution exceeds the compile budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DnfOverflow {
    pub(crate) branches: usize,
    pub(crate) maximum: usize,
}

pub(crate) fn to_dnf(
    test: &ResolvedTest,
    max_branches: usize,
) -> Result<Vec<Box<[SymbolicAttrValue]>>, DnfOverflow> {
    let mut branches = distribute(test, false, max_branches)?;
    if branches.len() > 1 {
        // Sort atoms before sorting and deduplicating branches so `(a & x)` and `(x & a)` collapse to one branch.
        for branch in &mut branches {
            branch.sort();
        }
        branches.sort();
        branches.dedup();
    }
    Ok(branches.into_iter().map(Vec::into_boxed_slice).collect())
}

/// Pushes negation to the leaves via De Morgan's laws and distributes `And` over `Or`.
fn distribute(
    test: &ResolvedTest,
    negated: bool,
    max_branches: usize,
) -> Result<Vec<Vec<SymbolicAttrValue>>, DnfOverflow> {
    match test {
        ResolvedTest::Atom(atom) => {
            let mut atom = atom.clone();
            if negated {
                atom.complement = !atom.complement;
            }
            Ok(vec![vec![atom]])
        }
        ResolvedTest::Not(inner) => distribute(inner, !negated, max_branches),
        ResolvedTest::And(operands) if !negated => cross_product(operands, negated, max_branches),
        ResolvedTest::Or(operands) if negated => cross_product(operands, negated, max_branches),
        ResolvedTest::And(operands) | ResolvedTest::Or(operands) => {
            let mut branches = Vec::new();
            for operand in operands {
                branches.extend(distribute(operand, negated, max_branches)?);
                if branches.len() > max_branches {
                    return Err(DnfOverflow {
                        branches: branches.len(),
                        maximum: max_branches,
                    });
                }
            }
            Ok(branches)
        }
    }
}

fn cross_product(
    operands: &[ResolvedTest],
    negated: bool,
    max_branches: usize,
) -> Result<Vec<Vec<SymbolicAttrValue>>, DnfOverflow> {
    let mut accumulated: Vec<Vec<SymbolicAttrValue>> = vec![Vec::new()];
    for operand in operands {
        let operand_branches = distribute(operand, negated, max_branches)?;
        let width = accumulated.len().saturating_mul(operand_branches.len());
        if width > max_branches {
            return Err(DnfOverflow {
                branches: width,
                maximum: max_branches,
            });
        }
        let mut next = Vec::with_capacity(width);
        for prefix in &accumulated {
            for branch in &operand_branches {
                let mut combined = prefix.clone();
                combined.extend(branch.iter().cloned());
                next.push(combined);
            }
        }
        accumulated = next;
    }
    Ok(accumulated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr_index(name: &str) -> crate::token_match::AttributeKey {
        match name {
            "orth" => crate::token_match::AttributeKey::new("text").unwrap(),
            "pos1" => crate::token_match::AttributeKey::new("unidic.pos1").unwrap(),
            "pos2" => crate::token_match::AttributeKey::new("unidic.pos2").unwrap(),
            other => panic!("unknown test attribute {other}"),
        }
    }

    fn raw_atom(name: &str, value: &str, complement: bool) -> SymbolicAttrValue {
        SymbolicAttrValue {
            attr: attr_index(name),
            value: AttrValueType::Single(value.into()),
            complement,
        }
    }

    fn atom(name: &str, value: &str) -> ResolvedTest {
        ResolvedTest::Atom(raw_atom(name, value, false))
    }

    fn complemented(name: &str, value: &str) -> ResolvedTest {
        ResolvedTest::Atom(raw_atom(name, value, true))
    }

    #[derive(Clone, Debug)]
    struct TestToken {
        orth: Option<&'static str>,
        pos1: Option<&'static str>,
        pos2: Option<&'static str>,
    }

    impl TestToken {
        fn get(&self, attr: &crate::token_match::AttributeKey) -> Option<&str> {
            match attr.as_str() {
                "text" => self.orth,
                "unidic.pos1" => self.pos1,
                "unidic.pos2" => self.pos2,
                _ => None,
            }
        }
    }

    /// Mirrors `PredicateEvaluator::attribute_matches`, including the
    /// `complement` return when an attribute is absent.
    fn atom_holds(atom: &SymbolicAttrValue, token: &TestToken) -> bool {
        let Some(actual) = token.get(&atom.attr) else {
            return atom.complement;
        };
        let held = match &atom.value {
            AttrValueType::Single(value) => actual == value.as_str(),
            AttrValueType::OneOf(values) => values.iter().any(|v| v.as_str() == actual),
            AttrValueType::NotIn(values) => !values.iter().any(|v| v.as_str() == actual),
            AttrValueType::SetHas(_)
            | AttrValueType::SetHasAny(_)
            | AttrValueType::SetNotHas(_)
            | AttrValueType::SetNotHasAny(_) => false,
            AttrValueType::Contains(needle) => actual.contains(needle.as_str()),
            AttrValueType::NotContains(needle) => !actual.contains(needle.as_str()),
            AttrValueType::Regex(re) => re.is_match(actual),
            AttrValueType::NotRegex(re) => !re.is_match(actual),
        };
        held != atom.complement
    }

    fn every_token() -> Vec<TestToken> {
        let orth_states: [Option<&'static str>; 4] = [None, Some("a"), Some("b"), Some("q")];
        let pos1_states: [Option<&'static str>; 3] = [None, Some("N"), Some("other")];
        let pos2_states: [Option<&'static str>; 3] = [None, Some("X"), Some("other")];
        let mut tokens =
            Vec::with_capacity(orth_states.len() * pos1_states.len() * pos2_states.len());
        for &orth in &orth_states {
            for &pos1 in &pos1_states {
                for &pos2 in &pos2_states {
                    tokens.push(TestToken { orth, pos1, pos2 });
                }
            }
        }
        tokens
    }

    fn every_shape() -> Vec<ResolvedTest> {
        vec![
            atom("orth", "a"),
            complemented("orth", "a"),
            ResolvedTest::And(vec![atom("orth", "a"), atom("pos1", "N")]),
            ResolvedTest::Or(vec![atom("orth", "a"), atom("orth", "b")]),
            ResolvedTest::Not(Box::new(ResolvedTest::And(vec![
                atom("orth", "a"),
                atom("pos1", "N"),
            ]))),
            ResolvedTest::Not(Box::new(ResolvedTest::Or(vec![
                atom("orth", "a"),
                atom("orth", "b"),
            ]))),
            ResolvedTest::Not(Box::new(ResolvedTest::Not(Box::new(atom("orth", "a"))))),
            ResolvedTest::And(vec![
                ResolvedTest::Or(vec![atom("orth", "a"), atom("orth", "b")]),
                ResolvedTest::Or(vec![atom("pos1", "N"), atom("pos2", "X")]),
            ]),
            ResolvedTest::Or(vec![
                ResolvedTest::And(vec![atom("orth", "a"), atom("pos1", "N")]),
                ResolvedTest::And(vec![atom("orth", "b"), atom("pos2", "X")]),
            ]),
            ResolvedTest::Not(Box::new(ResolvedTest::And(vec![
                ResolvedTest::Or(vec![atom("orth", "a"), atom("orth", "b")]),
                ResolvedTest::Not(Box::new(complemented("pos2", "X"))),
            ]))),
        ]
    }

    fn evaluate_tree(test: &ResolvedTest, token: &TestToken) -> bool {
        match test {
            ResolvedTest::Atom(atom) => atom_holds(atom, token),
            ResolvedTest::And(operands) => operands.iter().all(|t| evaluate_tree(t, token)),
            ResolvedTest::Or(operands) => operands.iter().any(|t| evaluate_tree(t, token)),
            ResolvedTest::Not(inner) => !evaluate_tree(inner, token),
        }
    }

    fn evaluate_dnf(branches: &[Box<[SymbolicAttrValue]>], token: &TestToken) -> bool {
        branches
            .iter()
            .any(|branch| branch.iter().all(|atom| atom_holds(atom, token)))
    }

    #[test]
    fn dnf_preserves_the_language_of_every_shape() {
        for shape in every_shape() {
            for token in every_token() {
                assert_eq!(
                    evaluate_dnf(&to_dnf(&shape, 4096).expect("shape is small"), &token),
                    evaluate_tree(&shape, &token),
                    "DNF diverged from the tree on shape {shape:?} at token {token:?}"
                );
            }
        }
    }

    #[test]
    fn multi_branch_output_is_canonically_ordered() {
        let ab = ResolvedTest::Or(vec![atom("orth", "a"), atom("orth", "b")]);
        let ba = ResolvedTest::Or(vec![atom("orth", "b"), atom("orth", "a")]);
        assert_eq!(to_dnf(&ab, 4096).unwrap(), to_dnf(&ba, 4096).unwrap());

        let a_and_x = ResolvedTest::And(vec![atom("orth", "a"), atom("pos1", "N")]);
        let x_and_a = ResolvedTest::And(vec![atom("pos1", "N"), atom("orth", "a")]);
        let one_way = ResolvedTest::Or(vec![a_and_x.clone(), x_and_a.clone()]);
        let other_way = ResolvedTest::Or(vec![x_and_a, a_and_x]);
        assert_eq!(
            to_dnf(&one_way, 4096).unwrap(),
            to_dnf(&other_way, 4096).unwrap(),
            "`(a & x) | (x & a)` and its mirror must produce identical branches"
        );
        assert_eq!(
            to_dnf(&one_way, 4096).unwrap().len(),
            1,
            "duplicate conjunctions must collapse to a single branch"
        );
    }

    #[test]
    fn a_flat_conjunction_is_one_branch_in_source_order() {
        let flat = ResolvedTest::And(vec![
            atom("pos1", "助詞"),
            atom("orth", "を"),
            atom("pos2", "格助詞"),
        ]);
        let branches = to_dnf(&flat, 4096).unwrap();
        assert_eq!(branches.len(), 1);
        assert_eq!(
            branches[0]
                .iter()
                .map(|a| a.attr.clone())
                .collect::<Vec<_>>(),
            vec![
                crate::token_match::AttributeKey::new("unidic.pos1").unwrap(),
                crate::token_match::AttributeKey::new("text").unwrap(),
                crate::token_match::AttributeKey::new("unidic.pos2").unwrap(),
            ],
            "a single branch must preserve source attribute order"
        );
    }

    #[test]
    fn blowup_beyond_the_budget_is_reported_not_built() {
        let wide = ResolvedTest::And(vec![
            ResolvedTest::Or(vec![atom("orth", "a"), atom("orth", "b")]),
            ResolvedTest::Or(vec![atom("orth", "c"), atom("orth", "d")]),
            ResolvedTest::Or(vec![atom("orth", "e"), atom("orth", "f")]),
        ]);
        assert_eq!(to_dnf(&wide, 4096).unwrap().len(), 8);
        let overflow = to_dnf(&wide, 4).expect_err("8 branches exceeds a budget of 4");
        assert_eq!(overflow.maximum, 4);
    }

    #[test]
    fn flatten_arm_overflow_is_reported_for_a_plain_or_and_its_de_morgan_and() {
        let plain_or = ResolvedTest::Or(vec![
            atom("orth", "p"),
            atom("orth", "q"),
            atom("orth", "r"),
        ]);
        assert_eq!(to_dnf(&plain_or, 4096).unwrap().len(), 3);
        let overflow = to_dnf(&plain_or, 2).expect_err("3 branches exceeds a budget of 2");
        assert_eq!(overflow.maximum, 2);

        let negated_and = ResolvedTest::Not(Box::new(ResolvedTest::And(vec![
            atom("orth", "p"),
            atom("orth", "q"),
            atom("orth", "r"),
        ])));
        assert_eq!(to_dnf(&negated_and, 4096).unwrap().len(), 3);
        let overflow = to_dnf(&negated_and, 2).expect_err("3 branches exceeds a budget of 2");
        assert_eq!(overflow.maximum, 2);
    }
}
