//! Exact arbitrary-precision integers, rationals, and infinitesimal delta-rationals.
//!
//! Uses an inline `i64` fast path (`BigInt::Small`) so common LIA/LRA Simplex operations do
//! zero heap allocations, while promoting transparently to arbitrary-precision limbs on
//! overflow so Simplex pivoting can never silently wrap or lose soundness.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::{Add, Div, Mul, Neg, Sub};

/// Arbitrary-precision signed integer with canonical `Small(i64)` representation.
///
/// Invariant:
/// - Any value in `i64::MIN..=i64::MAX` is stored as `BigInt::Small(v)`.
/// - `BigInt::Big { neg, limbs }` stores only values strictly outside `i64::MIN..=i64::MAX`,
///   with little-endian base-2^32 limbs and no trailing zero limbs.
#[derive(Clone, Debug)]
pub enum BigInt {
    Small(i64),
    Big { neg: bool, limbs: Vec<u32> },
}

enum LimbView<'a> {
    Inline([u32; 2], usize),
    Slice(&'a [u32]),
}

impl<'a> LimbView<'a> {
    #[inline]
    fn as_slice(&self) -> &[u32] {
        match self {
            LimbView::Inline(arr, len) => &arr[..*len],
            LimbView::Slice(s) => s,
        }
    }
}

impl BigInt {
    pub const ZERO: Self = Self::Small(0);
    pub const ONE: Self = Self::Small(1);
    pub const NEG_ONE: Self = Self::Small(-1);

    #[inline]
    pub const fn from_i64(v: i64) -> Self {
        Self::Small(v)
    }

    pub fn from_i128(v: i128) -> Self {
        if let Ok(s) = i64::try_from(v) {
            return Self::Small(s);
        }
        let neg = v < 0;
        let mag = v.unsigned_abs();
        let mut limbs = Vec::with_capacity(4);
        let mut rem = mag;
        while rem != 0 {
            limbs.push(rem as u32);
            rem >>= 32;
        }
        Self::from_limbs(neg, limbs)
    }

    pub fn from_u128(v: u128) -> Self {
        if let Ok(s) = i64::try_from(v) {
            return Self::Small(s);
        }
        let mut limbs = Vec::with_capacity(4);
        let mut rem = v;
        while rem != 0 {
            limbs.push(rem as u32);
            rem >>= 32;
        }
        Self::from_limbs(false, limbs)
    }

    fn from_limbs(neg: bool, mut limbs: Vec<u32>) -> Self {
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
        if limbs.is_empty() {
            return Self::Small(0);
        }
        if limbs.len() <= 2 {
            let lo = u64::from(limbs[0]);
            let hi = if limbs.len() == 2 { u64::from(limbs[1]) } else { 0 };
            let mag = lo | (hi << 32);
            if !neg {
                if mag <= i64::MAX as u64 {
                    return Self::Small(mag as i64);
                }
            } else if mag <= (i64::MAX as u64) + 1 {
                if mag == (i64::MAX as u64) + 1 {
                    return Self::Small(i64::MIN);
                }
                return Self::Small(-(mag as i64));
            }
        }
        Self::Big { neg, limbs }
    }

    #[inline]
    pub fn is_zero(&self) -> bool {
        matches!(self, Self::Small(0))
    }

    #[inline]
    pub fn is_one(&self) -> bool {
        matches!(self, Self::Small(1))
    }

    #[inline]
    pub fn is_neg_one(&self) -> bool {
        matches!(self, Self::Small(-1))
    }

    #[inline]
    pub fn is_neg(&self) -> bool {
        match self {
            Self::Small(v) => *v < 0,
            Self::Big { neg, .. } => *neg,
        }
    }

    #[inline]
    pub fn is_pos(&self) -> bool {
        match self {
            Self::Small(v) => *v > 0,
            Self::Big { neg, .. } => !*neg,
        }
    }

    #[inline]
    pub fn to_i64(&self) -> Option<i64> {
        match *self {
            Self::Small(v) => Some(v),
            Self::Big { .. } => None,
        }
    }

    pub fn to_i128(&self) -> Option<i128> {
        match self {
            Self::Small(v) => Some(i128::from(*v)),
            Self::Big { neg, limbs } => {
                if limbs.len() > 4 {
                    return None;
                }
                let mut mag = 0u128;
                for &limb in limbs.iter().rev() {
                    mag = (mag << 32) | u128::from(limb);
                }
                if !neg {
                    i128::try_from(mag).ok()
                } else if mag == (i128::MAX as u128) + 1 {
                    Some(i128::MIN)
                } else {
                    i128::try_from(mag).ok().map(|x| -x)
                }
            }
        }
    }

    fn abs_limbs(&self) -> LimbView<'_> {
        match self {
            Self::Small(0) => LimbView::Inline([0, 0], 0),
            Self::Small(v) => {
                let mag = v.unsigned_abs();
                let lo = mag as u32;
                let hi = (mag >> 32) as u32;
                if hi == 0 {
                    LimbView::Inline([lo, 0], 1)
                } else {
                    LimbView::Inline([lo, hi], 2)
                }
            }
            Self::Big { limbs, .. } => LimbView::Slice(limbs),
        }
    }

    pub fn abs(&self) -> Self {
        match self {
            Self::Small(v) => {
                if *v >= 0 {
                    Self::Small(*v)
                } else if let Some(pos) = v.checked_neg() {
                    Self::Small(pos)
                } else {
                    Self::from_u128(v.unsigned_abs() as u128)
                }
            }
            Self::Big { limbs, .. } => Self::from_limbs(false, limbs.clone()),
        }
    }

    pub fn negate(&self) -> Self {
        match self {
            Self::Small(v) => {
                if let Some(n) = v.checked_neg() {
                    Self::Small(n)
                } else {
                    Self::from_u128(v.unsigned_abs() as u128)
                }
            }
            Self::Big { neg, limbs } => Self::from_limbs(!*neg, limbs.clone()),
        }
    }

    pub fn add_ref(&self, rhs: &Self) -> Self {
        if let (Self::Small(a), Self::Small(b)) = (self, rhs)
            && let Some(sum) = a.checked_add(*b)
        {
            return Self::Small(sum);
        }
        if self.is_zero() {
            return rhs.clone();
        }
        if rhs.is_zero() {
            return self.clone();
        }
        let a_neg = self.is_neg();
        let b_neg = rhs.is_neg();
        let al = self.abs_limbs();
        let bl = rhs.abs_limbs();
        if a_neg == b_neg {
            Self::from_limbs(a_neg, add_limbs(al.as_slice(), bl.as_slice()))
        } else {
            match cmp_limbs(al.as_slice(), bl.as_slice()) {
                Ordering::Equal => Self::ZERO,
                Ordering::Greater => {
                    Self::from_limbs(a_neg, sub_limbs(al.as_slice(), bl.as_slice()))
                }
                Ordering::Less => Self::from_limbs(b_neg, sub_limbs(bl.as_slice(), al.as_slice())),
            }
        }
    }

    pub fn sub_ref(&self, rhs: &Self) -> Self {
        if let (Self::Small(a), Self::Small(b)) = (self, rhs)
            && let Some(diff) = a.checked_sub(*b)
        {
            return Self::Small(diff);
        }
        self.add_ref(&rhs.negate())
    }

    pub fn mul_ref(&self, rhs: &Self) -> Self {
        if let (Self::Small(a), Self::Small(b)) = (self, rhs) {
            if let Some(prod) = a.checked_mul(*b) {
                return Self::Small(prod);
            }
            return Self::from_i128(i128::from(*a) * i128::from(*b));
        }
        if self.is_zero() || rhs.is_zero() {
            return Self::ZERO;
        }
        let neg = self.is_neg() != rhs.is_neg();
        let al = self.abs_limbs();
        let bl = rhs.abs_limbs();
        Self::from_limbs(neg, mul_limbs(al.as_slice(), bl.as_slice()))
    }

    /// Truncated integer division and remainder: `self = q * rhs + r`, `|r| < |rhs|`,
    /// `r` has the same sign as `self` (or is 0). Panics if `rhs == 0`.
    pub fn div_rem(&self, rhs: &Self) -> (Self, Self) {
        assert!(!rhs.is_zero(), "BigInt division by zero");
        if let (Self::Small(a), Self::Small(b)) = (self, rhs)
            && let (Some(q), Some(r)) = (a.checked_div(*b), a.checked_rem(*b))
        {
            return (Self::Small(q), Self::Small(r));
        }
        if self.is_zero() {
            return (Self::ZERO, Self::ZERO);
        }
        let al = self.abs_limbs();
        let bl = rhs.abs_limbs();
        let (ql, rl) = div_rem_limbs(al.as_slice(), bl.as_slice());
        let q_neg = self.is_neg() != rhs.is_neg();
        let r_neg = self.is_neg();
        (Self::from_limbs(q_neg, ql), Self::from_limbs(r_neg, rl))
    }

    /// Euclidean division (SMT-LIB2 `div` / `mod`): `0 <= r < |rhs|`, `self = q * rhs + r`.
    pub fn div_rem_euclid(&self, rhs: &Self) -> (Self, Self) {
        let (q, r) = self.div_rem(rhs);
        if r.is_neg() {
            if rhs.is_pos() {
                (q.sub_ref(&Self::ONE), r.add_ref(rhs))
            } else {
                (q.add_ref(&Self::ONE), r.sub_ref(rhs))
            }
        } else {
            (q, r)
        }
    }

    /// Greatest common divisor (always non-negative; `gcd(0, 0) == 0`).
    pub fn gcd(&self, rhs: &Self) -> Self {
        if let (Self::Small(a), Self::Small(b)) = (self, rhs) {
            return Self::from_u128(gcd_u128(u128::from(a.unsigned_abs()), u128::from(b.unsigned_abs())));
        }
        let mut a = self.abs();
        let mut b = rhs.abs();
        while !b.is_zero() {
            let (_, r) = a.div_rem(&b);
            a = b;
            b = r;
        }
        a
    }

    /// Parses a base-10 signed integer string (optional leading `-` or `+`).
    pub fn parse_dec(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s.is_empty() {
            return Err("empty integer literal".to_owned());
        }
        if let Ok(v) = s.parse::<i64>() {
            return Ok(Self::Small(v));
        }
        if let Ok(v) = s.parse::<i128>() {
            return Ok(Self::from_i128(v));
        }
        let (neg, digits) = if let Some(rest) = s.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = s.strip_prefix('+') {
            (false, rest)
        } else {
            (false, s)
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid integer literal `{s}`"));
        }
        let mut limbs: Vec<u32> = Vec::new();
        for b in digits.bytes() {
            let d = u64::from(b - b'0');
            let mut carry = d;
            for limb in &mut limbs {
                let prod = u64::from(*limb) * 10 + carry;
                *limb = prod as u32;
                carry = prod >> 32;
            }
            if carry != 0 {
                limbs.push(carry as u32);
            }
        }
        Ok(Self::from_limbs(neg, limbs))
    }

    /// Returns bit `idx` (0 = LSB) of the non-negative magnitude of `self`.
    pub fn bit(&self, idx: u32) -> bool {
        let limb_idx = (idx / 32) as usize;
        let bit_off = idx % 32;
        match self {
            Self::Small(v) => {
                let mag = v.unsigned_abs();
                if idx >= 64 { false } else { ((mag >> idx) & 1) != 0 }
            }
            Self::Big { limbs, .. } => {
                limbs.get(limb_idx).is_some_and(|&w| ((w >> bit_off) & 1) != 0)
            }
        }
    }

    /// Constructs a non-negative `BigInt` from little-endian bits (`bits[0]` = LSB).
    pub fn from_bits_lsb(bits: &[bool]) -> Self {
        let num_limbs = bits.len().div_ceil(32);
        let mut limbs = vec![0u32; num_limbs];
        for (i, &b) in bits.iter().enumerate() {
            if b {
                limbs[i / 32] |= 1u32 << (i % 32);
            }
        }
        Self::from_limbs(false, limbs)
    }

    /// Formats a bitvector value of `width` bits as `#x...` (if `width % 4 == 0`) or `#b...`.
    pub fn to_bv_smt2(&self, width: u32) -> String {
        if width > 0 && width.is_multiple_of(4) {
            let mut s = String::with_capacity(2 + (width / 4) as usize);
            s.push_str("#x");
            for nibble in (0..(width / 4)).rev() {
                let base = nibble * 4;
                let mut val = 0u8;
                for b in 0..4 {
                    if self.bit(base + b) {
                        val |= 1 << b;
                    }
                }
                s.push(char::from(if val < 10 { b'0' + val } else { b'a' + (val - 10) }));
            }
            s
        } else {
            let mut s = String::with_capacity(2 + width as usize);
            s.push_str("#b");
            for i in (0..width).rev() {
                s.push(if self.bit(i) { '1' } else { '0' });
            }
            s
        }
    }

    /// Formats as SMT-LIB2 integer literal: non-negative `42`, negative `(- 42)`.
    pub fn to_smt2(&self) -> String {
        if self.is_neg() {
            format!("(- {})", self.abs())
        } else {
            self.to_string()
        }
    }
}

impl PartialEq for BigInt {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Small(a), Self::Small(b)) => a == b,
            (
                Self::Big { neg: na, limbs: la },
                Self::Big { neg: nb, limbs: lb },
            ) => na == nb && la == lb,
            _ => false,
        }
    }
}

impl Eq for BigInt {}

impl Hash for BigInt {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Small(v) => {
                0u8.hash(state);
                v.hash(state);
            }
            Self::Big { neg, limbs } => {
                1u8.hash(state);
                neg.hash(state);
                limbs.hash(state);
            }
        }
    }
}

impl Ord for BigInt {
    fn cmp(&self, other: &Self) -> Ordering {
        if let (Self::Small(a), Self::Small(b)) = (self, other) {
            return a.cmp(b);
        }
        match (self.is_neg(), other.is_neg()) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => cmp_limbs(self.abs_limbs().as_slice(), other.abs_limbs().as_slice()),
            (true, true) => cmp_limbs(other.abs_limbs().as_slice(), self.abs_limbs().as_slice()),
        }
    }
}

impl PartialOrd for BigInt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for BigInt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Small(v) => write!(f, "{v}"),
            Self::Big { neg, limbs } => {
                if *neg {
                    f.write_str("-")?;
                }
                let mut tmp = limbs.clone();
                let mut chunks = Vec::new();
                while !tmp.is_empty() {
                    let rem = div_limbs_u32(&mut tmp, 1_000_000_000);
                    chunks.push(rem);
                }
                if let Some(top) = chunks.pop() {
                    write!(f, "{top}")?;
                    for c in chunks.into_iter().rev() {
                        write!(f, "{c:09}")?;
                    }
                } else {
                    f.write_str("0")?;
                }
                Ok(())
            }
        }
    }
}

impl From<i64> for BigInt {
    fn from(v: i64) -> Self {
        Self::Small(v)
    }
}

impl From<i128> for BigInt {
    fn from(v: i128) -> Self {
        Self::from_i128(v)
    }
}

impl Add for BigInt {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        self.add_ref(&rhs)
    }
}

impl Sub for BigInt {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        self.sub_ref(&rhs)
    }
}

impl Mul for BigInt {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        self.mul_ref(&rhs)
    }
}

impl Neg for BigInt {
    type Output = Self;
    fn neg(self) -> Self {
        self.negate()
    }
}

// --- Unsigned little-endian base-2^32 limb helpers ---

fn cmp_limbs(a: &[u32], b: &[u32]) -> Ordering {
    match a.len().cmp(&b.len()) {
        Ordering::Equal => {
            for i in (0..a.len()).rev() {
                match a[i].cmp(&b[i]) {
                    Ordering::Equal => {}
                    ord => return ord,
                }
            }
            Ordering::Equal
        }
        ord => ord,
    }
}

fn add_limbs(a: &[u32], b: &[u32]) -> Vec<u32> {
    let n = a.len().max(b.len());
    let mut out = Vec::with_capacity(n + 1);
    let mut carry = 0u64;
    for i in 0..n {
        let av = u64::from(*a.get(i).unwrap_or(&0));
        let bv = u64::from(*b.get(i).unwrap_or(&0));
        let sum = av + bv + carry;
        out.push(sum as u32);
        carry = sum >> 32;
    }
    if carry != 0 {
        out.push(carry as u32);
    }
    out
}

/// Requires `a >= b`.
fn sub_limbs(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (i, &a_limb) in a.iter().enumerate() {
        let av = i64::from(a_limb);
        let bv = i64::from(*b.get(i).unwrap_or(&0));
        let mut diff = av - bv - borrow;
        if diff < 0 {
            diff += 1i64 << 32;
            borrow = 1;
        } else {
            borrow = 0;
        }
        out.push(diff as u32);
    }
    while out.last() == Some(&0) {
        out.pop();
    }
    out
}

fn mul_limbs(a: &[u32], b: &[u32]) -> Vec<u32> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, &av) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, &bv) in b.iter().enumerate() {
            let cur = u64::from(out[i + j]) + u64::from(av) * u64::from(bv) + carry;
            out[i + j] = cur as u32;
            carry = cur >> 32;
        }
        out[i + b.len()] = carry as u32;
    }
    while out.last() == Some(&0) {
        out.pop();
    }
    out
}

fn div_limbs_u32(a: &mut Vec<u32>, d: u32) -> u32 {
    let mut rem = 0u64;
    let d64 = u64::from(d);
    for limb in a.iter_mut().rev() {
        let cur = (rem << 32) | u64::from(*limb);
        *limb = (cur / d64) as u32;
        rem = cur % d64;
    }
    while a.last() == Some(&0) {
        a.pop();
    }
    rem as u32
}

/// Binary long division on non-empty unsigned limbs (`b` must be non-empty).
fn div_rem_limbs(a: &[u32], b: &[u32]) -> (Vec<u32>, Vec<u32>) {
    debug_assert!(!b.is_empty());
    match cmp_limbs(a, b) {
        Ordering::Less => return (Vec::new(), a.to_vec()),
        Ordering::Equal => return (vec![1], Vec::new()),
        Ordering::Greater => {}
    }
    if b.len() == 1 {
        let mut q = a.to_vec();
        let r = div_limbs_u32(&mut q, b[0]);
        let rl = if r == 0 { Vec::new() } else { vec![r] };
        return (q, rl);
    }
    let total_bits = (a.len() - 1) * 32 + (32 - a[a.len() - 1].leading_zeros() as usize);
    let mut q = vec![0u32; a.len()];
    let mut r: Vec<u32> = Vec::with_capacity(b.len() + 1);
    for bit_idx in (0..total_bits).rev() {
        // r = (r << 1) | bit(a, bit_idx)
        let mut carry = (a[bit_idx / 32] >> (bit_idx % 32)) & 1;
        for limb in &mut r {
            let next_carry = *limb >> 31;
            *limb = (*limb << 1) | carry;
            carry = next_carry;
        }
        if carry != 0 {
            r.push(carry);
        }
        if cmp_limbs(&r, b) != Ordering::Less {
            r = sub_limbs(&r, b);
            q[bit_idx / 32] |= 1u32 << (bit_idx % 32);
        }
    }
    while q.last() == Some(&0) {
        q.pop();
    }
    while r.last() == Some(&0) {
        r.pop();
    }
    (q, r)
}

#[inline]
fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Exact arbitrary-precision rational number `num / den`.
///
/// Invariant: `den > 0`, `gcd(|num|, den) == 1`, and if `num == 0` then `den == 1`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BigRat {
    num: BigInt,
    den: BigInt,
}

impl BigRat {
    pub const ZERO: Self = Self { num: BigInt::ZERO, den: BigInt::ONE };
    pub const ONE: Self = Self { num: BigInt::ONE, den: BigInt::ONE };
    pub const NEG_ONE: Self = Self { num: BigInt::NEG_ONE, den: BigInt::ONE };

    #[inline]
    pub const fn from_i64(n: i64) -> Self {
        Self { num: BigInt::Small(n), den: BigInt::ONE }
    }

    pub fn from_bigint(n: BigInt) -> Self {
        Self { num: n, den: BigInt::ONE }
    }

    pub fn from_frac_i64(num: i64, den: i64) -> Self {
        assert!(den != 0, "BigRat denominator cannot be zero");
        if num == 0 {
            return Self::ZERO;
        }
        let n128 = i128::from(num);
        let d128 = i128::from(den);
        let (n128, d128) = if d128 < 0 { (-n128, -d128) } else { (n128, d128) };
        let g = gcd_u128(n128.unsigned_abs(), d128.unsigned_abs()) as i128;
        Self { num: BigInt::from_i128(n128 / g), den: BigInt::from_i128(d128 / g) }
    }

    pub fn new(num: BigInt, den: BigInt) -> Self {
        assert!(!den.is_zero(), "BigRat denominator cannot be zero");
        if num.is_zero() {
            return Self::ZERO;
        }
        if let (BigInt::Small(n), BigInt::Small(d)) = (&num, &den) {
            return Self::from_frac_i64(*n, *d);
        }
        let (num, den) = if den.is_neg() { (num.negate(), den.negate()) } else { (num, den) };
        let g = num.gcd(&den);
        if g.is_one() {
            Self { num, den }
        } else {
            let (nq, _) = num.div_rem(&g);
            let (dq, _) = den.div_rem(&g);
            Self { num: nq, den: dq }
        }
    }

    #[inline]
    pub fn num(&self) -> &BigInt {
        &self.num
    }

    #[inline]
    pub fn den(&self) -> &BigInt {
        &self.den
    }

    #[inline]
    pub fn is_zero(&self) -> bool {
        self.num.is_zero()
    }

    #[inline]
    pub fn is_one(&self) -> bool {
        self.num.is_one() && self.den.is_one()
    }

    #[inline]
    pub fn is_neg(&self) -> bool {
        self.num.is_neg()
    }

    #[inline]
    pub fn is_pos(&self) -> bool {
        self.num.is_pos()
    }

    #[inline]
    pub fn is_integer(&self) -> bool {
        self.den.is_one()
    }

    pub fn abs(&self) -> Self {
        Self { num: self.num.abs(), den: self.den.clone() }
    }

    pub fn negate(&self) -> Self {
        Self { num: self.num.negate(), den: self.den.clone() }
    }

    pub fn recip(&self) -> Self {
        assert!(!self.num.is_zero(), "BigRat reciprocal of zero");
        if self.num.is_neg() {
            Self { num: self.den.negate(), den: self.num.negate() }
        } else {
            Self { num: self.den.clone(), den: self.num.clone() }
        }
    }

    /// Largest integer `<= self`.
    pub fn floor(&self) -> BigInt {
        if self.den.is_one() {
            return self.num.clone();
        }
        let (q, r) = self.num.div_rem(&self.den);
        if r.is_neg() { q.sub_ref(&BigInt::ONE) } else { q }
    }

    /// Smallest integer `>= self`.
    pub fn ceil(&self) -> BigInt {
        if self.den.is_one() {
            return self.num.clone();
        }
        let (q, r) = self.num.div_rem(&self.den);
        if r.is_pos() { q.add_ref(&BigInt::ONE) } else { q }
    }

    pub fn add_ref(&self, rhs: &Self) -> Self {
        if self.is_zero() {
            return rhs.clone();
        }
        if rhs.is_zero() {
            return self.clone();
        }
        if let (
            BigInt::Small(an),
            BigInt::Small(ad),
            BigInt::Small(bn),
            BigInt::Small(bd),
        ) = (&self.num, &self.den, &rhs.num, &rhs.den)
        {
            if *ad == *bd {
                let num = i128::from(*an) + i128::from(*bn);
                if num == 0 {
                    return Self::ZERO;
                }
                let den = i128::from(*ad);
                let g = gcd_u128(num.unsigned_abs(), den.unsigned_abs()) as i128;
                return Self {
                    num: BigInt::from_i128(num / g),
                    den: BigInt::from_i128(den / g),
                };
            }
            if let (Some(p1), Some(p2), Some(den)) = (
                i128::from(*an).checked_mul(i128::from(*bd)),
                i128::from(*bn).checked_mul(i128::from(*ad)),
                i128::from(*ad).checked_mul(i128::from(*bd)),
            ) && let Some(num) = p1.checked_add(p2)
            {
                if num == 0 {
                    return Self::ZERO;
                }
                let g = gcd_u128(num.unsigned_abs(), den.unsigned_abs()) as i128;
                return Self {
                    num: BigInt::from_i128(num / g),
                    den: BigInt::from_i128(den / g),
                };
            }
        }
        let num = self.num.mul_ref(&rhs.den).add_ref(&rhs.num.mul_ref(&self.den));
        let den = self.den.mul_ref(&rhs.den);
        Self::new(num, den)
    }

    pub fn sub_ref(&self, rhs: &Self) -> Self {
        if rhs.is_zero() {
            return self.clone();
        }
        self.add_ref(&rhs.negate())
    }

    pub fn mul_ref(&self, rhs: &Self) -> Self {
        if self.is_zero() || rhs.is_zero() {
            return Self::ZERO;
        }
        if self.is_one() {
            return rhs.clone();
        }
        if rhs.is_one() {
            return self.clone();
        }
        if let (
            BigInt::Small(an),
            BigInt::Small(ad),
            BigInt::Small(bn),
            BigInt::Small(bd),
        ) = (&self.num, &self.den, &rhs.num, &rhs.den)
        {
            let g1 = gcd_u128(u128::from(an.unsigned_abs()), u128::from(bd.unsigned_abs())) as i128;
            let g2 = gcd_u128(u128::from(bn.unsigned_abs()), u128::from(ad.unsigned_abs())) as i128;
            let n1 = i128::from(*an) / g1;
            let d2 = i128::from(*bd) / g1;
            let n2 = i128::from(*bn) / g2;
            let d1 = i128::from(*ad) / g2;
            if let (Some(num), Some(den)) = (n1.checked_mul(n2), d1.checked_mul(d2)) {
                return Self { num: BigInt::from_i128(num), den: BigInt::from_i128(den) };
            }
        }
        Self::new(self.num.mul_ref(&rhs.num), self.den.mul_ref(&rhs.den))
    }

    pub fn div_ref(&self, rhs: &Self) -> Self {
        assert!(!rhs.is_zero(), "BigRat division by zero");
        if self.is_zero() {
            return Self::ZERO;
        }
        self.mul_ref(&rhs.recip())
    }

    /// Parses decimal or integer literal (`"42"`, `"-3.25"`, `"0.5"`).
    pub fn parse_decimal(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if let Some((whole, frac)) = s.split_once('.') {
            if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("invalid decimal literal `{s}`"));
            }
            let combined = format!("{whole}{frac}");
            let num = BigInt::parse_dec(&combined)?;
            let mut den = BigInt::ONE;
            let ten = BigInt::from_i64(10);
            for _ in 0..frac.len() {
                den = den.mul_ref(&ten);
            }
            Ok(Self::new(num, den))
        } else {
            Ok(Self::from_bigint(BigInt::parse_dec(s)?))
        }
    }

    /// Formats as SMT-LIB2 Real literal (`(/ p q)`, `(- (/ p q))`, `0.0`, etc.).
    pub fn to_smt2_real(&self) -> String {
        if self.den.is_one() {
            if self.num.is_neg() {
                format!("(- {}.0)", self.num.abs())
            } else {
                format!("{}.0", self.num)
            }
        } else if self.num.is_neg() {
            format!("(- (/ {}.0 {}.0))", self.num.abs(), self.den)
        } else {
            format!("(/ {}.0 {}.0)", self.num, self.den)
        }
    }
}

impl Ord for BigRat {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.den == other.den {
            return self.num.cmp(&other.num);
        }
        if let (
            BigInt::Small(an),
            BigInt::Small(ad),
            BigInt::Small(bn),
            BigInt::Small(bd),
        ) = (&self.num, &self.den, &other.num, &other.den)
            && let (Some(lhs), Some(rhs)) = (
                i128::from(*an).checked_mul(i128::from(*bd)),
                i128::from(*bn).checked_mul(i128::from(*ad)),
            )
        {
            return lhs.cmp(&rhs);
        }
        self.num.mul_ref(&other.den).cmp(&other.num.mul_ref(&self.den))
    }
}

impl PartialOrd for BigRat {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for BigRat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.den.is_one() {
            write!(f, "{}", self.num)
        } else {
            write!(f, "{}/{}", self.num, self.den)
        }
    }
}

impl From<i64> for BigRat {
    fn from(v: i64) -> Self {
        Self::from_i64(v)
    }
}

impl Add for BigRat {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        self.add_ref(&rhs)
    }
}

impl Sub for BigRat {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        self.sub_ref(&rhs)
    }
}

impl Mul for BigRat {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        self.mul_ref(&rhs)
    }
}

impl Div for BigRat {
    type Output = Self;
    fn div(self, rhs: Self) -> Self {
        self.div_ref(&rhs)
    }
}

impl Neg for BigRat {
    type Output = Self;
    fn neg(self) -> Self {
        self.negate()
    }
}

/// Infinitesimal rational `real + delta * ε` (with `0 < ε << 1`) for Dutertre–de Moura Simplex.
///
/// Encodes strict bounds seamlessly:
/// - `x < c`  iff `x <= (c, -1)`
/// - `x > c`  iff `x >= (c, +1)`
/// - `x <= c` iff `x <= (c, 0)`
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeltaRat {
    pub real: BigRat,
    pub delta: BigRat,
}

impl DeltaRat {
    pub const ZERO: Self = Self { real: BigRat::ZERO, delta: BigRat::ZERO };

    pub fn from_rat(r: BigRat) -> Self {
        Self { real: r, delta: BigRat::ZERO }
    }

    pub fn new(real: BigRat, delta: BigRat) -> Self {
        Self { real, delta }
    }

    pub fn add_ref(&self, rhs: &Self) -> Self {
        Self { real: self.real.add_ref(&rhs.real), delta: self.delta.add_ref(&rhs.delta) }
    }

    pub fn sub_ref(&self, rhs: &Self) -> Self {
        Self { real: self.real.sub_ref(&rhs.real), delta: self.delta.sub_ref(&rhs.delta) }
    }

    pub fn mul_rat(&self, k: &BigRat) -> Self {
        Self { real: self.real.mul_ref(k), delta: self.delta.mul_ref(k) }
    }

    pub fn div_rat(&self, k: &BigRat) -> Self {
        Self { real: self.real.div_ref(k), delta: self.delta.div_ref(k) }
    }

    pub fn eval(&self, eps: &BigRat) -> BigRat {
        self.real.add_ref(&self.delta.mul_ref(eps))
    }
}

impl Ord for DeltaRat {
    fn cmp(&self, other: &Self) -> Ordering {
        self.real.cmp(&other.real).then_with(|| self.delta.cmp(&other.delta))
    }
}

impl PartialOrd for DeltaRat {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for DeltaRat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.delta.is_zero() {
            write!(f, "{}", self.real)
        } else if self.delta.is_pos() {
            write!(f, "{}+{}*eps", self.real, self.delta)
        } else {
            write!(f, "{}{}*eps", self.real, self.delta)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bigint_overflow_and_division_roundtrip() {
        let a = BigInt::from_i64(i64::MAX);
        let b = a.add_ref(&BigInt::ONE);
        assert!(matches!(b, BigInt::Big { .. }));
        assert_eq!(b.sub_ref(&BigInt::ONE), a);
        assert_eq!(BigInt::from_i64(i64::MIN).negate(), BigInt::from_i128(-(i128::from(i64::MIN))));

        // Large multiplication + division roundtrip
        let p = BigInt::parse_dec("123456789012345678901234567890").unwrap();
        let q = BigInt::parse_dec("9876543210987654321").unwrap();
        let prod = p.mul_ref(&q);
        let (dq, dr) = prod.div_rem(&q);
        assert_eq!(dq, p);
        assert!(dr.is_zero());

        // Negative Euclidean div/mod matches SMT-LIB2 semantics
        let neg7 = BigInt::from_i64(-7);
        let pos3 = BigInt::from_i64(3);
        let (eq, er) = neg7.div_rem_euclid(&pos3);
        assert_eq!(eq, BigInt::from_i64(-3));
        assert_eq!(er, BigInt::from_i64(2));

        let neg3 = BigInt::from_i64(-3);
        let (eq2, er2) = neg7.div_rem_euclid(&neg3);
        assert_eq!(eq2, BigInt::from_i64(3));
        assert_eq!(er2, BigInt::from_i64(2));
    }

    #[test]
    fn bigrat_exact_arithmetic_and_floor_ceil() {
        let a = BigRat::from_frac_i64(1, 3);
        let b = BigRat::from_frac_i64(1, 6);
        assert_eq!(a.add_ref(&b), BigRat::from_frac_i64(1, 2));
        assert_eq!(a.sub_ref(&b), BigRat::from_frac_i64(1, 6));
        assert_eq!(a.div_ref(&b), BigRat::from_i64(2));
        assert_eq!(BigRat::parse_decimal("-3.25").unwrap(), BigRat::from_frac_i64(-13, 4));
        assert_eq!(BigRat::from_frac_i64(-13, 4).floor(), BigInt::from_i64(-4));
        assert_eq!(BigRat::from_frac_i64(-13, 4).ceil(), BigInt::from_i64(-3));
        assert_eq!(BigRat::from_frac_i64(7, 3).floor(), BigInt::from_i64(2));
        assert_eq!(BigRat::from_frac_i64(7, 3).ceil(), BigInt::from_i64(3));
    }

    #[test]
    fn delta_rat_ordering() {
        let two = DeltaRat::from_rat(BigRat::from_i64(2));
        let below_two = DeltaRat::new(BigRat::from_i64(2), BigRat::NEG_ONE);
        let above_two = DeltaRat::new(BigRat::from_i64(2), BigRat::ONE);
        assert!(below_two < two);
        assert!(two < above_two);
        assert_eq!(below_two.eval(&BigRat::from_frac_i64(1, 10)), BigRat::from_frac_i64(19, 10));
    }
}
