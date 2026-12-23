//! Computes the union of a whole column of the lane table without building
//! the table, which is all that is needed when the LALR(1) lookahead is
//! enough to resolve a state.
//!
//! The lanes of different conflicts mostly go through the same steps, so the
//! lookahead found from each step is remembered and shared by all of them.

use crate::grammar::repr::*;
use crate::lr1::core::*;
use crate::lr1::first::FirstSets;
use crate::lr1::lookahead::*;
use crate::lr1::state_graph::StateGraph;
use std::collections::HashMap;

use super::lane::EpsilonMoves;

/// For a state and a nonterminal `X`, everything that may follow an `X`
/// parsed from that state. The sets remain valid until the transitions change.
/// The map is never iterated, so its order does not affect the output.
#[derive(Default)]
pub struct FollowSets<'grammar> {
    indices: HashMap<(StateIndex, &'grammar NonterminalString), usize>,
    nodes: Vec<Node>,
}

struct Node {
    lookahead: TokenSet,

    /// While the node is on the stack, the lowest position on it that is known
    /// to be reachable from this node. `COMPLETE` afterwards.
    low: usize,
}

const COMPLETE: usize = usize::MAX;

pub struct FollowTracer<'trace, 'grammar, L: Lookahead> {
    pub states: &'trace [State<'grammar, L>],
    pub first_sets: &'trace FirstSets,
    pub state_graph: &'trace StateGraph,
    pub epsilon_moves: &'trace mut EpsilonMoves<'grammar>,
    pub follow_sets: &'trace mut FollowSets<'grammar>,
    pub start_nt: &'trace NonterminalString,
}

impl<'grammar, L: Lookahead> FollowTracer<'_, 'grammar, L> {
    /// Returns the union of the lookaheads that a `LaneTracer` would add to
    /// the table for the given action.
    pub fn lookahead(&mut self, state: StateIndex, action: &Action<'grammar>) -> TokenSet {
        match *action {
            Action::Shift(ref term, _) => TokenSet::from(Token::Terminal(term.clone())),
            Action::Reduce(production) => {
                let mut lookahead = TokenSet::new();
                for origin in self.state_graph.trace_back(state, &production.symbols) {
                    let node = self.visit(origin, &production.nonterminal, &mut vec![]);
                    lookahead.union_with(&self.follow_sets.nodes[node].lookahead);
                }
                lookahead
            }
        }
    }

    /// Computes the follow set of a node of this graph, and returns its index.
    /// There is an edge from `(p, X)` to `(q, Y)` if `p` has an item
    /// `Y = ...a (*) X ...s` where `...s` may derive epsilon, and `q` leads to
    /// `p` by shifting `...a`. What follows `Y` in `q` also follows `X` in `p`.
    ///
    /// Nodes that can reach each other have the same follow set. They are
    /// found with Tarjan's algorithm for strongly connected components.
    fn visit(
        &mut self,
        state: StateIndex,
        nonterminal: &'grammar NonterminalString,
        stack: &mut Vec<usize>,
    ) -> usize {
        if let Some(&node) = self.follow_sets.indices.get(&(state, nonterminal)) {
            return node;
        }

        let epsilon_move =
            self.epsilon_moves
                .get(&self.states[state.0], nonterminal, self.first_sets);
        let mut lookahead = epsilon_move.lookahead.clone();
        if nonterminal == self.start_nt {
            lookahead.insert_eof();
        }

        let node = self.follow_sets.nodes.len();
        let position = stack.len();
        self.follow_sets.nodes.push(Node {
            lookahead,
            low: position,
        });
        self.follow_sets.indices.insert((state, nonterminal), node);
        stack.push(node);

        for item in &epsilon_move.transparent_items {
            for origin in self
                .state_graph
                .trace_back(state, item.symbol_sets().prefix)
            {
                let next = self.visit(origin, &item.production.nonterminal, stack);
                if next != node {
                    let [node, next] = self
                        .follow_sets
                        .nodes
                        .get_disjoint_mut([node, next])
                        .unwrap();
                    node.lookahead.union_with(&next.lookahead);
                    node.low = node.low.min(next.low);
                }
            }
        }

        if self.follow_sets.nodes[node].low == position {
            // This node is the first one that was visited in its component,
            // and the others are above it on the stack.
            let lookahead = self.follow_sets.nodes[node].lookahead.clone();
            for other in stack.drain(position..) {
                self.follow_sets.nodes[other] = Node {
                    lookahead: lookahead.clone(),
                    low: COMPLETE,
                };
            }
        }
        node
    }
}
