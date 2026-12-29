//! GPU-accelerated bit-packed exact-state model checking for Spock (RFD0010).
//!
//! Lowers typed `spock_ir::Program` into a fixed-width bit-packed state machine (`PackedProgram`)
//! with 100% exact states (zero lossy fingerprints), verifies semantics via a packed CPU oracle,
//! and JIT-compiles compute kernels for Metal on macOS and NVIDIA CUDA on Linux.

pub mod cuda;
pub mod eval;
mod initial;
// Keep the original GPU API while sharing the representation with the CPU compiler.
pub use spock_engine::packed::{layout, lower};
pub mod msl;
mod source;

#[cfg(any(target_os = "macos", all(target_os = "linux", not(target_env = "musl"))))]
mod live_scc;
#[cfg(target_os = "macos")]
mod metal_live;
#[cfg(target_os = "macos")]
pub mod metal_rt;

pub mod compact;
#[cfg(all(target_os = "linux", not(target_env = "musl")))]
pub mod cuda_rt;
#[cfg(all(target_os = "linux", not(target_env = "musl")))]
pub use cuda_rt::CudaSession;

use std::time::Instant;

use spock_engine::{Options, Outcome, Report};
use spock_ir::Program;

use crate::{
    eval::{PackedOutcome, run_packed_cpu},
    initial::Initial,
    layout::{Ineligible, PackError},
};

#[cfg(target_os = "macos")]
pub use crate::metal_rt::GpuStats;

#[cfg(not(target_os = "macos"))]
#[derive(Clone, Debug, Default)]
pub struct GpuStats {
    pub compile_ms: f64,
    pub bfs_ms: f64,
    pub expand_ms: f64,
    pub claim_ms: f64,
    pub commit_ms: f64,
    pub rehash_ms: f64,
    pub grow_ms: f64,
    pub levels: u32,
    pub rehashes: u32,
    pub table_cap: usize,
    pub slab_cap: usize,
    pub state_words: usize,
    pub flat_actions: usize,
    pub max_tg_expand: usize,
}

impl GpuStats {
    /// Charge discarded layouts to the check, but report depth and capacity
    /// for the final layout only. A restart revisits earlier levels.
    fn include_retries(&mut self, prior: &Self) {
        self.compile_ms += prior.compile_ms;
        self.bfs_ms += prior.bfs_ms;
        self.expand_ms += prior.expand_ms;
        self.claim_ms += prior.claim_ms;
        self.commit_ms += prior.commit_ms;
        self.rehash_ms += prior.rehash_ms;
        self.grow_ms += prior.grow_ms;
        self.rehashes = self.rehashes.saturating_add(prior.rehashes);
    }
}

#[test]
fn retries_accumulate_work_without_double_counting_levels() {
    let attempt = GpuStats {
        compile_ms: 2.,
        bfs_ms: 10.,
        expand_ms: 3.,
        rehashes: 1,
        levels: 5,
        state_words: 1,
        ..GpuStats::default()
    };
    let mut retry = attempt.clone();
    retry.include_retries(&attempt);
    let mut last = GpuStats { levels: 13, state_words: 3, ..attempt };
    last.include_retries(&retry);
    assert_eq!((last.compile_ms, last.bfs_ms, last.expand_ms), (6., 30., 9.));
    assert_eq!((last.rehashes, last.levels, last.state_words), (3, 13, 3));
}

#[cfg(all(target_os = "linux", target_env = "musl"))]
const CUDA_GLIBC_HINT: &str = "CUDA requires a Linux glibc build. On glibc, use SPOCK_CUDA=1 with install.sh for releases with CUDA support, or run `cargo install spock-cli`.";

/// Which execution backend to use for `PackedProgram`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Automatic native GPU backend: Apple Metal on macOS, NVIDIA CUDA on Linux.
    Auto,
    /// Native Metal GPU (macOS).
    Metal,
    /// Native NVIDIA CUDA GPU via `libcuda.so.1` (Linux).
    Cuda,
    /// Bit-packed CPU reference oracle (1:1 semantic verifier).
    PackedCpu,
}

/// Runs a lowered `PackedProgram` directly on the host platform's native GPU (Metal on macOS,
/// CUDA on Linux), bypassing CPU replay. Useful for raw GPU parity verification and benchmarks.
pub fn run_native_gpu(
    prog: &lower::PackedProgram,
    init_packed: &[Vec<u32>],
    init_generated: u64,
    max_distinct: Option<u64>,
) -> Result<(PackedOutcome, GpuStats), String> {
    run_native_gpu_with_memory(
        prog,
        &Initial::Rows(init_packed.into()),
        init_generated,
        max_distinct,
        None,
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        &mut cuda_rt::CheckContext::default(),
    )
}

fn run_native_gpu_with_memory(
    prog: &lower::PackedProgram,
    init_packed: &Initial<'_>,
    init_generated: u64,
    max_distinct: Option<u64>,
    max_memory_bytes: Option<u64>,
    #[cfg(all(target_os = "linux", not(target_env = "musl")))] cuda: &mut cuda_rt::CheckContext,
) -> Result<(PackedOutcome, GpuStats), String> {
    #[cfg(target_os = "macos")]
    {
        metal_rt::run_metal_init(prog, init_packed, init_generated, max_distinct, max_memory_bytes)
    }
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    {
        let _ = max_memory_bytes;
        cuda.run(prog, init_packed, init_generated, max_distinct)
    }
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    {
        let _ = (prog, init_packed, init_generated, max_distinct, max_memory_bytes);
        Err(CUDA_GLIBC_HINT.to_owned())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (prog, init_packed, init_generated, max_distinct, max_memory_bytes);
        Err("no native GPU backend on this platform".to_owned())
    }
}

/// Result of attempting a GPU/packed check.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum GpuCheckResult {
    /// Completed on the packed/GPU backend (or replayed via `spock_engine` on violation).
    Checked { report: Report, stats: GpuStats, int_bits: u32, replayed_on_cpu: bool },
    /// Model is outside the GPU-eligible subset; caller should fall back to `spock_engine::run`.
    Ineligible(Ineligible),
}

/// Extra GPU-specific options beyond `spock_engine::Options`.
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuOptions {
    /// If true, check safety invariants, step properties, constraints, and deadlock on GPU
    /// even when the model also declares temporal liveness properties. The
    /// omitted liveness obligations are listed in `Report::unchecked`.
    pub skip_liveness: bool,
}

// A check can run beside another suite with different disk settings. Keep
// the override on the calling thread and resolve it before spawning a JIT.
#[derive(Default)]
enum CompilerCache {
    #[default]
    Default,
    Disabled,
    Directory(std::path::PathBuf),
}

thread_local! {
    static COMPILER_CACHE: std::cell::RefCell<CompilerCache> =
        const { std::cell::RefCell::new(CompilerCache::Default) };
}

struct CacheScope(CompilerCache);

impl CacheScope {
    fn enter(root: Option<&std::path::Path>) -> Self {
        let policy = match root {
            Some(path) => CompilerCache::Directory(path.to_owned()),
            None => CompilerCache::Disabled,
        };
        Self(COMPILER_CACHE.replace(policy))
    }
}

impl Drop for CacheScope {
    fn drop(&mut self) {
        COMPILER_CACHE.set(std::mem::take(&mut self.0));
    }
}

#[cfg(any(test, target_os = "macos", all(target_os = "linux", not(target_env = "musl"))))]
fn compiler_cache_dir(name: &str) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    COMPILER_CACHE.with_borrow(|cache| {
        let root = match cache {
            CompilerCache::Disabled => return None,
            CompilerCache::Directory(root) => root.clone(),
            CompilerCache::Default => {
                let env_path =
                    |key| std::env::var_os(key).filter(|s| !s.is_empty()).map(PathBuf::from);
                env_path("SPOCK_CACHE_DIR")
                    .or_else(|| env_path("XDG_CACHE_HOME").map(|p| p.join("spock")))
                    .or_else(|| env_path("HOME").map(|p| p.join(".cache/spock")))?
            }
        };
        Some(root.join(name))
    })
}

/// Like [`check`], with an explicit compiler cache root. Passing `None`
/// disables Spock's on-disk Metal binary archives and CUDA PTX cache.
pub fn check_with_cache(
    program: &Program,
    options: &Options,
    backend: Backend,
    root: Option<&std::path::Path>,
) -> Result<GpuCheckResult, String> {
    let _scope = CacheScope::enter(root);
    check(program, options, backend)
}

#[test]
fn compiler_cache_settings_are_scoped_to_one_check() {
    use std::path::Path;
    let root = Path::new("suite-a");
    let other = Path::new("suite-b");
    let _outer = CacheScope::enter(Some(root));
    {
        let _disabled = CacheScope::enter(None);
        assert_eq!(compiler_cache_dir("metal"), None);
    }
    std::thread::scope(|scope| {
        let child = scope.spawn(|| {
            let _scope = CacheScope::enter(Some(other));
            assert_eq!(compiler_cache_dir("cuda-ptx"), Some(other.join("cuda-ptx")));
        });
        child.join().unwrap();
    });
    assert_eq!(compiler_cache_dir("metal"), Some(root.join("metal")));
}

fn lower_on_stack(
    program: &Program,
    consts: &[spock_ir::Value],
    total_maps: Vec<bool>,
    int_bits: u32,
    seq_cap: u32,
    skip_liveness: bool,
    live: Option<&spock_engine::LivePlan>,
) -> Result<lower::PackedProgram, Ineligible> {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("spock-gpu-lower".into())
            .stack_size(256 * 1024 * 1024)
            .spawn_scoped(s, || {
                lower::lower_with_total_maps_and_live(
                    program,
                    consts,
                    total_maps,
                    int_bits,
                    seq_cap,
                    skip_liveness,
                    live,
                )
            })
            .map_err(|e| Ineligible::new(format!("failed to spawn GPU lowering thread: {e}")))?
            .join()
            .map_err(|_| Ineligible::new("GPU lowering panicked"))?
    })
}

/// A recursive or quantified invariant can dominate initialization even
/// when it exceeds the GPU work budget. For literal bounds and fixed fields
/// we can reject it before the CPU visits those states (q13 and tA2).
/// A successful lowering still requires the ordinary seed and its checks.
fn lower_before_seed(
    program: &Program,
    skip_liveness: bool,
) -> Result<Option<(Vec<spock_ir::Value>, lower::PackedProgram)>, Ineligible> {
    use spock_ir::{ExprKind, Type, TypeDefKind, Value};
    if !program.model.properties.is_empty()
        || program.model.invariants.is_empty()
        || !program.fns.iter().any(|f| f.recursive || matches!(f.body.kind, ExprKind::Quant { .. }))
    {
        return Ok(None);
    }
    let TypeDefKind::Struct(fields) = &program.def(program.state).kind else {
        return Ok(None);
    };
    let scalar = |ty| matches!(program.ty(ty), Type::Bool | Type::Range { .. });
    if !fields
        .iter()
        .all(|f| scalar(f.ty) || matches!(program.ty(f.ty), Type::Set(t) if scalar(*t)))
    {
        return Ok(None);
    }
    let mut consts = Vec::with_capacity(program.consts.len());
    for c in &program.consts {
        match c.value.as_ref().map(|e| &e.kind) {
            Some(ExprKind::Int(n)) => consts.push(Value::Int(*n)),
            Some(ExprKind::Bool(b)) => consts.push(Value::Bool(*b)),
            _ => return Ok(None),
        }
    }
    let packed =
        lower_on_stack(program, &consts, vec![false; fields.len()], 6, 3, skip_liveness, None)?;
    Ok(Some((consts, packed)))
}

/// Runs model checking on `program` using the selected packed/GPU backend.
///
/// Automatically seeds initial states via `spock_engine::seed` (guaranteeing 100% TLC parity on
/// constants, assumptions, and initial-state checks), auto-widens signed `Int` fields across
/// `8 -> 16 -> 32` bits if needed, and replays on `spock_engine::run` if a violation or runtime
/// evaluation error occurs so the returned `Report` carries the exact shortest trace.
pub fn check(
    program: &Program,
    options: &Options,
    backend: Backend,
) -> Result<GpuCheckResult, String> {
    check_with_options(program, options, GpuOptions::default(), backend)
}

/// Same as [`check`], with explicit [`GpuOptions`].
pub fn check_with_options(
    program: &Program,
    options: &Options,
    gpu_options: GpuOptions,
    backend: Backend,
) -> Result<GpuCheckResult, String> {
    check_with_context(
        program,
        options,
        gpu_options,
        backend,
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        &mut cuda_rt::CheckContext::default(),
    )
}

fn check_with_context(
    program: &Program,
    options: &Options,
    gpu_options: GpuOptions,
    backend: Backend,
    #[cfg(all(target_os = "linux", not(target_env = "musl")))] cuda: &mut cuda_rt::CheckContext,
) -> Result<GpuCheckResult, String> {
    let t_total = Instant::now();
    if program.has_contracts() {
        return Ok(GpuCheckResult::Ineligible(Ineligible::new(
            "contract diagnostics require the CPU engine",
        )));
    }
    // Skip seeding as well as driver calls once CUDA requires a process restart.
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    if matches!(backend, Backend::Auto | Backend::Cuda)
        && let Err(reason) = cuda_rt::check_process()
    {
        return Ok(GpuCheckResult::Ineligible(Ineligible::new(reason)));
    }
    // GPU tables store concrete states. Without orbit canonicalization the
    // same --max-distinct can stop a check that would finish on the CPU.
    if options.auto_symmetry {
        return Ok(GpuCheckResult::Ineligible(Ineligible::new(
            "automatic symmetry reduction requires the CPU engine",
        )));
    }
    if options.max_duration.is_some() {
        return Ok(GpuCheckResult::Ineligible(Ineligible::new(
            "a wall-time limit requires the CPU engine",
        )));
    }
    if options.max_generated.is_some() {
        return Ok(GpuCheckResult::Ineligible(Ineligible::new(
            "a generated-state limit requires the CPU engine",
        )));
    }
    // Only Metal samples the process budget after seeding. A successful
    // seed alone cannot enforce the budget for the rest of the search.
    let checks_memory =
        cfg!(target_os = "macos") && matches!(backend, Backend::Auto | Backend::Metal);
    if options.max_memory_bytes.is_some() && !checks_memory {
        return Ok(GpuCheckResult::Ineligible(Ineligible::new(
            "a memory limit requires the CPU engine or Metal",
        )));
    }
    if let Err(why) = lower::bitvec_eligibility(program) {
        return Ok(GpuCheckResult::Ineligible(why));
    }
    if let Err(why) = lower::nat_eligibility(program) {
        return Ok(GpuCheckResult::Ineligible(why));
    }
    if let Err(why) = lower::fold_eligibility(program) {
        return Ok(GpuCheckResult::Ineligible(why));
    }
    if let Err(why) = lower::probability_eligibility(program) {
        return Ok(GpuCheckResult::Ineligible(why));
    }
    // Reject obvious GPU-ineligible models before seeding (P2-AP: avoids silently bypassing
    // liveness/unchecked handling or reporting "checked on GPU" for models that never ran there).
    if !program.model.symmetry.is_empty() {
        return Ok(GpuCheckResult::Ineligible(Ineligible::new(
            "symmetry sets are not yet supported on GPU",
        )));
    }
    if program.model.view.is_some() {
        return Ok(GpuCheckResult::Ineligible(Ineligible::new(
            "view functions are not yet supported on GPU",
        )));
    }
    if let Err(why) = lower::branching_eligibility(program) {
        return Ok(GpuCheckResult::Ineligible(why));
    }
    // SROA-flatten linear opaque `any Trait` structs before seeding & GPU layout so maps
    // inside trait impls become TotalMaps and >32-bit nested trait structs stay GPU-eligible.
    // When COI is enabled, project provably dead fields before GPU bit-packing as well.
    // GPU runs parallel whole-frontier BFS (without single-worker POR); on violation/error,
    // replay runs on the original `program` for exact decoded traces.
    let flat = spock_ir::sroa::flatten_opaque_fields(program);
    let active = flat.as_ref().map_or(program, |f| &f.program);
    let coi = if options.coi { spock_ir::coi::project_dead_fields(active) } else { None };
    let gpu_program = coi.as_ref().map_or(active, |c| &c.program);
    let use_live_plan = !gpu_options.skip_liveness
        && options.max_distinct.is_none()
        && ((cfg!(target_os = "macos") && matches!(backend, Backend::Auto | Backend::Metal))
            || (cfg!(all(target_os = "linux", not(target_env = "musl")))
                && matches!(backend, Backend::Auto | Backend::Cuda)));
    let seed_opts = Options { por: false, ..*options };
    const INT_WIDTHS_SIGNED: &[u32] = &[6, 8, 16, 32];
    const INT_WIDTHS_U3: &[u32] = &[3, 6, 8, 16, 32];

    let mut early = match lower_before_seed(gpu_program, gpu_options.skip_liveness) {
        Ok(early) => early,
        Err(reason) => return Ok(GpuCheckResult::Ineligible(reason)),
    };

    // Overlap first-use driver discovery with CPU seeding and lowering.
    // Failed or unavailable worker threads leave the synchronous path intact.
    #[cfg(target_os = "macos")]
    if matches!(backend, Backend::Auto | Backend::Metal) {
        metal_rt::warm_up();
    }
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    if matches!(backend, Backend::Auto | Backend::Cuda) {
        cuda_rt::warm_up();
    }

    // Seed initial states and bit-pack straight from the engine's raw `Seen`/`Store` words
    // without allocating `Vec<Vec<spock_ir::Value>>` or per-state `BTreeMap`s. Returning
    // `(consts, total_maps, int_widths, prog, init_packed, init_generated)` drops the CPU
    // `Seen`/`Store` before GPU buffers are allocated.
    let prepared = spock_engine::seed_with(gpu_program, &seed_opts, |seed| {
        let raw = match seed {
            spock_engine::RawSeedResult::Done(_) => {
                return Err(Ineligible::new("decided at the initial states"));
            }
            spock_engine::RawSeedResult::Ready(raw) => raw,
        };
        let consts = raw.consts().to_vec();
        let init_generated = raw.init_generated();
        let int_widths = if lower::program_prefers_unsigned3_raw(gpu_program, &raw) {
            INT_WIDTHS_U3
        } else {
            INT_WIDTHS_SIGNED
        };
        let total_maps = lower::infer_total_map_fields_raw(gpu_program, &consts, &raw);
        let seq_caps = layout::initial_seq_caps(gpu_program, &consts, &total_maps, int_widths[0]);
        let gpu_live_plan = if use_live_plan { raw.live_plan() } else { None };
        // The seed splits temporal conjunctions into initial, state, step and
        // live parts. Even a safety-only run needs the synthesized predicates.
        let lower_program = raw.lowered_program();
        let mut unchecked = Vec::new();
        if let Some(plan) = raw.live_plan() {
            unchecked.extend(plan.parts.iter().map(|part| part.name.clone()));
            unchecked.dedup();
        }
        let mut int_idx = 0usize;
        let mut seq_idx = 0usize;
        loop {
            let int_bits = int_widths[int_idx];
            let seq_cap = seq_caps[seq_idx];
            let lower = |bits| {
                lower_on_stack(
                    lower_program,
                    &consts,
                    total_maps.clone(),
                    bits,
                    seq_cap,
                    gpu_options.skip_liveness,
                    gpu_live_plan,
                )
            };
            let mut prog = match early.take() {
                Some((literal, packed))
                    if literal == consts
                        && int_bits == 6
                        && seq_cap == 3
                        && gpu_live_plan.is_none() =>
                {
                    packed
                }
                _ => lower(int_bits)?,
            };
            // Avoid compiling and running a short-lived temporal layout. A
            // wider pack can exceed a GPU layout limit, so keep the narrow
            // one if lowering fails. Overflow checks stay enabled either way.
            if int_bits == 3
                && gpu_live_plan.is_some()
                && lower::has_scaling_write(&prog)
                && let Ok(wider) = lower(int_widths[int_idx + 1])
            {
                prog = wider;
                int_idx += 1;
            }
            match initial::pack(&prog, &raw) {
                Ok(init_packed) => {
                    return Ok((
                        consts,
                        total_maps,
                        int_widths,
                        seq_caps,
                        int_idx,
                        seq_idx,
                        prog,
                        init_packed,
                        init_generated,
                        unchecked,
                    ));
                }
                Err(PackError::IntOverflow { .. }) => {
                    if int_idx + 1 < int_widths.len() {
                        int_idx += 1;
                        continue;
                    }
                    return Err(Ineligible::new(
                        "unbounded Int field exceeded 32-bit GPU slot width",
                    ));
                }
                Err(PackError::SeqOverflow { .. }) => {
                    if seq_idx + 1 < seq_caps.len() {
                        seq_idx += 1;
                        continue;
                    }
                    return Err(Ineligible::new("Seq<T> exceeded maximum GPU capacity 31"));
                }
                Err(PackError::RangeViolation { .. }) => {
                    return Err(Ineligible::new("initial state violates field range"));
                }
                Err(PackError::Unsupported(msg)) => {
                    return Err(Ineligible::new(msg));
                }
            }
        }
    });
    let (
        consts,
        total_maps,
        int_widths,
        seq_caps,
        mut int_idx,
        mut seq_idx,
        mut prog,
        mut init_packed,
        init_generated,
        unchecked,
    ) = match prepared {
        Ok(v) => v,
        Err(inel) => return Ok(GpuCheckResult::Ineligible(inel)),
    };
    #[cfg(target_os = "macos")]
    let _compile_budget = metal_rt::CompileBudget::enter();
    let mut prior = GpuStats::default();
    let mut first_iter = true;
    loop {
        let int_bits = int_widths[int_idx];
        let seq_cap = seq_caps[seq_idx];
        if !first_iter {
            // Runtime widening triggered during GPU BFS (e.g. an Int or Seq grew past its
            // initial bit width): re-seed and re-pack at the wider layout.
            let total_maps_clone = total_maps.clone();
            let repacked = spock_engine::seed_with(gpu_program, &seed_opts, |seed| {
                let raw = match seed {
                    spock_engine::RawSeedResult::Done(_) => {
                        return Err(Ineligible::new("decided at the initial states"));
                    }
                    spock_engine::RawSeedResult::Ready(raw) => raw,
                };
                let gpu_live_plan = if use_live_plan { raw.live_plan() } else { None };
                let lower_program = raw.lowered_program();
                let prog = lower_on_stack(
                    lower_program,
                    &consts,
                    total_maps_clone,
                    int_bits,
                    seq_cap,
                    gpu_options.skip_liveness,
                    gpu_live_plan,
                )?;
                let out =
                    initial::pack(&prog, &raw).map_err(|e| Ineligible::new(format!("{e:?}")))?;
                Ok((prog, out))
            });
            match repacked {
                Ok((p, packed)) => {
                    prog = p;
                    init_packed = packed;
                }
                Err(inel) => return Ok(GpuCheckResult::Ineligible(inel)),
            }
        }
        first_iter = false;

        let compacted_bits = init_packed.compact(&mut prog);
        if compacted_bits > 0 && std::env::var_os("SPOCK_GPU_DEBUG").is_some() {
            eprintln!(
                "spock_gpu compact: eliminated {} constant bits -> total_bits={} words={}",
                compacted_bits, prog.layout.total_bits, prog.layout.words
            );
        }

        let (outcome, mut stats) = match backend {
            Backend::PackedCpu => {
                let t = Instant::now();
                let out = run_packed_cpu(
                    &prog,
                    init_packed.rows()?,
                    init_generated,
                    options.max_distinct,
                );
                let st = GpuStats {
                    bfs_ms: t.elapsed().as_secs_f64() * 1000.0,
                    state_words: prog.layout.words,
                    flat_actions: prog.actions.len(),
                    ..GpuStats::default()
                };
                (out, st)
            }
            Backend::Auto => {
                match run_native_gpu_with_memory(
                    &prog,
                    &init_packed,
                    init_generated,
                    options.max_distinct,
                    options.max_memory_bytes,
                    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
                    cuda,
                ) {
                    Ok(res) => res,
                    Err(reason) if reason == spock_engine::memory::OUT_OF_MEMORY => {
                        return Ok(GpuCheckResult::Checked {
                            report: Report {
                                outcome: Outcome::Error {
                                    message: reason,
                                    span: None,
                                    trace: Vec::new(),
                                    kind: spock_engine::ErrorKind::Limit,
                                },
                                witnesses: Vec::new(),
                                distinct: init_packed.len() as u64,
                                generated: init_generated,
                                depth: 0,
                                elapsed: t_total.elapsed(),
                                unchecked,
                                search: None,
                                distinct_by_depth: Vec::new(),
                            },
                            stats: GpuStats::default(),
                            int_bits,
                            replayed_on_cpu: false,
                        });
                    }
                    Err(reason) => {
                        return Ok(GpuCheckResult::Ineligible(Ineligible::new(format!(
                            "GPU execution failed: {reason}"
                        ))));
                    }
                }
            }
            Backend::Metal => {
                #[cfg(target_os = "macos")]
                {
                    match metal_rt::run_metal_init(
                        &prog,
                        &init_packed,
                        init_generated,
                        options.max_distinct,
                        options.max_memory_bytes,
                    ) {
                        Ok(res) => res,
                        Err(reason) if reason == spock_engine::memory::OUT_OF_MEMORY => {
                            return Ok(GpuCheckResult::Checked {
                                report: Report {
                                    outcome: Outcome::Error {
                                        message: reason,
                                        span: None,
                                        trace: Vec::new(),
                                        kind: spock_engine::ErrorKind::Limit,
                                    },
                                    witnesses: Vec::new(),
                                    distinct: init_packed.len() as u64,
                                    generated: init_generated,
                                    depth: 0,
                                    elapsed: t_total.elapsed(),
                                    unchecked,
                                    search: None,
                                    distinct_by_depth: Vec::new(),
                                },
                                stats: GpuStats::default(),
                                int_bits,
                                replayed_on_cpu: false,
                            });
                        }
                        Err(reason) => {
                            return Ok(GpuCheckResult::Ineligible(Ineligible::new(format!(
                                "Metal execution failed: {reason}"
                            ))));
                        }
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    return Ok(GpuCheckResult::Ineligible(Ineligible::new(
                        "Metal backend is only available on macOS",
                    )));
                }
            }
            Backend::Cuda => {
                #[cfg(all(target_os = "linux", not(target_env = "musl")))]
                {
                    match cuda.run(&prog, &init_packed, init_generated, options.max_distinct) {
                        Ok(res) => res,
                        Err(reason) => {
                            return Ok(GpuCheckResult::Ineligible(Ineligible::new(format!(
                                "CUDA execution failed: {reason}"
                            ))));
                        }
                    }
                }
                #[cfg(all(target_os = "linux", target_env = "musl"))]
                {
                    return Ok(GpuCheckResult::Ineligible(Ineligible::new(CUDA_GLIBC_HINT)));
                }
                #[cfg(not(target_os = "linux"))]
                {
                    return Ok(GpuCheckResult::Ineligible(Ineligible::new(
                        "CUDA backend is only available on Linux",
                    )));
                }
            }
        };

        if std::env::var_os("SPOCK_GPU_DEBUG").is_some() {
            eprintln!(
                "spock_gpu debug: total_bits={} words={} acts={} max_tg={} levels={} rehashes={} table_cap={} slab_cap={} | jit={:.1}ms bfs={:.1}ms (expand={:.1} claim={:.1} commit={:.1} rehash={:.1} grow={:.1})",
                prog.layout.total_bits,
                stats.state_words,
                stats.flat_actions,
                stats.max_tg_expand,
                stats.levels,
                stats.rehashes,
                stats.table_cap,
                stats.slab_cap,
                stats.compile_ms,
                stats.bfs_ms,
                stats.expand_ms,
                stats.claim_ms,
                stats.commit_ms,
                stats.rehash_ms,
                stats.grow_ms,
            );
        }

        // The debug line above describes this attempt alone.
        stats.include_retries(&prior);
        match outcome {
            PackedOutcome::IntOverflow => {
                if int_idx + 1 < int_widths.len() {
                    prior = stats;
                    int_idx += 1;
                    continue;
                }
                return Ok(GpuCheckResult::Ineligible(Ineligible::new(
                    "unbounded Int field exceeded 32-bit GPU slot width",
                )));
            }
            PackedOutcome::SeqOverflow => {
                if seq_idx + 1 < seq_caps.len() {
                    prior = stats;
                    seq_idx += 1;
                    continue;
                }
                return Ok(GpuCheckResult::Ineligible(Ineligible::new(
                    "Seq<T> exceeded maximum GPU capacity 31",
                )));
            }
            PackedOutcome::SetDomainExceeded => {
                return Ok(GpuCheckResult::Ineligible(Ineligible::new(
                    "runtime set element exceeded finite GPU bitset domain",
                )));
            }
            PackedOutcome::LoopBudgetExceeded => {
                return Ok(GpuCheckResult::Ineligible(Ineligible::new(
                    "a loop with runtime bounds exceeded the GPU per-thread loop budget",
                )));
            }
            PackedOutcome::Ok { distinct, generated, depth } => {
                let report = Report {
                    outcome: Outcome::Ok,
                    witnesses: Vec::new(),
                    distinct,
                    generated,
                    depth,
                    elapsed: t_total.elapsed(),
                    unchecked: if gpu_options.skip_liveness { unchecked } else { Vec::new() },
                    search: None,
                    distinct_by_depth: Vec::new(),
                };
                return Ok(GpuCheckResult::Checked {
                    report,
                    stats,
                    int_bits,
                    replayed_on_cpu: false,
                });
            }
            PackedOutcome::MaxDistinctExceeded { distinct, generated, depth } => {
                let max = options.max_distinct.unwrap_or(distinct);
                let report = Report {
                    witnesses: Vec::new(),
                    outcome: Outcome::Error {
                        message: format!("stopped after {distinct} distinct states (limit {max})"),
                        span: None,
                        trace: Vec::new(),
                        kind: spock_engine::ErrorKind::Budget,
                    },
                    distinct,
                    generated,
                    depth,
                    elapsed: t_total.elapsed(),
                    unchecked,
                    search: None,
                    distinct_by_depth: Vec::new(),
                };
                return Ok(GpuCheckResult::Checked {
                    report,
                    stats,
                    int_bits,
                    replayed_on_cpu: false,
                });
            }
            PackedOutcome::InvariantViolated { .. }
            | PackedOutcome::StepPropertyViolated { .. }
            | PackedOutcome::Deadlock { .. }
            | PackedOutcome::LivenessViolation { .. }
            | PackedOutcome::EvalError => {
                // Violation or runtime eval error: replay via Cranelift CPU (with POR disabled
                // so replay matches GPU BFS's exact shortest counterexample depth).
                let replay_opts = Options { por: false, ..*options };
                let report = spock_engine::check(program, &replay_opts);
                return Ok(GpuCheckResult::Checked {
                    report,
                    stats,
                    int_bits,
                    replayed_on_cpu: true,
                });
            }
        }
    }
}
