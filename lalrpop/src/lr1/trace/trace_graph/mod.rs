use crate::collections::{Map, map};
use crate::grammar::repr::*;
use crate::lr1::core::*;
use crate::lr1::example::*;
use crate::lr1::first::*;
use crate::lr1::lookahead::*;
use petgraph::graph::{EdgeIndex, EdgeReference, Edges, NodeIndex};
use petgraph::prelude::*;
use petgraph::{Directed, EdgeDirection, Graph};
use std::fmt::{Debug, Error, Formatter};

#[cfg(test)]
mod test;

/// Trace graphs are used to summarize how it is that we came to be in
/// a state where we can take some particular shift/reduce action; put
/// another way, how it is that we came to be in a state with some
/// particular LR(1) item.
///
/// The nodes in the graph are each labeled with a TraceGraphNode and
/// hence take one of two forms:
///
/// - TraceGraphNode::Item -- represents an LR0 item. These nodes are
///   used for the starting/end points in the graph only.  Basically a
///   complete trace stretches from the start item to some end item,
///   and all intermediate nodes are nonterminals.
/// - TraceGraphNode::Nonterminal -- if this graph is for a shift,
///   then these represent items where the cursor is at the beginning:
///   `X = (*) ...`. If the graph is for a reduce, they represent
///   items where a reduce is possible without shifting any more
///   terminals (though further reductions may be needed): `X =
///   ... (*) ...s` where `FIRST(...s)` includes `\epsilon`.
///
/// The edges in the graph are also important. They are labeled with
/// `SymbolSets` instances, meaning that each carries a (prefix,
/// cursor, and suffix) tuple. The label on an edge `A -> B` means
/// that transitioning from a state containing `A` to a state
/// containing `B` is possible if you:
///
/// - shift the symbols in `prefix`
/// - `B` will produce the symbol in `cursor`
/// - shift the symbols in `suffix` after `B` is popped
pub struct TraceGraph<'grammar> {
    // A -L-> B means:
    //
    //     Transition from a state containing A to a state containing
    //     B by (pushing|popping) the symbols L.
    //
    // If this trace graph represents a shift backtrace, then the
    // labels are symbols that are pushed. Otherwise they are labels
    // that are popped.
    graph: Graph<TraceGraphNode<'grammar>, SymbolSets<'grammar>>,
    indices: Map<TraceGraphNode<'grammar>, NodeIndex>,
}

#[derive(Clone, Debug, PartialOrd, Ord, PartialEq, Eq)]
pub enum TraceGraphNode<'grammar> {
    Nonterminal(NonterminalString),
    Item(Lr0Item<'grammar>),
}

impl<'grammar> TraceGraph<'grammar> {
    pub fn new() -> Self {
        TraceGraph {
            graph: Graph::new(),
            indices: map(),
        }
    }

    pub fn add_node<T>(&mut self, node: T) -> NodeIndex
    where
        T: Into<TraceGraphNode<'grammar>>,
    {
        let node = node.into();
        let graph = &mut self.graph;
        *self
            .indices
            .entry(node.clone())
            .or_insert_with(|| graph.add_node(node))
    }

    pub fn add_edge<F, T>(&mut self, from: F, to: T, labels: SymbolSets<'grammar>)
    where
        F: Into<TraceGraphNode<'grammar>>,
        T: Into<TraceGraphNode<'grammar>>,
    {
        let from = self.add_node(from.into());
        let to = self.add_node(to.into());
        if !self
            .graph
            .edges_directed(from, EdgeDirection::Outgoing)
            .any(|edge| edge.target() == to && *edge.weight() == labels)
        {
            self.graph.add_edge(from, to, labels);
        }
    }

    pub fn lr0_examples<'graph>(
        &'graph self,
        lr0_item: Lr0Item<'grammar>,
    ) -> PathEnumerator<'graph, 'grammar> {
        PathEnumerator::new(self, lr0_item, None)
    }

    pub fn lr1_examples<'trace>(
        &'trace self,
        first_sets: &FirstSets,
        item: &Lr1Item<'grammar>,
    ) -> PathEnumerator<'trace, 'grammar> {
        let filter = LookaheadFilter::new(self, first_sets, &item.lookahead);
        PathEnumerator::new(self, item.to_lr0(), Some(filter))
    }
}

impl From<NonterminalString> for TraceGraphNode<'_> {
    fn from(val: NonterminalString) -> Self {
        TraceGraphNode::Nonterminal(val)
    }
}

impl<'grammar, L: Lookahead> From<Item<'grammar, L>> for TraceGraphNode<'grammar> {
    fn from(val: Item<'grammar, L>) -> Self {
        (&val).into()
    }
}

impl<'a, 'grammar, L: Lookahead> From<&'a Item<'grammar, L>> for TraceGraphNode<'grammar> {
    fn from(val: &'a Item<'grammar, L>) -> Self {
        TraceGraphNode::Item(val.to_lr0())
    }
}

// This just exists to help with the `Debug` impl
struct TraceGraphEdge<'grammar> {
    from: TraceGraphNode<'grammar>,
    to: TraceGraphNode<'grammar>,
    label: (
        &'grammar [Symbol],
        Option<&'grammar Symbol>,
        &'grammar [Symbol],
    ),
}

impl Debug for TraceGraphEdge<'_> {
    fn fmt(&self, fmt: &mut Formatter<'_>) -> Result<(), Error> {
        write!(fmt, "({:?} -{:?}-> {:?})", self.from, self.label, self.to)
    }
}

impl Debug for TraceGraph<'_> {
    fn fmt(&self, fmt: &mut Formatter<'_>) -> Result<(), Error> {
        let mut s = fmt.debug_list();
        for (node, &index) in &self.indices {
            for edge in self.graph.edges_directed(index, EdgeDirection::Outgoing) {
                let label = edge.weight();
                s.entry(&TraceGraphEdge {
                    from: node.clone(),
                    to: self.graph[edge.target()].clone(),
                    label: (label.prefix, label.cursor, label.suffix),
                });
            }
        }
        s.finish()
    }
}

///////////////////////////////////////////////////////////////////////////
// PathEnumerator
//
// The path enumerator walks a trace graph searching for paths that
// start at a given item and terminate at another item. If such a path
// is found, you can then find the complete list of symbols by calling
// `symbols_and_cursor` and also get access to the state.

pub struct PathEnumerator<'graph, 'grammar> {
    graph: &'graph TraceGraph<'grammar>,
    stack: Vec<EnumeratorState<'graph, 'grammar>>,

    /// If set, only paths that this filter accepts are enumerated.
    filter: Option<LookaheadFilter>,
}

struct EnumeratorState<'graph, 'grammar> {
    index: NodeIndex,
    symbol_sets: SymbolSets<'grammar>,
    edges: Edges<'graph, SymbolSets<'grammar>, Directed>,

    /// True if the filter accepts every way to complete the path up to here.
    /// Always true if there is no filter.
    accepted: bool,
}

impl<'graph, 'grammar> PathEnumerator<'graph, 'grammar> {
    fn new(
        graph: &'graph TraceGraph<'grammar>,
        lr0_item: Lr0Item<'grammar>,
        filter: Option<LookaheadFilter>,
    ) -> Self {
        let start_state = graph.indices[&TraceGraphNode::Item(lr0_item)];
        let mut enumerator = PathEnumerator {
            graph,
            stack: vec![],
            filter,
        };
        let edges = enumerator.incoming_edges(start_state);
        let accepted = enumerator.filter.is_none();
        enumerator.stack.push(EnumeratorState {
            index: start_state,
            symbol_sets: SymbolSets::new(),
            edges,
            accepted,
        });
        enumerator.find_next_trace();
        enumerator
    }

    /// Advance to the next example. Returns false if there are no more
    /// examples.
    pub fn advance(&mut self) -> bool {
        // If we have not yet exhausted all the examples, then the top
        // of the stack should be the last target item that we
        // found. Pop it off.
        match self.stack.pop() {
            Some(top_state) => {
                assert!(match self.graph.graph[top_state.index] {
                    TraceGraphNode::Item(_) => true,
                    TraceGraphNode::Nonterminal(_) => false,
                });

                self.find_next_trace()
            }
            None => false,
        }
    }

    fn incoming_edges(&self, index: NodeIndex) -> Edges<'graph, SymbolSets<'grammar>, Directed> {
        self.graph
            .graph
            .edges_directed(index, EdgeDirection::Incoming)
    }

    /// This is the main operation, written in CPS style and hence it
    /// can seem a bit confusing. The idea is that `find_next_trace`
    /// is called when we are ready to consider the next child of
    /// whatever is on the top of the stack. It simply withdraws
    /// that next child (if any) and hands it to `push_next`.
    fn find_next_trace(&mut self) -> bool {
        if !self.stack.is_empty() {
            let next_edge = {
                let top_of_stack = self.stack.last_mut().unwrap();
                top_of_stack.edges.next()
            };
            self.push_next_child_if_any(next_edge)
        } else {
            false
        }
    }

    /// Invoked with the next child (if any) of the node on the top of
    /// the stack.
    ///
    /// If `next` is `Some`, we simply call `push_next_child`.
    ///
    /// If `next` is `None`, then the node on the top of
    /// the stack *has* no next child, and so it is popped, and then
    /// we call `find_next_trace` again to start with the next child
    /// of the new top of the stack.
    fn push_next_child_if_any(
        &mut self,
        next: Option<EdgeReference<'graph, SymbolSets<'grammar>>>,
    ) -> bool {
        if let Some(edge) = next {
            let index = edge.source();
            let symbol_sets = *edge.weight();
            let mut accepted = self.stack.last().unwrap().accepted;
            if let (false, Some(filter)) = (accepted, &self.filter) {
                match filter.step(self.graph, edge.id(), index) {
                    Step::Reject => return self.find_next_trace(),
                    Step::Undecided => {}
                    Step::Accept => accepted = true,
                }
            }
            self.push_next_child(index, symbol_sets, accepted)
        } else {
            self.stack.pop();
            self.find_next_trace()
        }
    }

    /// Push the next child of the top of the stack onto the stack,
    /// making the child the new top.
    ///
    /// If the child is an `Item` node, we have found the next trace,
    /// and hence our search terminates. We push the symbols from this
    /// item node into the symbols vector and then return true.
    ///
    /// Otherwise, we check whether this new node would cause a cycle.
    /// If so, we do *not* push it, and instead just call
    /// `find_next_trace` again to proceed to the next child of the
    /// current top.
    ///
    /// Finally, if the new node would NOT cause a cycle, then we can
    /// push it onto the stack so that it becomes the new top, and
    /// call `find_next_trace` to start searching its children.
    fn push_next_child(
        &mut self,
        index: NodeIndex,
        symbol_sets: SymbolSets<'grammar>,
        accepted: bool,
    ) -> bool {
        match self.graph.graph[index] {
            TraceGraphNode::Item(_) => {
                // If we reached an item like
                //
                //     X = ...p (*) ...s
                //
                // then we are done, but we still need to push on the
                // symbols `...p`.
                let edges = self.incoming_edges(index);
                self.stack.push(EnumeratorState {
                    index,
                    symbol_sets,
                    edges,
                    accepted,
                });
                true
            }
            TraceGraphNode::Nonterminal(_) => {
                // If this node already appears on the stack, do not
                // visit its children.
                if !self.stack.iter().any(|state| state.index == index) {
                    let edges = self.incoming_edges(index);
                    self.stack.push(EnumeratorState {
                        index,
                        symbol_sets,
                        edges,
                        accepted,
                    });
                }
                self.find_next_trace()
            }
        }
    }

    pub fn found_trace(&self) -> bool {
        !self.stack.is_empty()
    }

    pub fn example(&self) -> Example {
        assert!(self.found_trace());

        let mut symbols = vec![];

        symbols.extend(
            self.stack
                .iter()
                .rev()
                .flat_map(|s| s.symbol_sets.prefix)
                .cloned()
                .map(ExampleSymbol::Symbol),
        );

        let cursor = symbols.len();

        match self.stack[1].symbol_sets.cursor {
            Some(s) => symbols.push(ExampleSymbol::Symbol(s.clone())),
            None => {
                if self.stack[1].symbol_sets.prefix.is_empty() {
                    symbols.push(ExampleSymbol::Epsilon)
                }
            }
        }

        symbols.extend(
            self.stack
                .iter()
                .flat_map(|s| s.symbol_sets.suffix)
                .cloned()
                .map(ExampleSymbol::Symbol),
        );

        let mut cursors = (0, symbols.len());

        let mut reductions: Vec<_> = self.stack[1..]
            .iter()
            .rev()
            .map(|state| {
                let nonterminal = match self.graph.graph[state.index] {
                    TraceGraphNode::Nonterminal(ref nonterminal) => nonterminal.clone(),
                    TraceGraphNode::Item(ref item) => item.production.nonterminal.clone(),
                };
                let reduction = Reduction {
                    start: cursors.0,
                    end: cursors.1,
                    nonterminal,
                };
                cursors.0 += state.symbol_sets.prefix.len();
                cursors.1 -= state.symbol_sets.suffix.len();
                reduction
            })
            .collect();
        reductions.reverse();

        Example {
            symbols,
            cursor,
            reductions,
        }
    }
}

impl Iterator for PathEnumerator<'_, '_> {
    type Item = Example;

    fn next(&mut self) -> Option<Example> {
        if self.found_trace() {
            let example = self.example();
            self.advance();
            Some(example)
        } else {
            None
        }
    }
}

///////////////////////////////////////////////////////////////////////////
// LookaheadFilter

/// Selects the paths whose 1-context contains some specific lookahead.
///
/// The 1-context of a path is `FIRST(...)` of the suffixes on its edges, in
/// order. The number of paths can be exponential in the size of the graph,
/// so rather than computing the 1-context of each complete path, this looks
/// at each edge once. The enumerator can then abandon a path as soon as no
/// way to complete it would be accepted.
struct LookaheadFilter {
    /// Indexed by edge.
    edges: Vec<EdgeFirst>,

    /// Indexed by node. False if the 1-context of the paths that continue
    /// from this node can never contain the lookahead.
    may_accept: Vec<bool>,

    /// True if the lookahead contains EOF, which is what `FIRST` contains if
    /// all the symbols may derive epsilon.
    accepts_epsilon: bool,
}

/// Describes `FIRST(...)` for the symbols that one edge adds to a path.
#[derive(Copy, Clone)]
struct EdgeFirst {
    contains_lookahead: bool,
    derives_epsilon: bool,
}

enum Step {
    /// No path that continues along this edge is accepted.
    Reject,
    /// It depends on the rest of the path.
    Undecided,
    /// Every path that continues along this edge is accepted.
    Accept,
}

impl LookaheadFilter {
    fn new(graph: &TraceGraph<'_>, first_sets: &FirstSets, lookahead: &TokenSet) -> Self {
        let edges = graph
            .graph
            .edge_references()
            .map(|edge| {
                // The cursor is part of the context only on the first edge of
                // a path, which is the one that leads to the starting item.
                let symbol_sets = edge.weight();
                let cursor = match graph.graph[edge.target()] {
                    TraceGraphNode::Item(_) => symbol_sets.cursor,
                    TraceGraphNode::Nonterminal(_) => None,
                };
                let mut first = first_sets.first0(cursor.into_iter().chain(symbol_sets.suffix));
                let derives_epsilon = first.take_eof();
                EdgeFirst {
                    contains_lookahead: first.is_intersecting(lookahead),
                    derives_epsilon,
                }
            })
            .collect();

        let mut filter = LookaheadFilter {
            edges,
            may_accept: vec![false; graph.graph.node_count()],
            accepts_epsilon: lookahead.contains_eof(),
        };

        // Propagate `may_accept` along the edges until nothing changes.
        let mut changed = true;
        while changed {
            changed = false;
            for edge in graph.graph.edge_references() {
                let target = edge.target().index();
                if !filter.may_accept[target]
                    && !matches!(filter.step(graph, edge.id(), edge.source()), Step::Reject)
                {
                    filter.may_accept[target] = true;
                    changed = true;
                }
            }
        }

        filter
    }

    /// Decides what happens to a path that is undecided so far if it
    /// continues along `edge`, which comes from the node `source`.
    fn step(&self, graph: &TraceGraph<'_>, edge: EdgeIndex, source: NodeIndex) -> Step {
        let first = self.edges[edge.index()];
        if first.contains_lookahead {
            return Step::Accept;
        }
        if !first.derives_epsilon {
            return Step::Reject;
        }
        match graph.graph[source] {
            // The path is complete, and all of its symbols derive epsilon.
            TraceGraphNode::Item(_) if self.accepts_epsilon => Step::Accept,
            TraceGraphNode::Item(_) => Step::Reject,
            TraceGraphNode::Nonterminal(_) if self.may_accept[source.index()] => Step::Undecided,
            TraceGraphNode::Nonterminal(_) => Step::Reject,
        }
    }
}
