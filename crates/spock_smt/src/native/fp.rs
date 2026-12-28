//! Pure-Rust IEEE-754 floating-point theory (`QF_FP` / `Float16`, `Float32`, `Float64`).
//!
//! Architecture (mirrors Z3's `fpa2bv_converter`):
//! - Every `Sort::FloatingPoint { eb, sb }` term is represented as a `w = eb + sb` bit vector
//!   (LSB-first: `frac[0..sb-1]`, `exp[sb-1..eb+sb-1]`, `sign[w-1]`) with a canonical quiet-NaN
//!   invariant on unconstrained variables so SMT-LIB2 structural equality `(= a b)` reduces
//!   directly to bit-vector equality (and integrates automatically with EUF, Arrays, ADTs, Seq).
//! - Constant operands fold immediately through an exact arbitrary-precision `BigRat` IEEE-754
//!   kernel with zero double rounding (and zero SAT clauses).
//! - Symbolic operands lower through a shared unpacked `(sign, exp, sig)` normalizer +
//!   `pack_and_round` circuit built on [`BvBlaster`], producing RUP-verified proofs.

use std::cmp::Ordering;

use crate::cdcl::Lit;
use crate::native::ast::{
    FpBinOp, FpCmpOp, FpPredOp, FpUnaryOp, RoundingMode, Sort, Term, TermArena, TermId,
};
use crate::native::bv::{BvBlaster, BvSink, mask_bv, pow2};
use crate::native::proof::TheoryLemmaKind;
use crate::native::rational::{BigInt, BigRat};

// ============================================================================
// 1. IEEE-754 Format Geometry & Special Constants
// ============================================================================

#[inline]
pub fn fp_width(eb: u32, sb: u32) -> u32 {
    eb + sb
}

#[inline]
pub fn fp_bias(eb: u32) -> i64 {
    (1i64 << (eb - 1)) - 1
}

/// Canonical quiet NaN bit pattern: `sign = 0`, `exp = all-1s`, `frac = 100..0`.
/// Matches SMT-LIB2 `(_ NaN eb sb)` and `spock_ir::float::FloatVal::nan`.
pub fn fp_canonical_nan(eb: u32, sb: u32) -> BigInt {
    let frac_bits = sb - 1;
    let w = eb + sb;
    let mut bits = vec![false; w as usize];
    for b in &mut bits[(frac_bits as usize)..((frac_bits + eb) as usize)] {
        *b = true;
    }
    if frac_bits > 0 {
        bits[(frac_bits - 1) as usize] = true;
    }
    BigInt::from_bits_lsb(&bits)
}

pub fn fp_zero(neg: bool, eb: u32, sb: u32) -> BigInt {
    if !neg {
        return BigInt::ZERO;
    }
    let w = eb + sb;
    let mut bits = vec![false; w as usize];
    bits[(w - 1) as usize] = true;
    BigInt::from_bits_lsb(&bits)
}

pub fn fp_inf(neg: bool, eb: u32, sb: u32) -> BigInt {
    let frac_bits = sb - 1;
    let w = eb + sb;
    let mut bits = vec![false; w as usize];
    for b in &mut bits[(frac_bits as usize)..((frac_bits + eb) as usize)] {
        *b = true;
    }
    bits[(w - 1) as usize] = neg;
    BigInt::from_bits_lsb(&bits)
}

pub fn fp_max_finite(neg: bool, eb: u32, sb: u32) -> BigInt {
    let frac_bits = sb - 1;
    let w = eb + sb;
    let mut bits = vec![true; w as usize];
    bits[frac_bits as usize] = false; // exp = all-1s - 1
    bits[(w - 1) as usize] = neg;
    BigInt::from_bits_lsb(&bits)
}

pub fn fp_from_parts(sign: &BigInt, exp: &BigInt, sig: &BigInt, eb: u32, sb: u32) -> BigInt {
    let frac_bits = sb - 1;
    let w = eb + sb;
    let mut bits = vec![false; w as usize];
    for i in 0..frac_bits {
        bits[i as usize] = sig.bit(i);
    }
    for i in 0..eb {
        bits[(frac_bits + i) as usize] = exp.bit(i);
    }
    bits[(w - 1) as usize] = sign.bit(0);
    let raw = BigInt::from_bits_lsb(&bits);
    canonicalize_fp(&raw, eb, sb)
}

/// Canonicalizes any NaN bit pattern to `fp_canonical_nan(eb, sb)` while leaving all non-NaN
/// values untouched.
pub fn canonicalize_fp(bits: &BigInt, eb: u32, sb: u32) -> BigInt {
    let u = mask_bv(bits, eb + sb);
    if matches!(classify_fp(&u, eb, sb), FpClass::Nan) { fp_canonical_nan(eb, sb) } else { u }
}

/// Formats an IEEE-754 bit pattern as an SMT-LIB2 `FloatingPoint` value accepted by `decode.rs`.
pub fn format_fp_smt2(bits: &BigInt, eb: u32, sb: u32) -> String {
    let u = mask_bv(bits, eb + sb);
    let frac_bits = sb - 1;
    let w = eb + sb;
    let sign = u.bit(w - 1);
    match classify_fp(&u, eb, sb) {
        FpClass::Nan => format!("(_ NaN {eb} {sb})"),
        FpClass::Inf(false) => format!("(_ +oo {eb} {sb})"),
        FpClass::Inf(true) => format!("(_ -oo {eb} {sb})"),
        FpClass::Zero(false) => format!("(_ +zero {eb} {sb})"),
        FpClass::Zero(true) => format!("(_ -zero {eb} {sb})"),
        FpClass::Finite { .. } => {
            let mut exp_s = String::with_capacity(eb as usize + 2);
            exp_s.push_str("#b");
            for i in (0..eb).rev() {
                exp_s.push(if u.bit(frac_bits + i) { '1' } else { '0' });
            }
            let mut frac_s = String::with_capacity(frac_bits as usize + 2);
            frac_s.push_str("#b");
            for i in (0..frac_bits).rev() {
                frac_s.push(if u.bit(i) { '1' } else { '0' });
            }
            format!("(fp #b{} {exp_s} {frac_s})", if sign { '1' } else { '0' })
        }
    }
}

// ============================================================================
// 2. Exact Arbitrary-Precision Concrete IEEE-754 Kernel
// ============================================================================

#[derive(Debug, Clone)]
pub enum FpClass {
    Nan,
    Inf(bool),
    Zero(bool),
    Finite { neg: bool, exp: i64, sig: BigInt, is_subnormal: bool },
}

pub fn classify_fp(bits: &BigInt, eb: u32, sb: u32) -> FpClass {
    let frac_bits = sb - 1;
    let w = eb + sb;
    let neg = bits.bit(w - 1);
    let mut exp_all_0 = true;
    let mut exp_all_1 = true;
    let mut exp_u64 = 0u64;
    for i in 0..eb {
        if bits.bit(frac_bits + i) {
            exp_all_0 = false;
            exp_u64 |= 1u64 << i;
        } else {
            exp_all_1 = false;
        }
    }
    let mut frac_bits_vec = Vec::with_capacity(sb as usize);
    let mut frac_zero = true;
    for i in 0..frac_bits {
        let b = bits.bit(i);
        if b {
            frac_zero = false;
        }
        frac_bits_vec.push(b);
    }
    if exp_all_1 {
        if frac_zero { FpClass::Inf(neg) } else { FpClass::Nan }
    } else if exp_all_0 {
        if frac_zero {
            FpClass::Zero(neg)
        } else {
            let bias = fp_bias(eb);
            FpClass::Finite {
                neg,
                exp: 1 - bias - (frac_bits as i64),
                sig: BigInt::from_bits_lsb(&frac_bits_vec),
                is_subnormal: true,
            }
        }
    } else {
        frac_bits_vec.push(true); // implicit leading 1
        let bias = fp_bias(eb);
        FpClass::Finite {
            neg,
            exp: (exp_u64 as i64) - bias - (frac_bits as i64),
            sig: BigInt::from_bits_lsb(&frac_bits_vec),
            is_subnormal: false,
        }
    }
}

/// Converts a finite IEEE-754 bit pattern to its exact mathematical `BigRat` value.
pub fn fp_to_exact_rat(bits: &BigInt, eb: u32, sb: u32) -> Option<BigRat> {
    match classify_fp(bits, eb, sb) {
        FpClass::Nan | FpClass::Inf(_) => None,
        FpClass::Zero(_) => Some(BigRat::ZERO),
        FpClass::Finite { neg, exp, sig, .. } => {
            let mag = if exp >= 0 {
                BigRat::from_bigint(sig.mul_ref(&pow2(exp as u32)))
            } else {
                BigRat::new(sig, pow2((-exp) as u32))
            };
            Some(if neg { mag.negate() } else { mag })
        }
    }
}

fn bigint_bit_len(n: &BigInt) -> u32 {
    if n.is_zero() {
        return 0;
    }
    let a = n.abs();
    // Binary search for highest set bit.
    let mut hi = 64u32;
    while !a.sub_ref(&pow2(hi)).is_neg() {
        hi = hi.saturating_mul(2);
    }
    let mut lo = 0u32;
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if a.sub_ref(&pow2(mid)).is_neg() {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    lo + 1
}

/// Exact integer floor `floor(log2(abs_r))` for `abs_r > 0`.
fn rat_floor_log2(abs_r: &BigRat) -> i64 {
    let n = abs_r.num().abs();
    let d = abs_r.den().abs();
    let mut e = (bigint_bit_len(&n) as i64) - (bigint_bit_len(&d) as i64);
    // Check whether `n / d >= 2^e`, adjust by ±1.
    loop {
        let cmp = if e >= 0 {
            n.cmp(&d.mul_ref(&pow2(e as u32)))
        } else {
            n.mul_ref(&pow2((-e) as u32)).cmp(&d)
        };
        if cmp == Ordering::Less {
            e -= 1;
            continue;
        }
        let e1 = e + 1;
        let cmp1 = if e1 >= 0 {
            n.cmp(&d.mul_ref(&pow2(e1 as u32)))
        } else {
            n.mul_ref(&pow2((-e1) as u32)).cmp(&d)
        };
        if cmp1 != Ordering::Less {
            e += 1;
            continue;
        }
        return e;
    }
}

fn should_round_up(
    neg: bool,
    lsb_odd: bool,
    inexact: bool,
    rem_cmp_half: Ordering,
    rm: RoundingMode,
) -> bool {
    match rm {
        RoundingMode::Rne => {
            rem_cmp_half == Ordering::Greater || (rem_cmp_half == Ordering::Equal && lsb_odd)
        }
        RoundingMode::Rna => rem_cmp_half != Ordering::Less,
        RoundingMode::Rtp => !neg && inexact,
        RoundingMode::Rtn => neg && inexact,
        RoundingMode::Rtz => false,
    }
}

fn pack_rounded_significand(
    neg: bool,
    mut e: i64,
    mut m: BigInt,
    is_subnormal_quantum: bool,
    eb: u32,
    sb: u32,
    rm: RoundingMode,
) -> BigInt {
    let bias = fp_bias(eb);
    let emax = bias;
    let frac_bits = sb - 1;
    let two_p = pow2(sb);
    let two_pm1 = pow2(frac_bits);

    let (biased_exp, frac) = if is_subnormal_quantum {
        if m.is_zero() {
            return fp_zero(neg, eb, sb);
        }
        if m < two_pm1 {
            (0u64, m)
        } else {
            // Rounded up from largest subnormal into smallest normal.
            (1u64, BigInt::ZERO)
        }
    } else {
        if m >= two_p {
            // Divide by 2 and increment exponent.
            let mut shifted = Vec::with_capacity(sb as usize);
            for i in 1..=sb {
                shifted.push(m.bit(i));
            }
            m = BigInt::from_bits_lsb(&shifted);
            e += 1;
        }
        if e > emax {
            let to_inf = match rm {
                RoundingMode::Rne | RoundingMode::Rna => true,
                RoundingMode::Rtp => !neg,
                RoundingMode::Rtn => neg,
                RoundingMode::Rtz => false,
            };
            return if to_inf { fp_inf(neg, eb, sb) } else { fp_max_finite(neg, eb, sb) };
        }
        ((e + bias) as u64, m.sub_ref(&two_pm1))
    };

    let w = eb + sb;
    let mut bits = vec![false; w as usize];
    for i in 0..frac_bits {
        bits[i as usize] = frac.bit(i);
    }
    for i in 0..eb {
        bits[(frac_bits + i) as usize] = ((biased_exp >> i) & 1) == 1;
    }
    bits[(w - 1) as usize] = neg;
    BigInt::from_bits_lsb(&bits)
}

/// Rounds an exact rational `r` to IEEE-754 `(eb, sb)` with rounding mode `rm` (and explicit
/// `zero_neg` sign when `r == 0`). Zero double rounding for arbitrary precision!
pub fn round_exact_rat_to_fp(
    r: &BigRat,
    zero_neg: bool,
    eb: u32,
    sb: u32,
    rm: RoundingMode,
) -> BigInt {
    if r.is_zero() {
        return fp_zero(zero_neg, eb, sb);
    }
    let neg = r.is_neg();
    let abs_r = r.abs();
    let e = rat_floor_log2(&abs_r);
    let bias = fp_bias(eb);
    let emin = 1 - bias;
    let emax = bias;
    let p = sb as i64;

    // Fast path for huge overflow (avoids allocating gigantic powers of 2).
    if e > emax + 2 {
        let to_inf = match rm {
            RoundingMode::Rne | RoundingMode::Rna => true,
            RoundingMode::Rtp => !neg,
            RoundingMode::Rtn => neg,
            RoundingMode::Rtz => false,
        };
        return if to_inf { fp_inf(neg, eb, sb) } else { fp_max_finite(neg, eb, sb) };
    }
    // Fast path for deep underflow below half of smallest subnormal.
    let min_sub_exp = emin - (p - 1);
    if e < min_sub_exp - 2 {
        let round_up = should_round_up(neg, false, true, Ordering::Less, rm);
        return if round_up {
            pack_rounded_significand(neg, emin, BigInt::ONE, true, eb, sb, rm)
        } else {
            fp_zero(neg, eb, sb)
        };
    }

    let is_sub_q = e < emin;
    let q = if is_sub_q { min_sub_exp } else { e - (p - 1) };

    // Compute exact `abs_r / 2^q = s_num / s_den`.
    let (s_num, s_den) = if q >= 0 {
        (abs_r.num().abs(), abs_r.den().abs().mul_ref(&pow2(q as u32)))
    } else {
        (abs_r.num().abs().mul_ref(&pow2((-q) as u32)), abs_r.den().abs())
    };
    let (mut m, rem) = s_num.div_rem(&s_den);
    let inexact = !rem.is_zero();
    let rem2 = rem.add_ref(&rem);
    let rem_cmp_half = rem2.cmp(&s_den);
    if should_round_up(neg, m.bit(0), inexact, rem_cmp_half, rm) {
        m = m.add_ref(&BigInt::ONE);
    }
    pack_rounded_significand(neg, e, m, is_sub_q, eb, sb, rm)
}

/// Exact integer square root `floor(sqrt(n))` for `n >= 0`.
fn bigint_isqrt(n: &BigInt) -> BigInt {
    if n.is_zero() {
        return BigInt::ZERO;
    }
    let bl = bigint_bit_len(n);
    let mut x = pow2(bl.div_ceil(2));
    loop {
        let (q, _) = n.div_rem(&x);
        let sum = x.add_ref(&q);
        // x_next = floor((x + q) / 2)
        let (x_next, _) = sum.div_rem(&BigInt::from_i128(2));
        if x_next >= x {
            return x;
        }
        x = x_next;
    }
}

/// Exact IEEE-754 `fp.sqrt(rm, a)` for positive finite `abs_r > 0`.
fn eval_fp_sqrt_pos_rat(abs_r: &BigRat, eb: u32, sb: u32, rm: RoundingMode) -> BigInt {
    let e_in = rat_floor_log2(abs_r);
    let e_out = e_in.div_euclid(2);
    let bias = fp_bias(eb);
    let emin = 1 - bias;
    let p = sb as i64;
    let is_sub_q = e_out < emin;
    let q = if is_sub_q { emin - (p - 1) } else { e_out - (p - 1) };

    // We want `sqrt(abs_r) / 2^q = sqrt(abs_r * 2^(-2q)) = sqrt(num / den)`.
    // To determine both `m = floor(sqrt(num/den))` and compare `sqrt(num/den)` against `m + 1/2`,
    // compute `4 * num / den`: `k = isqrt(floor(4 * num / den))` satisfies:
    // `m = k / 2`, half-bit = `k % 2`, exact iff `k^2 * den == 4 * num`.
    let shift = -2 * q;
    let (s_num, s_den) = if shift >= 0 {
        (abs_r.num().abs().mul_ref(&pow2((shift + 2) as u32)), abs_r.den().abs())
    } else {
        (
            abs_r.num().abs().mul_ref(&BigInt::from_i128(4)),
            abs_r.den().abs().mul_ref(&pow2((-shift) as u32)),
        )
    };
    let (q4, r4) = s_num.div_rem(&s_den);
    let k = bigint_isqrt(&q4);
    let exact = r4.is_zero() && k.mul_ref(&k) == q4;
    let (mut m, half_bit) = k.div_rem(&BigInt::from_i128(2));
    let inexact = !exact || !half_bit.is_zero();
    let rem_cmp_half = if half_bit.is_zero() {
        Ordering::Less
    } else if exact {
        Ordering::Equal
    } else {
        Ordering::Greater
    };
    if should_round_up(false, m.bit(0), inexact, rem_cmp_half, rm) {
        m = m.add_ref(&BigInt::ONE);
    }
    pack_rounded_significand(false, e_out, m, is_sub_q, eb, sb, rm)
}

pub fn eval_fp_pred(op: FpPredOp, bits: &BigInt, eb: u32, sb: u32) -> bool {
    let u = mask_bv(bits, eb + sb);
    let cls = classify_fp(&u, eb, sb);
    match op {
        FpPredOp::IsNan => matches!(cls, FpClass::Nan),
        FpPredOp::IsInf => matches!(cls, FpClass::Inf(_)),
        FpPredOp::IsZero => matches!(cls, FpClass::Zero(_)),
        FpPredOp::IsNormal => matches!(cls, FpClass::Finite { is_subnormal: false, .. }),
        FpPredOp::IsSubnormal => matches!(cls, FpClass::Finite { is_subnormal: true, .. }),
        FpPredOp::IsPos => matches!(
            cls,
            FpClass::Zero(false) | FpClass::Inf(false) | FpClass::Finite { neg: false, .. }
        ),
        FpPredOp::IsNeg => matches!(
            cls,
            FpClass::Zero(true) | FpClass::Inf(true) | FpClass::Finite { neg: true, .. }
        ),
    }
}

pub fn eval_fp_cmp(op: FpCmpOp, lhs: &BigInt, rhs: &BigInt, eb: u32, sb: u32) -> bool {
    let lu = mask_bv(lhs, eb + sb);
    let ru = mask_bv(rhs, eb + sb);
    let lc = classify_fp(&lu, eb, sb);
    let rc = classify_fp(&ru, eb, sb);
    if matches!(lc, FpClass::Nan) || matches!(rc, FpClass::Nan) {
        return false;
    }
    let ord = match (&lc, &rc) {
        (FpClass::Inf(true), FpClass::Inf(true)) => Ordering::Equal,
        (FpClass::Inf(true), _) => Ordering::Less,
        (_, FpClass::Inf(true)) => Ordering::Greater,
        (FpClass::Inf(false), FpClass::Inf(false)) => Ordering::Equal,
        (FpClass::Inf(false), _) => Ordering::Greater,
        (_, FpClass::Inf(false)) => Ordering::Less,
        _ => {
            let lr = fp_to_exact_rat(&lu, eb, sb).unwrap_or(BigRat::ZERO);
            let rr = fp_to_exact_rat(&ru, eb, sb).unwrap_or(BigRat::ZERO);
            lr.cmp(&rr)
        }
    };
    match op {
        FpCmpOp::Eq => ord == Ordering::Equal,
        FpCmpOp::Lt => ord == Ordering::Less,
        FpCmpOp::Leq => ord != Ordering::Greater,
        FpCmpOp::Gt => ord == Ordering::Greater,
        FpCmpOp::Geq => ord != Ordering::Less,
    }
}

pub fn eval_fp_unary(op: FpUnaryOp, bits: &BigInt, in_eb: u32, in_sb: u32) -> BigInt {
    let u = mask_bv(bits, in_eb + in_sb);
    let w = in_eb + in_sb;
    match op {
        FpUnaryOp::Neg => {
            if matches!(classify_fp(&u, in_eb, in_sb), FpClass::Nan) {
                return fp_canonical_nan(in_eb, in_sb);
            }
            let mut b: Vec<bool> = (0..w).map(|i| u.bit(i)).collect();
            b[(w - 1) as usize] = !b[(w - 1) as usize];
            BigInt::from_bits_lsb(&b)
        }
        FpUnaryOp::Abs => {
            if matches!(classify_fp(&u, in_eb, in_sb), FpClass::Nan) {
                return fp_canonical_nan(in_eb, in_sb);
            }
            let mut b: Vec<bool> = (0..w).map(|i| u.bit(i)).collect();
            b[(w - 1) as usize] = false;
            BigInt::from_bits_lsb(&b)
        }
        FpUnaryOp::Sqrt(rm) => match classify_fp(&u, in_eb, in_sb) {
            FpClass::Nan => fp_canonical_nan(in_eb, in_sb),
            FpClass::Zero(neg) => fp_zero(neg, in_eb, in_sb),
            FpClass::Inf(false) => fp_inf(false, in_eb, in_sb),
            FpClass::Inf(true) | FpClass::Finite { neg: true, .. } => {
                fp_canonical_nan(in_eb, in_sb)
            }
            FpClass::Finite { neg: false, .. } => {
                let r = fp_to_exact_rat(&u, in_eb, in_sb).expect("finite");
                eval_fp_sqrt_pos_rat(&r, in_eb, in_sb, rm)
            }
        },
        FpUnaryOp::RoundToIntegral(rm) => match classify_fp(&u, in_eb, in_sb) {
            FpClass::Nan => fp_canonical_nan(in_eb, in_sb),
            FpClass::Inf(neg) => fp_inf(neg, in_eb, in_sb),
            FpClass::Zero(neg) => fp_zero(neg, in_eb, in_sb),
            FpClass::Finite { neg, .. } => {
                let r = fp_to_exact_rat(&u, in_eb, in_sb).expect("finite");
                let abs_r = r.abs();
                let (mut m, rem) = abs_r.num().abs().div_rem(&abs_r.den().abs());
                let inexact = !rem.is_zero();
                let rem2 = rem.add_ref(&rem);
                let rem_cmp_half = rem2.cmp(&abs_r.den().abs());
                if should_round_up(neg, m.bit(0), inexact, rem_cmp_half, rm) {
                    m = m.add_ref(&BigInt::ONE);
                }
                if m.is_zero() {
                    fp_zero(neg, in_eb, in_sb)
                } else {
                    let res = BigRat::from_bigint(if neg { m.negate() } else { m });
                    round_exact_rat_to_fp(&res, neg, in_eb, in_sb, rm)
                }
            }
        },
        FpUnaryOp::ToFp { eb, sb, rm } => match classify_fp(&u, in_eb, in_sb) {
            FpClass::Nan => fp_canonical_nan(eb, sb),
            FpClass::Inf(neg) => fp_inf(neg, eb, sb),
            FpClass::Zero(neg) => fp_zero(neg, eb, sb),
            FpClass::Finite { neg, .. } => {
                let r = fp_to_exact_rat(&u, in_eb, in_sb).expect("finite");
                round_exact_rat_to_fp(&r, neg, eb, sb, rm)
            }
        },
    }
}

pub fn eval_fp_binary(op: FpBinOp, lhs: &BigInt, rhs: &BigInt, eb: u32, sb: u32) -> BigInt {
    let lu = mask_bv(lhs, eb + sb);
    let ru = mask_bv(rhs, eb + sb);
    match op {
        FpBinOp::Sub(rm) => {
            let neg_r = eval_fp_unary(FpUnaryOp::Neg, &ru, eb, sb);
            eval_fp_binary(FpBinOp::Add(rm), &lu, &neg_r, eb, sb)
        }
        FpBinOp::Add(rm) => {
            let lc = classify_fp(&lu, eb, sb);
            let rc = classify_fp(&ru, eb, sb);
            match (lc, rc) {
                (FpClass::Nan, _) | (_, FpClass::Nan) => fp_canonical_nan(eb, sb),
                (FpClass::Inf(sa), FpClass::Inf(sb_neg)) => {
                    if sa == sb_neg {
                        fp_inf(sa, eb, sb)
                    } else {
                        fp_canonical_nan(eb, sb)
                    }
                }
                (FpClass::Inf(sa), _) => fp_inf(sa, eb, sb),
                (_, FpClass::Inf(sb_neg)) => fp_inf(sb_neg, eb, sb),
                (FpClass::Zero(sa), FpClass::Zero(sb_neg)) => {
                    let neg = if sa == sb_neg { sa } else { rm == RoundingMode::Rtn };
                    fp_zero(neg, eb, sb)
                }
                _ => {
                    let lr = fp_to_exact_rat(&lu, eb, sb).expect("finite");
                    let rr = fp_to_exact_rat(&ru, eb, sb).expect("finite");
                    let sum = lr.add_ref(&rr);
                    round_exact_rat_to_fp(&sum, rm == RoundingMode::Rtn, eb, sb, rm)
                }
            }
        }
        FpBinOp::Mul(rm) => {
            let lc = classify_fp(&lu, eb, sb);
            let rc = classify_fp(&ru, eb, sb);
            let sa = lu.bit(eb + sb - 1);
            let sb_neg = ru.bit(eb + sb - 1);
            let sign = sa ^ sb_neg;
            match (lc, rc) {
                (FpClass::Nan, _) | (_, FpClass::Nan) => fp_canonical_nan(eb, sb),
                (FpClass::Inf(_), FpClass::Zero(_)) | (FpClass::Zero(_), FpClass::Inf(_)) => {
                    fp_canonical_nan(eb, sb)
                }
                (FpClass::Inf(_), _) | (_, FpClass::Inf(_)) => fp_inf(sign, eb, sb),
                (FpClass::Zero(_), _) | (_, FpClass::Zero(_)) => fp_zero(sign, eb, sb),
                _ => {
                    let lr = fp_to_exact_rat(&lu, eb, sb).expect("finite");
                    let rr = fp_to_exact_rat(&ru, eb, sb).expect("finite");
                    let prod = lr.mul_ref(&rr);
                    round_exact_rat_to_fp(&prod, sign, eb, sb, rm)
                }
            }
        }
        FpBinOp::Div(rm) => {
            let lc = classify_fp(&lu, eb, sb);
            let rc = classify_fp(&ru, eb, sb);
            let sa = lu.bit(eb + sb - 1);
            let sb_neg = ru.bit(eb + sb - 1);
            let sign = sa ^ sb_neg;
            match (lc, rc) {
                (FpClass::Nan, _) | (_, FpClass::Nan) => fp_canonical_nan(eb, sb),
                (FpClass::Inf(_), FpClass::Inf(_)) | (FpClass::Zero(_), FpClass::Zero(_)) => {
                    fp_canonical_nan(eb, sb)
                }
                (FpClass::Inf(_), _) | (_, FpClass::Zero(_)) => fp_inf(sign, eb, sb),
                (FpClass::Zero(_), _) | (_, FpClass::Inf(_)) => fp_zero(sign, eb, sb),
                _ => {
                    let lr = fp_to_exact_rat(&lu, eb, sb).expect("finite");
                    let rr = fp_to_exact_rat(&ru, eb, sb).expect("finite");
                    let quot = lr.div_ref(&rr);
                    round_exact_rat_to_fp(&quot, sign, eb, sb, rm)
                }
            }
        }
        FpBinOp::Min | FpBinOp::Max => {
            let lc = classify_fp(&lu, eb, sb);
            let rc = classify_fp(&ru, eb, sb);
            if matches!(lc, FpClass::Nan) {
                return canonicalize_fp(&ru, eb, sb);
            }
            if matches!(rc, FpClass::Nan) {
                return canonicalize_fp(&lu, eb, sb);
            }
            if matches!(lc, FpClass::Zero(_)) && matches!(rc, FpClass::Zero(_)) {
                let sa = lu.bit(eb + sb - 1);
                let sb_neg = ru.bit(eb + sb - 1);
                let neg = if op == FpBinOp::Min { sa || sb_neg } else { sa && sb_neg };
                return fp_zero(neg, eb, sb);
            }
            let take_l = if op == FpBinOp::Min {
                eval_fp_cmp(FpCmpOp::Leq, &lu, &ru, eb, sb)
            } else {
                eval_fp_cmp(FpCmpOp::Geq, &lu, &ru, eb, sb)
            };
            if take_l { lu } else { ru }
        }
    }
}

pub fn eval_fp_to_bv(
    rm: RoundingMode,
    bits: &BigInt,
    eb: u32,
    sb: u32,
    out_w: u32,
    signed: bool,
) -> Option<BigInt> {
    let u = mask_bv(bits, eb + sb);
    let r = fp_to_exact_rat(&u, eb, sb)?;
    let neg = r.is_neg();
    let abs_r = r.abs();
    let (mut m, rem) = abs_r.num().abs().div_rem(&abs_r.den().abs());
    let inexact = !rem.is_zero();
    let rem2 = rem.add_ref(&rem);
    let rem_cmp_half = rem2.cmp(&abs_r.den().abs());
    if should_round_up(neg, m.bit(0), inexact, rem_cmp_half, rm) {
        m = m.add_ref(&BigInt::ONE);
    }
    let val = if neg { m.negate() } else { m };
    let (min_v, max_v) = if signed {
        let half = pow2(out_w - 1);
        (half.negate(), half.sub_ref(&BigInt::ONE))
    } else {
        (BigInt::ZERO, pow2(out_w).sub_ref(&BigInt::ONE))
    };
    if val < min_v || val > max_v {
        return None;
    }
    Some(mask_bv(&val, out_w))
}

// ============================================================================
// 3. Symbolic IEEE-754 SAT Bit-Blaster (built on BvBlaster)
// ============================================================================

fn try_const_bits(bits: &[Lit], true_lit: Lit) -> Option<BigInt> {
    let false_lit = true_lit.not();
    let mut vals = Vec::with_capacity(bits.len());
    for &b in bits {
        if b == true_lit {
            vals.push(true);
        } else if b == false_lit {
            vals.push(false);
        } else {
            return None;
        }
    }
    Some(BigInt::from_bits_lsb(&vals))
}

fn mk_or_all(lits: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Lit {
    let mut acc = true_lit.not();
    for &l in lits {
        acc = BvBlaster::mk_or(acc, l, true_lit, sink);
    }
    acc
}

fn mk_and_all(lits: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Lit {
    let mut acc = true_lit;
    for &l in lits {
        acc = BvBlaster::mk_and(acc, l, true_lit, sink);
    }
    acc
}

fn mk_ite_vec(c: Lit, t: &[Lit], f: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Vec<Lit> {
    debug_assert_eq!(t.len(), f.len());
    t.iter().zip(f.iter()).map(|(&ti, &fi)| BvBlaster::mk_ite(c, ti, fi, true_lit, sink)).collect()
}

fn zext(bits: &[Lit], out_w: usize, true_lit: Lit) -> Vec<Lit> {
    let mut out = bits.to_vec();
    out.resize(out_w, true_lit.not());
    out
}

fn sext(bits: &[Lit], out_w: usize) -> Vec<Lit> {
    let sign = *bits.last().expect("non-empty");
    let mut out = bits.to_vec();
    out.resize(out_w, sign);
    out
}

fn bv_add(a: &[Lit], b: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Vec<Lit> {
    BvBlaster::blast_add_carry(a, b, true_lit.not(), true_lit, sink).0
}

fn bv_sub(a: &[Lit], b: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Vec<Lit> {
    let nb: Vec<Lit> = b.iter().map(|l| l.not()).collect();
    BvBlaster::blast_add_carry(a, &nb, true_lit, true_lit, sink).0
}

fn bv_neg(a: &[Lit], true_lit: Lit, sink: &mut dyn BvSink) -> Vec<Lit> {
    let na: Vec<Lit> = a.iter().map(|l| l.not()).collect();
    let zero = vec![true_lit.not(); a.len()];
    BvBlaster::blast_add_carry(&na, &zero, true_lit, true_lit, sink).0
}

/// Barrel right shift returning `(shifted_bits, sticky_bit)` where `sticky_bit` is the OR of
/// every bit shifted off the right end (including when `shift >= len`).
fn barrel_rshr_sticky(
    bits: &[Lit],
    shift: &[Lit],
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> (Vec<Lit>, Lit) {
    let w = bits.len();
    let mut cur = bits.to_vec();
    let mut sticky = true_lit.not();
    let max_k = (usize::BITS - w.leading_zeros()) as usize;
    for (i, &sh_bit) in shift.iter().enumerate() {
        if i < max_k {
            let d = 1usize << i;
            if d < w {
                let dropped_or = mk_or_all(&cur[..d], true_lit, sink);
                let add_sticky = BvBlaster::mk_and(sh_bit, dropped_or, true_lit, sink);
                sticky = BvBlaster::mk_or(sticky, add_sticky, true_lit, sink);
                let mut next = Vec::with_capacity(w);
                for j in 0..w {
                    let shifted_in = if j + d < w { cur[j + d] } else { true_lit.not() };
                    next.push(BvBlaster::mk_ite(sh_bit, shifted_in, cur[j], true_lit, sink));
                }
                cur = next;
                continue;
            }
        }
        // Shift amount bit represents >= w: if set, entire vector shifts out!
        let all_or = mk_or_all(&cur, true_lit, sink);
        let add_sticky = BvBlaster::mk_and(sh_bit, all_or, true_lit, sink);
        sticky = BvBlaster::mk_or(sticky, add_sticky, true_lit, sink);
        for b in &mut cur {
            *b = BvBlaster::mk_ite(sh_bit, true_lit.not(), *b, true_lit, sink);
        }
    }
    (cur, sticky)
}

/// Normalizes a non-zero unsigned bit vector `sig` (length `w`) by shifting left until MSB is 1.
/// Returns `(normalized_sig, shift_amount)` where `shift_amount` has width `ew` (unsigned).
fn normalize_left(
    sig: &[Lit],
    ew: usize,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> (Vec<Lit>, Vec<Lit>) {
    let w = sig.len();
    let mut cur = sig.to_vec();
    let mut shift_bits = vec![true_lit.not(); ew];
    let mut step = 1usize;
    let mut bit_idx = 0usize;
    while step < w {
        step <<= 1;
        bit_idx += 1;
    }
    while bit_idx > 0 {
        bit_idx -= 1;
        let d = 1usize << bit_idx;
        if d >= w {
            continue;
        }
        // Check if top `d` bits are all zero.
        let top_any = mk_or_all(&cur[(w - d)..w], true_lit, sink);
        let do_shift = top_any.not();
        if bit_idx < ew {
            shift_bits[bit_idx] = do_shift;
        }
        let mut next = Vec::with_capacity(w);
        for j in 0..w {
            let shifted_in = if j >= d { cur[j - d] } else { true_lit.not() };
            next.push(BvBlaster::mk_ite(do_shift, shifted_in, cur[j], true_lit, sink));
        }
        cur = next;
    }
    (cur, shift_bits)
}

struct UnpackedFp {
    sign: Lit,
    is_nan: Lit,
    is_inf: Lit,
    is_zero: Lit,
    /// Signed 2's-complement unbiased exponent (width `ew >= eb + 2`).
    exp: Vec<Lit>,
    /// Normalized `sb`-bit significand (MSB is 1 for every finite non-zero value).
    sig: Vec<Lit>,
}

fn unpack_flags(
    bits: &[Lit],
    eb: u32,
    sb: u32,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> (Lit, Lit, Lit, Lit, Lit, Lit) {
    let frac_bits = (sb - 1) as usize;
    let eb_u = eb as usize;
    let frac = &bits[..frac_bits];
    let exp = &bits[frac_bits..(frac_bits + eb_u)];
    let sign = bits[frac_bits + eb_u];

    let exp_any_1 = mk_or_all(exp, true_lit, sink);
    let exp_all_0 = exp_any_1.not();
    let exp_all_1 = mk_and_all(exp, true_lit, sink);
    let frac_any_1 = mk_or_all(frac, true_lit, sink);
    let frac_all_0 = frac_any_1.not();

    let is_zero = BvBlaster::mk_and(exp_all_0, frac_all_0, true_lit, sink);
    let is_subnormal = BvBlaster::mk_and(exp_all_0, frac_any_1, true_lit, sink);
    let is_inf = BvBlaster::mk_and(exp_all_1, frac_all_0, true_lit, sink);
    let is_nan = BvBlaster::mk_and(exp_all_1, frac_any_1, true_lit, sink);
    (sign, is_zero, is_subnormal, is_inf, is_nan, exp_all_0)
}

fn unpack_fp(
    bits: &[Lit],
    eb: u32,
    sb: u32,
    ew: usize,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> UnpackedFp {
    let frac_bits = (sb - 1) as usize;
    let eb_u = eb as usize;
    let (sign, is_zero, is_subnormal, is_inf, is_nan, exp_all_0) =
        unpack_flags(bits, eb, sb, true_lit, sink);

    // Raw significand: implicit bit = !exp_all_0, low bits = frac.
    let mut raw_sig = Vec::with_capacity(sb as usize);
    raw_sig.extend_from_slice(&bits[..frac_bits]);
    raw_sig.push(exp_all_0.not());

    // Normalize subnormals by shifting left until MSB = 1.
    let (norm_sig, norm_shift) = normalize_left(&raw_sig, ew, true_lit, sink);
    let sig = mk_ite_vec(is_subnormal, &norm_sig, &raw_sig, true_lit, sink);

    // Unbiased exponent:
    // Normal: exp_u - bias
    // Subnormal: (1 - bias) - norm_shift
    let bias = fp_bias(eb);
    let exp_ext = zext(&bits[frac_bits..(frac_bits + eb_u)], ew, true_lit);
    let bias_bv = BvBlaster::const_bits(&BigInt::from_i128(bias as i128), ew as u32, true_lit);
    let norm_exp = bv_sub(&exp_ext, &bias_bv, true_lit, sink);
    let emin_bv = BvBlaster::const_bits(
        &mask_bv(&BigInt::from_i128((1 - bias) as i128), ew as u32),
        ew as u32,
        true_lit,
    );
    let sub_exp = bv_sub(&emin_bv, &norm_shift, true_lit, sink);
    let exp = mk_ite_vec(is_subnormal, &sub_exp, &norm_exp, true_lit, sink);

    UnpackedFp { sign, is_nan, is_inf, is_zero, exp, sig }
}

/// Shared IEEE-754 rounding & packing circuit for a normalized non-zero finite result:
/// - `sign`: result sign bit
/// - `exp`: signed 2's-complement unbiased exponent (width `ew`)
/// - `sig`: `sb + 3` bits `[sticky_in, round_bit, guard_bit, frac_0, ..., frac_{sb-2}, implicit_1]`
///   Wait: more cleanly, `sig` has length `sb + 2` (`[round_bit, guard_bit, frac_0..frac_{sb-2}, implicit_1]`)
///   plus a separate `sticky_in` bit! (So `sig[sb+1]` is the implicit 1 bit, `sig[2..sb+1]` is the
///   `sb - 1` fraction bits, `sig[1]` is guard, `sig[0]` is round, `sticky_in` is sticky).
#[allow(clippy::too_many_arguments)]
fn pack_and_round(
    sign: Lit,
    exp: &[Lit],
    sig_gr: &[Lit], // length = sb + 2: [round, guard, f0..f_{sb-2}, implicit_1]
    sticky_in: Lit,
    rm: RoundingMode,
    eb: u32,
    sb: u32,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> Vec<Lit> {
    let ew = exp.len();
    let frac_bits = (sb - 1) as usize;
    let w = (eb + sb) as usize;
    let bias = fp_bias(eb);
    let emin = 1 - bias;
    let emax = bias;

    // 1. Subnormal shift if `exp < emin`: right-shift `sig_gr` by `emin - exp`, accumulating sticky.
    let emin_bv = BvBlaster::const_bits(
        &mask_bv(&BigInt::from_i128(emin as i128), ew as u32),
        ew as u32,
        true_lit,
    );
    let is_sub = BvBlaster::blast_slt(exp, &emin_bv, true_lit, sink);
    let sub_shift_raw = bv_sub(&emin_bv, exp, true_lit, sink);
    let zero_ew = vec![true_lit.not(); ew];
    let sub_shift = mk_ite_vec(is_sub, &sub_shift_raw, &zero_ew, true_lit, sink);

    let (shifted_sig, rshr_sticky) = barrel_rshr_sticky(sig_gr, &sub_shift, true_lit, sink);
    let sticky_all = BvBlaster::mk_or(sticky_in, rshr_sticky, true_lit, sink);

    // Extract `(main_sig [width sb], guard, round, sticky)` from `shifted_sig` (width sb + 2).
    let main_sig = &shifted_sig[2..]; // width sb
    let guard = shifted_sig[1];
    let round_b = shifted_sig[0];
    let sticky = BvBlaster::mk_or(round_b, sticky_all, true_lit, sink);
    let lsb = main_sig[0];
    let inexact = BvBlaster::mk_or(guard, sticky, true_lit, sink);

    // 2. IEEE-754 rounding increment decision.
    let round_up = match rm {
        RoundingMode::Rne => {
            let lsb_or_sticky = BvBlaster::mk_or(lsb, sticky, true_lit, sink);
            BvBlaster::mk_and(guard, lsb_or_sticky, true_lit, sink)
        }
        RoundingMode::Rna => guard,
        RoundingMode::Rtp => BvBlaster::mk_and(sign.not(), inexact, true_lit, sink),
        RoundingMode::Rtn => BvBlaster::mk_and(sign, inexact, true_lit, sink),
        RoundingMode::Rtz => true_lit.not(),
    };

    // 3. Increment `main_sig` (width sb + 1 to capture carry-out).
    let main_ext = zext(main_sig, (sb + 1) as usize, true_lit);
    let inc_zero = vec![true_lit.not(); (sb + 1) as usize];
    let (rounded_ext, _) =
        BvBlaster::blast_add_carry(&main_ext, &inc_zero, round_up, true_lit, sink);

    let carry_out = rounded_ext[sb as usize]; // == 2^sb (normal overflow into next binade)
    let sub_to_norm = BvBlaster::mk_and(is_sub, rounded_ext[frac_bits], true_lit, sink);

    // Effective significand fraction bits (width sb - 1):
    // If `carry_out`, take `rounded_ext[1..sb]`; else take `rounded_ext[0..sb-1]`.
    let frac_normal = &rounded_ext[..frac_bits];
    let frac_carry = &rounded_ext[1..(1 + frac_bits)];
    let final_frac = mk_ite_vec(carry_out, frac_carry, frac_normal, true_lit, sink);

    // Effective unbiased exponent:
    // Normal: `exp + carry_out`.
    let one_ew = BvBlaster::const_bits(&BigInt::ONE, ew as u32, true_lit);
    let exp_plus1 = bv_add(exp, &one_ew, true_lit, sink);
    let eff_exp = mk_ite_vec(carry_out, &exp_plus1, exp, true_lit, sink);

    // Overflow check: `!is_sub && eff_exp > emax` (i.e. `emax < eff_exp`).
    let emax_bv = BvBlaster::const_bits(&BigInt::from_i128(emax as i128), ew as u32, true_lit);
    let exp_gt_emax = BvBlaster::blast_slt(&emax_bv, &eff_exp, true_lit, sink);
    let overflow = BvBlaster::mk_and(is_sub.not(), exp_gt_emax, true_lit, sink);

    // Biased exponent (width eb):
    // If `is_sub`: `sub_to_norm ? 1 : 0`
    // Else: `(eff_exp + bias)[0..eb]`
    let bias_bv = BvBlaster::const_bits(&BigInt::from_i128(bias as i128), ew as u32, true_lit);
    let biased_full = bv_add(&eff_exp, &bias_bv, true_lit, sink);
    let biased_norm = &biased_full[..(eb as usize)];
    let mut sub_exp_bits = vec![true_lit.not(); eb as usize];
    sub_exp_bits[0] = sub_to_norm;
    let final_exp = mk_ite_vec(is_sub, &sub_exp_bits, biased_norm, true_lit, sink);

    let mut packed = Vec::with_capacity(w);
    packed.extend_from_slice(&final_frac);
    packed.extend_from_slice(&final_exp);
    packed.push(sign);

    // Apply overflow result (inf vs max_finite according to rounding mode).
    let inf_pos = BvBlaster::const_bits(&fp_inf(false, eb, sb), w as u32, true_lit);
    let inf_neg = BvBlaster::const_bits(&fp_inf(true, eb, sb), w as u32, true_lit);
    let inf_s = mk_ite_vec(sign, &inf_neg, &inf_pos, true_lit, sink);

    let max_pos = BvBlaster::const_bits(&fp_max_finite(false, eb, sb), w as u32, true_lit);
    let max_neg = BvBlaster::const_bits(&fp_max_finite(true, eb, sb), w as u32, true_lit);
    let max_s = mk_ite_vec(sign, &max_neg, &max_pos, true_lit, sink);

    let ovf_val = match rm {
        RoundingMode::Rne | RoundingMode::Rna => inf_s,
        RoundingMode::Rtp => mk_ite_vec(sign, &max_s, &inf_s, true_lit, sink),
        RoundingMode::Rtn => mk_ite_vec(sign, &inf_s, &max_s, true_lit, sink),
        RoundingMode::Rtz => max_s,
    };
    mk_ite_vec(overflow, &ovf_val, &packed, true_lit, sink)
}

/// Emits the canonical quiet-NaN constraint `isNaN(bits) => bits == CANONICAL_NAN` on a fresh
/// unconstrained `FloatingPoint(eb, sb)` variable.
pub fn emit_canonical_nan_constraint(
    bits: &[Lit],
    eb: u32,
    sb: u32,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) {
    let (_, _, _, _, is_nan, _) = unpack_flags(bits, eb, sb, true_lit, sink);
    let nan_bits = BvBlaster::const_bits(&fp_canonical_nan(eb, sb), eb + sb, true_lit);
    for (&b, &nb) in bits.iter().zip(nan_bits.iter()) {
        if nb == true_lit {
            sink.add_clause(vec![is_nan.not(), b], TheoryLemmaKind::Axiom);
        } else {
            sink.add_clause(vec![is_nan.not(), b.not()], TheoryLemmaKind::Axiom);
        }
    }
}

pub fn blast_fp_pred(
    op: FpPredOp,
    bits: &[Lit],
    eb: u32,
    sb: u32,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> Lit {
    if let Some(c) = try_const_bits(bits, true_lit) {
        return if eval_fp_pred(op, &c, eb, sb) { true_lit } else { true_lit.not() };
    }
    let (sign, is_zero, is_subnormal, is_inf, is_nan, _) =
        unpack_flags(bits, eb, sb, true_lit, sink);
    match op {
        FpPredOp::IsNan => is_nan,
        FpPredOp::IsInf => is_inf,
        FpPredOp::IsZero => is_zero,
        FpPredOp::IsSubnormal => is_subnormal,
        FpPredOp::IsNormal => {
            let special = mk_or_all(&[is_zero, is_subnormal, is_inf, is_nan], true_lit, sink);
            special.not()
        }
        FpPredOp::IsPos => BvBlaster::mk_and(is_nan.not(), sign.not(), true_lit, sink),
        FpPredOp::IsNeg => BvBlaster::mk_and(is_nan.not(), sign, true_lit, sink),
    }
}

pub fn blast_fp_cmp(
    op: FpCmpOp,
    a: &[Lit],
    b: &[Lit],
    eb: u32,
    sb: u32,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> Lit {
    if let (Some(ca), Some(cb)) = (try_const_bits(a, true_lit), try_const_bits(b, true_lit)) {
        return if eval_fp_cmp(op, &ca, &cb, eb, sb) { true_lit } else { true_lit.not() };
    }
    let (sa, za, _, _, na, _) = unpack_flags(a, eb, sb, true_lit, sink);
    let (sb_neg, zb, _, _, nb, _) = unpack_flags(b, eb, sb, true_lit, sink);
    let neither_nan = BvBlaster::mk_and(na.not(), nb.not(), true_lit, sink);
    let both_zero = BvBlaster::mk_and(za, zb, true_lit, sink);

    match op {
        FpCmpOp::Eq => {
            let bits_eq = BvBlaster::blast_eq(a, b, true_lit, sink);
            let eq_or_z = BvBlaster::mk_or(both_zero, bits_eq, true_lit, sink);
            BvBlaster::mk_and(neither_nan, eq_or_z, true_lit, sink)
        }
        FpCmpOp::Lt | FpCmpOp::Leq | FpCmpOp::Gt | FpCmpOp::Geq => {
            let (x, y, sx, sy, strict) = match op {
                FpCmpOp::Lt => (a, b, sa, sb_neg, true),
                FpCmpOp::Leq => (a, b, sa, sb_neg, false),
                FpCmpOp::Gt => (b, a, sb_neg, sa, true),
                FpCmpOp::Geq => (b, a, sb_neg, sa, false),
                FpCmpOp::Eq => unreachable!(),
            };
            let mag_len = (eb + sb - 1) as usize;
            let mag_x = &x[..mag_len];
            let mag_y = &y[..mag_len];
            let mag_lt = BvBlaster::blast_ult(mag_x, mag_y, true_lit, sink);
            let mag_gt = BvBlaster::blast_ult(mag_y, mag_x, true_lit, sink);
            let mag_le = mag_gt.not();
            let mag_ge = mag_lt.not();

            let same_sign_cmp = if strict {
                BvBlaster::mk_ite(sx, mag_gt, mag_lt, true_lit, sink)
            } else {
                BvBlaster::mk_ite(sx, mag_ge, mag_le, true_lit, sink)
            };
            let diff_sign = BvBlaster::mk_xor(sx, sy, true_lit, sink);
            // When signs differ (and not both zero), negative < positive.
            let raw_cmp = BvBlaster::mk_ite(diff_sign, sx, same_sign_cmp, true_lit, sink);
            let with_zero = if strict {
                BvBlaster::mk_and(both_zero.not(), raw_cmp, true_lit, sink)
            } else {
                BvBlaster::mk_or(both_zero, raw_cmp, true_lit, sink)
            };
            BvBlaster::mk_and(neither_nan, with_zero, true_lit, sink)
        }
    }
}

pub fn blast_fp_unary(
    op: FpUnaryOp,
    a: &[Lit],
    in_eb: u32,
    in_sb: u32,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> Vec<Lit> {
    if let Some(ca) = try_const_bits(a, true_lit) {
        let (out_eb, out_sb) = match op {
            FpUnaryOp::ToFp { eb, sb, .. } => (eb, sb),
            _ => (in_eb, in_sb),
        };
        let res = eval_fp_unary(op, &ca, in_eb, in_sb);
        return BvBlaster::const_bits(&res, out_eb + out_sb, true_lit);
    }
    let w = (in_eb + in_sb) as usize;
    match op {
        FpUnaryOp::Neg => {
            let (_, _, _, _, is_nan, _) = unpack_flags(a, in_eb, in_sb, true_lit, sink);
            let mut flipped = a.to_vec();
            flipped[w - 1] = flipped[w - 1].not();
            mk_ite_vec(is_nan, a, &flipped, true_lit, sink)
        }
        FpUnaryOp::Abs => {
            let (_, _, _, _, is_nan, _) = unpack_flags(a, in_eb, in_sb, true_lit, sink);
            let mut cleared = a.to_vec();
            cleared[w - 1] = true_lit.not();
            mk_ite_vec(is_nan, a, &cleared, true_lit, sink)
        }
        FpUnaryOp::ToFp { eb, sb, rm } => {
            let out_w = (eb + sb) as usize;
            if eb == in_eb && sb == in_sb {
                return a.to_vec();
            }
            let ew = (in_eb.max(eb) + 3) as usize;
            let u = unpack_fp(a, in_eb, in_sb, ew, true_lit, sink);

            // Resize significand from `in_sb` to `sb + 2` (with sticky bit if narrowing).
            let target_len = (sb + 2) as usize;
            let (sig_gr, sticky_in) = if (in_sb as usize) <= target_len {
                let pad = target_len - (in_sb as usize);
                let mut v = vec![true_lit.not(); pad];
                v.extend_from_slice(&u.sig);
                (v, true_lit.not())
            } else {
                let drop = (in_sb as usize) - target_len;
                let sticky = mk_or_all(&u.sig[..drop], true_lit, sink);
                (u.sig[drop..].to_vec(), sticky)
            };

            let finite_res =
                pack_and_round(u.sign, &u.exp, &sig_gr, sticky_in, rm, eb, sb, true_lit, sink);
            let nan_bv = BvBlaster::const_bits(&fp_canonical_nan(eb, sb), out_w as u32, true_lit);
            let inf_p = BvBlaster::const_bits(&fp_inf(false, eb, sb), out_w as u32, true_lit);
            let inf_n = BvBlaster::const_bits(&fp_inf(true, eb, sb), out_w as u32, true_lit);
            let inf_s = mk_ite_vec(u.sign, &inf_n, &inf_p, true_lit, sink);
            let z_p = BvBlaster::const_bits(&fp_zero(false, eb, sb), out_w as u32, true_lit);
            let z_n = BvBlaster::const_bits(&fp_zero(true, eb, sb), out_w as u32, true_lit);
            let z_s = mk_ite_vec(u.sign, &z_n, &z_p, true_lit, sink);

            let r1 = mk_ite_vec(u.is_zero, &z_s, &finite_res, true_lit, sink);
            let r2 = mk_ite_vec(u.is_inf, &inf_s, &r1, true_lit, sink);
            mk_ite_vec(u.is_nan, &nan_bv, &r2, true_lit, sink)
        }
        FpUnaryOp::RoundToIntegral(rm) => {
            let ew = (in_eb + 3) as usize;
            let u = unpack_fp(a, in_eb, in_sb, ew, true_lit, sink);
            let special = mk_or_all(&[u.is_nan, u.is_inf, u.is_zero], true_lit, sink);

            // If `exp >= sb - 1`, already an exact integer -> return `a`.
            let frac_bits_bv =
                BvBlaster::const_bits(&BigInt::from_i128((in_sb - 1) as i128), ew as u32, true_lit);
            let already_int = BvBlaster::blast_slt(&u.exp, &frac_bits_bv, true_lit, sink).not();

            // Otherwise shift right by `sh = (sb - 1) - exp` on `[0, 0, u.sig]` (width sb + 2)
            // so the integer part sits at `bits[2..sb+2]`, guard at `bits[1]`, round at `bits[0]`.
            let mut ext_sig = vec![true_lit.not(), true_lit.not()];
            ext_sig.extend_from_slice(&u.sig);
            let sh = bv_sub(&frac_bits_bv, &u.exp, true_lit, sink);
            let (shifted, rshr_sticky) = barrel_rshr_sticky(&ext_sig, &sh, true_lit, sink);
            let int_part = &shifted[2..];
            let guard = shifted[1];
            let round_b = shifted[0];
            let sticky = BvBlaster::mk_or(round_b, rshr_sticky, true_lit, sink);
            let lsb = int_part[0];
            let inexact = BvBlaster::mk_or(guard, sticky, true_lit, sink);
            let round_up = match rm {
                RoundingMode::Rne => {
                    let ls = BvBlaster::mk_or(lsb, sticky, true_lit, sink);
                    BvBlaster::mk_and(guard, ls, true_lit, sink)
                }
                RoundingMode::Rna => guard,
                RoundingMode::Rtp => BvBlaster::mk_and(u.sign.not(), inexact, true_lit, sink),
                RoundingMode::Rtn => BvBlaster::mk_and(u.sign, inexact, true_lit, sink),
                RoundingMode::Rtz => true_lit.not(),
            };
            let int_ext = zext(int_part, (in_sb + 1) as usize, true_lit);
            let zero_inc = vec![true_lit.not(); (in_sb + 1) as usize];
            let (rounded_int, _) =
                BvBlaster::blast_add_carry(&int_ext, &zero_inc, round_up, true_lit, sink);
            let res_is_zero = mk_or_all(&rounded_int, true_lit, sink).not();

            // Re-normalize `rounded_int` (width sb + 1) back to FP!
            let (norm_int, norm_sh) = normalize_left(&rounded_int, ew, true_lit, sink);
            let sb_bv =
                BvBlaster::const_bits(&BigInt::from_i128(in_sb as i128), ew as u32, true_lit);
            let new_exp = bv_sub(&sb_bv, &norm_sh, true_lit, sink);
            // `norm_int` has width sb + 1 with MSB=1 -> pad 1 zero LSB for width sb + 2.
            let mut sig_gr = vec![true_lit.not()];
            sig_gr.extend_from_slice(&norm_int);
            let packed = pack_and_round(
                u.sign,
                &new_exp,
                &sig_gr,
                true_lit.not(),
                rm,
                in_eb,
                in_sb,
                true_lit,
                sink,
            );
            let z_p = BvBlaster::const_bits(&fp_zero(false, in_eb, in_sb), w as u32, true_lit);
            let z_n = BvBlaster::const_bits(&fp_zero(true, in_eb, in_sb), w as u32, true_lit);
            let z_s = mk_ite_vec(u.sign, &z_n, &z_p, true_lit, sink);
            let rounded_fp = mk_ite_vec(res_is_zero, &z_s, &packed, true_lit, sink);
            let keep_a = BvBlaster::mk_or(special, already_int, true_lit, sink);
            mk_ite_vec(keep_a, a, &rounded_fp, true_lit, sink)
        }
        FpUnaryOp::Sqrt(rm) => {
            let ew = (in_eb + 3) as usize;
            let u = unpack_fp(a, in_eb, in_sb, ew, true_lit, sink);

            // Make exponent even: if `exp` is odd, multiply significand by 2 and decrement exp.
            let exp_odd = u.exp[0];
            // Place `sig` in `rad` of width `2 * (sb + 2)` so its integer square root has `sb + 2` bits
            // with MSB = 1 (`sig_gr` format directly!).
            let out_bits = (in_sb + 2) as usize;
            let rad_w = 2 * out_bits;
            // For even exp: `rad = sig << (rad_w - sb - 1)` (bit at `rad_w - 2` is 1, value in `[1, 2) * 2^(rad_w-2)`).
            // For odd exp:  `rad = sig << (rad_w - sb)`     (bit at `rad_w - 1` is 1, value in `[2, 4) * 2^(rad_w-2)`).
            let mut rad_even = vec![true_lit.not(); rad_w];
            let mut rad_odd = vec![true_lit.not(); rad_w];
            let shift_even = rad_w - (in_sb as usize) - 1;
            let shift_odd = rad_w - (in_sb as usize);
            let sb_u = in_sb as usize;
            rad_even[shift_even..(shift_even + sb_u)].copy_from_slice(&u.sig[..sb_u]);
            rad_odd[shift_odd..(shift_odd + sb_u)].copy_from_slice(&u.sig[..sb_u]);
            let rad = mk_ite_vec(exp_odd, &rad_odd, &rad_even, true_lit, sink);

            // Restoring binary integer square root: computes `q` (width `out_bits`) and remainder `r`.
            let mut q_bits = vec![true_lit.not(); out_bits];
            let mut rem = vec![true_lit.not(); rad_w + 2];
            for step in (0..out_bits).rev() {
                // Bring down next 2 bits of `rad`: rem = (rem << 2) | rad[2*step..2*step+2].
                let mut next_rem = vec![true_lit.not(); rad_w + 2];
                next_rem[0] = rad[2 * step];
                next_rem[1] = rad[2 * step + 1];
                next_rem[2..(rad_w + 2)].copy_from_slice(&rem[..rad_w]);
                // Trial divisor = (q << 2) | 1 (only bits above `step` are set in q so far).
                let mut trial = vec![true_lit.not(); rad_w + 2];
                trial[0] = true_lit;
                for (j, &qb) in q_bits.iter().enumerate().take(out_bits).skip(step + 1) {
                    let dst = (j - step) + 1;
                    if dst < rad_w + 2 {
                        trial[dst] = qb;
                    }
                }
                let can_sub = BvBlaster::blast_ult(&next_rem, &trial, true_lit, sink).not();
                let diff = bv_sub(&next_rem, &trial, true_lit, sink);
                q_bits[step] = can_sub;
                rem = mk_ite_vec(can_sub, &diff, &next_rem, true_lit, sink);
            }
            let sticky_in = mk_or_all(&rem, true_lit, sink);

            // Halved exponent: arithmetic right shift of `u.exp` by 1 (`floor(exp / 2)`!).
            let mut half_exp = Vec::with_capacity(ew);
            for j in 0..(ew - 1) {
                half_exp.push(u.exp[j + 1]);
            }
            half_exp.push(u.exp[ew - 1]);

            let finite_res = pack_and_round(
                true_lit.not(),
                &half_exp,
                &q_bits,
                sticky_in,
                rm,
                in_eb,
                in_sb,
                true_lit,
                sink,
            );

            let nan_bv = BvBlaster::const_bits(&fp_canonical_nan(in_eb, in_sb), w as u32, true_lit);
            let inf_p = BvBlaster::const_bits(&fp_inf(false, in_eb, in_sb), w as u32, true_lit);
            let z_p = BvBlaster::const_bits(&fp_zero(false, in_eb, in_sb), w as u32, true_lit);
            let z_n = BvBlaster::const_bits(&fp_zero(true, in_eb, in_sb), w as u32, true_lit);
            let z_s = mk_ite_vec(u.sign, &z_n, &z_p, true_lit, sink);

            let neg_nonzero = BvBlaster::mk_and(u.sign, u.is_zero.not(), true_lit, sink);
            let is_res_nan = BvBlaster::mk_or(u.is_nan, neg_nonzero, true_lit, sink);
            let r1 = mk_ite_vec(u.is_zero, &z_s, &finite_res, true_lit, sink);
            let r2 = mk_ite_vec(u.is_inf, &inf_p, &r1, true_lit, sink);
            mk_ite_vec(is_res_nan, &nan_bv, &r2, true_lit, sink)
        }
    }
}

pub fn blast_fp_binary(
    op: FpBinOp,
    a: &[Lit],
    b: &[Lit],
    eb: u32,
    sb: u32,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> Vec<Lit> {
    if let (Some(ca), Some(cb)) = (try_const_bits(a, true_lit), try_const_bits(b, true_lit)) {
        let res = eval_fp_binary(op, &ca, &cb, eb, sb);
        return BvBlaster::const_bits(&res, eb + sb, true_lit);
    }
    let w = (eb + sb) as usize;
    match op {
        FpBinOp::Sub(rm) => {
            let nb = blast_fp_unary(FpUnaryOp::Neg, b, eb, sb, true_lit, sink);
            blast_fp_binary(FpBinOp::Add(rm), a, &nb, eb, sb, true_lit, sink)
        }
        FpBinOp::Min | FpBinOp::Max => {
            let (_, _, _, _, na, _) = unpack_flags(a, eb, sb, true_lit, sink);
            let (_, _, _, _, nb, _) = unpack_flags(b, eb, sb, true_lit, sink);
            let cmp_op = if op == FpBinOp::Min { FpCmpOp::Leq } else { FpCmpOp::Geq };
            let take_a = blast_fp_cmp(cmp_op, a, b, eb, sb, true_lit, sink);
            let chosen = mk_ite_vec(take_a, a, b, true_lit, sink);
            let r1 = mk_ite_vec(nb, a, &chosen, true_lit, sink);
            mk_ite_vec(na, b, &r1, true_lit, sink)
        }
        FpBinOp::Add(rm) => {
            let ew = (eb + 3) as usize;
            let ua = unpack_fp(a, eb, sb, ew, true_lit, sink);
            let ub = unpack_fp(b, eb, sb, ew, true_lit, sink);

            // Order operands so `big` has the larger exponent (or larger significand on tie).
            let exp_lt = BvBlaster::blast_slt(&ua.exp, &ub.exp, true_lit, sink);
            let exp_eq = BvBlaster::blast_eq(&ua.exp, &ub.exp, true_lit, sink);
            let sig_lt = BvBlaster::blast_ult(&ua.sig, &ub.sig, true_lit, sink);
            let swap_tie = BvBlaster::mk_and(exp_eq, sig_lt, true_lit, sink);
            let swap = BvBlaster::mk_or(exp_lt, swap_tie, true_lit, sink);

            let big_sign = BvBlaster::mk_ite(swap, ub.sign, ua.sign, true_lit, sink);
            let big_exp = mk_ite_vec(swap, &ub.exp, &ua.exp, true_lit, sink);
            let sml_exp = mk_ite_vec(swap, &ua.exp, &ub.exp, true_lit, sink);
            let big_sig = mk_ite_vec(swap, &ub.sig, &ua.sig, true_lit, sink);
            let sml_sig = mk_ite_vec(swap, &ua.sig, &ub.sig, true_lit, sink);

            // Pad significands with 2 low guard/round bits + 1 high carry bit (width sb + 3).
            let aw = (sb + 3) as usize;
            let mut big_ext = vec![true_lit.not(), true_lit.not()];
            big_ext.extend_from_slice(&big_sig);
            big_ext.push(true_lit.not());

            let mut sml_ext = vec![true_lit.not(), true_lit.not()];
            sml_ext.extend_from_slice(&sml_sig);
            sml_ext.push(true_lit.not());

            let exp_diff = bv_sub(&big_exp, &sml_exp, true_lit, sink);
            let (sml_aligned, align_sticky) =
                barrel_rshr_sticky(&sml_ext, &exp_diff, true_lit, sink);

            let same_sign = BvBlaster::mk_iff(ua.sign, ub.sign, true_lit, sink);
            let sum_same = bv_add(&big_ext, &sml_aligned, true_lit, sink);
            // For opposite signs, subtract `sml_aligned + sticky` (borrow 1 if `align_sticky`!).
            let sml_inv: Vec<Lit> = sml_aligned.iter().map(|l| l.not()).collect();
            let (sum_diff, _) =
                BvBlaster::blast_add_carry(&big_ext, &sml_inv, align_sticky.not(), true_lit, sink);
            let mag_sum = mk_ite_vec(same_sign, &sum_same, &sum_diff, true_lit, sink);
            let sum_is_zero_mag = mk_or_all(&mag_sum, true_lit, sink).not();
            let exact_cancel =
                BvBlaster::mk_and(sum_is_zero_mag, align_sticky.not(), true_lit, sink);

            // Normalize `mag_sum` (width `sb + 3`, where bit `sb + 2` corresponds to `big_exp + 1`).
            let (norm_sum, norm_sh) = normalize_left(&mag_sum, ew, true_lit, sink);
            let one_ew = BvBlaster::const_bits(&BigInt::ONE, ew as u32, true_lit);
            let big_exp_p1 = bv_add(&big_exp, &one_ew, true_lit, sink);
            let res_exp = bv_sub(&big_exp_p1, &norm_sh, true_lit, sink);
            // `norm_sum` has width `sb + 3`: top `sb + 2` bits are `sig_gr`, bit 0 folds into sticky!
            let sig_gr = &norm_sum[1..aw];
            let sticky_all = BvBlaster::mk_or(align_sticky, norm_sum[0], true_lit, sink);

            let finite_packed =
                pack_and_round(big_sign, &res_exp, sig_gr, sticky_all, rm, eb, sb, true_lit, sink);

            let z_p = BvBlaster::const_bits(&fp_zero(false, eb, sb), w as u32, true_lit);
            let z_n = BvBlaster::const_bits(&fp_zero(true, eb, sb), w as u32, true_lit);
            let cancel_z = if rm == RoundingMode::Rtn { &z_n } else { &z_p };
            let finite_res = mk_ite_vec(exact_cancel, cancel_z, &finite_packed, true_lit, sink);

            // Zero operands handling:
            let both_zero = BvBlaster::mk_and(ua.is_zero, ub.is_zero, true_lit, sink);
            let both_z_neg = if rm == RoundingMode::Rtn {
                BvBlaster::mk_or(ua.sign, ub.sign, true_lit, sink)
            } else {
                BvBlaster::mk_and(ua.sign, ub.sign, true_lit, sink)
            };
            let both_z_val = mk_ite_vec(both_z_neg, &z_n, &z_p, true_lit, sink);

            // Inf & NaN handling:
            let nan_bv = BvBlaster::const_bits(&fp_canonical_nan(eb, sb), w as u32, true_lit);
            let both_inf = BvBlaster::mk_and(ua.is_inf, ub.is_inf, true_lit, sink);
            let opp_inf = BvBlaster::mk_and(both_inf, same_sign.not(), true_lit, sink);
            let any_nan = mk_or_all(&[ua.is_nan, ub.is_nan, opp_inf], true_lit, sink);

            let r1 = mk_ite_vec(ub.is_zero, a, &finite_res, true_lit, sink);
            let r2 = mk_ite_vec(ua.is_zero, b, &r1, true_lit, sink);
            let r3 = mk_ite_vec(both_zero, &both_z_val, &r2, true_lit, sink);
            let r4 = mk_ite_vec(ub.is_inf, b, &r3, true_lit, sink);
            let r5 = mk_ite_vec(ua.is_inf, a, &r4, true_lit, sink);
            mk_ite_vec(any_nan, &nan_bv, &r5, true_lit, sink)
        }
        FpBinOp::Mul(rm) => {
            let ew = (eb + 3) as usize;
            let ua = unpack_fp(a, eb, sb, ew, true_lit, sink);
            let ub = unpack_fp(b, eb, sb, ew, true_lit, sink);
            let res_sign = BvBlaster::mk_xor(ua.sign, ub.sign, true_lit, sink);

            // Product of two normalized `sb`-bit significands has width `2 * sb` (`[2^(2sb-2), 2^(2sb))`).
            let prod_w = (2 * sb) as usize;
            let a_ext = zext(&ua.sig, prod_w, true_lit);
            let b_ext = zext(&ub.sig, prod_w, true_lit);
            let prod = BvBlaster::blast_binary(
                crate::native::ast::BvBinOp::Mul,
                &a_ext,
                &b_ext,
                true_lit,
                sink,
            );
            // Bit `2*sb - 1` is 1 iff product >= 2.0; otherwise bit `2*sb - 2` is 1.
            let hi_set = prod[prod_w - 1];
            let exp_sum = bv_add(&ua.exp, &ub.exp, true_lit, sink);
            let one_ew = BvBlaster::const_bits(&BigInt::ONE, ew as u32, true_lit);
            let exp_p1 = bv_add(&exp_sum, &one_ew, true_lit, sink);
            let res_exp = mk_ite_vec(hi_set, &exp_p1, &exp_sum, true_lit, sink);

            // Extract `sig_gr` (width `sb + 2`) + `sticky_in` from `prod` (width `2 * sb`).
            // Case `hi_set == 1`: MSB at `2*sb - 1` -> take `[sb - 2 .. 2*sb]`, sticky = OR(`[0 .. sb - 2]`).
            // Case `hi_set == 0`: MSB at `2*sb - 2` -> take `[sb - 3 .. 2*sb - 1]`, sticky = OR(`[0 .. sb - 3]`).
            let sb_u = sb as usize;
            let (sig_hi, sticky_hi) = if sb_u >= 2 {
                (prod[(sb_u - 2)..prod_w].to_vec(), mk_or_all(&prod[..(sb_u - 2)], true_lit, sink))
            } else {
                let mut v = vec![true_lit.not(); 2 - sb_u];
                v.extend_from_slice(&prod);
                (v, true_lit.not())
            };
            let (sig_lo, sticky_lo) = if sb_u >= 3 {
                (
                    prod[(sb_u - 3)..(prod_w - 1)].to_vec(),
                    mk_or_all(&prod[..(sb_u - 3)], true_lit, sink),
                )
            } else {
                let mut v = vec![true_lit.not(); 3 - sb_u];
                v.extend_from_slice(&prod[..(prod_w - 1)]);
                (v, true_lit.not())
            };
            let sig_gr = mk_ite_vec(hi_set, &sig_hi, &sig_lo, true_lit, sink);
            let sticky_in = BvBlaster::mk_ite(hi_set, sticky_hi, sticky_lo, true_lit, sink);

            let finite_res =
                pack_and_round(res_sign, &res_exp, &sig_gr, sticky_in, rm, eb, sb, true_lit, sink);

            let nan_bv = BvBlaster::const_bits(&fp_canonical_nan(eb, sb), w as u32, true_lit);
            let inf_p = BvBlaster::const_bits(&fp_inf(false, eb, sb), w as u32, true_lit);
            let inf_n = BvBlaster::const_bits(&fp_inf(true, eb, sb), w as u32, true_lit);
            let inf_s = mk_ite_vec(res_sign, &inf_n, &inf_p, true_lit, sink);
            let z_p = BvBlaster::const_bits(&fp_zero(false, eb, sb), w as u32, true_lit);
            let z_n = BvBlaster::const_bits(&fp_zero(true, eb, sb), w as u32, true_lit);
            let z_s = mk_ite_vec(res_sign, &z_n, &z_p, true_lit, sink);

            let any_inf = BvBlaster::mk_or(ua.is_inf, ub.is_inf, true_lit, sink);
            let any_zero = BvBlaster::mk_or(ua.is_zero, ub.is_zero, true_lit, sink);
            let inf_times_zero = BvBlaster::mk_and(any_inf, any_zero, true_lit, sink);
            let any_nan = mk_or_all(&[ua.is_nan, ub.is_nan, inf_times_zero], true_lit, sink);

            let r1 = mk_ite_vec(any_zero, &z_s, &finite_res, true_lit, sink);
            let r2 = mk_ite_vec(any_inf, &inf_s, &r1, true_lit, sink);
            mk_ite_vec(any_nan, &nan_bv, &r2, true_lit, sink)
        }
        FpBinOp::Div(rm) => {
            let ew = (eb + 3) as usize;
            let ua = unpack_fp(a, eb, sb, ew, true_lit, sink);
            let ub = unpack_fp(b, eb, sb, ew, true_lit, sink);
            let res_sign = BvBlaster::mk_xor(ua.sign, ub.sign, true_lit, sink);

            // Restoring division of `(ua.sig << (sb + 2)) / ub.sig`:
            // Since `1 <= ua.sig/2^(sb-1) < 2` and `1 <= ub.sig/2^(sb-1) < 2`,
            // quotient `q` is in `[2^(sb+1), 2^(sb+3))` -> `sb + 3` bits!
            let q_w = (sb + 3) as usize;
            let div_w = (sb + 2) as usize;
            let divisor = zext(&ub.sig, div_w, true_lit);
            let mut rem = zext(&ua.sig, div_w, true_lit);
            let mut q_bits = vec![true_lit.not(); q_w];
            for step in (0..q_w).rev() {
                let can_sub = BvBlaster::blast_ult(&rem, &divisor, true_lit, sink).not();
                let diff = bv_sub(&rem, &divisor, true_lit, sink);
                q_bits[step] = can_sub;
                let chosen = mk_ite_vec(can_sub, &diff, &rem, true_lit, sink);
                if step > 0 {
                    // Shift left by 1 for next quotient bit.
                    let mut sh = vec![true_lit.not(); div_w];
                    sh[1..div_w].copy_from_slice(&chosen[..(div_w - 1)]);
                    rem = sh;
                } else {
                    rem = chosen;
                }
            }
            let rem_sticky = mk_or_all(&rem, true_lit, sink);

            // Bit `sb + 2` is 1 iff `ua.sig >= ub.sig`; otherwise bit `sb + 1` is 1 (exp - 1).
            let hi_set = q_bits[q_w - 1];
            let exp_diff = bv_sub(&ua.exp, &ub.exp, true_lit, sink);
            let one_ew = BvBlaster::const_bits(&BigInt::ONE, ew as u32, true_lit);
            let exp_m1 = bv_sub(&exp_diff, &one_ew, true_lit, sink);
            let res_exp = mk_ite_vec(hi_set, &exp_diff, &exp_m1, true_lit, sink);

            let sig_hi = &q_bits[1..q_w];
            let sig_lo = &q_bits[..(q_w - 1)];
            let sig_gr = mk_ite_vec(hi_set, sig_hi, sig_lo, true_lit, sink);
            let sticky_hi = BvBlaster::mk_or(rem_sticky, q_bits[0], true_lit, sink);
            let sticky_in = BvBlaster::mk_ite(hi_set, sticky_hi, rem_sticky, true_lit, sink);

            let finite_res =
                pack_and_round(res_sign, &res_exp, &sig_gr, sticky_in, rm, eb, sb, true_lit, sink);

            let nan_bv = BvBlaster::const_bits(&fp_canonical_nan(eb, sb), w as u32, true_lit);
            let inf_p = BvBlaster::const_bits(&fp_inf(false, eb, sb), w as u32, true_lit);
            let inf_n = BvBlaster::const_bits(&fp_inf(true, eb, sb), w as u32, true_lit);
            let inf_s = mk_ite_vec(res_sign, &inf_n, &inf_p, true_lit, sink);
            let z_p = BvBlaster::const_bits(&fp_zero(false, eb, sb), w as u32, true_lit);
            let z_n = BvBlaster::const_bits(&fp_zero(true, eb, sb), w as u32, true_lit);
            let z_s = mk_ite_vec(res_sign, &z_n, &z_p, true_lit, sink);

            let both_inf = BvBlaster::mk_and(ua.is_inf, ub.is_inf, true_lit, sink);
            let both_zero = BvBlaster::mk_and(ua.is_zero, ub.is_zero, true_lit, sink);
            let any_nan = mk_or_all(&[ua.is_nan, ub.is_nan, both_inf, both_zero], true_lit, sink);
            let res_inf = BvBlaster::mk_or(ua.is_inf, ub.is_zero, true_lit, sink);
            let res_zero = BvBlaster::mk_or(ua.is_zero, ub.is_inf, true_lit, sink);

            let r1 = mk_ite_vec(res_zero, &z_s, &finite_res, true_lit, sink);
            let r2 = mk_ite_vec(res_inf, &inf_s, &r1, true_lit, sink);
            mk_ite_vec(any_nan, &nan_bv, &r2, true_lit, sink)
        }
    }
}

/// `((_ fp.to_sbv 64) RTZ a)` for Float16, Float32 and Float64. Values
/// outside the defined domain have an unspecified but congruent result.
pub fn blast_fp_to_i64(
    a: &[Lit],
    eb: u32,
    sb: u32,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> Vec<Lit> {
    let frac = &a[..sb as usize - 1];
    let exp = &a[frac.len()..a.len() - 1];
    let sign = a[a.len() - 1];
    // Put the implicit one in bit 63, then shift right by 63 - exponent.
    // For zeros, subnormals and magnitudes below one this shifts out every bit.
    let top = BvBlaster::const_bits(
        &BigInt::from_i128(i128::from(fp_bias(eb) + 63)),
        eb.max(7),
        true_lit,
    );
    let exponent = zext(exp, top.len(), true_lit);
    let shift = bv_sub(&top, &exponent, true_lit, sink);
    let mut significand = vec![true_lit.not(); 64 - sb as usize];
    significand.extend_from_slice(frac);
    significand.push(true_lit);
    let (mag, _) = barrel_rshr_sticky(&significand, &shift, true_lit, sink);
    let neg = bv_neg(&mag, true_lit, sink);
    let result = mk_ite_vec(sign, &neg, &mag, true_lit, sink);

    // Only -2^63 itself is defined at exponent 63. The all-ones
    // exponent also needs to be excluded for Float16.
    let finite = mk_and_all(exp, true_lit, sink).not();
    let smaller = BvBlaster::blast_ult(&exponent, &top, true_lit, sink);
    let boundary = BvBlaster::blast_eq(&exponent, &top, true_lit, sink);
    let exact = mk_or_all(frac, true_lit, sink).not();
    let min = mk_and_all(&[boundary, sign, exact], true_lit, sink);
    let fits = BvBlaster::mk_or(smaller, min, true_lit, sink);
    let valid = BvBlaster::mk_and(finite, fits, true_lit, sink);
    if valid == true_lit {
        return result;
    }
    let unspecified = (0..64).map(|_| Lit::pos(sink.fresh_var())).collect::<Vec<_>>();
    mk_ite_vec(valid, &result, &unspecified, true_lit, sink)
}

/// Converts a signed or unsigned bit-vector `bv` into `FloatingPoint(eb, sb)` under rounding mode `rm`.
pub fn blast_bv_to_fp(
    bv: &[Lit],
    signed: bool,
    rm: RoundingMode,
    eb: u32,
    sb: u32,
    true_lit: Lit,
    sink: &mut dyn BvSink,
) -> Vec<Lit> {
    let w_fp = (eb + sb) as usize;
    if let Some(cbv) = try_const_bits(bv, true_lit) {
        let bv_w = bv.len() as u32;
        let val =
            if signed && bv_w > 0 && cbv.bit(bv_w - 1) { cbv.sub_ref(&pow2(bv_w)) } else { cbv };
        let res = round_exact_rat_to_fp(&BigRat::from_bigint(val), false, eb, sb, rm);
        return BvBlaster::const_bits(&res, w_fp as u32, true_lit);
    }
    let bv_w = bv.len();
    let sign = if signed && bv_w > 0 { bv[bv_w - 1] } else { true_lit.not() };
    let mag_w = bv_w + usize::from(signed);
    let bv_ext = if signed { sext(bv, mag_w) } else { zext(bv, mag_w, true_lit) };
    let neg_bv = bv_neg(&bv_ext, true_lit, sink);
    let mag = if signed { mk_ite_vec(sign, &neg_bv, &bv_ext, true_lit, sink) } else { bv_ext };
    let is_zero = mk_or_all(&mag, true_lit, sink).not();

    let ew = (eb + 4).max(12) as usize;
    let (norm_mag, norm_sh) = normalize_left(&mag, ew, true_lit, sink);
    let top_exp =
        BvBlaster::const_bits(&BigInt::from_i128((mag_w - 1) as i128), ew as u32, true_lit);
    let exp = bv_sub(&top_exp, &norm_sh, true_lit, sink);

    let target_len = (sb + 2) as usize;
    let (sig_gr, sticky_in) = if mag_w <= target_len {
        let mut v = vec![true_lit.not(); target_len - mag_w];
        v.extend_from_slice(&norm_mag);
        (v, true_lit.not())
    } else {
        let drop = mag_w - target_len;
        (norm_mag[drop..].to_vec(), mk_or_all(&norm_mag[..drop], true_lit, sink))
    };

    let finite = pack_and_round(sign, &exp, &sig_gr, sticky_in, rm, eb, sb, true_lit, sink);
    let z_p = BvBlaster::const_bits(&fp_zero(false, eb, sb), w_fp as u32, true_lit);
    mk_ite_vec(is_zero, &z_p, &finite, true_lit, sink)
}

/// Checks whether a `TermId` contains any `FloatingPoint` sort or term.
pub fn term_has_fp(arena: &TermArena, root: TermId) -> bool {
    let mut stack = vec![root];
    let mut seen = rustc_hash::FxHashSet::default();
    while let Some(t) = stack.pop() {
        if !seen.insert(t) {
            continue;
        }
        if matches!(arena.sort(arena.term_sort(t)), Sort::FloatingPoint { .. }) {
            return true;
        }
        match arena.term(t) {
            Term::FpConst { .. }
            | Term::FpFromParts { .. }
            | Term::FpPred { .. }
            | Term::FpCmp { .. }
            | Term::FpUnary { .. }
            | Term::FpBinary { .. }
            | Term::FpFromReal { .. }
            | Term::FpFromBv { .. }
            | Term::FpToBv { .. }
            | Term::FpToReal(_) => return true,
            Term::Not(a)
            | Term::Neg(a)
            | Term::Abs(a)
            | Term::ToReal(a)
            | Term::ToInt(a)
            | Term::IsInt(a)
            | Term::BvToNat(a)
            | Term::IntToBv { arg: a, .. }
            | Term::BvUnary { arg: a, .. }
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
            | Term::BvBinary { lhs: a, rhs: b, .. }
            | Term::BvCmp { lhs: a, rhs: b, .. }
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
            Term::And(xs)
            | Term::Or(xs)
            | Term::Distinct(xs)
            | Term::Add(xs)
            | Term::Sub(xs)
            | Term::Mul(xs)
            | Term::App { args: xs, .. }
            | Term::MapArray { args: xs, .. } => stack.extend_from_slice(xs),
            Term::Forall { body, .. } | Term::Exists { body, .. } | Term::Lambda { body, .. } => {
                stack.push(*body);
            }
            _ => {}
        }
    }
    false
}
