//! Incremental, proof-producing CDCL(T) SAT core.
//!
//! Extends the propositional CDCL algorithm with:
//! - Dynamic variable and theory-lemma addition mid-search (for branch-and-bound splits,
//!   array extensionality witnesses, and Nelson–Oppen interface equalities)
//! - Two-watched-literal invariant preservation across arbitrary mid-search lemmas and backjumps
//! - Theory propagation and conflict analysis callbacks via [`TheorySolver`]
//! - Full RUP proof recording (`original_clauses ∪ theory_lemmas ⊢_RUP ⊥`), checked via
//!   [`ProofTrace::verify_propositional`] on every `Unsat` verdict

#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

use crate::cdcl::{Lit, Var};
use crate::native::proof::{ProofTrace, TheoryLemmaKind};

/// Resource limit checked periodically during CDCL(T) search (wasm32- and cloud-friendly).
#[derive(Debug, Clone, Default)]
pub struct ResourceBudget {
    #[cfg(not(target_arch = "wasm32"))]
    pub deadline: Option<Instant>,
    pub max_steps: Option<u64>,
}

impl ResourceBudget {
    #[inline]
    pub fn is_exhausted(&self, steps: u64) -> bool {
        if let Some(limit) = self.max_steps
            && steps >= limit
        {
            return true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(dl) = self.deadline
            && Instant::now() >= dl
        {
            return true;
        }
        false
    }
}

/// Result of solving a CDCL(T) query.
#[derive(Debug, Clone)]
pub enum CdclResult {
    /// Satisfiable with truth assignment indexed by [`Var`].
    Sat(Vec<bool>),
    /// Unsatisfiable with an independently RUP-verified [`ProofTrace`].
    Unsat(ProofTrace),
    /// Resource limit reached or theory returned unknown.
    Unknown(String),
}

/// Action returned by a [`TheorySolver`] during partial or full consistency checks.
#[derive(Debug, Clone)]
pub enum TheoryAction {
    /// Current assignment is theory-consistent (so far).
    Consistent,
    /// Theory propagates one or more implied literals with clausal explanations.
    /// Each `(lit, clause, kind)` must contain `lit` in `clause`, with every other literal
    /// in `clause` currently `False`.
    Propagate(Vec<(Lit, Vec<Lit>, TheoryLemmaKind)>),
    /// Current assignment is theory-inconsistent; every literal in `clause` must be `False`.
    Conflict(Vec<Lit>, TheoryLemmaKind),
    /// Injects one or more valid theory lemmas (e.g. splitting lemmas, array ROW/ext axioms,
    /// interface equalities) and resumes CDCL search.
    AddLemmas(Vec<(Vec<Lit>, TheoryLemmaKind)>),
    /// Theory cannot decide (e.g. nonlinear arithmetic / unsupported fragment).
    Unknown(String),
}

/// Read/allocate interface exposed to [`TheorySolver`] callbacks.
pub struct SatContext<'a> {
    solver: &'a mut CdclT,
}

impl SatContext<'_> {
    /// Allocates a fresh Boolean variable mid-search.
    pub fn fresh_var(&mut self) -> Var {
        self.solver.fresh_var()
    }

    /// Returns the current Boolean value of `lit` (`None` if unassigned).
    #[inline]
    pub fn value(&self, lit: Lit) -> Option<bool> {
        match self.solver.val(lit) {
            Val::True => Some(true),
            Val::False => Some(false),
            Val::Unassigned => None,
        }
    }

    /// Current decision level.
    #[inline]
    pub fn decision_level(&self) -> u32 {
        self.solver.decision_level()
    }

    /// Current assignment trail.
    #[inline]
    pub fn trail(&self) -> &[Lit] {
        &self.solver.trail
    }

    /// Number of allocated Boolean variables.
    #[inline]
    pub fn num_vars(&self) -> usize {
        self.solver.num_vars
    }
}

/// Theory solver hook plugged into [`CdclT`].
pub trait TheorySolver {
    /// Notifies the theory that `lit` was assigned at `level`.
    fn on_assign(&mut self, lit: Lit, level: u32);
    /// Notifies the theory to undo all assignments strictly above `target_level`.
    fn on_backtrack(&mut self, target_level: u32);
    /// Fast incremental check after Boolean unit propagation reaches a fixed point.
    fn check_partial(&mut self, ctx: &mut SatContext<'_>) -> TheoryAction;
    /// Complete consistency check once all propositional variables are assigned.
    fn check_full(&mut self, ctx: &mut SatContext<'_>) -> TheoryAction;
}

/// No-op theory solver for pure propositional SAT solving.
pub struct NoTheory;

impl TheorySolver for NoTheory {
    fn on_assign(&mut self, _lit: Lit, _level: u32) {}
    fn on_backtrack(&mut self, _target_level: u32) {}
    fn check_partial(&mut self, _ctx: &mut SatContext<'_>) -> TheoryAction {
        TheoryAction::Consistent
    }
    fn check_full(&mut self, _ctx: &mut SatContext<'_>) -> TheoryAction {
        TheoryAction::Consistent
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Val {
    Unassigned,
    True,
    False,
}

/// Incremental CDCL(T) SAT solver.
pub struct CdclT {
    num_vars: usize,
    clauses: Vec<Vec<Lit>>,
    watches: Vec<Vec<usize>>,
    vals: Vec<Val>,
    level: Vec<u32>,
    reason: Vec<Option<usize>>,
    trail: Vec<Lit>,
    trail_lim: Vec<usize>,
    qhead: usize,
    theory_qhead: usize,
    activity: Vec<f64>,
    var_inc: f64,
    phase: Vec<bool>,
    /// Binary max-heap of candidate unassigned variables ordered by `activity` (O(log N) VSIDS).
    order_heap: Vec<usize>,
    /// Position of variable `v` in `order_heap`, or `usize::MAX` if not currently in heap.
    heap_pos: Vec<usize>,

    // Proof recording
    unsat_at_root: bool,
    original_clauses: Vec<Vec<Lit>>,
    theory_lemmas: Vec<(Vec<Lit>, TheoryLemmaKind)>,
    rup_steps: Vec<Vec<Lit>>,

    // Optional resource budget for bounded / cloud / wasm queries
    budget: ResourceBudget,
    verify_proofs: bool,
}

impl Default for CdclT {
    fn default() -> Self {
        Self::new()
    }
}

impl CdclT {
    pub fn new() -> Self {
        Self {
            num_vars: 0,
            clauses: Vec::new(),
            watches: Vec::new(),
            vals: Vec::new(),
            level: Vec::new(),
            reason: Vec::new(),
            trail: Vec::new(),
            trail_lim: Vec::new(),
            qhead: 0,
            theory_qhead: 0,
            activity: Vec::new(),
            var_inc: 1.0,
            phase: Vec::new(),
            order_heap: Vec::new(),
            heap_pos: Vec::new(),
            unsat_at_root: false,
            original_clauses: Vec::new(),
            theory_lemmas: Vec::new(),
            rup_steps: Vec::new(),
            budget: ResourceBudget::default(),
            verify_proofs: true,
        }
    }

    pub fn set_budget(&mut self, budget: ResourceBudget) {
        self.budget = budget;
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_deadline(&mut self, deadline: Option<Instant>) {
        self.budget.deadline = deadline;
    }

    pub fn set_verify_proofs(&mut self, verify: bool) {
        self.verify_proofs = verify;
    }

    /// Allocates a fresh Boolean variable.
    pub fn fresh_var(&mut self) -> Var {
        let v = self.num_vars as Var;
        self.num_vars += 1;
        self.watches.push(Vec::new());
        self.watches.push(Vec::new());
        self.vals.push(Val::Unassigned);
        self.level.push(0);
        self.reason.push(None);
        self.activity.push(0.0);
        self.phase.push(false);
        self.heap_pos.push(usize::MAX);
        self.heap_insert(v as usize);
        v
    }

    /// Adds an original propositional clause before solving.
    pub fn add_clause(&mut self, lits: Vec<Lit>) {
        let Some(c) = normalize_clause(lits) else {
            return; // tautology
        };
        self.original_clauses.push(c.clone());
        if self.unsat_at_root {
            return;
        }
        if c.is_empty() {
            self.unsat_at_root = true;
            return;
        }
        if c.len() == 1 {
            let lit = c[0];
            match self.val(lit) {
                Val::False => self.unsat_at_root = true,
                Val::Unassigned => self.enqueue(lit, None),
                Val::True => {}
            }
            return;
        }
        let cid = self.clauses.len();
        for &l in &c {
            self.bump_var(l.var() as usize, 1.0);
        }
        self.watches[lit_idx(c[0])].push(cid);
        self.watches[lit_idx(c[1])].push(cid);
        self.clauses.push(c);
    }

    // --- Tseitin helpers ---

    pub fn tseitin_and(&mut self, args: &[Lit]) -> Lit {
        let out = Lit::pos(self.fresh_var());
        let mut big = Vec::with_capacity(args.len() + 1);
        big.push(out);
        for &a in args {
            self.add_clause(vec![out.not(), a]);
            big.push(a.not());
        }
        self.add_clause(big);
        out
    }

    pub fn tseitin_or(&mut self, args: &[Lit]) -> Lit {
        let out = Lit::pos(self.fresh_var());
        let mut big = Vec::with_capacity(args.len() + 1);
        big.push(out.not());
        for &a in args {
            self.add_clause(vec![out, a.not()]);
            big.push(a);
        }
        self.add_clause(big);
        out
    }

    pub fn tseitin_iff(&mut self, a: Lit, b: Lit) -> Lit {
        let out = Lit::pos(self.fresh_var());
        self.add_clause(vec![out.not(), a.not(), b]);
        self.add_clause(vec![out.not(), a, b.not()]);
        self.add_clause(vec![out, a, b]);
        self.add_clause(vec![out, a.not(), b.not()]);
        out
    }

    pub fn tseitin_ite(&mut self, c: Lit, t: Lit, f: Lit) -> Lit {
        let out = Lit::pos(self.fresh_var());
        self.add_clause(vec![out.not(), c.not(), t]);
        self.add_clause(vec![out.not(), c, f]);
        self.add_clause(vec![out, c.not(), t.not()]);
        self.add_clause(vec![out, c, f.not()]);
        out
    }

    /// Solves the formula coupled with `theory`.
    pub fn solve<T: TheorySolver>(&mut self, theory: &mut T) -> CdclResult {
        if self.unsat_at_root {
            return self.finish_unsat();
        }

        let mut conflicts = 0u64;
        let mut restart_limit = 100u64;
        let mut restart_idx = 1u64;
        let mut ticks = 0u64;

        loop {
            ticks += 1;
            if (ticks & 0xFF) == 0 && self.budget.is_exhausted(ticks) {
                return CdclResult::Unknown("timeout".to_owned());
            }

            // 1. Boolean unit propagation (BCP).
            if let Some(confl) = self.propagate() {
                conflicts += 1;
                if self.decision_level() == 0 {
                    return self.finish_unsat();
                }
                self.handle_conflict(confl, theory);
                self.bump_after_conflict(&mut conflicts, &mut restart_limit, &mut restart_idx, theory);
                continue;
            }

            // 2. Notify theory of newly propagated literals.
            self.sync_theory(theory);

            // 3. Partial theory consistency check.
            let partial = {
                let mut ctx = SatContext { solver: self };
                theory.check_partial(&mut ctx)
            };
            match self.apply_theory_action(
                partial,
                theory,
                &mut conflicts,
                &mut restart_limit,
                &mut restart_idx,
            ) {
                StepOutcome::Continue => continue,
                StepOutcome::Consistent => {}
                StepOutcome::Done(res) => return res,
            }

            // 4. Pick next branching variable or run full theory check.
            match self.pick_branch_var() {
                Some(v) => {
                    self.trail_lim.push(self.trail.len());
                    let lit = if self.phase[v] { Lit::pos(v as Var) } else { Lit::neg(v as Var) };
                    self.enqueue(lit, None);
                }
                None => {
                    // All current Boolean variables are assigned — run full theory check.
                    self.sync_theory(theory);
                    let full = {
                        let mut ctx = SatContext { solver: self };
                        theory.check_full(&mut ctx)
                    };
                    match self.apply_theory_action(
                        full,
                        theory,
                        &mut conflicts,
                        &mut restart_limit,
                        &mut restart_idx,
                    ) {
                        StepOutcome::Continue => continue,
                        StepOutcome::Consistent => {
                            // Make sure no fresh variables were left unassigned.
                            if self.has_unassigned_var() {
                                continue;
                            }
                            debug_assert!(
                                self.vals.iter().all(|&v| v != Val::Unassigned),
                                "CdclT::solve returned Sat with unassigned variables"
                            );
                            let model = self.vals.iter().map(|&v| v == Val::True).collect();
                            return CdclResult::Sat(model);
                        }
                        StepOutcome::Done(res) => return res,
                    }
                }
            }
        }
    }

    fn apply_theory_action<T: TheorySolver>(
        &mut self,
        action: TheoryAction,
        theory: &mut T,
        conflicts: &mut u64,
        restart_limit: &mut u64,
        restart_idx: &mut u64,
    ) -> StepOutcome {
        match action {
            TheoryAction::Consistent => StepOutcome::Consistent,
            TheoryAction::Unknown(reason) => StepOutcome::Done(CdclResult::Unknown(reason)),
            TheoryAction::Conflict(lits, kind) => {
                match self.inject_lemma(lits, kind, theory) {
                    LemmaEffect::Unsat => StepOutcome::Done(self.finish_unsat()),
                    LemmaEffect::Conflict(cid) => {
                        *conflicts += 1;
                        if self.decision_level() == 0 {
                            return StepOutcome::Done(self.finish_unsat());
                        }
                        self.handle_conflict(cid, theory);
                        self.bump_after_conflict(conflicts, restart_limit, restart_idx, theory);
                        StepOutcome::Continue
                    }
                    LemmaEffect::Propagated | LemmaEffect::Added => StepOutcome::Continue,
                }
            }
            TheoryAction::Propagate(props) => {
                let mut did_work = false;
                for (_lit, clause, kind) in props {
                    match self.inject_lemma(clause, kind, theory) {
                        LemmaEffect::Unsat => return StepOutcome::Done(self.finish_unsat()),
                        LemmaEffect::Conflict(cid) => {
                            *conflicts += 1;
                            if self.decision_level() == 0 {
                                return StepOutcome::Done(self.finish_unsat());
                            }
                            self.handle_conflict(cid, theory);
                            self.bump_after_conflict(conflicts, restart_limit, restart_idx, theory);
                            return StepOutcome::Continue;
                        }
                        LemmaEffect::Propagated | LemmaEffect::Added => {
                            did_work = true;
                        }
                    }
                }
                if did_work { StepOutcome::Continue } else { StepOutcome::Consistent }
            }
            TheoryAction::AddLemmas(lemmas) => {
                let mut did_progress = false;
                for (clause, kind) in lemmas {
                    match self.inject_lemma(clause, kind, theory) {
                        LemmaEffect::Unsat => return StepOutcome::Done(self.finish_unsat()),
                        LemmaEffect::Conflict(cid) => {
                            *conflicts += 1;
                            if self.decision_level() == 0 {
                                return StepOutcome::Done(self.finish_unsat());
                            }
                            self.handle_conflict(cid, theory);
                            self.bump_after_conflict(conflicts, restart_limit, restart_idx, theory);
                            did_progress = true;
                        }
                        LemmaEffect::Propagated => {
                            did_progress = true;
                        }
                        LemmaEffect::Added => {}
                    }
                }
                if did_progress || self.has_unassigned_var() {
                    StepOutcome::Continue
                } else {
                    StepOutcome::Consistent
                }
            }
        }
    }

    /// Injects a theory lemma into the clause database while strictly maintaining the
    /// two-watched-literal invariant across all decision levels.
    fn inject_lemma<T: TheorySolver>(
        &mut self,
        lits: Vec<Lit>,
        kind: TheoryLemmaKind,
        theory: &mut T,
    ) -> LemmaEffect {
        let Some(mut c) = normalize_clause(lits) else {
            return LemmaEffect::Added; // tautology
        };
        self.theory_lemmas.push((c.clone(), kind));
        if c.is_empty() {
            return LemmaEffect::Unsat;
        }
        for &l in &c {
            let v = l.var() as usize;
            if v < self.activity.len() {
                self.bump_var(v, self.var_inc * 0.5);
            }
        }
        if c.len() == 1 {
            let lit = c[0];
            match self.val(lit) {
                Val::True => {
                    if self.level[lit.var() as usize] > 0 {
                        self.backtrack(0, theory);
                        self.enqueue(lit, None);
                        return LemmaEffect::Propagated;
                    }
                    return LemmaEffect::Added;
                }
                Val::Unassigned => {
                    self.backtrack(0, theory);
                    self.enqueue(lit, None);
                    return LemmaEffect::Propagated;
                }
                Val::False => {
                    if self.level[lit.var() as usize] == 0 {
                        return LemmaEffect::Unsat;
                    }
                    let lvl = self.level[lit.var() as usize];
                    if lvl < self.decision_level() {
                        self.backtrack(lvl, theory);
                    }
                    let cid = self.clauses.len();
                    self.clauses.push(c);
                    return LemmaEffect::Conflict(cid);
                }
            }
        }

        // Order literals to classify the lemma cleanly:
        // 0: True (lowest level first)
        // 1: Unassigned
        // 2: False (highest level first)
        c.sort_by(|&a, &b| {
            let rank = |l: Lit| match self.val(l) {
                Val::True => (0u8, self.level[l.var() as usize]),
                Val::Unassigned => (1u8, 0),
                Val::False => (2u8, u32::MAX - self.level[l.var() as usize]),
            };
            rank(a).cmp(&rank(b))
        });

        let v0 = self.val(c[0]);
        let v1 = self.val(c[1]);

        match (v0, v1) {
            // All literals are False -> conflict at highest false level `level(c[0])`.
            (Val::False, _) => {
                let max_lvl = self.level[c[0].var() as usize];
                if max_lvl == 0 {
                    return LemmaEffect::Unsat;
                }
                if max_lvl < self.decision_level() {
                    self.backtrack(max_lvl, theory);
                }
                let cid = self.clauses.len();
                self.watches[lit_idx(c[0])].push(cid);
                self.watches[lit_idx(c[1])].push(cid);
                self.clauses.push(c);
                LemmaEffect::Conflict(cid)
            }
            // Exactly 1 Unassigned (`c[0]`) and all others False (`c[1]` has max false level).
            (Val::Unassigned, Val::False) => {
                let max_false_lvl = self.level[c[1].var() as usize];
                if max_false_lvl < self.decision_level() {
                    self.backtrack(max_false_lvl, theory);
                }
                let cid = self.clauses.len();
                let unit = c[0];
                self.watches[lit_idx(c[0])].push(cid);
                self.watches[lit_idx(c[1])].push(cid);
                self.clauses.push(c);
                self.enqueue(unit, Some(cid));
                LemmaEffect::Propagated
            }
            // Exactly 1 True (`c[0]`) and all others False (`c[1]` has max false level).
            (Val::True, Val::False) => {
                let t_lvl = self.level[c[0].var() as usize];
                let max_false_lvl = self.level[c[1].var() as usize];
                if t_lvl > max_false_lvl {
                    // Backtrack so `c[0]` is properly asserted at `max_false_lvl`, preserving 2WL.
                    self.backtrack(max_false_lvl, theory);
                    let cid = self.clauses.len();
                    let unit = c[0];
                    self.watches[lit_idx(c[0])].push(cid);
                    self.watches[lit_idx(c[1])].push(cid);
                    self.clauses.push(c);
                    self.enqueue(unit, Some(cid));
                    LemmaEffect::Propagated
                } else {
                    let cid = self.clauses.len();
                    self.watches[lit_idx(c[0])].push(cid);
                    self.watches[lit_idx(c[1])].push(cid);
                    self.clauses.push(c);
                    LemmaEffect::Added
                }
            }
            // At least two non-False literals (`c[0]` and `c[1]` are True/Unassigned, with
            // `c[0]` being lowest-level True if any): 2WL invariant holds for all backtracks.
            _ => {
                let cid = self.clauses.len();
                self.watches[lit_idx(c[0])].push(cid);
                self.watches[lit_idx(c[1])].push(cid);
                self.clauses.push(c);
                LemmaEffect::Added
            }
        }
    }

    fn handle_conflict<T: TheorySolver>(&mut self, confl: usize, theory: &mut T) {
        let (learnt, bt_level) = self.analyze(confl);
        self.rup_steps.push(learnt.clone());
        self.backtrack(bt_level, theory);
        if learnt.len() == 1 {
            self.enqueue(learnt[0], None);
        } else {
            let cid = self.clauses.len();
            let asserted = learnt[0];
            self.watches[lit_idx(learnt[0])].push(cid);
            self.watches[lit_idx(learnt[1])].push(cid);
            self.clauses.push(learnt);
            self.enqueue(asserted, Some(cid));
        }
    }

    fn bump_after_conflict<T: TheorySolver>(
        &mut self,
        conflicts: &mut u64,
        restart_limit: &mut u64,
        restart_idx: &mut u64,
        theory: &mut T,
    ) {
        self.var_inc *= 1.0 / 0.95;
        if self.var_inc > 1e100 {
            for a in &mut self.activity {
                *a *= 1e-100;
            }
            self.var_inc *= 1e-100;
        }
        if *conflicts >= *restart_limit {
            self.backtrack(0, theory);
            *restart_idx += 1;
            *restart_limit = *conflicts + 100 * luby(*restart_idx);
        }
    }

    fn sync_theory<T: TheorySolver>(&mut self, theory: &mut T) {
        while self.theory_qhead < self.trail.len() {
            let lit = self.trail[self.theory_qhead];
            let lvl = self.level[lit.var() as usize];
            self.theory_qhead += 1;
            theory.on_assign(lit, lvl);
        }
    }

    #[inline]
    fn decision_level(&self) -> u32 {
        self.trail_lim.len() as u32
    }

    #[inline]
    fn val(&self, lit: Lit) -> Val {
        match self.vals[lit.var() as usize] {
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
    fn enqueue(&mut self, lit: Lit, reason: Option<usize>) {
        let v = lit.var() as usize;
        self.vals[v] = if lit.is_neg() { Val::False } else { Val::True };
        self.level[v] = self.decision_level();
        self.reason[v] = reason;
        self.phase[v] = !lit.is_neg();
        self.trail.push(lit);
    }

    fn backtrack<T: TheorySolver>(&mut self, target_level: u32, theory: &mut T) {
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
            self.heap_insert(v);
        }
        self.trail_lim.truncate(target);
        self.qhead = self.trail.len();
        self.theory_qhead = self.theory_qhead.min(self.trail.len());
        theory.on_backtrack(target_level);
    }

    fn propagate(&mut self) -> Option<usize> {
        while self.qhead < self.trail.len() {
            let p = self.trail[self.qhead];
            self.qhead += 1;
            let false_lit = p.not();
            let wi = lit_idx(false_lit);
            let mut i = 0;
            while i < self.watches[wi].len() {
                let cid = self.watches[wi][i];
                if self.clauses[cid][0] == false_lit {
                    self.clauses[cid].swap(0, 1);
                }
                let first = self.clauses[cid][0];
                if self.val(first) == Val::True {
                    i += 1;
                    continue;
                }
                let mut found = None;
                for k in 2..self.clauses[cid].len() {
                    if self.val(self.clauses[cid][k]) != Val::False {
                        found = Some(k);
                        break;
                    }
                }
                if let Some(k) = found {
                    self.clauses[cid].swap(1, k);
                    let nw = self.clauses[cid][1];
                    self.watches[wi].swap_remove(i);
                    self.watches[lit_idx(nw)].push(cid);
                } else {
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
        let mut learnt = vec![Lit::pos(0)];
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
                        self.bump_var(v, self.var_inc);
                        if self.level[v] >= cur_lvl {
                            counter += 1;
                        } else {
                            learnt.push(q);
                        }
                    }
                }
            }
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

        if learnt.len() == 1 {
            return (learnt, 0);
        }
        // Local 1UIP learned-clause minimization (MiniSat self-subsumption): drop any non-asserting
        // literal whose reason clause's other literals are all already in `seen` or at level 0.
        // Strictly RUP-preserving since the reason clause immediately unit-propagates the dropped lit.
        let mut keep = 1usize;
        for i in 1..learnt.len() {
            let lit = learnt[i];
            let v = lit.var() as usize;
            let redundant = if let Some(rcid) = self.reason[v] {
                self.clauses[rcid].iter().skip(1).all(|&r| {
                    let rv = r.var() as usize;
                    self.level[rv] == 0 || seen[rv]
                })
            } else {
                false
            };
            if !redundant {
                learnt[keep] = lit;
                keep += 1;
            }
        }
        learnt.truncate(keep);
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

    #[inline]
    fn bump_var(&mut self, v: usize, delta: f64) {
        self.activity[v] += delta;
        let pos = self.heap_pos[v];
        if pos != usize::MAX {
            self.heap_sift_up(pos);
        }
    }

    #[inline]
    fn heap_insert(&mut self, v: usize) {
        if self.heap_pos[v] != usize::MAX {
            return;
        }
        let idx = self.order_heap.len();
        self.order_heap.push(v);
        self.heap_pos[v] = idx;
        self.heap_sift_up(idx);
    }

    fn heap_sift_up(&mut self, mut i: usize) {
        let v = self.order_heap[i];
        let act = self.activity[v];
        while i > 0 {
            let p = (i - 1) >> 1;
            let pv = self.order_heap[p];
            if act <= self.activity[pv] {
                break;
            }
            self.order_heap[i] = pv;
            self.heap_pos[pv] = i;
            i = p;
        }
        self.order_heap[i] = v;
        self.heap_pos[v] = i;
    }

    fn heap_sift_down(&mut self, mut i: usize) {
        let n = self.order_heap.len();
        let v = self.order_heap[i];
        let act = self.activity[v];
        loop {
            let left = (i << 1) + 1;
            if left >= n {
                break;
            }
            let right = left + 1;
            let best_child = if right < n
                && self.activity[self.order_heap[right]] > self.activity[self.order_heap[left]]
            {
                right
            } else {
                left
            };
            let cv = self.order_heap[best_child];
            if self.activity[cv] <= act {
                break;
            }
            self.order_heap[i] = cv;
            self.heap_pos[cv] = i;
            i = best_child;
        }
        self.order_heap[i] = v;
        self.heap_pos[v] = i;
    }

    fn has_unassigned_var(&mut self) -> bool {
        while let Some(&v) = self.order_heap.first() {
            if self.vals[v] == Val::Unassigned {
                return true;
            }
            let last = self.order_heap.pop().unwrap();
            self.heap_pos[v] = usize::MAX;
            if !self.order_heap.is_empty() {
                self.order_heap[0] = last;
                self.heap_pos[last] = 0;
                self.heap_sift_down(0);
            }
        }
        false
    }

    fn pick_branch_var(&mut self) -> Option<usize> {
        while let Some(v) = self.order_heap.first().copied() {
            let last = self.order_heap.pop().unwrap();
            self.heap_pos[v] = usize::MAX;
            if !self.order_heap.is_empty() {
                self.order_heap[0] = last;
                self.heap_pos[last] = 0;
                self.heap_sift_down(0);
            }
            if self.vals[v] == Val::Unassigned {
                return Some(v);
            }
        }
        None
    }

    fn finish_unsat(&mut self) -> CdclResult {
        self.rup_steps.push(Vec::new());
        let proof = ProofTrace {
            num_vars: self.num_vars,
            original_clauses: self.original_clauses.clone(),
            theory_lemmas: self.theory_lemmas.clone(),
            rup_steps: self.rup_steps.clone(),
        };
        if self.verify_proofs {
            assert!(
                proof.verify_propositional(),
                "internal soundness error: CDCL(T) UNSAT proof failed RUP verification"
            );
        }
        CdclResult::Unsat(proof)
    }
}

enum StepOutcome {
    Continue,
    Consistent,
    Done(CdclResult),
}

enum LemmaEffect {
    Unsat,
    Conflict(usize),
    Propagated,
    Added,
}

fn normalize_clause(mut lits: Vec<Lit>) -> Option<Vec<Lit>> {
    lits.sort_unstable();
    lits.dedup();
    for w in lits.windows(2) {
        if w[0] == w[1].not() {
            return None;
        }
    }
    Some(lits)
}

#[inline]
fn lit_idx(l: Lit) -> usize {
    ((l.var() as usize) << 1) | usize::from(l.is_neg())
}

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
    use crate::cdcl::{verify_model, verify_rup};

    #[test]
    fn propositional_pigeonhole_rup_verified_by_both_checkers() {
        let mut s = CdclT::new();
        let pigeons = 5;
        let holes = 4;
        let mut x = vec![vec![0u32; holes]; pigeons];
        for row in &mut x {
            for cell in row {
                *cell = s.fresh_var();
            }
        }
        for row in &x {
            s.add_clause(row.iter().map(|&v| Lit::pos(v)).collect());
        }
        for h in 0..holes {
            for p1 in 0..pigeons {
                for p2 in (p1 + 1)..pigeons {
                    s.add_clause(vec![Lit::neg(x[p1][h]), Lit::neg(x[p2][h])]);
                }
            }
        }
        let CdclResult::Unsat(proof) = s.solve(&mut NoTheory) else {
            panic!("expected UNSAT");
        };
        assert!(proof.verify_propositional());
        assert!(verify_rup(proof.num_vars, &proof.original_clauses, &proof.rup_steps));
    }

    /// Toy theory: forbids `v0 && v1` and dynamically adds a fresh variable `v2` on `v0 && !v1`.
    struct ToyTheory {
        v0: Var,
        v1: Var,
        added_split: bool,
    }

    impl TheorySolver for ToyTheory {
        fn on_assign(&mut self, _lit: Lit, _level: u32) {}
        fn on_backtrack(&mut self, _target_level: u32) {}

        fn check_partial(&mut self, ctx: &mut SatContext<'_>) -> TheoryAction {
            if ctx.value(Lit::pos(self.v0)) == Some(true)
                && ctx.value(Lit::pos(self.v1)) == Some(true)
            {
                return TheoryAction::Conflict(
                    vec![Lit::neg(self.v0), Lit::neg(self.v1)],
                    TheoryLemmaKind::Axiom,
                );
            }
            TheoryAction::Consistent
        }

        fn check_full(&mut self, ctx: &mut SatContext<'_>) -> TheoryAction {
            if !self.added_split && ctx.value(Lit::pos(self.v0)) == Some(true) {
                self.added_split = true;
                let fresh = ctx.fresh_var();
                return TheoryAction::AddLemmas(vec![
                    (vec![Lit::neg(self.v0), Lit::pos(fresh)], TheoryLemmaKind::LiaSplit),
                    (vec![Lit::neg(fresh)], TheoryLemmaKind::LiaSplit),
                ]);
            }
            TheoryAction::Consistent
        }
    }

    #[test]
    fn cdcl_t_dynamic_lemmas_and_rup_verification() {
        let mut s = CdclT::new();
        let v0 = s.fresh_var();
        let v1 = s.fresh_var();
        // Assert v0 \/ v1, and !v1 \/ v0 -> forces v0 = true; theory forbids v0 && v1 and
        // dynamically refutes v0 via fresh var, proving UNSAT with RUP proof!
        s.add_clause(vec![Lit::pos(v0), Lit::pos(v1)]);
        s.add_clause(vec![Lit::neg(v1), Lit::pos(v0)]);
        let mut th = ToyTheory { v0, v1, added_split: false };
        let CdclResult::Unsat(proof) = s.solve(&mut th) else {
            panic!("expected UNSAT");
        };
        assert!(proof.verify_propositional());
        assert!(!proof.theory_lemmas.is_empty());

        // Also check SAT case with verify_model
        let mut s2 = CdclT::new();
        let a = s2.fresh_var();
        let b = s2.fresh_var();
        s2.add_clause(vec![Lit::pos(a), Lit::pos(b)]);
        let CdclResult::Sat(model) = s2.solve(&mut NoTheory) else {
            panic!("expected SAT");
        };
        assert!(verify_model(&s2.original_clauses, &model));
    }
}
