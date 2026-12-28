
// In round i, mark destinations of paths of length i. In-place reads may see
// this round's mark too. It is also a witness for i-1 (take the suffix).
// Each round is a separate serial dispatch and all its writers store i.
kernel void live_path_step(
    device const uint* src [[buffer(0)]],
    device const uint* dst [[buffer(1)]],
    device atomic_uint* rank [[buffer(2)]],
    constant uint& edges [[buffer(3)]],
    constant uint& round_id [[buffer(4)]],
    uint e [[thread_position_in_grid]])
{
    if (e >= edges) return;
    if (atomic_load_explicit(&rank[src[e]], memory_order_relaxed) >= round_id - 1u) {
        atomic_store_explicit(&rank[dst[e]], round_id, memory_order_relaxed);
    }
}

// Overapproximate the acceptance sets a fair behavior could visit forever.
// A constant suffix takes no fairness action, so every action must be disabled.
// For all other suffixes, recurring states have arbitrarily long incoming paths.
kernel void live_possible_acceptance(
    device const uint* rank [[buffer(0)]],
    device uint* state_bits [[buffer(1)]],
#ifdef LIVE_FAIR_STATES
    device const uint* states [[buffer(5)]],
#endif
    device atomic_uint* possible [[buffer(2)]],
    constant LiveSccParams& sp [[buffer(3)]],
    constant uint& rounds [[buffer(4)]],
    uint s [[thread_position_in_grid]])
{
    if (s >= sp.n_states) return;
    uint sb = state_bits[s];
    uint mask = 0;
    for (uint q = 0; q < sp.n_auto; ++q) {
        if (live_q_open(sp, sb, q)) mask |= sp.q_acc_mask[q];
    }
    if (mask == 0u) return;
    if (rank[s] < rounds) {
#ifdef LIVE_FAIR_STATES
        // Only a constant suffix could recur here. This necessary-condition
        // filter cannot demand a fault: fall through to exact SCC checking.
        uint cur[STATE_WORDS];
        for (uint i = 0u; i < STATE_WORDS; ++i) cur[i] = states[s * STATE_WORDS + i];
        uint flags = 0u;
        sb |= live_eval_fair_state(cur, flags);
        if (flags != 0u) {
            atomic_fetch_or_explicit(possible, sp.all_acc_mask, memory_order_relaxed);
            return;
        }
        state_bits[s] = sb | LIVE_STATE_READY;
#endif
        for (uint i = 0; i < sp.n_wf; ++i)
            if (live_bit_holds(sb, sp.wf_en_spec[i])) return;
        if (live_sf_enabled_mask(sp, sb) != 0u) return;
    }
    atomic_fetch_or_explicit(possible, mask, memory_order_relaxed);
}
