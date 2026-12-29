//! Metal GPU recording BFS + LTL/fairness SCC liveness checker (RFD0010).
//!
//! Executes temporal liveness models end-to-end on Apple Silicon Metal:
//! 1. Exact-state recording BFS (`live_record_expand` + wait-free `live_record_claim`/`commit`)
//!    that stores exact packed states, deduplicated state IDs, and non-stuttering edges with
//!    formula step-predicate bitmasks.
//! 2. Parallel evaluation of state formula predicates (`live_eval_all_states`).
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
    live_scc::{LiveSccParams, RECURRENCE_ROUNDS, build_scc_params, recurrence_params},
    lower::PackedProgram,
    metal_rt::{
        GpuStats, StatusWords, compile_library_with_deadline, decode_fault, try_alloc_uninit,
        try_alloc_zeroed, try_alloc_zeroed_gpu, wait_cmd,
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
    edge_cap: u32,
}

const LIVE_REC_KERNEL_NAMES: &[&str] = &[
    "live_record_expand",
    "live_record_claim",
    "live_record_commit",
    "live_record_resolve",
    "live_rehash_table",
    "live_eval_all_states",
    "live_scc_check_edges",
    "live_fair_states",
    "live_possible_acceptance",
];
const RECORD_ONLY: &[&str] = LIVE_REC_KERNEL_NAMES.split_at(6).0;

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
    "live_path_step",
    "live_possible_acceptance",
];

struct CachedSccPipelines {
    _lib: metal::Library,
    pipes: Vec<ComputePipelineState>,
}

// SAFETY: Metal `Library` and `ComputePipelineState` are immutable thread-safe objects once built.
unsafe impl Send for CachedSccPipelines {}
unsafe impl Sync for CachedSccPipelines {}

fn scc_pipelines() -> Result<&'static [ComputePipelineState], String> {
    // Compilation can fail because this model has already consumed its
    // budget. Cache only a successful compile, so the next check can retry.
    static SCC_CACHE: OnceLock<CachedSccPipelines> = OnceLock::new();
    cached_scc_pipelines(&SCC_CACHE)
}

fn cached_scc_pipelines(
    cache: &OnceLock<CachedSccPipelines>,
) -> Result<&[ComputePipelineState], String> {
    if let Some(cached) = cache.get() {
        return Ok(&cached.pipes);
    }
    let mut source = emit_msl_liveness_scc().to_owned();
    source.push_str(include_str!("metal_recurrence.metal"));
    let (lib, pipes) = compile_library_with_deadline(source, LIVE_SCC_KERNEL_NAMES)?;
    let cached = cache.get_or_init(|| CachedSccPipelines { _lib: lib, pipes });
    Ok(&cached.pipes)
}

#[test]
fn exhausted_compilation_falls_back_and_next_check_retries() {
    use crate::{Backend, GpuCheckResult, check_with_cache};
    use spock_engine::{Options, Outcome};

    if metal::Device::system_default().is_none() {
        return;
    }
    let src = r#"
        struct State { x: 0..=2 }
        impl State {
            action init() -> State { State { x: 0 } }
            action step(self) -> State { require self.x < 2; Self { x: self.x + 1 } }
            fn live() -> Temporal { eventually(fn(s: State) { s.x == 2 }) }
        }
        model example {
            init = State::init; next = State::step; deadlock = false;
            fairness = [weakly_fair(State::step)]; properties = [State::live];
        }
    "#;
    let prog = spock_types::load("inline.spock", src, Some("example")).unwrap();
    let run = || check_with_cache(&prog, &Options::exact(), Backend::Auto, None).unwrap();
    let cache = OnceLock::new();
    {
        let _budget = crate::metal_rt::CompileBudget::with_limit(std::time::Duration::ZERO);
        let GpuCheckResult::Ineligible(reason) = run() else {
            panic!("an exhausted compiler must request CPU fallback");
        };
        assert!(reason.to_string().contains("compile budget"), "{reason}");
        assert!(cached_scc_pipelines(&cache).is_err());
        assert!(cache.get().is_none());
    }
    let GpuCheckResult::Checked { report, replayed_on_cpu, .. } = run() else {
        panic!("the next check must be able to compile and run on Metal");
    };
    assert!(!replayed_on_cpu);
    assert!(matches!(report.outcome, Outcome::Ok));
    assert_eq!((report.distinct, report.generated, report.depth), (3, 3, 3));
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
            wait_cmd(cb)?;
        }
    }
    Ok(next)
}

pub(crate) fn run_metal_liveness(
    device: &Device,
    queue: &CommandQueue,
    prog: &PackedProgram,
    init_packed: &crate::Initial<'_>,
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
    let defer = live.defers_fairness();
    let kernels = if defer { LIVE_REC_KERNEL_NAMES } else { RECORD_ONLY };
    let (_lib, rec_pipes) = compile_library_with_deadline(msl, kernels)?;
    let scc_pipes = scc_pipelines()?;
    let [p_expand, p_claim, p_commit, p_resolve, p_rehash, p_eval_states, deferred @ ..] =
        rec_pipes.as_slice()
    else {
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
        p_path_step,
        p_possible,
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
    // Recording kernels address edges and packed state words with u32 indices.
    if n_init > u32::MAX as usize || w == 0 {
        return Err("invalid Metal liveness initial state layout".to_owned());
    }
    let mut states_cap: usize = (n_init + n_init / 4).max(65_536);
    if states_cap > u32::MAX as usize / w.max(6) {
        return Err("Metal liveness initial buffer exceeds the device index range".to_owned());
    }
    let mut table_cap: usize = (states_cap * 2).next_power_of_two();
    let mut edge_cap: usize = (states_cap * 6).max(1_048_576);
    let mut cand_cap: usize = 2_097_152;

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

    // Helper: grow all three edge arrays in a single blit command buffer.
    let grow_edge_buffers = |src: &metal::Buffer,
                             dst: &metal::Buffer,
                             bits: &metal::Buffer,
                             used: usize,
                             next_cap: usize|
     -> Result<(metal::Buffer, metal::Buffer, metal::Buffer), String> {
        let bytes =
            next_cap.checked_mul(4).ok_or_else(|| "edge buffer size overflow".to_owned())?;
        let n_src = try_alloc_uninit(device, bytes)?;
        let n_dst = try_alloc_uninit(device, bytes)?;
        let n_bits = try_alloc_uninit(device, bytes)?;
        if used > 0 {
            let copy_bytes = (used * 4) as u64;
            let cb = queue.new_command_buffer();
            let blit = cb.new_blit_command_encoder();
            blit.copy_from_buffer(src, 0, &n_src, 0, copy_bytes);
            blit.copy_from_buffer(dst, 0, &n_dst, 0, copy_bytes);
            blit.copy_from_buffer(bits, 0, &n_bits, 0, copy_bytes);
            blit.end_encoding();
            wait_cmd(cb)?;
        }
        Ok((n_src, n_dst, n_bits))
    };

    let status_buf = try_alloc_zeroed(device, mem::size_of::<StatusWords>())?;
    // rec_ctrl[0] = seen_count, rec_ctrl[1] = any_retry, rec_ctrl[2] = new_claims
    let rec_ctrl_buf = try_alloc_zeroed(device, 16)?;

    // Upload initial packed states into `states[0..n_init]` and hash them into `table`.
    unsafe {
        let ptr = states_buf.contents() as *mut u32;
        match init_packed {
            crate::Initial::Words(words) if w == 1 => {
                std::ptr::copy_nonoverlapping(words.as_ptr(), ptr, n_init);
            }
            crate::Initial::Rows(rows) if w > 0 => {
                for (i, row) in rows.iter().enumerate() {
                    if row.len() != w {
                        return Err("invalid Metal liveness initial state width".to_owned());
                    }
                    std::ptr::copy_nonoverlapping(row.as_ptr(), ptr.add(i * w), w);
                }
            }
            _ => return Err("invalid Metal liveness initial state layout".to_owned()),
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
            wait_cmd(cb)?;
        }
    }

    let mut seen_count: usize = n_init;
    let mut edge_count: usize = 0;
    let mut frontier_lo: usize = 0;
    let mut frontier_hi: usize = n_init;
    let mut depth: u32 = 1;
    let mut generated: u64 = init_generated;
    let mut rehashes: u32 = 0;
    // Recorded edge index ranges per BFS level, used for single-pass topological reachability
    // pre-sweeps in Phase 3a.
    let mut level_edge_ranges: Vec<(usize, usize)> = Vec::new();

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
    let mut max_out_deg: usize = 8;
    while frontier_lo < frontier_hi {
        let level_edge_start = edge_count;
        let mut chunk_lo = frontier_lo;
        // Proactively bound each chunk so candidates stay within `cand_cap` (hot in SLC)
        // and avoid wasted overflow expand passes.
        let mut chunk_limit =
            (cand_cap / max_out_deg.max(1)).max(16_384).min(frontier_hi - frontier_lo);
        while chunk_lo < frontier_hi {
            let chunk_len = (frontier_hi - chunk_lo).min(chunk_limit);
            let est_chunk_edges = chunk_len.saturating_mul(max_out_deg);
            if edge_count.saturating_add(est_chunk_edges) > edge_cap {
                let tg = Instant::now();
                let target = edge_count.saturating_add(est_chunk_edges);
                let next_ecap = (target + target / 2).max(edge_cap * 2);
                if next_ecap >= (1usize << 31) {
                    return Err("liveness edge count exceeds GPU u32 index limit".to_owned());
                }
                let (ns, nd, nb) = grow_edge_buffers(
                    &edge_src_buf,
                    &edge_dst_buf,
                    &edge_bits_buf,
                    edge_count,
                    next_ecap,
                )?;
                edge_src_buf = ns;
                edge_dst_buf = nd;
                edge_bits_buf = nb;
                edge_cap = next_ecap;
                t_grow_ms += tg.elapsed().as_secs_f64() * 1000.0;
            }
            unsafe {
                let st = status_buf.contents() as *mut StatusWords;
                *st = StatusWords::default();
                let ctrl = rec_ctrl_buf.contents() as *mut u32;
                *ctrl.add(1) = 0;
                *ctrl.add(2) = 0;
            }
            let rp = LiveRecParams {
                frontier_lo: chunk_lo as u32,
                frontier_len: chunk_len as u32,
                cand_cap: cand_cap as u32,
                table_mask: (table_cap - 1) as u32,
                edge_base: edge_count as u32,
                n_states: seen_count as u32,
                edge_cap: edge_cap as u32,
                ..LiveRecParams::default()
            };
            let te = Instant::now();
            {
                let cb = queue.new_command_buffer();
                let enc = cb.new_compute_command_encoder();
                enc.set_buffer(0, Some(&states_buf), 0);
                enc.set_buffer(1, Some(&table_buf), 0);
                enc.set_buffer(2, Some(&edge_src_buf), 0);
                enc.set_buffer(3, Some(&edge_dst_buf), 0);
                enc.set_buffer(4, Some(&edge_bits_buf), 0);
                enc.set_buffer(5, Some(&cand_src_buf), 0);
                enc.set_buffer(6, Some(&cand_states_buf), 0);
                enc.set_buffer(7, Some(&cand_ebits_buf), 0);
                enc.set_buffer(8, Some(&cand_dst_buf), 0);
                enc.set_buffer(9, Some(&cand_slot_buf), 0);
                enc.set_buffer(10, Some(&slot_claim_buf), 0);
                enc.set_buffer(11, Some(&rec_ctrl_buf), 0);
                enc.set_buffer(12, Some(&status_buf), 0);
                enc.set_bytes(
                    13,
                    mem::size_of::<LiveRecParams>() as u64,
                    &rp as *const _ as *const _,
                );
                dispatch_1d(enc, p_expand, chunk_len);
                enc.end_encoding();
                wait_cmd(cb)?;
            }
            t_expand_ms += te.elapsed().as_secs_f64() * 1000.0;

            let st = unsafe { *(status_buf.contents() as *const StatusWords) };
            let clear_slot_claim = || {
                let cb = queue.new_command_buffer();
                let blit = cb.new_blit_command_encoder();
                blit.fill_buffer(
                    &slot_claim_buf,
                    metal::NSRange::new(0, (table_cap * 4) as u64),
                    0,
                );
                blit.end_encoding();
                wait_cmd(cb)
            };
            if st.fault_kind == 11 {
                // Direct-hit edge buffer overflow: clear partial claims, grow `edge_*`
                // (preserving committed `0..edge_count`), and retry this chunk cleanly.
                let tg = Instant::now();
                clear_slot_claim()?;
                let est_needed = edge_count
                    .saturating_add(st.next_count as usize)
                    .saturating_add(st.cand_count as usize)
                    .saturating_add(524_288);
                let next_ecap = (est_needed + est_needed / 2).max(edge_cap * 2);
                if next_ecap >= (1usize << 31) {
                    return Err("liveness edge count exceeds GPU u32 index limit".to_owned());
                }
                let (ns, nd, nb) = grow_edge_buffers(
                    &edge_src_buf,
                    &edge_dst_buf,
                    &edge_bits_buf,
                    edge_count,
                    next_ecap,
                )?;
                edge_src_buf = ns;
                edge_dst_buf = nd;
                edge_bits_buf = nb;
                edge_cap = next_ecap;
                t_grow_ms += tg.elapsed().as_secs_f64() * 1000.0;
                continue;
            }
            if st.fault_kind == 6 {
                // Candidate buffer overflow: clear partial claims, then split chunk to stay
                // SLC-resident (growing `cand_cap` only if a small chunk still overflows).
                clear_slot_claim()?;
                if chunk_len > 4_096 {
                    chunk_limit = chunk_len / 2;
                    max_out_deg = (max_out_deg * 2).min(256);
                    continue;
                }
                if cand_cap < 8_388_608 {
                    let tg = Instant::now();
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
                    t_grow_ms += tg.elapsed().as_secs_f64() * 1000.0;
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
            let hit_edges = st.next_count as usize;
            edge_count += hit_edges;
            let cand_count = st.cand_count as usize;
            let chunk_edges = hit_edges + cand_count;
            if chunk_len >= 1_024 {
                let obs_deg = chunk_edges.div_ceil(chunk_len).max(1);
                max_out_deg = max_out_deg.max(obs_deg.saturating_add(2)).min(256);
            }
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
                let (ns, nd, nb) = grow_edge_buffers(
                    &edge_src_buf,
                    &edge_dst_buf,
                    &edge_bits_buf,
                    edge_count,
                    next_ecap,
                )?;
                edge_src_buf = ns;
                edge_dst_buf = nd;
                edge_bits_buf = nb;
                edge_cap = next_ecap;
                t_grow_ms += tg.elapsed().as_secs_f64() * 1000.0;
            }

            // Pass-1 claim was already fused into `live_record_expand`, so `slot_claim` and
            // `rec_ctrl[2]` (`new_claims`) are ready immediately — skipping `live_record_claim`
            // on the first pass whenever no rehash is needed.
            let mut already_claimed = true;
            loop {
                let crp = LiveRecParams {
                    cand_count: cand_count as u32,
                    table_mask: (table_cap - 1) as u32,
                    edge_base: edge_count as u32,
                    n_states: seen_count as u32,
                    ..LiveRecParams::default()
                };
                let has_headroom = !already_claimed
                    && seen_count
                        .checked_add(cand_count)
                        .is_some_and(|n| n <= states_cap && n * 2 <= table_cap);
                if !already_claimed {
                    unsafe {
                        let ctrl = rec_ctrl_buf.contents() as *mut u32;
                        *ctrl.add(1) = 0;
                        *ctrl.add(2) = 0;
                    }
                } else {
                    unsafe {
                        let ctrl = rec_ctrl_buf.contents() as *mut u32;
                        *ctrl.add(1) = 0;
                    }
                }
                if has_headroom {
                    let tc = Instant::now();
                    {
                        let cb = queue.new_command_buffer();
                        {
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
                        }
                        {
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
                        }
                        {
                            let enc = cb.new_compute_command_encoder();
                            enc.set_buffer(0, Some(&states_buf), 0);
                            enc.set_buffer(1, Some(&table_buf), 0);
                            enc.set_buffer(2, Some(&cand_src_buf), 0);
                            enc.set_buffer(3, Some(&cand_states_buf), 0);
                            enc.set_buffer(4, Some(&cand_ebits_buf), 0);
                            enc.set_buffer(5, Some(&cand_dst_buf), 0);
                            enc.set_buffer(6, Some(&cand_slot_buf), 0);
                            enc.set_buffer(7, Some(&edge_src_buf), 0);
                            enc.set_buffer(8, Some(&edge_dst_buf), 0);
                            enc.set_buffer(9, Some(&edge_bits_buf), 0);
                            enc.set_buffer(10, Some(&rec_ctrl_buf), 0);
                            enc.set_bytes(
                                11,
                                mem::size_of::<LiveRecParams>() as u64,
                                &crp as *const _ as *const _,
                            );
                            dispatch_1d(enc, p_resolve, cand_count);
                            enc.end_encoding();
                        }
                        wait_cmd(cb)?;
                    }
                    t_claim_ms += tc.elapsed().as_secs_f64() * 1000.0;
                } else {
                    if !already_claimed {
                        let tc = Instant::now();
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
                            wait_cmd(cb)?;
                        }
                        t_claim_ms += tc.elapsed().as_secs_f64() * 1000.0;
                    }
                    already_claimed = false;

                    let new_claims =
                        unsafe { *(rec_ctrl_buf.contents() as *const u32).add(2) } as usize;
                    if new_claims == 0 {
                        break;
                    }

                    let needed_states = seen_count
                        .checked_add(new_claims)
                        .filter(|&n| n < (1usize << 30))
                        .ok_or_else(|| {
                            "liveness state count exceeds GPU u32 index limit".to_owned()
                        })?;
                    if needed_states > states_cap {
                        let tg = Instant::now();
                        let next_cap = (needed_states * 2).max(states_cap * 2);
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
                            wait_cmd(cb)?;
                        }
                        t_rehash_ms += tr.elapsed().as_secs_f64() * 1000.0;
                        continue;
                    }

                    let tcm = Instant::now();
                    {
                        let cb = queue.new_command_buffer();
                        {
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
                        }
                        {
                            let enc = cb.new_compute_command_encoder();
                            enc.set_buffer(0, Some(&states_buf), 0);
                            enc.set_buffer(1, Some(&table_buf), 0);
                            enc.set_buffer(2, Some(&cand_src_buf), 0);
                            enc.set_buffer(3, Some(&cand_states_buf), 0);
                            enc.set_buffer(4, Some(&cand_ebits_buf), 0);
                            enc.set_buffer(5, Some(&cand_dst_buf), 0);
                            enc.set_buffer(6, Some(&cand_slot_buf), 0);
                            enc.set_buffer(7, Some(&edge_src_buf), 0);
                            enc.set_buffer(8, Some(&edge_dst_buf), 0);
                            enc.set_buffer(9, Some(&edge_bits_buf), 0);
                            enc.set_buffer(10, Some(&rec_ctrl_buf), 0);
                            enc.set_bytes(
                                11,
                                mem::size_of::<LiveRecParams>() as u64,
                                &crp as *const _ as *const _,
                            );
                            dispatch_1d(enc, p_resolve, cand_count);
                            enc.end_encoding();
                        }
                        wait_cmd(cb)?;
                    }
                    t_commit_ms += tcm.elapsed().as_secs_f64() * 1000.0;
                }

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

        if edge_count > level_edge_start {
            level_edge_ranges.push((level_edge_start, edge_count));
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

    // Phase 2: Evaluate state formula predicates across `0..seen_count`.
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
            wait_cmd(cb)?;
        }
    }
    let eval_st = unsafe { *(status_buf.contents() as *const StatusWords) };
    if let Some(outcome) = decode_fault(prog, eval_st, depth) {
        return Ok((outcome, make_stats(depth, rehashes, table_cap, states_cap)));
    }
    let fair_states = defer.then_some(states_buf);
    let t_eval_ms = t_eval.elapsed().as_secs_f64() * 1000.0;
    let t_scc_total = Instant::now();
    let mut t_reach_ms = 0.0f64;
    let mut t_trim_ms = 0.0f64;
    let mut t_scc_ms = 0.0f64;
    let mut total_scc_rounds: u32 = 0;

    if let Some(sp) = recurrence_params(live, n_init, seen_count, edge_count)? {
        let ranks = try_alloc_zeroed_gpu(device, queue, seen_count * 4)?;
        let possible = try_alloc_zeroed(device, 4)?;
        let cb = queue.new_command_buffer();
        for round in 1..=RECURRENCE_ROUNDS {
            let enc = cb.new_compute_command_encoder();
            enc.set_buffer(0, Some(&edge_src_buf), 0);
            enc.set_buffer(1, Some(&edge_dst_buf), 0);
            enc.set_buffer(2, Some(&ranks), 0);
            enc.set_bytes(3, 4, &sp.n_edges as *const _ as *const _);
            enc.set_bytes(4, 4, &round as *const _ as *const _);
            dispatch_1d(enc, p_path_step, edge_count);
            enc.end_encoding();
        }
        let enc = cb.new_compute_command_encoder();
        enc.set_buffer(0, Some(&ranks), 0);
        enc.set_buffer(1, Some(&state_bits_buf), 0);
        enc.set_buffer(2, Some(&possible), 0);
        enc.set_bytes(3, mem::size_of_val(&sp) as u64, &sp as *const _ as *const _);
        enc.set_bytes(4, 4, &RECURRENCE_ROUNDS as *const _ as *const _);
        let possible_pipe = if let Some(states) = &fair_states {
            enc.set_buffer(5, Some(states), 0);
            &deferred[2]
        } else {
            p_possible
        };
        dispatch_1d(enc, possible_pipe, seen_count);
        enc.end_encoding();
        wait_cmd(cb)?;
        // SAFETY: the command completed, and the shared buffer contains one u32.
        let mask = unsafe { *possible.contents().cast::<u32>() };
        if std::env::var_os("SPOCK_GPU_DEBUG").is_some() {
            eprintln!(
                "spock_gpu live: BFS={t_phase_bfs_ms:.1}ms eval={t_eval_ms:.1}ms recurrence={:.1}ms possible={mask:#x} required={:#x}",
                t_scc_total.elapsed().as_secs_f64() * 1e3,
                sp.all_acc_mask
            );
        }
        // Every accepting run must visit *every* acceptance set infinitely
        // often. If this test is inconclusive, keep the original graph and
        // run the full product, including all stutters and fairness checks.
        if mask != sp.all_acc_mask {
            return Ok((
                PackedOutcome::Ok { distinct: seen_count as u64, generated, depth },
                make_stats(depth, rehashes, table_cap, states_cap),
            ));
        }
    }

    // Phase 3: Per-part GPU product reachability + trim + Orzan coloring SCC + fairness check.
    let max_auto = live.parts.iter().map(|p| p.automaton.labels.len()).max().unwrap_or(1);
    let max_verts = seen_count
        .checked_mul(max_auto)
        .filter(|&v| v < (1usize << 31))
        .ok_or_else(|| "liveness product graph exceeds 2^31 GPU vertices".to_owned())?;
    let v_bytes = max_verts.max(1) * 4;

    let any_wf = live.parts.iter().any(|p| p.fair.iter().any(|f| !f.strong));
    let any_sf = live.parts.iter().any(|p| p.fair.iter().any(|f| f.strong));
    let dummy_u32 = try_alloc_zeroed(device, 4)?;
    let active_buf = try_alloc_uninit(device, v_bytes)?;
    let label_buf = try_alloc_uninit(device, v_bytes)?;
    let color_buf = try_alloc_uninit(device, v_bytes)?;
    // `rev_mark_buf` doubles as `deg_flags_buf` during Phase 3b trim (disjoint lifetime).
    let rev_mark_buf = try_alloc_uninit(device, v_bytes)?;
    let deg_flags_buf = &rev_mark_buf;
    let scc_count_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_acc_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_wf_dis_buf =
        if any_wf { try_alloc_uninit(device, v_bytes)? } else { dummy_u32.clone() };
    let scc_wf_tk_buf = if any_wf { try_alloc_uninit(device, v_bytes)? } else { dummy_u32.clone() };
    let scc_sf_en_buf = if any_sf { try_alloc_uninit(device, v_bytes)? } else { dummy_u32.clone() };
    let scc_sf_tk_buf = if any_sf { try_alloc_uninit(device, v_bytes)? } else { dummy_u32.clone() };
    let scc_cycle_buf = try_alloc_uninit(device, v_bytes)?;
    let scc_prune_sf_buf =
        if any_sf { try_alloc_uninit(device, v_bytes)? } else { dummy_u32.clone() };
    // Ping-pong compacted active-edge index lists; `act_edges_b` is allocated lazily on the
    // first multi-round re-compaction sized to `n_act_edges` rather than `edge_count`.
    let e_bytes = edge_count.max(1) * 4;
    let mut act_edges_a = try_alloc_uninit(device, e_bytes)?;
    let mut act_edges_b: Option<metal::Buffer> = None;
    // ctrl[0] = changed, ctrl[1] = any_active, ctrl[2] = found_violation, ctrl[3] = n_active_edges.
    let scc_ctrl_buf = try_alloc_zeroed(device, 16)?;

    // Reachability, max colors and reverse marks are monotone. A full sweep
    // (real edges plus stutters) with no changes proves convergence. Publish
    // only the last sweep's flag, so early changes in a batch don't force
    // another batch and host wait after reaching the fixed point. These
    // kernels only store to ctrl[0], so earlier flags can use the scratch word.
    let sweep_flags = |sweeps: usize| {
        std::iter::repeat_n(&dummy_u32, sweeps - 1).chain(std::iter::once(&scc_ctrl_buf))
    };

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
            wait_cmd(cb)?;
        }
        unsafe {
            let act = active_buf.contents() as *mut u32;
            for s in 0..n_init {
                for &q in &part.automaton.initial {
                    *act.add(s * k + q as usize) = 1;
                }
            }
        }

        // 3a. Forward reachability on product graph:
        // First run a single-pass topological pre-sweep along the recorded BFS level edge ranges
        // (1x total edge scan instead of depth x full edge scans), then finish any remaining
        // cross-level/back-edge transitions to exact fixpoint.
        let t_r = Instant::now();
        if !level_edge_ranges.is_empty() {
            let cb = queue.new_command_buffer();
            if has_nontrivial_stutter {
                let enc = cb.new_compute_command_encoder();
                enc.set_buffer(0, Some(&state_bits_buf), 0);
                enc.set_buffer(1, Some(&active_buf), 0);
                enc.set_buffer(2, Some(&scc_ctrl_buf), 0);
                enc.set_bytes(3, sp_size, &sp as *const _ as *const _);
                dispatch_1d(enc, p_reach_stutter, seen_count);
                enc.end_encoding();
            }
            for &(e_lo, e_hi) in &level_edge_ranges {
                let mut lsp = sp;
                lsp.n_active_edges = e_lo as u32;
                lsp.n_edges = e_hi as u32;
                let enc = cb.new_compute_command_encoder();
                enc.set_buffer(0, Some(&edge_src_buf), 0);
                enc.set_buffer(1, Some(&edge_dst_buf), 0);
                enc.set_buffer(2, Some(&edge_bits_buf), 0);
                enc.set_buffer(3, Some(&state_bits_buf), 0);
                enc.set_buffer(4, Some(&active_buf), 0);
                enc.set_buffer(5, Some(&scc_ctrl_buf), 0);
                enc.set_bytes(6, sp_size, &lsp as *const _ as *const _);
                dispatch_1d(enc, p_reach_edges, e_hi - e_lo);
                enc.end_encoding();
            }
            wait_cmd(cb)?;
        }
        sp.n_active_edges = 0;
        sp.n_edges = edge_count as u32;
        loop {
            unsafe {
                let c = scc_ctrl_buf.contents() as *mut u32;
                *c.add(0) = 0;
            }
            {
                let cb = queue.new_command_buffer();
                for changed in sweep_flags(2) {
                    if edge_count > 0 {
                        let enc = cb.new_compute_command_encoder();
                        enc.set_buffer(0, Some(&edge_src_buf), 0);
                        enc.set_buffer(1, Some(&edge_dst_buf), 0);
                        enc.set_buffer(2, Some(&edge_bits_buf), 0);
                        enc.set_buffer(3, Some(&state_bits_buf), 0);
                        enc.set_buffer(4, Some(&active_buf), 0);
                        enc.set_buffer(5, Some(changed), 0);
                        enc.set_bytes(6, sp_size, &sp as *const _ as *const _);
                        dispatch_1d(enc, p_reach_edges, edge_count);
                        enc.end_encoding();
                    }
                    if has_nontrivial_stutter {
                        let enc = cb.new_compute_command_encoder();
                        enc.set_buffer(0, Some(&state_bits_buf), 0);
                        enc.set_buffer(1, Some(&active_buf), 0);
                        enc.set_buffer(2, Some(changed), 0);
                        enc.set_bytes(3, sp_size, &sp as *const _ as *const _);
                        dispatch_1d(enc, p_reach_stutter, seen_count);
                        enc.end_encoding();
                    }
                }
                wait_cmd(cb)?;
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
                    enc.set_buffer(0, Some(deg_flags_buf), 0);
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
                    enc.set_buffer(5, Some(deg_flags_buf), 0);
                    enc.set_bytes(6, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_trim_edges, edge_count);
                    enc.end_encoding();
                }
                {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&state_bits_buf), 0);
                    enc.set_buffer(1, Some(&active_buf), 0);
                    enc.set_buffer(2, Some(deg_flags_buf), 0);
                    enc.set_bytes(3, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_trim_stutter, seen_count);
                    enc.end_encoding();
                }
                {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&active_buf), 0);
                    enc.set_buffer(1, Some(deg_flags_buf), 0);
                    enc.set_buffer(2, Some(&scc_ctrl_buf), 0);
                    enc.set_bytes(3, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_trim_apply, n_verts);
                    enc.end_encoding();
                }
                wait_cmd(cb)?;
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
            restore_full_edge_list(&mut act_edges_a, &mut act_edges_b, e_bytes)?;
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
                wait_cmd(cb)?;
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
                    for changed in sweep_flags(6) {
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
                            enc.set_buffer(8, Some(changed), 0);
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
                            enc.set_buffer(4, Some(changed), 0);
                            enc.set_bytes(5, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_fwd_stutter, seen_count);
                            enc.end_encoding();
                        }
                    }
                }
                wait_cmd(cb)?;
            }

            while unsafe { *(scc_ctrl_buf.contents() as *const u32).add(0) } != 0 {
                unsafe {
                    *(scc_ctrl_buf.contents() as *mut u32).add(0) = 0;
                }
                {
                    let cb = queue.new_command_buffer();
                    for changed in sweep_flags(6) {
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
                            enc.set_buffer(8, Some(changed), 0);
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
                            enc.set_buffer(4, Some(changed), 0);
                            enc.set_bytes(5, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_fwd_stutter, seen_count);
                            enc.end_encoding();
                        }
                    }
                    wait_cmd(cb)?;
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
                    for changed in sweep_flags(6) {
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
                            enc.set_buffer(8, Some(changed), 0);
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
                            enc.set_buffer(4, Some(changed), 0);
                            enc.set_bytes(5, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_bwd_stutter, seen_count);
                            enc.end_encoding();
                        }
                    }
                }
                wait_cmd(cb)?;
            }

            while unsafe { *(scc_ctrl_buf.contents() as *const u32).add(0) } != 0 {
                unsafe {
                    *(scc_ctrl_buf.contents() as *mut u32).add(0) = 0;
                }
                {
                    let cb = queue.new_command_buffer();
                    for changed in sweep_flags(6) {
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
                            enc.set_buffer(8, Some(changed), 0);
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
                            enc.set_buffer(4, Some(changed), 0);
                            enc.set_bytes(5, sp_size, &sp as *const _ as *const _);
                            dispatch_1d(enc, p_bwd_stutter, seen_count);
                            enc.end_encoding();
                        }
                    }
                    wait_cmd(cb)?;
                }
            }

            // Evaluate SCC acceptance + fairness + Emerson-Lei prune + retire + compact edges in
            // one commit.
            unsafe {
                let c = scc_ctrl_buf.contents() as *mut u32;
                // Propagation has finished. ctrl[0] now reports predicate faults.
                *c = 0;
                *c.add(1) = 0;
                *c.add(2) = 0;
                *c.add(3) = 0;
            }
            let compact_b_buf = if n_act_edges > 0 {
                let need = n_act_edges * 4;
                let realloc = act_edges_b.as_ref().is_none_or(|b| (b.length() as usize) < need);
                if realloc {
                    act_edges_b = Some(try_alloc_uninit(device, need)?);
                }
                act_edges_b.as_ref()
            } else {
                None
            };
            {
                let cb = queue.new_command_buffer();
                let bind_component = |enc: &metal::ComputeCommandEncoderRef,
                                      params: &LiveSccParams| {
                    enc.set_buffer(0, Some(&state_bits_buf), 0);
                    enc.set_buffer(1, Some(&active_buf), 0);
                    enc.set_buffer(2, Some(&color_buf), 0);
                    enc.set_buffer(3, Some(&rev_mark_buf), 0);
                    enc.set_buffer(4, Some(&scc_count_buf), 0);
                    enc.set_buffer(5, Some(&scc_acc_buf), 0);
                    enc.set_buffer(6, Some(&scc_wf_dis_buf), 0);
                    enc.set_buffer(7, Some(&scc_sf_en_buf), 0);
                    enc.set_buffer(8, Some(&scc_cycle_buf), 0);
                    enc.set_bytes(9, sp_size, params as *const _ as *const _);
                };
                let enc = cb.new_compute_command_encoder();
                let summary = if defer { sp.summary() } else { sp };
                bind_component(enc, &summary);
                dispatch_1d(enc, p_check_verts, n_verts);
                enc.end_encoding();
                if let Some(states) = &fair_states {
                    let enc = cb.new_compute_command_encoder();
                    bind_component(enc, &sp);
                    enc.set_buffer(10, Some(states), 0);
                    enc.set_buffer(11, Some(&scc_ctrl_buf), 0);
                    dispatch_1d(enc, &deferred[1], seen_count);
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
                    let pipe = if let Some(states) = &fair_states {
                        enc.set_buffer(12, Some(states), 0);
                        enc.set_buffer(13, Some(&scc_acc_buf), 0);
                        enc.set_buffer(14, Some(&scc_ctrl_buf), 0);
                        &deferred[0]
                    } else {
                        p_check_edges
                    };
                    dispatch_1d(enc, pipe, n_act_edges);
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
                if let Some(b_buf) = compact_b_buf {
                    let enc = cb.new_compute_command_encoder();
                    enc.set_buffer(0, Some(&act_edges_a), 0);
                    enc.set_buffer(1, Some(&edge_src_buf), 0);
                    enc.set_buffer(2, Some(&edge_dst_buf), 0);
                    enc.set_buffer(3, Some(&edge_bits_buf), 0);
                    enc.set_buffer(4, Some(&state_bits_buf), 0);
                    enc.set_buffer(5, Some(&active_buf), 0);
                    enc.set_buffer(6, Some(&label_buf), 0);
                    enc.set_buffer(7, Some(b_buf), 0);
                    enc.set_buffer(8, Some(&scc_ctrl_buf), 0);
                    enc.set_bytes(9, sp_size, &sp as *const _ as *const _);
                    dispatch_1d(enc, p_compact_edges, n_act_edges);
                    enc.end_encoding();
                }
                wait_cmd(cb)?;
            }

            let (fault_kind, any_active, found_violation, next_edges) = unsafe {
                let c = scc_ctrl_buf.contents() as *const u32;
                (*c, *c.add(1), *c.add(2), *c.add(3) as usize)
            };
            if fault_kind != 0 {
                let status = StatusWords { fault_kind, ..StatusWords::default() };
                if let Some(outcome) = decode_fault(prog, status, depth) {
                    return Ok((outcome, make_stats(depth, rehashes, table_cap, states_cap)));
                }
            }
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
            if let Some(b_buf) = act_edges_b.as_mut() {
                mem::swap(&mut act_edges_a, b_buf);
            }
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

// Each part starts from the entire recorded graph. An odd number of compaction
// swaps in the previous part may have left the smaller scratch list in front.
fn restore_full_edge_list(
    current: &mut Buffer,
    scratch: &mut Option<Buffer>,
    bytes: usize,
) -> Result<(), String> {
    if current.length() < bytes as u64 {
        let full = scratch
            .as_mut()
            .filter(|buf| buf.length() >= bytes as u64)
            .ok_or("no full-size Metal liveness edge list")?;
        mem::swap(current, full);
    }
    Ok(())
}

#[test]
fn a_new_property_starts_with_the_full_edge_list_after_compaction() {
    let device = Device::system_default().expect("Metal device");
    let mut current = try_alloc_uninit(&device, 256).unwrap();
    let mut scratch = Some(try_alloc_uninit(&device, 65_536).unwrap());
    restore_full_edge_list(&mut current, &mut scratch, 65_536).unwrap();
    assert!(current.length() >= 65_536);
    assert!(scratch.as_ref().unwrap().length() < 65_536);
    restore_full_edge_list(&mut current, &mut scratch, 65_536).unwrap();
    assert!(current.length() >= 65_536);
}
