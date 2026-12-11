use std::collections::{BTreeSet, HashSet};

use compact_str::CompactString;
use serde::{Deserialize, Serialize};

use super::model::DefinitionVisibility;
use super::{CompileOutput, collect_references, parameters};
use crate::fsm::policy::is_hidden;

#[derive(Clone, Debug, Default)]
pub struct DefinitionHits(HashSet<CompactString>);

impl DefinitionHits {
    pub fn record(&mut self, definition: &str) {
        if !self.0.contains(definition) {
            self.0.insert(definition.into());
        }
    }

    pub fn merge(&mut self, other: Self) {
        self.0.extend(other.0);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DefinitionCoverage {
    pub emitting: EmittingCoverage,
    pub fragments: HelperCoverage,
    pub sets: HelperCoverage,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EmittingCoverage {
    pub with_matches: usize,
    pub without_matches: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct HelperCoverage {
    pub reachable: usize,
    pub unreachable: Vec<String>,
}

impl CompileOutput {
    /// Counts authored definitions using post-policy hits. Helper reachability
    /// follows body references from hit definitions, including unvisited branches.
    pub fn definition_coverage(&self, hits: &DefinitionHits) -> DefinitionCoverage {
        let program = &self.no_match.program;
        let policy = self.matcher.catalog_policy();
        let mut emitting = EmittingCoverage::default();
        let mut frontier = Vec::new();
        for definition in &program.definitions {
            let name = definition.name.as_str();
            if !definition.is_emitting()
                || is_hidden(name)
                || !policy.selects_name(policy.published_name(name))
            {
                continue;
            }
            if hits.0.contains(name) {
                emitting.with_matches += 1;
                frontier.push(definition.id);
            } else {
                emitting.without_matches.push(name.to_owned());
            }
        }

        let mut visited = BTreeSet::new();
        let mut reached_definitions = BTreeSet::new();
        let mut reached_sets = BTreeSet::new();
        while let Some(id) = frontier.pop() {
            if !visited.insert(id) {
                continue;
            }
            let definition = &program.definitions[id.index()];
            reached_definitions.insert(parameters::authored_name(&definition.name));
            if let Some(sets) = program.set_uses.get(&id) {
                reached_sets.extend(sets.iter());
            }
            if let Some(expr) = definition.expr() {
                let mut references = BTreeSet::new();
                collect_references(expr, &mut references);
                frontier.extend(references);
            }
        }

        let mut fragments = HelperCoverage::default();
        for definition in &program.definitions {
            let name = definition.name.as_str();
            if definition.visibility() == Some(DefinitionVisibility::Fragment)
                && parameters::authored_name(&definition.name) == name
                && !self.deselected_emitters.contains(&definition.name)
            {
                fragments.record(name, reached_definitions.contains(name));
            }
        }
        let mut sets = HelperCoverage::default();
        for set in &program.sets {
            sets.record(&set.name, reached_sets.contains(&set.name));
        }

        DefinitionCoverage {
            emitting,
            fragments,
            sets,
        }
    }
}

impl HelperCoverage {
    fn record(&mut self, name: &str, reached: bool) {
        if reached {
            self.reachable += 1;
        } else {
            self.unreachable.push(name.to_owned());
        }
    }
}
