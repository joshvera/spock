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

mod arms;
mod cases;
mod cover_walks;
mod generate;
mod inputs;
mod lint_arms;
mod lint_cmd;
mod lint_guard;
mod prove;
mod reach_cmd;
mod test_cmd;
mod trace;
mod types_cmd;
mod types_rust;
mod walk_cmd;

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
    /// Check every model in `.spock` files and directories against its `expect` setting.
    ///
    /// Models run in parallel, with the cache. Without `expect = ..;`, a model expects `ok`;
    /// bug models can declare `expect = invariant(State::safe);`, `expect = property;`,
    /// `expect = deadlock;`, and so on. Exits 0 when every model matches and 1 when any fails.
    Test(test_cmd::TestArgs),
    /// List what in a model may make its answers wrong or its search needlessly large, each
    /// with a fix, how to verify it, and what it breaks. `--measure N` checks each suggested
    /// change against the model, both stopped at N distinct states. Exits 0 unless the spec
    /// doesn't load.
    Lint(lint_cmd::LintArgs),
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
    /// Every action of `next`, and each of its guards (`require`s, a conjunction's parts
    /// apart): a state where that guard alone disables an input (RFD0016).
    Guards,
    /// Every action of `next`, and each `require` with `||`: N+1 rows of its conditions'
    /// values (Robin's Rule), each with a state where the conditions take them, so each
    /// condition is shown to decide the require alone (RFD0016).
    Conditions,
    /// Every action of `next`, and each plausible wrong version of what it writes (a bound
    /// off by one, max for min, a condition or update left out): a state where the action
    /// takes an input and the wrong version would write something else (RFD0016).
    Writes,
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
    /// (RFD0008, slice 4). Runs on the CPU engine, without the cache. Under a symmetry each
    /// witness is a real behavior; under constraints, what isn't reached is unreachable within
    /// them, not unreachable. A comma-separated list (`--cover guards,writes`) finds
    /// every family's goals in one search.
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
    /// Also report each arm of the model's decisions (an `if` that isn't a `require`, a
    /// `match`, in actions and in the functions they call) and whether a reachable state's
    /// step takes it. Runs without the cache. A report of reach, not a test goal.
    #[arg(long, conflicts_with_all = ["cover", "symbolic", "gpu"])]
    arms: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Check(args)) => check(args),
        Some(Command::Prove(args)) => prove::run(args),
        Some(Command::Trace(args)) => trace::run(args),
        Some(Command::Types(args)) => types_cmd::run(args),
        Some(Command::Walk(args)) => walk_cmd::run(args),
        Some(Command::Reach(args)) => reach_cmd::run(args),
        Some(Command::Lint(args)) => lint_cmd::run(args),
        Some(Command::Cases(args)) => cases::run(args),
        Some(Command::Generate(args)) => generate::run(args),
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
    load_with(spec, model, false).map(|(source, program, _)| (source, program))
}

/// As [`load`], allowing unbound `type T;` and `const C: Ty;` for `spock prove` and
/// `spock check --symbolic`.
fn load_abstract(spec: &str, model: Option<&str>) -> Result<(String, Program), NotLoaded> {
    load_with(spec, model, true).map(|(source, program, _)| (source, program))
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
    allow_abstract: bool,
) -> Result<(String, Program, Vec<spock_types::Warning>), NotLoaded> {
    let source = std::fs::read_to_string(spec).map_err(|err| NotLoaded {
        text: format!("{spec}: {err}\n"),
        message: err.to_string(),
        location: None,
    })?;
    let diagnostics = match spock_types::load_warned(spec, &source, model, allow_abstract) {
        Ok((program, warnings)) => {
            let color = in_color(&std::io::stderr());
            for warning in &warnings {
                let one = std::slice::from_ref(&warning.diagnostic);
                eprint!("{}", spock_report::diagnostics(one, spec, &source, color));
            }
            return Ok((source, program, warnings));
        }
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
        expected_distinct: None,
    };
    let cache = if args.no_cache { None } else { args.cache_dir.or_else(Cache::default_path) };
    let spec = args.spec.as_str();
    let loaded = load_with(spec, args.model.as_deref(), args.symbolic);
    let (source, program, warnings) = match loaded {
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
            let out = match (args.json, args.walk_brief) {
                (_, true) => cover_walks::Out::Brief,
                (true, false) => cover_walks::Out::Json,
                (false, false) => cover_walks::Out::Text,
            };
            return cover_walks::run(spec, &source, &program, &options, &cover, &walks, out);
        }
        return check_cover(spec, &source, &program, &options, &args.cover, cases, args.json);
    }
    if args.arms {
        return check_arms(spec, &source, &program, &options, args.json);
    }
    let cache = cache.as_deref().and_then(Cache::open);
    let report = run_check(&program, &options, cache.as_ref(), args.gpu);
    let color = in_color(&std::io::stdout());
    let sources =
        Sources { spec, source: &source, program: &program, files: &spock_report::Disk, color };
    if args.json {
        let location = match &report.outcome {
            Outcome::Error { span: Some(span), .. } => span_location(&sources, *span),
            _ => None,
        };
        let warnings = warnings_json(spec, &source, &warnings);
        println!("{}", json::report_warned(spec, &program, &report, location, &warnings));
    } else {
        print!("{}", spock_report::check(&sources, &report));
    }
    ExitCode::from(u8::try_from(report.outcome.exit_code()).unwrap_or(SPEC_ERROR))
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
            Outcome::Error { span: Some(span), .. } => span_location(&sources, *span),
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
        // Every run covers the actions.
        let names: Vec<&str> = std::iter::once(&Family::Actions)
            .chain(&families)
            .map(|f| match f {
                Family::Actions => "action",
                Family::Guards => "guard",
                Family::Conditions => "condition",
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
            Cover::Actions => Family::Actions,
            Cover::Guards => Family::Guards,
            Cover::Conditions => Family::Conditions,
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
    let text_of = |span| require_text(sources, span);
    let location = || match &report.outcome {
        Outcome::Error { span: Some(span), .. } => span_location(sources, *span),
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
        if let Some(decisions) = &c.conditions {
            let text =
                json::conditions_report(spec, program, report, actions, decisions, &text_of, None);
            cov.insert("conditions".into(), family(text, "conditions"));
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
    let text_of = |span| require_text(sources, span);
    let mut text = spock_report::check(sources, report);
    // A search that refused the model has nothing to say about goals.
    if let Some(c) = covered {
        text.push_str(&coverage_text(program, &c.actions));
        if let Some(guards) = &c.guards {
            text.push_str(&requires_text(sources, program, guards));
        }
        if let Some(decisions) = &c.conditions {
            text.push_str(&conditions_text(program, decisions, &text_of));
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
        Family::Conditions => "conditions",
        Family::Writes => "writes",
    }
}

/// How many goals of every family in a coverage report have `status`, with the actions
/// the budget left unreached.
fn count_status(coverage: &serde_json::Value, status: &str) -> usize {
    let goals = ["guards", "writes"]
        .iter()
        .flat_map(|k| coverage[*k].as_array().into_iter().flatten())
        .chain(
            coverage["conditions"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|d| d["rows"].as_array().into_iter().flatten()),
        )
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

/// `--cover conditions` for a terminal: each require with `||`, its rows, and each
/// condition's pair.
fn conditions_text(
    program: &Program,
    decisions: &[spock_engine::conditions::Decision],
    text_of: &dyn Fn(spock_ir::Span) -> Option<String>,
) -> String {
    use spock_engine::conditions::{Form, RowKind};
    use std::fmt::Write as _;
    let one_line =
        |s: Option<String>| s.unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = String::new();
    let conds: usize = decisions.iter().map(|d| d.conditions.len()).sum();
    let paired: usize = decisions.iter().map(|d| d.pairs.iter().flatten().count()).sum();
    let unmet: usize = decisions.iter().map(|d| d.unmet.len()).sum();
    let _ = writeln!(
        text,
        "conditions: {paired} of {conds} conditions in {} decisions have a pair; \
         {unmet} MUMCUT points unreached",
        decisions.len()
    );
    // A search the budget stopped says nothing about what it didn't reach.
    if let Some(d) = decisions.iter().find(|d| !d.complete) {
        let _ = writeln!(
            text,
            "  (the budget stopped the search: what it didn't reach has no witness of {} \
             inputs or fewer, and may be reachable)",
            d.depth
        );
    }
    for d in decisions {
        let name = &program.actions[d.action.index()].name;
        let form = match d.form {
            Form::UniqueCause => "",
            Form::Masking => " (masking)",
        };
        let part = d.part.map(|p| format!(" part {p}")).unwrap_or_default();
        let within = match d.within {
            Some(q) => {
                let q = one_line(text_of(q));
                let q = if q.len() > 60 {
                    let mut end = 57;
                    while !q.is_char_boundary(end) {
                        end -= 1;
                    }
                    format!("{}...", &q[..end])
                } else {
                    q
                };
                format!(", in some binding of `{q}`")
            }
            None => String::new(),
        };
        let _ = writeln!(
            text,
            "  {name} require {}{part}{within} ({}){form}:",
            d.index,
            one_line(text_of(d.span))
        );
        for (c, span) in d.conditions.iter().enumerate() {
            let pair = match d.pairs[c] {
                Some((a, b)) => format!("rows {} and {}", a + 1, b + 1),
                None if d.complete => "no reachable pair".to_string(),
                None => "no pair within the budget".to_string(),
            };
            let label = d.labels[c].as_deref().map(|l| format!("{l} ")).unwrap_or_default();
            let _ = writeln!(text, "    c{} {label}{}: {pair}", c + 1, one_line(text_of(*span)));
        }
        for (r, row) in d.rows.iter().enumerate() {
            let values: String = row
                .values
                .iter()
                .map(|v| match v {
                    Some(true) => 'T',
                    Some(false) => 'F',
                    None => '-',
                })
                .collect();
            let reach = match &row.witness {
                Some((trace, probe)) => {
                    let args: Vec<String> =
                        probe.args.iter().map(|v| spock_report::show::value(program, v)).collect();
                    format!(
                        "{} steps, then {name}({}) {}",
                        trace.len().saturating_sub(1),
                        args.join(", "),
                        if row.outcome { "taken" } else { "refused" }
                    )
                }
                None => spock_engine::Status::of(false, d.complete, d.constrained, d.depth)
                    .missed("unreachable"),
            };
            let kind = match row.kind {
                RowKind::Planned => "",
                RowKind::Replacement => " (replacement)",
                RowKind::Mumcut => " (MUMCUT)",
            };
            let _ = writeln!(
                text,
                "    row {} {values} -> {}{kind}: {reach}",
                r + 1,
                if row.value { 'T' } else { 'F' },
            );
        }
        for point in &d.unmet {
            let _ = writeln!(text, "    unreached: {point}");
        }
        for point in &d.not_reached {
            let _ = writeln!(text, "    not reached within the budget: {point}");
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
            Truncated::Rows { action, index, part, conditions, cap } => serde_json::json!({
                "family": "conditions", "action": name(*action), "require": index,
                "part": part, "conditions": conditions, "cap": cap,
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
        Truncated::Rows { action, index, conditions, cap, .. } => format!(
            "note: {} require {index} has {conditions} conditions, over the cap of {cap} for \
             searching every row: only its N+1 rows and MUMCUT's points are goals",
            name(*action)
        ),
    }
}

/// The source text of `span`.
fn require_text(sources: &Sources, span: spock_ir::Span) -> Option<String> {
    let (_, source) = sources.source(span)?;
    source.get(span.lo as usize..span.hi as usize).map(str::to_string)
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
