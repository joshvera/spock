//! The `spock` command. `check` (also bare `spock`) and `prove` run the same model suite
//! (RFD0021): recursive `./spec` discovery or explicit paths, selection, one worker budget,
//! and typed expectation assessment. `--ignore-expect` gives raw actual-outcome exits.
//! `--json` keeps each engine's actual report as JSON lines. `trace` never grades
//! conformance by model expectations.

mod arms;
mod cases;
mod cloud_cmd;
mod cloud_node;
mod config;
mod cover_walks;
mod daemon_cmd;
mod dst_wasm;
mod fmt_cmd;
mod fuzz;
mod generate;
mod init_cmd;
mod inputs;
mod lint_cmd;
mod mcp_cmd;
mod migrate_cmd;
mod proof_progress;
mod prove;
mod reach_cmd;
mod source;
mod specs;
mod suite;
mod test_cmd;
mod trace;
mod types_cmd;
mod types_rust;
mod ui;
mod upgrade_cmd;
mod w60;
mod walk_cmd;
mod x_cmd;

use std::{path::PathBuf, process::ExitCode};

use clap::Parser as _;
use spock_engine::{Options, Outcome};
use spock_ir::Program;
use spock_report::{Sources, json};
use spock_syntax::Span;

/// The exit code for an error in the spec, as TLC's.
const SPEC_ERROR: u8 = 150;

/// spock's skill for coding agents, which `spock skill` prints.
const SKILL: &str = include_str!("../SKILL.md");

/// 🖖 Spock: a modern, statically typed, natively compiled model checking and proof language.
///
/// With no subcommand, runs `spock check` with the same arguments: every model under `./spec`,
/// or the paths and options passed directly, as `spock`, `spock specs/`, or `spock --filter foo`.
#[derive(clap::Parser)]
#[command(
    name = "spock",
    version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("SPOCK_COMMIT"), ")"),
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    check: CheckArgs,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Create a commented spock.toml without replacing an existing file.
    Init(init_cmd::Args),
    /// Check every selected model against its expectation; defaults to recursive ./spec.
    ///
    /// Runs compiled explicit-state search by default (with automatic COI + POR reductions;
    /// pass --exact for 1:1 unreduced state counts, --gpu for Metal/CUDA acceleration, or
    /// --symbolic for bounded SMT checking). Abstract models are proved automatically.
    Check(CheckArgs),
    /// Prove every selected model by induction via SMT; defaults to recursive ./spec.
    ///
    /// Reports obligations, counterexamples-to-induction (CTIs), and assesses each model's
    /// expectation.
    Prove(prove::ProveArgs),
    /// Run `test name { .. }` blocks against real code (WASI DST or model-driven testing).
    ///
    /// Defaults to recursive `./spec`. Supports `mode = dst` (universal deterministic WASI P1/P2
    /// simulation built into `spock` for Rust, Go, Python, Ruby, TypeScript, BEAM, Zig, and C,
    /// plus native runtimes) and `mode = drive` (closed-loop model-driven testing over
    /// JSON stdio with automatic ddmin counterexample shrinking).
    Test(test_cmd::TestArgs),
    /// Validate or generate implementation traces against a `.spock` model.
    ///
    /// Pass `spock trace <spec> <trace>` (or `-` for stdin) to validate NDJSON traces emitted
    /// by your test suite, or `spock trace gen <spec>` to generate valid concrete traces.
    Trace(trace::TraceArgs),
    /// Find modeling bugs and state-space bloat, with concrete fixes and verification hints.
    Lint(lint_cmd::LintArgs),
    /// Migrate between TLA+ (.tla + .cfg), Quint (.qnt), and statically typed `.spock`.
    ///
    /// Converts `.tla`/`.qnt` -> `.spock` with static type inference and optimizations, or
    /// exports `.spock` -> TLA+ (`--to tla`) / Quint (`--to quint`).
    Migrate(migrate_cmd::MigrateArgs),
    /// Format .spock files; without paths, recursively format ./spec.
    ///
    /// Use --check for CI, or - to format stdin to stdout. Invalid source is never written.
    Fmt(fmt_cmd::Args),
    /// Emit TypeScript or Rust types and test drivers for the JSON trace of a `.spock` model.
    Types(types_cmd::TypesArgs),
    /// Walk a model of a `.spock` file at random: from an initial state, at most `--steps`
    /// steps, each chosen by `--seed`: an action with a move, then one of its moves. Prints the walk
    /// as `spock check --json` prints a behavior, so its actions and arguments are a test's
    /// inputs. The same binary, spec, model and seed give the same walk.
    Walk(walk_cmd::WalkArgs),
    /// Replay a behavior's inputs in a model of a `.spock` file, then search, for each place of
    /// the replay, for a shortest behavior to a state the rest of the inputs replay from. A
    /// shrinker swaps a prefix of a long failing input for it (the model jump).
    Reach(reach_cmd::ReachArgs),
    /// Work with the case files `spock check --cover F --cases DIR` writes.
    Cases(cases::CasesArgs),
    /// Discover model-derived test opportunities; search explicitly or select one ID.
    Generate(generate::Args),
    /// Manage the local Spock daemon (warm JIT cache, file-watching pre-warmer, OOM watchdog).
    Daemon(daemon_cmd::DaemonArgs),
    /// Serve the Model Context Protocol (MCP) over stdio (22 tools, interactive model REPL, resources).
    Mcp(mcp_cmd::McpArgs),
    /// Serve the language server (LSP) on stdin/stdout for editor integration.
    Lsp,
    /// Print Spock's SKILL.md guide for coding agents.
    ///
    /// Install: mkdir -p ~/.agents/skills/spock && spock skill > ~/.agents/skills/spock/SKILL.md
    Skill,
    /// Developer and diagnostic utilities (IR inspection, TS trace types, SMT dumps, host memory).
    #[command(hide = true)]
    X(x_cmd::XArgs),
    /// Connect to and manage a remote `spock cloud` deployment.
    #[command(hide = true)]
    Cloud(cloud_cmd::CloudArgs),
    /// Upgrade `spock` to the latest GitHub Release (verifies SHA-256 checksums).
    Upgrade(upgrade_cmd::UpgradeArgs),
}

/// What `spock check --cover` covers.
#[derive(clap::ValueEnum, Clone, Copy)]
enum Cover {
    /// Each guard of each action of `next` (`require`s, a conjunction's parts apart): a
    /// state where that guard alone disables an input (RFD0016). Unproven: the testbed eval
    /// (3c and its addendum) had too few targets to show its witnesses find bugs sooner than
    /// walks.
    Guards,
    /// Each plausible wrong version of what an action of `next` writes (a bound off by one,
    /// max for min, a condition or update left out): a state where the action takes an input
    /// and the wrong version would write something else (RFD0016). The testbed eval's
    /// addendum found its witnesses find bugs sooner than walks; which wrong versions matter,
    /// one operator at a time, is unproven.
    Writes,
}

#[derive(clap::Args)]
struct CheckArgs {
    #[command(flatten)]
    suite: suite::SuiteArgs,
    #[command(flatten)]
    config: config::Args,
    #[command(flatten)]
    cloud: cloud_cmd::CloudTargetArgs,
    /// Stop with an error once N distinct states are found.
    #[arg(long, value_name = "N")]
    max_distinct: Option<u64>,
    /// Stop each explicit CPU search after SECS, polled during initialization and BFS.
    /// Timed checks bypass the result cache. This is not a process or solver deadline.
    #[arg(long, value_name = "SECS", conflicts_with = "symbolic")]
    max_seconds: Option<u64>,
    /// Stop cleanly with "Out of available memory" if memory exceeds SIZE (e.g. `16G`, `4096M`,
    /// `75%`; host available-RAM safety reserve is always enforced).
    #[arg(long, value_name = "SIZE")]
    max_memory: Option<String>,
    /// Run GPU-accelerated bit-packed model checking when eligible, falling back to CPU.
    #[arg(long, conflicts_with_all = ["symbolic", "no_gpu"])]
    gpu: bool,
    /// Use CPU checking even when spock.toml requests GPU acceleration.
    #[arg(long)]
    no_gpu: bool,
    /// Disable automatic COI + POR reductions for exact unreduced BFS counts (1:1 with TLC).
    #[arg(long, conflicts_with = "symbolic")]
    exact: bool,
    /// Run bounded symbolic model checking via SMT instead of explicit-state search.
    #[arg(long)]
    symbolic: bool,
    /// Maximum step depth for `--symbolic`.
    #[arg(long, value_name = "N", default_value_t = 10)]
    depth: usize,
    /// SMT solver for `--symbolic` (`native`, `z3`, or `cvc5`).
    #[arg(long, value_enum, default_value_t = prove::SolverArg::Native)]
    solver: prove::SolverArg,
    /// Per-query solver timeout in seconds for `--symbolic`.
    #[arg(long, value_name = "SECS", default_value_t = 30, requires = "symbolic")]
    timeout: u64,
    /// Print the SMT-LIB2 transcript when running `--symbolic`.
    #[arg(long, hide = true)]
    dump_smt: bool,
    /// Disable Cone-of-Influence dead-field projection.
    #[arg(long, hide = true, conflicts_with = "symbolic")]
    no_coi: bool,
    /// Disable BFS Ample-Set Partial-Order Reduction.
    #[arg(long, hide = true, conflicts_with = "symbolic")]
    no_por: bool,
    /// Enable type-driven automatic symmetry reduction for provably equivariant atom types.
    #[arg(long, conflicts_with = "symbolic", conflicts_with = "exact")]
    auto_symmetry: bool,
    /// After a check that passes, find a shortest behavior to each goal of the families
    /// listed, inputs for implementation tests (RFD0016), and list the actions no reachable
    /// state takes. Runs on the CPU engine, without the cache. Under a symmetry each witness
    /// is a real behavior; under constraints, what isn't reached is unreachable within them,
    /// not unreachable. A comma-separated list (`--cover guards,writes`) finds every family's
    /// goals in one search. (Action goals, `--cover actions`, left the trunk on Dec 8: branch
    /// `exp/actions`.)
    #[arg(
        long,
        value_enum,
        value_name = "WHAT",
        value_delimiter = ',',
        conflicts_with_all = ["symbolic", "gpu"]
    )]
    cover: Vec<Cover>,
    /// With `--cover`, write each reached goal's case to DIR as `<goal id>.json`: its
    /// inputs, each expected taken or refused, for implementation tests; and the manifest
    /// `goals.json`, every goal with its status and case. A case already there is never
    /// replaced: a run that gives its goal different inputs keeps it and exits 21. A run the
    /// budget stopped writes what it reached; a larger budget adds the rest. `spock cases
    /// check DIR` re-checks the cases against the spec.
    #[arg(long, value_name = "DIR", requires = "cover")]
    cases: Option<std::path::PathBuf>,
    /// With `--cover`, search the goals by one random walk with this seed instead of the
    /// state space: a goal is reached when the walk passes a state where it holds. Nothing
    /// is complete, so a goal the walk misses is `budget_exhausted`. Goal ids are the
    /// search's. Measures how often walks reach what covers aim at (eval 3c's reach gate).
    /// The JSON report adds `walk`: what each step was offered and took.
    #[arg(long, value_name = "SEED", requires = "cover", group = "walks")]
    walk_seed: Option<u64>,
    /// `--walk-seed` for many seeds in one run, `A..B` (B left out) or `A..=B`: the goals
    /// are generated and compiled once, then each walk is taken. Prints one JSON line per
    /// seed, in order, each the report `--walk-seed` gives for that seed alone (`seconds`
    /// aside: a walk's own time, the first's with the goals' generation). Needs `--json`.
    #[arg(
        long,
        value_name = "A..B",
        value_parser = cover_walks::parse_seeds,
        requires_all = ["cover", "json"],
        group = "walks",
        conflicts_with = "cases"
    )]
    walk_seeds: Option<cover_walks::Seeds>,
    /// As `--walk-seeds`, with each walk read from FILE (`-` for stdin), one JSON object a
    /// line: `{"seed": S, "steps": N, "weights": {"ACTION": N}}`, where `steps` and `weights`
    /// default to `--walk-steps` and `--walk-weight`. For walks with weights of their own.
    #[arg(
        long,
        value_name = "FILE",
        requires_all = ["cover", "json"],
        group = "walks",
        conflicts_with = "cases"
    )]
    walk_plans: Option<PathBuf>,
    /// With `--walk-seeds` or `--walk-plans`, print each walk's line without witnesses:
    /// `{"seed", "outcome", "reached": [goal ids], "walk"}`, `reached` being the ids of the
    /// goals the full report gives as reached (an action's when the walk takes it), in its
    /// order. Its lines are about a hundredth the size of the full report's.
    #[arg(long, requires = "walks")]
    walk_brief: bool,
    /// The walk's most steps, with `--walk-seed`.
    #[arg(long, value_name = "N", default_value_t = 60, requires = "walks")]
    walk_steps: u32,
    /// The walk's action weights, `ACTION=N`, with `--walk-seed` (as `spock walk --weight`).
    #[arg(long = "walk-weight", value_name = "ACTION=N", requires = "walks")]
    walk_weights: Vec<String>,
    /// Also report each arm of the model's decisions (an `if` that isn't a `require`, a
    /// `match`, in actions and in the functions they call) and whether a reachable state's
    /// step takes it. Runs without the cache. A report of reach, not a test goal.
    #[arg(long, conflicts_with_all = ["cover", "symbolic", "gpu"])]
    arms: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Init(args)) => init_cmd::run(args),
        Some(Command::Check(args)) => check(args),
        Some(Command::Prove(args)) => prove::run(args),
        Some(Command::Test(args)) => test_cmd::run(args),
        Some(Command::Trace(args)) => trace::run(args),
        Some(Command::Types(args)) => types_cmd::run(args),
        Some(Command::Walk(args)) => walk_cmd::run(args),
        Some(Command::Reach(args)) => reach_cmd::run(args),
        Some(Command::Cases(args)) => cases::run(args),
        Some(Command::Generate(args)) => generate::run(args),
        Some(Command::Lint(args)) => lint_cmd::run(args),
        Some(Command::Migrate(args)) => migrate_cmd::run(args),
        Some(Command::Fmt(args)) => fmt_cmd::run(args),
        Some(Command::Daemon(args)) => daemon_cmd::run(args),
        Some(Command::Mcp(args)) => mcp_cmd::run(args),
        Some(Command::Lsp) => spock_lsp::serve_stdio(),
        Some(Command::Skill) => {
            print!("{SKILL}");
            ExitCode::SUCCESS
        }
        Some(Command::X(args)) => x_cmd::run(args),
        Some(Command::Cloud(args)) => cloud_cmd::run(args),
        Some(Command::Upgrade(args)) => upgrade_cmd::run(args),
        None => check(cli.check),
    }
}

/// A spec that didn't load: what to print for people, and the first error, for a report.
struct NotLoaded {
    /// Every error, rendered.
    text: String,
    message: String,
    location: Option<json::Location>,
}

/// The spec at `spec`, and its `model` (or its only model) as a program, with the root
/// inferred from `spec` (RFD0020).
fn load(spec: &str, model: Option<&str>) -> Result<(String, Program), NotLoaded> {
    load_with(spec, model, None, spock_types::Constants::Bound, in_color(&std::io::stderr()))
}

/// Single-model tools use the same fixed import-root policy as suites (RFD0020).
fn load_with_root(
    spec: &str,
    model: Option<&str>,
    root: Option<&std::path::Path>,
    color: bool,
) -> Result<(String, Program), NotLoaded> {
    load_with(spec, model, root, spock_types::Constants::Bound, color)
}

/// Prints a loaded model's warnings (a `symmetry` the code may break) to stderr.
fn print_warnings(warnings: &[spock_types::Warning], spec: &str, source: &str) {
    let color = in_color(&std::io::stderr());
    for warning in warnings {
        let one = std::slice::from_ref(&warning.diagnostic);
        eprint!("{}", spock_report::diagnostics(one, spec, source, color));
    }
}

/// The `warnings` of a JSON report (F0008, `warnings` in the checker's JSON): what the model
/// may get wrong without failing to load, such as a `choose` that may break its symmetry.
/// The answer beside them may be wrong because of them; the exit code doesn't change.
fn warnings_json(spec: &str, source: &str, warnings: &[spock_types::Warning]) -> serde_json::Value {
    warnings
        .iter()
        .map(|w| {
            let d = &w.diagnostic;
            let at = match &d.file {
                Some(path) if path != spec => {
                    location(path, &std::fs::read_to_string(path).unwrap_or_default(), d.span)
                }
                _ => location(spec, source, d.span),
            };
            serde_json::json!({
                "code": w.code,
                "message": d.message,
                "location": at,
                "fix": w.fix,
                "verify": w.verify,
            })
        })
        .collect()
}

fn load_with(
    spec: &str,
    model: Option<&str>,
    root: Option<&std::path::Path>,
    constants: spock_types::Constants,
    color: bool,
) -> Result<(String, Program), NotLoaded> {
    let source = std::fs::read_to_string(spec).map_err(|err| NotLoaded {
        text: format!("{spec}: {err}\n"),
        message: err.to_string(),
        location: None,
    })?;
    let root = match root {
        Some(dir) => spock_types::SourceRoot::new(dir),
        None => spock_types::SourceRoot::infer_on_disk(spec).map_err(|error| NotLoaded {
            text: format!("{spec}: {error}\n"),
            message: error.to_string(),
            location: None,
        })?,
    };
    let loaded = spock_types::load_entry(
        spock_types::Entry { path: spec, source: &source, root: &root, files: &spock_report::Disk },
        model,
        constants,
    );
    let diagnostics = match loaded {
        Ok(loaded) => {
            print_warnings(&loaded.warnings, spec, &source);
            return Ok((source, loaded.program));
        }
        Err(diagnostics) => diagnostics,
    };
    let text = spock_report::diagnostics(&diagnostics, spec, &source, color);
    // A report has one outcome, the first error; the text has every one.
    let Some(first) = diagnostics.first() else {
        return Err(NotLoaded {
            text: format!("{spec}: model loading failed without a diagnostic\n"),
            message: "model loading failed without a diagnostic".to_owned(),
            location: None,
        });
    };
    let location = Some(match &first.file {
        Some(path) if path != spec => {
            location(path, &std::fs::read_to_string(path).unwrap_or_default(), first.span)
        }
        _ => location(spec, &source, first.span),
    });
    Err(NotLoaded { text, message: first.message.clone(), location })
}

fn check(args: CheckArgs) -> ExitCode {
    let defaults = match config::load(&args.config) {
        Ok(defaults) => defaults,
        Err(error) => {
            if args.suite.json {
                eprintln!("{}", json_stderr_error(&error.to_string()));
            } else {
                eprintln!("error: {error}");
            }
            return ExitCode::from(SPEC_ERROR);
        }
    };
    let max_memory_bytes = match args.max_memory.as_deref() {
        Some(raw) => match spock_engine::memory::parse_size(raw) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                if args.suite.json {
                    eprintln!("{}", json_stderr_error(&error));
                } else {
                    eprintln!("error: invalid --max-memory: {error}");
                }
                return ExitCode::from(SPEC_ERROR);
            }
        },
        None => None,
    };

    if !args.cover.is_empty() || args.arms {
        let max_distinct = args.max_distinct.or(defaults.max_distinct);
        let max_duration = args.max_seconds.map(std::time::Duration::from_secs);
        return check_one(args, max_distinct, max_memory_bytes, max_duration);
    }

    match cloud_cmd::resolve_target(args.cloud) {
        Ok(cloud_cmd::Target::Cloud(cfg)) => {
            return cloud_cmd::execute_check(
                &cfg,
                &args.suite,
                cloud_cmd::CloudCheckOptions {
                    max_distinct: args.max_distinct.or(defaults.max_distinct),
                    max_memory: args.max_memory.clone(),
                    max_seconds: args.max_seconds,
                    symbolic: args.symbolic,
                    depth: args.depth,
                    solver: args.solver.as_str(),
                    timeout: args.timeout,
                    dump_smt: args.dump_smt,
                    no_coi: args.no_coi,
                    no_por: args.no_por,
                    exact: args.exact,
                    auto_symmetry: args.auto_symmetry && !args.exact,
                },
            );
        }
        Ok(cloud_cmd::Target::Local) => {}
        Err(error) => {
            if args.suite.json {
                eprintln!("{}", json_stderr_error(&error));
            } else {
                eprintln!("error: {error}");
            }
            return ExitCode::from(SPEC_ERROR);
        }
    }
    let engine = if args.symbolic {
        suite::run::Engine::Symbolic(suite::run::SymbolicSettings {
            solver: args.solver.into(),
            depth: args.depth,
            timeout: std::time::Duration::from_secs(args.timeout),
            dump_smt: args.dump_smt,
        })
    } else {
        suite::run::Engine::Explicit {
            gpu: defaults.gpu(args.gpu, args.no_gpu, args.symbolic),
            prefer_cpu_for_tiny: !args.gpu,
            max_distinct: args.max_distinct.or(defaults.max_distinct),
            max_memory_bytes,
            max_duration: args.max_seconds.map(std::time::Duration::from_secs),
            coi: !args.no_coi && !args.exact,
            por: !args.no_por && !args.exact,
            auto_symmetry: args.auto_symmetry && !args.exact,
            proof: suite::run::ProofSettings::default(),
        }
    };
    suite::execute(args.suite, engine, suite::CommandKind::Check)
}

/// `spock check --cover` and `--arms`: one model of one file, with raw exit codes. These
/// modes report coverage, not an answer to grade against `expect` (RFD0021 suites don't run
/// them).
fn check_one(
    args: CheckArgs,
    max_distinct: Option<u64>,
    max_memory_bytes: Option<u64>,
    max_duration: Option<std::time::Duration>,
) -> ExitCode {
    let suite = args.suite;
    let [spec] = suite.paths.as_slice() else {
        eprintln!("spock check: --cover and --arms check one .spock file");
        return ExitCode::from(SPEC_ERROR);
    };
    let Some(spec) = spec.to_str() else {
        eprintln!("spock check: the path isn't UTF-8");
        return ExitCode::from(SPEC_ERROR);
    };
    let defaults = Options::default();
    let options = Options {
        workers: suite.workers.map_or(defaults.workers, |n| n as usize),
        progress: true,
        max_distinct,
        max_memory_bytes,
        max_duration,
        ..defaults
    };
    let loaded = load_with(
        spec,
        suite.model.as_deref(),
        suite.root.as_deref(),
        spock_types::Constants::Bound,
        in_color(&std::io::stderr()),
    );
    let (source, program) = match loaded {
        Ok(loaded) => loaded,
        Err(not) => {
            if suite.json {
                let json =
                    json::spec_error(spec, suite.model.as_deref(), &not.message, not.location);
                println!("{json}");
            }
            eprint!("{}", not.text);
            return ExitCode::from(SPEC_ERROR);
        }
    };
    if !args.cover.is_empty() {
        let cases = args.cases.as_deref();
        if args.walk_brief && args.walk_seed.is_some() {
            eprintln!("spock check: --walk-brief is for --walk-seeds and --walk-plans");
            return ExitCode::from(SPEC_ERROR);
        }
        let plan = cover_walks::Plan {
            seed: args.walk_seed,
            seeds: args.walk_seeds,
            plans: args.walk_plans,
            steps: args.walk_steps,
            weights: args.walk_weights,
        };
        let walks = match plan.walks(&program) {
            Ok(walks) => walks,
            Err(message) => {
                eprintln!("spock check: {message}");
                return ExitCode::from(SPEC_ERROR);
            }
        };
        if let Some(walks) = walks {
            let cover = families(&args.cover);
            let out = match (suite.json, args.walk_brief) {
                (_, true) => cover_walks::Out::Brief,
                (true, false) => cover_walks::Out::Json,
                (false, false) => cover_walks::Out::Text,
            };
            return cover_walks::run(spec, &source, &program, &options, &cover, &walks, out);
        }
        return check_cover(spec, &source, &program, &options, &args.cover, cases, suite.json);
    }
    check_arms(spec, &source, &program, &options, suite.json)
}

/// `spock check --arms`: the model's answer, and which arms of its decisions the search took.
fn check_arms(
    spec: &str,
    source: &str,
    program: &Program,
    options: &Options,
    json_out: bool,
) -> ExitCode {
    let (report, arms) = spock_engine::check_arms(program, options);
    let color = in_color(&std::io::stdout());
    let sources = Sources { spec, source, program, files: &spock_report::Disk, color };
    let constrained =
        !program.model.constraints.is_empty() || !program.model.step_constraints.is_empty();
    let untaken = match (&report.outcome, constrained) {
        (Outcome::Ok, false) => arms::Untaken::Unreachable,
        (Outcome::Ok, true) => arms::Untaken::UnreachableWithinConstraints,
        _ => arms::Untaken::NotReached,
    };
    let entries = arms::entries(&sources, &arms, untaken);
    if json_out {
        let location = match &report.outcome {
            Outcome::ContractViolated { span: Some(span), .. }
            | Outcome::Error { span: Some(span), .. } => span_location(&sources, *span),
            _ => None,
        };
        let mut value: serde_json::Value =
            serde_json::from_str(&json::report(spec, program, &report, location))
                .expect("a report is JSON");
        value["arms"] = entries.into();
        println!("{value}");
    } else {
        print!("{}", spock_report::check(&sources, &report));
        print!("{}", arms::text(&entries));
    }
    ExitCode::from(u8::try_from(report.outcome.exit_code()).unwrap_or(SPEC_ERROR))
}

/// `spock check --cover`: the model's answer, then every family asked for, from one search
/// of their goals together (RFD0016).
fn check_cover(
    spec: &str,
    source: &str,
    program: &Program,
    options: &Options,
    cover: &[Cover],
    cases: Option<&std::path::Path>,
    json_out: bool,
) -> ExitCode {
    use spock_engine::cover::Family;
    let families = families(cover);
    let started = std::time::Instant::now();
    let searched = spock_engine::cover::cover(program, options, &families);
    let (report, covered) = match searched {
        // The goals' search failed: report it, as a failed check, with no coverage.
        (_, Some(spock_engine::cover::Covered { failure: Some(failed), .. })) => (failed, None),
        found => found,
    };
    // Every search the coverage took, the model's own included: `seconds` is that one's.
    let cover_seconds = started.elapsed().as_secs_f64();
    let color = in_color(&std::io::stdout());
    let sources = Sources { spec, source, program, files: &spock_report::Disk, color };
    let mut value = match cover_value(&sources, &report, covered.as_ref(), cover_seconds) {
        Ok(value) => value,
        Err(message) => {
            eprintln!("error: {message}");
            return ExitCode::from(SPEC_ERROR);
        }
    };
    let mut written = None;
    if let (Some(dir), Some(c)) = (cases, &covered) {
        let names: Vec<&str> = families
            .iter()
            .map(|f| match f {
                Family::Actions => "action",
                Family::Guards => "guard",
                Family::Writes => "write",
            })
            .collect();
        match cases::write(dir, spec, &program.model.name, &names, &value["coverage"]) {
            Ok(w) => {
                // A goal the budget didn't reach has no case yet; a larger budget adds it.
                let missed = count_status(&value["coverage"], "budget_exhausted");
                eprintln!("spock: {}", w.summary(dir, missed, c.actions.depth));
                written = Some(w);
            }
            Err(message) => {
                eprintln!("error: {message}");
                return ExitCode::from(SPEC_ERROR);
            }
        }
    }
    if json_out {
        if let (Some(w), Some(dir), Some(cov)) =
            (&written, cases, value.get_mut("coverage").and_then(|c| c.as_object_mut()))
        {
            cov.insert("cases".into(), w.json(dir));
        }
        println!("{}", serde_json::to_string(&value).expect("a report is JSON"));
    } else {
        print!("{}", cover_text(&sources, &report, covered.as_ref()));
    }
    if let Some(w) = written.as_ref().filter(|w| !w.conflicts.is_empty()) {
        eprintln!(
            "error: kept {} existing case{} whose goal{} now give{} different inputs: {}",
            w.conflicts.len(),
            if w.conflicts.len() == 1 { "" } else { "s" },
            if w.conflicts.len() == 1 { "" } else { "s" },
            if w.conflicts.len() == 1 { "s" } else { "" },
            w.conflicts.join(", ")
        );
        return ExitCode::from(cases::CASE_CONFLICT);
    }
    ExitCode::from(u8::try_from(report.outcome.exit_code()).unwrap_or(SPEC_ERROR))
}

/// The families `--cover` asks for, in order, each once.
fn families(cover: &[Cover]) -> Vec<spock_engine::cover::Family> {
    use spock_engine::cover::Family;
    let mut families: Vec<Family> = cover
        .iter()
        .map(|c| match c {
            Cover::Guards => Family::Guards,
            Cover::Writes => Family::Writes,
        })
        .collect();
    families.sort();
    families.dedup();
    families
}

/// The JSON report of `spock check --cover`: the model's answer, then each family's goals,
/// with goal ids. `seconds`: every search the coverage took.
fn cover_value(
    sources: &Sources<'_>,
    report: &spock_engine::Report,
    covered: Option<&spock_engine::cover::Covered>,
    cover_seconds: f64,
) -> Result<serde_json::Value, String> {
    let (spec, program) = (sources.spec, sources.program);
    let location = || match &report.outcome {
        Outcome::ContractViolated { span: Some(span), .. }
        | Outcome::Error { span: Some(span), .. } => span_location(sources, *span),
        _ => None,
    };
    let actions = covered.map(|c| &c.actions);
    let mut value: serde_json::Value =
        serde_json::from_str(&json::coverage_report(spec, program, report, actions, location()))
            .expect("a report is JSON");
    if let (Some(c), Some(cov)) =
        (covered, value.get_mut("coverage").and_then(|c| c.as_object_mut()))
    {
        // Each family's goals, as its own report gives them.
        let family = |text: String, key: &str| -> serde_json::Value {
            let v: serde_json::Value = serde_json::from_str(&text).expect("a report is JSON");
            v["coverage"][key].clone()
        };
        if let Some(guards) = &c.guards {
            let entries: Vec<json::RequireEntry<'_>> = guards
                .iter()
                .map(|goal| json::RequireEntry {
                    goal,
                    text: require_text(sources, goal.span),
                    location: span_location(sources, goal.span),
                })
                .collect();
            let text = json::requires_report(spec, program, report, actions, &entries, None);
            cov.insert("guards".into(), family(text, "guards"));
        }
        if let Some(writes) = &c.writes {
            let entries: Vec<json::WriteEntry<'_>> = writes
                .iter()
                .map(|goal| json::WriteEntry {
                    goal,
                    text: require_text(sources, goal.span),
                    location: span_location(sources, goal.span),
                })
                .collect();
            let text = json::writes_report(spec, program, report, actions, &entries, None);
            cov.insert("writes".into(), family(text, "writes"));
        }
        cov.insert("searches".into(), c.searches.into());
        cov.insert("seconds".into(), cover_seconds.into());
        cov.insert("truncated".into(), truncated_json(program, &c.truncated));
        let unsupported: Vec<serde_json::Value> = c
            .unsupported
            .iter()
            .map(|(f, why)| serde_json::json!({"family": family_key(*f), "reason": why.as_str()}))
            .collect();
        cov.insert("unsupported".into(), unsupported.into());
    }
    if let Some(cov) = value.get_mut("coverage").filter(|c| c.is_object())
        && let Err(message) = cases::add_ids(&program.model.name, cov)
    {
        return Err(message);
    }
    Ok(value)
}

/// `spock check --cover` for a terminal.
fn cover_text(
    sources: &Sources<'_>,
    report: &spock_engine::Report,
    covered: Option<&spock_engine::cover::Covered>,
) -> String {
    use std::fmt::Write as _;
    let program = sources.program;
    let mut text = spock_report::check(sources, report);
    // A search that refused the model has nothing to say about goals.
    if let Some(c) = covered {
        text.push_str(&coverage_text(program, &c.actions));
        if let Some(guards) = &c.guards {
            text.push_str(&requires_text(sources, program, guards));
        }
        if let Some(writes) = &c.writes {
            text.push_str(&writes_text(sources, program, writes));
        }
        for t in &c.truncated {
            let _ = writeln!(text, "{}", truncated_text(program, t));
        }
        for (f, _) in &c.unsupported {
            let _ = writeln!(
                text,
                "coverage: {} unsupported under step constraints: a taken input's step \
                 isn't checked against them yet (F0005)",
                family_key(*f)
            );
        }
    }
    text
}

/// A family's key in a coverage report.
fn family_key(f: spock_engine::cover::Family) -> &'static str {
    use spock_engine::cover::Family;
    match f {
        Family::Actions => "actions",
        Family::Guards => "guards",
        Family::Writes => "writes",
    }
}

/// How many goals of every family in a coverage report have `status`, with the actions
/// the budget left unreached.
fn count_status(coverage: &serde_json::Value, status: &str) -> usize {
    let goals = ["guards", "writes"]
        .iter()
        .flat_map(|k| coverage[*k].as_array().into_iter().flatten())
        .filter(|g| g["status"] == status)
        .count();
    let actions = if status == "budget_exhausted" {
        coverage["budget_exhausted"].as_array().map_or(0, |a| a.len())
    } else {
        0
    };
    goals + actions
}

/// `--cover writes` for a terminal: each mutant, with the length of the behavior to a state
/// that tells it from the model and the input taken there.
fn writes_text(
    sources: &Sources,
    program: &Program,
    writes: &[spock_engine::writes::WriteGoal],
) -> String {
    use std::fmt::Write as _;
    let reached = writes.iter().filter(|g| g.witness.is_some()).count();
    let mut text = String::new();
    let _ = writeln!(
        text,
        "coverage: {reached} of {} wrong writes have a state that tells them apart",
        writes.len()
    );
    for goal in writes {
        let name = &program.actions[goal.action.index()].name;
        let expr = require_text(sources, goal.span).unwrap_or_default();
        let expr: String = expr.split_whitespace().collect::<Vec<_>>().join(" ");
        let expr = if expr.chars().count() > 60 {
            format!("{}...", expr.chars().take(57).collect::<String>())
        } else {
            expr
        };
        let head =
            format!("  {name} write {} ({}: {expr} -> {})", goal.index, goal.op.name(), goal.with);
        match &goal.witness {
            Some((trace, input)) => {
                let steps = trace.len().saturating_sub(1);
                let args: Vec<String> =
                    input.args.iter().map(|v| spock_report::show::value(program, v)).collect();
                let _ = writeln!(
                    text,
                    "{head}: {steps} step{}, then {name}({})",
                    if steps == 1 { "" } else { "s" },
                    args.join(", ")
                );
            }
            None if goal.complete && goal.undefined => {
                let _ = writeln!(
                    text,
                    "{head}: same as the model at these bounds where it is defined (undefined in \
                     some state)"
                );
            }
            None if goal.complete => {
                let _ = writeln!(text, "{head}: same as the model at these bounds");
            }
            None => {
                let _ = writeln!(text, "{head}: not reached within the budget");
            }
        }
    }
    text
}

/// `--cover` for a terminal: how many actions a reachable state takes, and those no
/// reachable state takes.
fn coverage_text(program: &Program, coverage: &spock_engine::Coverage) -> String {
    use std::fmt::Write as _;
    let name = |id: spock_ir::ActionId| program.actions[id.index()].name.as_str();
    let mut text = String::new();
    let covered = coverage.witnesses.len();
    let total = covered + coverage.unreachable.len();
    let _ = writeln!(text, "coverage: {covered} of {total} actions have a step");
    let missed =
        spock_engine::Status::of(false, coverage.complete, coverage.constrained, coverage.depth)
            .missed("unreachable");
    for id in &coverage.unreachable {
        let _ = writeln!(text, "  {}: {missed}", name(*id));
    }
    text
}

/// `--cover guards` for a terminal: each guard, with the length of the behavior to its
/// goal and the input it refuses there.
fn requires_text(
    sources: &Sources,
    program: &Program,
    requires: &[spock_engine::requires::RequireGoal],
) -> String {
    use std::fmt::Write as _;
    let reached = requires.iter().filter(|g| g.witness.is_some()).count();
    let mut text = String::new();
    let _ = writeln!(text, "coverage: {reached} of {} guards have a goal", requires.len());
    let part = |p: Option<u32>| p.map(|p| format!(", part {p}")).unwrap_or_default();
    for goal in requires {
        let name = &program.actions[goal.action.index()].name;
        let cond = require_text(sources, goal.span).unwrap_or_default();
        match &goal.witness {
            Some((trace, probe)) => {
                let steps = trace.len().saturating_sub(1);
                let args: Vec<String> =
                    probe.args.iter().map(|v| spock_report::show::value(program, v)).collect();
                // A short-circuit witness: only the requires before this one hold there.
                let short = match goal.form {
                    spock_engine::requires::Form::ShortCircuit => " (short circuit)",
                    spock_engine::requires::Form::UniqueCause => "",
                };
                let _ = writeln!(
                    text,
                    "  {name} require {}{} ({cond}): {steps} step{}, then {name}({}){short}",
                    goal.index,
                    part(goal.part),
                    if steps == 1 { "" } else { "s" },
                    args.join(", ")
                );
            }
            None => {
                let _ = writeln!(
                    text,
                    "  {name} require {}{} ({cond}): {}{}",
                    goal.index,
                    part(goal.part),
                    spock_engine::Status::of(false, goal.complete, goal.constrained, goal.depth)
                        .missed("unreachable from next's calls"),
                    if goal.undefined { " (undefined in some state)" } else { "" }
                );
            }
        }
    }
    text
}

/// The goals a cap kept out, as `coverage.truncated` in `--json`.
fn truncated_json(
    program: &Program,
    truncated: &[spock_engine::cover::Truncated],
) -> serde_json::Value {
    use spock_engine::cover::Truncated;
    let name = |a: spock_ir::ActionId| program.actions[a.index()].name.clone();
    truncated
        .iter()
        .map(|t| match t {
            Truncated::Writes { action, cap, left_out } => serde_json::json!({
                "family": "writes", "action": name(*action), "cap": cap, "left_out": left_out,
            }),
        })
        .collect()
}

/// A line saying what a cap kept out.
fn truncated_text(program: &Program, t: &spock_engine::cover::Truncated) -> String {
    use spock_engine::cover::Truncated;
    let name = |a: spock_ir::ActionId| program.actions[a.index()].name.clone();
    match t {
        Truncated::Writes { action, cap, left_out } => format!(
            "note: {} has more wrong writes than the cap of {cap}: {left_out} more are not goals",
            name(*action)
        ),
    }
}

/// The source text of `span`.
fn require_text(sources: &Sources, span: spock_ir::Span) -> Option<String> {
    let (_, source) = sources.source(span)?;
    source.get(span.lo as usize..span.hi as usize).map(str::to_string)
}

/// Where `span` is in the spec or a file it uses, for a report.
fn span_location(sources: &Sources, span: spock_ir::Span) -> Option<json::Location> {
    let (path, source) = sources.source(span)?;
    Some(location(&path, &source, Span { lo: span.lo, hi: span.hi }))
}

/// Whether to print to `stream` in color: when it's a terminal, unless `NO_COLOR` is set.
fn in_color(stream: &impl std::io::IsTerminal) -> bool {
    stream.is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

fn location(path: &str, source: &str, span: Span) -> json::Location {
    json::Location::at(path, source, span.lo)
}

/// Structured single-line JSON records emitted on stderr when `--json` is active, so callers
/// that merge stdout and stderr (such as BEAM ports) still receive valid JSON lines.
pub(crate) fn json_stderr_error(message: &str) -> String {
    serde_json::json!({
        "version": 1,
        "kind": "error",
        "message": message,
    })
    .to_string()
}

pub(crate) fn json_stderr_note(spec: &str, model: Option<&str>, message: &str) -> String {
    serde_json::json!({
        "version": 1,
        "kind": "note",
        "spec": spec,
        "model": model,
        "message": message,
    })
    .to_string()
}

pub(crate) fn json_stderr_diagnostic(
    spec: &str,
    model: Option<&str>,
    message: &str,
    detail: &str,
) -> String {
    serde_json::json!({
        "version": 1,
        "kind": "diagnostic",
        "spec": spec,
        "model": model,
        "message": message,
        "detail": detail,
    })
    .to_string()
}
