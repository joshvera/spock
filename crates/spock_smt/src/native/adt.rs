//! Algebraic Datatypes (ADT) theory helper for the native CDCL(T) solver.
//!
//! Enforces the five ADT axioms lazily over EUF equivalence classes:
//! 1. **Projection**: `sel_j(C_k(a_0, ..., a_{m-1})) = a_j`
//! 2. **Injectivity**: `C_k(a_0, ...) = C_k(b_0, ...) => a_j = b_j`
//! 3. **Distinctness (Clash)**: `C_j(...) != C_k(...)` for `j != k`
//! 4. **Tester / Exhaustiveness**: every ADT term matches exactly one constructor, and
//!    `((_ is C_k) x)` links `x` to `C_k(sel_0(x), ...)`
//! 5. **Acyclicity (Occurs Check)**: no equivalence class can properly contain itself

use rustc_hash::{FxHashMap, FxHashSet};

use crate::cdcl::Lit;
use crate::native::ast::{Sort, Term, TermArena, TermId};
use crate::native::euf::{EufSolver, NodeId};

/// Tracked constructor application `term = dt_name::ctor_idx(args...)`.
#[derive(Debug, Clone)]
pub struct CtorApp {
    pub term: TermId,
    pub node: NodeId,
    pub dt_name: String,
    pub ctor_idx: usize,
    pub args: Vec<(TermId, NodeId)>,
}

/// Tracked selector application `term = sel(arg)` for `dt_name::ctor_idx.field_idx`.
#[derive(Debug, Clone)]
pub struct SelectorApp {
    pub term: TermId,
    pub node: NodeId,
    pub arg_term: TermId,
    pub arg_node: NodeId,
    pub dt_name: String,
    pub ctor_idx: usize,
    pub field_idx: usize,
}

/// Tracked tester `((_ is ctor) arg)` bound to SAT literal `lit`.
#[derive(Debug, Clone)]
pub struct TesterAtom {
    pub arg_term: TermId,
    pub arg_node: NodeId,
    pub dt_name: String,
    pub ctor_idx: usize,
    pub lit: Lit,
}

/// Requested ADT action for the CDCL(T) orchestrator.
#[derive(Debug, Clone)]
pub enum AdtLemma {
    /// Immediate conflict clause (all literals currently `False`).
    Conflict(Vec<Lit>),
    /// Implied equality: `premises (all False) \/ (lhs = rhs)`.
    ImplyEq { premises: Vec<Lit>, lhs: TermId, rhs: TermId },
    /// Expand tester `((_ is C_k) arg)`: `not(tester_lit) \/ (arg = C_k(sel_0(arg), ...))`.
    ExpandTester { tester_lit: Lit, arg: TermId, dt_name: String, ctor_idx: usize },
    /// Contrapositive congruence on disequal same-constructor applications:
    /// `lhs = rhs \/ OR_i (a_i != b_i)` so nested array/ADT field disequalities trigger
    /// extensionality.
    CtorCongruence { lhs: TermId, rhs: TermId, arg_pairs: Vec<(TermId, TermId)> },
}

/// Tracks all datatype terms, constructors, selectors, and testers.
#[derive(Debug, Default)]
pub struct AdtTheory {
    pub ctors: Vec<CtorApp>,
    pub selectors: Vec<SelectorApp>,
    pub testers: Vec<TesterAtom>,
    ctor_seen: FxHashSet<TermId>,
    selector_seen: FxHashSet<TermId>,
    /// Terms for which we have already emitted tester expansion `is_Ck(x) => x = Ck(sel(x)...)`.
    expanded_testers: FxHashSet<(TermId, usize)>,
    /// Pairs of constructor terms for which `CtorCongruence` has already been emitted.
    expanded_diseqs: FxHashSet<(TermId, TermId)>,
    /// Terms for which we have already emitted exhaustiveness + mutual exclusion.
    exhaustiveness_done: FxHashSet<TermId>,
}

impl AdtTheory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_ctor(
        &mut self,
        term: TermId,
        node: NodeId,
        dt_name: String,
        ctor_idx: usize,
        args: Vec<(TermId, NodeId)>,
    ) {
        if self.ctor_seen.insert(term) {
            self.ctors.push(CtorApp { term, node, dt_name, ctor_idx, args });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn register_selector(
        &mut self,
        term: TermId,
        node: NodeId,
        arg_term: TermId,
        arg_node: NodeId,
        dt_name: String,
        ctor_idx: usize,
        field_idx: usize,
    ) {
        if self.selector_seen.insert(term) {
            self.selectors.push(SelectorApp {
                term,
                node,
                arg_term,
                arg_node,
                dt_name,
                ctor_idx,
                field_idx,
            });
        }
    }

    pub fn register_tester(
        &mut self,
        arg_term: TermId,
        arg_node: NodeId,
        dt_name: String,
        ctor_idx: usize,
        lit: Lit,
    ) {
        self.testers.push(TesterAtom { arg_term, arg_node, dt_name, ctor_idx, lit });
    }

    pub fn mark_exhaustiveness_done(&mut self, term: TermId) -> bool {
        self.exhaustiveness_done.insert(term)
    }

    /// Checks ADT consistency against the current EUF equivalence classes and SAT valuation.
    pub fn check(
        &mut self,
        arena: &TermArena,
        euf: &EufSolver,
        sat_val: impl Fn(Lit) -> Option<bool>,
    ) -> Vec<AdtLemma> {
        let mut out = Vec::new();

        // Map each EUF class root -> constructors currently in that class.
        let mut class_ctors: FxHashMap<NodeId, Vec<usize>> = FxHashMap::default();
        for (idx, c) in self.ctors.iter().enumerate() {
            let root = euf.find(c.node);
            class_ctors.entry(root).or_default().push(idx);
        }

        // 1. Clash (distinctness) & Injectivity among constructors in the same class.
        for indices in class_ctors.values() {
            if indices.len() < 2 {
                continue;
            }
            let first = &self.ctors[indices[0]];
            for &other_idx in &indices[1..] {
                let other = &self.ctors[other_idx];
                if first.dt_name != other.dt_name {
                    continue;
                }
                if first.ctor_idx != other.ctor_idx {
                    let clause = euf.explain_as_conflict_lits(first.node, other.node);
                    return vec![AdtLemma::Conflict(clause)];
                }
                // Same constructor: enforce injectivity on every argument pair.
                for (&(ta, na), &(tb, nb)) in first.args.iter().zip(other.args.iter()) {
                    if !euf.are_equal(na, nb) {
                        let premises = euf.explain_as_conflict_lits(first.node, other.node);
                        out.push(AdtLemma::ImplyEq { premises, lhs: ta, rhs: tb });
                    }
                }
            }
        }

        // 2. Projection: if `sel_j(x)` has `find(x) == find(C_k(a_0, ...))` with matching ctor,
        //    enforce `sel_j(x) = a_j`.
        for sel in &self.selectors {
            let arg_root = euf.find(sel.arg_node);
            if let Some(c_indices) = class_ctors.get(&arg_root) {
                for &ci in c_indices {
                    let c = &self.ctors[ci];
                    if c.dt_name == sel.dt_name && c.ctor_idx == sel.ctor_idx {
                        let (field_term, field_node) = c.args[sel.field_idx];
                        if !euf.are_equal(sel.node, field_node) {
                            let premises = euf.explain_as_conflict_lits(sel.arg_node, c.node);
                            out.push(AdtLemma::ImplyEq {
                                premises,
                                lhs: sel.term,
                                rhs: field_term,
                            });
                        }
                        break;
                    }
                }
            }
        }

        // 3a. Tester consistency against constructors in the same EUF class (conflicts ONLY,
        //     before mutating `expanded_testers` so no `ExpandTester` lemma can ever be dropped!).
        for t in &self.testers {
            let Some(val) = sat_val(t.lit) else {
                continue;
            };
            let root = euf.find(t.arg_node);
            if let Some(c_indices) = class_ctors.get(&root) {
                let c = &self.ctors[c_indices[0]];
                if c.dt_name == t.dt_name {
                    let matches = c.ctor_idx == t.ctor_idx;
                    if val != matches {
                        let mut clause = euf.explain_as_conflict_lits(t.arg_node, c.node);
                        // If val == true, `t.lit` is True so negate it; if val == false, `t.lit` is False.
                        clause.push(if val { t.lit.not() } else { t.lit });
                        clause.sort_unstable();
                        clause.dedup();
                        return vec![AdtLemma::Conflict(clause)];
                    }
                }
            }
        }

        // 4. Tester agreement across equal terms (conflicts ONLY, before `ExpandTester`).
        let mut class_true_tester: FxHashMap<NodeId, &TesterAtom> = FxHashMap::default();
        for t in &self.testers {
            if sat_val(t.lit) == Some(true) {
                let root = euf.find(t.arg_node);
                if let Some(prev) = class_true_tester.get(&root) {
                    if prev.dt_name == t.dt_name && prev.ctor_idx != t.ctor_idx {
                        let mut clause = euf.explain_as_conflict_lits(prev.arg_node, t.arg_node);
                        clause.push(prev.lit.not());
                        clause.push(t.lit.not());
                        clause.sort_unstable();
                        clause.dedup();
                        return vec![AdtLemma::Conflict(clause)];
                    }
                } else {
                    class_true_tester.insert(root, t);
                }
            }
        }
        for t in &self.testers {
            if sat_val(t.lit) == Some(false) {
                let root = euf.find(t.arg_node);
                if let Some(prev) = class_true_tester.get(&root)
                    && prev.dt_name == t.dt_name
                    && prev.ctor_idx == t.ctor_idx
                {
                    let mut clause = euf.explain_as_conflict_lits(prev.arg_node, t.arg_node);
                    clause.push(prev.lit.not());
                    clause.push(t.lit);
                    clause.sort_unstable();
                    clause.dedup();
                    return vec![AdtLemma::Conflict(clause)];
                }
            }
        }

        // 5. Acyclicity (occurs check) BEFORE mutating `expanded_testers`.
        if let Some(conflict) = self.check_acyclicity(arena, euf, &class_ctors) {
            return vec![AdtLemma::Conflict(conflict)];
        }

        // 3b. Lazy tester expansion: `((_ is C_k) arg)` is True and `arg`'s class has no ctor yet.
        //     Safe to mutate `expanded_testers` now because no conflict can discard `out`.
        for t in &self.testers {
            if sat_val(t.lit) != Some(true) {
                continue;
            }
            let root = euf.find(t.arg_node);
            if !class_ctors.contains_key(&root)
                && self.expanded_testers.insert((t.arg_term, t.ctor_idx))
            {
                out.push(AdtLemma::ExpandTester {
                    tester_lit: t.lit,
                    arg: t.arg_term,
                    dt_name: t.dt_name.clone(),
                    ctor_idx: t.ctor_idx,
                });
            }
        }

        // 6. Contrapositive constructor congruence on active EUF disequalities:
        //    if `C_k(a_0, ...) != C_k(b_0, ...)`, emit `C_k(a) = C_k(b) \/ OR_i (a_i != b_i)`
        //    so field-level disequalities (especially on `Array` fields!) trigger extensionality.
        for &(a, b, _eq_lit) in euf.active_diseqs() {
            let ra = euf.find(a);
            let rb = euf.find(b);
            if ra == rb {
                continue;
            }
            if let (Some(ca_list), Some(cb_list)) = (class_ctors.get(&ra), class_ctors.get(&rb)) {
                let ca = &self.ctors[ca_list[0]];
                let cb = &self.ctors[cb_list[0]];
                if ca.dt_name == cb.dt_name && ca.ctor_idx == cb.ctor_idx && !ca.args.is_empty() {
                    let key =
                        if ca.term <= cb.term { (ca.term, cb.term) } else { (cb.term, ca.term) };
                    if self.expanded_diseqs.insert(key) {
                        let arg_pairs = ca
                            .args
                            .iter()
                            .zip(cb.args.iter())
                            .map(|(&(ta, _), &(tb, _))| (ta, tb))
                            .collect();
                        out.push(AdtLemma::CtorCongruence {
                            lhs: ca.term,
                            rhs: cb.term,
                            arg_pairs,
                        });
                    }
                }
            }
        }

        out
    }

    fn check_acyclicity(
        &self,
        arena: &TermArena,
        euf: &EufSolver,
        class_ctors: &FxHashMap<NodeId, Vec<usize>>,
    ) -> Option<Vec<Lit>> {
        // State: 0 = unvisited, 1 = on stack, 2 = done.
        let mut color: FxHashMap<NodeId, u8> = FxHashMap::default();
        // Stack entries: `(class_root, ctor_node, child_node_taken)`
        let mut stack: Vec<(NodeId, NodeId, NodeId)> = Vec::new();

        for &start_root in class_ctors.keys() {
            if color.get(&start_root).copied().unwrap_or(0) != 0 {
                continue;
            }
            if let Some(clause) =
                self.dfs_cycle(start_root, arena, euf, class_ctors, &mut color, &mut stack)
            {
                return Some(clause);
            }
        }
        None
    }

    fn dfs_cycle(
        &self,
        u: NodeId,
        arena: &TermArena,
        euf: &EufSolver,
        class_ctors: &FxHashMap<NodeId, Vec<usize>>,
        color: &mut FxHashMap<NodeId, u8>,
        stack: &mut Vec<(NodeId, NodeId, NodeId)>,
    ) -> Option<Vec<Lit>> {
        color.insert(u, 1);
        if let Some(c_indices) = class_ctors.get(&u) {
            let c = &self.ctors[c_indices[0]];
            for &(arg_term, arg_node) in &c.args {
                // Only datatype-sorted children can participate in an ADT cycle.
                if !matches!(arena.sort(arena.term_sort(arg_term)), Sort::Datatype(_)) {
                    continue;
                }
                let v = euf.find(arg_node);
                stack.push((u, c.node, arg_node));
                match color.get(&v).copied().unwrap_or(0) {
                    1 => {
                        // Found cycle starting at `v`! Explain all EUF equalities linking
                        // each `child_node` to the next `ctor_node` along the cycle.
                        let pos = stack.iter().position(|&(r, _, _)| r == v).unwrap();
                        let cycle = &stack[pos..];
                        let mut clause = Vec::new();
                        for i in 0..cycle.len() {
                            let child_node = cycle[i].2;
                            let next_ctor_node = cycle[(i + 1) % cycle.len()].1;
                            clause.extend(euf.explain_as_conflict_lits(child_node, next_ctor_node));
                        }
                        clause.sort_unstable();
                        clause.dedup();
                        return Some(clause);
                    }
                    0 => {
                        if let Some(clause) =
                            self.dfs_cycle(v, arena, euf, class_ctors, color, stack)
                        {
                            return Some(clause);
                        }
                    }
                    _ => {}
                }
                stack.pop();
            }
        }
        color.insert(u, 2);
        None
    }

    /// Helper: builds `C_k(sel_0(arg), ..., sel_{m-1}(arg))` in `arena`.
    pub fn build_ctor_from_selectors(
        arena: &mut TermArena,
        dt_name: &str,
        ctor_idx: usize,
        arg: TermId,
    ) -> TermId {
        let def = arena.datatypes[dt_name].clone();
        let ctor = &def.ctors[ctor_idx];
        let mut field_terms = Vec::with_capacity(ctor.fields.len());
        for (sel_name, sel_sort) in &ctor.fields {
            let sel = arena.intern_term(
                Term::App { func: sel_name.clone(), args: vec![arg], sort: *sel_sort },
                *sel_sort,
            );
            field_terms.push(sel);
        }
        arena.intern_term(
            Term::App { func: ctor.name.clone(), args: field_terms, sort: def.sort },
            def.sort,
        )
    }
}
