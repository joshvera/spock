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

use crate::cdcl::Lit;

/// Origin of a theory lemma injected into the CDCL(T) core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Complete propositional + theory-lemma proof certificate for an `Unsat` result.
#[derive(Debug, Default, Clone)]
pub struct ProofTrace {
    pub num_vars: usize,
    pub original_clauses: Vec<Vec<Lit>>,
    pub theory_lemmas: Vec<(Vec<Lit>, TheoryLemmaKind)>,
    pub rup_steps: Vec<Vec<Lit>>,
}

impl ProofTrace {
    /// Verifies that `original_clauses ∪ theory_lemmas ⊢_RUP ⊥` using a fast
    /// two-watched-literal RUP checker.
    pub fn verify_propositional(&self) -> bool {
        if !self.rup_steps.last().is_some_and(Vec::is_empty) {
            return false;
        }
        let total = self.original_clauses.len() + self.theory_lemmas.len() + self.rup_steps.len();
        let mut clauses: Vec<Vec<Lit>> = Vec::with_capacity(total);
        let mut watches: Vec<Vec<usize>> = vec![Vec::new(); self.num_vars * 2];
        let mut units: Vec<Lit> = Vec::new();

        // Helper macro-like closure via free function to register a clause in the watch table.
        let mut add_db_clause = |c: &[Lit]| -> bool {
            if c.is_empty() {
                return true; // already trivially UNSAT
            }
            if c.len() == 1 {
                units.push(c[0]);
                return false;
            }
            let cid = clauses.len();
            watches[lit_idx(c[0])].push(cid);
            watches[lit_idx(c[1])].push(cid);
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

        // Track permanent level-0 unit propagations vs temporary per-step assumptions.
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

        // Propagate initial unit clauses permanently.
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
            // Assume `not(step)` and check for a unit-propagation conflict.
            let mut conflict = false;
            for &lit in step {
                if !assign(&mut vals, &mut trail, lit.not()) {
                    conflict = true;
                    break;
                }
            }
            if !conflict {
                conflict = propagate_rup(&mut clauses, &mut watches, &mut vals, &mut trail, &mut qhead);
            }
            // Undo temporary assignments back to `base_trail_len`.
            while trail.len() > base_trail_len {
                let lit = trail.pop().unwrap();
                vals[lit.var() as usize] = 0;
            }
            qhead = base_trail_len;

            if !conflict {
                return false;
            }

            // Permanently add `step` to the verified database while preserving the 2WL invariant
            // against already-assigned level-0 literals in `vals`.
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
                let cid = clauses.len();
                watches[lit_idx(active[0])].push(cid);
                watches[lit_idx(active[1])].push(cid);
                clauses.push(active);
            }
        }

        false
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

/// Runs watched-literal BCP; returns `true` on conflict.
fn propagate_rup(
    clauses: &mut [Vec<Lit>],
    watches: &mut [Vec<usize>],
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
            let cid = watches[wi][i];
            if clauses[cid][0] == false_lit {
                clauses[cid].swap(0, 1);
            }
            let first = clauses[cid][0];
            if lit_eval(vals, first) == 1 {
                i += 1;
                continue;
            }
            let mut found = None;
            for (k, &lit) in clauses[cid].iter().enumerate().skip(2) {
                if lit_eval(vals, lit) != -1 {
                    found = Some(k);
                    break;
                }
            }
            if let Some(k) = found {
                clauses[cid].swap(1, k);
                let nw = clauses[cid][1];
                watches[wi].swap_remove(i);
                watches[lit_idx(nw)].push(cid);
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
