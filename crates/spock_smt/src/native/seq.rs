//! Theory solver for SMT-LIB2 Sequences (`Seq<E>`) and Strings (`String`).
//!
//! Models `String` as `Seq<Int>` over Unicode scalar values (`0..=0x2FFFF`, SMT-LIB 2.6).
//! Emits universally valid structural axioms on term registration plus exact finite-length
//! model-driven refinement lemmas (concat/extract indexing, extensionality, character-range
//! regexes, `str.contains`, and lexicographical `str.<`).

use rustc_hash::{FxHashMap, FxHashSet};

use crate::native::ast::{Sort, SortId, Term, TermArena, TermId};
use crate::native::euf::EufSolver;
use crate::native::model::{Model, ModelVal};
use crate::native::rational::BigInt;

/// Maximum concrete sequence length unfolded during model-driven refinement.
pub const MAX_SEQ_MODEL_LEN: usize = 32;

/// SMT-LIB 2.6 maximum Unicode codepoint accepted by `str.from_code` (`0x2FFFF` = 196607).
pub const SMT_MAX_CODEPOINT: i64 = 196_607;

type CharRangeEntry = (TermId, TermId, Vec<(u32, u32)>);

#[derive(Debug, Default)]
pub struct SeqTheory {
    /// All registered sequence/string terms grouped by sort.
    pub seq_terms: FxHashMap<SortId, Vec<TermId>>,
    seq_term_set: FxHashSet<TermId>,
    /// Distinct string literals seen (for pairwise disequality).
    str_consts: Vec<TermId>,
    /// Registered `SeqConcat(a, b)` terms.
    concats: Vec<(TermId, TermId, TermId)>,
    /// Registered `SeqExtract(s, off, len)` terms.
    extracts: Vec<(TermId, TermId, TermId, TermId)>,
    /// Registered `SeqNth(s, i)` terms.
    nths: Vec<(TermId, TermId, TermId)>,
    /// Registered `StrInCharRanges` predicates.
    char_ranges: Vec<CharRangeEntry>,
    /// Registered `StrContains(s, t)` predicates.
    contains: Vec<(TermId, TermId, TermId)>,
    /// Registered `StrLt(a, b)` predicates.
    str_lts: Vec<(TermId, TermId, TermId)>,
    /// Dedup set for already-emitted lemmas.
    emitted: FxHashSet<TermId>,
    /// Already registered terms (to avoid re-emitting registration axioms).
    registered: FxHashSet<TermId>,
    /// Observed `(concat_or_extract, idx)` pairs already axiomatized.
    propagated_nth: FxHashSet<(TermId, TermId)>,
}

impl SeqTheory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_seq_terms(&self) -> bool {
        !self.seq_term_set.is_empty()
            || !self.char_ranges.is_empty()
            || !self.contains.is_empty()
            || !self.str_lts.is_empty()
    }

    /// Registers a term with the sequence/string theory and returns any immediate universally
    /// valid structural axioms to assert into the combined solver.
    pub fn register_term(&mut self, tid: TermId, arena: &mut TermArena) -> Vec<TermId> {
        if !self.registered.insert(tid) {
            return Vec::new();
        }
        let mut axioms = Vec::new();
        let sort = arena.term_sort(tid);
        let is_seq_sort = matches!(arena.sort(sort), Sort::Seq(_) | Sort::String);

        if is_seq_sort && self.seq_term_set.insert(tid) {
            self.seq_terms.entry(sort).or_default().push(tid);
            // Every sequence has non-negative length: `0 <= seq.len(tid)`.
            let len_t = arena.mk_seq_len(tid);
            let zero = arena.mk_int(BigInt::ZERO);
            let ge0 = arena.intern_term(Term::Le(zero, len_t), arena.bool_sort);
            self.push_axiom(ge0, &mut axioms);
            // Length 0 implies equality with the empty sequence of this sort.
            let empty = arena.mk_seq_empty(sort);
            if empty != tid {
                let len0 = arena.mk_eq(len_t, zero);
                let eq_empty = arena.mk_eq(tid, empty);
                let imp = arena.mk_implies(len0, eq_empty);
                self.push_axiom(imp, &mut axioms);
            }
        }

        let term = arena.term(tid).clone();
        match term {
            Term::SeqEmpty(_) => {
                let len_t = arena.mk_seq_len(tid);
                let zero = arena.mk_int(BigInt::ZERO);
                let eq = arena.mk_eq(len_t, zero);
                self.push_axiom(eq, &mut axioms);
            }
            Term::StrConst(s) => {
                let chars: Vec<u32> = s.chars().map(|c| c as u32).collect();
                let len_t = arena.mk_seq_len(tid);
                let k = arena.mk_int(BigInt::from_i64(chars.len() as i64));
                let eq_len = arena.mk_eq(len_t, k);
                self.push_axiom(eq_len, &mut axioms);
                for (i, &cp) in chars.iter().enumerate() {
                    let idx = arena.mk_int(BigInt::from_i64(i as i64));
                    let nth = arena.mk_seq_nth(tid, idx);
                    let val = arena.mk_int(BigInt::from_i64(i64::from(cp)));
                    let eq = arena.mk_eq(nth, val);
                    self.push_axiom(eq, &mut axioms);
                }
                // Distinct string literals are provably disequal.
                let prev_strs = self.str_consts.clone();
                for other in prev_strs {
                    if other != tid {
                        let eq = arena.mk_eq(tid, other);
                        let neq = arena.mk_not(eq);
                        self.push_axiom(neq, &mut axioms);
                    }
                }
                self.str_consts.push(tid);
            }
            Term::SeqUnit(elem, _) => {
                let len_t = arena.mk_seq_len(tid);
                let one = arena.mk_int(BigInt::ONE);
                let eq_len = arena.mk_eq(len_t, one);
                self.push_axiom(eq_len, &mut axioms);
                let zero = arena.mk_int(BigInt::ZERO);
                let nth0 = arena.mk_seq_nth(tid, zero);
                let eq_el = arena.mk_eq(nth0, elem);
                self.push_axiom(eq_el, &mut axioms);
            }
            Term::SeqConcat(a, b) => {
                self.concats.push((tid, a, b));
                let len_c = arena.mk_seq_len(tid);
                let len_a = arena.mk_seq_len(a);
                let len_b = arena.mk_seq_len(b);
                let sum = arena.intern_term(Term::Add(vec![len_a, len_b]), arena.int_sort);
                let eq_len = arena.mk_eq(len_c, sum);
                self.push_axiom(eq_len, &mut axioms);
                // Empty-side identity laws.
                let zero = arena.mk_int(BigInt::ZERO);
                let a_empty = arena.mk_eq(len_a, zero);
                let c_eq_b = arena.mk_eq(tid, b);
                let imp_b = arena.mk_implies(a_empty, c_eq_b);
                self.push_axiom(imp_b, &mut axioms);
                let b_empty = arena.mk_eq(len_b, zero);
                let c_eq_a = arena.mk_eq(tid, a);
                let imp_a = arena.mk_implies(b_empty, c_eq_a);
                self.push_axiom(imp_a, &mut axioms);
                // Propagate any already-seen `nth` on `tid` or `a` or `b`.
                let existing_nths = self.nths.clone();
                for (_, s, idx) in existing_nths {
                    if s == tid {
                        self.emit_concat_nth_axiom(tid, a, b, idx, arena, &mut axioms);
                    }
                }
            }
            Term::SeqExtract(s, off, n) => {
                self.extracts.push((tid, s, off, n));
                let len_e = arena.mk_seq_len(tid);
                let len_s = arena.mk_seq_len(s);
                let zero = arena.mk_int(BigInt::ZERO);
                let off_ge0 = arena.intern_term(Term::Le(zero, off), arena.bool_sort);
                let off_lt = arena.intern_term(Term::Lt(off, len_s), arena.bool_sort);
                let n_gt0 = arena.intern_term(Term::Lt(zero, n), arena.bool_sort);
                let valid = arena.mk_and(vec![off_ge0, off_lt, n_gt0]);
                let rem = arena.intern_term(Term::Sub(vec![len_s, off]), arena.int_sort);
                let fits = arena.intern_term(Term::Le(n, rem), arena.bool_sort);
                let valid_len = arena.mk_ite(fits, n, rem);
                let expected_len = arena.mk_ite(valid, valid_len, zero);
                let eq_len = arena.mk_eq(len_e, expected_len);
                self.push_axiom(eq_len, &mut axioms);
                // Full-slice identity: `(off == 0 /\ len(e) == len(s)) => e == s`.
                let off0 = arena.mk_eq(off, zero);
                let same_len = arena.mk_eq(len_e, len_s);
                let full_cond = arena.mk_and(vec![off0, same_len]);
                let eq_s = arena.mk_eq(tid, s);
                let imp_full = arena.mk_implies(full_cond, eq_s);
                self.push_axiom(imp_full, &mut axioms);
            }
            Term::SeqNth(s, idx) => {
                self.nths.push((tid, s, idx));
                let concats = self.concats.clone();
                for (c, a, b) in concats {
                    if c == s {
                        self.emit_concat_nth_axiom(c, a, b, idx, arena, &mut axioms);
                    }
                }
                let extracts = self.extracts.clone();
                for (e, base, off, _n) in extracts {
                    if e == s {
                        self.emit_extract_nth_axiom(e, base, off, idx, arena, &mut axioms);
                    }
                }
                let ranges_list = self.char_ranges.clone();
                for (pred, str_t, ranges) in ranges_list {
                    if str_t == s {
                        self.emit_char_range_at(pred, str_t, &ranges, idx, arena, &mut axioms);
                    }
                }
            }
            Term::StrFromCode(c) => {
                let zero = arena.mk_int(BigInt::ZERO);
                let one = arena.mk_int(BigInt::ONE);
                let max_cp = arena.mk_int(BigInt::from_i64(SMT_MAX_CODEPOINT));
                let c_ge0 = arena.intern_term(Term::Le(zero, c), arena.bool_sort);
                let c_le = arena.intern_term(Term::Le(c, max_cp), arena.bool_sort);
                let valid = arena.mk_and(vec![c_ge0, c_le]);
                let len_t = arena.mk_seq_len(tid);
                let expected_len = arena.mk_ite(valid, one, zero);
                let eq_len = arena.mk_eq(len_t, expected_len);
                self.push_axiom(eq_len, &mut axioms);
                let nth0 = arena.mk_seq_nth(tid, zero);
                let eq_c = arena.mk_eq(nth0, c);
                let imp = arena.mk_implies(valid, eq_c);
                self.push_axiom(imp, &mut axioms);
            }
            Term::StrToCode(s) => {
                let zero = arena.mk_int(BigInt::ZERO);
                let one = arena.mk_int(BigInt::ONE);
                let neg1 = arena.mk_int(BigInt::from_i64(-1));
                // Fast path for `(str.to_code (str.at base idx))` = `StrToCode(SeqExtract(base, idx, 1))`.
                if let Term::SeqExtract(base, idx, n) = arena.term(s).clone()
                    && matches!(arena.term(n), Term::IntConst(v) if *v == BigInt::ONE)
                {
                    let len_b = arena.mk_seq_len(base);
                    let ge0 = arena.intern_term(Term::Le(zero, idx), arena.bool_sort);
                    let lt = arena.intern_term(Term::Lt(idx, len_b), arena.bool_sort);
                    let in_bounds = arena.mk_and(vec![ge0, lt]);
                    let nth = arena.mk_seq_nth(base, idx);
                    let expected = arena.mk_ite(in_bounds, nth, neg1);
                    let eq = arena.mk_eq(tid, expected);
                    self.push_axiom(eq, &mut axioms);
                } else {
                    let len_s = arena.mk_seq_len(s);
                    let is_len1 = arena.mk_eq(len_s, one);
                    let nth0 = arena.mk_seq_nth(s, zero);
                    let expected = arena.mk_ite(is_len1, nth0, neg1);
                    let eq = arena.mk_eq(tid, expected);
                    self.push_axiom(eq, &mut axioms);
                }
            }
            Term::StrPrefixOf(p, s) => {
                let zero = arena.mk_int(BigInt::ZERO);
                let len_p = arena.mk_seq_len(p);
                let len_s = arena.mk_seq_len(s);
                let len_le = arena.intern_term(Term::Le(len_p, len_s), arena.bool_sort);
                let pref = arena.mk_seq_extract(s, zero, len_p);
                let eq_pref = arena.mk_eq(p, pref);
                let rhs = arena.mk_and(vec![len_le, eq_pref]);
                let iff = arena.mk_eq(tid, rhs);
                self.push_axiom(iff, &mut axioms);
            }
            Term::StrSuffixOf(p, s) => {
                let len_p = arena.mk_seq_len(p);
                let len_s = arena.mk_seq_len(s);
                let len_le = arena.intern_term(Term::Le(len_p, len_s), arena.bool_sort);
                let off = arena.intern_term(Term::Sub(vec![len_s, len_p]), arena.int_sort);
                let suff = arena.mk_seq_extract(s, off, len_p);
                let eq_suff = arena.mk_eq(p, suff);
                let rhs = arena.mk_and(vec![len_le, eq_suff]);
                let iff = arena.mk_eq(tid, rhs);
                self.push_axiom(iff, &mut axioms);
            }
            Term::StrContains(s, t) => {
                self.contains.push((tid, s, t));
                // Necessary condition: `str.contains(s, t) => len(t) <= len(s)`.
                let len_s = arena.mk_seq_len(s);
                let len_t = arena.mk_seq_len(t);
                let len_le = arena.intern_term(Term::Le(len_t, len_s), arena.bool_sort);
                let imp1 = arena.mk_implies(tid, len_le);
                self.push_axiom(imp1, &mut axioms);
                // Empty string is always contained: `len(t) == 0 => str.contains(s, t)`.
                let zero = arena.mk_int(BigInt::ZERO);
                let t_empty = arena.mk_eq(len_t, zero);
                let imp2 = arena.mk_implies(t_empty, tid);
                self.push_axiom(imp2, &mut axioms);
                // Equal strings always contain each other: `s == t => str.contains(s, t)`.
                let eq_st = arena.mk_eq(s, t);
                let imp3 = arena.mk_implies(eq_st, tid);
                self.push_axiom(imp3, &mut axioms);
            }
            Term::StrLt(a, b) => {
                self.str_lts.push((tid, a, b));
                let zero = arena.mk_int(BigInt::ZERO);
                let len_a = arena.mk_seq_len(a);
                let len_b = arena.mk_seq_len(b);
                // Irreflexivity: `a == b => !str.<(a, b)`
                let eq_ab = arena.mk_eq(a, b);
                let not_lt = arena.mk_not(tid);
                let irrefl = arena.mk_implies(eq_ab, not_lt);
                self.push_axiom(irrefl, &mut axioms);
                // `len(b) == 0 => !str.<(a, b)`
                let b_empty = arena.mk_eq(len_b, zero);
                let not_lt_empty = arena.mk_implies(b_empty, not_lt);
                self.push_axiom(not_lt_empty, &mut axioms);
                // `(len(a) == 0 /\ len(b) > 0) => str.<(a, b)`
                let a_empty = arena.mk_eq(len_a, zero);
                let b_pos = arena.intern_term(Term::Lt(zero, len_b), arena.bool_sort);
                let empty_lt = arena.mk_and(vec![a_empty, b_pos]);
                let imp_empty_lt = arena.mk_implies(empty_lt, tid);
                self.push_axiom(imp_empty_lt, &mut axioms);
            }
            Term::StrLe(a, b) => {
                let eq_ab = arena.mk_eq(a, b);
                let lt_ab = arena.intern_term(Term::StrLt(a, b), arena.bool_sort);
                let rhs = arena.mk_or(vec![eq_ab, lt_ab]);
                let iff = arena.mk_eq(tid, rhs);
                self.push_axiom(iff, &mut axioms);
            }
            Term::StrInCharRanges { str_term, ranges } => {
                self.char_ranges.push((tid, str_term, ranges.clone()));
                // Empty string always matches `(re.* ...)`.
                let zero = arena.mk_int(BigInt::ZERO);
                let len_s = arena.mk_seq_len(str_term);
                let s_empty = arena.mk_eq(len_s, zero);
                let imp_empty = arena.mk_implies(s_empty, tid);
                self.push_axiom(imp_empty, &mut axioms);
                // Propagate to any already-registered `nth(str_term, idx)`.
                let existing_nths = self.nths.clone();
                for (_, s, idx) in existing_nths {
                    if s == str_term {
                        self.emit_char_range_at(tid, str_term, &ranges, idx, arena, &mut axioms);
                    }
                }
            }
            _ => {}
        }

        axioms
    }

    fn push_axiom(&mut self, axiom: TermId, out: &mut Vec<TermId>) {
        if self.emitted.insert(axiom) {
            out.push(axiom);
        }
    }

    fn emit_concat_nth_axiom(
        &mut self,
        c: TermId,
        a: TermId,
        b: TermId,
        idx: TermId,
        arena: &mut TermArena,
        out: &mut Vec<TermId>,
    ) {
        if !self.propagated_nth.insert((c, idx)) {
            return;
        }
        let zero = arena.mk_int(BigInt::ZERO);
        let len_a = arena.mk_seq_len(a);
        let len_c = arena.mk_seq_len(c);
        let nth_c = arena.mk_seq_nth(c, idx);

        // `(0 <= idx /\ idx < len(a)) => nth(c, idx) == nth(a, idx)`
        let ge0 = arena.intern_term(Term::Le(zero, idx), arena.bool_sort);
        let lt_a = arena.intern_term(Term::Lt(idx, len_a), arena.bool_sort);
        let in_a = arena.mk_and(vec![ge0, lt_a]);
        let nth_a = arena.mk_seq_nth(a, idx);
        let eq_a = arena.mk_eq(nth_c, nth_a);
        let imp_a = arena.mk_implies(in_a, eq_a);
        self.push_axiom(imp_a, out);

        // `(len(a) <= idx /\ idx < len(c)) => nth(c, idx) == nth(b, idx - len(a))`
        let ge_a = arena.intern_term(Term::Le(len_a, idx), arena.bool_sort);
        let lt_c = arena.intern_term(Term::Lt(idx, len_c), arena.bool_sort);
        let in_b = arena.mk_and(vec![ge_a, lt_c]);
        let shifted = arena.intern_term(Term::Sub(vec![idx, len_a]), arena.int_sort);
        let nth_b = arena.mk_seq_nth(b, shifted);
        let eq_b = arena.mk_eq(nth_c, nth_b);
        let imp_b = arena.mk_implies(in_b, eq_b);
        self.push_axiom(imp_b, out);
    }

    fn emit_extract_nth_axiom(
        &mut self,
        e: TermId,
        base: TermId,
        off: TermId,
        idx: TermId,
        arena: &mut TermArena,
        out: &mut Vec<TermId>,
    ) {
        if !self.propagated_nth.insert((e, idx)) {
            return;
        }
        let zero = arena.mk_int(BigInt::ZERO);
        let len_e = arena.mk_seq_len(e);
        let ge0 = arena.intern_term(Term::Le(zero, idx), arena.bool_sort);
        let lt_e = arena.intern_term(Term::Lt(idx, len_e), arena.bool_sort);
        let in_e = arena.mk_and(vec![ge0, lt_e]);
        let nth_e = arena.mk_seq_nth(e, idx);
        let base_idx = arena.intern_term(Term::Add(vec![off, idx]), arena.int_sort);
        let nth_base = arena.mk_seq_nth(base, base_idx);
        let eq = arena.mk_eq(nth_e, nth_base);
        let imp = arena.mk_implies(in_e, eq);
        self.push_axiom(imp, out);
    }

    fn emit_char_range_at(
        &mut self,
        pred: TermId,
        str_t: TermId,
        ranges: &[(u32, u32)],
        idx: TermId,
        arena: &mut TermArena,
        out: &mut Vec<TermId>,
    ) {
        let zero = arena.mk_int(BigInt::ZERO);
        let len_s = arena.mk_seq_len(str_t);
        let ge0 = arena.intern_term(Term::Le(zero, idx), arena.bool_sort);
        let lt = arena.intern_term(Term::Lt(idx, len_s), arena.bool_sort);
        let guard = arena.mk_and(vec![pred, ge0, lt]);
        let nth = arena.mk_seq_nth(str_t, idx);
        let in_range = build_in_char_ranges(nth, ranges, arena);
        let imp = arena.mk_implies(guard, in_range);
        self.push_axiom(imp, out);
    }

    /// Model-driven refinement: inspects the concrete candidate `model` (built from EUF + LIA)
    /// and emits universally valid finite-length refinement lemmas for any sequence/string
    /// inconsistency (concat, extract, extensionality, char-range regex, `str.contains`, `str.<`).
    ///
    /// Returns `(lemmas, hit_length_cap)`: if `lemmas` is empty and `!hit_length_cap`, every
    /// sequence/string constraint is concretely consistent with `model`.
    pub fn refine_from_model(
        &mut self,
        arena: &mut TermArena,
        euf: &EufSolver,
        model: &Model,
    ) -> (Vec<TermId>, bool) {
        let mut lemmas = Vec::new();
        let mut hit_cap = false;

        // 1. Collect concrete lengths and elements for all registered sequence/string terms.
        let mut lengths: FxHashMap<TermId, usize> = FxHashMap::default();
        let mut elems: FxHashMap<TermId, Vec<ModelVal>> = FxHashMap::default();

        let seq_terms_snapshot: Vec<(SortId, Vec<TermId>)> =
            self.seq_terms.iter().map(|(&s, ts)| (s, ts.clone())).collect();
        for (sort, terms) in &seq_terms_snapshot {
            let sort = *sort;
            let elem_sort = arena.seq_elem_sort(sort).unwrap_or(arena.int_sort);
            for &s in terms {
                let len_t = arena.mk_seq_len(s);
                let len_i64 = match model.eval(arena, len_t) {
                    ModelVal::Int(n) => n.to_i64(),
                    _ => Some(0),
                };
                let Some(l) = len_i64 else {
                    hit_cap = true;
                    continue;
                };
                if l < 0 {
                    // Should already be prevented by `0 <= len(s)`, but re-assert just in case.
                    let zero = arena.mk_int(BigInt::ZERO);
                    let ge0 = arena.intern_term(Term::Le(zero, len_t), arena.bool_sort);
                    self.push_axiom(ge0, &mut lemmas);
                    continue;
                }
                let l_usize = l as usize;
                if l_usize > MAX_SEQ_MODEL_LEN {
                    hit_cap = true;
                    continue;
                }
                lengths.insert(s, l_usize);
                let vs = match model.term_vals.get(&s).cloned() {
                    Some(ModelVal::Str(st)) => st
                        .chars()
                        .map(|c| ModelVal::Int(BigInt::from_i64(i64::from(c as u32))))
                        .collect(),
                    Some(ModelVal::Seq(_, mut v)) => {
                        v.resize(
                            l_usize,
                            crate::native::model::default_val_for_sort(arena, elem_sort),
                        );
                        v
                    }
                    _ => {
                        let mut v = Vec::with_capacity(l_usize);
                        for i in 0..l_usize {
                            let idx_t = arena.mk_int(BigInt::from_i64(i as i64));
                            let nth_t = arena.mk_seq_nth(s, idx_t);
                            v.push(model.eval(arena, nth_t));
                        }
                        v
                    }
                };
                elems.insert(s, vs);
            }
        }

        // 2. Check `SeqConcat(a, b)` pointwise against concrete elements.
        let concats = self.concats.clone();
        for (c, a, b) in concats {
            let (Some(&la), Some(&lb)) = (lengths.get(&a), lengths.get(&b)) else {
                continue;
            };
            let Some(vc) = elems.get(&c) else { continue };
            let Some(va) = elems.get(&a) else { continue };
            let Some(vb) = elems.get(&b) else { continue };
            if vc.len() != la + lb {
                continue;
            }
            for i in 0..la {
                if !model.val_eq(arena, &vc[i], &va[i]) {
                    let idx_t = arena.mk_int(BigInt::from_i64(i as i64));
                    self.emit_concat_nth_axiom(c, a, b, idx_t, arena, &mut lemmas);
                }
            }
            for j in 0..lb {
                if !model.val_eq(arena, &vc[la + j], &vb[j]) {
                    // Use concrete index `la + j` directly on `c`, AND guard by `len(a) == la`
                    // so `nth(b, j)` uses constant `j`!
                    let c_idx = arena.mk_int(BigInt::from_i64((la + j) as i64));
                    let b_idx = arena.mk_int(BigInt::from_i64(j as i64));
                    let len_a = arena.mk_seq_len(a);
                    let len_b = arena.mk_seq_len(b);
                    let la_t = arena.mk_int(BigInt::from_i64(la as i64));
                    let eq_la = arena.mk_eq(len_a, la_t);
                    let j_lt_b = arena.intern_term(Term::Lt(b_idx, len_b), arena.bool_sort);
                    let guard = arena.mk_and(vec![eq_la, j_lt_b]);
                    let nth_c = arena.mk_seq_nth(c, c_idx);
                    let nth_b = arena.mk_seq_nth(b, b_idx);
                    let eq = arena.mk_eq(nth_c, nth_b);
                    let imp = arena.mk_implies(guard, eq);
                    self.push_axiom(imp, &mut lemmas);
                }
            }
        }

        // 3. Check `SeqExtract(s, off, n)` pointwise against concrete elements.
        let extracts = self.extracts.clone();
        for (e, s, off, _n) in extracts {
            let Some(&le) = lengths.get(&e) else { continue };
            let Some(ve) = elems.get(&e) else { continue };
            let Some(vs) = elems.get(&s) else { continue };
            let ModelVal::Int(off_bi) = model.eval(arena, off) else {
                continue;
            };
            let Some(off_i) = off_bi.to_i64() else {
                continue;
            };
            if off_i < 0 {
                continue;
            }
            let off_u = off_i as usize;
            for i in 0..le {
                if off_u + i < vs.len() && !model.val_eq(arena, &ve[i], &vs[off_u + i]) {
                    let i_t = arena.mk_int(BigInt::from_i64(i as i64));
                    let s_idx = arena.mk_int(BigInt::from_i64((off_u + i) as i64));
                    let off_const = arena.mk_int(BigInt::from_i64(off_i));
                    let eq_off = arena.mk_eq(off, off_const);
                    let len_e = arena.mk_seq_len(e);
                    let i_lt_e = arena.intern_term(Term::Lt(i_t, len_e), arena.bool_sort);
                    let guard = arena.mk_and(vec![eq_off, i_lt_e]);
                    let nth_e = arena.mk_seq_nth(e, i_t);
                    let nth_s = arena.mk_seq_nth(s, s_idx);
                    let eq = arena.mk_eq(nth_e, nth_s);
                    let imp = arena.mk_implies(guard, eq);
                    self.push_axiom(imp, &mut lemmas);
                }
            }
        }

        // 4. Check `StrInCharRanges` for both positive and negative polarity.
        let char_ranges = self.char_ranges.clone();
        for (pred, s, ranges) in char_ranges {
            let Some(&ls) = lengths.get(&s) else { continue };
            let Some(vs) = elems.get(&s) else { continue };
            let Some(ModelVal::Bool(pred_val)) = model.term_vals.get(&pred).cloned() else {
                continue;
            };
            let all_ok = vs.iter().all(|v| match v {
                ModelVal::Int(n) => n.to_i64().is_some_and(|cp| {
                    cp >= 0
                        && ranges.iter().any(|&(lo, hi)| cp >= i64::from(lo) && cp <= i64::from(hi))
                }),
                _ => false,
            });
            if pred_val && !all_ok {
                for (i, v) in vs.iter().enumerate() {
                    let ok = match v {
                        ModelVal::Int(n) => n.to_i64().is_some_and(|cp| {
                            cp >= 0
                                && ranges
                                    .iter()
                                    .any(|&(lo, hi)| cp >= i64::from(lo) && cp <= i64::from(hi))
                        }),
                        _ => false,
                    };
                    if !ok {
                        let idx_t = arena.mk_int(BigInt::from_i64(i as i64));
                        self.emit_char_range_at(pred, s, &ranges, idx_t, arena, &mut lemmas);
                    }
                }
            } else if !pred_val && all_ok {
                let len_s = arena.mk_seq_len(s);
                let ls_t = arena.mk_int(BigInt::from_i64(ls as i64));
                let eq_len = arena.mk_eq(len_s, ls_t);
                let not_pred = arena.mk_not(pred);
                let guard = arena.mk_and(vec![not_pred, eq_len]);
                let mut disj = Vec::with_capacity(ls);
                for i in 0..ls {
                    let idx_t = arena.mk_int(BigInt::from_i64(i as i64));
                    let nth = arena.mk_seq_nth(s, idx_t);
                    let in_r = build_in_char_ranges(nth, &ranges, arena);
                    disj.push(arena.mk_not(in_r));
                }
                let rhs = arena.mk_or(disj);
                let imp = arena.mk_implies(guard, rhs);
                self.push_axiom(imp, &mut lemmas);
            }
        }

        // 5. Check `StrContains(s, t)` against concrete reconstructed codepoints.
        let contains = self.contains.clone();
        for (pred, s, t) in contains {
            let (Some(&ls), Some(&lt)) = (lengths.get(&s), lengths.get(&t)) else {
                continue;
            };
            let (Some(vs), Some(vt)) = (elems.get(&s), elems.get(&t)) else {
                continue;
            };
            let Some(ModelVal::Bool(pred_val)) = model.term_vals.get(&pred).cloned() else {
                continue;
            };
            let actual = lt <= ls
                && (0..=(ls - lt))
                    .any(|off| (0..lt).all(|j| model.val_eq(arena, &vs[off + j], &vt[j])));
            if pred_val != actual {
                let len_s = arena.mk_seq_len(s);
                let len_t = arena.mk_seq_len(t);
                let ls_t = arena.mk_int(BigInt::from_i64(ls as i64));
                let lt_t = arena.mk_int(BigInt::from_i64(lt as i64));
                let eq_ls = arena.mk_eq(len_s, ls_t);
                let eq_lt = arena.mk_eq(len_t, lt_t);
                let guard = arena.mk_and(vec![eq_ls, eq_lt]);
                let mut offsets = Vec::new();
                if lt <= ls {
                    for off in 0..=(ls - lt) {
                        let mut matches = Vec::with_capacity(lt);
                        for j in 0..lt {
                            let si = arena.mk_int(BigInt::from_i64((off + j) as i64));
                            let ti = arena.mk_int(BigInt::from_i64(j as i64));
                            let ns = arena.mk_seq_nth(s, si);
                            let nt = arena.mk_seq_nth(t, ti);
                            matches.push(arena.mk_eq(ns, nt));
                        }
                        offsets.push(arena.mk_and(matches));
                    }
                }
                let exact = arena.mk_or(offsets);
                let iff = arena.mk_eq(pred, exact);
                let imp = arena.mk_implies(guard, iff);
                self.push_axiom(imp, &mut lemmas);
            }
        }

        // 6. Check `StrLt(a, b)` against concrete lexicographical order.
        let str_lts = self.str_lts.clone();
        for (pred, a, b) in str_lts {
            let (Some(&la), Some(&lb)) = (lengths.get(&a), lengths.get(&b)) else {
                continue;
            };
            let (Some(va), Some(vb)) = (elems.get(&a), elems.get(&b)) else {
                continue;
            };
            let Some(ModelVal::Bool(pred_val)) = model.term_vals.get(&pred).cloned() else {
                continue;
            };
            let actual = seq_lex_lt(va, vb);
            if pred_val != actual {
                let len_a = arena.mk_seq_len(a);
                let len_b = arena.mk_seq_len(b);
                let la_t = arena.mk_int(BigInt::from_i64(la as i64));
                let lb_t = arena.mk_int(BigInt::from_i64(lb as i64));
                let eq_la = arena.mk_eq(len_a, la_t);
                let eq_lb = arena.mk_eq(len_b, lb_t);
                let guard = arena.mk_and(vec![eq_la, eq_lb]);
                let exact = build_finite_lex_lt(a, la, b, lb, arena);
                let iff = arena.mk_eq(pred, exact);
                let imp = arena.mk_implies(guard, iff);
                self.push_axiom(imp, &mut lemmas);
            }
        }

        // 7. Extensionality: if two distinct EUF classes of the same Seq/String sort have
        //    identical concrete elements `[v_0, ..., v_{L-1}]`, emit the exact finite
        //    extensionality lemma so the solver either equates them or distinguishes an element
        //    or length.
        let seq_terms_by_sort: Vec<(SortId, Vec<TermId>)> =
            self.seq_terms.iter().map(|(&s, ts)| (s, ts.clone())).collect();
        for (_sort, terms) in seq_terms_by_sort {
            // Pick one representative per EUF equivalence class.
            let mut reps: Vec<TermId> = Vec::new();
            let mut seen_roots = FxHashSet::default();
            for &t in &terms {
                if let Some(n) = euf.node_of(t) {
                    let r = euf.find(n);
                    if seen_roots.insert(r) && elems.contains_key(&t) {
                        reps.push(t);
                    }
                }
            }
            for i in 0..reps.len() {
                for j in (i + 1)..reps.len() {
                    let s1 = reps[i];
                    let s2 = reps[j];
                    if let (Some(n1), Some(n2)) = (euf.node_of(s1), euf.node_of(s2))
                        && euf.are_equal(n1, n2)
                    {
                        continue;
                    }
                    let (Some(v1), Some(v2)) = (elems.get(&s1), elems.get(&s2)) else {
                        continue;
                    };
                    if v1.len() == v2.len()
                        && v1.iter().zip(v2.iter()).all(|(x, y)| model.val_eq(arena, x, y))
                    {
                        let l = v1.len();
                        let len1 = arena.mk_seq_len(s1);
                        let len2 = arena.mk_seq_len(s2);
                        let l_t = arena.mk_int(BigInt::from_i64(l as i64));
                        let mut conj = Vec::with_capacity(l + 2);
                        conj.push(arena.mk_eq(len1, l_t));
                        conj.push(arena.mk_eq(len2, l_t));
                        for k in 0..l {
                            let idx_t = arena.mk_int(BigInt::from_i64(k as i64));
                            let n1 = arena.mk_seq_nth(s1, idx_t);
                            let n2 = arena.mk_seq_nth(s2, idx_t);
                            conj.push(arena.mk_eq(n1, n2));
                        }
                        let hyp = arena.mk_and(conj);
                        let eq = arena.mk_eq(s1, s2);
                        let imp = arena.mk_implies(hyp, eq);
                        self.push_axiom(imp, &mut lemmas);
                    }
                }
            }
        }

        (lemmas, hit_cap)
    }

    /// Returns concrete integer indices `0..len(s)` observed in the current model across all
    /// sequence/string terms (for MBQI bounded-index candidate generation).
    pub fn model_index_candidates(&self, arena: &mut TermArena, model: &Model) -> Vec<BigInt> {
        let mut max_len: usize = 0;
        for terms in self.seq_terms.values() {
            for &s in terms {
                let len_t = arena.mk_seq_len(s);
                if let ModelVal::Int(n) = model.eval(arena, len_t)
                    && let Some(l) = n.to_i64()
                    && l > 0
                {
                    let lu = (l as usize).min(MAX_SEQ_MODEL_LEN);
                    if lu > max_len {
                        max_len = lu;
                    }
                }
            }
        }
        (0..max_len).map(|i| BigInt::from_i64(i as i64)).collect()
    }
}

fn build_in_char_ranges(cp: TermId, ranges: &[(u32, u32)], arena: &mut TermArena) -> TermId {
    let mut disj = Vec::with_capacity(ranges.len());
    for &(lo, hi) in ranges {
        let lo_t = arena.mk_int(BigInt::from_i64(i64::from(lo)));
        let hi_t = arena.mk_int(BigInt::from_i64(i64::from(hi)));
        let ge = arena.intern_term(Term::Le(lo_t, cp), arena.bool_sort);
        let le = arena.intern_term(Term::Le(cp, hi_t), arena.bool_sort);
        disj.push(arena.mk_and(vec![ge, le]));
    }
    arena.mk_or(disj)
}

fn seq_lex_lt(a: &[ModelVal], b: &[ModelVal]) -> bool {
    let n = a.len().min(b.len());
    for i in 0..n {
        let (ModelVal::Int(xa), ModelVal::Int(xb)) = (&a[i], &b[i]) else {
            return false;
        };
        if xa != xb {
            return xa < xb;
        }
    }
    a.len() < b.len()
}

fn build_finite_lex_lt(
    a: TermId,
    la: usize,
    b: TermId,
    lb: usize,
    arena: &mut TermArena,
) -> TermId {
    let n = la.min(lb);
    let mut acc = arena.mk_bool(la < lb);
    for k in (0..n).rev() {
        let idx = arena.mk_int(BigInt::from_i64(k as i64));
        let na = arena.mk_seq_nth(a, idx);
        let nb = arena.mk_seq_nth(b, idx);
        let lt = arena.intern_term(Term::Lt(na, nb), arena.bool_sort);
        let eq = arena.mk_eq(na, nb);
        let tie = arena.mk_and(vec![eq, acc]);
        acc = arena.mk_or(vec![lt, tie]);
    }
    acc
}
