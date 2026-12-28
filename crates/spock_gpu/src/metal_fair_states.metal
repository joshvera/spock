
// One writer per concrete state even when several tableau vertices share
// it. A later property or a strong-fairness pruning round can reuse its
// labels. With all 32 bits in use only the local reuse remains.
kernel void live_fair_states(
    device uint*           state_bits [[buffer(0)]],
    device const uint*     active     [[buffer(1)]],
    device const uint*     color      [[buffer(2)]],
    device const uint*     rev_mark   [[buffer(3)]],
    device const uint*     scc_count  [[buffer(4)]],
    device const uint*     scc_acc    [[buffer(5)]],
    device atomic_uint*    scc_wf_dis [[buffer(6)]],
    device atomic_uint*    scc_sf_en  [[buffer(7)]],
    device const uint*     scc_cycle  [[buffer(8)]],
    constant LiveSccParams& sp        [[buffer(9)]],
    device const uint*     states     [[buffer(10)]],
    device atomic_uint*    ctrl       [[buffer(11)]],
    uint                   gid        [[thread_position_in_grid]])
{
    if (gid >= sp.n_states) return;
    uint sb = state_bits[gid];
    bool evaluated = (sb & LIVE_STATE_READY) != 0u;
    uint base = gid * sp.n_auto;
    for (uint q = 0u; q < sp.n_auto; ++q) {
        uint v = base + q;
        if (active[v] == 0u || rev_mark[v] == 0u) continue;
        uint r = color[v] - 1u;
        if (scc_acc[r] != sp.all_acc_mask) continue;
        // Recorded edges change state, so only a stutter can close a singleton.
        if (scc_count[r] < 2u && scc_cycle[r] == 0u) continue;
        if (!evaluated) {
            uint cur[STATE_WORDS];
            for (uint i = 0u; i < STATE_WORDS; ++i) cur[i] = states[gid * STATE_WORDS + i];
            uint flags = 0u;
            sb |= live_eval_fair_state(cur, flags);
            if (flags != 0u) {
                atomic_store_explicit(&ctrl[0], fault_code_for(flags), memory_order_relaxed);
                return;
            }
            evaluated = true;
            // live_scc_advance also needs these bits for strong-fairness pruning.
            state_bits[gid] = sb | LIVE_STATE_READY;
        }
        uint dis = live_wf_disabled_mask(sp, sb);
        if (dis != 0u && (atomic_load_explicit(&scc_wf_dis[r], memory_order_relaxed) & dis) != dis) {
            atomic_fetch_or_explicit(&scc_wf_dis[r], dis, memory_order_relaxed);
        }
        uint en = live_sf_enabled_mask(sp, sb);
        if (en != 0u && (atomic_load_explicit(&scc_sf_en[r], memory_order_relaxed) & en) != en) {
            atomic_fetch_or_explicit(&scc_sf_en[r], en, memory_order_relaxed);
        }
    }
}
