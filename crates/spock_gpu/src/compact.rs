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
    layout::{bits_for_count, read_bits, write_bits},
    lower::{FieldWrite, FlatAction, PBinOp, PExpr, PackedProgram, PreStep, ScalarKind, StateRef},
};

/// Scatters contiguous low bits of `packed` into the bit positions set in `mask`.
#[inline]
pub fn scatter_bits(mut packed: u64, mut mask: u64) -> u64 {
    let mut out = 0u64;
    while mask != 0 {
        #[allow(clippy::manual_isolate_lowest_one)]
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
        #[allow(clippy::manual_isolate_lowest_one)]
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

/// Compacts `prog` and `init_packed` in place by:
/// 1. Eliminating provably constant bit spans and unreachable bits of `BitSet64` fields.
/// 2. Packing non-power-of-two scalar slots into 32-bit mixed-radix product words
///    (`TypedTLA.mixedRadix_*`) whenever doing so drops a 32-bit state word or crosses the
///    `<= 62`-bit inline GPU state threshold.
///
/// Returns the total number of bits eliminated.
pub fn compact_packed_program(prog: &mut PackedProgram, init_packed: &mut [Vec<u32>]) -> u32 {
    let saved_const = compact_const_and_bitset(prog, init_packed);
    let saved_mr = compact_mixed_radix(prog, init_packed);
    saved_const + saved_mr
}

fn compact_const_and_bitset(prog: &mut PackedProgram, init_packed: &mut [Vec<u32>]) -> u32 {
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

/// Extracts `(orig_bits, radix, lo, check)` if `kind` is a non-power-of-two scalar eligible for
/// 32-bit mixed-radix product packing (`check`: `0` = RangeViolation, `1` = IntOverflow).
fn mixed_radix_spec(kind: ScalarKind) -> Option<(u32, u32, i64, u8)> {
    match kind {
        ScalarKind::Enum { count, bits } if bits >= 2 && count >= 3 && !count.is_power_of_two() => {
            Some((bits, count, 0, 0))
        }
        ScalarKind::Range { lo, hi, bits } if bits >= 2 => {
            let span = hi.checked_sub(lo)?.checked_add(1)?;
            let radix = u32::try_from(span).ok()?;
            (radix >= 3 && !radix.is_power_of_two()).then_some((bits, radix, lo, 0))
        }
        ScalarKind::IntervalInt { lo, hi, bits } if bits >= 2 => {
            let span = hi.checked_sub(lo)?.checked_add(1)?;
            let radix = u32::try_from(span).ok()?;
            (radix >= 3 && !radix.is_power_of_two()).then_some((bits, radix, lo, 1))
        }
        _ => None,
    }
}

/// Pass 2: Packs exclusive non-power-of-two scalar slots (`Enum`/`Range`/`IntervalInt`) into
/// 32-bit mixed-radix product words (`TypedTLA.mixedRadix_*`) whenever doing so drops a 32-bit
/// state word or crosses the `<= 62`-bit inline GPU state threshold.
fn compact_mixed_radix(prog: &mut PackedProgram, init_packed: &mut [Vec<u32>]) -> u32 {
    let total_bits = prog.layout.total_bits as usize;
    if total_bits <= 2 || init_packed.is_empty() {
        return 0;
    }

    let mut is_dynamic = vec![false; total_bits];
    let mut non_bitset_access = vec![false; total_bits];
    let mut bitset_spans: HashMap<usize, u32> = HashMap::new();
    let mut intervals: Vec<(usize, usize)> = Vec::new();
    let mut init_zero_dummy = vec![false; total_bits];
    let mut is_written_dummy = vec![false; total_bits];

    // Map `bit_offset -> Some((orig_bits, radix, lo, check))` when every Read/Scalar write at
    // `bit_offset` uses that exact spec, or `None` if poisoned by incompatible access.
    let mut mr_cands: HashMap<usize, Option<(u32, u32, i64, u8)>> = HashMap::new();

    fn record_slot(
        off: u32,
        kind: ScalarKind,
        total_bits: usize,
        mr_cands: &mut HashMap<usize, Option<(u32, u32, i64, u8)>>,
    ) {
        let w = kind.bits();
        if w == 0 || (off as usize) + (w as usize) > total_bits {
            return;
        }
        let spec = mixed_radix_spec(kind);
        let entry = mr_cands.entry(off as usize).or_insert(spec);
        if *entry != spec {
            *entry = None;
        }
    }

    fn scan_expr_mr(
        e: &PExpr,
        total_bits: usize,
        mr_cands: &mut HashMap<usize, Option<(u32, u32, i64, u8)>>,
    ) {
        match e {
            PExpr::Bool(_) | PExpr::Int(_) | PExpr::Bits(_) | PExpr::Var(_) => {}
            PExpr::Read { bit_offset, kind, .. } => {
                record_slot(*bit_offset, *kind, total_bits, mr_cands);
            }
            PExpr::ReadIndexed { index, .. } | PExpr::HasKey { index, .. } => {
                scan_expr_mr(index, total_bits, mr_cands);
            }
            PExpr::MapLen { .. } => {}
            PExpr::Not(expr)
            | PExpr::Neg(expr)
            | PExpr::ToNat(expr)
            | PExpr::BitLen(expr)
            | PExpr::BitSingleton { idx: expr, .. }
            | PExpr::ExtractBits { val: expr, .. }
            | PExpr::BitExtremum { set: expr, .. }
            | PExpr::CheckSeqCap { len: expr, .. } => {
                scan_expr_mr(expr, total_bits, mr_cands);
            }
            PExpr::Bin { lhs, rhs, .. }
            | PExpr::BitIn { idx: lhs, set: rhs, .. }
            | PExpr::BitRange { lo: lhs, hi: rhs, .. } => {
                scan_expr_mr(lhs, total_bits, mr_cands);
                scan_expr_mr(rhs, total_bits, mr_cands);
            }
            PExpr::If { cond, then, otherwise } => {
                scan_expr_mr(cond, total_bits, mr_cands);
                scan_expr_mr(then, total_bits, mr_cands);
                scan_expr_mr(otherwise, total_bits, mr_cands);
            }
            PExpr::Let { val, body, .. } => {
                scan_expr_mr(val, total_bits, mr_cands);
                scan_expr_mr(body, total_bits, mr_cands);
            }
            PExpr::QuantRange { lo, hi, body, .. } => {
                scan_expr_mr(lo, total_bits, mr_cands);
                scan_expr_mr(hi, total_bits, mr_cands);
                scan_expr_mr(body, total_bits, mr_cands);
            }
            PExpr::PackBits { parts } => {
                for (_, _, ex) in parts {
                    scan_expr_mr(ex, total_bits, mr_cands);
                }
            }
            PExpr::QuantBits { words, body, .. } => {
                for ex in words {
                    scan_expr_mr(ex, total_bits, mr_cands);
                }
                scan_expr_mr(body, total_bits, mr_cands);
            }
            PExpr::BitVecOp { a, b, .. }
            | PExpr::FloatOp { a, b, .. }
            | PExpr::RationalOp { a, b, .. } => {
                scan_expr_mr(a, total_bits, mr_cands);
                if let Some(b) = b {
                    scan_expr_mr(b, total_bits, mr_cands);
                }
            }
        }
    }

    fn scan_writes_mr(
        writes: &[FieldWrite],
        total_bits: usize,
        mr_cands: &mut HashMap<usize, Option<(u32, u32, i64, u8)>>,
    ) {
        for w in writes {
            match w {
                FieldWrite::Scalar { bit_offset, kind, value, .. } => {
                    scan_expr_mr(value, total_bits, mr_cands);
                    record_slot(*bit_offset, *kind, total_bits, mr_cands);
                }
                FieldWrite::Indexed { index, value, .. } => {
                    scan_expr_mr(index, total_bits, mr_cands);
                    scan_expr_mr(value, total_bits, mr_cands);
                }
                FieldWrite::RemoveKey { index, .. } => {
                    scan_expr_mr(index, total_bits, mr_cands);
                }
                FieldWrite::ZeroBits { bit_offset, width } => {
                    let lo = *bit_offset as usize;
                    let hi = (lo + *width as usize).min(total_bits);
                    for b in lo..hi {
                        mr_cands.insert(b, None);
                    }
                }
                FieldWrite::Cond { cond, then, otherwise } => {
                    scan_expr_mr(cond, total_bits, mr_cands);
                    scan_writes_mr(then, total_bits, mr_cands);
                    scan_writes_mr(otherwise, total_bits, mr_cands);
                }
                FieldWrite::Let { val, .. } => scan_expr_mr(val, total_bits, mr_cands),
            }
        }
    }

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
                    scan_expr_mr(e, total_bits, &mut mr_cands);
                }
            }
        }
        collect_writes_intervals(
            &act.writes,
            &init_zero_dummy,
            &mut is_written_dummy,
            &mut is_dynamic,
            &mut non_bitset_access,
            &mut bitset_spans,
            &mut intervals,
        );
        scan_writes_mr(&act.writes, total_bits, &mut mr_cands);
    }
    let mut visit_expr = |e: &PExpr| {
        collect_expr_intervals(
            e,
            &mut is_dynamic,
            &mut non_bitset_access,
            &mut bitset_spans,
            &mut intervals,
        );
        scan_expr_mr(e, total_bits, &mut mr_cands);
    };
    for (_, e) in &prog.invariants {
        visit_expr(e);
    }
    for (_, e) in &prog.step_properties {
        visit_expr(e);
    }
    for e in &prog.constraints {
        visit_expr(e);
    }
    for e in &prog.step_constraints {
        visit_expr(e);
    }
    if let Some(e) = &prog.terminal {
        visit_expr(e);
    }
    if let Some(live) = &prog.liveness {
        for e in &live.state_preds {
            visit_expr(e);
        }
        for e in &live.step_preds {
            visit_expr(e);
        }
    }
    let _ = (&mut init_zero_dummy, &mut is_written_dummy);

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

    // Collect eligible non-overlapping spans with exact matching mixed-radix specs.
    // Tuple: (span_idx, old_off, orig_bits, radix, lo_val, check)
    let mut eligible: Vec<(usize, u32, u32, u32, i64, u8)> = Vec::new();
    for (si, &(lo, hi)) in full_spans.iter().enumerate() {
        let width = (hi - lo) as u32;
        let Some(Some((orig_bits, radix, lo_val, check))) = mr_cands.get(&lo).copied() else {
            continue;
        };
        if orig_bits != width || (lo..hi).any(|b| is_dynamic[b]) {
            continue;
        }
        // Verify no other candidate/non-candidate access starts strictly inside (lo, hi).
        if ((lo + 1)..hi).any(|b| mr_cands.contains_key(&b)) {
            continue;
        }
        // Defensive check: every initial state digit must be strictly `< radix`.
        if init_packed.iter().any(|st| read_bits(st, lo as u32, orig_bits) >= radix) {
            continue;
        }
        eligible.push((si, lo as u32, orig_bits, radix, lo_val, check));
    }

    if eligible.len() < 2 {
        return 0;
    }

    // Sort by highest fractional bit-waste first (largest `(2^orig_bits - radix) / 2^orig_bits`).
    eligible.sort_by(|a, b| {
        let waste_a = ((1u64 << a.2) - u64::from(a.3)) << (32 - a.2);
        let waste_b = ((1u64 << b.2) - u64::from(b.3)) << (32 - b.2);
        waste_b.cmp(&waste_a).then_with(|| a.1.cmp(&b.1))
    });

    // Greedily pack eligible slots into `<= 32`-bit mixed-radix product groups.
    struct MrMember {
        span_idx: usize,
        old_off: u32,
        orig_bits: u32,
        stride: u32,
        radix: u32,
        lo_val: i64,
        check: u8,
    }
    struct MrGroup {
        members: Vec<MrMember>,
        group_bits: u32,
        orig_bits_sum: u32,
        new_off: u32,
    }

    let mut groups: Vec<MrGroup> = Vec::new();
    let mut used = vec![false; eligible.len()];
    for i in 0..eligible.len() {
        if used[i] {
            continue;
        }
        let mut prod: u64 = 1;
        let mut orig_sum: u32 = 0;
        let mut members: Vec<MrMember> = Vec::new();
        for j in i..eligible.len() {
            if used[j] {
                continue;
            }
            let (span_idx, old_off, orig_bits, radix, lo_val, check) = eligible[j];
            let Some(next_prod) = prod.checked_mul(u64::from(radix)) else {
                continue;
            };
            if next_prod > (1u64 << 32) {
                continue;
            }
            members.push(MrMember {
                span_idx,
                old_off,
                orig_bits,
                stride: prod as u32,
                radix,
                lo_val,
                check,
            });
            prod = next_prod;
            orig_sum += orig_bits;
            used[j] = true;
        }
        let group_bits = bits_for_count(prod);
        if members.len() >= 2 && group_bits < orig_sum {
            groups.push(MrGroup { members, group_bits, orig_bits_sum: orig_sum, new_off: 0 });
        }
    }

    let total_saved: u32 = groups.iter().map(|g| g.orig_bits_sum - g.group_bits).sum();
    if total_saved == 0 {
        return 0;
    }

    let old_total_bits = total_bits as u32;
    let new_total_bits = old_total_bits - total_saved;
    let new_words = (new_total_bits as usize).div_ceil(32).max(1);
    let crosses_inline62 = old_total_bits > 62 && new_total_bits <= 62;
    let drops_word = new_words < prog.layout.words;
    let forced = std::env::var_os("SPOCK_GPU_FORCE_MIXED_RADIX").is_some();
    if !(crosses_inline62 || drops_word || forced) {
        return 0;
    }

    // Mark spans absorbed into mixed-radix groups.
    let mut in_group = vec![false; full_spans.len()];
    for g in &groups {
        for m in &g.members {
            in_group[m.span_idx] = true;
        }
    }

    // Assign tight new offsets: first non-grouped live spans, then mixed-radix group words.
    let mut bit_remap = vec![u32::MAX; total_bits];
    let mut kept_spans: Vec<(usize, usize, u32)> = Vec::new();
    let mut next_bit: u32 = 0;
    for (si, &(lo, hi)) in full_spans.iter().enumerate() {
        if in_group[si] {
            continue;
        }
        kept_spans.push((lo, hi, next_bit));
        for (delta, slot) in bit_remap[lo..hi].iter_mut().enumerate() {
            *slot = next_bit + delta as u32;
        }
        next_bit += (hi - lo) as u32;
    }

    let mut mr_rewrite: HashMap<u32, (u32, ScalarKind)> = HashMap::new();
    for g in &mut groups {
        g.new_off = next_bit;
        for m in &g.members {
            mr_rewrite.insert(
                m.old_off,
                (
                    g.new_off,
                    ScalarKind::MixedRadix {
                        group_bits: g.group_bits,
                        stride: m.stride,
                        radix: m.radix,
                        lo: m.lo_val,
                        check: m.check,
                    },
                ),
            );
        }
        next_bit += g.group_bits;
    }
    debug_assert_eq!(next_bit, new_total_bits);

    fn rewrite_expr_mr(
        expr: &mut PExpr,
        bit_remap: &[u32],
        mr_rewrite: &HashMap<u32, (u32, ScalarKind)>,
    ) {
        match expr {
            PExpr::Bool(_) | PExpr::Int(_) | PExpr::Bits(_) | PExpr::Var(_) => {}
            PExpr::Read { bit_offset, kind, .. } => {
                if let Some(&(new_off, new_kind)) = mr_rewrite.get(bit_offset) {
                    *bit_offset = new_off;
                    *kind = new_kind;
                } else if kind.bits() > 0 {
                    *bit_offset = bit_remap[*bit_offset as usize];
                }
            }
            PExpr::ReadIndexed { base_offset, index, .. }
            | PExpr::HasKey { base_offset, index, .. } => {
                rewrite_expr_mr(index, bit_remap, mr_rewrite);
                *base_offset = bit_remap[*base_offset as usize];
            }
            PExpr::MapLen { base_offset, .. } => {
                *base_offset = bit_remap[*base_offset as usize];
            }
            PExpr::Not(e)
            | PExpr::Neg(e)
            | PExpr::ToNat(e)
            | PExpr::BitLen(e)
            | PExpr::BitSingleton { idx: e, .. }
            | PExpr::ExtractBits { val: e, .. }
            | PExpr::BitExtremum { set: e, .. }
            | PExpr::CheckSeqCap { len: e, .. } => {
                rewrite_expr_mr(e, bit_remap, mr_rewrite);
            }
            PExpr::Bin { lhs, rhs, .. }
            | PExpr::BitIn { idx: lhs, set: rhs, .. }
            | PExpr::BitRange { lo: lhs, hi: rhs, .. } => {
                rewrite_expr_mr(lhs, bit_remap, mr_rewrite);
                rewrite_expr_mr(rhs, bit_remap, mr_rewrite);
            }
            PExpr::If { cond, then, otherwise } => {
                rewrite_expr_mr(cond, bit_remap, mr_rewrite);
                rewrite_expr_mr(then, bit_remap, mr_rewrite);
                rewrite_expr_mr(otherwise, bit_remap, mr_rewrite);
            }
            PExpr::Let { val, body, .. } => {
                rewrite_expr_mr(val, bit_remap, mr_rewrite);
                rewrite_expr_mr(body, bit_remap, mr_rewrite);
            }
            PExpr::QuantRange { lo, hi, body, .. } => {
                rewrite_expr_mr(lo, bit_remap, mr_rewrite);
                rewrite_expr_mr(hi, bit_remap, mr_rewrite);
                rewrite_expr_mr(body, bit_remap, mr_rewrite);
            }
            PExpr::PackBits { parts } => {
                for (_, _, e) in parts {
                    rewrite_expr_mr(e, bit_remap, mr_rewrite);
                }
            }
            PExpr::QuantBits { words, body, .. } => {
                for e in words {
                    rewrite_expr_mr(e, bit_remap, mr_rewrite);
                }
                rewrite_expr_mr(body, bit_remap, mr_rewrite);
            }
            PExpr::BitVecOp { a, b, .. }
            | PExpr::FloatOp { a, b, .. }
            | PExpr::RationalOp { a, b, .. } => {
                rewrite_expr_mr(a, bit_remap, mr_rewrite);
                if let Some(b) = b {
                    rewrite_expr_mr(b, bit_remap, mr_rewrite);
                }
            }
        }
    }

    fn rewrite_writes_mr(
        writes: &mut [FieldWrite],
        bit_remap: &[u32],
        mr_rewrite: &HashMap<u32, (u32, ScalarKind)>,
    ) {
        for w in writes {
            match w {
                FieldWrite::Scalar { bit_offset, kind, value, .. } => {
                    rewrite_expr_mr(value, bit_remap, mr_rewrite);
                    if let Some(&(new_off, new_kind)) = mr_rewrite.get(bit_offset) {
                        *bit_offset = new_off;
                        *kind = new_kind;
                    } else if kind.bits() > 0 {
                        *bit_offset = bit_remap[*bit_offset as usize];
                    }
                }
                FieldWrite::Indexed { base_offset, index, value, .. } => {
                    rewrite_expr_mr(index, bit_remap, mr_rewrite);
                    rewrite_expr_mr(value, bit_remap, mr_rewrite);
                    *base_offset = bit_remap[*base_offset as usize];
                }
                FieldWrite::RemoveKey { base_offset, index, .. } => {
                    rewrite_expr_mr(index, bit_remap, mr_rewrite);
                    *base_offset = bit_remap[*base_offset as usize];
                }
                FieldWrite::ZeroBits { bit_offset, width } => {
                    if *width > 0 {
                        *bit_offset = bit_remap[*bit_offset as usize];
                    }
                }
                FieldWrite::Cond { cond, then, otherwise } => {
                    rewrite_expr_mr(cond, bit_remap, mr_rewrite);
                    rewrite_writes_mr(then, bit_remap, mr_rewrite);
                    rewrite_writes_mr(otherwise, bit_remap, mr_rewrite);
                }
                FieldWrite::Let { val, .. } => rewrite_expr_mr(val, bit_remap, mr_rewrite),
            }
        }
    }

    for act in &mut prog.actions {
        for pre in &mut act.pre {
            match pre {
                PreStep::Guard(e) | PreStep::Let { val: e, .. } => {
                    rewrite_expr_mr(e, &bit_remap, &mr_rewrite);
                }
            }
        }
        rewrite_writes_mr(&mut act.writes, &bit_remap, &mr_rewrite);
    }
    for (_, e) in &mut prog.invariants {
        rewrite_expr_mr(e, &bit_remap, &mr_rewrite);
    }
    for (_, e) in &mut prog.step_properties {
        rewrite_expr_mr(e, &bit_remap, &mr_rewrite);
    }
    for e in &mut prog.constraints {
        rewrite_expr_mr(e, &bit_remap, &mr_rewrite);
    }
    for e in &mut prog.step_constraints {
        rewrite_expr_mr(e, &bit_remap, &mr_rewrite);
    }
    if let Some(e) = &mut prog.terminal {
        rewrite_expr_mr(e, &bit_remap, &mr_rewrite);
    }
    if let Some(live) = &mut prog.liveness {
        for e in &mut live.state_preds {
            rewrite_expr_mr(e, &bit_remap, &mr_rewrite);
        }
        for e in &mut live.step_preds {
            rewrite_expr_mr(e, &bit_remap, &mr_rewrite);
        }
    }

    // Repack every initial state into the mixed-radix compacted layout.
    for st in init_packed.iter_mut() {
        let mut dst = vec![0u32; new_words];
        for &(lo, hi, new_lo) in &kept_spans {
            let mut rem = (hi - lo) as u32;
            let mut src_off = lo as u32;
            let mut dst_off = new_lo;
            while rem > 0 {
                let chunk = rem.min(32);
                write_bits(&mut dst, dst_off, chunk, read_bits(st, src_off, chunk));
                src_off += chunk;
                dst_off += chunk;
                rem -= chunk;
            }
        }
        for g in &groups {
            let mut acc = 0u32;
            for m in &g.members {
                let d = read_bits(st, m.old_off, m.orig_bits);
                acc = acc.wrapping_add(d.wrapping_mul(m.stride));
            }
            write_bits(&mut dst, g.new_off, g.group_bits, acc);
        }
        *st = dst;
    }

    prog.layout.total_bits = new_total_bits;
    prog.layout.words = new_words;
    total_saved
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
            ScalarKind::Range { lo, hi, .. } | ScalarKind::IntervalInt { lo, hi, .. }
                if lo >= 0 && hi >= lo && hi < 64 =>
            {
                let mut m = 0u64;
                for v in lo..=hi {
                    m |= 1u64 << (v as u32);
                }
                Some(m)
            }
            ScalarKind::MixedRadix { lo, radix, .. }
                if lo >= 0 && radix > 0 && lo + i64::from(radix) <= 64 =>
            {
                let mut m = 0u64;
                for d in 0..radix {
                    m |= 1u64 << ((lo as u32) + d);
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
        ScalarKind::Range { lo, bits, .. } | ScalarKind::IntervalInt { lo, bits, .. } => {
            PExpr::Int(lo + i64::from(read_bits(init0, bit_offset, bits)))
        }
        ScalarKind::MixedRadix { group_bits, stride, radix, lo, .. } => {
            let w = read_bits(init0, bit_offset, group_bits);
            PExpr::Int(lo + i64::from((w / stride) % radix))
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
                if kind.bits() > 0 {
                    let old_off = *bit_offset;
                    let new_off = bit_remap[old_off as usize];
                    debug_assert_ne!(new_off, u32::MAX, "written bit must remain live");
                    if let Some(&(live_bits, live_mask)) = bitset_masks.get(&old_off) {
                        *kind = ScalarKind::MaskedBitSet64 { bits: live_bits, live_mask };
                    }
                    *bit_offset = new_off;
                }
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
