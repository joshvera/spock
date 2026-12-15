//! Exact incremental LRA/LIA Simplex solver (Dutertre & de Moura 2006) with Farkas
//! certificate verification, GCD infeasibility detection, and branch-and-bound splitting.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::cdcl::Lit;
use crate::native::ast::TermId;
use crate::native::rational::{BigInt, BigRat, DeltaRat};

/// Arithmetic variable index (original problem variable or slack variable).
pub type ArithVar = u32;

/// A bound `var >= value` or `var <= value` justified by `reason` (a `True` SAT literal, or
/// `None` if asserted unconditionally at level 0).
#[derive(Debug, Clone)]
pub struct Bound {
    pub value: DeltaRat,
    pub reason: Option<Lit>,
}

/// Result of checking arithmetic consistency.
#[derive(Debug, Clone)]
pub enum ArithCheck {
    /// All active LRA/LIA constraints are satisfied (and all integer vars have integer values
    /// when `check_integers` is true).
    Consistent,
    /// Active bounds are inconsistent; every literal in `conflict` is currently `False`.
    Conflict { clause: Vec<Lit>, is_gcd: bool },
    /// LRA-consistent, but an integer variable `var` currently holds a non-integer value;
    /// caller should split `(var <= floor) \/ (var >= ceil)`.
    NeedIntBranch { var: ArithVar, floor: BigInt, ceil: BigInt },
    /// LRA-consistent, but an integer tableau row yields a Gomory mixed-integer cut:
    /// `(/\ premises) => (sum_i coeffs[i] * x_i >= rhs)`.
    GomoryCut {
        premises: Vec<Lit>,
        terms: Vec<(ArithVar, BigRat)>,
        rhs: BigRat,
    },
}

#[derive(Debug, Clone)]
struct Row {
    basic: ArithVar,
    /// Sparse non-zero coefficients: `basic = sum (col, coeff) * x_col`.
    terms: Vec<(ArithVar, BigRat)>,
}

impl Row {
    fn get(&self, col: ArithVar) -> Option<&BigRat> {
        self.terms.binary_search_by_key(&col, |&(c, _)| c).ok().map(|i| &self.terms[i].1)
    }

    fn set(&mut self, col: ArithVar, coeff: BigRat) {
        match self.terms.binary_search_by_key(&col, |&(c, _)| c) {
            Ok(i) => {
                if coeff.is_zero() {
                    self.terms.remove(i);
                } else {
                    self.terms[i].1 = coeff;
                }
            }
            Err(i) => {
                if !coeff.is_zero() {
                    self.terms.insert(i, (col, coeff));
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum UndoBound {
    Lower { var: ArithVar, prev: Option<Bound> },
    Upper { var: ArithVar, prev: Option<Bound> },
}

/// Incremental exact Simplex solver for LRA and LIA.
#[derive(Debug, Default)]
pub struct LiaSolver {
    term_to_var: FxHashMap<TermId, ArithVar>,
    var_to_term: Vec<Option<TermId>>,
    /// Original linear expression for slack variables: `slack -> sorted (var, coeff)`.
    slack_defs: FxHashMap<Vec<(ArithVar, BigRat)>, ArithVar>,
    is_int: Vec<bool>,
    is_basic: Vec<bool>,
    row_of_basic: Vec<Option<usize>>,

    /// Tableau rows (one per basic variable).
    rows: Vec<Row>,
    /// For each non-basic variable, the set of row indices containing it.
    col_rows: Vec<FxHashSet<usize>>,

    /// Current delta-rational valuation satisfying the tableau and all non-basic bounds.
    vals: Vec<DeltaRat>,
    lower: Vec<Option<Bound>>,
    upper: Vec<Option<Bound>>,

    /// Backtracking stack for bounds (valuations never need undoing!).
    undo: Vec<UndoBound>,
    checkpoints: Vec<(u32, usize)>,
    pending_conflict: Option<(Vec<Lit>, bool)>,
    /// True whenever a bound has been tightened since the last successful Simplex pass.
    dirty: bool,

    /// Maximum Simplex pivots per check call before bailing out (safety net).
    max_pivots: usize,
}

impl LiaSolver {
    pub fn new() -> Self {
        Self { max_pivots: 20_000, ..Self::default() }
    }

    /// Ensures a problem variable exists for `term`.
    /// Allocates an anonymous fresh arithmetic variable (not backed by a `TermId`).
    pub fn fresh_var(&mut self, is_int: bool) -> ArithVar {
        self.alloc_var(None, is_int, false)
    }

    pub fn ensure_var(&mut self, term: TermId, is_int: bool) -> ArithVar {
        if let Some(&v) = self.term_to_var.get(&term) {
            return v;
        }
        let v = self.alloc_var(Some(term), is_int, false);
        self.term_to_var.insert(term, v);
        v
    }

    #[inline]
    pub fn var_of(&self, term: TermId) -> Option<ArithVar> {
        self.term_to_var.get(&term).copied()
    }

    #[inline]
    pub fn term_of(&self, var: ArithVar) -> Option<TermId> {
        self.var_to_term[var as usize]
    }

    #[inline]
    pub fn is_int_var(&self, var: ArithVar) -> bool {
        self.is_int[var as usize]
    }

    #[inline]
    pub fn num_vars(&self) -> usize {
        self.vals.len()
    }

    /// Returns a variable representing the linear expression `sum (v, c)`.
    /// If the expression is a single variable with coefficient `1`, returns that variable directly;
    /// otherwise creates (or reuses) a slack variable and adds its defining row to the tableau.
    pub fn ensure_linear_expr(&mut self, mut terms: Vec<(ArithVar, BigRat)>) -> ArithVar {
        // Normalize: sort by var, merge duplicates, drop zeros.
        terms.sort_by_key(|&(v, _)| v);
        let mut norm: Vec<(ArithVar, BigRat)> = Vec::with_capacity(terms.len());
        for (v, c) in terms {
            if c.is_zero() {
                continue;
            }
            if let Some(last) = norm.last_mut()
                && last.0 == v
            {
                last.1 = last.1.add_ref(&c);
                if last.1.is_zero() {
                    norm.pop();
                }
            } else {
                norm.push((v, c));
            }
        }
        if norm.len() == 1 && norm[0].1.is_one() {
            return norm[0].0;
        }
        if let Some(&existing) = self.slack_defs.get(&norm) {
            return existing;
        }

        // Slack is integer-valued if all terms are integer vars with integer coefficients.
        let slack_is_int = norm.iter().all(|(v, c)| self.is_int[*v as usize] && c.is_integer());
        let slack = self.alloc_var(None, slack_is_int, true);
        self.slack_defs.insert(norm.clone(), slack);

        // Express `slack = sum c_k * x_k` purely in terms of CURRENT non-basic variables!
        let mut row_map: FxHashMap<ArithVar, BigRat> = FxHashMap::default();
        for &(v, ref coeff) in &norm {
            if self.is_basic[v as usize] {
                let ridx = self.row_of_basic[v as usize].unwrap();
                for &(col, ref rc) in &self.rows[ridx].terms {
                    let prod = coeff.mul_ref(rc);
                    let entry = row_map.entry(col).or_insert(BigRat::ZERO);
                    *entry = entry.add_ref(&prod);
                }
            } else {
                let entry = row_map.entry(v).or_insert(BigRat::ZERO);
                *entry = entry.add_ref(coeff);
            }
        }
        let mut row_terms: Vec<(ArithVar, BigRat)> =
            row_map.into_iter().filter(|(_, c)| !c.is_zero()).collect();
        row_terms.sort_by_key(|&(c, _)| c);

        // Compute initial valuation of `slack` from the current valuation of non-basics.
        let mut val = DeltaRat::ZERO;
        for &(col, ref coeff) in &row_terms {
            val = val.add_ref(&self.vals[col as usize].mul_rat(coeff));
        }
        self.vals[slack as usize] = val;

        let ridx = self.rows.len();
        for &(col, _) in &row_terms {
            self.col_rows[col as usize].insert(ridx);
        }
        self.row_of_basic[slack as usize] = Some(ridx);
        self.rows.push(Row { basic: slack, terms: row_terms });
        slack
    }

    fn alloc_var(&mut self, term: Option<TermId>, is_int: bool, is_basic: bool) -> ArithVar {
        let id = self.vals.len() as ArithVar;
        self.var_to_term.push(term);
        self.is_int.push(is_int);
        self.is_basic.push(is_basic);
        self.row_of_basic.push(None);
        self.col_rows.push(FxHashSet::default());
        self.vals.push(DeltaRat::ZERO);
        self.lower.push(None);
        self.upper.push(None);
        id
    }

    fn ensure_level(&mut self, level: u32) {
        if self.checkpoints.last().is_none_or(|&(l, _)| l < level) {
            self.checkpoints.push((level, self.undo.len()));
        }
    }

    /// Asserts `var >= bound` (or `var > bound` when `strict == true`) at `level`.
    pub fn assert_lower(
        &mut self,
        var: ArithVar,
        bound: BigRat,
        strict: bool,
        reason: Option<Lit>,
        level: u32,
    ) {
        let val = self.tighten_lower(var, bound, strict);
        self.assert_lower_delta(var, val, reason, level);
    }

    /// Asserts `var <= bound` (or `var < bound` when `strict == true`) at `level`.
    pub fn assert_upper(
        &mut self,
        var: ArithVar,
        bound: BigRat,
        strict: bool,
        reason: Option<Lit>,
        level: u32,
    ) {
        let val = self.tighten_upper(var, bound, strict);
        self.assert_upper_delta(var, val, reason, level);
    }

    fn tighten_lower(&self, var: ArithVar, bound: BigRat, strict: bool) -> DeltaRat {
        if self.is_int[var as usize] {
            let int_b = if strict {
                bound.floor().add_ref(&BigInt::ONE)
            } else {
                bound.ceil()
            };
            DeltaRat::from_rat(BigRat::from_bigint(int_b))
        } else if strict {
            DeltaRat::new(bound, BigRat::ONE)
        } else {
            DeltaRat::from_rat(bound)
        }
    }

    fn tighten_upper(&self, var: ArithVar, bound: BigRat, strict: bool) -> DeltaRat {
        if self.is_int[var as usize] {
            let int_b = if strict {
                bound.ceil().sub_ref(&BigInt::ONE)
            } else {
                bound.floor()
            };
            DeltaRat::from_rat(BigRat::from_bigint(int_b))
        } else if strict {
            DeltaRat::new(bound, BigRat::NEG_ONE)
        } else {
            DeltaRat::from_rat(bound)
        }
    }

    fn assert_lower_delta(&mut self, var: ArithVar, val: DeltaRat, reason: Option<Lit>, level: u32) {
        if self.pending_conflict.is_some() {
            return;
        }
        let v = var as usize;
        if let Some(cur) = &self.lower[v]
            && val <= cur.value
        {
            return;
        }
        if let Some(up) = &self.upper[v]
            && val > up.value
        {
            let mut clause = Vec::new();
            if let Some(l) = reason {
                clause.push(l.not());
            }
            if let Some(u) = up.reason {
                clause.push(u.not());
            }
            clause.sort_unstable();
            clause.dedup();
            self.pending_conflict = Some((clause, false));
            return;
        }
        if reason.is_some() || level > 0 {
            self.ensure_level(level);
            let prev = self.lower[v].replace(Bound { value: val.clone(), reason });
            self.undo.push(UndoBound::Lower { var, prev });
        } else {
            self.lower[v] = Some(Bound { value: val.clone(), reason: None });
        }
        if !self.is_basic[v] && self.vals[v] < val {
            self.update_non_basic(var, val);
            self.dirty = true;
        } else if self.is_basic[v] && self.vals[v] < val {
            self.dirty = true;
        }
    }

    fn assert_upper_delta(&mut self, var: ArithVar, val: DeltaRat, reason: Option<Lit>, level: u32) {
        if self.pending_conflict.is_some() {
            return;
        }
        let v = var as usize;
        if let Some(cur) = &self.upper[v]
            && val >= cur.value
        {
            return;
        }
        if let Some(lo) = &self.lower[v]
            && val < lo.value
        {
            let mut clause = Vec::new();
            if let Some(l) = lo.reason {
                clause.push(l.not());
            }
            if let Some(u) = reason {
                clause.push(u.not());
            }
            clause.sort_unstable();
            clause.dedup();
            self.pending_conflict = Some((clause, false));
            return;
        }
        if reason.is_some() || level > 0 {
            self.ensure_level(level);
            let prev = self.upper[v].replace(Bound { value: val.clone(), reason });
            self.undo.push(UndoBound::Upper { var, prev });
        } else {
            self.upper[v] = Some(Bound { value: val.clone(), reason: None });
        }
        if !self.is_basic[v] && self.vals[v] > val {
            self.update_non_basic(var, val);
            self.dirty = true;
        } else if self.is_basic[v] && self.vals[v] > val {
            self.dirty = true;
        }
    }

    /// Undoes all bound assertions strictly above `target_level`.
    pub fn backtrack(&mut self, target_level: u32) {
        self.pending_conflict = None;
        let mut target_len = self.undo.len();
        while let Some(&(lvl, mark)) = self.checkpoints.last() {
            if lvl > target_level {
                target_len = mark;
                self.checkpoints.pop();
            } else {
                break;
            }
        }
        if self.undo.len() > target_len {
            self.dirty = true;
        }
        while self.undo.len() > target_len {
            match self.undo.pop().unwrap() {
                UndoBound::Lower { var, prev } => self.lower[var as usize] = prev,
                UndoBound::Upper { var, prev } => self.upper[var as usize] = prev,
            }
        }
    }

    /// Checks LRA consistency (and optionally LIA integrality + GCD infeasibility).
    pub fn check(&mut self, check_integers: bool) -> Result<ArithCheck, String> {
        self.check_with_budget(check_integers, None)
    }

    /// Checks LRA/LIA consistency while respecting an optional [`crate::native::sat::ResourceBudget`].
    pub fn check_with_budget(
        &mut self,
        check_integers: bool,
        budget: Option<&crate::native::sat::ResourceBudget>,
    ) -> Result<ArithCheck, String> {
        if let Some((clause, is_gcd)) = self.pending_conflict.take() {
            return Ok(ArithCheck::Conflict { clause, is_gcd });
        }

        if !self.dirty && !check_integers {
            return Ok(ArithCheck::Consistent);
        }

        // Phase 1: LRA Simplex with Bland's rule.
        let mut pivots = 0usize;
        while let Some((ridx, violate_lower)) = self.find_violated_basic() {
            let basic = self.rows[ridx].basic;
            let pivot_col = if violate_lower {
                self.find_entering_for_increase(ridx)
            } else {
                self.find_entering_for_decrease(ridx)
            };
            match pivot_col {
                Some(col) => {
                    pivots += 1;
                    if pivots > self.max_pivots {
                        return Err("simplex pivot limit exceeded".to_owned());
                    }
                    if pivots & 7 == 0
                        && let Some(b) = budget
                        && b.is_exhausted(0)
                    {
                        return Err("timeout".to_owned());
                    }
                    let target = if violate_lower {
                        self.lower[basic as usize].as_ref().unwrap().value.clone()
                    } else {
                        self.upper[basic as usize].as_ref().unwrap().value.clone()
                    };
                    self.pivot_and_update(ridx, col, target);
                }
                None => {
                    let clause = self.explain_row_conflict(ridx, violate_lower);
                    return Ok(ArithCheck::Conflict { clause, is_gcd: false });
                }
            }
        }
        self.dirty = false;

        if !check_integers {
            return Ok(ArithCheck::Consistent);
        }

        // Phase 2: GCD infeasibility test on integer tableau rows.
        if let Some(clause) = self.check_gcd_conflicts() {
            return Ok(ArithCheck::Conflict { clause, is_gcd: true });
        }

        // Phase 3: Check exact concrete rational model for integrality of all `Int` variables.
        // First apply Z3-style `patch_int_vars`: move free/slack-compatible non-basic integer
        // variables to repair fractional basic integers or normalize fractional coefficients of
        // non-bound-pinned variables so GCD/Gomory cuts fire immediately instead of drifting.
        if self.patch_int_vars()
            && let Some(clause) = self.check_gcd_conflicts()
        {
            return Ok(ArithCheck::Conflict { clause, is_gcd: true });
        }
        let model = self.compute_concrete_model();
        // Phase 3a: Try Gomory mixed-integer cuts on fractional basic integer variables first!
        // This cuts off fractional solutions in O(1) steps and eliminates infinite branch-and-bound
        // ping-pong on unbounded variables (e.g. `die_harder`).
        if let Some(cut) = self.try_gomory_cut(&model) {
            return Ok(cut);
        }

        // Phase 3b: Fall back to branch-and-bound, preferring bounded original `Int` variables
        // (both lower and upper bounds present) so unbounded variables don't drift to infinity.
        let mut best_branch: Option<(ArithVar, BigInt, BigInt, u8)> = None;
        for (idx, val) in model.iter().enumerate() {
            if self.is_int[idx] && !val.is_integer() {
                let is_orig = self.var_to_term[idx].is_some();
                let is_bounded = self.lower[idx].is_some() && self.upper[idx].is_some();
                let prio = match (is_orig, is_bounded) {
                    (true, true) => 0,
                    (false, true) => 1,
                    (true, false) => 2,
                    (false, false) => 3,
                };
                if best_branch.as_ref().is_none_or(|b| prio < b.3) {
                    best_branch = Some((idx as ArithVar, val.floor(), val.ceil(), prio));
                    if prio == 0 {
                        break;
                    }
                }
            }
        }
        if let Some((var, floor, ceil, _)) = best_branch {
            return Ok(ArithCheck::NeedIntBranch { var, floor, ceil });
        }

        Ok(ArithCheck::Consistent)
    }

    /// Attempts local integer patching and basis normalization for fractional basic `Int` rows:
    /// 1. If a non-basic variable `col` can be shifted by an integer step `d` (within its own
    ///    bounds and all affected basic rows' bounds) to make a fractional basic `Int` integer,
    ///    apply the shift directly.
    /// 2. If a fractional basic `Int` row contains an unbounded non-basic `Int` variable with a
    ///    non-integer coefficient (e.g. `q = (1/4)*x - (1/4)*r` blocking Gomory cuts), pivot `x`
    ///    into the basis so `q` becomes non-basic with integer coefficient `4` and Gomory cuts
    ///    fire immediately.
    fn patch_int_vars(&mut self) -> bool {
        let mut norm_pivots = 0u32;
        for _round in 0..8 {
            let mut progress = false;
            let nrows = self.rows.len();
            for ridx in 0..nrows {
                let b = self.rows[ridx].basic;
                if !self.is_int[b as usize] || !self.vals[b as usize].delta.is_zero() {
                    continue;
                }
                let vb = self.vals[b as usize].real.clone();
                if vb.is_integer() {
                    continue;
                }

                // (1) Try a feasible integer shift of any non-basic `col` in this row to round `b`.
                let mut patched = false;
                let row_terms = self.rows[ridx].terms.clone();
                let targets = [BigRat::from_bigint(vb.floor()), BigRat::from_bigint(vb.ceil())];
                'try_col: for &(col, ref a_j) in &row_terms {
                    if a_j.is_zero() {
                        continue;
                    }
                    let ci = col as usize;
                    if !self.vals[ci].delta.is_zero() {
                        continue;
                    }
                    for target in &targets {
                        let d_col = target.sub_ref(&vb).div_ref(a_j);
                        if d_col.is_zero() || (self.is_int[ci] && !d_col.is_integer()) {
                            continue;
                        }
                        let new_col_val = DeltaRat::from_rat(self.vals[ci].real.add_ref(&d_col));
                        if self.lower[ci].as_ref().is_some_and(|lo| new_col_val < lo.value)
                            || self.upper[ci].as_ref().is_some_and(|up| new_col_val > up.value)
                        {
                            continue;
                        }
                        // Check all basic rows containing `col` stay within bounds and don't break
                        // already-integer basic variables (only accept if net fractional count drops).
                        let mut ok = true;
                        let mut frac_delta = 0i32;
                        for &other_r in &self.col_rows[ci] {
                            let ob = self.rows[other_r].basic as usize;
                            let Some((_, coeff)) =
                                self.rows[other_r].terms.iter().find(|&&(c, _)| c == col)
                            else {
                                continue;
                            };
                            let shift = DeltaRat::from_rat(coeff.mul_ref(&d_col));
                            let new_ob = self.vals[ob].add_ref(&shift);
                            if self.lower[ob].as_ref().is_some_and(|lo| new_ob < lo.value)
                                || self.upper[ob].as_ref().is_some_and(|up| new_ob > up.value)
                            {
                                ok = false;
                                break;
                            }
                            if self.is_int[ob] && self.vals[ob].delta.is_zero() {
                                let was_int = self.vals[ob].real.is_integer();
                                let now_int = new_ob.real.is_integer();
                                if was_int && !now_int {
                                    frac_delta += 1;
                                } else if !was_int && now_int {
                                    frac_delta -= 1;
                                }
                            }
                        }
                        if ok && frac_delta < 0 {
                            self.update_non_basic(col, new_col_val);
                            patched = true;
                            progress = true;
                            break 'try_col;
                        }
                    }
                }
                if patched {
                    continue;
                }

                // (2) If a non-basic unfixed `Int` variable has a fractional coefficient
                //     blocking GCD/Gomory cuts — either (a) strictly interior to its bounds, or
                //     (b) a unit-numerator fraction `±1/d` (`d >= 2`) so pivoting it into the basis
                //     strictly clears its denominator (`col = ±d*b + ...`) and prevents O(N)
                //     Gomory ping-pong between coupled parity rows — pivot it into the basis.
                if norm_pivots < 8 {
                    let candidate = row_terms.iter().find_map(|&(col, ref a_j)| {
                        let ci = col as usize;
                        if self.is_int[ci]
                            && !a_j.is_integer()
                            && self.vals[ci].delta.is_zero()
                            && self.fixed_val(col).is_none()
                        {
                            let vc = &self.vals[ci].real;
                            let at_lo = self.lower[ci]
                                .as_ref()
                                .is_some_and(|lo| lo.value.delta.is_zero() && &lo.value.real == vc);
                            let at_up = self.upper[ci]
                                .as_ref()
                                .is_some_and(|up| up.value.delta.is_zero() && &up.value.real == vc);
                            let unit_num = a_j.num().abs().is_one();
                            if (!at_lo && !at_up) || unit_num {
                                return Some(col);
                            }
                        }
                        None
                    });
                    if let Some(col) = candidate {
                        let cur_b = self.vals[b as usize].clone();
                        self.pivot_and_update(ridx, col, cur_b);
                        norm_pivots += 1;
                        progress = true;
                        break;
                    }
                }
            }
            if !progress {
                break;
            }
        }
        norm_pivots > 0
    }

    /// Attempts to derive a sound Gomory mixed-integer cut from any basic integer row whose
    /// current value is fractional and whose non-trivial non-basic variables sit at exact bounds
    /// (with zero infinitesimals).
    fn try_gomory_cut(&self, model: &[BigRat]) -> Option<ArithCheck> {
        for row in &self.rows {
            let b = row.basic;
            if !self.is_int[b as usize] {
                continue;
            }
            if !self.vals[b as usize].delta.is_zero() {
                continue;
            }
            let vb = &model[b as usize];
            if vb.is_integer() {
                continue;
            }
            let f0 = vb.sub_ref(&BigRat::from_bigint(vb.floor()));
            if !f0.is_pos() || f0 >= BigRat::ONE {
                continue;
            }
            let one_minus_f0 = BigRat::ONE.sub_ref(&f0);

            let mut premises: Vec<Lit> = Vec::new();
            let mut lhs_terms: Vec<(ArithVar, BigRat)> = Vec::new();
            let mut rhs = BigRat::ONE;
            let mut valid = true;

            for &(col, ref a_j) in &row.terms {
                let ci = col as usize;
                // Gomory cut soundness requires EVERY non-basic `Int` variable in the row to
                // currently hold an exact integer value (so `a_j * x_j` only contributes to the
                // fractional part when `a_j` itself is fractional).
                if self.is_int[ci]
                    && (!self.vals[ci].delta.is_zero() || !self.vals[ci].real.is_integer())
                {
                    valid = false;
                    break;
                }
                // Integer non-basic variable with integer coefficient contributes 0 to the cut
                // regardless of whether it is at a bound or free/unbounded!
                if self.is_int[ci] && a_j.is_integer() {
                    continue;
                }
                if !self.vals[ci].delta.is_zero() {
                    valid = false;
                    break;
                }
                let vc = &self.vals[ci].real;
                let at_lower = self.lower[ci]
                    .as_ref()
                    .filter(|lo| lo.value.delta.is_zero() && &lo.value.real == vc);
                let at_upper = self.upper[ci]
                    .as_ref()
                    .filter(|up| up.value.delta.is_zero() && &up.value.real == vc);

                let (is_lower, bound_val, reason) = if let Some(lo) = at_lower {
                    (true, &lo.value.real, lo.reason)
                } else if let Some(up) = at_upper {
                    (false, &up.value.real, up.reason)
                } else {
                    valid = false;
                    break;
                };

                // `d_j = -a_j` for lower-bound slack `s_j = x_j - l_j >= 0`,
                // `d_j = +a_j` for upper-bound slack `s_j = u_j - x_j >= 0`.
                let d_j = if is_lower { a_j.negate() } else { a_j.clone() };
                let c_j = if self.is_int[ci] {
                    let f_j = d_j.sub_ref(&BigRat::from_bigint(d_j.floor()));
                    if f_j.is_zero() {
                        continue;
                    }
                    if f_j <= f0 {
                        f_j.div_ref(&f0)
                    } else {
                        BigRat::ONE.sub_ref(&f_j).div_ref(&one_minus_f0)
                    }
                } else if d_j.is_pos() {
                    d_j.div_ref(&f0)
                } else if d_j.is_neg() {
                    d_j.negate().div_ref(&one_minus_f0)
                } else {
                    continue;
                };

                if c_j.is_zero() {
                    continue;
                }
                if let Some(r) = reason {
                    premises.push(r.not());
                }
                if is_lower {
                    // `+ c_j * (x_j - l_j)` -> `+ c_j * x_j` on LHS, `+ c_j * l_j` on RHS.
                    lhs_terms.push((col, c_j.clone()));
                    rhs = rhs.add_ref(&c_j.mul_ref(bound_val));
                } else {
                    // `+ c_j * (u_j - x_j)` -> `- c_j * x_j` on LHS, `- c_j * u_j` on RHS.
                    lhs_terms.push((col, c_j.negate()));
                    rhs = rhs.sub_ref(&c_j.mul_ref(bound_val));
                }
            }

            if !valid {
                continue;
            }
            premises.sort_unstable();
            premises.dedup();
            if lhs_terms.is_empty() {
                // `0 >= 1` under active bounds -> direct integer conflict!
                return Some(ArithCheck::Conflict { clause: premises, is_gcd: true });
            }
            // Scale by LCM of denominators so coefficients are clean integers, and refuse
            // cuts whose scaled coefficients overflow `i64` (prevents exponential BigInt blowup
            // from iterated cuts on nonlinear tangent planes).
            let mut lcm_den = rhs.den().clone();
            if lcm_den.to_i64().is_none() || lhs_terms.len() > 24 {
                continue;
            }
            let mut overflow = false;
            for (_, c) in &lhs_terms {
                let d = c.den();
                if !d.is_one() {
                    let g = lcm_den.gcd(d);
                    let (q, _) = lcm_den.div_rem(&g);
                    lcm_den = q.mul_ref(d);
                    if lcm_den.to_i64().is_none() {
                        overflow = true;
                        break;
                    }
                }
            }
            if overflow {
                continue;
            }
            let scale = BigRat::from_bigint(lcm_den);
            let scaled_rhs = rhs.mul_ref(&scale);
            if scaled_rhs.num().to_i64().is_none() {
                continue;
            }
            let mut scaled_terms = Vec::with_capacity(lhs_terms.len());
            for (v, c) in lhs_terms {
                let sc = c.mul_ref(&scale);
                if sc.num().to_i64().is_none() {
                    overflow = true;
                    break;
                }
                scaled_terms.push((v, sc));
            }
            if overflow {
                continue;
            }
            return Some(ArithCheck::GomoryCut { premises, terms: scaled_terms, rhs: scaled_rhs });
        }
        None
    }

    /// Computes a concrete rational assignment `BigRat` for every variable by choosing an
    /// infinitesimal `eps > 0` small enough to preserve all strict and non-strict bounds.
    pub fn compute_concrete_model(&self) -> Vec<BigRat> {
        let mut eps = BigRat::ONE;
        let two = BigRat::from_i64(2);

        for (v, val) in self.vals.iter().enumerate() {
            if let Some(lo) = &self.lower[v]
                && val.real > lo.value.real
                && val.delta < lo.value.delta
            {
                // Need val.real + val.delta * eps >= lo.real + lo.delta * eps
                // => eps <= (val.real - lo.real) / (lo.delta - val.delta)
                let num = val.real.sub_ref(&lo.value.real);
                let den = lo.value.delta.sub_ref(&val.delta);
                let cand = num.div_ref(&den).div_ref(&two);
                if cand < eps {
                    eps = cand;
                }
            }
            if let Some(up) = &self.upper[v]
                && val.real < up.value.real
                && val.delta > up.value.delta
            {
                let num = up.value.real.sub_ref(&val.real);
                let den = val.delta.sub_ref(&up.value.delta);
                let cand = num.div_ref(&den).div_ref(&two);
                if cand < eps {
                    eps = cand;
                }
            }
        }

        self.vals.iter().map(|v| v.eval(&eps)).collect()
    }

    /// Checks whether any integer row has a GCD contradiction over fixed variables.
    fn check_gcd_conflicts(&self) -> Option<Vec<Lit>> {
        for row in &self.rows {
            let b = row.basic;
            let b_fixed = self.fixed_val(b);
            if b_fixed.is_none() && !self.is_int[b as usize] {
                continue;
            }
            let mut unfixed_coeffs: Vec<&BigRat> = Vec::new();
            let mut fixed_sum = BigRat::ZERO;
            let mut reasons: Vec<Lit> = Vec::new();
            let mut all_unfixed_int = true;

            if let Some((vb, lo_r, up_r)) = b_fixed {
                // Move `-b` to RHS: `0 - sum_{unfixed} a_j x_j = sum_{fixed} a_j v_j - v_b`
                fixed_sum = fixed_sum.sub_ref(&vb);
                if let Some(l) = lo_r {
                    reasons.push(l.not());
                }
                if let Some(u) = up_r {
                    reasons.push(u.not());
                }
            } else {
                unfixed_coeffs.push(&BigRat::ONE);
            }

            for &(col, ref coeff) in &row.terms {
                if let Some((vc, lo_r, up_r)) = self.fixed_val(col) {
                    fixed_sum = fixed_sum.add_ref(&coeff.mul_ref(&vc));
                    if let Some(l) = lo_r {
                        reasons.push(l.not());
                    }
                    if let Some(u) = up_r {
                        reasons.push(u.not());
                    }
                } else if self.is_int[col as usize] {
                    unfixed_coeffs.push(coeff);
                } else {
                    all_unfixed_int = false;
                    break;
                }
            }

            if !all_unfixed_int || unfixed_coeffs.is_empty() {
                continue;
            }

            // Compute LCM `D` of denominators of all unfixed coefficients.
            let mut lcm_den = BigInt::ONE;
            for c in &unfixed_coeffs {
                let d = c.den();
                if !d.is_one() {
                    let g = lcm_den.gcd(d);
                    let (q, _) = lcm_den.div_rem(&g);
                    lcm_den = q.mul_ref(d);
                }
            }

            // Compute GCD `g` of integer-scaled LHS coefficients `D * c`.
            let mut g = BigInt::ZERO;
            let lcm_rat = BigRat::from_bigint(lcm_den.clone());
            for c in &unfixed_coeffs {
                let scaled = c.mul_ref(&lcm_rat);
                debug_assert!(scaled.is_integer());
                g = g.gcd(scaled.num());
                if g.is_one() {
                    break;
                }
            }

            // RHS must be divisible by `g / D`, i.e., `(D * fixed_sum) / g` must be an integer!
            let test = fixed_sum.mul_ref(&lcm_rat).div_ref(&BigRat::from_bigint(g));
            if !test.is_integer() {
                reasons.sort_unstable();
                reasons.dedup();
                return Some(reasons);
            }
        }
        None
    }

    /// Returns `Some((val, lower_reason, upper_reason))` if `v` is fixed to an exact non-delta rational.
    fn fixed_val(&self, v: ArithVar) -> Option<(BigRat, Option<Lit>, Option<Lit>)> {
        let lo = self.lower[v as usize].as_ref()?;
        let up = self.upper[v as usize].as_ref()?;
        if lo.value == up.value && lo.value.delta.is_zero() {
            Some((lo.value.real.clone(), lo.reason, up.reason))
        } else {
            None
        }
    }

    /// Bland's rule: pick the violated basic variable with the smallest `ArithVar`.
    fn find_violated_basic(&self) -> Option<(usize, bool)> {
        let mut best: Option<(ArithVar, usize, bool)> = None;
        for (ridx, row) in self.rows.iter().enumerate() {
            let b = row.basic;
            let v = &self.vals[b as usize];
            let violated = if let Some(lo) = &self.lower[b as usize]
                && *v < lo.value
            {
                Some(true)
            } else if let Some(up) = &self.upper[b as usize]
                && *v > up.value
            {
                Some(false)
            } else {
                None
            };
            if let Some(is_lower) = violated
                && best.is_none_or(|(best_b, _, _)| b < best_b)
            {
                best = Some((b, ridx, is_lower));
            }
        }
        best.map(|(_, ridx, is_lower)| (ridx, is_lower))
    }

    fn find_entering_for_increase(&self, ridx: usize) -> Option<ArithVar> {
        for &(col, ref coeff) in &self.rows[ridx].terms {
            let v = &self.vals[col as usize];
            if coeff.is_pos() {
                if self.upper[col as usize].as_ref().is_none_or(|u| *v < u.value) {
                    return Some(col);
                }
            } else if self.lower[col as usize].as_ref().is_none_or(|l| *v > l.value) {
                return Some(col);
            }
        }
        None
    }

    fn find_entering_for_decrease(&self, ridx: usize) -> Option<ArithVar> {
        for &(col, ref coeff) in &self.rows[ridx].terms {
            let v = &self.vals[col as usize];
            if coeff.is_pos() {
                if self.lower[col as usize].as_ref().is_none_or(|l| *v > l.value) {
                    return Some(col);
                }
            } else if self.upper[col as usize].as_ref().is_none_or(|u| *v < u.value) {
                return Some(col);
            }
        }
        None
    }

    /// Extracts the minimal conflict explanation from a failed row AND verifies the Farkas
    /// contradiction algebraically so an unsound LRA conflict can never be emitted.
    fn explain_row_conflict(&self, ridx: usize, violate_lower: bool) -> Vec<Lit> {
        let row = &self.rows[ridx];
        let basic = row.basic;
        let mut clause = Vec::new();
        let mut rhs_bound = DeltaRat::ZERO;

        if violate_lower {
            let lo = self.lower[basic as usize].as_ref().expect("violated lower bound must exist");
            if let Some(l) = lo.reason {
                clause.push(l.not());
            }
            for &(col, ref coeff) in &row.terms {
                let b = if coeff.is_pos() {
                    self.upper[col as usize].as_ref().expect("blocking upper bound must exist")
                } else {
                    self.lower[col as usize].as_ref().expect("blocking lower bound must exist")
                };
                rhs_bound = rhs_bound.add_ref(&b.value.mul_rat(coeff));
                if let Some(l) = b.reason {
                    clause.push(l.not());
                }
            }
            // Farkas verification: `lo.value <= x_basic <= rhs_bound`, so `lo.value > rhs_bound`
            // is a complete mathematical certificate of UNSAT!
            assert!(
                lo.value > rhs_bound,
                "internal soundness error: LRA lower conflict failed Farkas check ({} <= {})",
                lo.value,
                rhs_bound
            );
        } else {
            let up = self.upper[basic as usize].as_ref().expect("violated upper bound must exist");
            if let Some(l) = up.reason {
                clause.push(l.not());
            }
            for &(col, ref coeff) in &row.terms {
                let b = if coeff.is_pos() {
                    self.lower[col as usize].as_ref().expect("blocking lower bound must exist")
                } else {
                    self.upper[col as usize].as_ref().expect("blocking upper bound must exist")
                };
                rhs_bound = rhs_bound.add_ref(&b.value.mul_rat(coeff));
                if let Some(l) = b.reason {
                    clause.push(l.not());
                }
            }
            assert!(
                up.value < rhs_bound,
                "internal soundness error: LRA upper conflict failed Farkas check ({} >= {})",
                up.value,
                rhs_bound
            );
        }

        clause.sort_unstable();
        clause.dedup();
        clause
    }

    fn update_non_basic(&mut self, col: ArithVar, new_val: DeltaRat) {
        let diff = new_val.sub_ref(&self.vals[col as usize]);
        self.vals[col as usize] = new_val;
        for &ridx in &self.col_rows[col as usize] {
            let basic = self.rows[ridx].basic;
            let coeff = self.rows[ridx].get(col).expect("col_rows out of sync");
            let delta = diff.mul_rat(coeff);
            self.vals[basic as usize] = self.vals[basic as usize].add_ref(&delta);
        }
    }

    fn pivot_and_update(&mut self, ridx: usize, col: ArithVar, target_val: DeltaRat) {
        let leaving = self.rows[ridx].basic;
        let a_ij = self.rows[ridx].get(col).expect("pivot col must be in row").clone();
        let theta = target_val.sub_ref(&self.vals[leaving as usize]).div_rat(&a_ij);

        // 1. Update valuations of leaving, entering, and all rows referencing `col`.
        self.vals[leaving as usize] = target_val;
        self.vals[col as usize] = self.vals[col as usize].add_ref(&theta);

        let affected: Vec<usize> =
            self.col_rows[col as usize].iter().copied().filter(|&r| r != ridx).collect();
        for &r in &affected {
            let b = self.rows[r].basic;
            let a_rj = self.rows[r].get(col).unwrap();
            let delta = theta.mul_rat(a_rj);
            self.vals[b as usize] = self.vals[b as usize].add_ref(&delta);
        }

        // 2. Rewrite pivot row `ridx`: `col = (1/a_ij) * leaving + sum_{k != col} (-a_ik/a_ij) * k`.
        for &(c, _) in &self.rows[ridx].terms {
            self.col_rows[c as usize].remove(&ridx);
        }
        let inv = a_ij.recip();
        let neg_inv = inv.negate();
        let mut new_terms: Vec<(ArithVar, BigRat)> = Vec::with_capacity(self.rows[ridx].terms.len());
        for (c, coeff) in self.rows[ridx].terms.drain(..) {
            if c != col {
                new_terms.push((c, coeff.mul_ref(&neg_inv)));
            }
        }
        new_terms.push((leaving, inv));
        new_terms.sort_by_key(|&(c, _)| c);
        for &(c, _) in &new_terms {
            self.col_rows[c as usize].insert(ridx);
        }
        self.rows[ridx].basic = col;
        self.rows[ridx].terms = new_terms.clone();

        self.is_basic[leaving as usize] = false;
        self.row_of_basic[leaving as usize] = None;
        self.is_basic[col as usize] = true;
        self.row_of_basic[col as usize] = Some(ridx);

        // 3. Substitute `col` out of every other row `r` in `affected`.
        for r in affected {
            let a_rj = self.rows[r].get(col).unwrap().clone();
            self.rows[r].set(col, BigRat::ZERO);
            self.col_rows[col as usize].remove(&r);
            for &(c, ref nc) in &new_terms {
                let delta = a_rj.mul_ref(nc);
                let prev = self.rows[r].get(c).cloned().unwrap_or(BigRat::ZERO);
                let next = prev.add_ref(&delta);
                if next.is_zero() {
                    self.rows[r].set(c, BigRat::ZERO);
                    self.col_rows[c as usize].remove(&r);
                } else {
                    self.rows[r].set(c, next);
                    self.col_rows[c as usize].insert(r);
                }
            }
        }

        #[cfg(debug_assertions)]
        if self.rows.len() <= 8 {
            self.debug_verify_tableau();
        }
    }

    #[cfg(debug_assertions)]
    fn debug_verify_tableau(&self) {
        for row in &self.rows {
            let mut sum = DeltaRat::ZERO;
            for &(c, ref coeff) in &row.terms {
                debug_assert!(!self.is_basic[c as usize], "basic var {c} in row RHS");
                sum = sum.add_ref(&self.vals[c as usize].mul_rat(coeff));
            }
            debug_assert_eq!(
                self.vals[row.basic as usize], sum,
                "tableau invariant violated for basic var {}",
                row.basic
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::ast::TermArena;

    #[test]
    fn lra_strict_inequalities_and_farkas_conflict() {
        let mut arena = TermArena::new();
        let x = arena.mk_var("x".to_owned(), arena.real_sort);
        let y = arena.mk_var("y".to_owned(), arena.real_sort);

        let mut lia = LiaSolver::new();
        let vx = lia.ensure_var(x, false);
        let vy = lia.ensure_var(y, false);
        // s = x + y
        let s = lia.ensure_linear_expr(vec![(vx, BigRat::ONE), (vy, BigRat::ONE)]);

        // Level 1: x > 1, y > 1, x + y <= 2  --> UNSAT (Farkas-verified!)
        let l0 = Lit::pos(0);
        let l1 = Lit::pos(1);
        let l2 = Lit::pos(2);
        lia.assert_lower(vx, BigRat::from_i64(1), true, Some(l0), 1);
        lia.assert_lower(vy, BigRat::from_i64(1), true, Some(l1), 1);
        lia.assert_upper(s, BigRat::from_i64(2), false, Some(l2), 1);

        let res = lia.check(false).unwrap();
        let ArithCheck::Conflict { clause, .. } = res else {
            panic!("expected LRA conflict, got {res:?}");
        };
        assert_eq!(clause, vec![l0.not(), l1.not(), l2.not()]);

        // Backtrack to level 0, assert x > 1, y > 1, x + y < 2.1 --> SAT with exact model!
        lia.backtrack(0);
        lia.assert_lower(vx, BigRat::from_i64(1), true, Some(l0), 1);
        lia.assert_lower(vy, BigRat::from_i64(1), true, Some(l1), 1);
        lia.assert_upper(s, BigRat::from_frac_i64(21, 10), true, Some(l2), 1);
        assert!(matches!(lia.check(false).unwrap(), ArithCheck::Consistent));
        let model = lia.compute_concrete_model();
        assert!(model[vx as usize] > BigRat::from_i64(1));
        assert!(model[vy as usize] > BigRat::from_i64(1));
        assert!(
            model[vx as usize].add_ref(&model[vy as usize]) < BigRat::from_frac_i64(21, 10)
        );
    }

    #[test]
    fn lia_gcd_refutes_2x_plus_2y_eq_1_immediately() {
        let mut arena = TermArena::new();
        let x = arena.mk_var("x".to_owned(), arena.int_sort);
        let y = arena.mk_var("y".to_owned(), arena.int_sort);

        let mut lia = LiaSolver::new();
        let vx = lia.ensure_var(x, true);
        let vy = lia.ensure_var(y, true);
        let s = lia.ensure_linear_expr(vec![(vx, BigRat::from_i64(2)), (vy, BigRat::from_i64(2))]);

        let l0 = Lit::pos(0);
        lia.assert_lower(s, BigRat::ONE, false, Some(l0), 1);
        lia.assert_upper(s, BigRat::ONE, false, Some(l0), 1);

        // LRA is consistent (e.g. x = 1/2, y = 0), but LIA refutes via GCD!
        assert!(matches!(lia.check(false).unwrap(), ArithCheck::Consistent));
        let res = lia.check(true).unwrap();
        let ArithCheck::Conflict { clause, is_gcd } = res else {
            panic!("expected GCD conflict, got {res:?}");
        };
        assert!(is_gcd);
        assert_eq!(clause, vec![l0.not()]);
    }

    #[test]
    fn lia_requests_branch_and_bound_on_fractional_solution() {
        let mut arena = TermArena::new();
        let x = arena.mk_var("x".to_owned(), arena.int_sort);
        let mut lia = LiaSolver::new();
        let vx = lia.ensure_var(x, true);
        let two_x = lia.ensure_linear_expr(vec![(vx, BigRat::from_i64(2))]);
        // 2x >= 1 and 2x <= 1 -> x = 1/2 (refuted by GCD or branch)
        let three_x = lia.ensure_linear_expr(vec![(vx, BigRat::from_i64(3))]);
        let l0 = Lit::pos(0);
        let l1 = Lit::pos(1);
        // 3x >= 1 and 3x <= 2 -> x in [1/3, 2/3], LRA consistent, LIA needs branch (0, 1)!
        lia.assert_lower(three_x, BigRat::ONE, false, Some(l0), 1);
        lia.assert_upper(three_x, BigRat::from_i64(2), false, Some(l1), 1);
        let _ = two_x;

        let res = lia.check(true).unwrap();
        match res {
            ArithCheck::GomoryCut { premises, terms, rhs } => {
                // `3x >= 1` (`l0`) implies `3x >= 3` for integer `x`!
                assert_eq!(premises, vec![l0.not()]);
                assert_eq!(terms, vec![(three_x, BigRat::ONE)]);
                assert_eq!(rhs, BigRat::from_i64(3));
            }
            ArithCheck::NeedIntBranch { var, floor, ceil } => {
                assert_eq!(var, vx);
                assert_eq!(floor, BigInt::ZERO);
                assert_eq!(ceil, BigInt::ONE);
            }
            other => panic!("expected GomoryCut or NeedIntBranch, got {other:?}"),
        }
    }
}
