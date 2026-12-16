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
    GenerateOptions, GenerateStrategy, Options, Outcome, Session, TerminalStatus,
};
use spock_report::{Sources, TraceFile, json as report_json, json::TraceCoverage};

use crate::{SPEC_ERROR, in_color, load_with_root, location};

/// Exit code for a trace that no behavior of the model matches.
const DIVERGES: u8 = 14;
/// Exit code for a trace that conforms to the model but fails a coverage gate.
const COVERAGE: u8 = 16;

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
    /// The trace: JSON lines, a behavior as `spock check` prints one, or `-` for stdin.
    #[arg(required = true)]
    trace: Option<String>,
    /// The model to check the trace against, which a file with one model needn't name.
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// Resolve every `use` from DIR instead of the entry's inferred source root.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,
    /// Stop with an error when the run could be in more than N states at one of the trace's
    /// [default: 1000000].
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    max_states: Option<u64>,
    /// Allow at most N hidden steps between consecutive trace events (default: unbounded).
    #[arg(long, value_name = "N")]
    max_hidden: Option<usize>,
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
    /// Maximum explored states budget for `bfs`.
    #[arg(long, default_value_t = 100_000)]
    max_states: usize,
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
    let spec_owned = args.spec.clone().expect("clap enforces required spec");
    let trace_owned = args.trace.clone().expect("clap enforces required trace");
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
    if !args.no_daemon && args.max_hidden.is_none() && !args.require_terminal && !args.complete {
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
    let parsed = match spock_types::trace_with_meta(&program, path, &text) {
        Ok(parsed) => parsed,
        Err(diagnostics) => {
            let out = spock_report::diagnostics(&diagnostics, path, &text, color);
            let first = &diagnostics[0];
            return cannot(&first.message, Some(location(path, &text, first.span)), &out);
        }
    };
    let trace = parsed.trace;
    let defaults = Options::default();
    let options = Options {
        max_states: args.max_states.map_or(defaults.max_states, |n| n as usize),
        max_hidden: args.max_hidden,
    };
    let report = spock_engine::validate(&program, &trace, &options);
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
    let coverage = Some(cov);
    let last_line = trace.events.last().map(|e| e.line).unwrap_or(1);
    let coverage_errors = if matches!(report.outcome, Outcome::Matches { .. }) {
        coverage.as_ref().map_or_else(Vec::new, |cov| {
            check_coverage_gates(cov, &args, report.terminal, parsed.ended, last_line)
        })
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
        Outcome::Error { .. } => SPEC_ERROR,
    })
}

// ---------------------------------------------------------------------------
// spock trace gen
// ---------------------------------------------------------------------------

fn run_gen(args: TraceGenArgs) -> ExitCode {
    let color = !args.json && in_color(&std::io::stderr());

    // Try `spock daemon` if running or `--daemon`.
    let daemon_res: Option<TraceGenResult> = if !args.no_daemon {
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
                let events: Vec<Value> = t
                    .states
                    .iter()
                    .map(|st| report_json::trace_event_json(&program, st, args.include_ghost))
                    .collect();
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

fn check_coverage_gates(
    cov: &TraceCoverage,
    args: &TraceCheckArgs,
    terminal: Option<TerminalStatus>,
    ended: bool,
    last_line: u32,
) -> Vec<String> {
    let mut errors = Vec::new();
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
    errors
}
