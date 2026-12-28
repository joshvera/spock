//! Pure-Rust CDCL SAT solver with in-process RUP proof verification.
//!
//! Serves as the propositional core for spock's built-in EPR / finite-domain prover,
//! discharging quantifier-free / grounded verification conditions in microseconds with zero
//! external dependencies. Every `Unsat` result records its learned clauses and can be
//! verified by [`verify_rup`] so a bug in propagation or learning can never produce a false
//! proof.

use serde::{Deserialize, Serialize};

/// A propositional variable (0-indexed).
pub type Var = u32;

/// A signed literal encoded as `2 * var + sign` (`0` = positive, `1` = negative).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Lit(u32);

impl Lit {
    #[inline]
    pub const fn pos(var: Var) -> Self {
        Lit(var << 1)
    }

    #[inline]
    pub const fn neg(var: Var) -> Self {
        Lit((var << 1) | 1)
    }

    #[inline]
    pub const fn var(self) -> Var {
        self.0 >> 1
    }

    #[inline]
    pub const fn is_neg(self) -> bool {
        (self.0 & 1) != 0
    }

    #[inline]
    pub const fn not(self) -> Self {
        Lit(self.0 ^ 1)
    }

    #[inline]
    const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Result of solving a CNF formula.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SatResult {
    /// Satisfiable with truth assignment indexed by [`Var`].
    Sat(Vec<bool>),
    /// Unsatisfiable (verified by RUP when `verified` is true).
    Unsat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Val {
    Unassigned,
    True,
    False,
}

/// Incremental-friendly CNF builder and CDCL SAT solver.
#[derive(Debug, Default)]
pub struct Cnf {
    num_vars: u32,
    clauses: Vec<Vec<Lit>>,
}

impl Cnf {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocates a fresh Boolean variable.
    pub fn fresh(&mut self) -> Var {
        let v = self.num_vars;
        self.num_vars += 1;
        v
    }

    /// Adds a clause `(l_0 \/ l_1 \/ ...)`. Tautologies (`x \/ !x`) are dropped; duplicate
    /// literals are removed.
    pub fn add_clause(&mut self, mut lits: Vec<Lit>) {
        lits.sort_unstable();
        lits.dedup();
        for w in lits.windows(2) {
            if w[0] == w[1].not() {
                return;
            }
        }
        self.clauses.push(lits);
    }

    /// Encodes `out <=> (a /\ b)` via Tseitin clauses.
    pub fn and(&mut self, a: Lit, b: Lit) -> Lit {
        let out = Lit::pos(self.fresh());
        self.add_clause(vec![out.not(), a]);
        self.add_clause(vec![out.not(), b]);
        self.add_clause(vec![out, a.not(), b.not()]);
        out
    }

    /// Encodes `out <=> (a \/ b)` via Tseitin clauses.
    pub fn or(&mut self, a: Lit, b: Lit) -> Lit {
        let out = Lit::pos(self.fresh());
        self.add_clause(vec![out, a.not()]);
        self.add_clause(vec![out, b.not()]);
        self.add_clause(vec![out.not(), a, b]);
        out
    }

    /// Encodes `out <=> (a <=> b)` via Tseitin clauses.
    pub fn iff(&mut self, a: Lit, b: Lit) -> Lit {
        let out = Lit::pos(self.fresh());
        self.add_clause(vec![out.not(), a.not(), b]);
        self.add_clause(vec![out.not(), a, b.not()]);
        self.add_clause(vec![out, a, b]);
        self.add_clause(vec![out, a.not(), b.not()]);
        out
    }

    /// Encodes `out <=> (if cond { t } else { f })`.
    pub fn ite(&mut self, cond: Lit, t: Lit, f: Lit) -> Lit {
        let out = Lit::pos(self.fresh());
        self.add_clause(vec![out.not(), cond.not(), t]);
        self.add_clause(vec![out.not(), cond, f]);
        self.add_clause(vec![out, cond.not(), t.not()]);
        self.add_clause(vec![out, cond, f.not()]);
        out
    }

    /// Solves the formula with CDCL and verifies every `Unsat` result via RUP before returning.
    pub fn solve(&self) -> SatResult {
        let (res, proof) = Cdcl::solve(self.num_vars as usize, &self.clauses);
        match res {
            SatResult::Sat(model) => {
                debug_assert!(verify_model(&self.clauses, &model), "CDCL returned invalid model");
                SatResult::Sat(model)
            }
            SatResult::Unsat => {
                assert!(
                    verify_rup(self.num_vars as usize, &self.clauses, &proof),
                    "internal error: CDCL UNSAT proof failed RUP verification"
                );
                SatResult::Unsat
            }
        }
    }
}

/// Checks that `model` satisfies every clause in `clauses`.
pub fn verify_model(clauses: &[Vec<Lit>], model: &[bool]) -> bool {
    clauses.iter().all(|c| {
        c.iter().any(|&lit| {
            let v = model[lit.var() as usize];
            if lit.is_neg() { !v } else { v }
        })
    })
}

/// Verifies a Reverse Unit Propagation (RUP) proof certificate: each derived clause `c` in
/// `proof` must yield a unit-propagation conflict when `not(c)` is assumed against all
/// original clauses plus earlier proof steps, ending with the empty clause `[]`.
pub fn verify_rup(num_vars: usize, original: &[Vec<Lit>], proof: &[Vec<Lit>]) -> bool {
    if !proof.last().is_some_and(Vec::is_empty) {
        return false;
    }
    let mut db: Vec<&[Lit]> = Vec::with_capacity(original.len() + proof.len());
    for c in original {
        if c.is_empty() {
            return true;
        }
        db.push(c.as_slice());
    }
    let mut vals = vec![Val::Unassigned; num_vars];
    let mut trail = Vec::with_capacity(num_vars);

    for step in proof {
        trail.clear();
        let mut conflict = false;
        for &lit in step {
            let neg = lit.not();
            match lit_val(&vals, neg) {
                Val::False => {
                    conflict = true;
                    break;
                }
                Val::Unassigned => {
                    assign_val(&mut vals, neg);
                    trail.push(neg.var());
                }
                Val::True => {}
            }
        }
        if !conflict {
            // Simple fixed-point unit propagation over `db`.
            loop {
                let mut propagated = false;
                for &clause in &db {
                    let mut sat = false;
                    let mut unassigned = None;
                    let mut unassigned_count = 0usize;
                    for &lit in clause {
                        match lit_val(&vals, lit) {
                            Val::True => {
                                sat = true;
                                break;
                            }
                            Val::Unassigned => {
                                unassigned = Some(lit);
                                unassigned_count += 1;
                                if unassigned_count > 1 {
                                    break;
                                }
                            }
                            Val::False => {}
                        }
                    }
                    if sat {
                        continue;
                    }
                    if unassigned_count == 0 {
                        conflict = true;
                        break;
                    }
                    if unassigned_count == 1
                        && let Some(u) = unassigned
                    {
                        assign_val(&mut vals, u);
                        trail.push(u.var());
                        propagated = true;
                    }
                }
                if conflict || !propagated {
                    break;
                }
            }
        }
        for v in &trail {
            vals[*v as usize] = Val::Unassigned;
        }
        if !conflict {
            return false;
        }
        db.push(step.as_slice());
    }
    true
}

#[inline]
fn lit_val(vals: &[Val], lit: Lit) -> Val {
    match vals[lit.var() as usize] {
        Val::Unassigned => Val::Unassigned,
        Val::True => {
            if lit.is_neg() {
                Val::False
            } else {
                Val::True
            }
        }
        Val::False => {
            if lit.is_neg() {
                Val::True
            } else {
                Val::False
            }
        }
    }
}

#[inline]
fn assign_val(vals: &mut [Val], lit: Lit) {
    vals[lit.var() as usize] = if lit.is_neg() { Val::False } else { Val::True };
}

/// Internal CDCL solver state.
struct Cdcl {
    num_vars: usize,
    clauses: Vec<Vec<Lit>>,
    /// Watch lists indexed by `Lit::index()`. A clause `c` appears in `watches[l]` when `l`
    /// is one of its two watched literals (`c[0]` or `c[1]`).
    watches: Vec<Vec<usize>>,
    vals: Vec<Val>,
    level: Vec<u32>,
    reason: Vec<Option<usize>>,
    trail: Vec<Lit>,
    trail_lim: Vec<usize>,
    qhead: usize,
    activity: Vec<f64>,
    var_inc: f64,
    phase: Vec<bool>,
    proof: Vec<Vec<Lit>>,
}

impl Cdcl {
    fn solve(num_vars: usize, input_clauses: &[Vec<Lit>]) -> (SatResult, Vec<Vec<Lit>>) {
        let mut s = Cdcl {
            num_vars,
            clauses: Vec::with_capacity(input_clauses.len() * 2),
            watches: vec![Vec::new(); num_vars * 2],
            vals: vec![Val::Unassigned; num_vars],
            level: vec![0; num_vars],
            reason: vec![None; num_vars],
            trail: Vec::with_capacity(num_vars),
            trail_lim: Vec::new(),
            qhead: 0,
            activity: vec![0.0; num_vars],
            var_inc: 1.0,
            phase: vec![false; num_vars],
            proof: Vec::new(),
        };

        for c in input_clauses {
            if c.is_empty() {
                s.proof.push(Vec::new());
                return (SatResult::Unsat, s.proof);
            }
            if c.len() == 1 {
                let lit = c[0];
                match s.val(lit) {
                    Val::False => {
                        s.proof.push(Vec::new());
                        return (SatResult::Unsat, s.proof);
                    }
                    Val::Unassigned => s.enqueue(lit, None),
                    Val::True => {}
                }
            } else {
                let cid = s.clauses.len();
                for &l in c {
                    s.activity[l.var() as usize] += 1.0;
                }
                s.watches[c[0].index()].push(cid);
                s.watches[c[1].index()].push(cid);
                s.clauses.push(c.clone());
            }
        }

        let mut conflicts = 0u64;
        let mut restart_limit = 100u64;
        let mut restart_idx = 1u64;

        loop {
            if let Some(confl) = s.propagate() {
                conflicts += 1;
                if s.decision_level() == 0 {
                    s.proof.push(Vec::new());
                    return (SatResult::Unsat, s.proof);
                }
                let (learnt, bt_level) = s.analyze(confl);
                s.proof.push(learnt.clone());
                s.backtrack(bt_level);
                if learnt.len() == 1 {
                    s.enqueue(learnt[0], None);
                } else {
                    let cid = s.clauses.len();
                    let asserted = learnt[0];
                    s.watches[learnt[0].index()].push(cid);
                    s.watches[learnt[1].index()].push(cid);
                    s.clauses.push(learnt);
                    s.enqueue(asserted, Some(cid));
                }
                s.var_inc *= 1.0 / 0.95;
                if s.var_inc > 1e100 {
                    for a in &mut s.activity {
                        *a *= 1e-100;
                    }
                    s.var_inc *= 1e-100;
                }
                if conflicts >= restart_limit {
                    s.backtrack(0);
                    restart_idx += 1;
                    restart_limit = conflicts + 100 * luby(restart_idx);
                }
            } else {
                match s.pick_branch_var() {
                    None => {
                        let model = s.vals.iter().map(|&v| v == Val::True).collect();
                        return (SatResult::Sat(model), Vec::new());
                    }
                    Some(v) => {
                        s.trail_lim.push(s.trail.len());
                        let lit = if s.phase[v] { Lit::pos(v as Var) } else { Lit::neg(v as Var) };
                        s.enqueue(lit, None);
                    }
                }
            }
        }
    }

    #[inline]
    fn decision_level(&self) -> u32 {
        self.trail_lim.len() as u32
    }

    #[inline]
    fn val(&self, lit: Lit) -> Val {
        lit_val(&self.vals, lit)
    }

    #[inline]
    fn enqueue(&mut self, lit: Lit, reason: Option<usize>) {
        let v = lit.var() as usize;
        assign_val(&mut self.vals, lit);
        self.level[v] = self.decision_level();
        self.reason[v] = reason;
        self.phase[v] = !lit.is_neg();
        self.trail.push(lit);
    }

    fn backtrack(&mut self, target_level: u32) {
        let target = target_level as usize;
        if self.trail_lim.len() <= target {
            return;
        }
        let lim = self.trail_lim[target];
        while self.trail.len() > lim
            && let Some(lit) = self.trail.pop()
        {
            let v = lit.var() as usize;
            self.vals[v] = Val::Unassigned;
            self.reason[v] = None;
        }
        self.trail_lim.truncate(target);
        self.qhead = self.trail.len();
    }

    fn propagate(&mut self) -> Option<usize> {
        while self.qhead < self.trail.len() {
            let p = self.trail[self.qhead];
            self.qhead += 1;
            let false_lit = p.not();
            let watch_idx = false_lit.index();
            let mut i = 0;
            while i < self.watches[watch_idx].len() {
                let cid = self.watches[watch_idx][i];
                // Ensure `false_lit` is in position 1.
                if self.clauses[cid][0] == false_lit {
                    self.clauses[cid].swap(0, 1);
                }
                let first = self.clauses[cid][0];
                if self.val(first) == Val::True {
                    i += 1;
                    continue;
                }
                // Try to find a replacement non-false literal in `2..len`.
                let mut found = None;
                for k in 2..self.clauses[cid].len() {
                    if self.val(self.clauses[cid][k]) != Val::False {
                        found = Some(k);
                        break;
                    }
                }
                if let Some(k) = found {
                    self.clauses[cid].swap(1, k);
                    let new_watch = self.clauses[cid][1];
                    self.watches[watch_idx].swap_remove(i);
                    self.watches[new_watch.index()].push(cid);
                } else {
                    // Clause is unit or conflicting.
                    i += 1;
                    if self.val(first) == Val::False {
                        return Some(cid);
                    }
                    self.enqueue(first, Some(cid));
                }
            }
        }
        None
    }

    /// 1-UIP conflict analysis returning `(learned_clause, backtrack_level)`.
    fn analyze(&mut self, confl: usize) -> (Vec<Lit>, u32) {
        let cur_lvl = self.decision_level();
        let mut seen = vec![false; self.num_vars];
        let mut learnt = vec![Lit::pos(0)]; // slot 0 reserved for asserting UIP literal
        let mut counter = 0usize;
        let mut p: Option<Lit> = None;
        let mut cid = Some(confl);
        let mut trail_idx = self.trail.len();

        loop {
            if let Some(c) = cid {
                let start = usize::from(p.is_some());
                let clause_len = self.clauses[c].len();
                for k in start..clause_len {
                    let q = self.clauses[c][k];
                    let v = q.var() as usize;
                    if !seen[v] && self.level[v] > 0 {
                        seen[v] = true;
                        self.activity[v] += self.var_inc;
                        if self.level[v] >= cur_lvl {
                            counter += 1;
                        } else {
                            learnt.push(q);
                        }
                    }
                }
            }
            // Walk back on the trail to the most recent seen literal at `cur_lvl`.
            let plit = loop {
                trail_idx -= 1;
                let lit = self.trail[trail_idx];
                if seen[lit.var() as usize] {
                    break lit;
                }
            };
            p = Some(plit);
            let pv = plit.var() as usize;
            cid = self.reason[pv];
            seen[pv] = false;
            counter -= 1;
            if counter == 0 {
                learnt[0] = plit.not();
                break;
            }
        }

        // Backtrack level is the highest decision level among `learnt[1..]`; place a literal
        // from that level at index 1 so watched-literal invariants hold after backtracking.
        if learnt.len() == 1 {
            return (learnt, 0);
        }
        let mut max_i = 1;
        let mut max_lvl = self.level[learnt[1].var() as usize];
        for (i, &lit) in learnt.iter().enumerate().skip(2) {
            let lvl = self.level[lit.var() as usize];
            if lvl > max_lvl {
                max_lvl = lvl;
                max_i = i;
            }
        }
        learnt.swap(1, max_i);
        (learnt, max_lvl)
    }

    fn pick_branch_var(&self) -> Option<usize> {
        let mut best: Option<(usize, f64)> = None;
        for v in 0..self.num_vars {
            if self.vals[v] == Val::Unassigned {
                let a = self.activity[v];
                if best.is_none_or(|(_, ba)| a > ba) {
                    best = Some((v, a));
                }
            }
        }
        best.map(|(v, _)| v)
    }
}

/// Standard Luby restart sequence (1-indexed).
fn luby(i: u64) -> u64 {
    let mut size = 1u64;
    let mut seq = 0u32;
    while size < i + 1 {
        seq += 1;
        size = 2 * size + 1;
    }
    let mut i = i;
    while size - 1 != i {
        size = (size - 1) >> 1;
        seq -= 1;
        if i >= size {
            i -= size;
        }
    }
    1u64 << seq
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solves_and_verifies_pigeonhole_unsat() {
        // PHP(4, 3): 4 pigeons into 3 holes — classic UNSAT benchmark, RUP-verified.
        let mut cnf = Cnf::new();
        let pigeons = 4;
        let holes = 3;
        let mut x = vec![vec![0u32; holes]; pigeons];
        for row in &mut x {
            for cell in row {
                *cell = cnf.fresh();
            }
        }
        // Each pigeon is in at least one hole.
        for row in &x {
            cnf.add_clause(row.iter().map(|&v| Lit::pos(v)).collect());
        }
        // No two pigeons share a hole.
        for (p1, row1) in x.iter().enumerate() {
            for row2 in &x[p1 + 1..] {
                for (&a, &b) in row1.iter().zip(row2) {
                    cnf.add_clause(vec![Lit::neg(a), Lit::neg(b)]);
                }
            }
        }
        assert_eq!(cnf.solve(), SatResult::Unsat);
    }

    #[test]
    fn solves_satisfiable_pigeonhole_and_checks_model() {
        // PHP(3, 3): 3 pigeons into 3 holes — SAT.
        let mut cnf = Cnf::new();
        let n = 3;
        let mut x = vec![vec![0u32; n]; n];
        for row in &mut x {
            for cell in row {
                *cell = cnf.fresh();
            }
        }
        for row in &x {
            cnf.add_clause(row.iter().map(|&v| Lit::pos(v)).collect());
        }
        for (p1, row1) in x.iter().enumerate() {
            for row2 in &x[p1 + 1..] {
                for (&a, &b) in row1.iter().zip(row2) {
                    cnf.add_clause(vec![Lit::neg(a), Lit::neg(b)]);
                }
            }
        }
        let SatResult::Sat(model) = cnf.solve() else {
            panic!("expected SAT");
        };
        assert!(verify_model(&cnf.clauses, &model));
    }

    #[test]
    fn tseitin_combinators_encode_boolean_equivalence() {
        // Prove De Morgan: !(a && b) <=> (!a || !b) by checking negation is UNSAT.
        let mut cnf = Cnf::new();
        let a = Lit::pos(cnf.fresh());
        let b = Lit::pos(cnf.fresh());
        let lhs = cnf.and(a, b).not();
        let rhs = cnf.or(a.not(), b.not());
        let eq = cnf.iff(lhs, rhs);
        cnf.add_clause(vec![eq.not()]);
        assert_eq!(cnf.solve(), SatResult::Unsat);
    }
}
