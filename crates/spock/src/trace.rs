//! `spock trace`: a trace of a system's run, checked against a model (RFD0008), and what the
//! check found, for people or as RFD0003's JSON report.

use std::{io::Read as _, path::PathBuf, process::ExitCode};

use spock_ir::{Program, Trace};

use spock_engine::trace::{Kind, Options, Outcome, Unchecked};
use spock_report::{
    Sources, TraceFile, json,
    json::{ProbeJudged, Strict, TraceCoverage},
};

use crate::{SPEC_ERROR, in_color, load, load_with_root, location};

mod session;

/// What `spock trace` exits with: one meaning a code, the table in RFD0008 (the report).
/// 12 and 13 mean what they mean for `spock check`; 150 is any command's error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Exit {
    /// A behavior of the model matches the trace, and every gate passed.
    Matches = 0,
    /// A state a behavior matching the trace up to a line can reach violates an invariant.
    Invariant = 12,
    /// Such a step violates a step property.
    StepProperty = 13,
    /// No behavior of the model matches the trace.
    Diverges = 14,
    /// The trace matches, but a gate the caller asked for failed.
    GateFailed = 16,
    /// The model's log action maps a line only to states `next` doesn't reach (RFD0008
    /// slice 2): the mapper or the log is wrong, not the run.
    MappingError = 17,
    /// `--strict`: more refusals than `--max-inconclusive` are enabled in some but not all of
    /// the states the run could be in.
    Inconclusive = 18,
    /// The spec, the trace or a flag has an error, or the check stopped.
    Error = 150,
}

impl Exit {
    /// What the engine's outcome exits with, given whether a gate failed.
    pub(crate) fn of(outcome: &Outcome, gate_failed: bool) -> Exit {
        match outcome.kind() {
            Kind::Matches if gate_failed => Exit::GateFailed,
            Kind::Matches => Exit::Matches,
            Kind::Invariant => Exit::Invariant,
            Kind::StepProperty => Exit::StepProperty,
            Kind::Diverges => Exit::Diverges,
            Kind::MappingError => Exit::MappingError,
            Kind::Error => Exit::Error,
        }
    }
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> ExitCode {
        ExitCode::from(exit as u8)
    }
}

#[derive(clap::Args)]
pub struct TraceArgs {
    /// The `.spock` file.
    spec: String,
    /// The trace: JSON lines, a behavior as `spock check` prints one, or `-` for stdin. Leave
    /// it out to check `--log`s instead.
    #[arg(required_unless_present_any = ["log", "session"], conflicts_with = "log")]
    trace: Option<String>,
    /// A log of the run, as `NAME=PATH`, one of several that each keep their own order: a
    /// process's, a node's, a service's (RFD0008, slice 3). Every order of their lines that
    /// keeps each log's and what their `clock`s and `sends`/`receives` ids say is searched.
    #[arg(long, value_name = "NAME=PATH")]
    log: Vec<String>,
    /// The run delivers at least once: a log may send an id again (a retry), and each
    /// receive follows its first send. Without it, an id sent twice is an error.
    #[arg(long, conflicts_with = "trace")]
    at_least_once: bool,
    /// Search depth first, keeping every (state, position) seen: finds a matching behavior
    /// quickly when lines say little and the model checks no invariant or step property;
    /// otherwise it visits every state, as breadth first does, for the same verdict.
    #[arg(long)]
    depth_first: bool,
    /// Also judge the inputs the system refused, the trace's `{"refused": true, "action": ..,
    /// "args": ..}` lines (RFD0016): in F, the states the run could be in after the lines
    /// before it closed under hidden steps, a refusal fails if the input is enabled in all of
    /// F (exit 14), passes if in none, and is inconclusive if in some (exit 18 past
    /// --max-inconclusive).
    #[arg(long)]
    strict: bool,
    /// Also report each arm of the model's decisions (`if`s that aren't `require`s,
    /// `match`es), and whether a step the check computed took it. The check computes `next`
    /// from every state the run could be in, so `not_taken` is exact (no step from any of
    /// them took it) and `taken` over-approximates the steps of a matching behavior.
    #[arg(long, conflicts_with_all = ["log", "strict", "session"])]
    arms: bool,
    /// Check a run a line at a time, as a driver walks it: read requests on stdin, one JSON
    /// object per line (`push`, `peek`, `enabled`, `finish`, `reset`), and answer each with
    /// a line of JSON on stdout. The model is compiled once, and a `peek` judges a probe
    /// without replaying the run before it. The coverage gates apply at `finish`.
    #[arg(long, conflicts_with_all = ["trace", "log", "strict", "depth_first"])]
    session: bool,
    /// With --session, how many values its runs may intern before a `reset` opens a new
    /// session, recompiling the model, to release them: `reset` alone keeps them.
    #[arg(long, value_name = "N", default_value_t = 1 << 20, requires = "session")]
    session_values: usize,
    /// With --strict, how many refusals may be inconclusive before the check fails.
    #[arg(long, value_name = "N", default_value_t = 0, requires = "strict")]
    max_inconclusive: usize,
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
    /// Fail (exit 16) when the model has a property the trace check doesn't decide: liveness,
    /// branching, past or probability, which only `spock check` decides. Without it they are
    /// listed under `unchecked` and the check passes on the rest.
    #[arg(long)]
    require_all_properties: bool,
    /// Fail if pure-stutter observations exceed N.
    #[arg(long, value_name = "N")]
    max_stutters: Option<usize>,
    /// Print the report as JSON (RFD0003).
    #[arg(long)]
    json: bool,
}

pub fn run(args: TraceArgs) -> ExitCode {
    if args.session {
        return session::run(&args);
    }
    if args.trace.is_none() || args.depth_first {
        // The coverage gates are checked on one trace searched breadth first. Refuse them
        // here rather than pass a run whose gate nobody checked. `--strict` is judged under
        // `--log` too, breadth first, for refused inputs after every other log (F0004).
        let logs_strict = |g: &&&str| !(**g == "--strict" && !args.depth_first);
        if let Some(gate) = gates(&args).iter().find(logs_strict) {
            let mode = if args.depth_first { "--depth-first" } else { "--log" };
            let message = format!(
                "{gate} is checked on one trace searched breadth first; {mode} can't check it"
            );
            if args.json {
                let (spec, model) = (args.spec.as_str(), args.model.as_deref());
                let trace = args.trace.as_deref();
                let text = json::trace_error(spec, model, trace, args.depth_first, &message, None);
                println!("{text}");
            }
            eprintln!("error: {message}");
            return ExitCode::from(SPEC_ERROR);
        }
        return run_logs(&args);
    }
    let spec = args.spec.as_str();
    let model = args.model.as_deref();
    let trace_arg = args.trace.as_deref().unwrap_or("-");
    let from_stdin = trace_arg == "-";
    let path = if from_stdin { "<stdin>" } else { trace_arg };
    let cannot = |message: &str, location: Option<json::Location>, text: &str| {
        if args.json {
            println!("{}", json::trace_error(spec, model, Some(path), false, message, location));
        }
        eprint!("{text}");
        ExitCode::from(SPEC_ERROR)
    };
    let (source, program) = match load_with_root(spec, model, args.root.as_deref()) {
        Ok(loaded) => loaded,
        Err(not) => return cannot(&not.message, not.location, &not.text),
    };
    let text = if from_stdin {
        let mut buf = String::new();
        match std::io::stdin().read_to_string(&mut buf) {
            Ok(_) => buf,
            Err(err) => return cannot(&err.to_string(), None, &format!("{path}: {err}\n")),
        }
    } else {
        match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => return cannot(&err.to_string(), None, &format!("{path}: {err}\n")),
        }
    };
    let read = if args.strict {
        spock_types::strict_trace(&program, path, &text)
    } else {
        spock_types::trace(&program, path, &text).map(|trace| (trace, Vec::new()))
    };
    let (trace, probes) = match read {
        Ok(read) => read,
        Err(diagnostics) => {
            let out =
                spock_report::diagnostics(&diagnostics, path, &text, in_color(&std::io::stderr()));
            let first = &diagnostics[0];
            return cannot(&first.message, Some(location(path, &text, first.span)), &out);
        }
    };
    let defaults = Options::default();
    let options = Options {
        max_states: args.max_states.map_or(defaults.max_states, |n| n as usize),
        ..defaults
    };
    let (report, strict, arms) = if args.strict {
        let (report, strict) = strict_check(&program, &trace, &probes, &options);
        (report, Some(Strict { max_inconclusive: args.max_inconclusive, ..strict }), None)
    } else if args.arms {
        let (report, arms) = spock_engine::validate_arms(&program, &trace, &options);
        (report, None, Some(arms))
    } else {
        (spock_engine::validate(&program, &trace, &options), None, None)
    };
    let coverage = TraceCoverage::of(&program, &trace, report.outcome.behavior());
    let unchecked = spock_engine::trace::unchecked(&program);
    let coverage_errors =
        gate_errors(&report.outcome, strict.as_ref(), &unchecked, Some(&coverage), &args);
    let color = in_color(&std::io::stdout());
    let sources =
        Sources { spec, source: &source, program: &program, files: &spock_report::Disk, color };
    let file = TraceFile { path, text: &text, trace: &trace };
    let arms = arms.map(|a| crate::arms::entries(&sources, &a, crate::arms::Untaken::NotTaken));
    if args.json {
        let location = match &report.outcome {
            Outcome::Error { span: Some(span), .. } => crate::span_location(&sources, *span),
            Outcome::Error { span: None, at: Some(at), .. } => {
                Some(location(path, &text, file.line_span(*at)))
            }
            _ => None,
        };
        let lines: Vec<u32> = trace.events.iter().map(|e| e.line).collect();
        let out = json::trace_report(
            spec,
            &json::Checked::Trace { path },
            false,
            &program,
            &lines,
            trace.mapped,
            &report,
            location,
            Some(&coverage),
            &coverage_errors,
            strict.as_ref(),
            &unchecked,
        );
        match arms {
            Some(arms) => {
                let mut out: serde_json::Value =
                    serde_json::from_str(&out).expect("the trace report is JSON");
                out["arms"] = arms.into();
                println!("{out}");
            }
            None => println!("{out}"),
        }
    } else {
        let refused = strict.as_ref().and_then(|st| st.failed.map(|i| &st.probes[i]));
        match (refused, &report.outcome) {
            // The lines match, but a refusal doesn't: no "ok" for that.
            (Some(probe), Outcome::Matches { .. }) => println!(
                "{}: no behavior of the model refuses the input the system refused at line {}",
                program.model.name, probe.line
            ),
            _ => print!("{}", spock_report::trace(&sources, &file, &report, &unchecked)),
        }
        if let Some(strict) = &strict {
            print!("{}", strict_text(strict));
        }
        if let Some(arms) = &arms {
            print!("{}", crate::arms::text(arms));
        }
        print!("{}", gate_text(&coverage_errors));
    }
    let exit = match (&report.outcome, &strict) {
        (Outcome::Matches { .. }, Some(st)) if st.failed.is_some() => Exit::Diverges,
        (Outcome::Matches { .. }, Some(st)) if st.too_inconclusive() => Exit::Inconclusive,
        (outcome, _) => Exit::of(outcome, !coverage_errors.is_empty()),
    };
    exit.into()
}

/// `--strict`: the trace pushed to a session event by event, each refused input judged in the
/// states the run could be in where it comes, closed under hidden steps. The first refusal
/// that fails stops the check there, as a line no behavior matches does; a line that fails
/// first stops it before any refusal after it. The report is then the session's verdict at
/// that point (`Session::finish`).
fn strict_check(
    program: &Program,
    trace: &Trace,
    probes: &[spock_types::Probe],
    options: &Options,
) -> (spock_engine::trace::Report, Strict) {
    use spock_engine::trace::{Holds, Report, Session};
    let mut strict = Strict { probes: Vec::new(), failed: None, max_inconclusive: 0 };
    let failure = |outcome| Report {
        matched: 0,
        most: 0,
        generated: 0,
        elapsed: std::time::Duration::ZERO,
        outcome,
    };
    let mut session = match Session::open(program, options) {
        Ok(session) => session,
        Err(outcome) => return (failure(outcome), strict),
    };
    let mut next = 0;
    for i in 0..=trace.events.len() {
        while let Some(probe) = probes.get(next).filter(|p| p.after == i) {
            next += 1;
            let enabled = match session.enabled(&probe.event) {
                Ok(enabled) => enabled,
                Err(outcome) => {
                    let mut report = session.finish();
                    if matches!(report.outcome, Outcome::Matches { .. }) {
                        report.outcome = outcome;
                    }
                    return (report, strict);
                }
            };
            let (name, args) = match &probe.event.action {
                Some((id, args)) => (program.actions[id.index()].name.clone(), args),
                None => unreachable!("a probe names an action"),
            };
            let args = args.iter().map(|seen| json::seen_json(program, seen)).collect();
            let verdict = match enabled.holds {
                Holds::All => "failed",
                Holds::None => "passed",
                Holds::Some => "inconclusive",
            };
            strict.probes.push(ProbeJudged {
                line: probe.event.line,
                action: name,
                args,
                enabled: enabled.enabled,
                candidates: enabled.candidates,
                verdict,
                log: None,
            });
            if enabled.holds == Holds::All {
                strict.failed = Some(strict.probes.len() - 1);
                return (session.finish(), strict);
            }
        }
        let Some(event) = trace.events.get(i) else { break };
        if let Err(report) = session.push(event) {
            return (report, strict);
        }
    }
    (session.finish(), strict)
}

/// The gates that failed, for people: nothing when none did.
fn gate_text(errors: &[String]) -> String {
    if errors.is_empty() {
        return String::new();
    }
    let mut out = "error: trace gates failed:\n".to_owned();
    for err in errors {
        out += &format!("  {err}\n");
    }
    out
}

/// `--strict`, for people: each refusal that didn't pass, and the count.
fn strict_text(strict: &Strict) -> String {
    let mut out = String::new();
    for probe in strict.probes.iter().filter(|p| p.verdict != "passed") {
        let args: Vec<String> = probe.args.iter().map(|a| a.to_string()).collect();
        let n = probe.candidates;
        let states = if n == 1 { "state" } else { "states" };
        let what = match probe.verdict {
            "failed" => "no behavior refuses it",
            _ => "inconclusive: observe more, or stop hiding actions",
        };
        out += &format!(
            "strict: line {} refuses {}({}), enabled in {} of {n} {states} the run could be \
             in: {what}\n",
            probe.line,
            probe.action,
            args.join(", "),
            probe.enabled
        );
    }
    let count = |v: &str| strict.probes.iter().filter(|p| p.verdict == v).count();
    out += &format!(
        "strict: {} refused inputs: {} passed, {} inconclusive, {} failed\n",
        strict.probes.len(),
        count("passed"),
        count("inconclusive"),
        count("failed")
    );
    out
}

fn field_is_observed(cov: &TraceCoverage, wanted: &str) -> bool {
    if cov.observed_fields.iter().any(|f| f == wanted) {
        return true;
    }
    // A struct field name like `p` is satisfied when all of its expanded leaf paths (`p.*`)
    // are observed.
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

/// The errors of the gates `args` asks for, judged only on a run that matches and whose
/// refusals (`--strict`) pass: a failure before them is the verdict, and a gate says nothing
/// more. `coverage` is the run's coverage, None under `--log`s, where only
/// `--require-all-properties` applies. Empty when every gate passes.
fn gate_errors(
    outcome: &Outcome,
    strict: Option<&Strict>,
    unchecked: &[Unchecked],
    coverage: Option<&TraceCoverage>,
    args: &TraceArgs,
) -> Vec<String> {
    let refusals_pass = strict.is_none_or(|st| st.failed.is_none() && !st.too_inconclusive());
    if !matches!(outcome, Outcome::Matches { .. }) || !refusals_pass {
        return Vec::new();
    }
    let mut errors = coverage.map_or_else(Vec::new, |cov| check_coverage_gates(cov, args));
    if args.require_all_properties && !unchecked.is_empty() {
        let names = spock_report::unchecked_names(unchecked);
        errors.push(format!("properties not decided by a trace: {names}"));
    }
    errors
}

fn check_coverage_gates(cov: &TraceCoverage, args: &TraceArgs) -> Vec<String> {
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
    errors
}

/// The coverage gates `args` asks for, by flag.
fn gates(args: &TraceArgs) -> Vec<&'static str> {
    [
        (args.require_all_actions, "--require-all-actions"),
        (!args.require_actions.is_empty(), "--require-actions"),
        (args.require_all_fields, "--require-all-fields"),
        (!args.require_fields.is_empty(), "--require-fields"),
        (args.max_stutters.is_some(), "--max-stutters"),
        (args.strict, "--strict"),
    ]
    .into_iter()
    .filter_map(|(set, flag)| set.then_some(flag))
    .collect()
}

/// `spock trace --log a=a.jsonl --log b=b.jsonl`: several logs of one run, or one trace
/// searched depth first.
fn run_logs(args: &TraceArgs) -> ExitCode {
    use spock_engine::trace::Search;

    let spec = args.spec.as_str();
    let model = args.model.as_deref();
    let cannot = |message: &str, text: &str| {
        if args.json {
            let trace = args.trace.as_deref();
            let json = json::trace_error(spec, model, trace, args.depth_first, message, None);
            println!("{json}");
        }
        eprint!("{text}");
        ExitCode::from(SPEC_ERROR)
    };
    let (source, program) = match load(spec, model) {
        Ok(loaded) => loaded,
        Err(not) => return cannot(&not.message, &not.text),
    };
    let mut named: Vec<(String, String)> = Vec::new();
    match &args.trace {
        Some(path) => {
            let name = std::path::Path::new(path)
                .file_stem()
                .map_or_else(|| path.clone(), |s| s.to_string_lossy().into_owned());
            named.push((name, path.clone()));
        }
        None => {
            for log in &args.log {
                let Some((name, path)) = log.split_once('=') else {
                    let message = format!("--log {log}: give a log as NAME=PATH");
                    return cannot(&message, &format!("error: {message}\n"));
                };
                named.push((name.to_owned(), path.to_owned()));
            }
        }
    }
    let mut texts = Vec::new();
    for (_, path) in &named {
        match std::fs::read_to_string(path) {
            Ok(text) => texts.push(text),
            Err(err) => return cannot(&format!("{path}: {err}"), &format!("{path}: {err}\n")),
        }
    }
    let files: Vec<spock_types::LogFile> = named
        .iter()
        .zip(&texts)
        .map(|((name, path), text)| spock_types::LogFile { name, path, text })
        .collect();
    let color = in_color(&std::io::stderr());
    let render = |diagnostics: &[spock_syntax::Diagnostic]| {
        let mut out = String::new();
        for d in diagnostics {
            let i = d.file.as_ref().and_then(|f| named.iter().position(|(_, p)| p == f));
            let (path, text) = i.map_or(("", ""), |i| (named[i].1.as_str(), texts[i].as_str()));
            out += &spock_report::diagnostics(std::slice::from_ref(d), path, text, color);
        }
        out
    };
    let sends =
        if args.at_least_once { spock_types::Sends::AtLeastOnce } else { spock_types::Sends::Once };
    let read = if args.strict { spock_types::strict_logs } else { spock_types::logs };
    let (logs, unmatched) = match read(&program, &files, sends) {
        Ok(read) => read,
        Err(diagnostics) => return cannot(&diagnostics[0].message, &render(&diagnostics)),
    };
    let warnings: Vec<_> = unmatched.iter().map(|u| u.diagnostic.clone()).collect();
    eprint!("{}", render(&warnings));
    let defaults = Options::default();
    let options = Options {
        max_states: args.max_states.map_or(defaults.max_states, |n| n as usize),
        ..defaults
    };
    let search = if args.depth_first { Search::Depth } else { Search::Breadth };
    let report = spock_engine::validate_logs(&program, &logs, &options, search);
    let unchecked = spock_engine::trace::unchecked(&program);
    let strict = args.strict.then(|| {
        use spock_engine::trace::Holds;
        let mut strict =
            Strict { probes: Vec::new(), failed: None, max_inconclusive: args.max_inconclusive };
        for (j, enabled) in &report.probes {
            let probe = &logs.probes[*j];
            let (name, args) = match &probe.event.action {
                Some((id, args)) => (program.actions[id.index()].name.clone(), args),
                None => unreachable!("a probe names an action"),
            };
            let args = args.iter().map(|seen| json::seen_json(&program, seen)).collect();
            let verdict = match enabled.holds {
                Holds::All => "failed",
                Holds::None => "passed",
                Holds::Some => "inconclusive",
            };
            strict.probes.push(ProbeJudged {
                line: probe.event.line,
                action: name,
                args,
                enabled: enabled.enabled,
                candidates: enabled.candidates,
                verdict,
                log: Some(named[probe.log as usize].0.clone()),
            });
            if enabled.holds == Holds::All && strict.failed.is_none() {
                strict.failed = Some(strict.probes.len() - 1);
            }
        }
        strict
    });
    let gate_errors = gate_errors(&report.report.outcome, strict.as_ref(), &unchecked, None, args);
    if args.json {
        let lines: Vec<u32> = report
            .places
            .iter()
            .map(|p| logs.logs[p.log as usize].trace.events[p.event as usize].line)
            .collect();
        let of: Vec<u32> = report.places.iter().map(|p| p.log).collect();
        let edges = serde_json::Value::Array(
            logs.edges
                .iter()
                .map(|e| {
                    let place = |p: spock_ir::Place| {
                        let name = named[p.log as usize].0.as_str();
                        serde_json::json!({ "log": name, "event": p.event })
                    };
                    let why = match &e.why {
                        spock_ir::Order::Clock => serde_json::json!({ "kind": "clock" }),
                        spock_ir::Order::Join(id) => {
                            serde_json::json!({ "kind": "join", "id": id })
                        }
                        spock_ir::Order::Given => serde_json::json!({ "kind": "given" }),
                    };
                    serde_json::json!({ "from": place(e.from), "to": place(e.to), "why": why })
                })
                .collect(),
        );
        let named: Vec<(&str, &str)> =
            named.iter().map(|(n, p)| (n.as_str(), p.as_str())).collect();
        let unmatched: Vec<json::UnmatchedReceive> = unmatched
            .iter()
            .map(|u| json::UnmatchedReceive {
                log: named[u.log as usize].0,
                line: u.line,
                id: &u.id,
            })
            .collect();
        let checked = match &args.trace {
            Some(path) => json::Checked::Trace { path },
            None => json::Checked::Logs {
                logs: &named,
                of: &of,
                edges: &edges,
                frontier: &report.frontier,
                sends: match sends {
                    spock_types::Sends::Once => "once",
                    spock_types::Sends::AtLeastOnce => "at_least_once",
                },
                unmatched: &unmatched,
            },
        };
        let mapped = logs.logs.iter().find_map(|l| l.trace.mapped);
        let text = json::trace_report(
            spec,
            &checked,
            args.depth_first,
            &program,
            &lines,
            mapped,
            &report.report,
            None,
            None,
            &gate_errors,
            strict.as_ref(),
            &unchecked,
        );
        println!("{text}");
    } else {
        let color = in_color(&std::io::stdout());
        let sources =
            Sources { spec, source: &source, program: &program, files: &spock_report::Disk, color };
        let report_logs: Vec<spock_report::LogFile> = named
            .iter()
            .zip(&texts)
            .zip(&logs.logs)
            .map(|(((name, path), text), log)| spock_report::LogFile {
                name,
                file: TraceFile { path, text, trace: &log.trace },
            })
            .collect();
        println!("search: {}", search_name(search).replace('_', " "));
        print!("{}", spock_report::logs(&sources, &report_logs, &report, &unchecked));
        if let Some(strict) = &strict {
            print!("{}", strict_text(strict));
        }
        print!("{}", gate_text(&gate_errors));
    }
    match (&report.report.outcome, &strict) {
        (Outcome::Matches { .. } | Outcome::Diverges { .. }, Some(st)) if st.failed.is_some() => {
            Exit::Diverges.into()
        }
        (Outcome::Matches { .. }, Some(st)) if st.too_inconclusive() => Exit::Inconclusive.into(),
        (outcome, _) => Exit::of(outcome, !gate_errors.is_empty()).into(),
    }
}

/// The search mode, as JSON names it.
fn search_name(search: spock_engine::trace::Search) -> &'static str {
    match search {
        spock_engine::trace::Search::Breadth => "breadth_first",
        spock_engine::trace::Search::Depth => "depth_first",
    }
}
