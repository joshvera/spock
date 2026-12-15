//! Theory of Arrays with extensionality, constant arrays, and `(_ map op)`.
//!
//! Lazily generates sound array lemmas over EUF equivalence classes:
//! - **ROW1**: `select(store(a, i, v), i) = v`
//! - **ROW2** (downward & upward): `i = j \/ select(store(a, i, v), j) = select(a, j)`
//! - **Const**: `select(((as const (Array K V)) v), i) = v`
//! - **Map**: `select(((_ map op) a_1 ... a_k), i) = op(select(a_1, i), ..., select(a_k, i))`
//! - **Extensionality**: `a != b => select(a, sk_ab) != select(b, sk_ab)`

use rustc_hash::{FxHashMap, FxHashSet};

use crate::cdcl::Lit;
use crate::native::ast::{Sort, Term, TermArena, TermId};
use crate::native::euf::{EufSolver, NodeId};
use crate::native::proof::TheoryLemmaKind;

#[derive(Debug, Clone)]
pub struct SelectTerm {
    pub term: TermId,
    pub node: NodeId,
    pub arr_term: TermId,
    pub arr_node: NodeId,
    pub idx_term: TermId,
    pub idx_node: NodeId,
}

#[derive(Debug, Clone)]
pub struct StoreTerm {
    pub term: TermId,
    pub node: NodeId,
    pub base_term: TermId,
    pub base_node: NodeId,
    pub idx_term: TermId,
    pub idx_node: NodeId,
    pub val_term: TermId,
    pub val_node: NodeId,
}

#[derive(Debug, Clone)]
pub struct ConstArrTerm {
    pub term: TermId,
    pub node: NodeId,
    pub val_term: TermId,
    pub val_node: NodeId,
}

#[derive(Debug, Clone)]
pub struct MapArrTerm {
    pub term: TermId,
    pub node: NodeId,
    pub op: String,
    pub args: Vec<TermId>,
}

/// A tracked equality atom between two array-sorted terms (candidate for extensionality).
#[derive(Debug, Clone)]
pub struct ArrayEqAtom {
    pub lhs: TermId,
    pub rhs: TermId,
    pub lhs_node: NodeId,
    pub rhs_node: NodeId,
    pub eq_lit: Lit,
}

/// Requested array lemma for the CDCL(T) orchestrator.
#[derive(Debug, Clone)]
pub enum ArrayLemma {
    /// `premises (all False) \/ (lhs = rhs)`
    ImplyEq { premises: Vec<Lit>, lhs: TermId, rhs: TermId, kind: TheoryLemmaKind },
    /// `premises (all False) \/ (idx_a = idx_b) \/ (val_a = val_b)` (ROW2)
    Row2 {
        premises: Vec<Lit>,
        idx_a: TermId,
        idx_b: TermId,
        val_a: TermId,
        val_b: TermId,
    },
    /// `eq_lit \/ (select(a, sk) != select(b, sk))` (Extensionality)
    Ext { eq_lit: Lit, sel_a: TermId, sel_b: TermId },
    /// `premises (all False) \/ (sel_map = op_expr)` (`(_ map op)`)
    MapEval { premises: Vec<Lit>, sel_map: TermId, rhs: TermId },
}

#[derive(Debug, Default)]
pub struct ArrayTheory {
    pub selects: Vec<SelectTerm>,
    pub stores: Vec<StoreTerm>,
    pub consts: Vec<ConstArrTerm>,
    pub maps: Vec<MapArrTerm>,
    pub array_eqs: Vec<ArrayEqAtom>,

    seen_selects: FxHashSet<TermId>,
    seen_stores: FxHashSet<TermId>,
    seen_consts: FxHashSet<TermId>,
    seen_maps: FxHashSet<TermId>,

    /// Dedup for ROW2 instantiations `(store_term, idx_term)` so termination is guaranteed.
    row2_done: FxHashSet<(TermId, TermId)>,
    /// Dedup for Map instantiations `(map_term, idx_term)`.
    map_done: FxHashSet<(TermId, TermId)>,
    /// Cached Skolem extensionality witness per unordered pair `(a, b)`.
    ext_witness: FxHashMap<(TermId, TermId), TermId>,
    ext_emitted: FxHashSet<(TermId, TermId)>,
}

impl ArrayTheory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_select(
        &mut self,
        term: TermId,
        node: NodeId,
        arr_term: TermId,
        arr_node: NodeId,
        idx_term: TermId,
        idx_node: NodeId,
    ) {
        if self.seen_selects.insert(term) {
            self.selects.push(SelectTerm { term, node, arr_term, arr_node, idx_term, idx_node });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn register_store(
        &mut self,
        term: TermId,
        node: NodeId,
        base_term: TermId,
        base_node: NodeId,
        idx_term: TermId,
        idx_node: NodeId,
        val_term: TermId,
        val_node: NodeId,
    ) {
        if self.seen_stores.insert(term) {
            self.stores.push(StoreTerm {
                term,
                node,
                base_term,
                base_node,
                idx_term,
                idx_node,
                val_term,
                val_node,
            });
        }
    }

    pub fn register_const(
        &mut self,
        term: TermId,
        node: NodeId,
        val_term: TermId,
        val_node: NodeId,
    ) {
        if self.seen_consts.insert(term) {
            self.consts.push(ConstArrTerm { term, node, val_term, val_node });
        }
    }

    pub fn register_map(&mut self, term: TermId, node: NodeId, op: String, args: Vec<TermId>) {
        if self.seen_maps.insert(term) {
            self.maps.push(MapArrTerm { term, node, op, args });
        }
    }

    pub fn register_array_eq(
        &mut self,
        lhs: TermId,
        rhs: TermId,
        lhs_node: NodeId,
        rhs_node: NodeId,
        eq_lit: Lit,
    ) {
        self.array_eqs.push(ArrayEqAtom { lhs, rhs, lhs_node, rhs_node, eq_lit });
    }

    /// Checks all array axioms against the current EUF equivalence classes and SAT assignment.
    pub fn check(
        &mut self,
        arena: &mut TermArena,
        euf: &EufSolver,
        sat_val: impl Fn(Lit) -> Option<bool>,
    ) -> Vec<ArrayLemma> {
        let mut out = Vec::new();

        // Group selects by their array's EUF root for fast lookup.
        let mut selects_by_root: FxHashMap<NodeId, Vec<usize>> = FxHashMap::default();
        for (si, sel) in self.selects.iter().enumerate() {
            selects_by_root.entry(euf.find(sel.arr_node)).or_default().push(si);
        }

        // 1. ROW1 (direct): `select(store(a, i, v), i) = v` for any matching select.
        // 2. ROW2 (downward & upward): `i = j \/ select(store(a, i, v), j) = select(a, j)`.
        for st in &self.stores {
            let st_root = euf.find(st.node);
            let base_root = euf.find(st.base_node);

            // Downward: selects on `st`'s class.
            if let Some(s_indices) = selects_by_root.get(&st_root) {
                for &si in s_indices {
                    let sel = &self.selects[si];
                    if euf.are_equal(st.idx_node, sel.idx_node) {
                        if !euf.are_equal(sel.node, st.val_node) {
                            let mut premises = euf.explain_as_conflict_lits(sel.arr_node, st.node);
                            premises.extend(euf.explain_as_conflict_lits(sel.idx_node, st.idx_node));
                            out.push(ArrayLemma::ImplyEq {
                                premises,
                                lhs: sel.term,
                                rhs: st.val_term,
                                kind: TheoryLemmaKind::ArrayRow1,
                            });
                        }
                    } else if self.row2_done.insert((st.term, sel.idx_term)) {
                        let base_sel = arena.mk_select(st.base_term, sel.idx_term);
                        let premises = euf.explain_as_conflict_lits(sel.arr_node, st.node);
                        out.push(ArrayLemma::Row2 {
                            premises,
                            idx_a: st.idx_term,
                            idx_b: sel.idx_term,
                            val_a: sel.term,
                            val_b: base_sel,
                        });
                    }
                }
            }

            // Upward: selects on `st.base`'s class (needed when a later store is compared to base).
            if let Some(s_indices) = selects_by_root.get(&base_root) {
                for &si in s_indices {
                    let sel = &self.selects[si];
                    if !euf.are_equal(st.idx_node, sel.idx_node)
                        && self.row2_done.insert((st.term, sel.idx_term))
                    {
                        let st_sel = arena.mk_select(st.term, sel.idx_term);
                        let premises = euf.explain_as_conflict_lits(sel.arr_node, st.base_node);
                        out.push(ArrayLemma::Row2 {
                            premises,
                            idx_a: st.idx_term,
                            idx_b: sel.idx_term,
                            val_a: st_sel,
                            val_b: sel.term,
                        });
                    }
                }
            }
        }

        // 3. Const-Array: `select(((as const ...) v), j) = v`.
        for ca in &self.consts {
            let ca_root = euf.find(ca.node);
            if let Some(s_indices) = selects_by_root.get(&ca_root) {
                for &si in s_indices {
                    let sel = &self.selects[si];
                    if !euf.are_equal(sel.node, ca.val_node) {
                        let premises = euf.explain_as_conflict_lits(sel.arr_node, ca.node);
                        out.push(ArrayLemma::ImplyEq {
                            premises,
                            lhs: sel.term,
                            rhs: ca.val_term,
                            kind: TheoryLemmaKind::ArrayConst,
                        });
                    }
                }
            }
        }

        // 4. Map-Array (`(_ map op) a_1 ... a_k`): pointwise evaluation on accessed indices.
        for ma in &self.maps {
            let ma_root = euf.find(ma.node);
            if let Some(s_indices) = selects_by_root.get(&ma_root) {
                for &si in s_indices {
                    let sel = &self.selects[si];
                    if self.map_done.insert((ma.term, sel.idx_term)) {
                        let arg_sels: Vec<TermId> =
                            ma.args.iter().map(|&a| arena.mk_select(a, sel.idx_term)).collect();
                        if let Some(rhs) = build_map_op(arena, &ma.op, arg_sels) {
                            let premises = euf.explain_as_conflict_lits(sel.arr_node, ma.node);
                            out.push(ArrayLemma::MapEval { premises, sel_map: sel.term, rhs });
                        }
                    }
                }
            }
        }

        if !out.is_empty() {
            return out;
        }

        // 5. Extensionality: for any active array disequality `a != b`, ensure a witness index `sk`
        //    separates them (`select(a, sk) != select(b, sk)`).
        for eq in &self.array_eqs {
            if sat_val(eq.eq_lit) != Some(false) {
                continue;
            }
            let key = if eq.lhs <= eq.rhs { (eq.lhs, eq.rhs) } else { (eq.rhs, eq.lhs) };
            if !self.ext_emitted.insert(key) {
                continue;
            }
            let sk = *self.ext_witness.entry(key).or_insert_with(|| {
                let key_sort = match *arena.sort(arena.term_sort(eq.lhs)) {
                    Sort::Array(k, _) => k,
                    _ => arena.int_sort,
                };
                let name = format!("__ext_k_{}_{}", key.0.0, key.1.0);
                arena.mk_var(name, key_sort)
            });
            let sel_a = arena.mk_select(eq.lhs, sk);
            let sel_b = arena.mk_select(eq.rhs, sk);
            out.push(ArrayLemma::Ext { eq_lit: eq.eq_lit, sel_a, sel_b });
        }

        out
    }
}

fn build_map_op(arena: &mut TermArena, op: &str, args: Vec<TermId>) -> Option<TermId> {
    match op {
        "and" => Some(arena.mk_and(args)),
        "or" => Some(arena.mk_or(args)),
        "not" if args.len() == 1 => Some(arena.mk_not(args[0])),
        "=>" if args.len() == 2 => Some(arena.mk_implies(args[0], args[1])),
        "xor" if args.len() == 2 => Some(arena.intern_term(Term::Xor(args[0], args[1]), arena.bool_sort)),
        "=" if args.len() == 2 => Some(arena.mk_eq(args[0], args[1])),
        _ => None,
    }
}
