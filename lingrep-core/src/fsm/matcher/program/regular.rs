use super::*;

#[derive(Clone, Copy)]
struct State {
    node: EnhancedNodeId,
    op: usize,
    previous_hop: Option<usize>,
}

#[derive(Default)]
struct Search {
    seen: BTreeSet<(EnhancedNodeId, usize)>,
    queue: Vec<State>,
}

impl Search {
    fn enqueue(
        &mut self,
        budget: &mut MatchBudget<'_>,
        pattern: &str,
        state: State,
    ) -> Result<(), MatchResourceError> {
        budget.step(pattern)?;
        let key = (state.node, state.op);
        if self.seen.contains(&key) {
            return Ok(());
        }
        let bytes = btree_storage_bytes::<(EnhancedNodeId, usize), ()>;
        budget.allocate(pattern, bytes(self.seen.len() + 1) - bytes(self.seen.len()))?;
        self.seen.insert(key);
        push(&mut self.queue, state, budget, pattern)
    }
}

fn push<T>(
    buffer: &mut Vec<T>,
    value: T,
    budget: &mut MatchBudget<'_>,
    pattern: &str,
) -> Result<(), MatchResourceError> {
    if buffer.len() == buffer.capacity() {
        let additional = buffer.len().max(4);
        budget.allocate(pattern, additional.saturating_mul(size_of::<T>()))?;
        buffer.reserve_exact(additional);
    }
    buffer.push(value);
    Ok(())
}

impl SentenceGraphIndex<'_> {
    pub(super) fn rooted(&self, node: EnhancedNodeId) -> bool {
        matches!(node, EnhancedNodeId::Word { token_index } if self.basic_rooted[token_index])
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn regular_pairs<S: TokenSequence + ?Sized>(
        &self,
        budget: &mut MatchBudget<'_>,
        pattern: &str,
        layer: &RuntimeLayer,
        ops: &BoundPath,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
        head: Option<EnhancedNodeId>,
        dependent: Option<EnhancedNodeId>,
        mut witness: Option<&mut Vec<EnhancedNodeId>>,
        mut visit: impl FnMut(
            &mut MatchBudget<'_>,
            EnhancedNodeId,
            EnhancedNodeId,
        ) -> Result<(), MatchResourceError>,
    ) -> Result<bool, MatchResourceError> {
        let basic = matches!(layer, RuntimeLayer::Basic { .. });
        let words = (0..tokens.len()).map(|token_index| EnhancedNodeId::Word { token_index });
        let empty = graph.filter(|_| !basic).into_iter().flat_map(|g| {
            g.empty_nodes()
                .iter()
                .map(crate::corpus::conllu::EnhancedEmptyNode::id)
        });
        let origins = head
            .into_iter()
            .chain(words.chain(empty).take_while(|_| head.is_none()));
        let mut found = false;
        for origin in origins {
            budget.step(pattern)?;
            if basic && !self.rooted(origin) {
                continue;
            }
            let mut search = Search::default();
            search.enqueue(
                budget,
                pattern,
                State {
                    node: origin,
                    op: 0,
                    previous_hop: None,
                },
            )?;
            let mut cursor = 0;
            while let Some(&state) = search.queue.get(cursor) {
                budget.output.check()?;
                let node = state.node;
                match &ops[state.op] {
                    PathOp::Accept => {
                        if dependent.is_none_or(|wanted| wanted == node) {
                            if let Some(route) = witness.as_deref_mut() {
                                let mut index = Some(cursor);
                                while let Some(i) = index {
                                    budget.step(pattern)?;
                                    push(route, search.queue[i].node, budget, pattern)?;
                                    index = search.queue[i].previous_hop;
                                }
                            }
                            visit(budget, origin, node)?;
                            found = true;
                            if dependent.is_some() {
                                break;
                            }
                        }
                    }
                    PathOp::Split(left, right) => {
                        for op in [*left, *right] {
                            search.enqueue(budget, pattern, State { op, ..state })?;
                        }
                    }
                    PathOp::Test { predicates, next } => {
                        for predicate in predicates {
                            budget.work(pattern, predicate.len())?;
                            if matches!(node, EnhancedNodeId::Empty { .. }) {
                                budget.work(pattern, graph.map_or(0, |g| g.empty_nodes().len()))?;
                            }
                            if graph_node_predicate_matches(node, tokens, graph, predicate, &[]) {
                                search.enqueue(budget, pattern, State { op: *next, ..state })?;
                                break;
                            }
                        }
                    }
                    PathOp::Step {
                        labels,
                        inverse,
                        next,
                    } => {
                        let mut follow = |budget: &mut MatchBudget<'_>, to, label: &str| {
                            if relation_label_matches(labels, label) {
                                search.enqueue(
                                    budget,
                                    pattern,
                                    State {
                                        node: to,
                                        op: *next,
                                        previous_hop: Some(cursor),
                                    },
                                )?;
                            }
                            Ok::<_, MatchResourceError>(())
                        };
                        self.neighbors(budget, pattern, node, basic, *inverse, &mut follow)?;
                    }
                }
                cursor += 1;
            }
        }
        Ok(found)
    }

    fn neighbors(
        &self,
        budget: &mut MatchBudget<'_>,
        pattern: &str,
        node: EnhancedNodeId,
        basic: bool,
        inverse: bool,
        mut follow: impl FnMut(
            &mut MatchBudget<'_>,
            EnhancedNodeId,
            &str,
        ) -> Result<(), MatchResourceError>,
    ) -> Result<(), MatchResourceError> {
        if basic {
            let EnhancedNodeId::Word { token_index } = node else {
                return Ok(());
            };
            if inverse {
                if let Some((parent, label)) = self.basic_parent[token_index] {
                    budget.step(pattern)?;
                    follow(
                        budget,
                        EnhancedNodeId::Word {
                            token_index: parent,
                        },
                        label,
                    )?;
                }
            } else {
                for &child in self.basic_children(token_index) {
                    budget.step(pattern)?;
                    let child = child as usize;
                    if self.basic_rooted[child]
                        && let Some((_, label)) = self.basic_parent[child]
                    {
                        follow(budget, EnhancedNodeId::Word { token_index: child }, label)?;
                    }
                }
            }
        } else {
            let edges = if inverse {
                self.enh_edges_for_dep(node)
            } else {
                self.enh_edges_for_head(node)
            };
            for &idx in edges {
                budget.step(pattern)?;
                let edge = &self.enhanced_edges[idx as usize];
                let EnhancedHead::Node(from) = edge.head() else {
                    continue;
                };
                let (from, to) = if inverse {
                    (edge.dependent(), from)
                } else {
                    (from, edge.dependent())
                };
                if from == node {
                    follow(budget, to, edge.relation())?;
                }
            }
        }
        Ok(())
    }
}
