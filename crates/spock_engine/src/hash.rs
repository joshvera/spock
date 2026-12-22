//! Hashing words, as wyhash does: a folded 64x64->128 multiply per 16 bytes, two
//! instructions on AArch64 (`mul`, `umulh`), in two lanes that don't wait for each other.
//! Good enough spread for linear probing.

const K0: u64 = 0xa076_1d64_78bd_642f;
const K1: u64 = 0xe703_7ed1_a0b4_28db;
const K2: u64 = 0x8ebc_6af0_9c88_c6e3;
const K3: u64 = 0x5899_65cc_7537_4cc3;

#[inline(always)]
fn fold(a: u64, b: u64) -> u64 {
    let m = u128::from(a) * u128::from(b);
    (m as u64) ^ ((m >> 64) as u64)
}

/// The hash of `words`, read as 64-bit words, the last one alone if their number is odd.
#[inline]
pub fn words(words: &[u32]) -> u64 {
    let (pairs, last) = words.as_chunks::<2>();
    #[cfg(target_endian = "little")]
    let at = |i: usize| {
        // SAFETY: `pairs[i]` is 8 contiguous bytes inside `words`.
        unsafe { (pairs.as_ptr().add(i) as *const u64).read_unaligned() }
    };
    #[cfg(not(target_endian = "little"))]
    let at = |i: usize| u64::from(pairs[i][0]) | (u64::from(pairs[i][1]) << 32);
    let h = mix(K0 ^ words.len() as u64, pairs.len(), at);
    let h = match last {
        [last] => fold(h ^ u64::from(*last), K1),
        _ => h,
    };
    fold(h, K0 ^ K1)
}

/// The hash of `n` words, `at(0)` to `at(n - 1)`, from `seed`.
#[inline(always)]
pub(crate) fn words64(seed: u64, n: usize, at: impl Fn(usize) -> u64) -> u64 {
    fold(mix(seed, n, at), K0 ^ K1)
}

/// Fast aligned hash of `&[Word]` identical to `words(as_u32(w))` (which has `2 * w.len()` u32s,
/// or 2 zero u32s when empty).
#[inline]
pub(crate) fn state_words(w: &[crate::word::Word]) -> u64 {
    if w.is_empty() {
        return fold(mix(K0 ^ 2, 1, |_| 0), K0 ^ K1);
    }
    #[cfg(target_endian = "little")]
    {
        let seed = K0 ^ ((w.len() * 2) as u64);
        fold(mix(seed, w.len(), |i| w[i].raw()), K0 ^ K1)
    }
    #[cfg(not(target_endian = "little"))]
    {
        // SAFETY: Word is repr(transparent) u64.
        let u32s = unsafe { std::slice::from_raw_parts(w.as_ptr().cast::<u32>(), w.len() * 2) };
        words(u32s)
    }
}

/// Mixes `n` words into `seed`: wyhash's multiply of two words, each folding in what came
/// before, in two lanes four words at a time, then in one, two at a time, and the last word
/// alone. Specialized for `n <= 3` to skip the 2-lane setup multiply.
#[inline(always)]
fn mix(seed: u64, n: usize, at: impl Fn(usize) -> u64) -> u64 {
    match n {
        0 => seed,
        1 => fold(seed ^ at(0), K1),
        2 => fold(at(0) ^ K1, at(1) ^ seed),
        3 => {
            let h = fold(at(0) ^ K1, at(1) ^ seed);
            fold(h ^ at(2), K2)
        }
        4..=7 => {
            let (mut a, mut b) = (seed, seed ^ K2);
            let mut i = 0;
            while i + 4 <= n {
                a = fold(at(i) ^ K1, at(i + 1) ^ a);
                b = fold(at(i + 2) ^ K2, at(i + 3) ^ b);
                i += 4;
            }
            let mut h = fold(a ^ K0, b ^ K1);
            while i + 2 <= n {
                h = fold(at(i) ^ K1, at(i + 1) ^ h);
                i += 2;
            }
            if i < n {
                h = fold(h ^ at(i), K1);
            }
            h
        }
        _ => {
            let (mut a, mut b, mut c, mut d) = (seed, seed ^ K1, seed ^ K2, seed ^ K3);
            let mut i = 0;
            while i + 8 <= n {
                a = fold(at(i) ^ K1, at(i + 1) ^ a);
                b = fold(at(i + 2) ^ K2, at(i + 3) ^ b);
                c = fold(at(i + 4) ^ K3, at(i + 5) ^ c);
                d = fold(at(i + 6) ^ K0, at(i + 7) ^ d);
                i += 8;
            }
            let mut h = fold(fold(a ^ K0, b ^ K1), fold(c ^ K2, d ^ K3));
            while i + 2 <= n {
                h = fold(at(i) ^ K1, at(i + 1) ^ h);
                i += 2;
            }
            if i < n {
                h = fold(h ^ at(i), K1);
            }
            h
        }
    }
}

#[cfg(test)]
mod tests {
    use super::words;

    /// Words that differ in one bit, one word, their order or their number hash apart.
    #[test]
    fn near_words_hash_apart() {
        let mut seen = std::collections::HashSet::new();
        let mut count = 0;
        for n in 0..20u32 {
            let base: Vec<u32> = (0..n).map(|i| i * 7 + 1).collect();
            assert!(seen.insert(words(&base)));
            count += 1;
            for i in 0..n as usize {
                for bit in [0, 1, 31] {
                    let mut flipped = base.clone();
                    flipped[i] ^= 1 << bit;
                    assert!(seen.insert(words(&flipped)), "{n} words, word {i}, bit {bit}");
                    count += 1;
                }
                if i + 1 < n as usize {
                    let mut swapped = base.clone();
                    swapped.swap(i, i + 1);
                    assert!(seen.insert(words(&swapped)), "{n} words, swapped at {i}");
                    count += 1;
                }
            }
        }
        assert_eq!(seen.len(), count);
    }
}
