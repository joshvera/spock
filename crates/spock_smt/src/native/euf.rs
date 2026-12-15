//! Proof-producing incremental Congruence Closure (EUF) theory solver.
//!
//! Uses a backtrackable union-find (without path compression) paired with a timestamped
//! proof forest so every implied equality `a = b` produces a minimal, cycle-free explanation
//! over the asserted equality literals.

use std::collections::VecDeque;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::cdcl::Lit;
use crate::native::ast::{SortId, TermId};

/// Node identifier inside the EUF solver.
pub type NodeId = u32;

/// Function symbol tag for congruence closure signatures.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FuncTag {
    App(String),
    Select,
    Store,
    ConstArray(SortId),
    SeqUnit(SortId),
    Tester(String),
    MapArray(String),
    Other(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SigArgs {
    Inline { len: u8, data: [NodeId; 4] },
    Heap(Vec<NodeId>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Sig {
    func: FuncTag,
    args: SigArgs,
}

/// Justification for a single edge in the EUF proof forest.
#[derive(Debug, Clone)]
pub enum EdgeReason {
    /// Equality directly asserted by SAT literal `lit` (currently `True`).
    Direct(Lit),
    /// Equality derived by congruence between two application nodes `u` and `v`.
    Congruence(NodeId, NodeId),
    /// Equality injected externally (e.g. from another theory or axiom) with its active
    /// `True` premise literals.
    External(Vec<Lit>),
}

#[derive(Debug, Clone)]
struct ProofEdge {
    a: NodeId,
    b: NodeId,
    reason: EdgeReason,
}

#[derive(Debug, Clone)]
enum UndoOp {
    Merge {
        small_root: NodeId,
        big_root: NodeId,
        old_big_members_len: usize,
        old_big_use_len: usize,
    },
    ProofEdge {
        a: NodeId,
        b: NodeId,
    },
    SigUpdate {
        sig: Sig,
        prev: Option<NodeId>,
    },
    DiseqPush,
    ConstOwner {
        root: NodeId,
        prev: Option<NodeId>,
    },
}

#[derive(Debug, Clone)]
struct AppInfo {
    func: FuncTag,
    args: Vec<NodeId>,
}

/// Incremental, backtrackable EUF congruence closure engine.
#[derive(Debug, Default)]
pub struct EufSolver {
    term_to_node: FxHashMap<TermId, NodeId>,
    node_to_term: Vec<TermId>,
    apps: Vec<Option<AppInfo>>,
    /// Distinct constant group tag (e.g., distinct Int/Bool/Real literals); nodes with
    /// `is_distinct_const[n] == true` cannot be merged with any other distinct constant node.
    is_distinct_const: Vec<bool>,
    /// For each equivalence class root, the distinct-constant node currently in its class (if any).
    const_owner: Vec<Option<NodeId>>,

    // Union-find state (no path compression so undo is O(1))
    parent: Vec<NodeId>,
    class_members: Vec<Vec<NodeId>>,
    use_list: Vec<Vec<NodeId>>,
    sig_table: FxHashMap<Sig, NodeId>,
    /// Application nodes created at decision level > 0, paired with the lowest level
    /// at which they have already been indexed into `use_list` and `sig_table`.
    /// Entries are only re-indexed when backtracking strictly below `seen_lvl` and are
    /// dropped permanently once indexed at level 0 (O(depth) total work per dynamic app).
    dynamic_apps: Vec<(u32, NodeId)>,

    // Timestamped proof forest: edges[idx] was added at timestamp `idx`.
    edges: Vec<ProofEdge>,
    /// `adj[u]` stores `(neighbor, edge_idx)`.
    adj: Vec<Vec<(NodeId, usize)>>,

    // Active disequalities `(a, b, eq_lit)` where `eq_lit` is currently `False` (so `a != b`).
    diseqs: Vec<(NodeId, NodeId, Lit)>,

    // Pending conflict detected during a merge (e.g. two distinct constants merged).
    pending_conflict: Option<Vec<Lit>>,
    /// True whenever a merge has occurred since the last conflict-free `diseqs` scan.
    merges_dirty: bool,
    /// Reusable congruence-closure merge worklist (avoids per-call `VecDeque` allocation).
    merge_queue: VecDeque<(NodeId, NodeId, EdgeReason)>,

    // Backtracking stack
    current_level: u32,
    undo_ops: Vec<UndoOp>,
    /// `(decision_level, undo_ops.len())` checkpoints.
    checkpoints: Vec<(u32, usize)>,
}

impl EufSolver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_level(&mut self, level: u32) {
        self.current_level = level;
    }

    /// Ensures `term` has a node in EUF (leaf / constant / variable).
    pub fn ensure_node(&mut self, term: TermId, is_distinct_const: bool) -> NodeId {
        if let Some(&id) = self.term_to_node.get(&term) {
            return id;
        }
        let id = self.node_to_term.len() as NodeId;
        self.term_to_node.insert(term, id);
        self.node_to_term.push(term);
        self.apps.push(None);
        self.is_distinct_const.push(is_distinct_const);
        self.const_owner.push(is_distinct_const.then_some(id));
        self.parent.push(id);
        self.class_members.push(vec![id]);
        self.use_list.push(Vec::new());
        self.adj.push(Vec::new());
        id
    }

    /// Registers an application node `term = func(args...)` for congruence closure.
    pub fn ensure_app(&mut self, term: TermId, func: FuncTag, args: Vec<NodeId>) -> NodeId {
        if let Some(&id) = self.term_to_node.get(&term) {
            if self.apps[id as usize].is_none() {
                self.attach_app(id, func, args);
            }
            return id;
        }
        let id = self.ensure_node(term, false);
        self.attach_app(id, func, args);
        id
    }

    fn attach_app(&mut self, id: NodeId, func: FuncTag, args: Vec<NodeId>) {
        // Insert `id` into `use_list` of every node along each argument's `a -> ... -> find(a)`
        // chain so `use_list` remains exact across any future backtrack level.
        let mut rep_buf = [0u32; 4];
        let mut rep_heap: Vec<NodeId> = Vec::new();
        let use_heap = args.len() > 4;
        if use_heap {
            rep_heap.reserve(args.len());
        }
        for (idx, &a) in args.iter().enumerate() {
            let mut cur = a;
            loop {
                if !self.use_list[cur as usize].contains(&id) {
                    self.use_list[cur as usize].push(id);
                }
                let p = self.parent[cur as usize];
                if p == cur {
                    if use_heap {
                        rep_heap.push(cur);
                    } else {
                        rep_buf[idx] = cur;
                    }
                    break;
                }
                cur = p;
            }
        }
        let sig_args = if use_heap {
            SigArgs::Heap(rep_heap)
        } else {
            SigArgs::Inline { len: args.len() as u8, data: rep_buf }
        };
        let sig = Sig { func: func.clone(), args: sig_args };
        self.apps[id as usize] = Some(AppInfo { func, args });
        if self.current_level > 0 {
            self.dynamic_apps.push((self.current_level, id));
        }
        if let Some(&existing) = self.sig_table.get(&sig)
            && self.compute_sig(existing) == sig
        {
            if self.find(existing) != self.find(id) {
                self.ensure_level(self.current_level);
                self.merge_internal(id, existing, EdgeReason::Congruence(id, existing));
            }
        } else if self.current_level > 0 {
            self.ensure_level(self.current_level);
            let prev = self.sig_table.insert(sig.clone(), id);
            self.undo_ops.push(UndoOp::SigUpdate { sig, prev });
        } else {
            self.sig_table.insert(sig, id);
        }
    }

    #[inline]
    pub fn node_of(&self, term: TermId) -> Option<NodeId> {
        self.term_to_node.get(&term).copied()
    }

    #[inline]
    pub fn term_of(&self, node: NodeId) -> TermId {
        self.node_to_term[node as usize]
    }

    /// Returns `true` if `a` and `b` are guaranteed disequal in the current EUF state
    /// (either distinct constants or an active explicit disequality).
    pub fn are_known_disequal(&self, a: NodeId, b: NodeId) -> bool {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return false;
        }
        if self.const_owner[ra as usize].is_some() && self.const_owner[rb as usize].is_some() {
            return true;
        }
        self.diseqs.iter().any(|&(x, y, _)| {
            let rx = self.find(x);
            let ry = self.find(y);
            (rx == ra && ry == rb) || (rx == rb && ry == ra)
        })
    }

    #[inline]
    pub fn class_size(&self, n: NodeId) -> usize {
        let r = self.find(n);
        self.class_members[r as usize].len()
    }

    #[inline]
    pub fn find(&self, mut n: NodeId) -> NodeId {
        while self.parent[n as usize] != n {
            n = self.parent[n as usize];
        }
        n
    }

    #[inline]
    pub fn are_equal(&self, a: NodeId, b: NodeId) -> bool {
        self.find(a) == self.find(b)
    }

    pub fn class_members(&self, n: NodeId) -> &[NodeId] {
        let r = self.find(n);
        &self.class_members[r as usize]
    }

    pub fn active_diseqs(&self) -> &[(NodeId, NodeId, Lit)] {
        &self.diseqs
    }

    fn ensure_level(&mut self, level: u32) {
        if self.checkpoints.last().is_none_or(|&(l, _)| l < level) {
            self.checkpoints.push((level, self.undo_ops.len()));
        }
    }

    /// Asserts `a = b` justified by SAT literal `lit` (currently `True`) at `level`.
    pub fn assert_eq(&mut self, a: NodeId, b: NodeId, lit: Lit, level: u32) {
        self.current_level = level;
        self.ensure_level(level);
        self.merge_internal(a, b, EdgeReason::Direct(lit));
    }

    /// Asserts `a = b` justified by external active `True` premises at `level`.
    pub fn assert_external_eq(&mut self, a: NodeId, b: NodeId, premises: Vec<Lit>, level: u32) {
        self.current_level = level;
        self.ensure_level(level);
        self.merge_internal(a, b, EdgeReason::External(premises));
    }

    /// Asserts `a != b` justified by `eq_lit` being `False` at `level`.
    pub fn assert_neq(&mut self, a: NodeId, b: NodeId, eq_lit: Lit, level: u32) {
        self.current_level = level;
        self.ensure_level(level);
        self.diseqs.push((a, b, eq_lit));
        self.undo_ops.push(UndoOp::DiseqPush);
        if self.pending_conflict.is_none() && self.find(a) == self.find(b) {
            let mut clause = self.explain_as_conflict_lits(a, b);
            clause.push(eq_lit);
            clause.sort_unstable();
            clause.dedup();
            self.pending_conflict = Some(clause);
        }
    }

    /// Checks whether any active disequality or distinct-constant pair is violated.
    /// Returns `Some(conflict_clause)` where every literal in `conflict_clause` is `False`.
    pub fn check_conflict(&mut self) -> Option<Vec<Lit>> {
        if let Some(c) = self.pending_conflict.take() {
            return Some(c);
        }
        if !self.merges_dirty {
            return None;
        }
        for &(a, b, eq_lit) in &self.diseqs {
            if self.find(a) == self.find(b) {
                let mut clause = self.explain_as_conflict_lits(a, b);
                // `eq_lit` is currently False (since `a != b` was asserted), so include `eq_lit`.
                clause.push(eq_lit);
                clause.sort_unstable();
                clause.dedup();
                return Some(clause);
            }
        }
        self.merges_dirty = false;
        None
    }

    /// Explains why `a` and `b` are currently equal as a vector of negated premise literals
    /// (all currently `False`). Requires `self.are_equal(a, b)`.
    pub fn explain_as_conflict_lits(&self, a: NodeId, b: NodeId) -> Vec<Lit> {
        let mut out = Vec::new();
        self.explain_into(a, b, self.edges.len(), &mut out);
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Undoes all merges and disequalities made strictly above `target_level`.
    pub fn backtrack(&mut self, target_level: u32) {
        self.current_level = target_level;
        self.pending_conflict = None;
        self.merges_dirty = false;
        let mut target_len = self.undo_ops.len();
        while let Some(&(lvl, mark)) = self.checkpoints.last() {
            if lvl > target_level {
                target_len = mark;
                self.checkpoints.pop();
            } else {
                break;
            }
        }
        while self.undo_ops.len() > target_len {
            match self.undo_ops.pop().unwrap() {
                UndoOp::Merge {
                    small_root,
                    big_root,
                    old_big_members_len,
                    old_big_use_len,
                } => {
                    self.parent[small_root as usize] = small_root;
                    self.class_members[big_root as usize].truncate(old_big_members_len);
                    self.use_list[big_root as usize].truncate(old_big_use_len);
                }
                UndoOp::ProofEdge { a, b } => {
                    self.edges.pop();
                    self.adj[a as usize].pop();
                    self.adj[b as usize].pop();
                }
                UndoOp::SigUpdate { sig, prev } => match prev {
                    Some(old) => {
                        self.sig_table.insert(sig, old);
                    }
                    None => {
                        self.sig_table.remove(&sig);
                    }
                },
                UndoOp::DiseqPush => {
                    self.diseqs.pop();
                }
                UndoOp::ConstOwner { root, prev } => {
                    self.const_owner[root as usize] = prev;
                }
            }
        }
        // Re-index only dynamic application nodes whose `seen_lvl > target_level`.
        // Once indexed at level 0, they are permanent and dropped from `dynamic_apps`.
        if !self.dynamic_apps.is_empty() {
            let mut to_reindex = Vec::new();
            let mut i = 0;
            while i < self.dynamic_apps.len() {
                let (seen_lvl, app_node) = self.dynamic_apps[i];
                if seen_lvl > target_level {
                    to_reindex.push(app_node);
                    if target_level == 0 {
                        self.dynamic_apps.swap_remove(i);
                        continue;
                    } else {
                        self.dynamic_apps[i].0 = target_level;
                    }
                }
                i += 1;
            }
            for app_node in to_reindex {
                if let Some(app) = self.apps[app_node as usize].clone() {
                    for &a in &app.args {
                        let mut cur = a;
                        loop {
                            if !self.use_list[cur as usize].contains(&app_node) {
                                self.use_list[cur as usize].push(app_node);
                            }
                            let p = self.parent[cur as usize];
                            if p == cur {
                                break;
                            }
                            cur = p;
                        }
                    }
                }
                let sig = self.compute_sig(app_node);
                if let Some(&existing) = self.sig_table.get(&sig)
                    && self.compute_sig(existing) == sig
                {
                    if self.find(existing) != self.find(app_node) {
                        self.ensure_level(target_level);
                        self.merge_internal(
                            app_node,
                            existing,
                            EdgeReason::Congruence(app_node, existing),
                        );
                    }
                } else if target_level > 0 {
                    self.ensure_level(target_level);
                    let prev = self.sig_table.insert(sig.clone(), app_node);
                    self.undo_ops.push(UndoOp::SigUpdate { sig, prev });
                } else {
                    self.sig_table.insert(sig, app_node);
                }
            }
        }
    }

    fn merge_internal(&mut self, a: NodeId, b: NodeId, reason: EdgeReason) {
        self.merge_queue.clear();
        self.merge_queue.push_back((a, b, reason));

        while let Some((x, y, r)) = self.merge_queue.pop_front() {
            let rx = self.find(x);
            let ry = self.find(y);
            if rx == ry {
                continue;
            }
            self.merges_dirty = true;

            // Record proof forest edge first so timestamps strictly precede subsequent congruences.
            let edge_idx = self.edges.len();
            self.edges.push(ProofEdge { a: x, b: y, reason: r });
            self.adj[x as usize].push((y, edge_idx));
            self.adj[y as usize].push((x, edge_idx));
            self.undo_ops.push(UndoOp::ProofEdge { a: x, b: y });

            // Check distinct-constant collision before/as we merge.
            if let (Some(cx), Some(cy)) = (self.const_owner[rx as usize], self.const_owner[ry as usize])
                && cx != cy
                && self.pending_conflict.is_none()
            {
                let clause = self.explain_as_conflict_lits(cx, cy);
                self.pending_conflict = Some(clause);
            }

            // Union by class size.
            let (small, big) =
                if self.class_members[rx as usize].len() <= self.class_members[ry as usize].len() {
                    (rx, ry)
                } else {
                    (ry, rx)
                };

            let old_big_members_len = self.class_members[big as usize].len();
            let old_big_use_len = self.use_list[big as usize].len();
            self.parent[small as usize] = big;

            let small_members = self.class_members[small as usize].clone();
            self.class_members[big as usize].extend_from_slice(&small_members);

            if self.const_owner[big as usize].is_none()
                && let Some(c) = self.const_owner[small as usize]
            {
                let prev = self.const_owner[big as usize];
                self.const_owner[big as usize] = Some(c);
                self.undo_ops.push(UndoOp::ConstOwner { root: big, prev });
            }

            let small_uses = self.use_list[small as usize].clone();
            self.use_list[big as usize].extend_from_slice(&small_uses);
            self.undo_ops.push(UndoOp::Merge {
                small_root: small,
                big_root: big,
                old_big_members_len,
                old_big_use_len,
            });

            // Re-hash every application node whose argument representative just changed.
            for app_node in small_uses {
                let sig = self.compute_sig(app_node);
                if let Some(&existing) = self.sig_table.get(&sig)
                    && self.compute_sig(existing) == sig
                {
                    if self.find(existing) != self.find(app_node) {
                        self.merge_queue.push_back((
                            app_node,
                            existing,
                            EdgeReason::Congruence(app_node, existing),
                        ));
                    }
                } else {
                    let prev = self.sig_table.insert(sig.clone(), app_node);
                    self.undo_ops.push(UndoOp::SigUpdate { sig, prev });
                }
            }
        }
    }

    fn compute_sig(&self, app_node: NodeId) -> Sig {
        let info = self.apps[app_node as usize].as_ref().expect("app_node must have AppInfo");
        let args = if info.args.len() <= 4 {
            let mut data = [0u32; 4];
            for (i, &a) in info.args.iter().enumerate() {
                data[i] = self.find(a);
            }
            SigArgs::Inline { len: info.args.len() as u8, data }
        } else {
            let mut v = Vec::with_capacity(info.args.len());
            for &a in &info.args {
                v.push(self.find(a));
            }
            SigArgs::Heap(v)
        };
        Sig { func: info.func.clone(), args }
    }

    /// Traverses the proof forest restricted to `edge_idx < max_edge_idx` to collect all
    /// negated premise literals justifying `a = b`.
    fn explain_into(&self, start_a: NodeId, start_b: NodeId, max_edge_idx: usize, out: &mut Vec<Lit>) {
        let mut work = VecDeque::new();
        let mut explained_pairs: FxHashSet<(NodeId, NodeId)> = FxHashSet::default();
        work.push_back((start_a, start_b, max_edge_idx));

        while let Some((a, b, limit)) = work.pop_front() {
            if a == b {
                continue;
            }
            let key = if a < b { (a, b) } else { (b, a) };
            if !explained_pairs.insert(key) {
                continue;
            }
            // BFS in the forest restricted to edges with index < limit.
            let mut prev: FxHashMap<NodeId, (NodeId, usize)> = FxHashMap::default();
            let mut q = VecDeque::new();
            q.push_back(a);
            prev.insert(a, (a, usize::MAX));
            let mut found = false;
            while let Some(u) = q.pop_front() {
                if u == b {
                    found = true;
                    break;
                }
                for &(v, eidx) in &self.adj[u as usize] {
                    if eidx < limit && !prev.contains_key(&v) {
                        prev.insert(v, (u, eidx));
                        q.push_back(v);
                    }
                }
            }
            debug_assert!(found, "EUF proof forest missing path between equal nodes {a} and {b}");
            if !found {
                continue;
            }
            let mut cur = b;
            while cur != a {
                let (p, eidx) = prev[&cur];
                match &self.edges[eidx].reason {
                    EdgeReason::Direct(lit) => out.push(lit.not()),
                    EdgeReason::External(lits) => {
                        for &l in lits {
                            out.push(l.not());
                        }
                    }
                    EdgeReason::Congruence(u, v) => {
                        let iu = self.apps[*u as usize].as_ref().unwrap();
                        let iv = self.apps[*v as usize].as_ref().unwrap();
                        debug_assert_eq!(iu.args.len(), iv.args.len());
                        for (&au, &av) in iu.args.iter().zip(iv.args.iter()) {
                            if au != av {
                                // Strict monotonicity: arguments became equal strictly before `eidx`.
                                work.push_back((au, av, eidx));
                            }
                        }
                    }
                }
                cur = p;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::ast::TermArena;

    #[test]
    fn congruence_closure_conflict_and_backtracking() {
        let mut arena = TermArena::new();
        let s = arena.declare_sort("S".to_owned());
        let a = arena.mk_var("a".to_owned(), s);
        let b = arena.mk_var("b".to_owned(), s);
        let c = arena.mk_var("c".to_owned(), s);
        let fa = arena.intern_term(
            crate::native::ast::Term::App { func: "f".to_owned(), args: vec![a], sort: s },
            s,
        );
        let fc = arena.intern_term(
            crate::native::ast::Term::App { func: "f".to_owned(), args: vec![c], sort: s },
            s,
        );
        let ffa = arena.intern_term(
            crate::native::ast::Term::App { func: "f".to_owned(), args: vec![fa], sort: s },
            s,
        );
        let ffc = arena.intern_term(
            crate::native::ast::Term::App { func: "f".to_owned(), args: vec![fc], sort: s },
            s,
        );

        let mut euf = EufSolver::new();
        let na = euf.ensure_node(a, false);
        let nb = euf.ensure_node(b, false);
        let nc = euf.ensure_node(c, false);
        let nfa = euf.ensure_app(fa, FuncTag::App("f".to_owned()), vec![na]);
        let nfc = euf.ensure_app(fc, FuncTag::App("f".to_owned()), vec![nc]);
        let nffa = euf.ensure_app(ffa, FuncTag::App("f".to_owned()), vec![nfa]);
        let nffc = euf.ensure_app(ffc, FuncTag::App("f".to_owned()), vec![nfc]);

        let lit_ab = Lit::pos(0);
        let lit_bc = Lit::pos(1);
        let lit_ff_eq = Lit::pos(2);

        // Level 1: a = b
        euf.assert_eq(na, nb, lit_ab, 1);
        assert!(euf.check_conflict().is_none());

        // Level 2: b = c and f(f(a)) != f(f(c))
        euf.assert_eq(nb, nc, lit_bc, 2);
        euf.assert_neq(nffa, nffc, lit_ff_eq, 2);

        let conflict = euf.check_conflict().expect("must detect f(f(a)) = f(f(c)) conflict");
        assert!(conflict.contains(&lit_ab.not()));
        assert!(conflict.contains(&lit_bc.not()));
        assert!(conflict.contains(&lit_ff_eq));
        assert_eq!(conflict.len(), 3);

        // Backtrack to level 1: conflict disappears, a = b remains, b != c.
        euf.backtrack(1);
        assert!(euf.are_equal(na, nb));
        assert!(!euf.are_equal(nb, nc));
        assert!(!euf.are_equal(nffa, nffc));
        assert!(euf.check_conflict().is_none());
    }

    #[test]
    fn distinct_constants_conflict_explained() {
        let mut arena = TermArena::new();
        let zero = arena.mk_int(0i64.into());
        let one = arena.mk_int(1i64.into());
        let x = arena.mk_var("x".to_owned(), arena.int_sort);

        let mut euf = EufSolver::new();
        let n0 = euf.ensure_node(zero, true);
        let n1 = euf.ensure_node(one, true);
        let nx = euf.ensure_node(x, false);

        let l0 = Lit::pos(0); // x = 0
        let l1 = Lit::pos(1); // x = 1
        euf.assert_eq(nx, n0, l0, 1);
        euf.assert_eq(nx, n1, l1, 1);
        let confl = euf.check_conflict().expect("0 = 1 must conflict");
        assert_eq!(confl, vec![l0.not(), l1.not()]);
    }
}
