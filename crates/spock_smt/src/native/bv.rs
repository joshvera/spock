//! Fixed-size Bit-Vector (`QF_BV`) bit-blaster and exact concrete evaluator.
//!
//! Maps every `(_ BitVec w)` term lazily to a vector of `w` SAT literals (LSB first:
//! `bits[0]` is bit 0, `bits[w - 1]` is the MSB / sign bit) using constant-folding Tseitin
//! circuits so constant masks, shifts, extracts, extends, and concats emit zero clauses.
//! Every `Unsat` derivation is automatically RUP-verified by the SAT solver, and every `Sat`
//! model is verified by exact arbitrary-width concrete evaluation.

use rustc_hash::FxHashMap;

use crate::cdcl::Lit;
use crate::native::ast::{BvBinOp, BvCmpOp, BvUnaryOp, Sort, Term, TermArena, TermId};
use crate::native::proof::TheoryLemmaKind;
use crate::native::rational::BigInt;

/// Clause emission sink used during bit-blasting (matches `combine::ClauseSink`).
pub trait BvSink {
    fn fresh_var(&mut self) -> u32;
    fn add_clause(&mut self, lits: Vec<Lit>, kind: TheoryLemmaKind);
}

/// Bit-blaster state mapping interned bit-vector terms to their LSB-first SAT bit vectors.
#[derive(Debug, Default)]
pub struct BvBlaster {
    pub bits: FxHashMap<TermId, Vec<Lit>>,
}

impl BvBlaster {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_bv_terms(&self) -> bool {
        !self.bits.is_empty()
    }

    /// Constant-folded gate helpers (`true_lit` = constant 1, `false_lit` = constant 0).
    #[inline]
    pub fn mk_and(a: Lit, b: Lit, true_lit: Lit, sink: &mut dyn BvSink) -> Lit {
        let false_lit = true_lit.not();
        if a == false_lit || b == false_lit || a == b.not() {
            return false_lit;
        }
        if a == true_lit || a == b {
            return b;
        }
        if b == true_lit {
            return a;
        }
        let v = Lit::pos(sink.fresh_var());
        sink.add_clause(vec![v.not(), a], TheoryLemmaKind::Axiom);
        sink.add_clause(vec![v.not(), b], TheoryLemmaKind::Axiom);
        sink.add_clause(vec![v, a.not(), b.not()], TheoryLemmaKind::Axiom);
        v
    }

    #[inline]
    pub fn mk_or(a: Lit, b: Lit, true_lit: Lit, sink: &mut dyn BvSink) -> Lit {
        let false_lit = true_lit.not();
        if a == true_lit || b == true_lit || a == b.not() {
            return true_lit;
        }
        if a == false_lit || a == b {
            return b;
        }
        if b == false_lit {
            return a;
        }
        let v = Lit::pos(sink.fresh_var());
        sink.add_clause(vec![v.not(), a, b], TheoryLemmaKind::Axiom);
        sink.add_clause(vec![v, a.not()], TheoryLemmaKind::Axiom);
        sink.add_clause(vec![v, b.not()], TheoryLemmaKind::Axiom);
        v
    }

    #[inline]
    pub fn mk_xor(a: Lit, b: Lit, true_lit: Lit, sink: &mut dyn BvSink) -> Lit {
        let false_lit = true_lit.not();
        if a == false_lit {
            return b;
        }
        if b == false_lit {
            return a;
        }
        if a == true_lit {
            return b.not();
        }
        if b == true_lit {
            return a.not();
        }
        if a == b {
            return false_lit;
        }
        if a == b.not() {
            return true_lit;
        }
        let v = Lit::pos(sink.fresh_var());
        sink.add_clause(vec![v.not(), a, b], TheoryLemmaKind::Axiom);
        sink.add_clause(vec![v.not(), a.not(), b.not()], TheoryLemmaKind::Axiom);
        sink.add_clause(vec![v, a.not(), b], TheoryLemmaKind::Axiom);
        sink.add_clause(vec![v, a, b.not()], TheoryLemmaKind::Axiom);
        v
    }

    #[inline]
    pub fn mk_iff(a: Lit, b: Lit, true_lit: Lit, sink: &mut dyn BvSink) -> Lit {
        Self::mk_xor(a, b, true_lit, sink).not()
    }

    #[inline]
    pub fn mk_ite(c: Lit, t: Lit, f: Lit, true_lit: Lit, sink: &mut dyn BvSink) -> Lit {
        let false_lit = true_lit.not();
        if c == true_lit || t == f {
            return t;
        }
        if c == false_lit {
            return f;
        }
        if t == true_lit && f == false_lit {
            return c;
        }
        if t == false_lit && f == true_lit {
            return c.not();
        }
        if t == true_lit {
            return Self::mk_or(c, f, true_lit, sink);
        }
        if t == false_lit {
            return Self::mk_and(c.not(), f, true_lit, sink);
        }
        if f == true_lit {
            return Self::mk_or(c.not(), t, true_lit, sink);
        }
        if f == false_lit {
            return Self::mk_and(c, t, true_lit, sink);
        }
        let v = Lit::pos(sink.fresh_var());
        sink.add_clause(vec![v.not(), c.not(), t], TheoryLemmaKind::Axiom);
        sink.add_clause(vec![v, c.not(), t.not()], TheoryLemmaKind::Axiom);
        sink.add_clause(vec![v.not(), c, f], TheoryLemmaKind::Axiom);
        sink.add_clause(vec![v, c, f.not()], TheoryLemmaKind::Axiom);
        v
    }

    /// Encodes `a == b` bitwise for equal-width bit vectors.
    pub fn blast_eq(a: &[Lit], b: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Lit {
        debug_assert_eq!(a.len(), b.len());
        let mut eq_bits = Vec::with_capacity(a.len());
        for (&ai, &bi) in a.iter().zip(b.iter()) {
            let eqi = Self::mk_iff(ai, bi, true_lit, sink);
            if eqi == true_lit.not() {
                return true_lit.not();
            }
            if eqi != true_lit {
                eq_bits.push(eqi);
            }
        }
        if eq_bits.is_empty() {
            return true_lit;
        }
        if eq_bits.len() == 1 {
            return eq_bits[0];
        }
        let v = Lit::pos(sink.fresh_var());
        let mut big = Vec::with_capacity(eq_bits.len() + 1);
        big.push(v);
        for &e in &eq_bits {
            sink.add_clause(vec![v.not(), e], TheoryLemmaKind::Axiom);
            big.push(e.not());
        }
        sink.add_clause(big, TheoryLemmaKind::Axiom);
        v
    }

    /// Ripple-carry adder returning `(sum_bits, carry_out)`.
    pub fn blast_add_carry(
        a: &[Lit],
        b: &[Lit],
        mut carry: Lit,
        true_lit: Lit,
        sink: &mut dyn BvSink,
    ) -> (Vec<Lit>, Lit) {
        let w = a.len();
        let mut out = Vec::with_capacity(w);
        for i in 0..w {
            let ax_b = Self::mk_xor(a[i], b[i], true_lit, sink);
            let sum = Self::mk_xor(ax_b, carry, true_lit, sink);
            let ab = Self::mk_and(a[i], b[i], true_lit, sink);
            let c_axb = Self::mk_and(carry, ax_b, true_lit, sink);
            carry = Self::mk_or(ab, c_axb, true_lit, sink);
            out.push(sum);
        }
        (out, carry)
    }

    /// Unsigned comparison `a < b`: `a + (~b) + 1` has `carry_out == 0` iff `a < b`.
    pub fn blast_ult(a: &[Lit], b: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Lit {
        let nb: Vec<Lit> = b.iter().map(|l| l.not()).collect();
        let (_, cout) = Self::blast_add_carry(a, &nb, true_lit, true_lit, sink);
        cout.not()
    }

    /// Signed comparison `a <s b`: flip MSBs then unsigned compare!
    pub fn blast_slt(a: &[Lit], b: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Lit {
        let w = a.len();
        if w == 0 {
            return true_lit.not();
        }
        let mut sa = a.to_vec();
        let mut sb = b.to_vec();
        sa[w - 1] = sa[w - 1].not();
        sb[w - 1] = sb[w - 1].not();
        Self::blast_ult(&sa, &sb, true_lit, sink)
    }

    pub fn blast_cmp(
        op: BvCmpOp,
        a: &[Lit],
        b: &[Lit],
        true_lit: Lit,
        sink: &mut dyn BvSink,
    ) -> Lit {
        match op {
            BvCmpOp::Ult => Self::blast_ult(a, b, true_lit, sink),
            BvCmpOp::Ule => Self::blast_ult(b, a, true_lit, sink).not(),
            BvCmpOp::Ugt => Self::blast_ult(b, a, true_lit, sink),
            BvCmpOp::Uge => Self::blast_ult(a, b, true_lit, sink).not(),
            BvCmpOp::Slt => Self::blast_slt(a, b, true_lit, sink),
            BvCmpOp::Sle => Self::blast_slt(b, a, true_lit, sink).not(),
            BvCmpOp::Sgt => Self::blast_slt(b, a, true_lit, sink),
            BvCmpOp::Sge => Self::blast_slt(a, b, true_lit, sink).not(),
            BvCmpOp::Comp => Self::blast_eq(a, b, true_lit, sink),
        }
    }

    /// Extracts an exact constant `usize` if all bits of `v` are constant `true_lit`/`false_lit`.
    fn const_usize(v: &[Lit], true_lit: Lit) -> Option<usize> {
        let false_lit = true_lit.not();
        let mut acc = 0usize;
        for (i, &bit) in v.iter().enumerate() {
            if bit == true_lit {
                if i >= usize::BITS as usize {
                    return Some(usize::MAX);
                }
                acc |= 1usize << i;
            } else if bit != false_lit {
                return None;
            }
        }
        Some(acc)
    }

    /// Barrel shifter (`kind`: 0 = shl, 1 = lshr, 2 = ashr) with zero-clause constant-shift fast path.
    fn blast_shift(
        a: &[Lit],
        sh: &[Lit],
        kind: u8,
        true_lit: Lit,
        sink: &mut dyn BvSink,
    ) -> Vec<Lit> {
        let w = a.len();
        let false_lit = true_lit.not();
        let fill = if kind == 2 && w > 0 { a[w - 1] } else { false_lit };
        if let Some(k) = Self::const_usize(sh, true_lit) {
            return (0..w)
                .map(|i| match kind {
                    0 => {
                        if i < k {
                            false_lit
                        } else {
                            a[i - k]
                        }
                    }
                    _ => {
                        if i + k < w {
                            a[i + k]
                        } else {
                            fill
                        }
                    }
                })
                .collect();
        }
        let mut cur = a.to_vec();
        // Any high bit `sh[j]` with `2^j >= w` forces complete shift-out.
        let mut high_or = false_lit;
        for (j, &sbit) in sh.iter().enumerate() {
            if j >= usize::BITS as usize || (1usize << j) >= w {
                high_or = Self::mk_or(high_or, sbit, true_lit, sink);
            } else {
                let step = 1usize << j;
                let mut next = Vec::with_capacity(w);
                for i in 0..w {
                    let shifted = match kind {
                        0 => {
                            if i < step {
                                false_lit
                            } else {
                                cur[i - step]
                            }
                        }
                        _ => {
                            if i + step < w {
                                cur[i + step]
                            } else {
                                fill
                            }
                        }
                    };
                    next.push(Self::mk_ite(sbit, shifted, cur[i], true_lit, sink));
                }
                cur = next;
            }
        }
        if high_or != false_lit {
            for bit in &mut cur {
                *bit = Self::mk_ite(high_or, fill, *bit, true_lit, sink);
            }
        }
        cur
    }

    /// Shift-and-add multiplier modulo `2^w`.
    fn blast_mul(a: &[Lit], b: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Vec<Lit> {
        let w = a.len();
        let false_lit = true_lit.not();
        let mut acc = vec![false_lit; w];
        for (i, &bi) in b.iter().enumerate() {
            if bi == false_lit {
                continue;
            }
            let mut partial = vec![false_lit; w];
            for j in 0..(w - i) {
                partial[i + j] = Self::mk_and(a[j], bi, true_lit, sink);
            }
            let (sum, _) = Self::blast_add_carry(&acc, &partial, false_lit, true_lit, sink);
            acc = sum;
        }
        acc
    }

    /// Restoring unsigned division returning `(quotient, remainder)` with exact SMT-LIB2
    /// divide-by-zero semantics (`udiv(x, 0) = all-1s`, `urem(x, 0) = x`).
    fn blast_udiv_urem(
        a: &[Lit],
        b: &[Lit],
        true_lit: Lit,
        sink: &mut dyn BvSink,
    ) -> (Vec<Lit>, Vec<Lit>) {
        let w = a.len();
        let false_lit = true_lit.not();
        let mut rem = vec![false_lit; w];
        let mut quot = vec![false_lit; w];
        let nb: Vec<Lit> = b.iter().map(|l| l.not()).collect();

        for i in (0..w).rev() {
            // Shift `rem` left by 1, bringing in `a[i]` as LSB, capturing overflow bit `rem_top`.
            let rem_top = rem[w - 1];
            for k in (1..w).rev() {
                rem[k] = rem[k - 1];
            }
            rem[0] = a[i];

            // Compute `diff = rem - b`; `rem >= b` iff `rem_top || cout`.
            let (diff, cout) = Self::blast_add_carry(&rem, &nb, true_lit, true_lit, sink);
            let ge = Self::mk_or(rem_top, cout, true_lit, sink);
            quot[i] = ge;
            for k in 0..w {
                rem[k] = Self::mk_ite(ge, diff[k], rem[k], true_lit, sink);
            }
        }
        // Note: when `b == 0`, `cout == 1` at every iteration so `quot = all-1s` and `rem = a`
        // automatically!
        (quot, rem)
    }

    fn blast_neg(a: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Vec<Lit> {
        let na: Vec<Lit> = a.iter().map(|l| l.not()).collect();
        let zeros = vec![true_lit.not(); a.len()];
        let (res, _) = Self::blast_add_carry(&na, &zeros, true_lit, true_lit, sink);
        res
    }

    fn blast_vec_ite(
        c: Lit,
        t: &[Lit],
        f: &[Lit],
        true_lit: Lit,
        sink: &mut dyn BvSink,
    ) -> Vec<Lit> {
        t.iter().zip(f.iter()).map(|(&ti, &fi)| Self::mk_ite(c, ti, fi, true_lit, sink)).collect()
    }

    /// Blasts a `BvUnary` operation given its already-blasted operand bits.
    pub fn blast_unary(op: BvUnaryOp, a: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Vec<Lit> {
        let w = a.len();
        let false_lit = true_lit.not();
        match op {
            BvUnaryOp::Not => a.iter().map(|l| l.not()).collect(),
            BvUnaryOp::Neg => Self::blast_neg(a, true_lit, sink),
            BvUnaryOp::Extract { hi, lo } => a[(lo as usize)..=(hi as usize)].to_vec(),
            BvUnaryOp::ZeroExtend(k) => {
                let mut out = Vec::with_capacity(w + k as usize);
                out.extend_from_slice(a);
                out.resize(w + k as usize, false_lit);
                out
            }
            BvUnaryOp::SignExtend(k) => {
                let sign = if w > 0 { a[w - 1] } else { false_lit };
                let mut out = Vec::with_capacity(w + k as usize);
                out.extend_from_slice(a);
                out.resize(w + k as usize, sign);
                out
            }
            BvUnaryOp::RotateLeft(k) => {
                if w == 0 {
                    return Vec::new();
                }
                let r = (k as usize) % w;
                (0..w).map(|i| a[(i + w - r) % w]).collect()
            }
            BvUnaryOp::RotateRight(k) => {
                if w == 0 {
                    return Vec::new();
                }
                let r = (k as usize) % w;
                (0..w).map(|i| a[(i + r) % w]).collect()
            }
            BvUnaryOp::Repeat(k) => {
                let mut out = Vec::with_capacity(w * k as usize);
                for _ in 0..k {
                    out.extend_from_slice(a);
                }
                out
            }
        }
    }

    /// Blasts a `BvBinary` operation given its already-blasted operand bits.
    pub fn blast_binary(
        op: BvBinOp,
        a: &[Lit],
        b: &[Lit],
        true_lit: Lit,
        sink: &mut dyn BvSink,
    ) -> Vec<Lit> {
        let false_lit = true_lit.not();
        match op {
            BvBinOp::And => {
                a.iter().zip(b).map(|(&x, &y)| Self::mk_and(x, y, true_lit, sink)).collect()
            }
            BvBinOp::Or => {
                a.iter().zip(b).map(|(&x, &y)| Self::mk_or(x, y, true_lit, sink)).collect()
            }
            BvBinOp::Xor => {
                a.iter().zip(b).map(|(&x, &y)| Self::mk_xor(x, y, true_lit, sink)).collect()
            }
            BvBinOp::Nand => {
                a.iter().zip(b).map(|(&x, &y)| Self::mk_and(x, y, true_lit, sink).not()).collect()
            }
            BvBinOp::Nor => {
                a.iter().zip(b).map(|(&x, &y)| Self::mk_or(x, y, true_lit, sink).not()).collect()
            }
            BvBinOp::Xnor => {
                a.iter().zip(b).map(|(&x, &y)| Self::mk_xor(x, y, true_lit, sink).not()).collect()
            }
            BvBinOp::Add => Self::blast_add_carry(a, b, false_lit, true_lit, sink).0,
            BvBinOp::Sub => {
                let nb: Vec<Lit> = b.iter().map(|l| l.not()).collect();
                Self::blast_add_carry(a, &nb, true_lit, true_lit, sink).0
            }
            BvBinOp::Mul => Self::blast_mul(a, b, true_lit, sink),
            BvBinOp::Shl => Self::blast_shift(a, b, 0, true_lit, sink),
            BvBinOp::Lshr => Self::blast_shift(a, b, 1, true_lit, sink),
            BvBinOp::Ashr => Self::blast_shift(a, b, 2, true_lit, sink),
            BvBinOp::Concat => {
                // SMT-LIB2 `(concat high low)`: `low` occupies LSBs, `high` occupies MSBs.
                let mut out = Vec::with_capacity(a.len() + b.len());
                out.extend_from_slice(b);
                out.extend_from_slice(a);
                out
            }
            BvBinOp::Udiv => Self::blast_udiv_urem(a, b, true_lit, sink).0,
            BvBinOp::Urem => Self::blast_udiv_urem(a, b, true_lit, sink).1,
            BvBinOp::Sdiv | BvBinOp::Srem | BvBinOp::Smod => {
                let w = a.len();
                let sa = a[w - 1];
                let sb = b[w - 1];
                let neg_a = Self::blast_neg(a, true_lit, sink);
                let neg_b = Self::blast_neg(b, true_lit, sink);
                let abs_a = Self::blast_vec_ite(sa, &neg_a, a, true_lit, sink);
                let abs_b = Self::blast_vec_ite(sb, &neg_b, b, true_lit, sink);
                let (uq, ur) = Self::blast_udiv_urem(&abs_a, &abs_b, true_lit, sink);
                match op {
                    BvBinOp::Sdiv => {
                        let neg_q = Self::blast_neg(&uq, true_lit, sink);
                        let diff_sign = Self::mk_xor(sa, sb, true_lit, sink);
                        // SMT-LIB2: `bvsdiv(x, 0) = if msb(x)=0 then all-1s else 1`.
                        let zeros = vec![false_lit; w];
                        let b_zero = Self::blast_eq(b, &zeros, true_lit, sink);
                        let mut one = vec![false_lit; w];
                        one[0] = true_lit;
                        let all_ones = vec![true_lit; w];
                        let div0_res = Self::blast_vec_ite(sa, &one, &all_ones, true_lit, sink);
                        let norm = Self::blast_vec_ite(diff_sign, &neg_q, &uq, true_lit, sink);
                        Self::blast_vec_ite(b_zero, &div0_res, &norm, true_lit, sink)
                    }
                    BvBinOp::Srem => {
                        let neg_r = Self::blast_neg(&ur, true_lit, sink);
                        Self::blast_vec_ite(sa, &neg_r, &ur, true_lit, sink)
                    }
                    BvBinOp::Smod => {
                        let zeros = vec![false_lit; w];
                        let r_zero = Self::blast_eq(&ur, &zeros, true_lit, sink);
                        let neg_ur = Self::blast_neg(&ur, true_lit, sink);
                        // According to SMT-LIB2 `bvsmod`:
                        // (!sa && !sb) -> ur
                        // (sa && !sb)  -> if ur==0 then 0 else b - ur
                        // (!sa && sb)  -> if ur==0 then 0 else ur + b
                        // (sa && sb)   -> -ur
                        let b_minus_ur =
                            Self::blast_add_carry(b, &neg_ur, false_lit, true_lit, sink).0;
                        let ur_plus_b = Self::blast_add_carry(&ur, b, false_lit, true_lit, sink).0;
                        let c10 = Self::blast_vec_ite(r_zero, &zeros, &b_minus_ur, true_lit, sink);
                        let c01 = Self::blast_vec_ite(r_zero, &zeros, &ur_plus_b, true_lit, sink);
                        let when_sb0 = Self::blast_vec_ite(sa, &c10, &ur, true_lit, sink);
                        let when_sb1 = Self::blast_vec_ite(sa, &neg_ur, &c01, true_lit, sink);
                        Self::blast_vec_ite(sb, &when_sb1, &when_sb0, true_lit, sink)
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    /// Extracts exact `BigInt` bit-vector values for all blasted terms from a SAT assignment.
    pub fn extract_model(&self, sat_model: &[bool]) -> FxHashMap<TermId, (BigInt, u32)> {
        let mut out = FxHashMap::default();
        for (&tid, lits) in &self.bits {
            let bits: Vec<bool> = lits
                .iter()
                .map(|l| {
                    let v = sat_model.get(l.var() as usize).copied().unwrap_or(false);
                    if l.is_neg() { !v } else { v }
                })
                .collect();
            out.insert(tid, (BigInt::from_bits_lsb(&bits), lits.len() as u32));
        }
        out
    }

    /// Returns the bit-width if `term` has `Sort::BitVec(w)` or `Sort::FloatingPoint { eb, sb }`.
    pub fn bv_width(arena: &TermArena, term: TermId) -> Option<u32> {
        match *arena.sort(arena.term_sort(term)) {
            Sort::BitVec(w) => Some(w),
            Sort::FloatingPoint { eb, sb } => Some(eb + sb),
            _ => None,
        }
    }

    /// Returns the constant bit vector for `Term::BvConst`.
    pub fn const_bits(value: &BigInt, width: u32, true_lit: Lit) -> Vec<Lit> {
        let false_lit = true_lit.not();
        (0..width).map(|i| if value.bit(i) { true_lit } else { false_lit }).collect()
    }
}

// --- Exact arbitrary-width concrete bit-vector evaluator (for Model verification!) ---

fn mask_bits(val: &BigInt, width: u32) -> BigInt {
    let bits: Vec<bool> = (0..width).map(|i| val.bit(i)).collect();
    BigInt::from_bits_lsb(&bits)
}

pub(crate) fn pow2(w: u32) -> BigInt {
    let mut bits = vec![false; (w as usize) + 1];
    bits[w as usize] = true;
    BigInt::from_bits_lsb(&bits)
}

/// Exact unsigned Euclidean residue `val mod 2^width` in `[0, 2^width - 1]`.
pub(crate) fn mask_bv(val: &BigInt, width: u32) -> BigInt {
    from_signed(val, width)
}

fn to_signed(val: &BigInt, width: u32) -> BigInt {
    let u = mask_bits(val, width);
    if width > 0 && u.bit(width - 1) { u.sub_ref(&pow2(width)) } else { u }
}

fn from_signed(val: &BigInt, width: u32) -> BigInt {
    let m = pow2(width);
    let (_, rem) = val.div_rem_euclid(&m);
    rem
}

/// Evaluates a unary bit-vector operator exactly.
pub fn eval_bv_unary(op: BvUnaryOp, val: &BigInt, in_w: u32, out_w: u32) -> BigInt {
    let u = mask_bits(val, in_w);
    match op {
        BvUnaryOp::Not => {
            let bits: Vec<bool> = (0..in_w).map(|i| !u.bit(i)).collect();
            BigInt::from_bits_lsb(&bits)
        }
        BvUnaryOp::Neg => from_signed(&u.negate(), out_w),
        BvUnaryOp::Extract { hi, lo } => {
            let bits: Vec<bool> = (lo..=hi).map(|i| u.bit(i)).collect();
            BigInt::from_bits_lsb(&bits)
        }
        BvUnaryOp::ZeroExtend(_) => u,
        BvUnaryOp::SignExtend(k) => {
            let sign = in_w > 0 && u.bit(in_w - 1);
            let mut bits: Vec<bool> = (0..in_w).map(|i| u.bit(i)).collect();
            bits.resize((in_w + k) as usize, sign);
            BigInt::from_bits_lsb(&bits)
        }
        BvUnaryOp::RotateLeft(k) => {
            if in_w == 0 {
                return BigInt::ZERO;
            }
            let r = k % in_w;
            let bits: Vec<bool> = (0..in_w).map(|i| u.bit((i + in_w - r) % in_w)).collect();
            BigInt::from_bits_lsb(&bits)
        }
        BvUnaryOp::RotateRight(k) => {
            if in_w == 0 {
                return BigInt::ZERO;
            }
            let r = k % in_w;
            let bits: Vec<bool> = (0..in_w).map(|i| u.bit((i + r) % in_w)).collect();
            BigInt::from_bits_lsb(&bits)
        }
        BvUnaryOp::Repeat(k) => {
            let mut bits = Vec::with_capacity((in_w * k) as usize);
            for _ in 0..k {
                for i in 0..in_w {
                    bits.push(u.bit(i));
                }
            }
            BigInt::from_bits_lsb(&bits)
        }
    }
}

/// Evaluates a binary bit-vector operator exactly.
pub fn eval_bv_binary(
    op: BvBinOp,
    lhs: &BigInt,
    lw: u32,
    rhs: &BigInt,
    rw: u32,
    out_w: u32,
) -> BigInt {
    let a = mask_bits(lhs, lw);
    let b = mask_bits(rhs, rw);
    let all_ones = || BigInt::from_bits_lsb(&vec![true; out_w as usize]);
    match op {
        BvBinOp::And => {
            BigInt::from_bits_lsb(&(0..out_w).map(|i| a.bit(i) && b.bit(i)).collect::<Vec<_>>())
        }
        BvBinOp::Or => {
            BigInt::from_bits_lsb(&(0..out_w).map(|i| a.bit(i) || b.bit(i)).collect::<Vec<_>>())
        }
        BvBinOp::Xor => {
            BigInt::from_bits_lsb(&(0..out_w).map(|i| a.bit(i) ^ b.bit(i)).collect::<Vec<_>>())
        }
        BvBinOp::Nand => {
            BigInt::from_bits_lsb(&(0..out_w).map(|i| !(a.bit(i) && b.bit(i))).collect::<Vec<_>>())
        }
        BvBinOp::Nor => {
            BigInt::from_bits_lsb(&(0..out_w).map(|i| !(a.bit(i) || b.bit(i))).collect::<Vec<_>>())
        }
        BvBinOp::Xnor => {
            BigInt::from_bits_lsb(&(0..out_w).map(|i| !(a.bit(i) ^ b.bit(i))).collect::<Vec<_>>())
        }
        BvBinOp::Add => mask_bits(&a.add_ref(&b), out_w),
        BvBinOp::Sub => from_signed(&a.sub_ref(&b), out_w),
        BvBinOp::Mul => mask_bits(&a.mul_ref(&b), out_w),
        BvBinOp::Concat => {
            let mut bits = Vec::with_capacity((lw + rw) as usize);
            for i in 0..rw {
                bits.push(b.bit(i));
            }
            for i in 0..lw {
                bits.push(a.bit(i));
            }
            BigInt::from_bits_lsb(&bits)
        }
        BvBinOp::Shl => {
            let k = b.to_i64().map(|v| v.max(0) as u32).unwrap_or(u32::MAX);
            if k >= out_w {
                BigInt::ZERO
            } else {
                let bits: Vec<bool> =
                    (0..out_w).map(|i| if i < k { false } else { a.bit(i - k) }).collect();
                BigInt::from_bits_lsb(&bits)
            }
        }
        BvBinOp::Lshr => {
            let k = b.to_i64().map(|v| v.max(0) as u32).unwrap_or(u32::MAX);
            if k >= out_w {
                BigInt::ZERO
            } else {
                let bits: Vec<bool> =
                    (0..out_w).map(|i| if i + k < out_w { a.bit(i + k) } else { false }).collect();
                BigInt::from_bits_lsb(&bits)
            }
        }
        BvBinOp::Ashr => {
            let sign = out_w > 0 && a.bit(out_w - 1);
            let k = b.to_i64().map(|v| v.max(0) as u32).unwrap_or(u32::MAX);
            if k >= out_w {
                BigInt::from_bits_lsb(&vec![sign; out_w as usize])
            } else {
                let bits: Vec<bool> =
                    (0..out_w).map(|i| if i + k < out_w { a.bit(i + k) } else { sign }).collect();
                BigInt::from_bits_lsb(&bits)
            }
        }
        BvBinOp::Udiv => {
            if b.is_zero() {
                all_ones()
            } else {
                a.div_rem(&b).0
            }
        }
        BvBinOp::Urem => {
            if b.is_zero() {
                a
            } else {
                a.div_rem(&b).1
            }
        }
        BvBinOp::Sdiv => {
            let sa = to_signed(&a, lw);
            let sb = to_signed(&b, rw);
            if sb.is_zero() {
                if sa.is_neg() { BigInt::ONE } else { all_ones() }
            } else {
                from_signed(&sa.div_rem(&sb).0, out_w)
            }
        }
        BvBinOp::Srem => {
            let sa = to_signed(&a, lw);
            let sb = to_signed(&b, rw);
            if sb.is_zero() { a } else { from_signed(&sa.div_rem(&sb).1, out_w) }
        }
        BvBinOp::Smod => {
            let sa = to_signed(&a, lw);
            let sb = to_signed(&b, rw);
            if sb.is_zero() {
                a
            } else {
                let abs_a = sa.abs();
                let abs_b = sb.abs();
                let (_, u) = abs_a.div_rem(&abs_b);
                let res = if u.is_zero() {
                    BigInt::ZERO
                } else if !sa.is_neg() && !sb.is_neg() {
                    u
                } else if sa.is_neg() && !sb.is_neg() {
                    sb.sub_ref(&u)
                } else if !sa.is_neg() && sb.is_neg() {
                    u.add_ref(&sb)
                } else {
                    u.negate()
                };
                from_signed(&res, out_w)
            }
        }
    }
}

/// Evaluates a bit-vector comparison predicate exactly.
pub fn eval_bv_cmp(op: BvCmpOp, lhs: &BigInt, rhs: &BigInt, width: u32) -> bool {
    let a = mask_bits(lhs, width);
    let b = mask_bits(rhs, width);
    match op {
        BvCmpOp::Ult => a < b,
        BvCmpOp::Ule => a <= b,
        BvCmpOp::Ugt => a > b,
        BvCmpOp::Uge => a >= b,
        BvCmpOp::Slt => to_signed(&a, width) < to_signed(&b, width),
        BvCmpOp::Sle => to_signed(&a, width) <= to_signed(&b, width),
        BvCmpOp::Sgt => to_signed(&a, width) > to_signed(&b, width),
        BvCmpOp::Sge => to_signed(&a, width) >= to_signed(&b, width),
        BvCmpOp::Comp => a == b,
    }
}

/// Returns true if `term` or any descendant contains a bit-vector sort or operation.
pub fn term_has_bv(arena: &TermArena, root: TermId) -> bool {
    let mut stack = vec![root];
    let mut seen = rustc_hash::FxHashSet::default();
    while let Some(t) = stack.pop() {
        if !seen.insert(t) {
            continue;
        }
        if matches!(arena.sort(arena.term_sort(t)), Sort::BitVec(_)) {
            return true;
        }
        match arena.term(t) {
            Term::BvConst { .. }
            | Term::BvUnary { .. }
            | Term::BvBinary { .. }
            | Term::BvCmp { .. }
            | Term::BvToNat(_)
            | Term::IntToBv { .. } => return true,
            Term::Not(a)
            | Term::Neg(a)
            | Term::Abs(a)
            | Term::ToReal(a)
            | Term::ToInt(a)
            | Term::IsInt(a)
            | Term::Tester { arg: a, .. }
            | Term::ConstArray { value: a, .. }
            | Term::SeqUnit(a, _)
            | Term::SeqLen(a) => stack.push(*a),
            Term::Xor(a, b)
            | Term::Implies(a, b)
            | Term::Eq(a, b)
            | Term::Lt(a, b)
            | Term::Le(a, b)
            | Term::Gt(a, b)
            | Term::Ge(a, b)
            | Term::RealDiv(a, b)
            | Term::IntDiv(a, b)
            | Term::IntMod(a, b)
            | Term::Select(a, b)
            | Term::SeqConcat(a, b)
            | Term::SeqNth(a, b) => {
                stack.push(*a);
                stack.push(*b);
            }
            Term::Ite(a, b, c) | Term::Store(a, b, c) | Term::SeqExtract(a, b, c) => {
                stack.push(*a);
                stack.push(*b);
                stack.push(*c);
            }
            Term::And(args)
            | Term::Or(args)
            | Term::Distinct(args)
            | Term::Add(args)
            | Term::Sub(args)
            | Term::Mul(args)
            | Term::App { args, .. }
            | Term::MapArray { args, .. } => stack.extend(args),
            Term::Forall { body, .. } | Term::Exists { body, .. } | Term::Lambda { body, .. } => {
                stack.push(*body)
            }
            _ => {}
        }
    }
    false
}
