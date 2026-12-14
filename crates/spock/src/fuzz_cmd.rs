//! `spock x fuzz`: built-in differential fuzzer for the Spock compiler & checking engines.
//!
//! Synthesizes diverse, well-typed `.spock` specifications (or mutates an existing corpus)
//! and cross-checks multiple engines for exact semantic agreement:
//! - Cranelift JIT (`Backend::MachineCode`) vs portable bytecode VM (`Backend::Vm`)
//! - 1-worker vs N-worker parallel BFS
//! - `--exact` (no COI/POR) vs default reductions (COI + POR)
//! - Optional GPU (`--gpu`, Metal / CUDA) vs CPU
//! - Optional bounded SMT (`--smt`, Z3 / cvc5) vs explicit-state BFS
//!
//! Any disagreement or engine panic is automatically shrunk and saved as a standalone
//! `.spock` reproducer.

use std::fmt::Write as _;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde::Serialize;
use spock_engine::{Backend, Options, Outcome, Report};
use spock_gpu::{GpuCheckResult, GpuOptions};
use spock_ir::Program;
use spock_smt::{Solver, SymbolicOptions, SymbolicOutcome};

use crate::prove::SolverArg;

#[derive(clap::Args)]
pub struct FuzzArgs {
    /// Optional `.spock` files or directories to use as a mutation corpus.
    /// When omitted, `spock fuzz` synthesizes random well-typed `.spock` specs from scratch.
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Starting PRNG seed for reproducible fuzzing runs.
    #[arg(long, default_value_t = 0x590C_F022)]
    pub seed: u64,

    /// Maximum number of fuzz iterations (0 = unlimited until `--seconds`).
    #[arg(long, default_value_t = 200)]
    pub count: usize,

    /// Optional wall-clock time budget in seconds (0 = unlimited, bounded by `--count`).
    #[arg(long, default_value_t = 0)]
    pub seconds: u64,

    /// Maximum distinct states per model check to keep fuzzing fast.
    #[arg(long, default_value_t = 2_000)]
    pub max_distinct: u64,

    /// Worker count for the multi-worker differential oracle (compared against 1 worker).
    #[arg(long, default_value_t = 4)]
    pub workers: usize,

    /// Disable JIT vs VM cross-checking.
    #[arg(long)]
    pub no_vm: bool,

    /// Disable 1-worker vs N-worker cross-checking.
    #[arg(long)]
    pub no_workers: bool,

    /// Disable `--exact` vs COI+POR cross-checking.
    #[arg(long)]
    pub no_reduce: bool,

    /// Also cross-check GPU-eligible models against CPU (Metal / CUDA).
    #[arg(long)]
    pub gpu: bool,

    /// Also cross-check bounded symbolic model checking (SMT) against explicit-state BFS.
    #[arg(long)]
    pub smt: bool,

    /// Unrolling depth for `--smt` differential checking.
    #[arg(long, default_value_t = 6)]
    pub smt_depth: usize,

    /// SMT solver to use with `--smt`.
    #[arg(long, value_enum, default_value_t = SolverArg::Z3)]
    pub solver: SolverArg,

    /// Directory to write minimized `.spock` + `.json` reproducers whenever a bug is found.
    #[arg(long, value_name = "DIR")]
    pub out: Option<PathBuf>,

    /// Stop immediately on the first differential bug found.
    #[arg(long)]
    pub fail_fast: bool,

    /// Skip automatic counterexample spec shrinking when saving reproducers.
    #[arg(long)]
    pub no_shrink: bool,

    /// Skip the initial unmodified sweep of corpus files and jump straight to mutations.
    #[arg(long)]
    pub no_sweep: bool,

    /// Emit JSON lines (one per bug found, plus a final summary object).
    #[arg(long)]
    pub json: bool,

    /// Suppress per-iteration progress output.
    #[arg(long, short)]
    pub quiet: bool,
}

#[derive(Debug, Clone, Serialize)]
struct FuzzFinding {
    iteration: usize,
    seed: u64,
    origin: String,
    model: String,
    oracle: String,
    reason: String,
    lhs: OutcomeSummary,
    rhs: OutcomeSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    repro_path: Option<String>,
    shrunk_lines: Option<(usize, usize)>,
}

#[derive(Debug, Clone, Serialize)]
struct OutcomeSummary {
    engine: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    distinct: u64,
    depth: u32,
    trace_len: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Default, Serialize)]
struct FuzzSummary {
    kind: &'static str,
    seed: u64,
    iterations: usize,
    models_checked: usize,
    compile_rejected: usize,
    vm_checks: usize,
    worker_checks: usize,
    reduce_checks: usize,
    gpu_checks: usize,
    gpu_ineligible: usize,
    smt_checks: usize,
    smt_skipped: usize,
    findings: usize,
    elapsed_secs: f64,
}

#[derive(Debug)]
struct Disagreement {
    oracle: &'static str,
    reason: String,
    lhs: OutcomeSummary,
    rhs: OutcomeSummary,
}

/// SplitMix64 deterministic PRNG.
#[derive(Clone, Copy, Debug)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn usize(&mut self, bound: usize) -> usize {
        if bound <= 1 { 0 } else { (self.next_u64() as usize) % bound }
    }

    fn range(&mut self, lo: i64, hi_inclusive: i64) -> i64 {
        let span = (hi_inclusive - lo + 1).max(1) as u64;
        lo + (self.next_u64() % span) as i64
    }

    fn chance(&mut self, pct: u64) -> bool {
        (self.next_u64() % 100) < pct
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.usize(items.len())]
    }
}

pub fn run(args: FuzzArgs) -> ExitCode {
    let started = Instant::now();
    let deadline = if args.seconds > 0 { Some(Duration::from_secs(args.seconds)) } else { None };
    let max_iters = if args.count == 0 && deadline.is_some() { usize::MAX } else { args.count };

    let corpus = match collect_corpus(&args.paths) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("spock fuzz: {msg}");
            return ExitCode::from(crate::SPEC_ERROR);
        }
    };

    let mut summary = FuzzSummary { kind: "summary", seed: args.seed, ..Default::default() };
    let mut findings: Vec<FuzzFinding> = Vec::new();
    let mut rng = Rng::new(args.seed);

    let out_dir = args.out.clone().unwrap_or_else(|| PathBuf::from(".spock-fuzz"));

    // Phase 1: if a corpus was provided, first sweep every model in the corpus unmodified.
    if !corpus.is_empty() && !args.no_sweep {
        for (path, source) in &corpus {
            if let Some(limit) = deadline
                && started.elapsed() >= limit
            {
                break;
            }
            summary.iterations += 1;
            let origin = path.display().to_string();
            fuzz_one_source(
                &origin,
                source,
                summary.iterations,
                args.seed,
                &args,
                &out_dir,
                &mut summary,
                &mut findings,
            );
            if !args.json
                && !args.quiet
                && (summary.iterations.is_multiple_of(25) || summary.iterations == 1)
            {
                eprintln!(
                    "spock fuzz: sweep {}/{} ({} models checked, {} findings, {:.1}s)",
                    summary.iterations,
                    corpus.len(),
                    summary.models_checked,
                    summary.findings,
                    started.elapsed().as_secs_f64(),
                );
            }
            if args.fail_fast && !findings.is_empty() {
                break;
            }
        }
    }

    // Phase 2: synthesized specs or mutated corpus specs up to `max_iters` / `deadline`.
    for iter in 0..max_iters {
        if args.fail_fast && !findings.is_empty() {
            break;
        }
        if let Some(limit) = deadline
            && started.elapsed() >= limit
        {
            break;
        }
        let iter_seed = rng.next_u64();
        let mut irng = Rng::new(iter_seed);
        let (origin, source) = if corpus.is_empty() {
            let archetype = iter % 6;
            (
                format!("synth:archetype-{archetype}:seed-{iter_seed:016x}"),
                synthesize_spec(archetype, &mut irng),
            )
        } else {
            let (base_path, base_src) = rng.pick(&corpus);
            let mutated = mutate_spec(base_src, &mut irng);
            (format!("mutate:{}:seed-{iter_seed:016x}", base_path.display()), mutated)
        };

        summary.iterations += 1;
        fuzz_one_source(
            &origin,
            &source,
            summary.iterations,
            iter_seed,
            &args,
            &out_dir,
            &mut summary,
            &mut findings,
        );

        if !args.json
            && !args.quiet
            && (summary.iterations.is_multiple_of(25) || summary.iterations == 1)
        {
            eprintln!(
                "spock fuzz: {} iters, {} models checked (vm {}, workers {}, reduce {}, gpu {}, smt {}), {} findings ({:.1}s)",
                summary.iterations,
                summary.models_checked,
                summary.vm_checks,
                summary.worker_checks,
                summary.reduce_checks,
                summary.gpu_checks,
                summary.smt_checks,
                summary.findings,
                started.elapsed().as_secs_f64(),
            );
        }
    }

    summary.elapsed_secs = started.elapsed().as_secs_f64();

    if args.json {
        println!("{}", serde_json::to_string(&summary).expect("serialize fuzz summary"));
    } else if !args.quiet || !findings.is_empty() {
        let term = crate::ui::Term::stdout();
        if findings.is_empty() {
            println!(
                "{} {} iterations, {} models checked (vm {}, workers {}, reduce {}, gpu {}, smt {}) in {:.2}s — 0 disagreements",
                term.green("spock fuzz: ok"),
                summary.iterations,
                summary.models_checked,
                summary.vm_checks,
                summary.worker_checks,
                summary.reduce_checks,
                summary.gpu_checks,
                summary.smt_checks,
                summary.elapsed_secs,
            );
        } else {
            println!(
                "{} {} finding(s) across {} iterations ({} models checked) in {:.2}s",
                term.red("spock fuzz: FAILED"),
                findings.len(),
                summary.iterations,
                summary.models_checked,
                summary.elapsed_secs,
            );
            for f in &findings {
                println!(
                    "  [{}] {} ({}) :: {} — {}{}",
                    f.oracle,
                    f.origin,
                    f.model,
                    f.reason,
                    f.repro_path.as_deref().unwrap_or("(not written)"),
                    f.shrunk_lines
                        .map(|(a, b)| format!(" (shrunk {a} -> {b} lines)"))
                        .unwrap_or_default(),
                );
            }
        }
    }

    if findings.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[allow(clippy::too_many_arguments)]
fn fuzz_one_source(
    origin: &str,
    source: &str,
    iteration: usize,
    iter_seed: u64,
    args: &FuzzArgs,
    out_dir: &Path,
    summary: &mut FuzzSummary,
    findings: &mut Vec<FuzzFinding>,
) {
    let parsed = match spock_syntax::parse(source) {
        Ok(file) => file,
        Err(_) => {
            summary.compile_rejected += 1;
            return;
        }
    };

    let model_names: Vec<String> = parsed
        .items
        .iter()
        .filter_map(|item| match item {
            spock_syntax::ast::Item::Model(m) => Some(m.name.text.clone()),
            _ => None,
        })
        .collect();
    if model_names.is_empty() {
        summary.compile_rejected += 1;
        return;
    }

    // Use the real file path when sweeping a corpus file so `use` imports resolve cleanly;
    // synthesized specs are self-contained.
    let path_for_lower = if origin.starts_with("synth:") || origin.starts_with("mutate:") {
        "<fuzz>.spock"
    } else {
        origin
    };

    for model_name in model_names {
        let lowered = catch_unwind(AssertUnwindSafe(|| {
            spock_types::lower(&parsed, path_for_lower, Some(&model_name))
        }));
        let program = match lowered {
            Ok(Ok(prog)) => prog,
            Ok(Err(_)) => {
                summary.compile_rejected += 1;
                continue;
            }
            Err(panic_payload) => {
                let msg = panic_message(&panic_payload);
                record_finding(
                    origin,
                    source,
                    &model_name,
                    iteration,
                    iter_seed,
                    Disagreement {
                        oracle: "lower_panic",
                        reason: format!("panic during lowering: {msg}"),
                        lhs: OutcomeSummary::panic("spock_types::lower", msg),
                        rhs: OutcomeSummary::expected_ok(),
                    },
                    args,
                    out_dir,
                    summary,
                    findings,
                );
                if args.fail_fast {
                    return;
                }
                continue;
            }
        };

        summary.models_checked += 1;
        if let Some(bug) = check_program_differentially(&program, args, summary) {
            record_finding(
                origin,
                source,
                &model_name,
                iteration,
                iter_seed,
                bug,
                args,
                out_dir,
                summary,
                findings,
            );
            if args.fail_fast {
                return;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_finding(
    origin: &str,
    source: &str,
    model_name: &str,
    iteration: usize,
    iter_seed: u64,
    bug: Disagreement,
    args: &FuzzArgs,
    out_dir: &Path,
    summary: &mut FuzzSummary,
    findings: &mut Vec<FuzzFinding>,
) {
    let orig_lines = source.lines().count();
    let (final_src, shrunk_lines) = if !args.no_shrink
        && (origin.starts_with("synth:") || origin.starts_with("mutate:"))
        && bug.oracle != "lower_panic"
    {
        let shrunk = shrink_spec(source, model_name, bug.oracle, args);
        let new_lines = shrunk.lines().count();
        (shrunk, Some((orig_lines, new_lines)))
    } else {
        (source.to_owned(), None)
    };

    let repro_path = write_repro(out_dir, iter_seed, model_name, &bug, &final_src);

    let finding = FuzzFinding {
        iteration,
        seed: iter_seed,
        origin: origin.to_owned(),
        model: model_name.to_owned(),
        oracle: bug.oracle.to_owned(),
        reason: bug.reason,
        lhs: bug.lhs,
        rhs: bug.rhs,
        repro_path,
        shrunk_lines,
    };

    if args.json {
        println!("{}", serde_json::to_string(&finding).expect("serialize finding"));
    } else if !args.quiet {
        eprintln!(
            "BUG [{}] {} ({}) — {} -> {}",
            finding.oracle,
            finding.origin,
            finding.model,
            finding.reason,
            finding.repro_path.as_deref().unwrap_or("(repro write failed)"),
        );
    }

    summary.findings += 1;
    findings.push(finding);
}

fn write_repro(
    out_dir: &Path,
    seed: u64,
    model: &str,
    bug: &Disagreement,
    source: &str,
) -> Option<String> {
    if fs::create_dir_all(out_dir).is_err() {
        return None;
    }
    let stem = format!("repro-{}-{seed:016x}-{}", bug.oracle, sanitize_filename(model));
    let spock_path = out_dir.join(format!("{stem}.spock"));
    let json_path = out_dir.join(format!("{stem}.json"));
    let header = format!(
        "// spock fuzz reproducer\n// oracle: {}\n// seed: 0x{seed:016x}\n// model: {model}\n// reason: {}\n\n",
        bug.oracle, bug.reason
    );
    fs::write(&spock_path, format!("{header}{source}")).ok()?;
    let meta = serde_json::json!({
        "oracle": bug.oracle,
        "seed": format!("0x{seed:016x}"),
        "model": model,
        "reason": bug.reason,
        "lhs": bug.lhs,
        "rhs": bug.rhs,
    });
    let _ = fs::write(&json_path, serde_json::to_string_pretty(&meta).unwrap_or_default());
    Some(spock_path.display().to_string())
}

fn sanitize_filename(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect()
}

fn check_program_differentially(
    program: &Program,
    args: &FuzzArgs,
    summary: &mut FuzzSummary,
) -> Option<Disagreement> {
    // Baseline: Cranelift JIT, 1 worker, exact (no COI/POR).
    let exact_1w = Options {
        workers: 1,
        progress: false,
        max_distinct: Some(args.max_distinct),
        max_memory_bytes: None,
        coi: false,
        por: false,
    };
    let jit_1w = match run_engine_safe(program, &exact_1w, Backend::MachineCode, "jit-1w-exact") {
        Ok(r) => r,
        Err(bug) => return Some(*bug),
    };
    if jit_1w.outcome.is_engine_failure() {
        return Some(Disagreement {
            oracle: "engine_failure",
            reason: format!("JIT engine failure: {:?}", jit_1w.outcome),
            lhs: summarize("jit-1w-exact", &jit_1w),
            rhs: OutcomeSummary::expected_ok(),
        });
    }

    // 1. JIT vs VM (exact, 1 worker)
    if !args.no_vm {
        summary.vm_checks += 1;
        let vm_1w = match run_engine_safe(program, &exact_1w, Backend::Vm, "vm-1w-exact") {
            Ok(r) => r,
            Err(bug) => return Some(*bug),
        };
        if vm_1w.outcome.is_engine_failure() {
            return Some(Disagreement {
                oracle: "engine_failure",
                reason: format!("VM engine failure: {:?}", vm_1w.outcome),
                lhs: summarize("jit-1w-exact", &jit_1w),
                rhs: summarize("vm-1w-exact", &vm_1w),
            });
        }
        if let Some(reason) = compare_strict(&jit_1w, &vm_1w, true) {
            return Some(Disagreement {
                oracle: "jit_vs_vm",
                reason,
                lhs: summarize("jit-1w-exact", &jit_1w),
                rhs: summarize("vm-1w-exact", &vm_1w),
            });
        }
    }

    // 2. 1-worker vs N-worker (exact, JIT)
    if !args.no_workers && args.workers > 1 {
        summary.worker_checks += 1;
        let exact_nw = Options { workers: args.workers, ..exact_1w };
        let jit_nw = match run_engine_safe(program, &exact_nw, Backend::MachineCode, "jit-nw-exact")
        {
            Ok(r) => r,
            Err(bug) => return Some(*bug),
        };
        if jit_nw.outcome.is_engine_failure() {
            return Some(Disagreement {
                oracle: "engine_failure",
                reason: format!("multi-worker engine failure: {:?}", jit_nw.outcome),
                lhs: summarize("jit-1w-exact", &jit_1w),
                rhs: summarize("jit-nw-exact", &jit_nw),
            });
        }
        if let Some(reason) = compare_strict(&jit_1w, &jit_nw, false) {
            return Some(Disagreement {
                oracle: "workers",
                reason,
                lhs: summarize("jit-1w-exact", &jit_1w),
                rhs: summarize("jit-nw-exact", &jit_nw),
            });
        }
    }

    // 3. Exact vs COI+POR reductions (JIT, 1w)
    if !args.no_reduce {
        summary.reduce_checks += 1;
        let reduced_opts = Options { coi: true, por: true, ..exact_1w };
        let reduced =
            match run_engine_safe(program, &reduced_opts, Backend::MachineCode, "jit-1w-reduced") {
                Ok(r) => r,
                Err(bug) => return Some(*bug),
            };
        if reduced.outcome.is_engine_failure() {
            return Some(Disagreement {
                oracle: "engine_failure",
                reason: format!("reduced engine failure: {:?}", reduced.outcome),
                lhs: summarize("jit-1w-exact", &jit_1w),
                rhs: summarize("jit-1w-reduced", &reduced),
            });
        }
        if let Some(reason) = compare_exact_vs_reduced(&jit_1w, &reduced) {
            return Some(Disagreement {
                oracle: "exact_vs_reduce",
                reason,
                lhs: summarize("jit-1w-exact", &jit_1w),
                rhs: summarize("jit-1w-reduced", &reduced),
            });
        }
    }

    // 4. Optional GPU vs exact CPU
    if args.gpu {
        let gpu_res = catch_unwind(AssertUnwindSafe(|| {
            spock_gpu::check_with_options(
                program,
                &exact_1w,
                GpuOptions::default(),
                spock_gpu::Backend::Auto,
            )
        }));
        match gpu_res {
            Ok(Ok(GpuCheckResult::Ineligible(_))) => {
                summary.gpu_ineligible += 1;
            }
            Ok(Ok(GpuCheckResult::Checked { report: gpu_report, .. })) => {
                summary.gpu_checks += 1;
                if let Some(reason) = compare_strict(&jit_1w, &gpu_report, false) {
                    return Some(Disagreement {
                        oracle: "cpu_vs_gpu",
                        reason,
                        lhs: summarize("cpu-exact", &jit_1w),
                        rhs: summarize("gpu", &gpu_report),
                    });
                }
            }
            Ok(Err(err)) => {
                // No GPU hardware available on this host is not a soundness bug; count ineligible.
                if err.contains("no native GPU") || err.contains("Metal") || err.contains("CUDA") {
                    summary.gpu_ineligible += 1;
                } else {
                    return Some(Disagreement {
                        oracle: "gpu_error",
                        reason: format!("GPU error: {err}"),
                        lhs: summarize("cpu-exact", &jit_1w),
                        rhs: OutcomeSummary::panic("gpu", err),
                    });
                }
            }
            Err(payload) => {
                let msg = panic_message(&payload);
                return Some(Disagreement {
                    oracle: "gpu_panic",
                    reason: format!("GPU panic: {msg}"),
                    lhs: summarize("cpu-exact", &jit_1w),
                    rhs: OutcomeSummary::panic("gpu", msg),
                });
            }
        }
    }

    // 5. Optional bounded SMT vs exact CPU
    if args.smt {
        if !program.model.properties.is_empty()
            || !program.model.constraints.is_empty()
            || !program.model.step_constraints.is_empty()
            || !program.model.symmetry.is_empty()
            || program.model.view.is_some()
        {
            summary.smt_skipped += 1;
        } else {
            let smt_opts = SymbolicOptions {
                solver: match args.solver {
                    SolverArg::Z3 => Solver::Z3,
                    SolverArg::Cvc5 => Solver::Cvc5,
                },
                depth: args.smt_depth,
                timeout: Duration::from_secs(10),
                dump_smt: false,
            };
            let smt_res =
                catch_unwind(AssertUnwindSafe(|| spock_smt::check_symbolic(program, &smt_opts)));
            match smt_res {
                Ok(smt_report) => match &smt_report.outcome {
                    SymbolicOutcome::Unknown { .. } | SymbolicOutcome::Error { .. } => {
                        summary.smt_skipped += 1;
                    }
                    _ => {
                        summary.smt_checks += 1;
                        if let Some(bug) =
                            compare_cpu_vs_smt(&jit_1w, &smt_report.outcome, args.smt_depth)
                        {
                            return Some(bug);
                        }
                    }
                },
                Err(payload) => {
                    let msg = panic_message(&payload);
                    return Some(Disagreement {
                        oracle: "smt_panic",
                        reason: format!("SMT panic: {msg}"),
                        lhs: summarize("cpu-exact", &jit_1w),
                        rhs: OutcomeSummary::panic("smt", msg),
                    });
                }
            }
        }
    }

    None
}

fn run_engine_safe(
    program: &Program,
    opts: &Options,
    backend: Backend,
    label: &str,
) -> Result<Report, Box<Disagreement>> {
    catch_unwind(AssertUnwindSafe(|| spock_engine::check_on(program, opts, backend))).map_err(
        |payload| {
            let msg = panic_message(&payload);
            Box::new(Disagreement {
                oracle: "engine_panic",
                reason: format!("{label} panicked: {msg}"),
                lhs: OutcomeSummary::panic(label, msg),
                rhs: OutcomeSummary::expected_ok(),
            })
        },
    )
}

fn outcome_tag(o: &Outcome) -> &'static str {
    match o {
        Outcome::Ok => "ok",
        Outcome::AssumptionViolated { .. } => "assumption",
        Outcome::InvariantViolated { .. } => "invariant",
        Outcome::PropertyViolated { .. } => "step_property",
        Outcome::TemporalViolated { .. } => "temporal",
        Outcome::Deadlock { .. } => "deadlock",
        Outcome::Error { .. } => "error",
    }
}

fn is_budget_stop(o: &Outcome) -> bool {
    matches!(
        o,
        Outcome::Error { message, .. }
            if message.contains("state limit")
                || message.contains("max_distinct")
                || message.contains("distinct states")
                || message == spock_engine::memory::OUT_OF_MEMORY
    )
}

/// Strict equivalence check (JIT vs VM, 1w vs Nw, CPU vs GPU).
fn compare_strict(lhs: &Report, rhs: &Report, same_worker_count: bool) -> Option<String> {
    let lt = outcome_tag(&lhs.outcome);
    let rt = outcome_tag(&rhs.outcome);
    if lt != rt {
        // Multi-worker BFS stops at slightly different points when max_distinct triggers mid-level.
        if !same_worker_count && (is_budget_stop(&lhs.outcome) || is_budget_stop(&rhs.outcome)) {
            return None;
        }
        return Some(format!("outcome kind differs: {lt} vs {rt}"));
    }

    match (&lhs.outcome, &rhs.outcome) {
        (Outcome::Ok, Outcome::Ok) => {
            if lhs.distinct != rhs.distinct {
                return Some(format!(
                    "distinct count differs: {} vs {}",
                    lhs.distinct, rhs.distinct
                ));
            }
            if lhs.depth != rhs.depth {
                return Some(format!("depth differs: {} vs {}", lhs.depth, rhs.depth));
            }
        }
        (Outcome::AssumptionViolated { name: a }, Outcome::AssumptionViolated { name: b }) => {
            if same_worker_count && a != b {
                return Some(format!("assumption name differs: {a} vs {b}"));
            }
        }
        (
            Outcome::InvariantViolated { trace: a, .. },
            Outcome::InvariantViolated { trace: b, .. },
        )
        | (
            Outcome::PropertyViolated { trace: a, .. },
            Outcome::PropertyViolated { trace: b, .. },
        )
        | (Outcome::Deadlock { trace: a }, Outcome::Deadlock { trace: b }) => {
            if a.len() != b.len() {
                return Some(format!("shortest trace length differs: {} vs {}", a.len(), b.len()));
            }
        }
        (Outcome::TemporalViolated { .. }, Outcome::TemporalViolated { .. }) => {
            // Both found a temporal counterexample; distinct graph count should still match.
            if lhs.distinct != rhs.distinct {
                return Some(format!(
                    "distinct count differs on temporal check: {} vs {}",
                    lhs.distinct, rhs.distinct
                ));
            }
        }
        (Outcome::Error { .. }, Outcome::Error { .. }) => {}
        _ => {}
    }

    None
}

/// Soundness comparison between exact BFS (`coi=false, por=false`) and reduced (`coi=true, por=true`).
fn compare_exact_vs_reduced(exact: &Report, reduced: &Report) -> Option<String> {
    // If exact hit `--max-distinct` while reduced finished cleanly (because COI/POR reduced states),
    // that's expected and sound.
    if is_budget_stop(&exact.outcome) || is_budget_stop(&reduced.outcome) {
        return None;
    }

    let et = outcome_tag(&exact.outcome);
    let rt = outcome_tag(&reduced.outcome);
    if et != rt {
        return Some(format!("exact vs reduced verdict differs: {et} vs {rt}"));
    }

    match (&exact.outcome, &reduced.outcome) {
        (Outcome::Ok, Outcome::Ok) => {
            if reduced.distinct > exact.distinct {
                return Some(format!(
                    "reduced explored MORE states than exact: {} > {}",
                    reduced.distinct, exact.distinct
                ));
            }
        }
        (
            Outcome::InvariantViolated { trace: a, .. },
            Outcome::InvariantViolated { trace: b, .. },
        )
        | (
            Outcome::PropertyViolated { trace: a, .. },
            Outcome::PropertyViolated { trace: b, .. },
        )
        | (Outcome::Deadlock { trace: a }, Outcome::Deadlock { trace: b })
            if a.len() != b.len() =>
        {
            return Some(format!(
                "reduced shortest counterexample length differs from exact: {} vs {}",
                b.len(),
                a.len()
            ));
        }
        _ => {}
    }
    None
}

fn compare_cpu_vs_smt(
    cpu: &Report,
    smt: &SymbolicOutcome,
    smt_depth: usize,
) -> Option<Disagreement> {
    if is_budget_stop(&cpu.outcome) {
        return None;
    }
    let smt_sum = match smt {
        SymbolicOutcome::Ok => OutcomeSummary {
            engine: "smt".to_owned(),
            kind: "ok".to_owned(),
            name: None,
            distinct: 0,
            depth: smt_depth as u32,
            trace_len: 0,
            error: None,
        },
        SymbolicOutcome::AssumptionViolated { name } => OutcomeSummary {
            engine: "smt".to_owned(),
            kind: "assumption".to_owned(),
            name: Some(name.clone()),
            distinct: 0,
            depth: 0,
            trace_len: 0,
            error: None,
        },
        SymbolicOutcome::InvariantViolated { name, trace } => OutcomeSummary {
            engine: "smt".to_owned(),
            kind: "invariant".to_owned(),
            name: Some(name.clone()),
            distinct: 0,
            depth: trace.len().saturating_sub(1) as u32,
            trace_len: trace.len(),
            error: None,
        },
        SymbolicOutcome::PropertyViolated { name, trace } => OutcomeSummary {
            engine: "smt".to_owned(),
            kind: "step_property".to_owned(),
            name: Some(name.clone()),
            distinct: 0,
            depth: trace.len().saturating_sub(1) as u32,
            trace_len: trace.len(),
            error: None,
        },
        _ => return None,
    };

    match (&cpu.outcome, smt) {
        (Outcome::Ok, SymbolicOutcome::InvariantViolated { name, .. })
        | (Outcome::Ok, SymbolicOutcome::PropertyViolated { name, .. }) => Some(Disagreement {
            oracle: "cpu_vs_smt",
            reason: format!("CPU proved Ok but SMT found violation {name}"),
            lhs: summarize("cpu-exact", cpu),
            rhs: smt_sum,
        }),
        (Outcome::InvariantViolated { trace, name }, SymbolicOutcome::Ok)
        | (Outcome::PropertyViolated { trace, name }, SymbolicOutcome::Ok) => {
            let steps = trace.len().saturating_sub(1);
            if steps <= smt_depth {
                Some(Disagreement {
                    oracle: "cpu_vs_smt",
                    reason: format!(
                        "CPU found {name} violation in {steps} steps (<= smt_depth {smt_depth}), but SMT returned Ok"
                    ),
                    lhs: summarize("cpu-exact", cpu),
                    rhs: smt_sum,
                })
            } else {
                None
            }
        }
        (
            Outcome::InvariantViolated { trace: ct, .. },
            SymbolicOutcome::InvariantViolated { trace: st, .. },
        )
        | (
            Outcome::PropertyViolated { trace: ct, .. },
            SymbolicOutcome::PropertyViolated { trace: st, .. },
        ) => {
            if ct.len() != st.len() && ct.len().saturating_sub(1) <= smt_depth {
                Some(Disagreement {
                    oracle: "cpu_vs_smt",
                    reason: format!(
                        "CPU vs SMT shortest trace length differs: {} vs {}",
                        ct.len(),
                        st.len()
                    ),
                    lhs: summarize("cpu-exact", cpu),
                    rhs: smt_sum,
                })
            } else {
                None
            }
        }
        (Outcome::AssumptionViolated { .. }, SymbolicOutcome::Ok)
        | (Outcome::Ok, SymbolicOutcome::AssumptionViolated { .. }) => Some(Disagreement {
            oracle: "cpu_vs_smt",
            reason: "CPU vs SMT disagree on assumption check".to_owned(),
            lhs: summarize("cpu-exact", cpu),
            rhs: smt_sum,
        }),
        _ => None,
    }
}

fn summarize(engine: &str, report: &Report) -> OutcomeSummary {
    let (name, error) = match &report.outcome {
        Outcome::AssumptionViolated { name }
        | Outcome::InvariantViolated { name, .. }
        | Outcome::PropertyViolated { name, .. }
        | Outcome::TemporalViolated { name, .. } => (Some(name.clone()), None),
        Outcome::Error { message, .. } => (None, Some(message.clone())),
        Outcome::Ok | Outcome::Deadlock { .. } => (None, None),
    };
    OutcomeSummary {
        engine: engine.to_owned(),
        kind: outcome_tag(&report.outcome).to_owned(),
        name,
        distinct: report.distinct,
        depth: report.depth,
        trace_len: report.outcome.trace().len(),
        error,
    }
}

impl OutcomeSummary {
    fn panic(engine: &str, msg: String) -> Self {
        Self {
            engine: engine.to_owned(),
            kind: "panic".to_owned(),
            name: None,
            distinct: 0,
            depth: 0,
            trace_len: 0,
            error: Some(msg),
        }
    }

    fn expected_ok() -> Self {
        Self {
            engine: "expected".to_owned(),
            kind: "no_panic".to_owned(),
            name: None,
            distinct: 0,
            depth: 0,
            trace_len: 0,
            error: None,
        }
    }
}

fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

/// Line-level delta shrinker that preserves the exact failing differential oracle.
fn shrink_spec(source: &str, model_name: &str, target_oracle: &str, args: &FuzzArgs) -> String {
    let mut lines: Vec<String> = source.lines().map(str::to_owned).collect();
    let mut changed = true;
    let mut attempts = 0usize;
    while changed && attempts < 200 {
        changed = false;
        let mut i = 0;
        while i < lines.len() && attempts < 200 {
            let trimmed = lines[i].trim();
            if trimmed.is_empty() || trimmed == "}" || trimmed == "{" {
                i += 1;
                continue;
            }
            let mut candidate = lines.clone();
            candidate.remove(i);
            let joined = candidate.join("\n");
            attempts += 1;
            if still_triggers(&joined, model_name, target_oracle, args) {
                lines = candidate;
                changed = true;
            } else {
                i += 1;
            }
        }
    }
    lines.join("\n") + "\n"
}

fn still_triggers(source: &str, model_name: &str, target_oracle: &str, args: &FuzzArgs) -> bool {
    let Ok(parsed) = spock_syntax::parse(source) else { return false };
    let Ok(program) = spock_types::lower(&parsed, "<shrink>.spock", Some(model_name)) else {
        return false;
    };
    let mut dummy = FuzzSummary::default();
    check_program_differentially(&program, args, &mut dummy)
        .is_some_and(|bug| bug.oracle == target_oracle)
}

fn collect_corpus(paths: &[PathBuf]) -> Result<Vec<(PathBuf, String)>, String> {
    let mut out = Vec::new();
    for path in paths {
        collect_path(path, &mut out)?;
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn collect_path(path: &Path, out: &mut Vec<(PathBuf, String)>) -> Result<(), String> {
    if path.is_file() {
        if path.extension().and_then(|e| e.to_str()) == Some("spock") {
            let content = fs::read_to_string(path)
                .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            out.push((path.to_path_buf(), content));
        }
        return Ok(());
    }
    if path.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(path)
            .map_err(|e| format!("failed to read dir {}: {e}", path.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries.sort();
        for entry in entries {
            let name = entry.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            collect_path(&entry, out)?;
        }
        return Ok(());
    }
    Err(format!("path does not exist: {}", path.display()))
}

// ============================================================================
// Random Well-Typed `.spock` Spec Synthesizer (6 diverse archetypes)
// ============================================================================

fn synthesize_spec(archetype: usize, rng: &mut Rng) -> String {
    match archetype % 6 {
        0 => synth_protocol_map_enum(rng),
        1 => synth_sets_ranges_nat(rng),
        2 => synth_seq_option_match(rng),
        3 => synth_bitvec_arithmetic(rng),
        4 => synth_liveness_branching(rng),
        _ => synth_coi_ghost_recursive(rng),
    }
}

/// Archetype 0: Multi-process atoms, enum status, Map<Proc, Status>, Set<Proc>, optional symmetry,
/// step_properties, quantifiers, and POR/COI stress.
fn synth_protocol_map_enum(rng: &mut Rng) -> String {
    let n_procs = rng.range(2, 3);
    let max_val = rng.range(2, 4);
    let use_sym = rng.chance(55);
    let deadlock = rng.chance(40);
    let add_dead_field = rng.chance(60);
    let add_step_prop = rng.chance(50);
    let inject_bug = rng.chance(25);
    let inv_bound = if inject_bug { max_val - 1 } else { max_val };
    let procs: Vec<String> = (1..=n_procs).map(|i| format!("p{i}")).collect();

    let mut s = String::new();
    let _ = writeln!(s, "type Proc;");
    let _ = writeln!(s, "const MAX: Int;");
    let _ = writeln!(s, "type Phase = | Idle | Ready(0..=MAX) | Active | Done");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    phase: Map<Proc, Phase>,");
    let _ = writeln!(s, "    done_set: Set<Proc>,");
    let _ = writeln!(s, "    round: 0..=MAX,");
    if add_dead_field {
        let _ = writeln!(s, "    audit_ticks: 0..=MAX,");
    }
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{");
    let _ = writeln!(s, "            phase: {{ p -> Idle for p: Proc }},");
    let _ = writeln!(s, "            done_set: {{}},");
    let _ = writeln!(s, "            round: 0,");
    if add_dead_field {
        let _ = writeln!(s, "            audit_ticks: 0,");
    }
    let _ = writeln!(s, "        }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action prepare(self, p: Proc) -> State {{");
    let _ = writeln!(s, "        require self.phase[p] == Idle;");
    let _ = writeln!(s, "        let r = one_of(0..=self.round);");
    let _ = writeln!(s, "        Self {{ ..self, phase: self.phase.update(p, Ready(r)) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action enter(self, p: Proc) -> State {{");
    let _ = writeln!(s, "        require let Ready(r) = self.phase[p];");
    if !inject_bug {
        let _ = writeln!(s, "        require !exists q: Proc {{ self.phase[q] == Active }};");
    }
    let _ = writeln!(s, "        require r <= self.round;");
    let _ = writeln!(s, "        Self {{ ..self, phase: self.phase.update(p, Active) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action finish(self, p: Proc) -> State {{");
    let _ = writeln!(s, "        require self.phase[p] == Active;");
    let _ = writeln!(
        s,
        "        let next_round = if self.round < MAX {{ self.round + 1 }} else {{ self.round }};"
    );
    if add_dead_field {
        let _ = writeln!(
            s,
            "        let ticks = if self.audit_ticks < MAX {{ self.audit_ticks + 1 }} else {{ 0 }};"
        );
        let _ = writeln!(
            s,
            "        Self {{ ..self, phase: self.phase.update(p, Done), done_set: self.done_set | {{p}}, round: next_round, audit_ticks: ticks }}"
        );
    } else {
        let _ = writeln!(
            s,
            "        Self {{ ..self, phase: self.phase.update(p, Done), done_set: self.done_set | {{p}}, round: next_round }}"
        );
    }
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action reset(self, p: Proc) -> State {{");
    let _ = writeln!(s, "        require self.phase[p] == Done;");
    let _ = writeln!(
        s,
        "        Self {{ ..self, phase: self.phase.update(p, Idle), done_set: self.done_set - {{p}} }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(
        s,
        "        any p: Proc {{ self.prepare(p), self.enter(p), self.finish(p), self.reset(p) }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn mutex(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        all a: Proc {{ all b: Proc {{ (self.phase[a] == Active && self.phase[b] == Active) ==> a == b }} }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn done_consistent(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        self.round <= {inv_bound} && all p: Proc {{ (p in self.done_set) == (self.phase[p] == Done) }}"
    );
    let _ = writeln!(s, "    }}");

    if add_step_prop {
        let _ = writeln!(s, "    fn round_monotone(self, next: State) -> Bool {{");
        let _ = writeln!(s, "        self.round <= next.round");
        let _ = writeln!(s, "    }}");
    }

    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    type Proc = {{{}}};", procs.join(", "));
    let _ = writeln!(s, "    const MAX = {max_val};");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::mutex, State::done_consistent];");
    if add_step_prop {
        let _ = writeln!(s, "    step_properties = [State::round_monotone];");
    }
    if use_sym {
        let _ = writeln!(s, "    symmetry = [Proc];");
    }
    let _ = writeln!(s, "    deadlock = {deadlock};");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 1: Sets, comprehensions, `.min()`, `.max()`, `choose`, `Nat`, integer arithmetic,
/// and range invariants.
fn synth_sets_ranges_nat(rng: &mut Rng) -> String {
    let n = rng.range(3, 5);
    let limit = rng.range(2, 5);
    let deadlock = rng.chance(35);
    let use_choose = rng.chance(60);
    let violate_range = rng.chance(20);
    let cap_hi = if violate_range { n + 1 } else { n };

    let mut s = String::new();
    let _ = writeln!(s, "const N: Nat;");
    let _ = writeln!(s, "type Elem = 0..N;");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    bag: Set<Elem>,");
    let _ = writeln!(s, "    picked: Set<Elem>,");
    let _ = writeln!(s, "    score: 0..={n},");
    let _ = writeln!(s, "    count: Nat,");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "fn sum_bounds(s: Set<Elem>) -> Int {{");
    let _ = writeln!(s, "    if s.len() == 0 {{ 0 }} else {{ s.min() + s.max() }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ bag: 0..N, picked: {{}}, score: 0, count: 0 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action take_elem(self) -> State {{");
    let _ = writeln!(s, "        require self.bag.len() > 0;");
    let _ = writeln!(s, "        require self.count < {limit};");
    if use_choose {
        let _ = writeln!(s, "        let x = choose e in self.bag {{ e >= 0 }};");
    } else {
        let _ = writeln!(s, "        let x = one_of(self.bag);");
    }
    let _ = writeln!(
        s,
        "        let next_score = if self.score < {cap_hi} {{ self.score + 1 }} else {{ self.score }};"
    );
    let _ = writeln!(
        s,
        "        Self {{ ..self, bag: self.bag - {{x}}, picked: self.picked | {{x}}, score: next_score, count: self.count + 1 }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action swap_even(self) -> State {{");
    let _ = writeln!(s, "        let evens = {{ x for x in self.picked if x % 2 == 0 }};");
    let _ = writeln!(s, "        require evens.len() > 0;");
    let _ = writeln!(s, "        let x = one_of(evens);");
    let _ = writeln!(
        s,
        "        Self {{ ..self, bag: self.bag | {{x}}, picked: self.picked - {{x}} }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.take_elem(), self.swap_even() }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn partition_ok(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        (self.bag & self.picked) == {{}} && (self.bag | self.picked) == (0..N)"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn bounds_ok(self) -> Bool {{");
    let _ = writeln!(s, "        sum_bounds(self.picked) <= 2 * N && self.count <= {limit}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    const N = {n};");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::partition_ok, State::bounds_ok];");
    let _ = writeln!(s, "    deadlock = {deadlock};");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 2: Sequences, tuples, `Option<T>`, `match`, `require let`, and tail-call helper actions.
fn synth_seq_option_match(rng: &mut Rng) -> String {
    let cap = rng.range(2, 4);
    let max_item = rng.range(2, 3);
    let deadlock = rng.chance(30);
    let inv_bug = rng.chance(25);
    let check_cap = if inv_bug { cap - 1 } else { cap };

    let mut s = String::new();
    let _ = writeln!(s, "type Msg = | Ping(0..={max_item}) | Pong((0..={max_item}, Bool))");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    q: Seq<Msg>,");
    let _ = writeln!(s, "    last: Option<Int>,");
    let _ = writeln!(s, "    acked: 0..={cap},");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "fn msg_val(m: Msg) -> Int {{");
    let _ = writeln!(s, "    match m {{");
    let _ = writeln!(s, "        Ping(v) => v,");
    let _ = writeln!(s, "        Pong((v, ok)) => if ok {{ v }} else {{ 0 }},");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ q: [], last: None, acked: 0 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action enq_ping(self, v: 0..={max_item}) -> State {{");
    let _ = writeln!(s, "        require self.q.len() < {cap};");
    let _ = writeln!(s, "        Self {{ ..self, q: self.q.push(Ping(v)) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action enq_pong(self, v: 0..={max_item}) -> State {{");
    let _ = writeln!(s, "        require self.q.len() < {cap};");
    let _ = writeln!(s, "        Self {{ ..self, q: self.q.push(Pong((v, v % 2 == 0))) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action deliver(self) -> State {{");
    let _ = writeln!(s, "        require self.q.len() > 0;");
    let _ = writeln!(s, "        let h = self.q.head();");
    let _ = writeln!(s, "        let v = msg_val(h);");
    let _ = writeln!(
        s,
        "        let next_ack = if self.acked < {cap} {{ self.acked + 1 }} else {{ self.acked }};"
    );
    let _ =
        writeln!(s, "        Self {{ ..self, q: self.q.tail(), last: Some(v), acked: next_ack }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action clear_last(self) -> State {{");
    let _ = writeln!(s, "        require let Some(v) = self.last;");
    let _ = writeln!(s, "        require v >= 0;");
    let _ = writeln!(s, "        Self {{ ..self, last: None }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action send_any(self) -> State {{");
    let _ = writeln!(s, "        any v: 0..={max_item} {{ self.enq_ping(v), self.enq_pong(v) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.send_any(), self.deliver(), self.clear_last() }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn queue_bounded(self) -> Bool {{");
    let _ = writeln!(s, "        self.q.len() <= {check_cap}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn last_in_range(self) -> Bool {{");
    let _ = writeln!(s, "        match self.last {{");
    let _ = writeln!(s, "            None => true,");
    let _ = writeln!(s, "            Some(v) => v >= 0 && v <= {max_item},");
    let _ = writeln!(s, "        }}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::queue_bounded, State::last_in_range];");
    let _ = writeln!(s, "    deadlock = {deadlock};");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 3: Fixed-width integers (`u8`, `i8`), wrapping/saturating/bitwise ops (JIT vs VM!).
fn synth_bitvec_arithmetic(rng: &mut Rng) -> String {
    let step_u8 = rng.range(1, 5);
    let mask = rng.range(7, 31);
    let init_u8 = rng.range(0, 7);
    let max_steps = rng.range(3, 6);
    let fail_inv = rng.chance(25);
    let bound = if fail_inv { mask - 1 } else { mask };

    let mut s = String::new();
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    acc: u8,");
    let _ = writeln!(s, "    signed: i8,");
    let _ = writeln!(s, "    steps: 0..={max_steps},");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ acc: {init_u8}u8, signed: 0i8, steps: 0 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action add_wrap(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ = writeln!(s, "        let next_acc = self.acc.wrapping_add({step_u8}u8) & {mask}u8;");
    let _ = writeln!(s, "        Self {{ ..self, acc: next_acc, steps: self.steps + 1 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action sub_sat(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ = writeln!(s, "        let next_acc = self.acc.saturating_sub(1u8);");
    let _ = writeln!(s, "        let next_signed = self.signed.wrapping_sub(1i8);");
    let _ = writeln!(
        s,
        "        Self {{ ..self, acc: next_acc, signed: next_signed, steps: self.steps + 1 }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action xor_shift(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ = writeln!(
        s,
        "        let next_acc = ((self.acc ^ {step_u8}u8) | (self.acc >> 1u8)) & {mask}u8;"
    );
    let _ = writeln!(s, "        Self {{ ..self, acc: next_acc, steps: self.steps + 1 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.add_wrap(), self.sub_sat(), self.xor_shift() }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn acc_masked(self) -> Bool {{");
    let _ = writeln!(s, "        self.acc.to_int() <= {bound}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::acc_masked];");
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 4: Temporal liveness (`eventually`, `leads_to`, `weakly_fair`) and branching (`possibly`).
fn synth_liveness_branching(rng: &mut Rng) -> String {
    let target = rng.range(2, 4);
    let use_fairness = rng.chance(60);
    let use_branching = rng.chance(40);
    let allow_retry = rng.chance(50);

    let mut s = String::new();
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    pos: 0..={target},");
    let _ = writeln!(s, "    stalled: Bool,");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ pos: 0, stalled: false }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action advance(self) -> State {{");
    let _ = writeln!(s, "        require !self.stalled && self.pos < {target};");
    let _ = writeln!(s, "        Self {{ ..self, pos: self.pos + 1 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action toggle_stall(self) -> State {{");
    let _ = writeln!(s, "        require self.pos < {target};");
    let _ = writeln!(s, "        Self {{ ..self, stalled: !self.stalled }}");
    let _ = writeln!(s, "    }}");

    if allow_retry {
        let _ = writeln!(s, "    action restart(self) -> State {{");
        let _ = writeln!(s, "        require self.pos == {target};");
        let _ = writeln!(s, "        Self {{ pos: 0, stalled: false }}");
        let _ = writeln!(s, "    }}");
    }

    let _ = writeln!(s, "    action next(self) -> State {{");
    if allow_retry {
        let _ =
            writeln!(s, "        any {{ self.advance(), self.toggle_stall(), self.restart() }}");
    } else {
        let _ = writeln!(s, "        any {{ self.advance(), self.toggle_stall() }}");
    }
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn reaches_target() -> Temporal {{");
    if use_branching {
        let _ = writeln!(s, "        always(possibly(fn(s: State) {{ s.pos == {target} }}))");
    } else {
        let _ = writeln!(s, "        eventually(fn(s: State) {{ s.pos == {target} }})");
    }
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    properties = [State::reaches_target];");
    if use_fairness && !use_branching {
        let _ = writeln!(
            s,
            "    fairness = [weakly_fair(fn(s: State) {{ s.advance() }}), weakly_fair(fn(s: State) {{ s.toggle_stall() }})];"
        );
    }
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 5: COI dead fields, `#ghost` fields, recursive pure `fn`, optional `view`, and
/// `constraints`.
fn synth_coi_ghost_recursive(rng: &mut Rng) -> String {
    let max_n = rng.range(3, 5);
    let use_view = rng.chance(35);
    let use_constraint = rng.chance(50);
    let fn_name = *rng.pick(&["tri", "sum_down", "accum_fn", "z_helper"]);

    let mut s = String::new();
    let _ = writeln!(s, "fn {fn_name}(k: Int) -> Int {{");
    let _ = writeln!(s, "    if k <= 0 {{ 0 }} else {{ k + {fn_name}(k - 1) }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    n: 0..={max_n},");
    let _ = writeln!(s, "    acc: Int,");
    let _ = writeln!(s, "    dead_a: 0..={max_n},");
    let _ = writeln!(s, "    #history: Seq<Int>,");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ n: 0, acc: 0, dead_a: 0, #history: [] }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action inc(self) -> State {{");
    let _ = writeln!(s, "        require self.n < {max_n};");
    let _ = writeln!(s, "        let nn = self.n + 1;");
    let _ = writeln!(
        s,
        "        Self {{ ..self, n: nn, acc: self.acc + nn, dead_a: nn, #history: self.#history.push(nn) }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action bump_dead(self) -> State {{");
    let _ = writeln!(s, "        require self.dead_a < {max_n};");
    let _ = writeln!(s, "        Self {{ ..self, dead_a: self.dead_a + 1 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.inc(), self.bump_dead() }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn matches_closed_form(self) -> Bool {{");
    let _ = writeln!(s, "        self.acc == {fn_name}(self.n) && self.#history.len() == self.n");
    let _ = writeln!(s, "    }}");

    if use_constraint {
        let _ = writeln!(s, "    fn cap(self) -> Bool {{ self.n <= {max_n} }}");
    }
    if use_view {
        let _ = writeln!(s, "    fn projected(self) -> (Int, Int) {{ (self.n, self.acc) }}");
    }
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::matches_closed_form];");
    if use_constraint {
        let _ = writeln!(s, "    constraints = [State::cap];");
    }
    if use_view {
        let _ = writeln!(s, "    view = State::projected;");
    }
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Structural source-level mutator for corpus `.spock` files.
fn mutate_spec(source: &str, rng: &mut Rng) -> String {
    let mut lines: Vec<String> = source.lines().map(str::to_owned).collect();
    let num_mutations = rng.range(1, 3) as usize;

    for _ in 0..num_mutations {
        match rng.usize(5) {
            // 0: Toggle deadlock = true <-> false
            0 => {
                for line in &mut lines {
                    if line.contains("deadlock = false;") {
                        *line = line.replace("deadlock = false;", "deadlock = true;");
                        break;
                    } else if line.contains("deadlock = true;") {
                        *line = line.replace("deadlock = true;", "deadlock = false;");
                        break;
                    }
                }
            }
            // 1: Drop one `require` line to induce a genuine bug and stress trace parity
            1 => {
                let req_indices: Vec<usize> = lines
                    .iter()
                    .enumerate()
                    .filter_map(|(i, l)| {
                        let t = l.trim();
                        if t.starts_with("require ") && !t.starts_with("require let ") {
                            Some(i)
                        } else {
                            None
                        }
                    })
                    .collect();
                if !req_indices.is_empty() {
                    let idx = *rng.pick(&req_indices);
                    lines[idx] = format!("// fuzz-dropped: {}", lines[idx]);
                }
            }
            // 2: Flip a comparison operator (`<=` <-> `<`, `==` <-> `!=`)
            2 => {
                let pairs = [("<=", "<"), (">=", ">"), ("==", "!=")];
                let (from, to) = *rng.pick(&pairs);
                let cand: Vec<usize> = lines
                    .iter()
                    .enumerate()
                    .filter_map(|(i, l)| {
                        if l.contains(from) && !l.trim().starts_with("//") && !l.contains("==>") {
                            Some(i)
                        } else {
                            None
                        }
                    })
                    .collect();
                if !cand.is_empty() {
                    let idx = *rng.pick(&cand);
                    lines[idx] = lines[idx].replacen(from, to, 1);
                }
            }
            // 3: Remove `symmetry = [...]` line (tests symmetry vs non-symmetry invariants)
            3 => {
                for line in &mut lines {
                    if line.trim().starts_with("symmetry =") {
                        *line = format!("// fuzz-dropped: {line}");
                        break;
                    }
                }
            }
            // 4: Perturb a small `const X = N;` integer literal down by 1 (keeps state space fast)
            _ => {
                for line in &mut lines {
                    let t = line.trim();
                    if t.starts_with("const ")
                        && let Some(eq) = line.find('=')
                        && let Some(semi) = line[eq..].find(';')
                    {
                        let val_str = line[eq + 1..eq + semi].trim();
                        if let Ok(n) = val_str.parse::<i64>()
                            && n >= 2
                        {
                            let new_n = n - 1;
                            *line = format!("{} {new_n}{}", &line[..=eq], &line[eq + semi..]);
                            break;
                        }
                    }
                }
            }
        }
    }

    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_synthesized_archetypes_parse_lower_and_agree_across_engines() {
        let args = FuzzArgs {
            paths: Vec::new(),
            seed: 42,
            count: 12,
            seconds: 0,
            max_distinct: 1_000,
            workers: 2,
            no_vm: false,
            no_workers: false,
            no_reduce: false,
            gpu: false,
            smt: false,
            smt_depth: 4,
            solver: SolverArg::Z3,
            out: None,
            fail_fast: true,
            no_shrink: true,
            no_sweep: false,
            json: false,
            quiet: true,
        };
        let mut rng = Rng::new(42);
        let mut summary = FuzzSummary::default();
        for archetype in 0..6 {
            for _ in 0..2 {
                let src = synthesize_spec(archetype, &mut rng);
                let parsed = spock_syntax::parse(&src).unwrap_or_else(|e| {
                    panic!("archetype {archetype} failed to parse:\n{src}\n{e:?}")
                });
                let prog = spock_types::lower(&parsed, "<unit-fuzz>.spock", Some("m"))
                    .unwrap_or_else(|e| {
                        panic!("archetype {archetype} failed to lower:\n{src}\n{e:?}")
                    });
                if let Some(bug) = check_program_differentially(&prog, &args, &mut summary) {
                    panic!(
                        "archetype {archetype} found unexpected disagreement: {:?}\nspec:\n{src}",
                        bug
                    );
                }
            }
        }
        assert_eq!(summary.vm_checks, 12);
        assert_eq!(summary.worker_checks, 12);
        assert_eq!(summary.reduce_checks, 12);
    }

    #[test]
    fn mutate_spec_produces_changed_specs() {
        let base = "const MAX = 3;\nstruct S { x: 0..=3 }\nimpl S {\n  action init() -> S { S { x: 0 } }\n  action inc(self) -> S { require self.x < MAX; Self { x: self.x + 1 } }\n  action next(self) -> S { self.inc() }\n}\nmodel m { init = S::init; next = S::next; deadlock = false; }\n";
        let mut rng = Rng::new(99);
        let mut saw_change = false;
        for _ in 0..10 {
            let m = mutate_spec(base, &mut rng);
            if m != base {
                saw_change = true;
                break;
            }
        }
        assert!(saw_change, "mutate_spec should alter at least one spec in 10 attempts");
    }

    #[test]
    fn compare_oracles_catch_disagreements_and_allow_sound_reductions() {
        let mk_ok = |distinct: u64, depth: u32| Report {
            outcome: Outcome::Ok,
            distinct,
            generated: distinct * 2,
            depth,
            elapsed: Duration::from_millis(1),
            unchecked: Vec::new(),
            witnesses: Vec::new(),
            distinct_by_depth: Vec::new(),
        };
        assert!(compare_strict(&mk_ok(10, 3), &mk_ok(10, 3), true).is_none());
        assert!(compare_strict(&mk_ok(10, 3), &mk_ok(11, 3), true).is_some());
        assert!(compare_strict(&mk_ok(10, 3), &mk_ok(10, 4), true).is_some());
        // Reduced exploring fewer states is sound; exploring MORE states is a bug.
        assert!(compare_exact_vs_reduced(&mk_ok(20, 4), &mk_ok(12, 4)).is_none());
        assert!(compare_exact_vs_reduced(&mk_ok(20, 4), &mk_ok(21, 4)).is_some());
    }
}
