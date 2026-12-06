//! `spock lint X.spock [--model NAME] [--measure N] [--json]`: what in a model may make its
//! answers wrong or its search needlessly large, each with a fix and a way to check the fix.
//!
//! The lints are for an author, often a coding agent, deciding what to change. Each has a
//! stable `code`, a `class` that says what kind of edit the fix is, the place, the fix, how
//! to verify it, and what the fix costs elsewhere (`breaks`). A reduction is reported only as
//! measured, never estimated: `--measure N` runs the search with and without the suggested
//! change, each stopped at N distinct states, and compares them.
//!
//! - `symmetry-choose` (warning, `soundness`): a `choose` the search runs may break the
//!   model's symmetry ([`spock_types::symmetry`]).
//! - `symmetry-undeclared` (note, `exact`): an atom type that a symmetry could permute. With
//!   `--measure`, the model is checked with and without it, and the answers compared.

use std::process::ExitCode;

use serde_json::{Value, json};
use spock_engine::{Options, Outcome, Report};
use spock_ir::Program;
use spock_report::json::Location;
use spock_types::Warning;

use crate::SPEC_ERROR;

/// The version of `--json`'s output. A change that removes or renames a field bumps it.
const VERSION: u32 = 1;

#[derive(clap::Args)]
pub struct LintArgs {
    /// The `.spock` file.
    spec: String,
    /// The model to lint, which a file with one model needn't name.
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// Measure each suggested symmetry: check the model with and without it, each stopped
    /// at N distinct states, and compare the states found and the answers.
    #[arg(long, value_name = "N")]
    measure: Option<u64>,
    /// Print the lints as JSON.
    #[arg(long)]
    json: bool,
}

/// One finding.
struct Lint {
    code: &'static str,
    severity: &'static str,
    class: &'static str,
    message: String,
    location: Option<Location>,
    fix: String,
    verify: String,
    breaks: Vec<String>,
    measured: Option<Value>,
}

pub fn run(args: LintArgs) -> ExitCode {
    let spec = args.spec.as_str();
    let source = match std::fs::read_to_string(spec) {
        Ok(source) => source,
        Err(err) => {
            eprintln!("{spec}: {err}");
            return ExitCode::from(SPEC_ERROR);
        }
    };
    let (program, warnings) =
        match spock_types::load_warned(spec, &source, args.model.as_deref(), false) {
            Ok(loaded) => loaded,
            Err(diagnostics) => {
                let color = crate::in_color(&std::io::stderr());
                eprint!("{}", spock_report::diagnostics(&diagnostics, spec, &source, color));
                return ExitCode::from(SPEC_ERROR);
            }
        };
    let mut lints: Vec<Lint> = warnings.iter().map(|w| choose_lint(spec, &source, w)).collect();
    for candidate in spock_types::symmetry::candidates(&program) {
        lints.push(undeclared(&program, &candidate, args.measure));
    }
    let model = program.model.name.clone();
    if args.json {
        let lints: Vec<Value> = lints.iter().map(to_json).collect();
        let out = json!({ "version": VERSION, "spec": spec, "model": model, "lints": lints });
        println!("{out}");
    } else {
        print!("{}", text(&model, &lints));
    }
    ExitCode::SUCCESS
}

fn choose_lint(spec: &str, source: &str, w: &Warning) -> Lint {
    let d = &w.diagnostic;
    let location = match &d.file {
        Some(path) if path != spec => {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            Location::at(path, &text, d.span.lo)
        }
        _ => Location::at(spec, source, d.span.lo),
    };
    Lint {
        code: w.code,
        severity: "warning",
        class: "soundness",
        message: d.message.clone(),
        location: Some(location),
        fix: w.fix.clone(),
        verify: w.verify.clone(),
        breaks: Vec::new(),
        measured: None,
    }
}

fn undeclared(
    program: &Program,
    candidate: &spock_types::symmetry::Candidate,
    measure: Option<u64>,
) -> Lint {
    let def = program.def(candidate.ty);
    let ty = &def.name;
    let model = &program.model.name;
    let factor: u64 = (1..=candidate.atoms as u64).product();
    let mut declared = program.model.symmetry.clone();
    declared.push(candidate.ty);
    let names: Vec<&str> = declared.iter().map(|id| program.def(*id).name.as_str()).collect();
    let measured = measure.map(|budget| {
        let mut with = program.clone();
        with.model.symmetry = declared.clone();
        compare(program, &with, budget)
    });
    Lint {
        code: "symmetry-undeclared",
        severity: "note",
        class: "exact",
        message: format!(
            "{ty}'s {} atoms are interchangeable in the code the search runs, but the model \
             doesn't declare a symmetry over {ty}; one would count each state and its \
             renamings once, at most {factor}x fewer states",
            candidate.atoms
        ),
        location: None,
        fix: format!(
            "add `symmetry = [{}];` to a sibling model, `model {model}_sym {{ ..{model}; \
             symmetry = [{}]; }}`, and keep {model} for the commands that refuse a symmetry",
            names.join(", "),
            names.join(", ")
        ),
        verify: format!(
            "`spock check` rejects the symmetry if a constant names {ty}'s atoms unevenly; \
             then check both models (or `spock lint --measure N`) and compare their answers"
        ),
        breaks: vec![
            "`spock walk` and `spock reach` refuse a model with a symmetry".into(),
            "liveness isn't checked under a symmetry".into(),
            "`--cover values` may misreport values of a `let` of this type under a symmetry".into(),
        ],
        measured,
    }
}

/// The two models' searches, each stopped at `budget` distinct states.
fn compare(without: &Program, with: &Program, budget: u64) -> Value {
    let options = Options { progress: false, max_distinct: Some(budget), ..Options::default() };
    let plain = spock_check::check(without, &options, None).report;
    let reduced = spock_check::check(with, &options, None).report;
    let complete = |r: &Report| r.distinct < budget;
    let both = complete(&plain) && complete(&reduced);
    let mut out = json!({
        "budget": budget,
        "without": summary(&plain, budget),
        "with": summary(&reduced, budget),
        "complete": both,
    });
    if both && reduced.distinct > 0 {
        out["factor"] = json!(plain.distinct as f64 / reduced.distinct as f64);
        out["same_answer"] = json!(answer(&plain.outcome) == answer(&reduced.outcome));
    }
    out
}

fn summary(report: &Report, budget: u64) -> Value {
    json!({
        "distinct": report.distinct,
        "depth": report.depth,
        "complete": report.distinct < budget,
        "answer": answer(&report.outcome),
        "seconds": report.elapsed.as_secs_f64(),
    })
}

/// The kind of answer and what it names, as the check's exit code distinguishes them.
fn answer(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Ok => "ok".into(),
        Outcome::AssumptionViolated { name } => format!("assumption {name}"),
        Outcome::InvariantViolated { name, .. } => format!("invariant {name}"),
        Outcome::PropertyViolated { name, .. } => format!("step property {name}"),
        Outcome::TemporalViolated { name, .. } => format!("property {name}"),
        Outcome::Deadlock { .. } => "deadlock".into(),
        Outcome::Error { .. } => "error".into(),
    }
}

fn to_json(lint: &Lint) -> Value {
    let mut out = json!({
        "code": lint.code,
        "severity": lint.severity,
        "class": lint.class,
        "message": lint.message,
        "fix": lint.fix,
        "verify": lint.verify,
        "breaks": lint.breaks,
    });
    if let Some(at) = &lint.location {
        out["location"] = json!({ "file": at.file, "line": at.line, "column": at.column });
    }
    if let Some(measured) = &lint.measured {
        out["measured"] = measured.clone();
    }
    out
}

fn text(model: &str, lints: &[Lint]) -> String {
    let mut out = String::new();
    for lint in lints {
        let at = lint
            .location
            .as_ref()
            .map(|l| format!("{}:{}:{}: ", l.file, l.line, l.column))
            .unwrap_or_default();
        out += &format!("{at}{} [{}]: {}\n", lint.severity, lint.code, lint.message);
        out += &format!("  fix: {}\n", lint.fix);
        out += &format!("  verify: {}\n", lint.verify);
        for b in &lint.breaks {
            out += &format!("  breaks: {b}\n");
        }
        if let Some(m) = &lint.measured {
            let side = |k: &str| {
                let s = &m[k];
                format!(
                    "{} distinct, depth {}, {}{}",
                    s["distinct"],
                    s["depth"],
                    s["answer"].as_str().unwrap_or("?"),
                    if s["complete"].as_bool() == Some(true) { "" } else { " (stopped)" }
                )
            };
            out += &format!("  measured without: {}\n", side("without"));
            out += &format!("  measured with:    {}\n", side("with"));
            if let Some(f) = m["factor"].as_f64() {
                let same = m["same_answer"].as_bool() == Some(true);
                out += &format!(
                    "  measured: {f:.1}x fewer states, {}\n",
                    if same { "same answer" } else { "DIFFERENT ANSWER" }
                );
            }
        }
    }
    let n = lints.len();
    out += &format!("{model}: {n} lint{}\n", if n == 1 { "" } else { "s" });
    out
}
