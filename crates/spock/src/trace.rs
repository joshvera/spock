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
    /// The trace: JSON lines, a behavior as `spock check` prints one, or `-` for stdin. Leave
    /// it out to check `--log`s instead.
    #[arg(required_unless_present = "log", conflicts_with = "log")]
    trace: Option<String>,
    /// A log of the run, as `NAME=PATH`, one of several that each keep their own order: a
    /// process's, a node's, a service's (RFD0008, slice 3). Every order of their lines that
    /// keeps each log's and what their `clock`s and `sends`/`receives` ids say is searched.
    #[arg(long, value_name = "NAME=PATH")]
    log: Vec<String>,
    /// Search depth first, keeping every (state, position) seen: finds a matching behavior
    /// quickly when lines say little, but checks invariants only on the states it visits.
    #[arg(long)]
    depth_first: bool,
    /// Measure the search of the logs (or one trace, as one log): the cuts and (state, cut)
    /// pairs it expanded, the cuts where two or more events are ready, and, breadth first, how
    /// much an ideal partial-order reduction could save (RFD0017).
    #[arg(long)]
    stats: bool,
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
    /// Also report which of `spock check --cover guards`' goals held in a state the run could
    /// be in, and after which line: whether a replayed case got where it was pinned to go.
    /// Report only; the verdict and exit code are the trace's.
    #[arg(long, value_name = "GOALS", value_parser = ["guards"])]
    cover: Option<String>,
    /// The form of the guard goals, as `spock check --cover guards` reports each goal's: a goal
    /// held in the other form is another goal. Without it, unique-cause, or short-circuit
    /// where evaluating unique-cause goals stops the check.
    #[arg(long, value_name = "FORM", value_parser = ["unique_cause", "short_circuit"], requires = "cover")]
    guard_form: Option<String>,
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
    if args.trace.is_none() || args.depth_first || args.stats {
        // Several logs, a depth-first search, or --stats check no goals yet: say so,
        // rather than pass a run whose goal nobody checked.
        if args.goal.is_some() || args.cover.is_some() {
            let what = if args.goal.is_some() { "--goal checks" } else { "--cover checks" };
            eprintln!("error: {what} one trace, searched breadth first, for now");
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
    let (report, guards) = if args.cover.is_some() {
        let backend = spock_engine::Backend::default();
        let form = args.guard_form.as_deref().map(|f| match f {
            "short_circuit" => spock_engine::requires::Form::ShortCircuit,
            _ => spock_engine::requires::Form::UniqueCause,
        });
        spock_engine::trace_goals::validate_guards(&program, &trace, &options, backend, form)
    } else {
        (spock_engine::validate(&program, &trace, &options), None)
    };
    let lines: Vec<u32> = trace.events.iter().map(|e| e.line).collect();
    let guards = guards.map(|covered| guards_json(&program, &lines, &covered));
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
        let text = json::trace_report(
            spec,
            path,
            &program,
            &lines,
            spock_report::mapped_by(&program, &trace),
            &report,
            location,
            coverage.as_ref(),
            &gate_errors,
        );
        match &guards {
            Some(guards) => {
                let mut value: serde_json::Value =
                    serde_json::from_str(&text).expect("the report is JSON");
                value["guards"] = guards.clone();
                println!("{value}");
            }
            None => println!("{text}"),
        }
    } else {
        print!("{}", spock_report::trace(&sources, &file, &report));
        if let Some(guards) = &guards {
            print!("{}", guards_text(guards));
        }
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

/// `spock trace --log a=a.jsonl --log b=b.jsonl`: several logs of one run, or one trace
/// searched depth first.
fn run_logs(args: &TraceArgs) -> ExitCode {
    use spock_engine::trace::Search;

    let spec = args.spec.as_str();
    let model = args.model.as_deref();
    let cannot = |message: &str, text: &str| {
        if args.json {
            println!("{}", serde_json::json!({ "spec": spec, "error": message }));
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
            Err(err) => return cannot(&err.to_string(), &format!("{path}: {err}\n")),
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
    let (logs, warnings) = match spock_types::logs(&program, &files) {
        Ok(read) => read,
        Err(diagnostics) => return cannot(&diagnostics[0].message, &render(&diagnostics)),
    };
    eprint!("{}", render(&warnings));
    let defaults = Options::default();
    let options = Options {
        max_states: args.max_states.map_or(defaults.max_states, |n| n as usize),
        goal: None,
    };
    let search = if args.depth_first { Search::Depth } else { Search::Breadth };
    let report = if args.stats {
        spock_engine::validate_logs_stats(&program, &logs, &options, search)
    } else {
        spock_engine::validate_logs(&program, &logs, &options, search)
    };
    if args.json {
        let names: Vec<&str> = named.iter().map(|(n, _)| n.as_str()).collect();
        let lines: Vec<u32> = report
            .places
            .iter()
            .map(|p| logs.logs[p.log as usize].trace.events[p.event as usize].line)
            .collect();
        let edges: Vec<_> = logs
            .edges
            .iter()
            .map(|e| serde_json::json!({ "from": e.from, "to": e.to, "why": e.why }))
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "spec": spec,
                "logs": names,
                "edges": edges,
                "lines": lines,
                "report": report,
            })
        );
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
        print!("{}", spock_report::logs(&sources, &report_logs, &report));
        if let Some(stats) = &report.stats {
            println!("{}", stats_line(stats, search));
        }
    }
    ExitCode::from(match report.report.outcome {
        Outcome::Matches { .. } => 0,
        Outcome::InvariantViolated { .. } => 12,
        Outcome::PropertyViolated { .. } => 13,
        Outcome::Diverges { .. } => DIVERGES,
        Outcome::Error { .. } => SPEC_ERROR,
    })
}

/// `--cover guards` for JSON: each goal, and where it held, by the trace's line. A hit's
/// `states` of `of` says in how many of the states the run could be in after that line it
/// held: in all of them, the run certainly got there.
fn guards_json(
    program: &spock_ir::Program,
    lines: &[u32],
    covered: &spock_engine::trace_goals::Covered,
) -> serde_json::Value {
    use spock_engine::requires::Form;
    let goals: Vec<serde_json::Value> = covered
        .goals
        .iter()
        .enumerate()
        .map(|(i, goal)| {
            let hits: Vec<serde_json::Value> = covered
                .hits
                .iter()
                .filter(|h| h.goal == i as u32)
                .map(|h| {
                    let args: Vec<_> =
                        h.args.iter().map(|v| json::value_json(program, v)).collect();
                    serde_json::json!({
                        "line": lines.get(h.after).copied(),
                        "after": h.after,
                        "args": args,
                        "states": h.states,
                        "of": h.of,
                    })
                })
                .collect();
            let every = hits.iter().any(|h| h["states"] == h["of"]);
            let status = match (hits.is_empty(), every) {
                (true, _) => "not_held",
                (false, true) => "held",
                (false, false) => "possibly_held",
            };
            serde_json::json!({
                "action": program.actions[goal.action.index()].name,
                "require": goal.index,
                "part": goal.part,
                "hidden": goal.hidden,
                "status": status,
                "hits": hits,
            })
        })
        .collect();
    let form = match covered.form {
        Form::UniqueCause => "unique_cause",
        Form::ShortCircuit => "short_circuit",
    };
    let held = goals.iter().filter(|g| g["status"] == "held").count();
    serde_json::json!({ "form": form, "held": held, "total": goals.len(), "goals": goals })
}

/// `--cover guards` for a terminal: how many goals the run held, and where.
fn guards_text(guards: &serde_json::Value) -> String {
    let mut out = format!("guards held: {} of {}\n", guards["held"], guards["total"]);
    for goal in guards["goals"].as_array().into_iter().flatten() {
        if goal["status"] == "not_held" {
            continue;
        }
        let part = goal["part"].as_u64().map(|p| format!(".{p}")).unwrap_or_default();
        let name = goal["action"].as_str().unwrap_or_default();
        let at: Vec<String> = goal["hits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|h| format!("line {} {} ({}/{})", h["line"], h["args"], h["states"], h["of"]))
            .collect();
        let more = at.len().saturating_sub(3);
        let mut at: Vec<String> = at.into_iter().take(3).collect();
        if more > 0 {
            at.push(format!("and {more} more"));
        }
        out += &format!(
            "  {name}#{}{part} {}: {}\n",
            goal["require"],
            goal["status"].as_str().unwrap_or_default(),
            at.join(", ")
        );
    }
    out
}

/// `--stats`, in words.
fn stats_line(stats: &spock_engine::trace::Stats, search: spock_engine::trace::Search) -> String {
    use spock_engine::trace::Search;
    let n = |v: usize| spock_report::show::count(v as u64);
    let base = format!(
        "search: {} cuts, {} (state, cut) pairs; {} cuts with 2 or more events ready",
        n(stats.cuts),
        n(stats.pairs),
        n(stats.branching)
    );
    if search == Search::Depth {
        return format!("{base} (depth first)");
    }
    let ratio = stats.pairs as f64 / stats.reduced_pairs.max(1) as f64;
    format!(
        "{base}, {} where one commutes with every other; widest layer {}; an ideal reduction: \
         {} cuts, {} pairs ({ratio:.2}x fewer)",
        n(stats.commuting),
        n(stats.widest),
        n(stats.reduced_cuts),
        n(stats.reduced_pairs)
    )
}
