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
    Row2 { premises: Vec<Lit>, idx_a: TermId, idx_b: TermId, val_a: TermId, val_b: TermId },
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

    /// Dedup for ROW1 instantiations `store_term` (unconditional `select(store(a,i,v), i) = v`).
    row1_done: FxHashSet<TermId>,
    /// Dedup for ROW2 instantiations `(store_term, idx_term)` (unconditional).
    row2_done: FxHashSet<(TermId, TermId)>,
    /// Dedup for ConstArray instantiations `(const_term, idx_term)` (unconditional).
    const_done: FxHashSet<(TermId, TermId)>,
    /// Dedup for Map instantiations `(map_term, idx_term)` (unconditional).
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

        // Group selects by their array's EUF root for fast lookup, and pick one canonical
        // representative term per EUF index class (preferring constants/literals) so ROW2 and
        // MapArray never duplicate `select(store(...), x)` for dozens of equal aliases of `1`.
        let mut selects_by_root: FxHashMap<NodeId, Vec<usize>> = FxHashMap::default();
        let mut canon_idx_by_root: FxHashMap<NodeId, TermId> = FxHashMap::default();
        let mut pick_canon = |idx_node: NodeId, idx_term: TermId, arena: &TermArena| {
            let r = euf.find(idx_node);
            let is_const = is_canonical_key_const(arena, idx_term);
            canon_idx_by_root
                .entry(r)
                .and_modify(|cur| {
                    let cur_const = is_canonical_key_const(arena, *cur);
                    if (is_const && !cur_const) || (is_const == cur_const && idx_term.0 < cur.0) {
                        *cur = idx_term;
                    }
                })
                .or_insert(idx_term);
        };
        for st in &self.stores {
            pick_canon(st.idx_node, st.idx_term, arena);
        }
        for (si, sel) in self.selects.iter().enumerate() {
            selects_by_root.entry(euf.find(sel.arr_node)).or_default().push(si);
            pick_canon(sel.idx_node, sel.idx_term, arena);
        }
        // Also prefer any registered ground constant term (e.g. `1`, `2`, `3`, `4`) in the same
        // EUF class as a select index so `from_1 == 1` canonicalizes straight to `1`!
        for tid_raw in 0..arena.num_terms() {
            let tid = TermId(tid_raw as u32);
            if is_canonical_key_const(arena, tid)
                && let Some(n) = euf.node_of(tid)
            {
                let r = euf.find(n);
                canon_idx_by_root
                    .entry(r)
                    .and_modify(|cur| {
                        let cur_const = is_canonical_key_const(arena, *cur);
                        if !cur_const || tid.0 < cur.0 {
                            *cur = tid;
                        }
                    })
                    .or_insert(tid);
            }
        }

        // Compute store EUF roots that can reach an equated/selected array upward along store chains.
        // This ensures nested store chains like `storeinv` propagate upward ROW2 to the equated
        // top-level stores while dead unread branches stay excluded.
        let mut active_store_roots: FxHashSet<NodeId> = FxHashSet::default();
        for st in &self.stores {
            let sr = euf.find(st.node);
            if euf.class_size(sr) > 1 || selects_by_root.contains_key(&sr) {
                active_store_roots.insert(sr);
            }
        }
        let mut changed = true;
        while changed {
            changed = false;
            for st in &self.stores {
                let sr = euf.find(st.node);
                if active_store_roots.contains(&sr) {
                    let br = euf.find(st.base_node);
                    if active_store_roots.insert(br) {
                        changed = true;
                    }
                }
            }
        }

        // 1. ROW1 (unconditional): `select(store(a, i, v), i) = v` so congruence automatically
        //    propagates to every `select(A, j)` where `A = store(a, i, v)` and `j = i` across
        //    all backtracks and branches!
        // 2. ROW2 (unconditional downward & upward):
        //    `i = j \/ select(store(a, i, v), j) = select(a, j)`.
        for st in &self.stores {
            let st_root = euf.find(st.node);
            let base_root = euf.find(st.base_node);

            if self.row1_done.insert(st.term) {
                let direct_sel = arena.mk_select(st.term, st.idx_term);
                if !euf.node_of(direct_sel).is_some_and(|dn| euf.are_equal(dn, st.val_node)) {
                    out.push(ArrayLemma::ImplyEq {
                        premises: Vec::new(),
                        lhs: direct_sel,
                        rhs: st.val_term,
                        kind: TheoryLemmaKind::ArrayRow1,
                    });
                }
            }

            // Downward: selects on `st`'s class (deduplicated by index EUF class!).
            if let Some(s_indices) = selects_by_root.get(&st_root) {
                let mut seen_idx_roots: FxHashSet<NodeId> = FxHashSet::default();
                for &si in s_indices {
                    let sel = &self.selects[si];
                    let idx_root = euf.find(sel.idx_node);
                    if euf.are_equal(st.idx_node, sel.idx_node) {
                        if !euf.are_equal(sel.node, st.val_node) {
                            let mut premises = euf.explain_as_conflict_lits(sel.arr_node, st.node);
                            premises
                                .extend(euf.explain_as_conflict_lits(sel.idx_node, st.idx_node));
                            out.push(ArrayLemma::ImplyEq {
                                premises,
                                lhs: sel.term,
                                rhs: st.val_term,
                                kind: TheoryLemmaKind::ArrayRow1,
                            });
                        }
                    } else if seen_idx_roots.insert(idx_root) {
                        let rep_idx =
                            canon_idx_by_root.get(&idx_root).copied().unwrap_or(sel.idx_term);
                        if self.row2_done.insert((st.term, rep_idx)) {
                            let st_sel = arena.mk_select(st.term, rep_idx);
                            let base_sel = arena.mk_select(st.base_term, rep_idx);
                            out.push(ArrayLemma::Row2 {
                                premises: Vec::new(),
                                idx_a: st.idx_term,
                                idx_b: rep_idx,
                                val_a: st_sel,
                                val_b: base_sel,
                            });
                        }
                    }
                }
            }

            // Upward ROW2: only when `st.base_term` is NOT a `ConstArray`, `st_root != base_root`,
            // AND `st` reaches an equated or selected array upward along store chains (`active_store_roots`),
            // so complete `QF_AX` chains (like `storeinv`) propagate while dead unread branches stay quiet.
            if st_root != base_root
                && active_store_roots.contains(&st_root)
                && !matches!(arena.term(st.base_term), Term::ConstArray { .. })
                && let Some(s_indices) = selects_by_root.get(&base_root)
            {
                let mut seen_idx_roots: FxHashSet<NodeId> = FxHashSet::default();
                for &si in s_indices {
                    let sel = &self.selects[si];
                    let idx_root = euf.find(sel.idx_node);
                    if !euf.are_equal(st.idx_node, sel.idx_node) && seen_idx_roots.insert(idx_root)
                    {
                        let rep_idx =
                            canon_idx_by_root.get(&idx_root).copied().unwrap_or(sel.idx_term);
                        if self.row2_done.insert((st.term, rep_idx)) {
                            let st_sel = arena.mk_select(st.term, rep_idx);
                            let base_sel = arena.mk_select(st.base_term, rep_idx);
                            out.push(ArrayLemma::Row2 {
                                premises: Vec::new(),
                                idx_a: st.idx_term,
                                idx_b: rep_idx,
                                val_a: st_sel,
                                val_b: base_sel,
                            });
                        }
                    }
                }
            }
        }

        // 3. Const-Array (unconditional): `select(((as const ...) v), j) = v`.
        for ca in &self.consts {
            let ca_root = euf.find(ca.node);
            if let Some(s_indices) = selects_by_root.get(&ca_root) {
                let mut seen_idx_roots: FxHashSet<NodeId> = FxHashSet::default();
                for &si in s_indices {
                    let sel = &self.selects[si];
                    let idx_root = euf.find(sel.idx_node);
                    if !euf.are_equal(sel.node, ca.val_node) && seen_idx_roots.insert(idx_root) {
                        let rep_idx =
                            canon_idx_by_root.get(&idx_root).copied().unwrap_or(sel.idx_term);
                        if self.const_done.insert((ca.term, rep_idx)) {
                            let ca_sel = arena.mk_select(ca.term, rep_idx);
                            out.push(ArrayLemma::ImplyEq {
                                premises: Vec::new(),
                                lhs: ca_sel,
                                rhs: ca.val_term,
                                kind: TheoryLemmaKind::ArrayConst,
                            });
                        }
                    }
                }
            }
        }

        // 3b. Const-Array == Const-Array: since every SMT sort is non-empty,
        //     `const(v1) = const(v2) => v1 = v2`.
        for i in 0..self.consts.len() {
            for j in (i + 1)..self.consts.len() {
                let c1 = &self.consts[i];
                let c2 = &self.consts[j];
                if euf.are_equal(c1.node, c2.node) && !euf.are_equal(c1.val_node, c2.val_node) {
                    let premises = euf.explain_as_conflict_lits(c1.node, c2.node);
                    out.push(ArrayLemma::ImplyEq {
                        premises,
                        lhs: c1.val_term,
                        rhs: c2.val_term,
                        kind: TheoryLemmaKind::ArrayConst,
                    });
                }
            }
        }

        // 3c. Store == Const-Array (only when the store chain's base const value differs from
        //     the equated Const-Array's value, e.g. `store(const(false), n_0, true) = const(true)`):
        //     on finite/uninterpreted key sorts probe one canonical key per EUF class; on `Int`
        //     probe at most 1 fresh witness (`i + 1`) so infinite-sort arenas never explode.
        if !self.stores.is_empty() && !self.consts.is_empty() {
            let mut key_terms_by_sort: FxHashMap<crate::native::ast::SortId, Vec<TermId>> =
                FxHashMap::default();
            for st in &self.stores {
                let st_root = euf.find(st.node);
                let base_const_val = root_const_array_val(arena, st.base_term);
                let matching_diff_const = self.consts.iter().any(|ca| {
                    if euf.find(ca.node) != st_root {
                        return false;
                    }
                    match base_const_val {
                        Some(bv) => {
                            euf.node_of(bv).is_none_or(|bvn| !euf.are_equal(bvn, ca.val_node))
                        }
                        None => true,
                    }
                });
                if !matching_diff_const {
                    continue;
                }
                let key_sort = arena.term_sort(st.idx_term);
                if key_sort == arena.int_sort || key_sort == arena.real_sort {
                    // Only need 1 witness distinct from `st.idx_term` (unless `st.base_term` is
                    // itself symbolic, in which case existing selects handle it).
                    if base_const_val.is_some() {
                        let one = arena.mk_int(crate::native::rational::BigInt::from(1i64));
                        let k = arena.intern_term(Term::Add(vec![st.idx_term, one]), key_sort);
                        if self.row2_done.insert((st.term, k)) {
                            let st_sel = arena.mk_select(st.term, k);
                            let base_sel = arena.mk_select(st.base_term, k);
                            out.push(ArrayLemma::Row2 {
                                premises: Vec::new(),
                                idx_a: st.idx_term,
                                idx_b: k,
                                val_a: st_sel,
                                val_b: base_sel,
                            });
                        }
                    }
                    continue;
                }
                let keys = key_terms_by_sort.entry(key_sort).or_insert_with(|| {
                    let mut seen_r: FxHashSet<NodeId> = FxHashSet::default();
                    let mut ks = Vec::new();
                    for tid_raw in 0..arena.num_terms() {
                        let tid = TermId(tid_raw as u32);
                        if arena.term_sort(tid) == key_sort
                            && let Some(kn) = euf.node_of(tid)
                        {
                            let kr = euf.find(kn);
                            if seen_r.insert(kr) {
                                let rep = canon_idx_by_root.get(&kr).copied().unwrap_or(tid);
                                ks.push(rep);
                            }
                        }
                    }
                    ks
                });
                for &k in keys.iter() {
                    if let Some(kn) = euf.node_of(k)
                        && !euf.are_equal(st.idx_node, kn)
                        && self.row2_done.insert((st.term, k))
                    {
                        let st_sel = arena.mk_select(st.term, k);
                        let base_sel = arena.mk_select(st.base_term, k);
                        out.push(ArrayLemma::Row2 {
                            premises: Vec::new(),
                            idx_a: st.idx_term,
                            idx_b: k,
                            val_a: st_sel,
                            val_b: base_sel,
                        });
                    }
                }
            }
        }

        // 3d. MapArray == Const-Array (on finite/uninterpreted key sorts): probe one canonical
        //     ground key `k` per EUF class so `((_ map or) a b) = const(true)` is checked on
        //     every known element of finite sorts without exploding on `Int` arenas.
        if !self.maps.is_empty() && !self.consts.is_empty() {
            let mut key_terms_by_sort: FxHashMap<crate::native::ast::SortId, Vec<TermId>> =
                FxHashMap::default();
            for ma in &self.maps {
                let ma_root = euf.find(ma.node);
                let has_const_in_class = self.consts.iter().any(|ca| euf.find(ca.node) == ma_root);
                if !has_const_in_class {
                    continue;
                }
                let Sort::Array(key_sort, _) = *arena.sort(arena.term_sort(ma.term)) else {
                    continue;
                };
                if key_sort == arena.int_sort || key_sort == arena.real_sort {
                    continue;
                }
                let keys = key_terms_by_sort.entry(key_sort).or_insert_with(|| {
                    let mut seen_r: FxHashSet<NodeId> = FxHashSet::default();
                    let mut ks = Vec::new();
                    for tid_raw in 0..arena.num_terms() {
                        let tid = TermId(tid_raw as u32);
                        if arena.term_sort(tid) == key_sort
                            && let Some(kn) = euf.node_of(tid)
                        {
                            let kr = euf.find(kn);
                            if seen_r.insert(kr) {
                                let rep = canon_idx_by_root.get(&kr).copied().unwrap_or(tid);
                                ks.push(rep);
                            }
                        }
                    }
                    ks
                });
                for &k in keys.iter() {
                    if self.map_done.insert((ma.term, k)) {
                        let ma_sel = arena.mk_select(ma.term, k);
                        let arg_sels: Vec<TermId> =
                            ma.args.iter().map(|&a| arena.mk_select(a, k)).collect();
                        if let Some(rhs) = build_map_op(arena, &ma.op, arg_sels) {
                            out.push(ArrayLemma::MapEval {
                                premises: Vec::new(),
                                sel_map: ma_sel,
                                rhs,
                            });
                        }
                    }
                }
            }
        }

        // 4. Map-Array (unconditional): `select(((_ map op) a_1 ... a_k), j) = op(...)`,
        //    deduplicated by index EUF class.
        for ma in &self.maps {
            let ma_root = euf.find(ma.node);
            let mut candidate_roots = Vec::with_capacity(1 + ma.args.len());
            candidate_roots.push(ma_root);
            // Only propagate selects upward from `ma`'s arguments when `ma` is equated to another
            // term (`class_size > 1`); unread map expressions in inactive branches need only
            // downward evaluation if/when directly read.
            if euf.class_size(ma_root) > 1 {
                for &arg_t in &ma.args {
                    if !matches!(arena.term(arg_t), Term::ConstArray { .. })
                        && let Some(an) = euf.node_of(arg_t)
                    {
                        let r = euf.find(an);
                        if !candidate_roots.contains(&r) {
                            candidate_roots.push(r);
                        }
                    }
                }
            }
            let mut seen_idx_roots: FxHashSet<NodeId> = FxHashSet::default();
            for root in candidate_roots {
                if let Some(s_indices) = selects_by_root.get(&root) {
                    for &si in s_indices {
                        let sel = &self.selects[si];
                        let idx_root = euf.find(sel.idx_node);
                        if seen_idx_roots.insert(idx_root) {
                            let rep_idx =
                                canon_idx_by_root.get(&idx_root).copied().unwrap_or(sel.idx_term);
                            if self.map_done.insert((ma.term, rep_idx)) {
                                let ma_sel = arena.mk_select(ma.term, rep_idx);
                                let arg_sels: Vec<TermId> =
                                    ma.args.iter().map(|&a| arena.mk_select(a, rep_idx)).collect();
                                if let Some(rhs) = build_map_op(arena, &ma.op, arg_sels) {
                                    out.push(ArrayLemma::MapEval {
                                        premises: Vec::new(),
                                        sel_map: ma_sel,
                                        rhs,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        if !out.is_empty() {
            return out;
        }

        // 5. Extensionality: for active array disequalities `a != b`, ensure a witness index `sk`
        //    separates them (`select(a, sk) != select(b, sk)`), skipping creation of a fresh
        //    Skolem witness when an existing index already separates `a` and `b`.
        //    Emit at most 1 fresh Skolem witness per `check_full` round so unrelated disequalities
        //    in inactive branches don't flood the solver with dozens of `__ext_k` terms at once!
        let mut const_val_by_root: FxHashMap<NodeId, NodeId> = FxHashMap::default();
        for ca in &self.consts {
            const_val_by_root.insert(euf.find(ca.node), ca.val_node);
        }
        for eq in &self.array_eqs {
            if sat_val(eq.eq_lit) != Some(false) {
                continue;
            }
            let lhs_root = euf.find(eq.lhs_node);
            let rhs_root = euf.find(eq.rhs_node);
            if already_separated(
                euf,
                &self.selects,
                &selects_by_root,
                &const_val_by_root,
                lhs_root,
                rhs_root,
            ) {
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
            break;
        }

        out
    }
}

fn is_canonical_key_const(arena: &TermArena, t: TermId) -> bool {
    match arena.term(t) {
        Term::IntConst(_) | Term::BoolConst(_) | Term::RealConst(_) | Term::StrConst(_) => true,
        Term::App { func, args, .. } => {
            args.is_empty() && arena.ctor_lookup.contains_key(func.as_str())
        }
        _ => false,
    }
}

fn root_const_array_val(arena: &TermArena, mut t: TermId) -> Option<TermId> {
    for _ in 0..64 {
        match *arena.term(t) {
            Term::ConstArray { value, .. } => return Some(value),
            Term::Store(base, _, _) => t = base,
            _ => return None,
        }
    }
    None
}

fn already_separated(
    euf: &EufSolver,
    selects: &[SelectTerm],
    selects_by_root: &FxHashMap<NodeId, Vec<usize>>,
    const_val_by_root: &FxHashMap<NodeId, NodeId>,
    lhs_root: NodeId,
    rhs_root: NodeId,
) -> bool {
    if let (Some(l_sels), Some(r_sels)) =
        (selects_by_root.get(&lhs_root), selects_by_root.get(&rhs_root))
    {
        for &li in l_sels {
            let ls = &selects[li];
            let lr = euf.find(ls.idx_node);
            for &ri in r_sels {
                let rs = &selects[ri];
                if euf.find(rs.idx_node) == lr && euf.are_known_disequal(ls.node, rs.node) {
                    return true;
                }
            }
        }
    }
    if let (Some(&cv), Some(l_sels)) =
        (const_val_by_root.get(&rhs_root), selects_by_root.get(&lhs_root))
    {
        for &li in l_sels {
            if euf.are_known_disequal(selects[li].node, cv) {
                return true;
            }
        }
    }
    if let (Some(&cv), Some(r_sels)) =
        (const_val_by_root.get(&lhs_root), selects_by_root.get(&rhs_root))
    {
        for &ri in r_sels {
            if euf.are_known_disequal(selects[ri].node, cv) {
                return true;
            }
        }
    }
    false
}

fn build_map_op(arena: &mut TermArena, op: &str, args: Vec<TermId>) -> Option<TermId> {
    match op {
        "and" => Some(arena.mk_and(args)),
        "or" => Some(arena.mk_or(args)),
        "not" if args.len() == 1 => Some(arena.mk_not(args[0])),
        "=>" if args.len() == 2 => Some(arena.mk_implies(args[0], args[1])),
        "xor" if args.len() == 2 => {
            Some(arena.intern_term(Term::Xor(args[0], args[1]), arena.bool_sort))
        }
        "=" if args.len() == 2 => Some(arena.mk_eq(args[0], args[1])),
        _ => None,
    }
}
