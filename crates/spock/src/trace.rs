//! `spock trace`: a trace of a system's run, checked against a model (RFD0008), and what the
//! check found, for people or as RFD0003's JSON report.

use std::{io::Read as _, process::ExitCode};

use spock_engine::trace::{Goal, Holds, Options, Outcome};
use spock_report::{Sources, TraceFile, json, json::TraceCoverage};

use crate::{SPEC_ERROR, in_color, load, location};

/// The exit code for a trace that no behavior of the model matches.
const DIVERGES: u8 = 14;
/// The exit code for a trace that conforms to the model but fails a coverage gate.
const COVERAGE: u8 = 16;

#[derive(clap::Args)]
pub struct TraceArgs {
    /// The `.spock` file.
    spec: String,
    /// The trace: JSON lines, a behavior as `spock check` prints one, or `-` for stdin.
    trace: String,
    /// The model to check the trace against, which a file with one model needn't name.
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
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
    /// Fail if pure-stutter observations exceed N.
    #[arg(long, value_name = "N")]
    max_stutters: Option<usize>,
    /// After a match, say whether a goal holds in all, some or none of the states the run
    /// could be in at the last line, and exit 16 unless all (RFD0016). NAME is a `seek_*`
    /// model of the spec, whose goal is reaching a violation of the invariant it expects, or
    /// such a search invariant itself (`State::no_x` or `no_x`): the goal is its negation.
    #[arg(long, value_name = "NAME")]
    goal: Option<String>,
    /// Print the report as JSON (RFD0003).
    #[arg(long)]
    json: bool,
}

pub fn run(args: TraceArgs) -> ExitCode {
    let spec = args.spec.as_str();
    let model = args.model.as_deref();
    let from_stdin = args.trace == "-";
    let path = if from_stdin { "<stdin>" } else { args.trace.as_str() };
    let cannot = |message: &str, location: Option<json::Location>, text: &str| {
        if args.json {
            println!("{}", json::trace_error(spec, model, path, message, location));
        }
        eprint!("{text}");
        ExitCode::from(SPEC_ERROR)
    };
    let (source, program) = match load(spec, model) {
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
    let trace = match spock_types::trace(&program, path, &text) {
        Ok(trace) => trace,
        Err(diagnostics) => {
            let out =
                spock_report::diagnostics(&diagnostics, path, &text, in_color(&std::io::stderr()));
            let first = &diagnostics[0];
            return cannot(&first.message, Some(location(path, &text, first.span)), &out);
        }
    };
    let goal = match args.goal.as_deref().map(|name| search_invariant(spec, &source, name)) {
        Some(Ok(invariant)) => Some(invariant),
        Some(Err(message)) => return cannot(&message, None, &format!("error: {message}\n")),
        None => None,
    };
    let defaults = Options::default();
    let options =
        Options { max_states: args.max_states.map_or(defaults.max_states, |n| n as usize), goal };
    let report = spock_engine::validate(&program, &trace, &options);
    let coverage = match &report.outcome {
        Outcome::Matches { behavior } => Some(TraceCoverage::of(&program, &trace, behavior)),
        _ => None,
    };
    let coverage_errors =
        coverage.as_ref().map_or_else(Vec::new, |cov| check_coverage_gates(cov, &args));
    let goal_line = report.goal.as_deref().map(|goal| goal_line(args.goal.as_deref(), goal));
    let goal_missed = report.goal.as_ref().is_some_and(|goal| goal.holds != Holds::All);
    // The errors of the gates failed, the goal's last.
    let gate_errors: Vec<String> =
        coverage_errors.iter().cloned().chain(goal_line.clone().filter(|_| goal_missed)).collect();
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
            json::trace_report(
                spec,
                path,
                &program,
                &lines,
                &report,
                location,
                coverage.as_ref(),
                &gate_errors,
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
        if let Some(line) = &goal_line {
            println!("{line}");
        }
    }
    ExitCode::from(match report.outcome {
        Outcome::Matches { .. } if !gate_errors.is_empty() => COVERAGE,
        Outcome::Matches { .. } => 0,
        Outcome::InvariantViolated { .. } => 12,
        Outcome::PropertyViolated { .. } => 13,
        Outcome::Diverges { .. } => DIVERGES,
        Outcome::Error { .. } => SPEC_ERROR,
    })
}

/// The search invariant `--goal NAME` names: the invariant a `seek_*` model of the spec named
/// NAME expects violated, or NAME itself, for the engine to resolve.
fn search_invariant(spec: &str, source: &str, name: &str) -> Result<String, String> {
    let is_model = spock_syntax::parse(source)
        .is_ok_and(|file| spock_types::models(&file).iter().any(|model| model == name));
    if !is_model {
        return Ok(name.to_string());
    }
    let loaded = spock_types::load_with_expect(spec, source, Some(name))
        .map_err(|diagnostics| format!("--goal {name}: {}", diagnostics[0].message))?;
    match loaded.expect {
        spock_types::Expect::Invariant(Some(invariant)) => Ok(invariant),
        _ => match &loaded.program.model.invariants[..] {
            [only] => Ok(loaded.program.fns[only.index()].name.clone()),
            _ => Err(format!(
                "--goal {name}: a seek model names its search invariant in \
                 `expect = invariant(State::no_x)`, or has only one invariant"
            )),
        },
    }
}

/// What a goal's fact says, for people: `goal NAME: holds in some of 3 candidate states (..)`.
fn goal_line(name: Option<&str>, goal: &Goal) -> String {
    let name = name.unwrap_or(&goal.name);
    let n = goal.candidates;
    let states = if n == 1 { "state" } else { "states" };
    match goal.holds {
        Holds::All => format!("goal {name}: holds in all {n} candidate {states}"),
        Holds::Some => format!(
            "goal {name}: holds in {} of {n} candidate {states} (inconclusive: observe more \
             fields or stop hiding actions)",
            goal.holding
        ),
        Holds::None => format!(
            "goal {name}: holds in none of {n} candidate {states} (the run took a branch away \
             from the goal; retry with another seed)"
        ),
    }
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
