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
//!   `--measure`, the model is checked with and without it, and the answers compared; when
//!   the budget stops either search, the states each found within the deepest level both
//!   finished are compared instead (`at_depth`).
//! - `symmetry-inert` (note, `simplify`): a type the model's `symmetry` names that has
//!   fewer than two atoms in this model, so the symmetry over it merges no states.
//! - `dead-action` (warning, `spec-bug`): an action of `next` no reachable state takes, from
//!   the `unreachable` list of `spock check --cover guards`. Its implementation goes untested.
//! - `redundant-guard` (note, `simplify`): a `require` that never alone refuses its action in
//!   any reachable state, from `spock check --cover guards`, while the action is taken, and
//!   whose deletion leaves the answer, the states and the transitions as they were
//!   ([`crate::lint_guard`]).
//! - `dead-arm` (warning, `spec-bug`; note, `configuration`): an arm of a decision in `next`
//!   that no reachable state takes ([`crate::lint_arms`]).
//!
//! The last three read the coverage report's goals (the schema of `spock check --cover ..
//! --json`, with goal ids) or its arms (`--arms`), from a search stopped at `--max-distinct`
//! states. A search the budget stopped can't show an action, a guard or an arm unreachable:
//! for goals it gives a note instead, and an arm it didn't reach is never reported.

use std::process::ExitCode;

use serde_json::{Value, json};
use spock_engine::{Options, Outcome, Report};
use spock_ir::Program;
use spock_report::json::Location;
use spock_types::Warning;

use crate::SPEC_ERROR;
use crate::lint_guard::Models;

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
    /// Stop the coverage searches for `dead-action`, `redundant-guard` and `dead-arm` at N
    /// distinct states.
    #[arg(long, value_name = "N", default_value_t = 1_000_000)]
    max_distinct: u64,
    /// Skip the coverage search: report only what reading the spec finds.
    #[arg(long)]
    no_search: bool,
    /// Print the lints as JSON.
    #[arg(long)]
    json: bool,
}

/// One finding.
pub(crate) struct Lint {
    pub(crate) code: &'static str,
    pub(crate) severity: &'static str,
    pub(crate) class: &'static str,
    pub(crate) message: String,
    pub(crate) location: Option<Location>,
    pub(crate) fix: String,
    pub(crate) verify: String,
    pub(crate) breaks: Vec<String>,
    pub(crate) measured: Option<Value>,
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
    let inert = spock_types::symmetry::inert(&program);
    for one in &inert {
        lints.push(inert_symmetry(&program, one, &inert));
    }
    if !args.no_search {
        lints.extend(coverage_lints(spec, &program, args.max_distinct));
        lints.extend(crate::lint_arms::lints(spec, &source, &program, args.max_distinct));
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
        ],
        measured,
    }
}

/// `symmetry-inert` for `inert`, one of `all`; the fix removes all of them at once.
fn inert_symmetry(
    program: &Program,
    inert: &spock_types::symmetry::Candidate,
    all: &[spock_types::symmetry::Candidate],
) -> Lint {
    let ty = &program.def(inert.ty).name;
    let model = &program.model.name;
    let kept: Vec<&str> = program
        .model
        .symmetry
        .iter()
        .filter(|id| all.iter().all(|c| c.ty != **id))
        .map(|id| program.def(*id).name.as_str())
        .collect();
    let fix = if kept.is_empty() {
        format!("delete `symmetry` from {model}")
    } else {
        format!("declare `symmetry = [{}];` in {model}", kept.join(", "))
    };
    Lint {
        code: "symmetry-inert",
        severity: "note",
        class: "simplify",
        message: format!(
            "{model}'s symmetry names {ty}, which has {} atom{} in {model}: the only renaming \
             of it is the identity, so it merges no states",
            inert.atoms,
            if inert.atoms == 1 { "" } else { "s" }
        ),
        location: None,
        fix,
        verify: format!(
            "`spock check` of {model} finds the same distinct states with and without {ty} in \
             the symmetry"
        ),
        breaks: Vec::new(),
        measured: None,
    }
}

/// `dead-action` and `redundant-guard` from `spock check --cover guards --json`, run
/// as its own process so the goals are the ones the coverage report and its cases name.
fn coverage_lints(spec: &str, program: &Program, budget: u64) -> Vec<Lint> {
    let model = &program.model.name;
    let output = std::env::current_exe().and_then(|exe| {
        std::process::Command::new(exe)
            .args(["check", spec, "--model", model, "--cover", "guards", "--json"])
            .args(["--no-cache", "--max-distinct", &budget.to_string()])
            .output()
    });
    let report: Option<Value> = output.ok().and_then(|o| serde_json::from_slice(&o.stdout).ok());
    let Some(coverage) = report.as_ref().and_then(|r| r.get("coverage")) else {
        return vec![note(
            "coverage-unavailable",
            format!(
                "the coverage search gave no goals, so dead actions and redundant guards \
                 weren't looked for: {}",
                report.as_ref().map_or("it didn't run".to_string(), |r| {
                    let o = &r["outcome"];
                    match (o["kind"].as_str(), o["name"].as_str(), o["message"].as_str()) {
                        (_, _, Some(message)) => message.to_string(),
                        (Some(kind), Some(name), _) => format!("the check found {kind} {name}"),
                        (Some(kind), None, _) => format!("the check found {kind}"),
                        _ => "it didn't run".to_string(),
                    }
                })
            ),
            format!(
                "run `spock check {spec} --model {model} --cover guards` and fix \
                     what stops it"
            ),
        )];
    };
    if coverage["complete"].as_bool() != Some(true) {
        let distinct = report.as_ref().map_or(Value::Null, |r| r["distinct"].clone());
        return vec![note(
            "coverage-incomplete",
            format!(
                "the coverage search stopped at {distinct} distinct states, before every \
                 state was explored, so it can't show an action, a guard or an arm \
                 unreachable"
            ),
            format!("rerun with a larger `--max-distinct`, above {budget}"),
        )];
    }
    let mut lints = Vec::new();
    let within = coverage["constrained"].as_bool() == Some(true);
    for (key, constrained) in [("unreachable", false), ("unreachable_within_constraints", true)] {
        for name in coverage[key].as_array().into_iter().flatten().filter_map(Value::as_str) {
            lints.push(dead_action(program, name, constrained || within));
        }
    }
    // The search is complete here, so an action of `next` it didn't list as unreachable is
    // one a reachable state takes.
    let missed: Vec<&str> = ["unreachable", "unreachable_within_constraints"]
        .iter()
        .flat_map(|k| coverage[*k].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    let steps = spock_engine::trace::step_actions(program);
    let taken: Vec<&str> =
        steps.iter().map(String::as_str).filter(|a| !missed.contains(a)).collect();
    // A guard goal no state meets is a candidate; the guard is redundant only where deleting
    // it changes nothing ([`crate::lint_guard`]).
    let mut models = None;
    for guard in coverage["guards"].as_array().into_iter().flatten() {
        let action = guard["action"].as_str().unwrap_or_default();
        if guard["status"] == "unreachable"
            && taken.contains(&action)
            && !is_domain_guard(program, action, &guard["at"])
        {
            let models = models.get_or_insert_with(|| Models::of(spec, program, budget));
            if let Some(measured) = models.deletable(action, guard) {
                lints.push(redundant_guard(guard, action, measured));
            }
        }
    }
    lints
}

/// Whether the guard at `at` is `p in S` for a parameter `p` of `action`: the action's
/// contract for an input from outside the set, which `next` never offers when it draws `p` from
/// `S`. A driver can still deliver such an input, so the guard isn't redundant for tests.
fn is_domain_guard(program: &Program, action: &str, at: &Value) -> bool {
    let Some(a) = program.actions.iter().find(|a| a.name == action) else { return false };
    let Some(path) = at["file"].as_str() else { return false };
    let Some(text) = std::fs::read_to_string(path).ok() else { return false };
    let (line, column) = (at["line"].as_u64().unwrap_or(0), at["column"].as_u64().unwrap_or(0));
    let mut found = false;
    a.body.visit(
        &mut |e| {
            if let spock_ir::ExprKind::Binary(spock_ir::BinOp::In, lhs, _) = &e.kind
                && let spock_ir::ExprKind::Local(l) = lhs.kind
                && l.index() < a.params as usize
                && program.files.get(e.span.file as usize).is_some_and(|f| f == path)
            {
                let (l2, c2) = spock_syntax::line_col(&text, e.span.lo);
                found |= l2 as u64 == line && c2 as u64 == column;
            }
        },
        &mut |_| {},
    );
    found
}

fn note(code: &'static str, message: String, fix: String) -> Lint {
    Lint {
        code,
        severity: "note",
        class: "coverage",
        message,
        location: None,
        fix,
        verify: String::new(),
        breaks: Vec::new(),
        measured: None,
    }
}

fn dead_action(program: &Program, name: &str, constrained: bool) -> Lint {
    let location = program.actions.iter().find(|a| a.name == name).and_then(|a| {
        let path = program.files.get(a.span.file as usize)?;
        let text = std::fs::read_to_string(path).ok()?;
        Some(Location::at(path, &text, a.span.lo))
    });
    let within = if constrained { " within the model's constraints" } else { "" };
    Lint {
        code: "dead-action",
        severity: "warning",
        class: "spec-bug",
        message: format!(
            "{name} is never taken: no reachable state{within} enables it, so no test drives \
             it and the invariants never see its steps"
        ),
        location,
        fix: format!(
            "find the guard or the initial state that keeps {name} off (`spock check --cover \
             guards` shows which `require` refuses it in every state), and fix it, or drop \
             {name} from `next` if the model is meant not to take it"
        ),
        verify: format!("`spock check --cover guards` no longer lists {name} under `unreachable`"),
        breaks: Vec::new(),
        measured: None,
    }
}

fn redundant_guard(guard: &Value, action: &str, measured: Value) -> Lint {
    let at = &guard["at"];
    let location = at["file"].as_str().map(|file| Location {
        file: file.to_string(),
        line: at["line"].as_u64().unwrap_or(0) as usize,
        column: at["column"].as_u64().unwrap_or(0) as usize,
    });
    let condition = guard["condition"].as_str().unwrap_or("?");
    let condition = condition.split_whitespace().collect::<Vec<_>>().join(" ");
    Lint {
        code: "redundant-guard",
        severity: "note",
        class: "simplify",
        message: format!(
            "`{condition}` never alone refuses {action}: in every reachable state where it is \
             false, another guard, or the way `next` calls {action}, refuses it too, so it \
             adds no behavior and no refusal test"
        ),
        location,
        fix: format!(
            "remove `{condition}` from {action}, or keep it as documentation; if it should \
             matter, find the input that ought to reach it and let `next` offer it"
        ),
        verify: format!(
            "checked: without it, each model of the file in `measured.models` gives the same \
             answer, distinct states and transitions{}; `spock check` on each model after the \
             edit shows the same",
            unchecked(&measured)
        ),
        breaks: vec![
            "an implementation test that probes this refusal directly has no spec goal".into(),
        ],
        measured: Some(measured),
    }
}

/// The models a deletion couldn't be checked in, as a clause of `verify`.
fn unchecked(measured: &Value) -> String {
    let names: Vec<&str> =
        measured["unchecked"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if names.is_empty() {
        String::new()
    } else {
        format!(" (not checked in {}: their searches didn't finish)", names.join(", "))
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
    } else if let Some((depth, a, b)) = equal_depth(&plain, &reduced, budget)
        && b > 0
    {
        // The budget stopped a search: compare the states each found within the deepest
        // level both finished. A symmetry's factor there is close to its final one; another
        // reduction's may still grow with depth, so this is a lower bound, not an estimate.
        out["at_depth"] = json!({
            "depth": depth,
            "without": a,
            "with": b,
            "factor": a as f64 / b as f64,
        });
    }
    out
}

/// The deepest level both searches finished, and the distinct states each had found by then.
fn equal_depth(a: &Report, b: &Report, budget: u64) -> Option<(usize, u64, u64)> {
    // A complete search's counts stop changing, and trailing equal levels are trimmed.
    let at = |r: &Report, i: usize| -> Option<u64> {
        let levels = &r.search.as_ref()?.distinct_by_depth;
        levels.get(i).copied().or_else(|| levels.last().copied().filter(|_| r.distinct < budget))
    };
    let deepest = |r: &Report| r.search.as_ref().map_or(0, |s| s.distinct_by_depth.len());
    let finished = |r: &Report| if r.distinct < budget { usize::MAX } else { deepest(r) };
    let depth = finished(a).min(finished(b)).min(deepest(a).max(deepest(b)));
    let i = depth.checked_sub(1)?;
    Some((depth, at(a, i)?, at(b, i)?))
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
pub(crate) fn answer(outcome: &Outcome) -> String {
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
            if let Some(d) = m.get("at_depth") {
                out += &format!(
                    "  measured: {:.1}x fewer states within depth {} ({} vs {}), the deepest \
                     level both finished before the budget\n",
                    d["factor"].as_f64().unwrap_or(0.0),
                    d["depth"],
                    d["without"],
                    d["with"]
                );
            }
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
