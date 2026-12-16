use super::{
    AttributeKey, Candidate, Capture, EnhancedGraph, EnhancedNodeId, ExecutionGraphBindingDecl,
    GraphAssignment, GraphBinding, MatchBudget, MatchResourceError, OutputBudget, Program,
    ProgramMatch, TokenSequence, compact_string_heap_bytes, graph_node_scalar_attributes,
};

impl Program {
    pub(super) fn reserve_assignment<S: TokenSequence + ?Sized>(
        &self,
        budget: &mut MatchBudget<'_>,
        matches: &mut Vec<ProgramMatch>,
        assignment: &GraphAssignment,
        tokens: &S,
        enhanced_graph: Option<&EnhancedGraph>,
    ) -> Result<(), MatchResourceError> {
        let graph_bytes = if self.enhanced_relations.is_empty() && assignment.extra.is_empty() {
            0
        } else {
            self.public_graph_bytes(budget, assignment, tokens, enhanced_graph)?
        };
        if !self.enhanced_relations.is_empty() {
            budget.allocate(
                self.definition.name.as_str(),
                graph_bytes
                    .saturating_add(self.definition.name.len())
                    .saturating_add(
                        self.captures
                            .iter()
                            .map(|capture| 128 + capture.name.len() + capture.path.len())
                            .sum::<usize>(),
                    ),
            )?;
        }
        budget.output.reserve_vec(matches, 1)?;
        if !assignment.nodes.is_empty()
            || !assignment.edges.is_empty()
            || !assignment.extra.is_empty()
        {
            budget.output.reserve(graph_bytes)?;
        }
        Ok(())
    }

    pub(super) fn materialize_bindings<S: TokenSequence + ?Sized>(
        &self,
        output: &OutputBudget<'_>,
        assignment: &GraphAssignment,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
        counts: &[GraphBinding],
        measures: Option<&[GraphBinding]>,
    ) -> Result<Box<[GraphBinding]>, MatchResourceError> {
        let mut bindings = self.public_graph_bindings(assignment, tokens, graph);
        if !counts.is_empty() {
            bindings = append_bindings(output, bindings, counts, !assignment.extra.is_empty())?;
        }
        if let Some(measures) = measures {
            bindings = append_bindings(output, bindings, measures, true)?;
        }
        Ok(bindings)
    }

    pub(super) fn public_captures(
        &self,
        candidate: &Candidate,
        output: &OutputBudget<'_>,
    ) -> Result<Box<[Capture]>, MatchResourceError> {
        let count = self
            .captures
            .iter()
            .filter(|descriptor| {
                descriptor.witness.is_none() && candidate.slots[descriptor.id.index()].is_some()
            })
            .count();
        output.reserve_buffer::<Capture>(count.saturating_mul(2))?;
        let heap_bytes = self
            .captures
            .iter()
            .filter(|descriptor| {
                descriptor.witness.is_none() && candidate.slots[descriptor.id.index()].is_some()
            })
            .fold(0usize, |bytes, descriptor| {
                bytes
                    .saturating_add(compact_string_heap_bytes(&descriptor.name))
                    .saturating_add(compact_string_heap_bytes(&descriptor.path))
            });
        output.reserve(heap_bytes)?;
        let mut captures = Vec::with_capacity(count);
        for descriptor in &self.captures {
            if descriptor.witness.is_some() {
                continue;
            }
            if let Some((start, end)) = candidate.slots[descriptor.id.index()] {
                captures.push(Capture {
                    name: descriptor.name.clone(),
                    path: descriptor.path.clone(),
                    start,
                    end,
                });
            }
        }
        captures.sort_by_key(|capture| (capture.start, capture.end));
        #[cfg(feature = "bench-instrumentation")]
        crate::pipeline_work::add(
            crate::pipeline_work::Counter::CapturesMaterialized,
            captures.len(),
        );
        Ok(captures.into_boxed_slice())
    }

    pub(super) fn public_graph_bytes<S: TokenSequence + ?Sized>(
        &self,
        budget: &mut MatchBudget<'_>,
        assignment: &GraphAssignment,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
    ) -> Result<usize, MatchResourceError> {
        for node in assignment.nodes.values() {
            let probes = match node {
                EnhancedNodeId::Word { .. } => 10,
                EnhancedNodeId::Empty { .. } => graph
                    .map_or(0, |graph| graph.empty_nodes().len())
                    .saturating_mul(2)
                    .saturating_add(10),
            };
            budget.work(self.definition.name.as_str(), probes)?;
        }
        Ok(assignment
            .nodes
            .values()
            .fold(assignment.estimated_bytes(), |bytes, node| {
                let values = match node {
                    EnhancedNodeId::Word { token_index } => {
                        ["text", "lemma", "norm", "upos", "xpos"]
                            .into_iter()
                            .filter_map(|name| {
                                tokens.scalar_key(
                                    *token_index,
                                    &AttributeKey::new(name).expect("canonical graph key"),
                                )
                            })
                            .map(str::len)
                            .sum::<usize>()
                    }
                    EnhancedNodeId::Empty { .. } => graph
                        .and_then(|graph| {
                            graph.empty_nodes().iter().find(|empty| empty.id() == *node)
                        })
                        .map_or(0, |empty| {
                            [empty.form(), empty.lemma(), empty.upos(), empty.xpos()]
                                .into_iter()
                                .flatten()
                                .map(str::len)
                                .sum()
                        }),
                };
                bytes.saturating_add(1024).saturating_add(values)
            }))
    }

    pub(super) fn public_graph_bindings<S: TokenSequence + ?Sized>(
        &self,
        assignment: &GraphAssignment,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
    ) -> Box<[GraphBinding]> {
        self.definition
            .graph_bindings
            .iter()
            .filter_map(|declaration| match declaration {
                ExecutionGraphBindingDecl::Node(name) => {
                    let node = *assignment.nodes.get(name)?;
                    Some(GraphBinding::Node {
                        name: name.clone(),
                        node,
                        attributes: graph_node_scalar_attributes(node, tokens, graph),
                    })
                }
                ExecutionGraphBindingDecl::Edge(name) => {
                    let (head, dependent, relation) = assignment.edges.get(name)?;
                    Some(GraphBinding::Edge {
                        name: name.clone(),
                        head: *head,
                        dependent: *dependent,
                        relation: relation.clone(),
                    })
                }
            })
            .chain(assignment.extra.iter().cloned())
            .collect()
    }
}

fn append_bindings(
    output: &OutputBudget<'_>,
    bindings: Box<[GraphBinding]>,
    extra: &[GraphBinding],
    sort: bool,
) -> Result<Box<[GraphBinding]>, MatchResourceError> {
    output.reserve_buffer::<GraphBinding>(extra.len() + bindings.len())?;
    output.reserve(extra.iter().map(|binding| binding.name().len()).sum())?;
    let mut bindings = bindings.into_vec();
    bindings.extend(extra.iter().cloned());
    if sort {
        bindings.sort();
    }
    Ok(bindings.into_boxed_slice())
}
