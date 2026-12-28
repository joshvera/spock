//! `spock trace`: validate and generate implementation traces against a `.spock` model
//! (RFD0008), using `spock daemon` when available for warm JIT caching.
//!
//! Subcommands:
//! - `spock trace <spec> <trace>` (or `spock trace check <spec> <trace>`) — validate NDJSON traces
//! - `spock trace gen <spec>` — generate concrete valid NDJSON traces (`coverage`, `random`, `bfs`)

use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

use serde_json::Value;
use spock_cli::daemon::{
    client::Client,
    default_socket_path,
    protocol::{TraceCheckParams, TraceCheckResult, TraceGenParams, TraceGenResult},
};
use spock_engine::trace::{
    Cause, GenerateOptions, GenerateStrategy, Options, Outcome, Session, TerminalStatus,
    WitnessOptions, collect_witnesses,
};
use spock_report::{Sources, TraceFile, json as report_json, json::TraceCoverage};

use crate::{SPEC_ERROR, in_color, load_with_root, location};

/// Exit code for a trace that no behavior of the model matches.
const DIVERGES: u8 = 14;
/// Exit code for a trace that conforms to the model but fails a coverage gate.
const COVERAGE: u8 = 16;
/// Exit code for a run that could be in more states than `--max-states` allows: the check
/// gave no answer.
const BUDGET: u8 = 20;

#[derive(clap::Args)]
#[command(
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true,
    after_long_help = "JSON trace arguments:\n  In `args`, `null` means `Option::None` for an `Option<T>` parameter (the same as \"None\")\n  and an unknown positional argument only for non-`Option` parameters. Omit `args` on a line\n  to leave an `Option<T>` argument unknown in JSONL (behavior-text traces accept `_` in any slot)."
)]
pub struct TraceArgs {
    #[command(subcommand)]
    cmd: Option<TraceCmd>,

    #[command(flatten)]
    check: TraceCheckArgs,
}

#[derive(clap::Subcommand)]
enum TraceCmd {
    /// Validate an execution trace (NDJSON or behavior text) against a `.spock` model.
    Check(TraceCheckArgs),
    /// Generate concrete valid NDJSON traces directly from a `.spock` model.
    Gen(TraceGenArgs),
}

#[derive(clap::Args)]
pub struct TraceCheckArgs {
    /// The `.spock` file.
    #[arg(required = true)]
    spec: Option<String>,
    /// One or more traces: JSON lines, behaviors as `spock check` prints them, or `-` for stdin.
    /// When multiple traces are given, each is validated independently from `init` and action /
    /// field coverage gates (`--require-all-actions`, `--require-actions`, `--require-all-fields`,
    /// `--require-fields`) aggregate the union across all matched traces.
    #[arg(required = true, num_args = 1..)]
    traces: Vec<String>,
    /// The model to check the trace against, which a file with one model needn't name.
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// Resolve every `use` from DIR instead of the entry's inferred source root.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,
    /// Stop when the run could be in more than N states at one of the trace's (exit 20: out
    /// of budget, no answer) [default: 1000000].
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    max_states: Option<u64>,
    /// Allow at most N hidden steps between consecutive trace events (default: unbounded).
    #[arg(long, value_name = "N")]
    max_hidden: Option<usize>,
    /// Allow finite random draws, checking possible outcomes without estimating probabilities.
    #[arg(long)]
    support_only: bool,
    /// Fail unless every leaf action reachable from `next` is exercised by the trace.
    #[arg(long)]
    require_all_actions: bool,
    /// Require specific action names (`State::foo` or `foo`, comma-separated or repeatable).
    #[arg(long, value_name = "ACTION", value_delimiter = ',')]
    require_actions: Vec<String>,
    /// Fail unless every `State` field is observed at least once in the trace.
    #[arg(long)]
    require_all_fields: bool,
    /// Require specific `State` field names (comma-separated or repeatable).
    #[arg(long, value_name = "FIELD", value_delimiter = ',')]
    require_fields: Vec<String>,
    /// Fail unless every `State` field is observed on every logged state in the trace.
    #[arg(long)]
    require_all_fields_every_state: bool,
    /// Require specific `State` field names to be observed on every logged state (comma-separated or repeatable).
    #[arg(long, value_name = "FIELD", value_delimiter = ',')]
    require_fields_every_state: Vec<String>,
    /// Project trace observations down to only these `State` fields before checking (comma-separated or repeatable),
    /// keeping original line numbers, actions, and arguments unchanged.
    #[arg(long, value_name = "FIELD", value_delimiter = ',')]
    observe_fields: Vec<String>,
    /// Fail if pure-stutter observations exceed N.
    #[arg(long, value_name = "N")]
    max_stutters: Option<usize>,
    /// Fail (exit 16) unless every surviving final candidate state satisfies the model's `terminal` predicate.
    #[arg(long)]
    require_terminal: bool,
    /// Fail (exit 16) unless the trace ends with an explicit `{"end": true}` marker line.
    #[arg(long)]
    complete: bool,
    /// Submit to `spock daemon` (auto-starting it if not running) for warm JIT reuse.
    #[arg(long)]
    daemon: bool,
    /// Force local execution even if `spock daemon` is already running.
    #[arg(long, conflicts_with = "daemon")]
    no_daemon: bool,
    /// Override the `spock daemon` Unix domain socket path.
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,
    /// Print the report as JSON (RFD0003).
    #[arg(long)]
    json: bool,
}

#[derive(clap::ValueEnum, Clone, Copy)]
enum GenStrategyArg {
    Coverage,
    Random,
    Bfs,
}

impl GenStrategyArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::Coverage => "coverage",
            Self::Random => "random",
            Self::Bfs => "bfs",
        }
    }
    fn to_engine(self) -> GenerateStrategy {
        match self {
            Self::Coverage => GenerateStrategy::Coverage,
            Self::Random => GenerateStrategy::Random,
            Self::Bfs => GenerateStrategy::Bfs,
        }
    }
}

#[derive(clap::Args)]
pub struct TraceGenArgs {
    /// The `.spock` file.
    spec: String,
    /// The model to generate traces from (optional if the file declares one model).
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// Resolve every `use` from DIR instead of the entry's inferred source root.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,
    /// Trace generation strategy (`coverage`, `random`, or `bfs`).
    #[arg(long, value_enum, default_value_t = GenStrategyArg::Coverage)]
    strategy: GenStrategyArg,
    /// Number of traces to generate.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u64).range(1..=1000))]
    count: u64,
    /// Maximum action steps per trace.
    #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u64).range(1..=5000))]
    steps: u64,
    /// Deterministic PRNG seed.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Maximum explored states budget for `bfs` and witness/projection search.
    #[arg(long, default_value_t = 100_000)]
    max_states: usize,
    /// Named `fn(self) -> bool` reachability goal predicate (issue #37). Without `--project`,
    /// enumerates all distinct bounded `(action, args)` input programs reaching `goal`; with
    /// `--project`, restricts projection collection to states where `goal` holds.
    #[arg(long, value_name = "FN")]
    goal: Option<String>,
    /// Named `fn(self) -> T` finite projection function (issue #39). Collects one shortest
    /// replayable behavior per distinct reachable value of `project`.
    #[arg(long, value_name = "FN")]
    project: Option<String>,
    /// Maximum action depth for `--goal` / `--project` witness search (defaults to `--steps`).
    #[arg(long, value_name = "N")]
    max_depth: Option<usize>,
    /// Maximum number of distinct witnesses to collect for `--goal` / `--project`.
    #[arg(long, default_value_t = 1024, value_name = "N")]
    limit: usize,
    /// Emit only `{"action": ..., "args": [...]}` steps (no predicted `"state"` fields) so
    /// replay inputs stay separate from real-system observations.
    #[arg(long)]
    inputs_only: bool,
    /// Include `#field` ghost state fields in generated trace events.
    #[arg(long)]
    include_ghost: bool,
    /// Write generated traces to a file (when `--count 1`) or directory (`trace-001.ndjson`, ...).
    #[arg(long, value_name = "PATH")]
    out: Option<PathBuf>,
    /// Submit to `spock daemon` (auto-starting if needed).
    #[arg(long)]
    daemon: bool,
    /// Force local execution even if `spock daemon` is running.
    #[arg(long, conflicts_with = "daemon")]
    no_daemon: bool,
    /// Override the `spock daemon` Unix domain socket path.
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,
    /// Emit structured JSON summary including generated traces.
    #[arg(long)]
    json: bool,
}

impl TraceCheckArgs {
    fn validate(
        &self,
        program: &spock_ir::Program,
        trace: &spock_ir::Trace,
        options: &Options,
    ) -> spock_engine::trace::Report {
        if self.support_only {
            spock_engine::trace::validate_support(program, trace, options)
        } else {
            spock_engine::validate(program, trace, options)
        }
    }
}

pub fn run(args: TraceArgs) -> ExitCode {
    match args.cmd {
        Some(TraceCmd::Check(check_args)) => run_check(check_args),
        Some(TraceCmd::Gen(gen_args)) => run_gen(gen_args),
        None => run_check(args.check),
    }
}

// ---------------------------------------------------------------------------
// spock trace check
// ---------------------------------------------------------------------------

fn run_check(args: TraceCheckArgs) -> ExitCode {
    if args.traces.len() > 1 {
        return run_check_many(args);
    }
    let spec_owned = args.spec.clone().expect("clap enforces required spec");
    let trace_owned = args.traces[0].clone();
    let spec = spec_owned.as_str();
    let model = args.model.as_deref();
    let from_stdin = trace_owned == "-";
    let path = if from_stdin { "<stdin>" } else { trace_owned.as_str() };
    let color = !args.json && in_color(&std::io::stderr());
    let cannot = |message: &str, location: Option<report_json::Location>, text: &str| {
        if args.json {
            println!("{}", report_json::trace_error(spec, model, path, message, location));
            eprintln!("{}", crate::json_stderr_diagnostic(spec, model, message, text));
        } else {
            eprint!("{text}");
        }
        ExitCode::from(SPEC_ERROR)
    };

    let text = if from_stdin {
        let mut buf = String::new();
        match std::io::stdin().read_to_string(&mut buf) {
            Ok(_) => buf,
            Err(err) => return cannot(&err.to_string(), None, &format!("{path}: {err}\n")),
        }
    } else {
        match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => return cannot(&err.to_string(), None, &format!("{path}: {err}\n")),
        }
    };

    // Use `spock daemon` automatically if already running (or auto-start if `--daemon`), unless
    // `--no-daemon` or using local-only options not yet forwarded by the daemon RPC.
    let local_only = args.max_hidden.is_some()
        || args.support_only
        || args.require_terminal
        || args.complete
        || args.require_all_fields_every_state
        || !args.require_fields_every_state.is_empty()
        || !args.observe_fields.is_empty();
    if !args.no_daemon && !local_only {
        let socket = args.socket.clone().unwrap_or_else(default_socket_path);
        let client_opt = if args.daemon {
            match Client::connect_or_start(Some(&socket)) {
                Ok(c) => Some(c),
                Err(err) => return cannot(&err, None, &format!("spock daemon: {err}\n")),
            }
        } else {
            Client::connect(Some(&socket)).ok()
        };
        if let Some(mut client) = client_opt {
            let params = TraceCheckParams {
                spec: absolutize_path(spec),
                model: args.model.clone(),
                root: args.root.as_ref().map(|r| absolutize_path(&r.display().to_string())),
                trace_path: Some(path.to_owned()),
                ndjson: text.clone(),
                require_all_actions: args.require_all_actions,
                require_actions: args.require_actions.clone(),
                require_all_fields: args.require_all_fields,
                require_fields: args.require_fields.clone(),
                max_stutters: args.max_stutters,
                max_states: args.max_states.map(|n| n as usize),
                want_json_report: args.json,
            };
            match client.call::<_, TraceCheckResult>("trace.check", &params) {
                Ok(res) => {
                    if args.json {
                        if let Some(j) = res.json_report {
                            println!("{j}");
                        } else {
                            println!("{}", serde_json::to_string(&res).expect("trace JSON"));
                        }
                    } else {
                        if let Some(rep) = res.report {
                            print!("{rep}");
                        }
                        if !res.coverage_errors.is_empty() {
                            println!("error: trace coverage failed:");
                            for err in &res.coverage_errors {
                                println!("  {err}");
                            }
                        }
                    }
                    return ExitCode::from(res.exit_code);
                }
                Err(err) if args.daemon => {
                    return cannot(&err, None, &format!("spock daemon: {err}\n"));
                }
                Err(_) => {
                    // Fall back cleanly to local checking if opportunistic daemon call failed.
                }
            }
        }
    }

    let (source, program) = match load_with_root(spec, model, args.root.as_deref(), color) {
        Ok(loaded) => loaded,
        Err(not) => return cannot(&not.message, not.location, &not.text),
    };
    let required_every = match resolve_every_state_fields(&program, &args) {
        Ok(fields) => fields,
        Err(msg) => return cannot(&msg, None, &format!("error: {msg}\n")),
    };
    let parsed = match spock_types::trace_with_meta(&program, path, &text) {
        Ok(parsed) => parsed,
        Err(diagnostics) => {
            let out = spock_report::diagnostics(&diagnostics, path, &text, color);
            let first = &diagnostics[0];
            return cannot(&first.message, Some(location(path, &text, first.span)), &out);
        }
    };
    let mut trace = parsed.trace;
    let projection = if !args.observe_fields.is_empty() {
        match report_json::project_trace_fields(&program, &mut trace, &args.observe_fields) {
            Ok(kept) => Some(kept),
            Err(msg) => return cannot(&msg, None, &format!("error: {msg}\n")),
        }
    } else {
        None
    };
    let defaults = Options::default();
    let options = Options {
        max_states: args.max_states.map_or(defaults.max_states, |n| n as usize),
        max_hidden: args.max_hidden,
    };
    let report = args.validate(&program, &trace, &options);
    let behavior = match &report.outcome {
        Outcome::Matches { behavior }
        | Outcome::InvariantViolated { behavior, .. }
        | Outcome::PropertyViolated { behavior, .. }
        | Outcome::Diverges { behavior, .. }
        | Outcome::Error { behavior, .. } => behavior,
    };
    let mut cov = TraceCoverage::of(&program, &trace, behavior).with_terminal(report.terminal);
    if parsed.ended || args.complete {
        cov = cov.with_ended(parsed.ended);
    }
    if let Some(proj) = &projection {
        cov = cov.with_projection(proj.clone());
    }
    let unobserved_lines =
        report_json::unobserved_fields_per_line(&program, &trace, &required_every);
    if !unobserved_lines.is_empty() {
        cov = cov.with_unobserved_by_line(unobserved_lines.clone());
    }
    let coverage = Some(cov);
    let last_line = trace.events.last().map(|e| e.line).unwrap_or(1);
    let coverage_errors = if matches!(report.outcome, Outcome::Matches { .. }) {
        let mut errs = coverage.as_ref().map_or_else(Vec::new, |cov| {
            check_coverage_gates(cov, &args, report.terminal, parsed.ended, last_line)
        });
        append_unobserved_line_errors(&unobserved_lines, &mut errs);
        errs
    } else {
        Vec::new()
    };
    let color = in_color(&std::io::stdout());
    let sources =
        Sources { spec, source: &source, program: &program, files: &spock_report::Disk, color };
    let file = TraceFile { path, text: &text, trace: &trace };
    if args.json {
        let location = match &report.outcome {
            Outcome::Error { span: Some(span), .. } => crate::span_location(&sources, *span),
            Outcome::Error { span: None, at: Some(at), .. } => {
                Some(location(path, &text, file.line_span(*at)))
            }
            _ => None,
        };
        let lines: Vec<u32> = trace.events.iter().map(|e| e.line).collect();
        println!(
            "{}",
            report_json::trace_report(
                spec,
                path,
                &program,
                &lines,
                &report,
                location,
                coverage.as_ref(),
                &coverage_errors,
            )
        );
    } else {
        print!("{}", spock_report::trace(&sources, &file, &report));
        if let Some(proj) = &projection {
            println!(
                "note: projected to observed fields: {} (other state fields ignored)",
                proj.join(", ")
            );
        }
        if !coverage_errors.is_empty() {
            println!("error: trace coverage failed:");
            for err in &coverage_errors {
                println!("  {err}");
            }
        }
    }
    ExitCode::from(match report.outcome {
        Outcome::Matches { .. } if !coverage_errors.is_empty() => COVERAGE,
        Outcome::Matches { .. } => 0,
        Outcome::InvariantViolated { .. } => 12,
        Outcome::PropertyViolated { .. } => 13,
        Outcome::Diverges { .. } => DIVERGES,
        Outcome::Error { cause: Some(Cause::Budget), .. } => BUDGET,
        Outcome::Error { .. } => SPEC_ERROR,
    })
}

/// Validates multiple independent traces against one model, checking each from `init` and
/// aggregating action / at-least-once field coverage across all matched traces (issue #52).
fn run_check_many(args: TraceCheckArgs) -> ExitCode {
    let spec_owned = args.spec.clone().expect("clap enforces required spec");
    let spec = spec_owned.as_str();
    let model = args.model.as_deref();
    let err_color = !args.json && in_color(&std::io::stderr());
    let cannot = |path: &str, message: &str, loc: Option<report_json::Location>, text: &str| {
        if args.json {
            println!("{}", report_json::trace_error(spec, model, path, message, loc));
            eprintln!("{}", crate::json_stderr_diagnostic(spec, model, message, text));
        } else {
            eprint!("{text}");
        }
        ExitCode::from(SPEC_ERROR)
    };

    if args.traces.iter().filter(|t| t.as_str() == "-").count() > 1 {
        let msg = "cannot read stdin (`-`) more than once";
        return cannot("<stdin>", msg, None, &format!("error: {msg}\n"));
    }

    let (source, program) = match load_with_root(spec, model, args.root.as_deref(), err_color) {
        Ok(loaded) => loaded,
        Err(not) => return cannot(&args.traces[0], &not.message, not.location, &not.text),
    };
    let required_every = match resolve_every_state_fields(&program, &args) {
        Ok(fields) => fields,
        Err(msg) => return cannot(&args.traces[0], &msg, None, &format!("error: {msg}\n")),
    };
    let projection = if !args.observe_fields.is_empty() {
        match report_json::resolve_state_fields(&program, &args.observe_fields) {
            Ok(kept) => Some(kept),
            Err(msg) => return cannot(&args.traces[0], &msg, None, &format!("error: {msg}\n")),
        }
    } else {
        None
    };

    let defaults = Options::default();
    let options = Options {
        max_states: args.max_states.map_or(defaults.max_states, |n| n as usize),
        max_hidden: args.max_hidden,
    };
    let out_color = in_color(&std::io::stdout());
    let sources = Sources {
        spec,
        source: &source,
        program: &program,
        files: &spock_report::Disk,
        color: out_color,
    };

    let mut per_file_json: Vec<Value> = Vec::with_capacity(args.traces.len());
    let mut matched_coverages: Vec<TraceCoverage> = Vec::new();
    let mut per_file_gate_errors: Vec<String> = Vec::new();
    let mut worst_non_cov_exit: Option<u8> = None;

    let bump_exit = |worst: &mut Option<u8>, code: u8| {
        // A spent budget is no answer, so any failure found in another trace outranks it.
        let rank = |c: u8| match c {
            SPEC_ERROR => 5,
            12 => 4,
            13 => 3,
            DIVERGES => 2,
            BUDGET => 1,
            _ => 0,
        };
        if worst.is_none_or(|cur| rank(code) > rank(cur)) {
            *worst = Some(code);
        }
    };

    for raw_trace in &args.traces {
        let from_stdin = raw_trace == "-";
        let path = if from_stdin { "<stdin>" } else { raw_trace.as_str() };
        let text = if from_stdin {
            let mut buf = String::new();
            match std::io::stdin().read_to_string(&mut buf) {
                Ok(_) => buf,
                Err(err) => {
                    bump_exit(&mut worst_non_cov_exit, SPEC_ERROR);
                    let msg = err.to_string();
                    if args.json {
                        let s = report_json::trace_error(spec, model, path, &msg, None);
                        per_file_json.push(serde_json::from_str(&s).expect("error JSON"));
                    } else {
                        eprintln!("{path}: {msg}");
                    }
                    continue;
                }
            }
        } else {
            match fs::read_to_string(path) {
                Ok(t) => t,
                Err(err) => {
                    bump_exit(&mut worst_non_cov_exit, SPEC_ERROR);
                    let msg = err.to_string();
                    if args.json {
                        let s = report_json::trace_error(spec, model, path, &msg, None);
                        per_file_json.push(serde_json::from_str(&s).expect("error JSON"));
                    } else {
                        eprintln!("{path}: {msg}");
                    }
                    continue;
                }
            }
        };

        let parsed = match spock_types::trace_with_meta(&program, path, &text) {
            Ok(parsed) => parsed,
            Err(diagnostics) => {
                bump_exit(&mut worst_non_cov_exit, SPEC_ERROR);
                let out = spock_report::diagnostics(&diagnostics, path, &text, err_color);
                let first = &diagnostics[0];
                if args.json {
                    let loc = Some(location(path, &text, first.span));
                    let s = report_json::trace_error(spec, model, path, &first.message, loc);
                    per_file_json.push(serde_json::from_str(&s).expect("error JSON"));
                } else {
                    eprint!("{out}");
                }
                continue;
            }
        };
        let mut trace = parsed.trace;
        if !args.observe_fields.is_empty() {
            let _ = report_json::project_trace_fields(&program, &mut trace, &args.observe_fields);
        }
        let report = args.validate(&program, &trace, &options);
        let behavior = match &report.outcome {
            Outcome::Matches { behavior }
            | Outcome::InvariantViolated { behavior, .. }
            | Outcome::PropertyViolated { behavior, .. }
            | Outcome::Diverges { behavior, .. }
            | Outcome::Error { behavior, .. } => behavior,
        };
        let mut cov = TraceCoverage::of(&program, &trace, behavior).with_terminal(report.terminal);
        if parsed.ended || args.complete {
            cov = cov.with_ended(parsed.ended);
        }
        if let Some(proj) = &projection {
            cov = cov.with_projection(proj.clone());
        }
        let unobserved_lines =
            report_json::unobserved_fields_per_line(&program, &trace, &required_every);
        if !unobserved_lines.is_empty() {
            cov = cov.with_unobserved_by_line(unobserved_lines.clone());
        }

        let last_line = trace.events.last().map(|e| e.line).unwrap_or(1);
        let mut file_cov_errors = Vec::new();
        match &report.outcome {
            Outcome::Matches { .. } => {
                check_per_file_gates(
                    &cov,
                    &args,
                    report.terminal,
                    parsed.ended,
                    last_line,
                    &mut file_cov_errors,
                );
                append_unobserved_line_errors(&unobserved_lines, &mut file_cov_errors);
                for e in &file_cov_errors {
                    per_file_gate_errors.push(format!("{path}: {e}"));
                }
                matched_coverages.push(cov.clone());
            }
            Outcome::InvariantViolated { .. } => bump_exit(&mut worst_non_cov_exit, 12),
            Outcome::PropertyViolated { .. } => bump_exit(&mut worst_non_cov_exit, 13),
            Outcome::Diverges { .. } => bump_exit(&mut worst_non_cov_exit, DIVERGES),
            Outcome::Error { cause: Some(Cause::Budget), .. } => {
                bump_exit(&mut worst_non_cov_exit, BUDGET)
            }
            Outcome::Error { .. } => bump_exit(&mut worst_non_cov_exit, SPEC_ERROR),
        }

        let file = TraceFile { path, text: &text, trace: &trace };
        if args.json {
            let loc = match &report.outcome {
                Outcome::Error { span: Some(span), .. } => crate::span_location(&sources, *span),
                Outcome::Error { span: None, at: Some(at), .. } => {
                    Some(location(path, &text, file.line_span(*at)))
                }
                _ => None,
            };
            let lines: Vec<u32> = trace.events.iter().map(|e| e.line).collect();
            let s = report_json::trace_report(
                spec,
                path,
                &program,
                &lines,
                &report,
                loc,
                Some(&cov),
                &file_cov_errors,
            );
            per_file_json.push(serde_json::from_str(&s).expect("trace JSON"));
        } else {
            print!("{}", spock_report::trace(&sources, &file, &report));
            if !file_cov_errors.is_empty() {
                println!("error: trace coverage failed in {path}:");
                for err in &file_cov_errors {
                    println!("  {err}");
                }
            }
        }
    }

    let agg_cov = TraceCoverage::union(&program, &matched_coverages, projection.clone());
    let mut agg_errors = per_file_gate_errors;
    if worst_non_cov_exit.is_none() {
        check_aggregate_gates(&agg_cov, &args, &mut agg_errors);
    }

    let exit_code = if let Some(code) = worst_non_cov_exit {
        code
    } else if !agg_errors.is_empty() {
        COVERAGE
    } else {
        0
    };

    if args.json {
        let out = serde_json::json!({
            "version": 1,
            "spec": spec,
            "model": program.model.name,
            "ok": exit_code == 0,
            "traces": per_file_json,
            "coverage": agg_cov,
            "coverage_errors": agg_errors,
        });
        println!("{}", serde_json::to_string(&out).expect("suite trace JSON"));
    } else {
        if let Some(proj) = &projection {
            println!(
                "note: projected to observed fields: {} (other state fields ignored)",
                proj.join(", ")
            );
        }
        if worst_non_cov_exit.is_none() && !agg_errors.is_empty() {
            println!("error: aggregate trace coverage failed:");
            for err in &agg_errors {
                println!("  {err}");
            }
        }
    }
    ExitCode::from(exit_code)
}

// ---------------------------------------------------------------------------
// spock trace gen
// ---------------------------------------------------------------------------

fn run_gen(args: TraceGenArgs) -> ExitCode {
    if args.goal.is_some() || args.project.is_some() {
        return run_witness_gen(args);
    }
    let color = !args.json && in_color(&std::io::stderr());

    // Try `spock daemon` if running or `--daemon` (bypass for local-only `--inputs-only`).
    let daemon_res: Option<TraceGenResult> = if !args.no_daemon && !args.inputs_only {
        let socket = args.socket.clone().unwrap_or_else(default_socket_path);
        let client_opt = if args.daemon {
            match Client::connect_or_start(Some(&socket)) {
                Ok(c) => Some(c),
                Err(err) => {
                    eprintln!("spock trace gen: {err}");
                    return ExitCode::from(SPEC_ERROR);
                }
            }
        } else {
            Client::connect(Some(&socket)).ok()
        };
        if let Some(mut client) = client_opt {
            let params = TraceGenParams {
                spec: absolutize_path(&args.spec),
                model: args.model.clone(),
                root: args.root.as_ref().map(|r| absolutize_path(&r.display().to_string())),
                strategy: Some(args.strategy.as_str().to_owned()),
                count: Some(args.count as usize),
                steps: Some(args.steps as usize),
                seed: Some(args.seed),
                max_states: Some(args.max_states),
                include_ghost: args.include_ghost,
            };
            match client.call::<_, TraceGenResult>("trace.gen", &params) {
                Ok(res) => Some(res),
                Err(err) if args.daemon => {
                    eprintln!("spock trace gen: {err}");
                    return ExitCode::from(SPEC_ERROR);
                }
                Err(_) => None,
            }
        } else {
            None
        }
    } else {
        None
    };

    let result = match daemon_res {
        Some(res) => res,
        None => {
            let started = Instant::now();
            let (_source, program) = match load_with_root(
                &args.spec,
                args.model.as_deref(),
                args.root.as_deref(),
                color,
            ) {
                Ok(loaded) => loaded,
                Err(not) => {
                    eprint!("{}", not.text);
                    return ExitCode::from(SPEC_ERROR);
                }
            };
            let mut session = match Session::open(&program, &Options::default()) {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("spock trace gen: {err:?}");
                    return ExitCode::from(SPEC_ERROR);
                }
            };
            let opts = GenerateOptions {
                strategy: args.strategy.to_engine(),
                count: args.count as usize,
                steps: args.steps as usize,
                seed: args.seed,
                max_states: args.max_states,
            };
            let generated = match session.generate_traces(&opts) {
                Ok(g) => g,
                Err(err) => {
                    eprintln!("spock trace gen: {err:?}");
                    return ExitCode::from(SPEC_ERROR);
                }
            };
            let mut traces = Vec::with_capacity(generated.traces.len());
            for t in &generated.traces {
                let events: Vec<Value> = if args.inputs_only {
                    t.states
                        .iter()
                        .filter_map(|st| {
                            let aid = st.action?;
                            let name = program
                                .actions
                                .get(aid.index())
                                .map(|a| a.name.as_str())
                                .unwrap_or("action");
                            Some(report_json::trace_input_json(&program, name, &st.args))
                        })
                        .collect()
                } else {
                    t.states
                        .iter()
                        .map(|st| report_json::trace_event_json(&program, st, args.include_ghost))
                        .collect()
                };
                let ndjson = events
                    .iter()
                    .map(|ev| serde_json::to_string(ev).expect("event JSON"))
                    .collect::<Vec<_>>()
                    .join("\n");
                traces.push(spock_cli::daemon::protocol::GeneratedTraceJson { events, ndjson });
            }
            TraceGenResult {
                spec: args.spec.clone(),
                model: program.model.name.clone(),
                strategy: args.strategy.as_str().to_owned(),
                seed: args.seed,
                cache_hit: false,
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                covered_actions: generated.covered_actions,
                total_leaf_actions: generated.total_leaf_actions,
                distinct_states: generated.distinct_states,
                traces,
            }
        }
    };

    if let Some(out) = &args.out {
        if result.traces.len() == 1 && !out.is_dir() {
            if let Some(parent) = out.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = fs::create_dir_all(parent);
            }
            let content = format!("{}\n", result.traces[0].ndjson);
            if let Err(err) = fs::write(out, content) {
                eprintln!("spock trace gen: failed to write {}: {err}", out.display());
                return ExitCode::from(SPEC_ERROR);
            }
        } else {
            if let Err(err) = fs::create_dir_all(out) {
                eprintln!("spock trace gen: failed to create {}: {err}", out.display());
                return ExitCode::from(SPEC_ERROR);
            }
            for (i, t) in result.traces.iter().enumerate() {
                let file = out.join(format!("trace-{:03}.ndjson", i + 1));
                if let Err(err) = fs::write(&file, format!("{}\n", t.ndjson)) {
                    eprintln!("spock trace gen: failed to write {}: {err}", file.display());
                    return ExitCode::from(SPEC_ERROR);
                }
            }
        }
    }

    if args.json {
        println!("{}", serde_json::to_string_pretty(&result).expect("gen JSON"));
    } else if args.out.is_none() && result.traces.len() == 1 {
        // Pipe-friendly raw NDJSON directly to stdout:
        // `spock trace gen spec.spock | spock trace check spec.spock -`
        println!("{}", result.traces[0].ndjson);
    } else {
        println!(
            "generated {} trace(s) for {} [{}] (strategy={}, seed={}, actions={}/{}, states={}, {:.1}ms)",
            result.traces.len(),
            result.spec,
            result.model,
            result.strategy,
            result.seed,
            result.covered_actions.len(),
            result.total_leaf_actions,
            result.distinct_states,
            result.elapsed_ms,
        );
        if let Some(out) = &args.out {
            println!("  wrote to {}", out.display());
        } else {
            for (i, t) in result.traces.iter().enumerate() {
                println!("--- trace {} ({} events) ---", i + 1, t.events.len());
                println!("{}", t.ndjson);
            }
        }
    }
    ExitCode::SUCCESS
}

fn run_witness_gen(args: TraceGenArgs) -> ExitCode {
    let color = !args.json && in_color(&std::io::stderr());
    let (_source, program) =
        match load_with_root(&args.spec, args.model.as_deref(), args.root.as_deref(), color) {
            Ok(loaded) => loaded,
            Err(not) => {
                eprint!("{}", not.text);
                return ExitCode::from(SPEC_ERROR);
            }
        };
    let max_depth = args.max_depth.unwrap_or(args.steps as usize);
    let opts = WitnessOptions {
        goal: args.goal.clone(),
        project: args.project.clone(),
        max_depth,
        limit: args.limit,
        max_states: args.max_states,
    };
    let report = match collect_witnesses(&program, &opts) {
        Ok(r) => r,
        Err(Outcome::Error { message, .. }) => {
            eprintln!("spock trace gen: {message}");
            return ExitCode::from(SPEC_ERROR);
        }
        Err(other) => {
            eprintln!("spock trace gen: {other:?}");
            return ExitCode::from(SPEC_ERROR);
        }
    };

    let mode = match (args.goal.is_some(), args.project.is_some()) {
        (true, true) => "goal_project",
        (true, false) => "goal",
        (false, true) => "project",
        (false, false) => unreachable!(),
    };

    let mut witnesses_json = Vec::with_capacity(report.witnesses.len());
    let mut ndjsons = Vec::with_capacity(report.witnesses.len());
    for w in &report.witnesses {
        let inputs: Vec<Value> = w
            .inputs
            .iter()
            .map(|inp| report_json::trace_input_json(&program, &inp.action_name, &inp.args))
            .collect();
        let events: Vec<Value> = if args.inputs_only {
            inputs.clone()
        } else {
            w.states
                .iter()
                .map(|st| report_json::trace_event_json(&program, st, args.include_ghost))
                .collect()
        };
        let ndjson = events
            .iter()
            .map(|ev| serde_json::to_string(ev).expect("event JSON"))
            .collect::<Vec<_>>()
            .join("\n");
        let projection = w.projection.as_ref().map(|v| report_json::value_json(&program, v));
        let mut obj = serde_json::Map::new();
        if let Some(proj) = projection {
            obj.insert("projection".into(), proj);
        }
        obj.insert("depth".into(), Value::from(w.depth));
        obj.insert("inputs".into(), Value::Array(inputs));
        if !args.inputs_only {
            obj.insert("events".into(), Value::Array(events));
        }
        obj.insert("ndjson".into(), Value::String(ndjson.clone()));
        witnesses_json.push(Value::Object(obj));
        ndjsons.push(ndjson);
    }

    if let Some(out) = &args.out {
        if ndjsons.len() == 1 && !out.is_dir() {
            if let Some(parent) = out.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = fs::create_dir_all(parent);
            }
            if let Err(err) = fs::write(out, format!("{}\n", ndjsons[0])) {
                eprintln!("spock trace gen: failed to write {}: {err}", out.display());
                return ExitCode::from(SPEC_ERROR);
            }
        } else {
            if let Err(err) = fs::create_dir_all(out) {
                eprintln!("spock trace gen: failed to create {}: {err}", out.display());
                return ExitCode::from(SPEC_ERROR);
            }
            for (i, body) in ndjsons.iter().enumerate() {
                let file = out.join(format!("witness-{:03}.ndjson", i + 1));
                if let Err(err) = fs::write(&file, format!("{body}\n")) {
                    eprintln!("spock trace gen: failed to write {}: {err}", file.display());
                    return ExitCode::from(SPEC_ERROR);
                }
            }
        }
    }

    if args.json {
        let payload = serde_json::json!({
            "spec": args.spec,
            "model": program.model.name,
            "mode": mode,
            "goal": report.goal,
            "project": report.project,
            "status": report.status,
            "truncated_by": report.truncated_by,
            "inputs_only": args.inputs_only,
            "max_depth": max_depth,
            "limit": opts.limit,
            "max_states": opts.max_states,
            "explored_states": report.explored_states,
            "explored_paths": report.explored_paths,
            "count": report.witnesses.len(),
            "elapsed_ms": report.elapsed.as_secs_f64() * 1000.0,
            "witnesses": witnesses_json,
        });
        println!("{}", serde_json::to_string_pretty(&payload).expect("witness JSON"));
    } else {
        let trunc = match report.truncated_by {
            Some(why) => format!(", truncated_by={why:?}"),
            None => String::new(),
        };
        println!(
            "collected {} witness(es) for {} [{}] (mode={}, status={:?}{}, states={}, paths={}, {:.1}ms)",
            report.witnesses.len(),
            args.spec,
            program.model.name,
            mode,
            report.status,
            trunc,
            report.explored_states,
            report.explored_paths,
            report.elapsed.as_secs_f64() * 1000.0,
        );
        if let Some(out) = &args.out {
            println!("  wrote to {}", out.display());
        } else {
            for (i, w) in report.witnesses.iter().enumerate() {
                let proj_label = w
                    .projection
                    .as_ref()
                    .map(|v| format!(" projection={}", report_json::value_json(&program, v)))
                    .unwrap_or_default();
                println!("--- witness {} (depth={}{}) ---", i + 1, w.depth, proj_label);
                println!("{}", ndjsons[i]);
            }
        }
    }
    ExitCode::SUCCESS
}

fn absolutize_path(raw: &str) -> String {
    let p = Path::new(raw);
    if p.is_absolute() {
        return raw.to_owned();
    }
    if let Ok(canon) = fs::canonicalize(p) {
        return canon.display().to_string();
    }
    if let Ok(cwd) = std::env::current_dir() {
        return cwd.join(p).display().to_string();
    }
    raw.to_owned()
}

// ---------------------------------------------------------------------------
// Coverage gates (shared with legacy `spock trace`)
// ---------------------------------------------------------------------------

fn field_is_observed(cov: &TraceCoverage, wanted: &str) -> bool {
    if cov.observed_fields.iter().any(|f| f == wanted) {
        return true;
    }
    let prefix = format!("{wanted}.");
    let matching: Vec<&String> =
        cov.spec_fields.iter().filter(|f| f.starts_with(&prefix)).collect();
    !matching.is_empty()
        && matching.iter().all(|leaf| cov.observed_fields.iter().any(|obs| obs == *leaf))
}

fn action_matches(observed: &[String], req: &str) -> bool {
    if observed.iter().any(|name| name == req) {
        return true;
    }
    let suffix = format!("::{req}");
    observed.iter().any(|name| name.ends_with(&suffix))
}

fn resolve_every_state_fields(
    program: &spock_ir::Program,
    args: &TraceCheckArgs,
) -> Result<Vec<String>, String> {
    if args.require_all_fields_every_state {
        return Ok(report_json::state_field_paths(program));
    }
    if args.require_fields_every_state.is_empty() {
        return Ok(Vec::new());
    }
    report_json::resolve_state_fields(program, &args.require_fields_every_state)
}

fn append_unobserved_line_errors(
    unobserved: &[report_json::LineUnobserved],
    errors: &mut Vec<String>,
) {
    for entry in unobserved {
        for field in &entry.fields {
            errors.push(format!("line {}: {field} unobserved", entry.line));
        }
    }
}

fn check_aggregate_gates(cov: &TraceCoverage, args: &TraceCheckArgs, errors: &mut Vec<String>) {
    let mut missing_actions = Vec::new();
    if args.require_all_actions {
        for a in &cov.missing_actions {
            if !missing_actions.contains(a) {
                missing_actions.push(a.clone());
            }
        }
    }
    for wanted in &args.require_actions {
        if !action_matches(&cov.actions, wanted) && !missing_actions.contains(wanted) {
            missing_actions.push(wanted.clone());
        }
    }
    if !missing_actions.is_empty() {
        let covered = cov.leaf_actions.len().saturating_sub(cov.missing_actions.len());
        errors.push(format!(
            "actions covered {covered}/{}: missing {}",
            cov.leaf_actions.len(),
            missing_actions.join(", ")
        ));
    }

    let mut missing_fields = Vec::new();
    if args.require_all_fields {
        for f in &cov.missing_fields {
            if !missing_fields.contains(f) {
                missing_fields.push(f.clone());
            }
        }
    }
    for wanted in &args.require_fields {
        if !field_is_observed(cov, wanted) && !missing_fields.contains(wanted) {
            missing_fields.push(wanted.clone());
        }
    }
    if !missing_fields.is_empty() {
        let covered = cov.spec_fields.len().saturating_sub(cov.missing_fields.len());
        errors.push(format!(
            "state fields observed {covered}/{}: never observed {}",
            cov.spec_fields.len(),
            missing_fields.join(", ")
        ));
    }
}

fn check_per_file_gates(
    cov: &TraceCoverage,
    args: &TraceCheckArgs,
    terminal: Option<TerminalStatus>,
    ended: bool,
    last_line: u32,
    errors: &mut Vec<String>,
) {
    if let Some(max) = args.max_stutters
        && cov.stutters > max
    {
        errors.push(format!("stutters {} exceeded --max-stutters {max}", cov.stutters));
    }

    if args.require_terminal {
        match terminal {
            None => errors.push(
                "--require-terminal requires the model to declare a `terminal` predicate"
                    .to_owned(),
            ),
            Some(TerminalStatus::All { .. }) => {}
            Some(TerminalStatus::None { total }) => errors.push(format!(
                "final state did not reach terminal predicate (prefix only; 0 of {total} \
                 candidate state(s) terminal)"
            )),
            Some(TerminalStatus::Some { terminal: term, total }) => errors.push(format!(
                "terminal completion is ambiguous: {term} of {total} final candidate states \
                 satisfy `terminal` (log more of the final state to establish completion)"
            )),
        }
    }

    if args.complete && !ended {
        errors.push(format!(
            "line {last_line}: trace ended without an end marker (`{{\"end\": true}}`)"
        ));
    }
}

fn check_coverage_gates(
    cov: &TraceCoverage,
    args: &TraceCheckArgs,
    terminal: Option<TerminalStatus>,
    ended: bool,
    last_line: u32,
) -> Vec<String> {
    let mut errors = Vec::new();
    check_aggregate_gates(cov, args, &mut errors);
    check_per_file_gates(cov, args, terminal, ended, last_line, &mut errors);
    errors
}
