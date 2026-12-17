//! Metal GPU recording BFS + LTL/fairness SCC liveness checker (RFD0010).
//!
//! Executes temporal liveness models end-to-end on Apple Silicon Metal:
//! 1. Exact-state recording BFS (`live_record_expand` + wait-free `live_record_claim`/`commit`)
//!    that stores exact packed states, deduplicated state IDs, and non-stuttering edges with
//!    precomputed step-predicate bitmasks.
//! 2. Parallel GPU evaluation of all state liveness predicates (`live_eval_all_states`).
//! 3. Per-property-part product graph reachability, in/out-degree trimming, Orzan coloring SCC
//!    decomposition, weak/strong fairness verification, and Emerson-Lei strong-fairness pruning.
//!
//! When a fair accepting SCC is found, returns [`PackedOutcome::LivenessViolation`] so the caller
//! replays on CPU for the exact shortest concrete lasso counterexample. When no part has a fair
//! accepting SCC, returns [`PackedOutcome::Ok`] directly from the GPU.

use std::mem;
use std::sync::OnceLock;
use std::time::Instant;

use metal::{Buffer, CommandQueue, ComputePipelineState, Device, MTLSize};

use crate::{
    eval::PackedOutcome,
    lower::PackedProgram,
    metal_rt::{
        GpuStats, StatusWords, compile_library_with_deadline, decode_fault, try_alloc_uninit,
        try_alloc_zeroed, try_alloc_zeroed_gpu,
    },
    msl::{emit_msl_liveness, emit_msl_liveness_scc},
};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct LiveRecParams {
    frontier_lo: u32,
    frontier_len: u32,
    cand_cap: u32,
    cand_count: u32,
    table_mask: u32,
    edge_base: u32,
    n_states: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct LiveSccParams {
    n_states: u32,
    n_edges: u32,
    n_auto: u32,
    n_verts: u32,
    all_acc_mask: u32,
    n_wf: u32,
    n_sf: u32,
    n_active_edges: u32,
    q_state_pos: [u32; 32],
    q_state_neg: [u32; 32],
    q_step_pos: [u32; 32],
    q_step_neg: [u32; 32],
    q_next_mask: [u32; 32],
    q_acc_mask: [u32; 32],
    q_stutter_ok: [u32; 32],
    wf_en_spec: [u32; 32],
    wf_tk_spec: [u32; 32],
    sf_en_spec: [u32; 32],
    sf_tk_spec: [u32; 32],
}

const LIVE_REC_KERNEL_NAMES: &[&str] = &[
    "live_record_expand",
    "live_record_claim",
    "live_record_commit",
    "live_rehash_table",
    "live_eval_all_states",
];

const LIVE_SCC_KERNEL_NAMES: &[&str] = &[
    "live_scc_reach_edges",
    "live_scc_reach_stutter",
    "live_scc_trim_clear",
    "live_scc_trim_edges",
    "live_scc_trim_stutter",
    "live_scc_trim_apply",
    "live_scc_compact_edges_init",
    "live_scc_compact_edges",
    "live_scc_init_round",
    "live_scc_fwd_edges",
    "live_scc_fwd_stutter",
    "live_scc_mark_roots",
    "live_scc_bwd_edges",
    "live_scc_bwd_stutter",
    "live_scc_check_verts",
    "live_scc_check_edges",
    "live_scc_decide",
    "live_scc_advance",
];

struct CachedSccPipelines {
    _lib: metal::Library,
    pipes: Vec<ComputePipelineState>,
}

// SAFETY: Metal `Library` and `ComputePipelineState` are immutable thread-safe objects once built.
unsafe impl Send for CachedSccPipelines {}
unsafe impl Sync for CachedSccPipelines {}

fn scc_pipelines() -> Result<&'static [ComputePipelineState], String> {
    static SCC_CACHE: OnceLock<Result<CachedSccPipelines, String>> = OnceLock::new();
    let res = SCC_CACHE.get_or_init(|| {
        let (lib, pipes) = compile_library_with_deadline(
            emit_msl_liveness_scc().to_owned(),
            LIVE_SCC_KERNEL_NAMES,
        )?;
        Ok(CachedSccPipelines { _lib: lib, pipes })
    });
    match res {
        Ok(cached) => Ok(cached.pipes.as_slice()),
        Err(e) => Err(e.clone()),
    }
}

#[inline]
fn dispatch_1d(enc: &metal::ComputeCommandEncoderRef, pipe: &ComputePipelineState, count: usize) {
    if count == 0 {
        return;
    }
    let tg = (pipe.max_total_threads_per_threadgroup() as usize).clamp(1, 256);
    let groups = count.div_ceil(tg);
    enc.set_compute_pipeline_state(pipe);
    enc.dispatch_thread_groups(MTLSize::new(groups as u64, 1, 1), MTLSize::new(tg as u64, 1, 1));
}

fn grow_buffer_blit(
    device: &Device,
    queue: &CommandQueue,
    old: &Buffer,
    copy_bytes: usize,
    new_bytes: usize,
) -> Result<Buffer, String> {
    let next = try_alloc_uninit(device, new_bytes)?;
    if copy_bytes > 0 {
        {
            let cb = queue.new_command_buffer();
            let blit = cb.new_blit_command_encoder();
            blit.copy_from_buffer(old, 0, &next, 0, copy_bytes as u64);
            blit.end_encoding();
            cb.commit();
            cb.wait_until_completed();
        }
    }
    Ok(next)
}

fn build_scc_params(
    part: &spock_engine::LivePart,
    n_states: u32,
    n_edges: u32,
) -> Result<LiveSccParams, String> {
    let auto = &part.automaton;
    let k = auto.labels.len();
    let n_verts = (n_states as u64)
        .checked_mul(k as u64)
        .filter(|&v| v < (1u64 << 31))
        .ok_or_else(|| "liveness product graph exceeds 2^31 GPU vertices".to_owned())?
        as u32;

    let mut sp = LiveSccParams {
        n_states,
        n_edges,
        n_auto: k as u32,
        n_verts,
        all_acc_mask: if auto.accepting.len() == 32 {
            u32::MAX
        } else {
            (1u32 << auto.accepting.len()) - 1
        },
        ..LiveSccParams::default()
    };

    for (q, lits) in auto.labels.iter().enumerate() {
        let mut s_pos = 0u32;
        let mut s_neg = 0u32;
        let mut e_pos = 0u32;
        let mut e_neg = 0u32;
        let mut stutter_ok = true;
        for lit in lits {
            let bit = 1u32 << lit.pred;
            if lit.step {
                if lit.positive {
                    e_pos |= bit;
                } else {
                    e_neg |= bit;
                }
                if lit.stutter != Some(true) {
                    stutter_ok = false;
                }
            } else if lit.positive {
                s_pos |= bit;
            } else {
                s_neg |= bit;
            }
        }
        sp.q_state_pos[q] = s_pos;
        sp.q_state_neg[q] = s_neg;
        sp.q_step_pos[q] = e_pos;
        sp.q_step_neg[q] = e_neg;
        sp.q_stutter_ok[q] = u32::from(stutter_ok);

        let mut nm = 0u32;
        for &next_q in &auto.next[q] {
            nm |= 1u32 << next_q;
        }
        sp.q_next_mask[q] = nm;

        let mut acc = 0u32;
        for (ai, set) in auto.accepting.iter().enumerate() {
            if set.get(q).copied().unwrap_or(false) {
                acc |= 1u32 << ai;
            }
        }
        sp.q_acc_mask[q] = acc;
    }

    let mut n_wf = 0usize;
    let mut n_sf = 0usize;
    for f in &part.fair {
        let en_spec = (f.enabled & 31) | if f.enabled_positive { 0x8000_0000 } else { 0 };
        let tk_spec = (f.taken & 31) | if f.taken_positive { 0x8000_0000 } else { 0 };
        if f.strong {
            sp.sf_en_spec[n_sf] = en_spec;
            sp.sf_tk_spec[n_sf] = tk_spec;
            n_sf += 1;
        } else {
            sp.wf_en_spec[n_wf] = en_spec;
            sp.wf_tk_spec[n_wf] = tk_spec;
            n_wf += 1;
        }
    }
    sp.n_wf = n_wf as u32;
    sp.n_sf = n_sf as u32;
    Ok(sp)
}

pub(crate) fn run_metal_liveness(
    device: &Device,
    queue: &CommandQueue,
    prog: &PackedProgram,
    init_packed: &[Vec<u32>],
    init_generated: u64,
    max_distinct: Option<u64>,
) -> Result<(PackedOutcome, GpuStats), String> {
    if max_distinct.is_some() {
        return Err("max_distinct with liveness falls back to CPU".to_owned());
    }
    let live = prog
        .liveness
        .as_ref()
        .ok_or_else(|| "run_metal_liveness called without PackedLiveness".to_owned())?;

    let w = prog.layout.words;
    let n_init = init_packed.len();
    if n_init == 0 {
        return Ok((
            PackedOutcome::Ok { distinct: 0, generated: init_generated, depth: 0 },
            GpuStats::default(),
        ));
    }

    let t_compile = Instant::now();
    let msl = emit_msl_liveness(prog).map_err(|e| e.to_string())?;
    let (_lib, rec_pipes) = compile_library_with_deadline(msl, LIVE_REC_KERNEL_NAMES)?;
    let scc_pipes = scc_pipelines()?;
    let [p_expand, p_claim, p_commit, p_rehash, p_eval_states] = rec_pipes.as_slice() else {
        unreachable!()
    };
    let [
        p_reach_edges,
        p_reach_stutter,
        p_trim_clear,
        p_trim_edges,
        p_trim_stutter,
        p_trim_apply,
        p_compact_edges_init,
        p_compact_edges,
        p_init_round,
        p_fwd_edges,
        p_fwd_stutter,
        p_mark_roots,
        p_bwd_edges,
        p_bwd_stutter,
        p_check_verts,
        p_check_edges,
        p_decide,
        p_advance,
    ] = scc_pipes
    else {
        unreachable!()
    };
    let compile_ms = t_compile.elapsed().as_secs_f64() * 1000.0;
    let t_bfs = Instant::now();
    let mut t_expand_ms = 0.0f64;
    let mut t_claim_ms = 0.0f64;
    let mut t_commit_ms = 0.0f64;
    let mut t_rehash_ms = 0.0f64;
    let mut t_grow_ms = 0.0f64;

    // Recording BFS buffers.
    let mut states_cap: usize = (n_init + n_init / 4).max(65_536);
    let mut table_cap: usize = (states_cap * 2).next_power_of_two();
    let mut edge_cap: usize = (states_cap * 6).max(1_048_576);
    let mut cand_cap: usize = 1_048_576;

    let mut states_buf = try_alloc_uninit(device, states_cap * w * 4)?;
    let mut table_buf = try_alloc_zeroed_gpu(device, queue, table_cap * 4)?;
    let mut slot_claim_buf = try_alloc_zeroed_gpu(device, queue, table_cap * 4)?;
    let mut edge_src_buf = try_alloc_uninit(device, edge_cap * 4)?;
    let mut edge_dst_buf = try_alloc_uninit(device, edge_cap * 4)?;
    let mut edge_bits_buf = try_alloc_uninit(device, edge_cap * 4)?;

    let mut cand_src_buf = try_alloc_uninit(device, cand_cap * 4)?;
    let mut cand_states_buf = try_alloc_uninit(device, cand_cap * w * 4)?;
    let mut cand_ebits_buf = try_alloc_uninit(device, cand_cap * 4)?;
    let mut cand_dst_buf = try_alloc_uninit(device, cand_cap * 4)?;
    let mut cand_slot_buf = try_alloc_uninit(device, cand_cap * 4)?;

    let status_buf = try_alloc_zeroed(device, mem::size_of::<StatusWords>())?;
    // rec_ctrl[0] = seen_count, rec_ctrl[1] = any_retry, rec_ctrl[2] = new_claims
    let rec_ctrl_buf = try_alloc_zeroed(device, 16)?;

    // Upload initial packed states into `states[0..n_init]` and hash them into `table`.
    unsafe {
        let ptr = states_buf.contents() as *mut u32;
        for (i, st) in init_packed.iter().enumerate() {
            for (wi, &word) in st.iter().enumerate() {
                *ptr.add(i * w + wi) = word;
            }
        }
        let ctrl = rec_ctrl_buf.contents() as *mut u32;
        *ctrl.add(0) = n_init as u32;
        *ctrl.add(1) = 0;
    }

    {
        let rp = LiveRecParams {
            table_mask: (table_cap - 1) as u32,
            n_states: n_init as u32,
            ..LiveRecParams::default()
        };
        {
            let cb = queue.new_command_buffer();
            let enc = cb.new_compute_command_encoder();
            enc.set_buffer(0, Some(&states_buf), 0);
            enc.set_buffer(1, Some(&table_buf), 0);
            enc.set_bytes(2, mem::size_of::<LiveRecParams>() as u64, &rp as *const _ as *const _);
            dispatch_1d(enc, p_rehash, n_init);
            enc.end_encoding();
            cb.commit();
            cb.wait_until_completed();
        }
    }

    let mut seen_count: usize = n_init;
    let mut edge_count: usize = 0;
    let mut frontier_lo: usize = 0;
    let mut frontier_hi: usize = n_init;
    let mut depth: u32 = 1;
    let mut generated: u64 = init_generated;
    let mut rehashes: u32 = 0;

    let make_stats = |levels: u32, rehashes: u32, table_cap: usize, states_cap: usize| GpuStats {
        compile_ms,
        bfs_ms: t_bfs.elapsed().as_secs_f64() * 1000.0,
        levels,
        rehashes,
        table_cap,
        slab_cap: states_cap,
        state_words: w,
        flat_actions: prog.actions.len(),
        max_tg_expand: p_expand.max_total_threads_per_threadgroup() as usize,
        ..GpuStats::default()
    };

    // Phase 1: Exact-state recording BFS.
    while frontier_lo < frontier_hi {
        let mut chunk_lo = frontier_lo;
        let mut chunk_limit = frontier_hi - frontier_lo;
        while chunk_lo < frontier_hi {
            let chunk_len = (frontier_hi - chunk_lo).min(chunk_limit);
            unsafe {
                let st = status_buf.contents() as *mut StatusWords;
                *st = StatusWords::default();
            }
            let rp = LiveRecParams {
                frontier_lo: chunk_lo as u32,
                frontier_len: chunk_len as u32,
                cand_cap: cand_cap as u32,
                table_mask: (table_cap - 1) as u32,
                edge_base: edge_count as u32,
                n_states: seen_count as u32,
                ..LiveRecParams::default()
            };
            let te = Instant::now();
            {
                let cb = queue.new_command_buffer();
                let enc = cb.new_compute_command_encoder();
                enc.set_buffer(0, Some(&states_buf), 0);
                enc.set_buffer(1, Some(&cand_src_buf), 0);
                enc.set_buffer(2, Some(&cand_states_buf), 0);
                enc.set_buffer(3, Some(&cand_ebits_buf), 0);
                enc.set_buffer(4, Some(&cand_dst_buf), 0);
                enc.set_buffer(5, Some(&status_buf), 0);
                enc.set_bytes(
                    6,
                    mem::size_of::<LiveRecParams>() as u64,
                    &rp as *const _ as *const _,
                );
                dispatch_1d(enc, p_expand, chunk_len);
                enc.end_encoding();
                cb.commit();
                cb.wait_until_completed();
            }
            t_expand_ms += te.elapsed().as_secs_f64() * 1000.0;

            let st = unsafe { *(status_buf.contents() as *const StatusWords) };
            if st.fault_kind == 6 {
                // Candidate buffer overflow: grow up to 8M or split the frontier chunk and retry.
                if cand_cap < 8_388_608 {
                    let next_cap = (cand_cap * 2).min(8_388_608);
                    drop(cand_src_buf);
                    drop(cand_states_buf);
                    drop(cand_ebits_buf);
                    drop(cand_dst_buf);
                    drop(cand_slot_buf);
                    cand_cap = next_cap;
                    cand_src_buf = try_alloc_uninit(device, cand_cap * 4)?;
                    cand_states_buf = try_alloc_uninit(device, cand_cap * w * 4)?;
                    cand_ebits_buf = try_alloc_uninit(device, cand_cap * 4)?;
                    cand_dst_buf = try_alloc_uninit(device, cand_cap * 4)?;
                    cand_slot_buf = try_alloc_uninit(device, cand_cap * 4)?;
                    continue;
                }
                if chunk_len > 1 {
                    chunk_limit = chunk_len / 2;
                    continue;
                }
                return Err("single state exceeded GPU liveness candidate cap".to_owned());
            }
            if let Some(outcome) = decode_fault(prog, st, depth) {
                return Ok((outcome, make_stats(depth, rehashes, table_cap, states_cap)));
            }

            generated += ((st.gen_hi as u64) << 32) | (st.gen_lo as u64);
            let cand_count = st.cand_count as usize;
            if cand_count == 0 {
                chunk_lo += chunk_len;
                continue;
            }

            // Ensure edge storage fits this chunk before claiming.
            let needed_edges =
                edge_count
                    .checked_add(cand_count)
                    .filter(|&e| e < (1usize << 31))
                    .ok_or_else(|| "liveness edge count exceeds GPU u32 index limit".to_owned())?;
            if needed_edges > edge_cap {
                let tg = Instant::now();
                let next_ecap = (needed_edges + needed_edges / 2).max(edge_cap * 2);
                edge_src_buf =
                    grow_buffer_blit(device, queue, &edge_src_buf, edge_count * 4, next_ecap * 4)?;
                edge_dst_buf =
                    grow_buffer_blit(device, queue, &edge_dst_buf, edge_count * 4, next_ecap * 4)?;
                edge_bits_buf =
                    grow_buffer_blit(device, queue, &edge_bits_buf, edge_count * 4, next_ecap * 4)?;
                edge_cap = next_ecap;
                t_grow_ms += tg.elapsed().as_secs_f64() * 1000.0;
            }

            // Wait-free claim + exact-sized grow + commit loop until all new candidates settle.
            // Because `live_record_claim` resolves all already-seen edges immediately and counts
            // only genuinely new empty slots in `rec_ctrl[2]`, late levels with 0 new states
            // trigger zero `states` growth, zero table rehashes, and zero commit dispatches.
            loop {
                let tc = Instant::now();
                unsafe {
                    let ctrl = rec_ctrl_buf.contents() as *mut u32;
                    *ctrl.add(1) = 0;
                    *ctrl.add(2) = 0;
                }
                let crp = LiveRecParams {
                    cand_count: cand_count as u32,
                    table_mask: (table_cap - 1) as u32,
                    edge_base: edge_count as u32,
                    n_states: seen_count as u32,
                    ..LiveRecParams::default()
                };
                {
                    let cb = queue.new_command_buffer();
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&states_buf), 0);
                    enc.set_buffer(1, Some(&table_buf), 0);
                    enc.set_buffer(2, Some(&slot_claim_buf), 0);
                    enc.set_buffer(3, Some(&cand_src_buf), 0);
                    enc.set_buffer(4, Some(&cand_states_buf), 0);
                    enc.set_buffer(5, Some(&cand_ebits_buf), 0);
                    enc.set_buffer(6, Some(&cand_dst_buf), 0);
                    enc.set_buffer(7, Some(&cand_slot_buf), 0);
                    enc.set_buffer(8, Some(&edge_src_buf), 0);
                    enc.set_buffer(9, Some(&edge_dst_buf), 0);
                    enc.set_buffer(10, Some(&edge_bits_buf), 0);
                    enc.set_buffer(11, Some(&rec_ctrl_buf), 0);
                    enc.set_bytes(
                        12,
                        mem::size_of::<LiveRecParams>() as u64,
                        &crp as *const _ as *const _,
                    );
                    dispatch_1d(enc, p_claim, cand_count);
                    enc.end_encoding();
                    cb.commit();
                    cb.wait_until_completed();
                }
                t_claim_ms += tc.elapsed().as_secs_f64() * 1000.0;

                let new_claims =
                    unsafe { *(rec_ctrl_buf.contents() as *const u32).add(2) } as usize;
                if new_claims == 0 {
                    break;
                }

                let needed_states = seen_count
                    .checked_add(new_claims)
                    .filter(|&n| n < (1usize << 30))
                    .ok_or_else(|| "liveness state count exceeds GPU u32 index limit".to_owned())?;
                if needed_states > states_cap {
                    let tg = Instant::now();
                    let next_cap = (needed_states + needed_states / 2).max(states_cap * 2);
                    states_buf = grow_buffer_blit(
                        device,
                        queue,
                        &states_buf,
                        seen_count * w * 4,
                        next_cap * w * 4,
                    )?;
                    states_cap = next_cap;
                    t_grow_ms += tg.elapsed().as_secs_f64() * 1000.0;
                }
                if needed_states * 2 > table_cap {
                    let tr = Instant::now();
                    let next_tcap = (needed_states * 2).next_power_of_two();
                    drop(table_buf);
                    drop(slot_claim_buf);
                    table_buf = try_alloc_zeroed_gpu(device, queue, next_tcap * 4)?;
                    slot_claim_buf = try_alloc_zeroed_gpu(device, queue, next_tcap * 4)?;
                    table_cap = next_tcap;
                    rehashes += 1;
                    let rrp = LiveRecParams {
                        table_mask: (table_cap - 1) as u32,
                        n_states: seen_count as u32,
                        ..LiveRecParams::default()
                    };
                    {
                        let cb = queue.new_command_buffer();
                        let enc = cb.new_compute_command_encoder();
                        enc.set_buffer(0, Some(&states_buf), 0);
                        enc.set_buffer(1, Some(&table_buf), 0);
                        enc.set_bytes(
                            2,
                            mem::size_of::<LiveRecParams>() as u64,
                            &rrp as *const _ as *const _,
                        );
                        dispatch_1d(enc, p_rehash, seen_count);
                        enc.end_encoding();
                        cb.commit();
                        cb.wait_until_completed();
                    }
                    t_rehash_ms += tr.elapsed().as_secs_f64() * 1000.0;
                    // Re-claim unresolved candidates into the newly sized table.
                    continue;
                }

                let tcm = Instant::now();
                {
                    let cb = queue.new_command_buffer();
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&states_buf), 0);
                    enc.set_buffer(1, Some(&table_buf), 0);
                    enc.set_buffer(2, Some(&slot_claim_buf), 0);
                    enc.set_buffer(3, Some(&cand_src_buf), 0);
                    enc.set_buffer(4, Some(&cand_states_buf), 0);
                    enc.set_buffer(5, Some(&cand_ebits_buf), 0);
                    enc.set_buffer(6, Some(&cand_dst_buf), 0);
                    enc.set_buffer(7, Some(&cand_slot_buf), 0);
                    enc.set_buffer(8, Some(&edge_src_buf), 0);
                    enc.set_buffer(9, Some(&edge_dst_buf), 0);
                    enc.set_buffer(10, Some(&edge_bits_buf), 0);
                    enc.set_buffer(11, Some(&status_buf), 0);
                    enc.set_buffer(12, Some(&rec_ctrl_buf), 0);
                    enc.set_bytes(
                        13,
                        mem::size_of::<LiveRecParams>() as u64,
                        &crp as *const _ as *const _,
                    );
                    dispatch_1d(enc, p_commit, cand_count);
                    enc.end_encoding();
                    cb.commit();
                    cb.wait_until_completed();
                }
                t_commit_ms += tcm.elapsed().as_secs_f64() * 1000.0;

                let st_after = unsafe { *(status_buf.contents() as *const StatusWords) };
                if let Some(outcome) = decode_fault(prog, st_after, depth) {
                    return Ok((outcome, make_stats(depth, rehashes, table_cap, states_cap)));
                }
                seen_count = unsafe { *(rec_ctrl_buf.contents() as *const u32).add(0) } as usize;
                let retry = unsafe { *(rec_ctrl_buf.contents() as *const u32).add(1) };
                if retry == 0 {
                    break;
                }
            }

            edge_count += cand_count;
            chunk_lo += chunk_len;
        }

        frontier_lo = frontier_hi;
        frontier_hi = seen_count;
        if frontier_lo < frontier_hi {
            depth += 1;
        }
    }

    // Release temporary BFS buffers before allocating SCC arrays.
    drop(table_buf);
    drop(slot_claim_buf);
    drop(cand_src_buf);
    drop(cand_states_buf);
    drop(cand_ebits_buf);
    drop(cand_dst_buf);
    drop(cand_slot_buf);
    drop(rec_ctrl_buf);

    // Phase 2: Evaluate all state liveness predicates across `0..seen_count`.
    let t_phase_bfs_ms = t_bfs.elapsed().as_secs_f64() * 1000.0;
    let t_eval = Instant::now();
    let state_bits_buf = try_alloc_uninit(device, seen_count * 4)?;
    unsafe {
        let st = status_buf.contents() as *mut StatusWords;
        *st = StatusWords::default();
    }
    {
        let erp = LiveRecParams { n_states: seen_count as u32, ..LiveRecParams::default() };
        {
            let cb = queue.new_command_buffer();
            let enc = cb.new_compute_command_encoder();
            enc.set_buffer(0, Some(&states_buf), 0);
            enc.set_buffer(1, Some(&state_bits_buf), 0);
            enc.set_buffer(2, Some(&status_buf), 0);
            enc.set_bytes(3, mem::size_of::<LiveRecParams>() as u64, &erp as *const _ as *const _);
            dispatch_1d(enc, p_eval_states, seen_count);
            enc.end_encoding();
            cb.commit();
            cb.wait_until_completed();
        }
    }
    let eval_st = unsafe { *(status_buf.contents() as *const StatusWords) };
    if let Some(outcome) = decode_fault(prog, eval_st, depth) {
        return Ok((outcome, make_stats(depth, rehashes, table_cap, states_cap)));
    }
    // `states_buf` is no longer needed once `state_bits_buf` is computed.
    drop(states_buf);
    let t_eval_ms = t_eval.elapsed().as_secs_f64() * 1000.0;
    let t_scc_total = Instant::now();
    let mut t_reach_ms = 0.0f64;
    let mut t_trim_ms = 0.0f64;
    let mut t_scc_ms = 0.0f64;
    let mut total_scc_rounds: u32 = 0;

    // Phase 3: Per-part GPU product reachability + trim + Orzan coloring SCC + fairness check.
    let max_auto = live.parts.iter().map(|p| p.automaton.labels.len()).max().unwrap_or(1);
    let max_verts = seen_count
        .checked_mul(max_auto)
        .filter(|&v| v < (1usize << 31))
        .ok_or_else(|| "liveness product graph exceeds 2^31 GPU vertices".to_owned())?;
    let v_bytes = max_verts.max(1) * 4;

    let active_buf = try_alloc_uninit(device, v_bytes)?;
    let label_buf = try_alloc_uninit(device, v_bytes)?;
    let color_buf = try_alloc_uninit(device, v_bytes)?;
    let rev_mark_buf = try_alloc_uninit(device, v_bytes)?;
    let deg_flags_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_count_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_acc_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_wf_dis_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_wf_tk_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_sf_en_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_sf_tk_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_cycle_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_prune_sf_buf = try_alloc_uninit(device, v_bytes)?;
    // Ping-pong compacted active-edge index lists so later SCC coloring rounds skip dead and
    // cross-partition edges.
    let e_bytes = edge_count.max(1) * 4;
    let mut act_edges_a = try_alloc_uninit(device, e_bytes)?;
    let mut act_edges_b = try_alloc_uninit(device, e_bytes)?;
    // ctrl[0] = changed, ctrl[1] = any_active, ctrl[2] = found_violation, ctrl[3] = n_active_edges.
    let scc_ctrl_buf = try_alloc_zeroed(device, 16)?;

    let sp_size = mem::size_of::<LiveSccParams>() as u64;

    for part in &live.parts {
        let mut sp = build_scc_params(part, seen_count as u32, edge_count as u32)?;
        let k = sp.n_auto as usize;
        let n_verts = sp.n_verts as usize;
        if n_verts == 0 || part.automaton.initial.is_empty() {
            continue;
        }
        // Stuttering self-loops `(s, q) -> (s, q)` never propagate reachability, higher colors,
        // or backward reachability; only cross-automaton stutters `(s, q) -> (s, q')` (`q' != q`)
        // can change those sets.
        let has_nontrivial_stutter =
            (0..k).any(|q| sp.q_stutter_ok[q] != 0 && (sp.q_next_mask[q] & !(1u32 << q)) != 0);

        // Zero `active` and `label`, then seed initial product vertices `(s, q)`.
        {
            let cb = queue.new_command_buffer();
            let blit = cb.new_blit_command_encoder();
            blit.fill_buffer(&active_buf, metal::NSRange::new(0, (n_verts * 4) as u64), 0);
            blit.fill_buffer(&label_buf, metal::NSRange::new(0, (n_verts * 4) as u64), 0);
            blit.end_encoding();
            cb.commit();
            cb.wait_until_completed();
        }
        unsafe {
            let act = active_buf.contents() as *mut u32;
            for s in 0..n_init {
                for &q in &part.automaton.initial {
                    *act.add(s * k + q as usize) = 1;
                }
            }
        }

        // 3a. Forward reachability on product graph (batched 4 hops per commit).
        let t_r = Instant::now();
        loop {
            unsafe {
                let c = scc_ctrl_buf.contents() as *mut u32;
                *c.add(0) = 0;
            }
            {
                let cb = queue.new_command_buffer();
                for _ in 0..4 {
                    if edge_count > 0 {
                        let enc = cb.new_compute_command_encoder();
                        enc.set_buffer(0, Some(&edge_src_buf), 0);
                        enc.set_buffer(1, Some(&edge_dst_buf), 0);
                        enc.set_buffer(2, Some(&edge_bits_buf), 0);
                        enc.set_buffer(3, Some(&state_bits_buf), 0);
                        enc.set_buffer(4, Some(&active_buf), 0);
                        enc.set_buffer(5, Some(&scc_ctrl_buf), 0);
                        enc.set_bytes(6, sp_size, &sp as *const _ as *const _);
                        dispatch_1d(enc, p_reach_edges, edge_count);
                        enc.end_encoding();
                    }
                    if has_nontrivial_stutter {
                        let enc = cb.new_compute_command_encoder();
                        enc.set_buffer(0, Some(&state_bits_buf), 0);
                        enc.set_buffer(1, Some(&active_buf), 0);
                        enc.set_buffer(2, Some(&scc_ctrl_buf), 0);
                        enc.set_bytes(3, sp_size, &sp as *const _ as *const _);
                        dispatch_1d(enc, p_reach_stutter, seen_count);
                        enc.end_encoding();
                    }
                }
                cb.commit();
                cb.wait_until_completed();
            }
            let changed = unsafe { *(scc_ctrl_buf.contents() as *const u32).add(0) };
            if changed == 0 {
                break;
            }
        }

        t_reach_ms += t_r.elapsed().as_secs_f64() * 1000.0;
        // 3b. Iterative in-degree / out-degree trimming (deletes acyclic prefixes & suffixes).
        let t_t = Instant::now();
        let mut any_left;
        loop {
            unsafe {
                let c = scc_ctrl_buf.contents() as *mut u32;
                *c.add(0) = 0;
                *c.add(1) = 0;
            }
            {
                let cb = queue.new_command_buffer();
                {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&deg_flags_buf), 0);
                    enc.set_bytes(1, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_trim_clear, n_verts);
                    enc.end_encoding();
                }
                if edge_count > 0 {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&edge_src_buf), 0);
                    enc.set_buffer(1, Some(&edge_dst_buf), 0);
                    enc.set_buffer(2, Some(&edge_bits_buf), 0);
                    enc.set_buffer(3, Some(&state_bits_buf), 0);
                    enc.set_buffer(4, Some(&active_buf), 0);
                    enc.set_buffer(5, Some(&deg_flags_buf), 0);
                    enc.set_bytes(6, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_trim_edges, edge_count);
                    enc.end_encoding();
                }
                {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&state_bits_buf), 0);
                    enc.set_buffer(1, Some(&active_buf), 0);
                    enc.set_buffer(2, Some(&deg_flags_buf), 0);
                    enc.set_bytes(3, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_trim_stutter, seen_count);
                    enc.end_encoding();
                }
                {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&active_buf), 0);
                    enc.set_buffer(1, Some(&deg_flags_buf), 0);
                    enc.set_buffer(2, Some(&scc_ctrl_buf), 0);
                    enc.set_bytes(3, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_trim_apply, n_verts);
                    enc.end_encoding();
                }
                cb.commit();
                cb.wait_until_completed();
            }
            let (changed, active) = unsafe {
                let c = scc_ctrl_buf.contents() as *const u32;
                (*c.add(0), *c.add(1))
            };
            any_left = active != 0;
            if changed == 0 || !any_left {
                break;
            }
        }
        t_trim_ms += t_t.elapsed().as_secs_f64() * 1000.0;
        if !any_left {
            continue;
        }

        // 3c. Orzan coloring SCC + fairness check + Emerson-Lei strong-fairness pruning loop.
        // Compact the active intra-partition edge list before round 1 and after each round so
        // retired and cross-partition edges are never scanned again.
        let t_s = Instant::now();
        let mut n_act_edges: usize = if edge_count > 0 {
            unsafe {
                *(scc_ctrl_buf.contents() as *mut u32).add(3) = 0;
            }
            {
                let cb = queue.new_command_buffer();
                let enc = cb.new_compute_command_encoder();
                enc.set_buffer(0, Some(&edge_src_buf), 0);
                enc.set_buffer(1, Some(&edge_dst_buf), 0);
                enc.set_buffer(2, Some(&edge_bits_buf), 0);
                enc.set_buffer(3, Some(&state_bits_buf), 0);
                enc.set_buffer(4, Some(&active_buf), 0);
                enc.set_buffer(5, Some(&label_buf), 0);
                enc.set_buffer(6, Some(&act_edges_a), 0);
                enc.set_buffer(7, Some(&scc_ctrl_buf), 0);
                enc.set_bytes(8, sp_size, &sp as *const _ as *const _);
                dispatch_1d(enc, p_compact_edges_init, edge_count);
                enc.end_encoding();
                cb.commit();
                cb.wait_until_completed();
            }
            unsafe { *(scc_ctrl_buf.contents() as *const u32).add(3) as usize }
        } else {
            0
        };
        sp.n_active_edges = n_act_edges as u32;

        loop {
            total_scc_rounds += 1;
            // Init round + first batch of forward max-color propagation.
            unsafe {
                let c = scc_ctrl_buf.contents() as *mut u32;
                *c.add(0) = 0;
                *c.add(1) = 0;
                *c.add(2) = 0;
            }
            {
                let cb = queue.new_command_buffer();
                {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&active_buf), 0);
                    enc.set_buffer(1, Some(&color_buf), 0);
                    enc.set_buffer(2, Some(&rev_mark_buf), 0);
                    enc.set_buffer(3, Some(&scc_count_buf), 0);
                    enc.set_buffer(4, Some(&scc_acc_buf), 0);
                    enc.set_buffer(5, Some(&scc_wf_dis_buf), 0);
                    enc.set_buffer(6, Some(&scc_wf_tk_buf), 0);
                    enc.set_buffer(7, Some(&scc_sf_en_buf), 0);
                    enc.set_buffer(8, Some(&scc_sf_tk_buf), 0);
                    enc.set_buffer(9, Some(&scc_cycle_buf), 0);
                    enc.set_buffer(10, Some(&scc_prune_sf_buf), 0);
                    enc.set_bytes(11, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_init_round, n_verts);
                    enc.end_encoding();
                }
                if n_act_edges > 0 || has_nontrivial_stutter {
                    for _ in 0..6 {
                        if n_act_edges > 0 {
                            let enc = cb.new_compute_command_encoder();
                            enc.set_buffer(0, Some(&act_edges_a), 0);
                            enc.set_buffer(1, Some(&edge_src_buf), 0);
                            enc.set_buffer(2, Some(&edge_dst_buf), 0);
                            enc.set_buffer(3, Some(&edge_bits_buf), 0);
                            enc.set_buffer(4, Some(&state_bits_buf), 0);
                            enc.set_buffer(5, Some(&active_buf), 0);
                            enc.set_buffer(6, Some(&label_buf), 0);
                            enc.set_buffer(7, Some(&color_buf), 0);
                            enc.set_buffer(8, Some(&scc_ctrl_buf), 0);
                            enc.set_bytes(9, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_fwd_edges, n_act_edges);
                            enc.end_encoding();
                        }
                        if has_nontrivial_stutter {
                            let enc = cb.new_compute_command_encoder();
                            enc.set_buffer(0, Some(&state_bits_buf), 0);
                            enc.set_buffer(1, Some(&active_buf), 0);
                            enc.set_buffer(2, Some(&label_buf), 0);
                            enc.set_buffer(3, Some(&color_buf), 0);
                            enc.set_buffer(4, Some(&scc_ctrl_buf), 0);
                            enc.set_bytes(5, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_fwd_stutter, seen_count);
                            enc.end_encoding();
                        }
                    }
                }
                cb.commit();
                cb.wait_until_completed();
            }

            while unsafe { *(scc_ctrl_buf.contents() as *const u32).add(0) } != 0 {
                unsafe {
                    *(scc_ctrl_buf.contents() as *mut u32).add(0) = 0;
                }
                {
                    let cb = queue.new_command_buffer();
                    for _ in 0..6 {
                        if n_act_edges > 0 {
                            let enc = cb.new_compute_command_encoder();
                            enc.set_buffer(0, Some(&act_edges_a), 0);
                            enc.set_buffer(1, Some(&edge_src_buf), 0);
                            enc.set_buffer(2, Some(&edge_dst_buf), 0);
                            enc.set_buffer(3, Some(&edge_bits_buf), 0);
                            enc.set_buffer(4, Some(&state_bits_buf), 0);
                            enc.set_buffer(5, Some(&active_buf), 0);
                            enc.set_buffer(6, Some(&label_buf), 0);
                            enc.set_buffer(7, Some(&color_buf), 0);
                            enc.set_buffer(8, Some(&scc_ctrl_buf), 0);
                            enc.set_bytes(9, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_fwd_edges, n_act_edges);
                            enc.end_encoding();
                        }
                        if has_nontrivial_stutter {
                            let enc = cb.new_compute_command_encoder();
                            enc.set_buffer(0, Some(&state_bits_buf), 0);
                            enc.set_buffer(1, Some(&active_buf), 0);
                            enc.set_buffer(2, Some(&label_buf), 0);
                            enc.set_buffer(3, Some(&color_buf), 0);
                            enc.set_buffer(4, Some(&scc_ctrl_buf), 0);
                            enc.set_bytes(5, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_fwd_stutter, seen_count);
                            enc.end_encoding();
                        }
                    }
                    cb.commit();
                    cb.wait_until_completed();
                }
            }

            // Mark SCC roots + first batch of backward propagation inside same color.
            unsafe {
                *(scc_ctrl_buf.contents() as *mut u32).add(0) = 0;
            }
            {
                let cb = queue.new_command_buffer();
                {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&active_buf), 0);
                    enc.set_buffer(1, Some(&color_buf), 0);
                    enc.set_buffer(2, Some(&rev_mark_buf), 0);
                    enc.set_bytes(3, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_mark_roots, n_verts);
                    enc.end_encoding();
                }
                if n_act_edges > 0 || has_nontrivial_stutter {
                    for _ in 0..6 {
                        if n_act_edges > 0 {
                            let enc = cb.new_compute_command_encoder();
                            enc.set_buffer(0, Some(&act_edges_a), 0);
                            enc.set_buffer(1, Some(&edge_src_buf), 0);
                            enc.set_buffer(2, Some(&edge_dst_buf), 0);
                            enc.set_buffer(3, Some(&edge_bits_buf), 0);
                            enc.set_buffer(4, Some(&state_bits_buf), 0);
                            enc.set_buffer(5, Some(&active_buf), 0);
                            enc.set_buffer(6, Some(&color_buf), 0);
                            enc.set_buffer(7, Some(&rev_mark_buf), 0);
                            enc.set_buffer(8, Some(&scc_ctrl_buf), 0);
                            enc.set_bytes(9, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_bwd_edges, n_act_edges);
                            enc.end_encoding();
                        }
                        if has_nontrivial_stutter {
                            let enc = cb.new_compute_command_encoder();
                            enc.set_buffer(0, Some(&state_bits_buf), 0);
                            enc.set_buffer(1, Some(&active_buf), 0);
                            enc.set_buffer(2, Some(&color_buf), 0);
                            enc.set_buffer(3, Some(&rev_mark_buf), 0);
                            enc.set_buffer(4, Some(&scc_ctrl_buf), 0);
                            enc.set_bytes(5, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_bwd_stutter, seen_count);
                            enc.end_encoding();
                        }
                    }
                }
                cb.commit();
                cb.wait_until_completed();
            }

            while unsafe { *(scc_ctrl_buf.contents() as *const u32).add(0) } != 0 {
                unsafe {
                    *(scc_ctrl_buf.contents() as *mut u32).add(0) = 0;
                }
                {
                    let cb = queue.new_command_buffer();
                    for _ in 0..6 {
                        if n_act_edges > 0 {
                            let enc = cb.new_compute_command_encoder();
                            enc.set_buffer(0, Some(&act_edges_a), 0);
                            enc.set_buffer(1, Some(&edge_src_buf), 0);
                            enc.set_buffer(2, Some(&edge_dst_buf), 0);
                            enc.set_buffer(3, Some(&edge_bits_buf), 0);
                            enc.set_buffer(4, Some(&state_bits_buf), 0);
                            enc.set_buffer(5, Some(&active_buf), 0);
                            enc.set_buffer(6, Some(&color_buf), 0);
                            enc.set_buffer(7, Some(&rev_mark_buf), 0);
                            enc.set_buffer(8, Some(&scc_ctrl_buf), 0);
                            enc.set_bytes(9, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_bwd_edges, n_act_edges);
                            enc.end_encoding();
                        }
                        if has_nontrivial_stutter {
                            let enc = cb.new_compute_command_encoder();
                            enc.set_buffer(0, Some(&state_bits_buf), 0);
                            enc.set_buffer(1, Some(&active_buf), 0);
                            enc.set_buffer(2, Some(&color_buf), 0);
                            enc.set_buffer(3, Some(&rev_mark_buf), 0);
                            enc.set_buffer(4, Some(&scc_ctrl_buf), 0);
                            enc.set_bytes(5, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_bwd_stutter, seen_count);
                            enc.end_encoding();
                        }
                    }
                    cb.commit();
                    cb.wait_until_completed();
                }
            }

            // Evaluate SCC acceptance + fairness + Emerson-Lei prune + retire + compact edges in
            // one commit.
            unsafe {
                let c = scc_ctrl_buf.contents() as *mut u32;
                *c.add(1) = 0;
                *c.add(2) = 0;
                *c.add(3) = 0;
            }
            {
                let cb = queue.new_command_buffer();
                {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&state_bits_buf), 0);
                    enc.set_buffer(1, Some(&active_buf), 0);
                    enc.set_buffer(2, Some(&color_buf), 0);
                    enc.set_buffer(3, Some(&rev_mark_buf), 0);
                    enc.set_buffer(4, Some(&scc_count_buf), 0);
                    enc.set_buffer(5, Some(&scc_acc_buf), 0);
                    enc.set_buffer(6, Some(&scc_wf_dis_buf), 0);
                    enc.set_buffer(7, Some(&scc_sf_en_buf), 0);
                    enc.set_buffer(8, Some(&scc_cycle_buf), 0);
                    enc.set_bytes(9, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_check_verts, n_verts);
                    enc.end_encoding();
                }
                if n_act_edges > 0 {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&act_edges_a), 0);
                    enc.set_buffer(1, Some(&edge_src_buf), 0);
                    enc.set_buffer(2, Some(&edge_dst_buf), 0);
                    enc.set_buffer(3, Some(&edge_bits_buf), 0);
                    enc.set_buffer(4, Some(&state_bits_buf), 0);
                    enc.set_buffer(5, Some(&active_buf), 0);
                    enc.set_buffer(6, Some(&color_buf), 0);
                    enc.set_buffer(7, Some(&rev_mark_buf), 0);
                    enc.set_buffer(8, Some(&scc_wf_tk_buf), 0);
                    enc.set_buffer(9, Some(&scc_sf_tk_buf), 0);
                    enc.set_buffer(10, Some(&scc_cycle_buf), 0);
                    enc.set_bytes(11, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_check_edges, n_act_edges);
                    enc.end_encoding();
                }
                {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&active_buf), 0);
                    enc.set_buffer(1, Some(&color_buf), 0);
                    enc.set_buffer(2, Some(&rev_mark_buf), 0);
                    enc.set_buffer(3, Some(&scc_count_buf), 0);
                    enc.set_buffer(4, Some(&scc_acc_buf), 0);
                    enc.set_buffer(5, Some(&scc_wf_dis_buf), 0);
                    enc.set_buffer(6, Some(&scc_wf_tk_buf), 0);
                    enc.set_buffer(7, Some(&scc_sf_en_buf), 0);
                    enc.set_buffer(8, Some(&scc_sf_tk_buf), 0);
                    enc.set_buffer(9, Some(&scc_cycle_buf), 0);
                    enc.set_buffer(10, Some(&scc_prune_sf_buf), 0);
                    enc.set_buffer(11, Some(&scc_ctrl_buf), 0);
                    enc.set_bytes(12, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_decide, n_verts);
                    enc.end_encoding();
                }
                {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&state_bits_buf), 0);
                    enc.set_buffer(1, Some(&active_buf), 0);
                    enc.set_buffer(2, Some(&label_buf), 0);
                    enc.set_buffer(3, Some(&color_buf), 0);
                    enc.set_buffer(4, Some(&rev_mark_buf), 0);
                    enc.set_buffer(5, Some(&scc_prune_sf_buf), 0);
                    enc.set_buffer(6, Some(&scc_ctrl_buf), 0);
                    enc.set_bytes(7, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_advance, n_verts);
                    enc.end_encoding();
                }
                if n_act_edges > 0 {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&act_edges_a), 0);
                    enc.set_buffer(1, Some(&edge_src_buf), 0);
                    enc.set_buffer(2, Some(&edge_dst_buf), 0);
                    enc.set_buffer(3, Some(&edge_bits_buf), 0);
                    enc.set_buffer(4, Some(&state_bits_buf), 0);
                    enc.set_buffer(5, Some(&active_buf), 0);
                    enc.set_buffer(6, Some(&label_buf), 0);
                    enc.set_buffer(7, Some(&act_edges_b), 0);
                    enc.set_buffer(8, Some(&scc_ctrl_buf), 0);
                    enc.set_bytes(9, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_compact_edges, n_act_edges);
                    enc.end_encoding();
                }
                cb.commit();
                cb.wait_until_completed();
            }

            let (any_active, found_violation, next_edges) = unsafe {
                let c = scc_ctrl_buf.contents() as *const u32;
                (*c.add(1), *c.add(2), *c.add(3) as usize)
            };
            if found_violation != 0 {
                return Ok((
                    PackedOutcome::LivenessViolation {
                        distinct: seen_count as u64,
                        generated,
                        depth,
                    },
                    make_stats(depth, rehashes, table_cap, states_cap),
                ));
            }
            if any_active == 0 {
                break;
            }
            mem::swap(&mut act_edges_a, &mut act_edges_b);
            n_act_edges = next_edges;
            sp.n_active_edges = n_act_edges as u32;
        }
        t_scc_ms += t_s.elapsed().as_secs_f64() * 1000.0;
    }

    if std::env::var_os("SPOCK_GPU_DEBUG").is_some() {
        eprintln!(
            "spock_gpu live debug: states={} edges={} parts={} | bfs={:.1}ms (exp={:.1} clm={:.1} cmt={:.1} reh={:.1} grw={:.1}) eval={:.1}ms scc_total={:.1}ms (reach={:.1} trim={:.1} color={:.1} rounds={})",
            seen_count,
            edge_count,
            live.parts.len(),
            t_phase_bfs_ms,
            t_expand_ms,
            t_claim_ms,
            t_commit_ms,
            t_rehash_ms,
            t_grow_ms,
            t_eval_ms,
            t_scc_total.elapsed().as_secs_f64() * 1000.0,
            t_reach_ms,
            t_trim_ms,
            t_scc_ms,
            total_scc_rounds,
        );
    }

    Ok((
        PackedOutcome::Ok { distinct: seen_count as u64, generated, depth },
        make_stats(depth, rehashes, table_cap, states_cap),
    ))
}
