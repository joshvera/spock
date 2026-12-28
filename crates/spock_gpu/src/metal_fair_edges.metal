
kernel void live_scc_check_edges(
    device const uint*     act_edges  [[buffer(0)]],
    device const uint*     edge_src   [[buffer(1)]],
    device const uint*     edge_dst   [[buffer(2)]],
    device uint*           edge_bits  [[buffer(3)]],
    device const uint*     state_bits [[buffer(4)]],
    device const uint*     active     [[buffer(5)]],
    device const uint*     color      [[buffer(6)]],
    device const uint*     rev_mark   [[buffer(7)]],
    device atomic_uint*    scc_wf_tk  [[buffer(8)]],
    device atomic_uint*    scc_sf_tk  [[buffer(9)]],
    device atomic_uint*    scc_cycle  [[buffer(10)]],
#ifdef LIVE_FAIR_STEPS
    device const uint*     states     [[buffer(12)]],
    device const uint*     scc_acc    [[buffer(13)]],
    device atomic_uint*    ctrl       [[buffer(14)]],
#endif
    constant LiveSccParams& sp        [[buffer(11)]],
    uint                   gid        [[thread_position_in_grid]])
{
    if (gid >= sp.n_active_edges) return;
    uint e = act_edges[gid];
    uint s = edge_src[e];
    uint t = edge_dst[e];
    uint sb = state_bits[s];
    uint eb = edge_bits[e];
    uint K = sp.n_auto;
    uint su = s * K;
    uint tv = t * K;
#ifdef LIVE_FAIR_STEPS
    bool evaluated = (eb & LIVE_STEP_READY) != 0u;
#endif
    uint wf_tk = (sp.n_wf > 0u) ? live_wf_taken_mask(sp, eb) : 0u;
    uint sf_tk = (sp.n_sf > 0u) ? live_sf_taken_mask(sp, eb) : 0u;
    for (uint q = 0u; q < K; ++q) {
        uint u = su + q;
        if (active[u] == 0u || rev_mark[u] == 0u) continue;
        if (!live_q_open(sp, sb, q) || !live_q_step_ok(sp, eb, q)) continue;
        uint cu = color[u];
        uint nm = sp.q_next_mask[q];
        while (nm != 0u) {
            uint q2 = ctz(nm);
            nm &= nm - 1u;
            uint v = tv + q2;
            if (active[v] == 0u || rev_mark[v] == 0u || color[v] != cu) continue;
            uint r = cu - 1u;
#ifdef LIVE_FAIR_STEPS
            // Only real, non-stuttering steps are recorded. An internal
            // edge therefore proves a cycle. The vertex pass has already
            // finished collecting the component's acceptance sets.
            if (scc_acc[r] != sp.all_acc_mask) continue;
            if (!evaluated) {
                uint cur[STATE_WORDS], next[STATE_WORDS];
                for (uint i = 0u; i < STATE_WORDS; ++i) {
                    cur[i] = states[s * STATE_WORDS + i];
                    next[i] = states[t * STATE_WORDS + i];
                }
                uint flags = 0u;
                eb |= live_eval_fair_step(cur, next, flags);
                if (flags != 0u) {
                    atomic_store_explicit(&ctrl[0], fault_code_for(flags), memory_order_relaxed);
                    return;
                }
                // The compact list contains each base edge at most once.
                // If all 32 bits are occupied, reuse only within this dispatch.
                evaluated = true;
                if (LIVE_STEP_READY != 0u) edge_bits[e] = eb | LIVE_STEP_READY;
                wf_tk = live_wf_taken_mask(sp, eb);
                sf_tk = live_sf_taken_mask(sp, eb);
            }
#else
            if (atomic_load_explicit(&scc_cycle[r], memory_order_relaxed) == 0u) {
                atomic_store_explicit(&scc_cycle[r], 1u, memory_order_relaxed);
            }
#endif
            if (wf_tk != 0u && (atomic_load_explicit(&scc_wf_tk[r], memory_order_relaxed) & wf_tk) != wf_tk) {
                atomic_fetch_or_explicit(&scc_wf_tk[r], wf_tk, memory_order_relaxed);
            }
            if (sf_tk != 0u && (atomic_load_explicit(&scc_sf_tk[r], memory_order_relaxed) & sf_tk) != sf_tk) {
                atomic_fetch_or_explicit(&scc_sf_tk[r], sf_tk, memory_order_relaxed);
            }
        }
    }
}
