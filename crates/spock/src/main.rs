//! The `spock` command.
//!
//! `spock check X.spock [--model NAME] [--workers N] [--max-distinct N] [--json]` checks a model
//! of a `.spock` file with the compiled engine (RFD0001, RFD0004), and prints what it found:
//! for people, or as RFD0003's JSON report. `--ir` prints the model's IR instead, for working on
//! the engine. The exit codes are TLC's: 0 when nothing is violated, 10 a false assumption, 11
//! a deadlock, 12 an invariant, 13 a property, 150 an error in the spec or while checking it.
//!
//! `spock trace X.spock RUN [--model NAME] [--json]` checks a trace of a system's run against
//! the model (RFD0008): whether some behavior of the model matches it, and if none does, the
//! first state of the trace no behavior explains, and why. It exits 0 when one matches, 14
//! when none does, and 150 for an error in the spec or the trace, or while checking it.
//!
//! `spock test [PATHS...]` checks every model in the given `.spock` files and directories in
//! parallel, comparing each outcome against its `expect` setting (default `ok`). It exits 0
//! when every model matches, 1 when any fails, and 150 when no models can be run.
//!
//! `spock skill` prints spock's skill for coding agents, `SKILL.md`: how to write, check and
//! trace specs, with when to use them.
//!
//! A check is answered from the cache when the same build checked the same model with the same
//! options before (RFD0002): the output and exit code are the same, and a line on stderr says
//! so. `--no-cache` checks without it, and `--cache-dir DIR` (or `SPOCK_CACHE_DIR`) moves
//! it from the user's cache directory.

mod prove;
mod test_cmd;
mod trace;
mod types_cmd;
mod types_rust;

use std::{path::PathBuf, process::ExitCode};

use clap::Parser as _;
use spock_check::Cache;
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
/// With no subcommand, runs `spock test` across `.spock` files in the current directory
/// (or any paths and test options passed directly, as `spock`, `spock specs/`, or
/// `spock --filter foo`).
#[derive(clap::Parser)]
#[command(name = "spock", version, args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    test: test_cmd::TestArgs,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Check a model of a `.spock` file.
    ///
    /// The exit code is TLC's: 0 when nothing is violated, 10 a false assumption, 11 a
    /// deadlock, 12 an invariant, 13 a property, 150 an error in the spec or while checking it.
    /// A check is answered from the cache when the same build checked the same model with the
    /// same options before (RFD0002). With `--symbolic`, runs bounded symbolic model checking
    /// via SMT up to `--depth` steps (RFD0009).
    Check(CheckArgs),
    /// Prove a model's invariants by induction using an external SMT solver (RFD0009).
    ///
    /// Splits initiation, consecution (per action and conjunct), safety, and step properties
    /// into independent SMT queries in parallel, decoding failures into concrete two-state
    /// counterexamples to induction. Exits 0 when proved, 10 on false or contradictory
    /// assumptions, 12 on an invariant/inductive failure, 13 on a step-property failure, 15 on
    /// unknown/timeout, and 150 on an error.
    Prove(prove::ProveArgs),
    /// Check a trace of a system's run against a model of a `.spock` file (RFD0008).
    ///
    /// The trace is JSON lines, as `spock check --json` writes a behavior's steps, or a
    /// behavior as `spock check` prints one. What a state of the trace leaves out is unknown,
    /// and so is `_` (`null` in JSON). The exit code is 0 when a behavior of the model matches
    /// the trace, 12 or 13 when one does and an invariant or a property fails on it, 14 when
    /// none does, 16 when it matches but misses a coverage gate, and 150 for an error in the
    /// spec or the trace, or while checking it.
    Trace(trace::TraceArgs),
    /// Emit TypeScript types for the JSON trace of a model of a `.spock` file.
    Types(types_cmd::TypesArgs),
    /// Check every model in `.spock` files and directories against its `expect` setting.
    ///
    /// Models run in parallel, with the cache. Without `expect = ..;`, a model expects `ok`;
    /// bug models can declare `expect = invariant(State::safe);`, `expect = property;`,
    /// `expect = deadlock;`, and so on. Exits 0 when every model matches and 1 when any fails.
    Test(test_cmd::TestArgs),
    /// Print spock's skill for coding agents: how to write, check and trace specs.
    ///
    /// It is a SKILL.md, whose name and description tell an agent when to read it. To install
    /// it: mkdir -p ~/.agents/skills/spock && spock skill > ~/.agents/skills/spock/SKILL.md
    Skill,
}

/// What `spock check --cover` covers.
#[derive(clap::ValueEnum, Clone, Copy)]
enum Cover {
    /// Every action of `next`.
    Actions,
}

#[derive(clap::Args)]
struct CheckArgs {
    /// The `.spock` file.
    spec: String,
    /// The model to check, which a file with one model needn't name.
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// Search with N threads [default: one per core].
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    workers: Option<u64>,
    /// Stop with an error once N distinct states are found.
    #[arg(long, value_name = "N")]
    max_distinct: Option<u64>,
    /// Print the report as JSON (RFD0003).
    #[arg(long)]
    json: bool,
    /// Print the model's IR instead of checking it.
    #[arg(long)]
    ir: bool,
    /// Check without the cache.
    #[arg(long)]
    no_cache: bool,
    /// Keep the cache in DIR [default: $SPOCK_CACHE_DIR, else the user's cache directory].
    #[arg(long, value_name = "DIR")]
    cache_dir: Option<PathBuf>,
    /// Run GPU-accelerated bit-packed exact-state model checking when eligible (RFD0010),
    /// falling back to the CPU engine otherwise.
    #[arg(long, conflicts_with = "symbolic")]
    gpu: bool,
    /// After a check that passes, find a shortest behavior ending in a step of each action of
    /// `next`, and list the actions no reachable state takes: inputs for implementation tests
    /// (RFD0008, slice 4). Runs on the CPU engine, without the cache. Models with a symmetry or
    /// constraints aren't supported yet.
    #[arg(long, value_enum, value_name = "WHAT", conflicts_with_all = ["symbolic", "gpu"])]
    cover: Option<Cover>,
    /// Run bounded symbolic model checking via SMT instead of explicit-state search (RFD0009).
    #[arg(long)]
    symbolic: bool,
    /// Maximum step depth for `--symbolic` [default: 10].
    #[arg(long, value_name = "N", default_value_t = 10)]
    depth: usize,
    /// SMT solver for `--symbolic` (`z3` or `cvc5`).
    #[arg(long, value_enum, default_value_t = prove::SolverArg::Z3)]
    solver: prove::SolverArg,
    /// Per-query solver timeout in seconds for `--symbolic` [default: 30].
    #[arg(long, value_name = "SECS", default_value_t = 30)]
    timeout: u64,
    /// Print the SMT-LIB2 transcript when running `--symbolic`.
    #[arg(long)]
    dump_smt: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Check(args)) => check(args),
        Some(Command::Prove(args)) => prove::run(args),
        Some(Command::Trace(args)) => trace::run(args),
        Some(Command::Types(args)) => types_cmd::run(args),
        Some(Command::Test(args)) => test_cmd::run(args),
        Some(Command::Skill) => {
            print!("{SKILL}");
            ExitCode::SUCCESS
        }
        None => test_cmd::run(cli.test),
    }
}

/// A spec that didn't load: what to print for people, and the first error, for a report.
struct NotLoaded {
    /// Every error, rendered.
    text: String,
    message: String,
    location: Option<json::Location>,
}

/// The spec at `spec`, and its `model` (or its only model) as a program.
fn load(spec: &str, model: Option<&str>) -> Result<(String, Program), NotLoaded> {
    load_with(spec, model, false)
}

/// As [`load`], allowing unbound `type T;` and `const C: Ty;` for `spock prove` and
/// `spock check --symbolic`.
fn load_abstract(spec: &str, model: Option<&str>) -> Result<(String, Program), NotLoaded> {
    load_with(spec, model, true)
}

fn load_with(
    spec: &str,
    model: Option<&str>,
    allow_abstract: bool,
) -> Result<(String, Program), NotLoaded> {
    let source = std::fs::read_to_string(spec).map_err(|err| NotLoaded {
        text: format!("{spec}: {err}\n"),
        message: err.to_string(),
        location: None,
    })?;
    let loaded = if allow_abstract {
        spock_types::load_abstract(spec, &source, model)
    } else {
        spock_types::load_all(spec, &source, model)
    };
    let diagnostics = match loaded {
        Ok(program) => return Ok((source, program)),
        Err(diagnostics) => diagnostics,
    };
    let text = spock_report::diagnostics(&diagnostics, spec, &source, in_color(&std::io::stderr()));
    // A report has one outcome, the first error; the text has every one.
    let first = &diagnostics[0];
    let location = Some(match &first.file {
        Some(path) if path != spec => {
            location(path, &std::fs::read_to_string(path).unwrap_or_default(), first.span)
        }
        _ => location(spec, &source, first.span),
    });
    Err(NotLoaded { text, message: first.message.clone(), location })
}

fn check(args: CheckArgs) -> ExitCode {
    let defaults = Options::default();
    let options = Options {
        workers: args.workers.map_or(defaults.workers, |n| n as usize),
        progress: true,
        max_distinct: args.max_distinct,
    };
    let cache = if args.no_cache { None } else { args.cache_dir.or_else(Cache::default_path) };
    let spec = args.spec.as_str();
    let loaded = if args.symbolic {
        load_abstract(spec, args.model.as_deref())
    } else {
        load(spec, args.model.as_deref())
    };
    let (source, program) = match loaded {
        Ok(loaded) => loaded,
        Err(not) => {
            if args.json {
                let json =
                    json::spec_error(spec, args.model.as_deref(), &not.message, not.location);
                println!("{json}");
            }
            eprint!("{}", not.text);
            return ExitCode::from(SPEC_ERROR);
        }
    };
    if args.ir {
        println!("{program:#?}");
        return ExitCode::SUCCESS;
    }
    if args.symbolic {
        let options = spock_smt::SymbolicOptions {
            solver: args.solver.into(),
            depth: args.depth,
            timeout: std::time::Duration::from_secs(args.timeout),
            dump_smt: args.dump_smt,
        };
        return prove::run_symbolic(spec, &source, &program, options, args.json);
    }
    let (report, coverage) = match args.cover {
        Some(Cover::Actions) => spock_engine::cover_actions(&program, &options),
        None => {
            let cache = cache.as_deref().and_then(Cache::open);
            (run_check(&program, &options, cache.as_ref(), args.gpu), None)
        }
    };
    let color = in_color(&std::io::stdout());
    let sources =
        Sources { spec, source: &source, program: &program, files: &spock_report::Disk, color };
    if args.json {
        let location = match &report.outcome {
            Outcome::Error { span: Some(span), .. } => span_location(&sources, *span),
            _ => None,
        };
        let text = match args.cover {
            Some(_) => json::coverage_report(spec, &program, &report, coverage.as_ref(), location),
            None => json::report(spec, &program, &report, location),
        };
        println!("{text}");
    } else {
        print!("{}", spock_report::check(&sources, &report));
        if let Some(coverage) = &coverage {
            print!("{}", coverage_text(&program, coverage));
        }
    }
    ExitCode::from(u8::try_from(report.outcome.exit_code()).unwrap_or(SPEC_ERROR))
}

/// `--cover actions` for a terminal: each action with the length of its shortest behavior,
/// then the actions no reachable state takes. `--json` has the behaviors.
fn coverage_text(program: &Program, coverage: &spock_engine::Coverage) -> String {
    use std::fmt::Write as _;
    let name = |id: spock_ir::ActionId| program.actions[id.index()].name.as_str();
    let mut text = String::new();
    let covered = coverage.witnesses.len();
    let total = covered + coverage.unreachable.len();
    let _ = writeln!(text, "coverage: {covered} of {total} actions have a step");
    for (id, trace) in &coverage.witnesses {
        let steps = trace.len().saturating_sub(1);
        let _ =
            writeln!(text, "  {}: {steps} step{}", name(*id), if steps == 1 { "" } else { "s" });
    }
    for id in &coverage.unreachable {
        let _ = writeln!(text, "  {}: unreachable", name(*id));
    }
    text
}

fn gpu_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Metal GPU"
    } else if cfg!(target_os = "linux") {
        "CUDA GPU"
    } else {
        "GPU"
    }
}

fn run_check(
    program: &Program,
    options: &Options,
    cache: Option<&Cache>,
    gpu: bool,
) -> spock_engine::Report {
    if gpu {
        let label = gpu_label();
        match spock_gpu::check(program, options, spock_gpu::Backend::Auto) {
            Ok(spock_gpu::GpuCheckResult::Checked { report, stats, int_bits, replayed_on_cpu }) => {
                let words = if stats.state_words == 1 { "word" } else { "words" };
                if replayed_on_cpu {
                    eprintln!(
                        "spock: checked on {label} ({} {words}, {}b ints; replayed on CPU)",
                        stats.state_words, int_bits
                    );
                } else {
                    eprintln!(
                        "spock: checked on {label} ({} {words}, {}b ints, jit {:.1} ms, bfs {:.1} ms)",
                        stats.state_words, int_bits, stats.compile_ms, stats.bfs_ms
                    );
                }
                return report;
            }
            Ok(spock_gpu::GpuCheckResult::Ineligible(why)) => {
                eprintln!("spock: GPU ineligible ({why}); falling back to CPU engine");
            }
            Err(err) => {
                eprintln!("spock: GPU unavailable ({err}); falling back to CPU engine");
            }
        }
    }
    let checked = spock_check::check(program, options, cache);
    if let Some(note) = checked.source.note() {
        eprintln!("spock: {note}");
    }
    checked.report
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
