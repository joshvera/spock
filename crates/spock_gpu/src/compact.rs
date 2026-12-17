//! Sound, general constant-slot and dead-bitset-bit compaction on [`PackedProgram`] (RFD0010).
//!
//! Because Spock has a static type system and lowers all actions into explicit bitfield reads and
//! writes before GPU codegen, we can prove statically:
//! 1. Pure self-copy writes (`next[slot] = cur[slot]` before any prior write to `slot` in the same
//!    action) are no-ops and can be stripped.
//! 2. Any contiguous bit span that is never modified by any action, never dynamically indexed, and
//!    identical across all initial states is provably constant in every reachable state: fold its
//!    reads to exact constants and eliminate its bits.
//! 3. Any `BitSet64` field whose writes statically guarantee a strict subset `live_mask` of bits
//!    can ever become `1` (e.g. unreachable self-messages in `Set<Msg>` or `Map<Node, Set<Node>>`)
//!    only needs `live_mask.count_ones()` bits in packed state via [`ScalarKind::MaskedBitSet64`].
//!
//! Every transformation preserves an exact 1-to-1 bijection on reachable states (identical
//! distinct count, generated count, depth, invariants, step properties, and liveness verdicts).

use std::collections::HashMap;

use crate::{
    layout::{read_bits, write_bits},
    lower::{FieldWrite, FlatAction, PBinOp, PExpr, PackedProgram, PreStep, ScalarKind, StateRef},
};

/// Scatters contiguous low bits of `packed` into the bit positions set in `mask`.
#[inline]
pub fn scatter_bits(mut packed: u64, mut mask: u64) -> u64 {
    let mut out = 0u64;
    while mask != 0 {
        let lsb = mask & mask.wrapping_neg();
        if (packed & 1) != 0 {
            out |= lsb;
        }
        packed >>= 1;
        mask ^= lsb;
    }
    out
}

/// Gathers the bit positions set in `mask` from `logical` into contiguous low bits.
#[inline]
pub fn gather_bits(logical: u64, mut mask: u64) -> u64 {
    let mut packed = 0u64;
    let mut pos = 0u32;
    while mask != 0 {
        let lsb = mask & mask.wrapping_neg();
        if (logical & lsb) != 0 {
            packed |= 1u64 << pos;
        }
        mask ^= lsb;
        pos += 1;
    }
    packed
}

#[inline]
fn read_u64_bits(words: &[u32], bit_offset: u32, bits: u32) -> u64 {
    let lo = u64::from(read_bits(words, bit_offset, bits.min(32)));
    let hi =
        if bits > 32 { u64::from(read_bits(words, bit_offset + 32, bits - 32)) << 32 } else { 0 };
    lo | hi
}

#[inline]
fn write_u64_bits(words: &mut [u32], bit_offset: u32, bits: u32, val: u64) {
    write_bits(words, bit_offset, bits.min(32), val as u32);
    if bits > 32 {
        write_bits(words, bit_offset + 32, bits - 32, (val >> 32) as u32);
    }
}

/// Compacts `prog` and `init_packed` in place by eliminating provably constant bit spans and
/// unreachable bits of `BitSet64` fields. Returns the number of bits eliminated.
pub fn compact_packed_program(prog: &mut PackedProgram, init_packed: &mut [Vec<u32>]) -> u32 {
    let total_bits = prog.layout.total_bits as usize;
    if total_bits <= 1 || init_packed.is_empty() {
        return 0;
    }

    // Step 1: Strip pure identity self-copy writes (`next[off] = cur[off]` before any write to
    // `[off, off + w)` in the same action).
    for act in &mut prog.actions {
        let mut touched = vec![false; total_bits];
        strip_noop_writes(&mut act.writes, &mut touched);
    }

    // Step 2: Check which bits are constant across ALL initial states (and which are all-zero).
    let first = &init_packed[0];
    let mut init_const = vec![true; total_bits];
    let mut init_zero = vec![true; total_bits];
    for b in 0..total_bits {
        let v0 = read_bits(first, b as u32, 1);
        if v0 != 0 {
            init_zero[b] = false;
        }
        for st in &init_packed[1..] {
            if read_bits(st, b as u32, 1) != v0 {
                init_const[b] = false;
                init_zero[b] = false;
                break;
            }
        }
    }

    // Step 3: Collect all accessed intervals and mark written/dynamic bits + BitSet64 exclusivity.
    let mut is_written = vec![false; total_bits];
    let mut is_dynamic = vec![false; total_bits];
    let mut non_bitset_access = vec![false; total_bits];
    let mut bitset_spans: HashMap<usize, u32> = HashMap::new();
    let mut intervals: Vec<(usize, usize)> = Vec::new();

    for act in &prog.actions {
        for pre in &act.pre {
            match pre {
                PreStep::Guard(e) | PreStep::Let { val: e, .. } => {
                    collect_expr_intervals(
                        e,
                        &mut is_dynamic,
                        &mut non_bitset_access,
                        &mut bitset_spans,
                        &mut intervals,
                    );
                }
            }
        }
        collect_writes_intervals(
            &act.writes,
            &init_zero,
            &mut is_written,
            &mut is_dynamic,
            &mut non_bitset_access,
            &mut bitset_spans,
            &mut intervals,
        );
    }
    for (_, e) in &prog.invariants {
        collect_expr_intervals(
            e,
            &mut is_dynamic,
            &mut non_bitset_access,
            &mut bitset_spans,
            &mut intervals,
        );
    }
    for (_, e) in &prog.step_properties {
        collect_expr_intervals(
            e,
            &mut is_dynamic,
            &mut non_bitset_access,
            &mut bitset_spans,
            &mut intervals,
        );
    }
    for e in &prog.constraints {
        collect_expr_intervals(
            e,
            &mut is_dynamic,
            &mut non_bitset_access,
            &mut bitset_spans,
            &mut intervals,
        );
    }
    for e in &prog.step_constraints {
        collect_expr_intervals(
            e,
            &mut is_dynamic,
            &mut non_bitset_access,
            &mut bitset_spans,
            &mut intervals,
        );
    }
    if let Some(e) = &prog.terminal {
        collect_expr_intervals(
            e,
            &mut is_dynamic,
            &mut non_bitset_access,
            &mut bitset_spans,
            &mut intervals,
        );
    }
    if let Some(live) = &prog.liveness {
        for e in &live.state_preds {
            collect_expr_intervals(
                e,
                &mut is_dynamic,
                &mut non_bitset_access,
                &mut bitset_spans,
                &mut intervals,
            );
        }
        for e in &live.step_preds {
            collect_expr_intervals(
                e,
                &mut is_dynamic,
                &mut non_bitset_access,
                &mut bitset_spans,
                &mut intervals,
            );
        }
    }

    // Merge overlapping accessed intervals into disjoint minimal relocatable spans, and cover
    // any unaccessed gaps with single-bit spans so every non-constant bit is preserved.
    intervals.retain(|&(lo, hi)| lo < hi && hi <= total_bits);
    intervals.sort_unstable();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (lo, hi) in intervals {
        if let Some(last) = spans.last_mut()
            && lo < last.1
        {
            last.1 = last.1.max(hi);
        } else {
            spans.push((lo, hi));
        }
    }

    let mut full_spans: Vec<(usize, usize)> = Vec::new();
    let mut cursor = 0usize;
    for (lo, hi) in spans {
        for b in cursor..lo {
            full_spans.push((b, b + 1));
        }
        full_spans.push((lo, hi));
        cursor = hi;
    }
    for b in cursor..total_bits {
        full_spans.push((b, b + 1));
    }

    // Step 3b: Sound over-approximation of reachable bits for exclusive non-constant `BitSet64`
    // spans. Any bit proven always 0 across all initial states and all action writes is omitted
    // from packed state via `ScalarKind::MaskedBitSet64`.
    let mut bitset_masks: HashMap<u32, (u32, u64)> = HashMap::new();
    for &(lo, hi) in &full_spans {
        let width = (hi - lo) as u32;
        if width <= 1 || width > 64 {
            continue;
        }
        let is_const = (lo..hi).all(|b| init_const[b] && !is_written[b] && !is_dynamic[b]);
        if is_const {
            continue;
        }
        if (lo..hi).any(|b| is_dynamic[b] || non_bitset_access[b]) {
            continue;
        }
        if bitset_spans.get(&lo).copied() != Some(width) {
            continue;
        }
        let mut mask = 0u64;
        for st in init_packed.iter() {
            mask |= read_u64_bits(st, lo as u32, width);
        }
        let full_mask = if width == 64 { u64::MAX } else { (1u64 << width) - 1 };
        let mut bounded = true;
        for act in &prog.actions {
            if !analyze_action_bitset_writes(act, lo as u32, &mut mask) {
                bounded = false;
                break;
            }
            if (mask & full_mask) == full_mask {
                bounded = false;
                break;
            }
        }
        if bounded {
            let live_mask = mask & full_mask;
            let live_bits = live_mask.count_ones();
            if live_bits > 0 && live_bits < width {
                bitset_masks.insert(lo as u32, (live_bits, live_mask));
            }
        }
    }

    // Step 4: Determine which spans are provably constant and assign tight new bit offsets to
    // all remaining live spans.
    // Tuple: (old_lo, old_hi, new_lo, Option<live_mask>)
    let mut live_spans: Vec<(usize, usize, u32, Option<u64>)> = Vec::new();
    let mut new_total_bits: u32 = 0;

    for &(lo, hi) in &full_spans {
        let constant = (lo..hi).all(|b| init_const[b] && !is_written[b] && !is_dynamic[b]);
        if constant {
            continue;
        }
        if let Some(&(live_bits, live_mask)) = bitset_masks.get(&(lo as u32)) {
            live_spans.push((lo, hi, new_total_bits, Some(live_mask)));
            new_total_bits += live_bits;
        } else {
            live_spans.push((lo, hi, new_total_bits, None));
            new_total_bits += (hi - lo) as u32;
        }
    }

    // Keep at least 1 bit so `STATE_WORDS >= 1` and dense/quot32 kernels never see 0-bit states.
    if new_total_bits == 0 || new_total_bits as usize >= total_bits {
        return 0;
    }

    // Build bit-index remap table: `u32::MAX` means the bit was eliminated as constant.
    let mut bit_remap = vec![u32::MAX; total_bits];
    for &(lo, hi, new_lo, mask_opt) in &live_spans {
        if mask_opt.is_some() {
            // Only the base offset `lo` is referenced for exclusive BitSet64 spans.
            bit_remap[lo] = new_lo;
        } else {
            for (offset, slot) in bit_remap[lo..hi].iter_mut().enumerate() {
                *slot = new_lo + offset as u32;
            }
        }
    }

    let first_snapshot = first.clone();

    // Step 5: Rewrite all expressions and writes in `prog`.
    for act in &mut prog.actions {
        rewrite_action(act, &bit_remap, &bitset_masks, &first_snapshot);
    }
    for (_, e) in &mut prog.invariants {
        rewrite_expr(e, &bit_remap, &bitset_masks, &first_snapshot);
    }
    for (_, e) in &mut prog.step_properties {
        rewrite_expr(e, &bit_remap, &bitset_masks, &first_snapshot);
    }
    for e in &mut prog.constraints {
        rewrite_expr(e, &bit_remap, &bitset_masks, &first_snapshot);
    }
    for e in &mut prog.step_constraints {
        rewrite_expr(e, &bit_remap, &bitset_masks, &first_snapshot);
    }
    if let Some(e) = &mut prog.terminal {
        rewrite_expr(e, &bit_remap, &bitset_masks, &first_snapshot);
    }
    if let Some(live) = &mut prog.liveness {
        for e in &mut live.state_preds {
            rewrite_expr(e, &bit_remap, &bitset_masks, &first_snapshot);
        }
        for e in &mut live.step_preds {
            rewrite_expr(e, &bit_remap, &bitset_masks, &first_snapshot);
        }
    }

    // Step 6: Repack every initial state into the compacted layout.
    let new_words = (new_total_bits as usize).div_ceil(32).max(1);
    for st in init_packed.iter_mut() {
        let mut dst = vec![0u32; new_words];
        for &(lo, hi, new_lo, mask_opt) in &live_spans {
            if let Some(live_mask) = mask_opt {
                let raw = read_u64_bits(st, lo as u32, (hi - lo) as u32);
                let packed = gather_bits(raw, live_mask);
                write_u64_bits(&mut dst, new_lo, live_mask.count_ones(), packed);
            } else {
                let mut rem = (hi - lo) as u32;
                let mut src_off = lo as u32;
                let mut dst_off = new_lo;
                while rem > 0 {
                    let chunk = rem.min(32);
                    let bits = read_bits(st, src_off, chunk);
                    write_bits(&mut dst, dst_off, chunk, bits);
                    src_off += chunk;
                    dst_off += chunk;
                    rem -= chunk;
                }
            }
        }
        *st = dst;
    }

    let saved = (total_bits as u32) - new_total_bits;
    prog.layout.total_bits = new_total_bits;
    prog.layout.words = new_words;
    saved
}

/// Abstract domain for a bitset expression relative to a target `BitSet64` field `field_lo`:
/// `(inherits_cur_field, extra_1_bits)` means every `1` bit in the expression's value is either
/// already set in `cur[field_lo]` (if `inherits_cur_field`) or set in `extra_1_bits`.
type BitSetBound = (bool, u64);

fn analyze_action_bitset_writes(act: &FlatAction, field_lo: u32, mask: &mut u64) -> bool {
    let mut env: Vec<(u32, Option<BitSetBound>, Option<u64>)> = Vec::new();
    for pre in &act.pre {
        if let PreStep::Let { var, val } = pre {
            let b = expr_may_set_bits(val, field_lo, &env);
            let im = expr_small_int_mask(val, &env);
            env.push((*var, b, im));
        }
    }
    analyze_writes_bitset(&act.writes, field_lo, &mut env, mask)
}

fn analyze_writes_bitset(
    writes: &[FieldWrite],
    field_lo: u32,
    env: &mut Vec<(u32, Option<BitSetBound>, Option<u64>)>,
    mask: &mut u64,
) -> bool {
    let saved_len = env.len();
    let mut ok = true;
    for w in writes {
        match w {
            FieldWrite::Scalar { bit_offset, value, .. } if *bit_offset == field_lo => {
                match expr_may_set_bits(value, field_lo, env) {
                    Some((_, extra)) => *mask |= extra,
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            FieldWrite::Cond { then, otherwise, .. } => {
                if !analyze_writes_bitset(then, field_lo, env, mask)
                    || !analyze_writes_bitset(otherwise, field_lo, env, mask)
                {
                    ok = false;
                    break;
                }
            }
            FieldWrite::Let { var, val, .. } => {
                let b = expr_may_set_bits(val, field_lo, env);
                let im = expr_small_int_mask(val, env);
                env.push((*var, b, im));
            }
            _ => {}
        }
    }
    env.truncate(saved_len);
    ok
}

fn expr_may_set_bits(
    expr: &PExpr,
    field_lo: u32,
    env: &[(u32, Option<BitSetBound>, Option<u64>)],
) -> Option<BitSetBound> {
    match expr {
        PExpr::Bits(b) => Some((false, *b)),
        PExpr::Int(n) => Some((false, *n as u64)),
        PExpr::Var(id) => env.iter().rev().find(|(v, _, _)| v == id).and_then(|(_, b, _)| *b),
        PExpr::Read { which: StateRef::Cur, bit_offset, kind: ScalarKind::BitSet64 { .. } }
            if *bit_offset == field_lo =>
        {
            Some((true, 0))
        }
        PExpr::BitSingleton { idx, domain_len } => {
            let idx_mask = expr_small_int_mask(idx, env)?;
            let dom_mask = if *domain_len >= 64 { u64::MAX } else { (1u64 << *domain_len) - 1 };
            Some((false, idx_mask & dom_mask))
        }
        PExpr::Bin { op: PBinOp::BitOr, lhs, rhs } => {
            let (la, lb) = expr_may_set_bits(lhs, field_lo, env)?;
            let (ra, rb) = expr_may_set_bits(rhs, field_lo, env)?;
            Some((la || ra, lb | rb))
        }
        PExpr::Bin { op: PBinOp::BitDiff, lhs, .. } => expr_may_set_bits(lhs, field_lo, env),
        PExpr::Bin { op: PBinOp::BitAnd, lhs, rhs } => {
            let l = expr_may_set_bits(lhs, field_lo, env);
            let r = expr_may_set_bits(rhs, field_lo, env);
            match (l, r) {
                (Some((false, lb)), Some((false, rb))) => Some((false, lb & rb)),
                (Some((la, lb)), _) => Some((la, lb)),
                (_, Some((ra, rb))) => Some((ra, rb)),
                (None, None) => None,
            }
        }
        PExpr::If { then, otherwise, .. } => {
            let (ta, tb) = expr_may_set_bits(then, field_lo, env)?;
            let (ea, eb) = expr_may_set_bits(otherwise, field_lo, env)?;
            Some((ta || ea, tb | eb))
        }
        PExpr::Let { var, val, body } => {
            let b = expr_may_set_bits(val, field_lo, env);
            let im = expr_small_int_mask(val, env);
            let mut next_env = env.to_vec();
            next_env.push((*var, b, im));
            expr_may_set_bits(body, field_lo, &next_env)
        }
        _ => None,
    }
}

/// Sound over-approximation of all integer values in `0..64` that `expr` can evaluate to,
/// returned as a 64-bit mask where bit `k` means `expr` may evaluate to `k`. Returns `None` if
/// `expr` may produce values outside `0..64` or cannot be bounded statically.
fn expr_small_int_mask(
    expr: &PExpr,
    env: &[(u32, Option<BitSetBound>, Option<u64>)],
) -> Option<u64> {
    match expr {
        PExpr::Int(k) if (0..64).contains(k) => Some(1u64 << (*k as u32)),
        PExpr::Bool(b) => Some(1u64 << u32::from(*b)),
        PExpr::Var(id) => env.iter().rev().find(|(v, _, _)| v == id).and_then(|(_, _, m)| *m),
        PExpr::Read { kind, .. } => match *kind {
            ScalarKind::Bool => Some(0b11),
            ScalarKind::Enum { count, .. } if count > 0 && count <= 64 => {
                Some(if count == 64 { u64::MAX } else { (1u64 << count) - 1 })
            }
            ScalarKind::Range { lo, hi, .. } if lo >= 0 && hi >= lo && hi < 64 => {
                let mut m = 0u64;
                for v in lo..=hi {
                    m |= 1u64 << (v as u32);
                }
                Some(m)
            }
            ScalarKind::UnsignedInt { bits } | ScalarKind::Nat { bits } if bits <= 6 => {
                let n = 1u32 << bits;
                Some(if n == 64 { u64::MAX } else { (1u64 << n) - 1 })
            }
            ScalarKind::RawBits { bits } if bits <= 6 => {
                let n = 1u32 << bits;
                Some(if n == 64 { u64::MAX } else { (1u64 << n) - 1 })
            }
            _ => None,
        },
        PExpr::If { then, otherwise, .. } => {
            Some(expr_small_int_mask(then, env)? | expr_small_int_mask(otherwise, env)?)
        }
        PExpr::Let { var, val, body } => {
            let im = expr_small_int_mask(val, env);
            let mut next_env = env.to_vec();
            next_env.push((*var, None, im));
            expr_small_int_mask(body, &next_env)
        }
        PExpr::Bin { op: op @ (PBinOp::Add | PBinOp::Mul), lhs, rhs } => {
            let mut lm = expr_small_int_mask(lhs, env)?;
            let rm_orig = expr_small_int_mask(rhs, env)?;
            let mut out = 0u64;
            while lm != 0 {
                let a = lm.trailing_zeros();
                lm &= lm - 1;
                let mut rm = rm_orig;
                while rm != 0 {
                    let b = rm.trailing_zeros();
                    rm &= rm - 1;
                    let v = match op {
                        PBinOp::Add => a + b,
                        PBinOp::Mul => a * b,
                        _ => unreachable!(),
                    };
                    if v >= 64 {
                        return None;
                    }
                    out |= 1u64 << v;
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn mark_range(flags: &mut [bool], lo: usize, width: usize) {
    let hi = (lo + width).min(flags.len());
    for f in &mut flags[lo..hi] {
        *f = true;
    }
}

fn range_any(flags: &[bool], lo: usize, width: usize) -> bool {
    let hi = (lo + width).min(flags.len());
    flags[lo..hi].iter().any(|&b| b)
}

fn strip_noop_writes(writes: &mut Vec<FieldWrite>, touched: &mut [bool]) {
    let mut kept = Vec::with_capacity(writes.len());
    for mut w in writes.drain(..) {
        match &mut w {
            FieldWrite::Scalar { bit_offset, kind, value, .. } => {
                let lo = *bit_offset as usize;
                let width = kind.bits() as usize;
                let is_self_copy = matches!(
                    value,
                    PExpr::Read { which: StateRef::Cur, bit_offset: roff, kind: rkind }
                        if *roff == *bit_offset && *rkind == *kind
                );
                if is_self_copy && !range_any(touched, lo, width) {
                    continue;
                }
                mark_range(touched, lo, width);
                kept.push(w);
            }
            FieldWrite::Indexed { base_offset, stride_bits, count, .. } => {
                mark_range(touched, *base_offset as usize, (*stride_bits * *count) as usize);
                kept.push(w);
            }
            FieldWrite::RemoveKey { base_offset, slot_bits, count, .. } => {
                mark_range(touched, *base_offset as usize, (*slot_bits * *count) as usize);
                kept.push(w);
            }
            FieldWrite::ZeroBits { bit_offset, width } => {
                mark_range(touched, *bit_offset as usize, *width as usize);
                kept.push(w);
            }
            FieldWrite::Cond { then, otherwise, .. } => {
                let mut t_touched = touched.to_vec();
                let mut o_touched = touched.to_vec();
                strip_noop_writes(then, &mut t_touched);
                strip_noop_writes(otherwise, &mut o_touched);
                for (dst, (a, b)) in touched.iter_mut().zip(t_touched.into_iter().zip(o_touched)) {
                    *dst = a || b;
                }
                if !then.is_empty() || !otherwise.is_empty() {
                    kept.push(w);
                }
            }
            FieldWrite::Let { .. } => {
                kept.push(w);
            }
        }
    }
    *writes = kept;
}

fn record_scalar_access(
    lo: usize,
    kind: ScalarKind,
    non_bitset_access: &mut [bool],
    bitset_spans: &mut HashMap<usize, u32>,
) {
    let w = kind.bits();
    if let ScalarKind::BitSet64 { bits } = kind {
        match bitset_spans.get(&lo) {
            Some(&prev) if prev != bits => {
                mark_range(non_bitset_access, lo, w.max(prev) as usize);
            }
            None => {
                bitset_spans.insert(lo, bits);
            }
            _ => {}
        }
    } else {
        mark_range(non_bitset_access, lo, w as usize);
    }
}

fn collect_expr_intervals(
    expr: &PExpr,
    is_dynamic: &mut [bool],
    non_bitset_access: &mut [bool],
    bitset_spans: &mut HashMap<usize, u32>,
    intervals: &mut Vec<(usize, usize)>,
) {
    match expr {
        PExpr::Bool(_) | PExpr::Int(_) | PExpr::Bits(_) | PExpr::Var(_) => {}
        PExpr::Read { bit_offset, kind, .. } => {
            let lo = *bit_offset as usize;
            let hi = lo + kind.bits() as usize;
            record_scalar_access(lo, *kind, non_bitset_access, bitset_spans);
            intervals.push((lo, hi));
        }
        PExpr::ReadIndexed { base_offset, stride_bits, count, index, .. } => {
            let lo = *base_offset as usize;
            let w = (*stride_bits * *count) as usize;
            mark_range(is_dynamic, lo, w);
            mark_range(non_bitset_access, lo, w);
            intervals.push((lo, lo + w));
            collect_expr_intervals(index, is_dynamic, non_bitset_access, bitset_spans, intervals);
        }
        PExpr::HasKey { base_offset, slot_bits, count, index, .. } => {
            let lo = *base_offset as usize;
            let w = (*slot_bits * *count) as usize;
            mark_range(is_dynamic, lo, w);
            mark_range(non_bitset_access, lo, w);
            intervals.push((lo, lo + w));
            collect_expr_intervals(index, is_dynamic, non_bitset_access, bitset_spans, intervals);
        }
        PExpr::MapLen { base_offset, slot_bits, count, .. } => {
            let lo = *base_offset as usize;
            let w = (*slot_bits * *count) as usize;
            mark_range(is_dynamic, lo, w);
            mark_range(non_bitset_access, lo, w);
            intervals.push((lo, lo + w));
        }
        PExpr::Not(e)
        | PExpr::Neg(e)
        | PExpr::ToNat(e)
        | PExpr::BitLen(e)
        | PExpr::BitSingleton { idx: e, .. }
        | PExpr::ExtractBits { val: e, .. }
        | PExpr::BitExtremum { set: e, .. }
        | PExpr::CheckSeqCap { len: e, .. } => {
            collect_expr_intervals(e, is_dynamic, non_bitset_access, bitset_spans, intervals);
        }
        PExpr::Bin { lhs, rhs, .. }
        | PExpr::BitIn { idx: lhs, set: rhs, .. }
        | PExpr::BitRange { lo: lhs, hi: rhs, .. } => {
            collect_expr_intervals(lhs, is_dynamic, non_bitset_access, bitset_spans, intervals);
            collect_expr_intervals(rhs, is_dynamic, non_bitset_access, bitset_spans, intervals);
        }
        PExpr::If { cond, then, otherwise } => {
            collect_expr_intervals(cond, is_dynamic, non_bitset_access, bitset_spans, intervals);
            collect_expr_intervals(then, is_dynamic, non_bitset_access, bitset_spans, intervals);
            collect_expr_intervals(
                otherwise,
                is_dynamic,
                non_bitset_access,
                bitset_spans,
                intervals,
            );
        }
        PExpr::Let { val, body, .. } => {
            collect_expr_intervals(val, is_dynamic, non_bitset_access, bitset_spans, intervals);
            collect_expr_intervals(body, is_dynamic, non_bitset_access, bitset_spans, intervals);
        }
        PExpr::QuantRange { lo, hi, body, .. } => {
            collect_expr_intervals(lo, is_dynamic, non_bitset_access, bitset_spans, intervals);
            collect_expr_intervals(hi, is_dynamic, non_bitset_access, bitset_spans, intervals);
            collect_expr_intervals(body, is_dynamic, non_bitset_access, bitset_spans, intervals);
        }
        PExpr::PackBits { parts } => {
            for (_, _, e) in parts {
                collect_expr_intervals(e, is_dynamic, non_bitset_access, bitset_spans, intervals);
            }
        }
        PExpr::QuantBits { words, body, .. } => {
            for e in words {
                collect_expr_intervals(e, is_dynamic, non_bitset_access, bitset_spans, intervals);
            }
            collect_expr_intervals(body, is_dynamic, non_bitset_access, bitset_spans, intervals);
        }
        PExpr::BitVecOp { a, b, .. }
        | PExpr::FloatOp { a, b, .. }
        | PExpr::RationalOp { a, b, .. } => {
            collect_expr_intervals(a, is_dynamic, non_bitset_access, bitset_spans, intervals);
            if let Some(b) = b {
                collect_expr_intervals(b, is_dynamic, non_bitset_access, bitset_spans, intervals);
            }
        }
    }
}

fn collect_writes_intervals(
    writes: &[FieldWrite],
    init_zero: &[bool],
    is_written: &mut [bool],
    is_dynamic: &mut [bool],
    non_bitset_access: &mut [bool],
    bitset_spans: &mut HashMap<usize, u32>,
    intervals: &mut Vec<(usize, usize)>,
) {
    for w in writes {
        match w {
            FieldWrite::Scalar { bit_offset, kind, value, .. } => {
                let lo = *bit_offset as usize;
                let width = kind.bits() as usize;
                mark_range(is_written, lo, width);
                record_scalar_access(lo, *kind, non_bitset_access, bitset_spans);
                intervals.push((lo, lo + width));
                collect_expr_intervals(
                    value,
                    is_dynamic,
                    non_bitset_access,
                    bitset_spans,
                    intervals,
                );
            }
            FieldWrite::Indexed { base_offset, stride_bits, count, index, value, .. } => {
                let lo = *base_offset as usize;
                let width = (*stride_bits * *count) as usize;
                mark_range(is_written, lo, width);
                mark_range(is_dynamic, lo, width);
                mark_range(non_bitset_access, lo, width);
                intervals.push((lo, lo + width));
                collect_expr_intervals(
                    index,
                    is_dynamic,
                    non_bitset_access,
                    bitset_spans,
                    intervals,
                );
                collect_expr_intervals(
                    value,
                    is_dynamic,
                    non_bitset_access,
                    bitset_spans,
                    intervals,
                );
            }
            FieldWrite::RemoveKey { base_offset, slot_bits, count, index } => {
                let lo = *base_offset as usize;
                let width = (*slot_bits * *count) as usize;
                mark_range(is_written, lo, width);
                mark_range(is_dynamic, lo, width);
                mark_range(non_bitset_access, lo, width);
                intervals.push((lo, lo + width));
                collect_expr_intervals(
                    index,
                    is_dynamic,
                    non_bitset_access,
                    bitset_spans,
                    intervals,
                );
            }
            FieldWrite::ZeroBits { bit_offset, width } => {
                let lo = *bit_offset as usize;
                let w = *width as usize;
                let hi = (lo + w).min(init_zero.len());
                if !init_zero[lo..hi].iter().all(|&z| z) {
                    mark_range(is_written, lo, w);
                }
                mark_range(non_bitset_access, lo, w);
                intervals.push((lo, lo + w));
            }
            FieldWrite::Cond { cond, then, otherwise } => {
                collect_expr_intervals(
                    cond,
                    is_dynamic,
                    non_bitset_access,
                    bitset_spans,
                    intervals,
                );
                collect_writes_intervals(
                    then,
                    init_zero,
                    is_written,
                    is_dynamic,
                    non_bitset_access,
                    bitset_spans,
                    intervals,
                );
                collect_writes_intervals(
                    otherwise,
                    init_zero,
                    is_written,
                    is_dynamic,
                    non_bitset_access,
                    bitset_spans,
                    intervals,
                );
            }
            FieldWrite::Let { val, .. } => {
                collect_expr_intervals(val, is_dynamic, non_bitset_access, bitset_spans, intervals);
            }
        }
    }
}

fn const_expr_for_read(init0: &[u32], bit_offset: u32, kind: ScalarKind) -> PExpr {
    match kind {
        ScalarKind::Bool => PExpr::Bool(read_bits(init0, bit_offset, 1) != 0),
        ScalarKind::Range { lo, bits, .. } => {
            PExpr::Int(lo + i64::from(read_bits(init0, bit_offset, bits)))
        }
        ScalarKind::SignedInt { bits } => {
            let bias = 1i64 << (bits - 1);
            PExpr::Int(i64::from(read_bits(init0, bit_offset, bits)) - bias)
        }
        ScalarKind::UnsignedInt { bits }
        | ScalarKind::Nat { bits }
        | ScalarKind::Enum { bits, .. }
        | ScalarKind::RawBits { bits } => PExpr::Int(i64::from(read_bits(init0, bit_offset, bits))),
        ScalarKind::BitSet64 { bits } => PExpr::Bits(read_u64_bits(init0, bit_offset, bits)),
        ScalarKind::MaskedBitSet64 { bits, live_mask } => {
            PExpr::Bits(scatter_bits(read_u64_bits(init0, bit_offset, bits), live_mask))
        }
        ScalarKind::RawBits64 => PExpr::Bits(read_u64_bits(init0, bit_offset, 64)),
    }
}

fn rewrite_action(
    act: &mut FlatAction,
    bit_remap: &[u32],
    bitset_masks: &HashMap<u32, (u32, u64)>,
    init0: &[u32],
) {
    for pre in &mut act.pre {
        match pre {
            PreStep::Guard(e) | PreStep::Let { val: e, .. } => {
                rewrite_expr(e, bit_remap, bitset_masks, init0);
            }
        }
    }
    rewrite_writes(&mut act.writes, bit_remap, bitset_masks, init0);
}

fn rewrite_writes(
    writes: &mut Vec<FieldWrite>,
    bit_remap: &[u32],
    bitset_masks: &HashMap<u32, (u32, u64)>,
    init0: &[u32],
) {
    let mut out = Vec::with_capacity(writes.len());
    for mut w in writes.drain(..) {
        match &mut w {
            FieldWrite::Scalar { bit_offset, kind, value, .. } => {
                rewrite_expr(value, bit_remap, bitset_masks, init0);
                let old_off = *bit_offset;
                let new_off = bit_remap[old_off as usize];
                debug_assert_ne!(new_off, u32::MAX, "written bit must remain live");
                if let Some(&(live_bits, live_mask)) = bitset_masks.get(&old_off) {
                    *kind = ScalarKind::MaskedBitSet64 { bits: live_bits, live_mask };
                }
                *bit_offset = new_off;
                out.push(w);
            }
            FieldWrite::Indexed { base_offset, index, value, .. } => {
                rewrite_expr(index, bit_remap, bitset_masks, init0);
                rewrite_expr(value, bit_remap, bitset_masks, init0);
                let new_off = bit_remap[*base_offset as usize];
                debug_assert_ne!(new_off, u32::MAX, "indexed base must remain live");
                *base_offset = new_off;
                out.push(w);
            }
            FieldWrite::RemoveKey { base_offset, index, .. } => {
                rewrite_expr(index, bit_remap, bitset_masks, init0);
                let new_off = bit_remap[*base_offset as usize];
                debug_assert_ne!(new_off, u32::MAX, "remove_key base must remain live");
                *base_offset = new_off;
                out.push(w);
            }
            FieldWrite::ZeroBits { bit_offset, width } => {
                if *width == 0 {
                    continue;
                }
                let new_off = bit_remap[*bit_offset as usize];
                if new_off == u32::MAX {
                    continue;
                }
                *bit_offset = new_off;
                out.push(w);
            }
            FieldWrite::Cond { cond, then, otherwise } => {
                rewrite_expr(cond, bit_remap, bitset_masks, init0);
                rewrite_writes(then, bit_remap, bitset_masks, init0);
                rewrite_writes(otherwise, bit_remap, bitset_masks, init0);
                out.push(w);
            }
            FieldWrite::Let { val, .. } => {
                rewrite_expr(val, bit_remap, bitset_masks, init0);
                out.push(w);
            }
        }
    }
    *writes = out;
}

fn rewrite_expr(
    expr: &mut PExpr,
    bit_remap: &[u32],
    bitset_masks: &HashMap<u32, (u32, u64)>,
    init0: &[u32],
) {
    match expr {
        PExpr::Bool(_) | PExpr::Int(_) | PExpr::Bits(_) | PExpr::Var(_) => {}
        PExpr::Read { bit_offset, kind, .. } => {
            let old_off = *bit_offset;
            let new_off = bit_remap[old_off as usize];
            if new_off == u32::MAX {
                *expr = const_expr_for_read(init0, old_off, *kind);
            } else {
                if let Some(&(live_bits, live_mask)) = bitset_masks.get(&old_off) {
                    *kind = ScalarKind::MaskedBitSet64 { bits: live_bits, live_mask };
                }
                *bit_offset = new_off;
            }
        }
        PExpr::ReadIndexed { base_offset, index, .. } => {
            rewrite_expr(index, bit_remap, bitset_masks, init0);
            let new_off = bit_remap[*base_offset as usize];
            debug_assert_ne!(new_off, u32::MAX);
            *base_offset = new_off;
        }
        PExpr::HasKey { base_offset, index, .. } => {
            rewrite_expr(index, bit_remap, bitset_masks, init0);
            let new_off = bit_remap[*base_offset as usize];
            debug_assert_ne!(new_off, u32::MAX);
            *base_offset = new_off;
        }
        PExpr::MapLen { base_offset, .. } => {
            let new_off = bit_remap[*base_offset as usize];
            debug_assert_ne!(new_off, u32::MAX);
            *base_offset = new_off;
        }
        PExpr::Not(e)
        | PExpr::Neg(e)
        | PExpr::ToNat(e)
        | PExpr::BitLen(e)
        | PExpr::BitSingleton { idx: e, .. }
        | PExpr::ExtractBits { val: e, .. }
        | PExpr::BitExtremum { set: e, .. }
        | PExpr::CheckSeqCap { len: e, .. } => {
            rewrite_expr(e, bit_remap, bitset_masks, init0);
        }
        PExpr::Bin { lhs, rhs, .. }
        | PExpr::BitIn { idx: lhs, set: rhs, .. }
        | PExpr::BitRange { lo: lhs, hi: rhs, .. } => {
            rewrite_expr(lhs, bit_remap, bitset_masks, init0);
            rewrite_expr(rhs, bit_remap, bitset_masks, init0);
        }
        PExpr::If { cond, then, otherwise } => {
            rewrite_expr(cond, bit_remap, bitset_masks, init0);
            rewrite_expr(then, bit_remap, bitset_masks, init0);
            rewrite_expr(otherwise, bit_remap, bitset_masks, init0);
        }
        PExpr::Let { val, body, .. } => {
            rewrite_expr(val, bit_remap, bitset_masks, init0);
            rewrite_expr(body, bit_remap, bitset_masks, init0);
        }
        PExpr::QuantRange { lo, hi, body, .. } => {
            rewrite_expr(lo, bit_remap, bitset_masks, init0);
            rewrite_expr(hi, bit_remap, bitset_masks, init0);
            rewrite_expr(body, bit_remap, bitset_masks, init0);
        }
        PExpr::PackBits { parts } => {
            for (_, _, e) in parts {
                rewrite_expr(e, bit_remap, bitset_masks, init0);
            }
        }
        PExpr::QuantBits { words, body, .. } => {
            for e in words {
                rewrite_expr(e, bit_remap, bitset_masks, init0);
            }
            rewrite_expr(body, bit_remap, bitset_masks, init0);
        }
        PExpr::BitVecOp { a, b, .. }
        | PExpr::FloatOp { a, b, .. }
        | PExpr::RationalOp { a, b, .. } => {
            rewrite_expr(a, bit_remap, bitset_masks, init0);
            if let Some(b) = b {
                rewrite_expr(b, bit_remap, bitset_masks, init0);
            }
        }
    }
}
