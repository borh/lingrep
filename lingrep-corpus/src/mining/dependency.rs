use super::{MiningWork, Symbol, io, key};
use lingrep_core::token_match::{AttributeOrdinal, AttributeValueRef, BoundTokenSentence};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(deny_unknown_fields)]
pub(super) struct Tree {
    values: Arc<[Arc<str>]>,
    children: Vec<Edge>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(deny_unknown_fields)]
struct Edge {
    relation: Arc<str>,
    node: Tree,
}

impl Tree {
    pub(super) fn write_key(&self, bytes: &mut Vec<u8>) {
        key::write_values(bytes, &self.values);
        for edge in &self.children {
            key::write_text(bytes, &edge.relation);
            edge.node.write_key(bytes);
        }
        bytes.push(key::LIST_END);
    }

    pub(super) fn read_key(read: &mut key::KeyReader<'_>, remaining: &mut u8) -> io::Result<Self> {
        *remaining = remaining.checked_sub(1).ok_or_else(key::invalid_key)?;
        let values = read.values()?;
        let mut children = Vec::new();
        while read.next_list_item()? {
            children.push(Edge {
                relation: read.text()?,
                node: Self::read_key(read, remaining)?,
            });
        }
        Ok(Self { values, children })
    }

    pub(super) fn canonicalize(&mut self, width: usize, arity: usize) -> io::Result<usize> {
        if width == 0 || self.values.len() != arity {
            return Err(io::Error::other(
                "subtree must fit --max-width and have the selected attribute arity",
            ));
        }
        let mut size = 1;
        for edge in &mut self.children {
            if edge.relation.is_empty() || edge.relation.as_ref() == "_" {
                return Err(io::Error::other(
                    "a subtree edge requires a dependency label",
                ));
            }
            size += edge.node.canonicalize(width - size, arity)?;
        }
        self.children.sort_unstable();
        Ok(size)
    }
}

#[derive(Default)]
struct Node<'a> {
    children: Vec<usize>,
    parent: Option<usize>,
    relation: Option<&'a str>,
    preorder: usize,
}

fn basic_graph(
    words: &BoundTokenSentence,
    head: AttributeOrdinal,
    relation: AttributeOrdinal,
) -> io::Result<Vec<Node<'_>>> {
    let mut nodes = (0..words.len())
        .map(|_| Node::default())
        .collect::<Vec<_>>();
    let mut roots = Vec::new();
    for index in 0..words.len() {
        let word = words.token(index).expect("sentence word");
        let parent = match word.value(head) {
            Some(AttributeValueRef::Scalar(value)) if !value.is_empty() && value != "_" => {
                let id = value
                    .parse::<usize>()
                    .ok()
                    .filter(|id| *id <= words.len() && *id != index + 1)
                    .ok_or_else(|| io::Error::other("invalid basic dependency head"))?;
                id.checked_sub(1)
            }
            _ => None,
        };
        let edge = match word.value(relation) {
            Some(AttributeValueRef::Scalar(label)) if !label.is_empty() && label != "_" => {
                parent.map(|parent| (parent, label))
            }
            _ => None,
        };
        if let Some((parent, label)) = edge {
            nodes[parent].children.push(index);
            nodes[index].parent = Some(parent);
            nodes[index].relation = Some(label);
        } else {
            roots.push(index);
        }
    }
    let mut next = 0;
    while let Some(index) = roots.pop() {
        nodes[index].preorder = next;
        next += 1;
        roots.extend(nodes[index].children.iter().rev().copied());
    }
    if next != words.len() {
        return Err(io::Error::other("cycle in basic dependency heads"));
    }
    Ok(nodes)
}

fn tree_at(
    index: usize,
    selected: &[usize],
    nodes: &[Node<'_>],
    symbols: &[Option<Arc<[Arc<str>]>>],
) -> Tree {
    let mut children = selected
        .iter()
        .copied()
        .filter(|&child| nodes[child].parent == Some(index))
        .map(|child| Edge {
            relation: Arc::from(nodes[child].relation.expect("selected child has an edge")),
            node: tree_at(child, selected, nodes, symbols),
        })
        .collect::<Vec<_>>();
    children.sort_unstable();
    Tree {
        values: Arc::clone(symbols[index].as_ref().expect("selected node has a symbol")),
        children,
    }
}

struct Enumerator<'a, 'b, F> {
    nodes: &'a [Node<'a>],
    symbols: &'a [Option<Arc<[Arc<str>]>>],
    width: usize,
    work: &'a mut MiningWork<'b>,
    emit: F,
}

impl<F: FnMut(Tree) -> io::Result<()>> Enumerator<'_, '_, F> {
    fn grow(&mut self, selected: &mut Vec<usize>) -> io::Result<()> {
        self.work.step()?;
        (self.emit)(tree_at(selected[0], selected, self.nodes, self.symbols))?;
        if selected.len() == self.width {
            return Ok(());
        }
        let last = self.nodes[*selected.last().expect("selected root")].preorder;
        for position in 0..selected.len() {
            for child in 0..self.nodes[selected[position]].children.len() {
                self.work.step()?;
                let child = self.nodes[selected[position]].children[child];
                if self.nodes[child].preorder > last && self.symbols[child].is_some() {
                    selected.push(child);
                    self.grow(selected)?;
                    selected.pop();
                }
            }
        }
        Ok(())
    }
}

pub(super) fn visit(
    words: &BoundTokenSentence,
    head: AttributeOrdinal,
    relation: AttributeOrdinal,
    symbols: Vec<Option<Symbol>>,
    width: usize,
    work: &mut MiningWork<'_>,
    emit: impl FnMut(Tree) -> io::Result<()>,
) -> io::Result<()> {
    let nodes = basic_graph(words, head, relation)?;
    let symbols = symbols
        .into_iter()
        .map(|symbol| match symbol {
            Some(Symbol::Scalar { value, .. }) => Some(Arc::from([value])),
            Some(Symbol::Tuple(values)) => Some(values),
            None => None,
        })
        .collect::<Vec<_>>();
    let mut enumerator = Enumerator {
        nodes: &nodes,
        symbols: &symbols,
        width,
        work,
        emit,
    };
    let mut selected = Vec::with_capacity(width);
    for (index, value) in symbols.iter().enumerate() {
        if value.is_some() {
            selected.push(index);
            enumerator.grow(&mut selected)?;
            selected.clear();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(values: &[&str], edges: Vec<(&str, Tree)>) -> Tree {
        Tree {
            values: values.iter().map(|value| Arc::from(*value)).collect(),
            children: edges
                .into_iter()
                .map(|(label, node)| Edge {
                    relation: Arc::from(label),
                    node,
                })
                .collect(),
        }
    }

    fn isomorphic(left: &Tree, right: &Tree) -> bool {
        fn pair(left: &[Edge], right: &[Edge], used: u8) -> bool {
            let Some((first, remaining)) = left.split_first() else {
                return true;
            };
            right.iter().enumerate().any(|(index, candidate)| {
                used & (1 << index) == 0
                    && candidate.relation == first.relation
                    && isomorphic(&first.node, &candidate.node)
                    && pair(remaining, right, used | (1 << index))
            })
        }
        left.values == right.values
            && left.children.len() == right.children.len()
            && pair(&left.children, &right.children, 0)
    }

    #[test]
    fn canonical_subtree_equality_matches_isomorphism_oracle() {
        let noun = tree(&["N"], vec![]);
        let noun_with_local = |relation| tree(&["N"], vec![(relation, noun.clone())]);
        let trees = [
            tree(
                &["V"],
                vec![("obj", noun.clone()), ("obj", noun_with_local("dep"))],
            ),
            tree(
                &["V"],
                vec![("obj", noun_with_local("dep")), ("obj", noun.clone())],
            ),
            tree(
                &["V"],
                vec![("obj", noun.clone()), ("obj", noun_with_local("case"))],
            ),
            tree(&["V"], vec![("obj", noun.clone()), ("obj", noun.clone())]),
            tree(&["V"], vec![("obj", noun.clone()), ("nsubj", noun.clone())]),
            tree(
                &["V"],
                vec![("obj", noun.clone()), ("nsubj", tree(&["ADJ"], vec![]))],
            ),
        ];
        for left in &trees {
            for right in &trees {
                let mut canonical_left = left.clone();
                let mut canonical_right = right.clone();
                canonical_left.canonicalize(5, 1).unwrap();
                canonical_right.canonicalize(5, 1).unwrap();
                assert_eq!(canonical_left == canonical_right, isomorphic(left, right));
            }
        }
    }
}
