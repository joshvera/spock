//! Proof certificates for the native CDCL(T) solver.
//!
//! Every `Unsat` verdict carries a [`ProofTrace`] consisting of:
//! - Original propositional (Tseitin) clauses
//! - Theory lemmas contributed by EUF, LRA/LIA, Arrays, ADTs, etc.
//! - Learned RUP steps terminating in the empty clause `[]`
//!
//! [`ProofTrace::verify_propositional`] independently verifies that
//! `(original_clauses ∧ theory_lemmas) ⊢_RUP ⊥`, ensuring no bug in BCP,
//! conflict analysis, backtracking, or restarts can ever emit a false UNSAT.

use serde::{Deserialize, Serialize};

use crate::cdcl::Lit;

/// Origin of a theory lemma injected into the CDCL(T) core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TheoryLemmaKind {
    Euf,
    LraFarkas,
    LiaGcd,
    LiaSplit,
    ArrayRow1,
    ArrayRow2,
    ArrayConst,
    ArrayExt,
    ArrayMap,
    Adt,
    TheoryCombination,
    Axiom,
}

#[derive(Clone, Copy)]
struct RupWatch {
    blocker: Lit,
    cid: u32,
}

/// Streaming / incremental blocking-literal 2WL RUP verifier.
///
/// Verifies every learned clause and assumption-guarded UNSAT derivation in O(delta) time across
/// incremental `push`/`pop` queries without rebuilding the watch database or cloning proof traces.
#[derive(Default)]
pub struct IncrementalRupVerifier {
    clauses: Vec<Vec<Lit>>,
    watches: Vec<Vec<RupWatch>>,
    vals: Vec<i8>,
    trail: Vec<Lit>,
    qhead: usize,
    base_unsat: bool,
}

impl IncrementalRupVerifier {
    pub fn ensure_vars(&mut self, num_vars: usize) {
        if num_vars > self.vals.len() {
            self.vals.resize(num_vars, 0);
            self.watches.resize(num_vars * 2, Vec::new());
        }
    }

    #[inline]
    fn assign_lit(&mut self, lit: Lit) -> bool {
        let v = lit.var() as usize;
        if v >= self.vals.len() {
            self.ensure_vars(v + 1);
        }
        let want = if lit.is_neg() { -1i8 } else { 1i8 };
        if self.vals[v] == want {
            return true;
        }
        if self.vals[v] == -want {
            return false;
        }
        self.vals[v] = want;
        self.trail.push(lit);
        true
    }

    pub fn add_axiom_clause(&mut self, clause: &[Lit]) {
        if self.base_unsat {
            return;
        }
        if clause.is_empty() {
            self.base_unsat = true;
            return;
        }
        let mut active: Vec<Lit> = Vec::with_capacity(clause.len());
        for &lit in clause {
            let v = lit.var() as usize;
            if v >= self.vals.len() {
                self.ensure_vars(v + 1);
            }
            let want = if lit.is_neg() { -1i8 } else { 1i8 };
            if self.vals[v] == want {
                return;
            }
            if self.vals[v] == 0 {
                active.push(lit);
            }
        }
        if active.is_empty() {
            self.base_unsat = true;
            return;
        }
        if active.len() == 1 {
            if !self.assign_lit(active[0])
                || propagate_rup(
                    &mut self.clauses,
                    &mut self.watches,
                    &mut self.vals,
                    &mut self.trail,
                    &mut self.qhead,
                )
            {
                self.base_unsat = true;
            }
            return;
        }
        let cid = self.clauses.len() as u32;
        self.watches[lit_idx(active[0])].push(RupWatch { blocker: active[1], cid });
        self.watches[lit_idx(active[1])].push(RupWatch { blocker: active[0], cid });
        self.clauses.push(active);
    }

    pub fn verify_and_add_rup(&mut self, step: &[Lit]) -> bool {
        if self.base_unsat {
            return true;
        }
        let base_trail_len = self.trail.len();
        let mut conflict = false;
        for &lit in step {
            if !self.assign_lit(lit.not()) {
                conflict = true;
                break;
            }
        }
        if !conflict {
            conflict = propagate_rup(
                &mut self.clauses,
                &mut self.watches,
                &mut self.vals,
                &mut self.trail,
                &mut self.qhead,
            );
        }
        while self.trail.len() > base_trail_len {
            let lit = self.trail.pop().unwrap();
            self.vals[lit.var() as usize] = 0;
        }
        self.qhead = base_trail_len;
        if !conflict {
            return false;
        }
        self.add_axiom_clause(step);
        true
    }

    pub fn verify_unsat_under(&mut self, assumptions: &[Lit]) -> bool {
        if self.base_unsat {
            return true;
        }
        let base_trail_len = self.trail.len();
        let mut conflict = false;
        for &a in assumptions {
            if !self.assign_lit(a) {
                conflict = true;
                break;
            }
        }
        if !conflict {
            conflict = propagate_rup(
                &mut self.clauses,
                &mut self.watches,
                &mut self.vals,
                &mut self.trail,
                &mut self.qhead,
            );
        }
        while self.trail.len() > base_trail_len {
            let lit = self.trail.pop().unwrap();
            self.vals[lit.var() as usize] = 0;
        }
        self.qhead = base_trail_len;
        conflict
    }
}

/// Complete propositional + theory-lemma proof certificate for an `Unsat` result.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ProofTrace {
    pub num_vars: usize,
    pub original_clauses: Vec<Vec<Lit>>,
    pub theory_lemmas: Vec<(Vec<Lit>, TheoryLemmaKind)>,
    pub rup_steps: Vec<Vec<Lit>>,
}

impl ProofTrace {
    /// Verifies that `original_clauses ∪ theory_lemmas ⊢_RUP ⊥` using a blocking-literal
    /// two-watched-literal RUP checker.
    pub fn verify_propositional(&self) -> bool {
        if !self.rup_steps.last().is_some_and(Vec::is_empty) {
            return false;
        }
        let total = self.original_clauses.len() + self.theory_lemmas.len() + self.rup_steps.len();
        let mut clauses: Vec<Vec<Lit>> = Vec::with_capacity(total);
        let mut watches: Vec<Vec<RupWatch>> = vec![Vec::new(); self.num_vars * 2];
        let mut units: Vec<Lit> = Vec::new();

        let mut add_db_clause = |c: &[Lit]| -> bool {
            if c.is_empty() {
                return true;
            }
            if c.len() == 1 {
                units.push(c[0]);
                return false;
            }
            let cid = clauses.len() as u32;
            watches[lit_idx(c[0])].push(RupWatch { blocker: c[1], cid });
            watches[lit_idx(c[1])].push(RupWatch { blocker: c[0], cid });
            clauses.push(c.to_vec());
            false
        };

        for c in &self.original_clauses {
            if add_db_clause(c) {
                return true;
            }
        }
        for (c, _) in &self.theory_lemmas {
            if add_db_clause(c) {
                return true;
            }
        }

        let mut vals = vec![0i8; self.num_vars]; // 0 = unassigned, 1 = true, -1 = false
        let mut trail: Vec<Lit> = Vec::with_capacity(self.num_vars);
        let mut qhead = 0usize;

        let assign = |vals: &mut [i8], trail: &mut Vec<Lit>, lit: Lit| -> bool {
            let v = lit.var() as usize;
            let want = if lit.is_neg() { -1i8 } else { 1i8 };
            if vals[v] == want {
                return true;
            }
            if vals[v] == -want {
                return false;
            }
            vals[v] = want;
            trail.push(lit);
            true
        };

        for &u in &units {
            if !assign(&mut vals, &mut trail, u) {
                return true;
            }
        }
        if propagate_rup(&mut clauses, &mut watches, &mut vals, &mut trail, &mut qhead) {
            return true;
        }
        let mut base_trail_len = trail.len();

        for step in &self.rup_steps {
            let mut conflict = false;
            for &lit in step {
                if !assign(&mut vals, &mut trail, lit.not()) {
                    conflict = true;
                    break;
                }
            }
            if !conflict {
                conflict =
                    propagate_rup(&mut clauses, &mut watches, &mut vals, &mut trail, &mut qhead);
            }
            while trail.len() > base_trail_len {
                let lit = trail.pop().unwrap();
                vals[lit.var() as usize] = 0;
            }
            qhead = base_trail_len;

            if !conflict {
                return false;
            }

            if step.is_empty() {
                return true;
            }
            let mut active: Vec<Lit> = Vec::with_capacity(step.len());
            let mut satisfied = false;
            for &lit in step {
                let v = vals[lit.var() as usize];
                let want = if lit.is_neg() { -1i8 } else { 1i8 };
                if v == want {
                    satisfied = true;
                    break;
                }
                if v == 0 {
                    active.push(lit);
                }
            }
            if satisfied {
                continue;
            }
            if active.is_empty() {
                return true;
            }
            if active.len() == 1 {
                if !assign(&mut vals, &mut trail, active[0]) {
                    return true;
                }
                if propagate_rup(&mut clauses, &mut watches, &mut vals, &mut trail, &mut qhead) {
                    return true;
                }
                base_trail_len = trail.len();
            } else {
                let cid = clauses.len() as u32;
                watches[lit_idx(active[0])].push(RupWatch { blocker: active[1], cid });
                watches[lit_idx(active[1])].push(RupWatch { blocker: active[0], cid });
                clauses.push(active);
            }
        }

        false
    }

    /// Trims this proof trace using backward RUP core extraction (DRAT-trim style), retaining
    /// only the original clauses, theory lemmas, and RUP steps actually required to derive `⊥`.
    /// Returns a strictly smaller, independently RUP-verifiable [`ProofTrace`] suitable for
    /// content-addressed caching and distributed proof verification.
    pub fn trim(&self) -> Self {
        if !self.rup_steps.last().is_some_and(Vec::is_empty) {
            return self.clone();
        }
        // Replay forward recording per-step conflict + propagation reasons, then mark backwards.
        let n_orig = self.original_clauses.len();
        let n_th = self.theory_lemmas.len();
        let total_base = n_orig + n_th;
        let mut clauses: Vec<Vec<Lit>> = Vec::with_capacity(total_base + self.rup_steps.len());
        // Maps `cid` -> origin: 0..n_orig = original, n_orig..total_base = theory, >= total_base = rup step idx.
        let mut cid_origin: Vec<usize> = Vec::with_capacity(total_base + self.rup_steps.len());
        let mut watches: Vec<Vec<RupWatch>> = vec![Vec::new(); self.num_vars * 2];
        let mut units: Vec<(Lit, usize)> = Vec::new();

        for (i, c) in self.original_clauses.iter().enumerate() {
            if c.is_empty() {
                return ProofTrace {
                    num_vars: self.num_vars,
                    original_clauses: vec![Vec::new()],
                    theory_lemmas: Vec::new(),
                    rup_steps: vec![Vec::new()],
                };
            }
            if c.len() == 1 {
                units.push((c[0], i));
            } else {
                let cid = clauses.len() as u32;
                watches[lit_idx(c[0])].push(RupWatch { blocker: c[1], cid });
                watches[lit_idx(c[1])].push(RupWatch { blocker: c[0], cid });
                clauses.push(c.clone());
                cid_origin.push(i);
            }
        }
        for (i, (c, _)) in self.theory_lemmas.iter().enumerate() {
            let orig = n_orig + i;
            if c.is_empty() {
                return ProofTrace {
                    num_vars: self.num_vars,
                    original_clauses: Vec::new(),
                    theory_lemmas: vec![self.theory_lemmas[i].clone()],
                    rup_steps: vec![Vec::new()],
                };
            }
            if c.len() == 1 {
                units.push((c[0], orig));
            } else {
                let cid = clauses.len() as u32;
                watches[lit_idx(c[0])].push(RupWatch { blocker: c[1], cid });
                watches[lit_idx(c[1])].push(RupWatch { blocker: c[0], cid });
                clauses.push(c.clone());
                cid_origin.push(orig);
            }
        }

        let mut vals = vec![0i8; self.num_vars];
        let mut reason_orig: Vec<Option<usize>> = vec![None; self.num_vars];
        let mut trail: Vec<Lit> = Vec::with_capacity(self.num_vars);
        let mut qhead = 0usize;

        let mut step_deps: Vec<Vec<usize>> = vec![Vec::new(); self.rup_steps.len()];
        let mut root_deps: Vec<usize> = Vec::new();
        let mut solved_at_step: Option<usize> = None;

        let collect_deps = |c_origin: usize,
                            c_lits: &[Lit],
                            reason_orig: &[Option<usize>],
                            trail: &[Lit],
                            out: &mut Vec<usize>| {
            out.push(c_origin);
            // Walk trail backwards marking variables needed by `c_lits` and their reason clauses.
            // Over-approximate safely with all propagated reasons on the current temporary + base
            // trail that share variables, using a simple marker.
            let mut need = vec![false; reason_orig.len()];
            for &l in c_lits {
                need[l.var() as usize] = true;
            }
            for &tl in trail.iter().rev() {
                let v = tl.var() as usize;
                if need[v]
                    && let Some(ro) = reason_orig[v]
                {
                    out.push(ro);
                    // Also mark vars of the reason clause when available.
                    let rlits: &[Lit] = if ro < n_orig {
                        &self.original_clauses[ro]
                    } else if ro < total_base {
                        &self.theory_lemmas[ro - n_orig].0
                    } else {
                        &self.rup_steps[ro - total_base]
                    };
                    for &rl in rlits {
                        need[rl.var() as usize] = true;
                    }
                }
            }
        };

        // Initial units
        for &(u, orig) in &units {
            let v = u.var() as usize;
            let want = if u.is_neg() { -1i8 } else { 1i8 };
            if vals[v] == -want {
                root_deps.push(orig);
                if let Some(prev) = reason_orig[v] {
                    root_deps.push(prev);
                }
                solved_at_step = Some(usize::MAX);
                break;
            }
            if vals[v] == 0 {
                vals[v] = want;
                reason_orig[v] = Some(orig);
                trail.push(u);
            }
        }
        if solved_at_step.is_none()
            && let Some(confl_cid) = propagate_rup_tracked(
                &mut clauses,
                &cid_origin,
                &mut watches,
                &mut vals,
                &mut reason_orig,
                &mut trail,
                &mut qhead,
            )
        {
            collect_deps(
                cid_origin[confl_cid],
                &clauses[confl_cid],
                &reason_orig,
                &trail,
                &mut root_deps,
            );
            solved_at_step = Some(usize::MAX);
        }

        let mut base_trail_len = trail.len();

        if solved_at_step.is_none() {
            for (sidx, step) in self.rup_steps.iter().enumerate() {
                let mut direct_confl: Option<usize> = None;
                for &lit in step {
                    let nl = lit.not();
                    let v = nl.var() as usize;
                    let want = if nl.is_neg() { -1i8 } else { 1i8 };
                    if vals[v] == -want {
                        if let Some(ro) = reason_orig[v] {
                            let mut d = Vec::new();
                            collect_deps(ro, &[lit], &reason_orig, &trail, &mut d);
                            step_deps[sidx] = d;
                        }
                        direct_confl = Some(usize::MAX);
                        break;
                    }
                    if vals[v] == 0 {
                        vals[v] = want;
                        reason_orig[v] = None;
                        trail.push(nl);
                    }
                }
                if direct_confl.is_none() {
                    direct_confl = propagate_rup_tracked(
                        &mut clauses,
                        &cid_origin,
                        &mut watches,
                        &mut vals,
                        &mut reason_orig,
                        &mut trail,
                        &mut qhead,
                    );
                    if let Some(confl_cid) = direct_confl {
                        let mut d = Vec::new();
                        collect_deps(
                            cid_origin[confl_cid],
                            &clauses[confl_cid],
                            &reason_orig,
                            &trail,
                            &mut d,
                        );
                        step_deps[sidx] = d;
                    }
                }
                while trail.len() > base_trail_len {
                    let lit = trail.pop().unwrap();
                    let v = lit.var() as usize;
                    vals[v] = 0;
                    reason_orig[v] = None;
                }
                qhead = base_trail_len;

                if direct_confl.is_none() {
                    return self.clone(); // fallback
                }
                if step.is_empty() {
                    solved_at_step = Some(sidx);
                    break;
                }
                let mut active: Vec<Lit> = Vec::with_capacity(step.len());
                let mut satisfied = false;
                for &lit in step {
                    let v = vals[lit.var() as usize];
                    let want = if lit.is_neg() { -1i8 } else { 1i8 };
                    if v == want {
                        satisfied = true;
                        break;
                    }
                    if v == 0 {
                        active.push(lit);
                    }
                }
                if satisfied {
                    continue;
                }
                if active.is_empty() {
                    solved_at_step = Some(sidx);
                    break;
                }
                let orig = total_base + sidx;
                if active.len() == 1 {
                    let u = active[0];
                    let v = u.var() as usize;
                    let want = if u.is_neg() { -1i8 } else { 1i8 };
                    if vals[v] == -want {
                        if let Some(ro) = reason_orig[v] {
                            root_deps.push(ro);
                        }
                        root_deps.push(orig);
                        solved_at_step = Some(usize::MAX);
                        break;
                    }
                    vals[v] = want;
                    reason_orig[v] = Some(orig);
                    trail.push(u);
                    if let Some(confl_cid) = propagate_rup_tracked(
                        &mut clauses,
                        &cid_origin,
                        &mut watches,
                        &mut vals,
                        &mut reason_orig,
                        &mut trail,
                        &mut qhead,
                    ) {
                        collect_deps(
                            cid_origin[confl_cid],
                            &clauses[confl_cid],
                            &reason_orig,
                            &trail,
                            &mut root_deps,
                        );
                        solved_at_step = Some(usize::MAX);
                        break;
                    }
                    base_trail_len = trail.len();
                } else {
                    let cid = clauses.len() as u32;
                    watches[lit_idx(active[0])].push(RupWatch { blocker: active[1], cid });
                    watches[lit_idx(active[1])].push(RupWatch { blocker: active[0], cid });
                    clauses.push(active);
                    cid_origin.push(orig);
                }
            }
        }

        // Backward reachability from the final conflict.
        let total_origins = total_base + self.rup_steps.len();
        let mut used = vec![false; total_origins];
        let mut work: Vec<usize> = Vec::new();
        match solved_at_step {
            Some(usize::MAX) => work.extend(root_deps),
            Some(sidx) => {
                work.push(total_base + sidx);
                work.extend(&step_deps[sidx]);
            }
            None => return self.clone(),
        }
        while let Some(o) = work.pop() {
            if o < total_origins && !used[o] {
                used[o] = true;
                if o >= total_base {
                    let sidx = o - total_base;
                    for &dep in &step_deps[sidx] {
                        if dep < total_origins && !used[dep] {
                            work.push(dep);
                        }
                    }
                }
            }
        }

        let original_clauses: Vec<Vec<Lit>> = self
            .original_clauses
            .iter()
            .enumerate()
            .filter(|(i, _)| used[*i])
            .map(|(_, c)| c.clone())
            .collect();
        let theory_lemmas: Vec<(Vec<Lit>, TheoryLemmaKind)> = self
            .theory_lemmas
            .iter()
            .enumerate()
            .filter(|(i, _)| used[n_orig + *i])
            .map(|(_, c)| c.clone())
            .collect();
        let mut rup_steps: Vec<Vec<Lit>> = self
            .rup_steps
            .iter()
            .enumerate()
            .filter(|(i, s)| !s.is_empty() && used[total_base + *i])
            .map(|(_, s)| s.clone())
            .collect();
        rup_steps.push(Vec::new());

        let trimmed =
            ProofTrace { num_vars: self.num_vars, original_clauses, theory_lemmas, rup_steps };
        debug_assert!(trimmed.verify_propositional());
        trimmed
    }
}

#[inline]
fn lit_idx(l: Lit) -> usize {
    ((l.var() as usize) << 1) | usize::from(l.is_neg())
}

#[inline]
fn lit_eval(vals: &[i8], l: Lit) -> i8 {
    let v = vals[l.var() as usize];
    if l.is_neg() { -v } else { v }
}

/// Runs watched-literal BCP with blocking literals; returns `true` on conflict.
fn propagate_rup(
    clauses: &mut [Vec<Lit>],
    watches: &mut [Vec<RupWatch>],
    vals: &mut [i8],
    trail: &mut Vec<Lit>,
    qhead: &mut usize,
) -> bool {
    while *qhead < trail.len() {
        let p = trail[*qhead];
        *qhead += 1;
        let false_lit = p.not();
        let wi = lit_idx(false_lit);
        let mut i = 0;
        while i < watches[wi].len() {
            let w = watches[wi][i];
            if lit_eval(vals, w.blocker) == 1 {
                i += 1;
                continue;
            }
            let cid = w.cid as usize;
            let cl = &mut clauses[cid];
            if cl[0] == false_lit {
                cl.swap(0, 1);
            }
            let first = cl[0];
            if lit_eval(vals, first) == 1 {
                watches[wi][i].blocker = first;
                i += 1;
                continue;
            }
            let mut found = None;
            for (k, &lit) in cl.iter().enumerate().skip(2) {
                if lit_eval(vals, lit) != -1 {
                    found = Some(k);
                    break;
                }
            }
            if let Some(k) = found {
                cl.swap(1, k);
                let nw = cl[1];
                watches[wi].swap_remove(i);
                watches[lit_idx(nw)].push(RupWatch { blocker: first, cid: w.cid });
            } else {
                i += 1;
                let ev = lit_eval(vals, first);
                if ev == -1 {
                    return true;
                }
                if ev == 0 {
                    vals[first.var() as usize] = if first.is_neg() { -1 } else { 1 };
                    trail.push(first);
                }
            }
        }
    }
    false
}

/// Same as `propagate_rup`, also recording `reason_orig[var]` for backward core trimming.
fn propagate_rup_tracked(
    clauses: &mut [Vec<Lit>],
    cid_origin: &[usize],
    watches: &mut [Vec<RupWatch>],
    vals: &mut [i8],
    reason_orig: &mut [Option<usize>],
    trail: &mut Vec<Lit>,
    qhead: &mut usize,
) -> Option<usize> {
    while *qhead < trail.len() {
        let p = trail[*qhead];
        *qhead += 1;
        let false_lit = p.not();
        let wi = lit_idx(false_lit);
        let mut i = 0;
        while i < watches[wi].len() {
            let w = watches[wi][i];
            if lit_eval(vals, w.blocker) == 1 {
                i += 1;
                continue;
            }
            let cid = w.cid as usize;
            let cl = &mut clauses[cid];
            if cl[0] == false_lit {
                cl.swap(0, 1);
            }
            let first = cl[0];
            if lit_eval(vals, first) == 1 {
                watches[wi][i].blocker = first;
                i += 1;
                continue;
            }
            let mut found = None;
            for (k, &lit) in cl.iter().enumerate().skip(2) {
                if lit_eval(vals, lit) != -1 {
                    found = Some(k);
                    break;
                }
            }
            if let Some(k) = found {
                cl.swap(1, k);
                let nw = cl[1];
                watches[wi].swap_remove(i);
                watches[lit_idx(nw)].push(RupWatch { blocker: first, cid: w.cid });
            } else {
                i += 1;
                let ev = lit_eval(vals, first);
                if ev == -1 {
                    return Some(cid);
                }
                if ev == 0 {
                    vals[first.var() as usize] = if first.is_neg() { -1 } else { 1 };
                    reason_orig[first.var() as usize] = Some(cid_origin[cid]);
                    trail.push(first);
                }
            }
        }
    }
    None
}
