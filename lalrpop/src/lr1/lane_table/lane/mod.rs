//! Code to trace out a single lane, collecting information into the
//! lane table as we go.

use crate::grammar::repr::*;
use crate::lr1::core::*;
use crate::lr1::first::FirstSets;
use crate::lr1::lookahead::*;
use crate::lr1::state_graph::StateGraph;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::table::{ConflictIndex, LaneTable};

/// The steps already taken while tracing one conflict. The sets are never
/// iterated, so their order does not affect the output.
#[derive(Default)]
struct Visited<'grammar> {
    /// Items with `index > 0`. Productions are compared by address, because
    /// comparing their contents is slow and each one is allocated only once.
    shifted: HashSet<(StateIndex, *const Production, usize)>,

    /// Items with `index == 0`. Undoing an epsilon move depends only on the
    /// state and the nonterminal, so all the productions of a nonterminal
    /// share one entry.
    epsilon: HashSet<(StateIndex, &'grammar NonterminalString)>,
}

impl<'grammar> Visited<'grammar> {
    /// Returns true if this step was not taken before.
    fn insert(&mut self, state: StateIndex, item: Lr0Item<'grammar>) -> bool {
        if item.index > 0 {
            self.shifted
                .insert((state, std::ptr::from_ref(item.production), item.index))
        } else {
            self.epsilon.insert((state, &item.production.nonterminal))
        }
    }
}

/// Remembers what undoing the epsilon moves to a nonterminal leads to in each
/// state. The items of a state never change, so this can be shared by all the
/// traces over the same states, even if states are added in between. The map
/// is never iterated, so its order does not affect the output.
#[derive(Default)]
pub struct EpsilonMoves<'grammar> {
    map: HashMap<(StateIndex, &'grammar NonterminalString), Rc<EpsilonMove<'grammar>>>,
}

impl<'grammar> EpsilonMoves<'grammar> {
    pub fn get<L: Lookahead>(
        &mut self,
        state: &State<'grammar, L>,
        nonterminal: &'grammar NonterminalString,
        first_sets: &FirstSets,
    ) -> Rc<EpsilonMove<'grammar>> {
        self.map
            .entry((state.index, nonterminal))
            .or_insert_with(|| Rc::new(EpsilonMove::new(state, nonterminal, first_sets)))
            .clone()
    }
}

/// Summarizes all the items `Y = ...p (*) X ...s` of a state, for some `X`.
pub struct EpsilonMove<'grammar> {
    /// The union of `FIRST(...s)` for all the items, without EOF.
    pub lookahead: TokenSet,

    /// The items where `...s` may derive epsilon.
    pub transparent_items: Vec<Lr0Item<'grammar>>,
}

impl<'grammar> EpsilonMove<'grammar> {
    fn new<L: Lookahead>(
        state: &State<'grammar, L>,
        nonterminal: &NonterminalString,
        first_sets: &FirstSets,
    ) -> Self {
        let mut lookahead = TokenSet::new();
        let mut transparent_items = vec![];
        for item in &state.items.vec {
            if item.can_shift_nonterminal(nonterminal) {
                let mut first = first_sets.first0(item.symbol_sets().suffix);
                if first.take_eof() {
                    transparent_items.push(item.to_lr0());
                }
                lookahead.union_with(&first);
            }
        }
        EpsilonMove {
            lookahead,
            transparent_items,
        }
    }
}

pub struct LaneTracer<'trace, 'grammar, L: Lookahead> {
    states: &'trace [State<'grammar, L>],
    first_sets: &'trace FirstSets,
    state_graph: &'trace StateGraph,
    epsilon_moves: &'trace mut EpsilonMoves<'grammar>,
    table: LaneTable<'grammar>,
    start_nt: NonterminalString,
}

impl<'trace, 'grammar, L: Lookahead> LaneTracer<'trace, 'grammar, L> {
    pub fn new(
        grammar: &'grammar Grammar,
        start_nt: NonterminalString,
        states: &'trace [State<'grammar, L>],
        first_sets: &'trace FirstSets,
        state_graph: &'trace StateGraph,
        epsilon_moves: &'trace mut EpsilonMoves<'grammar>,
        conflicts: usize,
    ) -> Self {
        LaneTracer {
            states,
            first_sets,
            state_graph,
            epsilon_moves,
            start_nt,
            table: LaneTable::new(grammar, conflicts),
        }
    }

    pub fn into_table(self) -> LaneTable<'grammar> {
        self.table
    }

    pub fn start_trace(
        &mut self,
        state: StateIndex,
        conflict: ConflictIndex,
        action: Action<'grammar>,
    ) {
        let mut visited = Visited::default();

        // if the conflict item is a "shift" item, then the context
        // is always the terminal to shift (and conflicts only arise
        // around shifting terminal, so it must be a terminal)
        match action {
            Action::Shift(term, _) => {
                let mut token_set = TokenSet::new();
                token_set.insert(Token::Terminal(term));
                self.table.add_lookahead(state, conflict, &token_set);
            }

            Action::Reduce(prod) => {
                let item = Item::lr0(prod, prod.symbols.len());
                self.table.add_lookahead(state, conflict, &TokenSet::new());
                self.continue_trace(state, conflict, item, &mut visited);
            }
        }
    }

    fn continue_trace(
        &mut self,
        state: StateIndex,
        conflict: ConflictIndex,
        item: Lr0Item<'grammar>,
        visited: &mut Visited<'grammar>,
    ) {
        debug!("continue_trace:  state={:?}, index={:?}", state, item.index);
        if !visited.insert(state, item) {
            return;
        }

        if item.index > 0 {
            // This item was reached by shifting some symbol.  We need
            // to unshift that symbol, which means we walk backwards
            // to predecessors of `state` in the state graph.
            //
            // Example:
            //
            //     X = ...p T (*) ...s
            //
            // Here we would be "unshifting" T, which means we will
            // walk to predecessors of the current state that were
            // reached by shifting T. Those predecessors will contain
            // an item like `X = ...p (*) T ...s`, which we will then
            // process in turn.
            let unshifted_item = Item {
                index: item.index - 1,
                ..item
            };
            let shifted_symbol = &item.production.symbols[unshifted_item.index];
            let predecessors = self.state_graph.predecessors(state, shifted_symbol);
            for predecessor in predecessors {
                self.table.add_successor(predecessor, state);
                self.continue_trace(predecessor, conflict, unshifted_item, visited);
            }
            return;
        }

        // Either: we are in the start state, or this item was
        // reached by an epsilon transition. We have to
        // "unepsilon", which means that we search elsewhere in
        // the state for where the epsilon transition could have
        // come from.
        //
        // Example:
        //
        //     X = (*) ...
        //
        // We will search for other items in the same state like:
        //
        //     Y = ...p (*) X ...s
        //
        // We can then insert `FIRST(...s)` as lookahead for
        // `conflict`. If `...s` may derive epsilon, though, we
        // have to recurse and search with the previous item.

        let nonterminal = &item.production.nonterminal;
        if *nonterminal == self.start_nt {
            // as a special case, if the `X` above is the special, synthetic
            // start-terminal, then the only thing that comes afterwards is EOF.
            self.table.add_lookahead(state, conflict, &TokenSet::eof());
        }

        // NB: Under the normal LR terms, the start nonterminal will
        // only have one production like `X' = X`, in which case this
        // step is useless, but sometimes in tests we don't observe
        // that restriction, so do it anyway.
        let epsilon_move =
            self.epsilon_moves
                .get(&self.states[state.0], nonterminal, self.first_sets);
        self.table
            .add_lookahead(state, conflict, &epsilon_move.lookahead);
        for &pred_item in &epsilon_move.transparent_items {
            self.continue_trace(state, conflict, pred_item, visited);
        }
    }
}
