//! Case files (RFD0016): what `spock check --cover F --cases DIR` writes, and what `spock cases
//! check DIR` re-checks against the spec.
//!
//! Every goal of a coverage report gets an `id`: twelve hex digits of a digest of the model's
//! name, the goal's family and action, the source text it is about (a require's condition, a
//! write's expression and its wrong version, a condition row's values), and its place among the
//! goals of the same action with the same text. Text that parses as an expression is digested
//! as its syntax tree, so spacing, comments and redundant parentheses keep the id. An edit
//! elsewhere in the spec keeps the id; an edit of what the goal's own text says makes it a new
//! goal.
//!
//! `DIR/<id>.json` is one goal's case: `{version, spec, model, goal, family, action, describes,
//! source, drivable, inputs: [{action, args, expect}]}`, where `expect` is `taken`, `refused`
//! or `either` (a hidden step, which a driver can neither give nor wait for, so a case with one is
//! `drivable: false`). A case is never replaced: if a later run gives a goal different inputs,
//! the old case is kept and the run exits 21. `DIR/goals.json` is the manifest: every goal the
//! last run of each family had, its status, and its case file if there is one.

use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;

use serde_json::{Value, json};

use crate::{SPEC_ERROR, load};

/// The exit code of a case that conflicts with the spec, or with what a run now gives.
pub(crate) const CASE_CONFLICT: u8 = 21;

/// The manifest's file name.
const MANIFEST: &str = "goals.json";

/// The case files' format.
const VERSION: u64 = 1;

/// FNV-1a: small, and the same on every platform and build, as an id must be.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// `text` with every run of whitespace one space, so reformatting keeps an id.
fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What an id digests of a goal's source text: its syntax tree when the text is an expression,
/// so spacing, comments and redundant parentheses (which the tree doesn't keep) don't change
/// the id (issue #71); else the whitespace-normalized text.
fn canonical(text: &str) -> String {
    match spock_syntax::parse_expr(text) {
        Ok(expr) => without_spans(&format!("{expr:?}")),
        Err(_) => normalize(text),
    }
}

/// A syntax tree's `Debug` text without its spans: `span: Span { lo: 3, hi: 9 }`.
fn without_spans(debug: &str) -> String {
    const SPAN: &str = "span: Span { lo: ";
    let mut out = String::with_capacity(debug.len());
    let mut rest = debug;
    while let Some(at) = rest.find(SPAN) {
        out.push_str(&rest[..at]);
        rest = &rest[at + SPAN.len()..];
        // Skip `N, hi: N }`.
        let end = rest.find('}').map_or(rest.len(), |i| i + 1);
        rest = &rest[end..];
        out.push_str("span");
    }
    out.push_str(rest);
    out
}

/// Every goal of `coverage`, by family, in report order: its entry and its identifying text.
/// Condition goals are the rows of each decision.
fn goal_keys(coverage: &Value) -> Vec<(&'static str, Vec<String>)> {
    let s = |v: &Value| v.as_str().map(normalize).unwrap_or_else(|| v.to_string());
    let code = |v: &Value| v.as_str().map(canonical).unwrap_or_else(|| v.to_string());
    let mut keys = Vec::new();
    for e in coverage["actions"].as_array().into_iter().flatten() {
        keys.push(("action", vec![s(&e["action"])]));
    }
    for e in coverage["guards"].as_array().into_iter().flatten() {
        keys.push(("guard", vec![s(&e["action"]), code(&e["condition"])]));
    }
    for d in coverage["conditions"].as_array().into_iter().flatten() {
        for row in d["rows"].as_array().into_iter().flatten() {
            let key = vec![s(&d["action"]), code(&d["condition"]), row["values"].to_string()];
            keys.push(("condition", key));
        }
    }
    for e in coverage["arms"].as_array().into_iter().flatten() {
        keys.push(("arm", vec![s(&e["kind"]), code(&e["decision"]), e["arm"].to_string()]));
    }
    for e in coverage["writes"].as_array().into_iter().flatten() {
        keys.push((
            "write",
            vec![s(&e["action"]), code(&e["expression"]), s(&e["op"]), code(&e["with"])],
        ));
    }
    keys
}

/// The id of each goal of `coverage`, in [`goal_keys`]' order.
pub(crate) fn ids(model: &str, coverage: &Value) -> Result<Vec<String>, String> {
    let mut seen: std::collections::HashMap<(String, Vec<String>), usize> = Default::default();
    let mut taken: std::collections::HashMap<String, Vec<String>> = Default::default();
    let mut out = Vec::new();
    for (family, key) in goal_keys(coverage) {
        let n = seen.entry((family.to_string(), key.clone())).or_default();
        let occurrence = *n;
        *n += 1;
        let mut text = format!("{model}\0{family}");
        for part in &key {
            text.push('\0');
            text.push_str(part);
        }
        text.push_str(&format!("\0{occurrence}"));
        let id = format!("{:012x}", fnv1a(text.as_bytes()) >> 16);
        let mut full = vec![family.to_string()];
        full.extend(key);
        if let Some(other) = taken.insert(id.clone(), full.clone())
            && other != full
        {
            return Err(format!("two goals have the id {id}: {other:?} and {full:?}"));
        }
        out.push(id);
    }
    Ok(out)
}

/// Adds an `id` to every goal of `coverage` (each row of a condition decision).
pub(crate) fn add_ids(model: &str, coverage: &mut Value) -> Result<(), String> {
    let mut ids = ids(model, coverage)?.into_iter();
    let mut set = |e: &mut Value| {
        if let Some(map) = e.as_object_mut() {
            map.insert("id".into(), ids.next().expect("an id per goal").into());
        }
    };
    // `get_mut`, not indexing: indexing a missing family would add it as `null`.
    let mut family =
        |key: &str| coverage.get_mut(key).and_then(Value::as_array_mut).map(std::mem::take);
    let (mut actions, mut guards, mut conditions, mut writes) =
        (family("actions"), family("guards"), family("conditions"), family("writes"));
    actions.iter_mut().flatten().for_each(&mut set);
    guards.iter_mut().flatten().for_each(&mut set);
    for d in conditions.iter_mut().flatten() {
        if let Some(rows) = d.get_mut("rows").and_then(Value::as_array_mut) {
            rows.iter_mut().for_each(&mut set);
        }
    }
    writes.iter_mut().flatten().for_each(&mut set);
    for (key, goals) in
        [("actions", actions), ("guards", guards), ("conditions", conditions), ("writes", writes)]
    {
        if let Some(goals) = goals {
            coverage[key] = Value::Array(goals);
        }
    }
    Ok(())
}

/// One goal of a run: what the manifest lists, and its case's inputs if it has one.
struct Goal {
    id: String,
    family: &'static str,
    action: Value,
    describes: Value,
    status: String,
    inputs: Option<Vec<Value>>,
}

/// The goals of a coverage report that [`add_ids`] gave ids, with their cases' inputs.
fn goals(coverage: &Value) -> Vec<Goal> {
    // A step a driver neither gives nor waits for (F0011): its case can't say it is taken.
    let roles = coverage["roles"].as_object().into_iter().flatten();
    let hidden: Vec<&str> =
        roles.filter(|(_, role)| role["seen"] == "hidden").map(|(name, _)| name.as_str()).collect();
    let input = |step: &Value, expect: &str| {
        let action = step["action"].as_str().unwrap_or_default();
        let expect = if hidden.contains(&action) { "either" } else { expect };
        let args = if step["args"].is_null() { json!([]) } else { step["args"].clone() };
        json!({ "action": step["action"], "args": args, "expect": expect })
    };
    let trace = |e: &Value| -> Vec<Value> {
        let steps = e["trace"].as_array().into_iter().flatten();
        steps.filter(|step| step["action"].is_string()).map(|step| input(step, "taken")).collect()
    };
    let status = |e: &Value| e["status"].as_str().unwrap_or("reached").to_string();
    let mut out = Vec::new();
    let mut goal = |e: &Value, action: &Value, family, describes: Value, inputs| {
        out.push(Goal {
            id: e["id"].as_str().expect("an id").to_string(),
            family,
            action: action.clone(),
            describes,
            status: status(e),
            inputs,
        })
    };
    for e in coverage["actions"].as_array().into_iter().flatten() {
        goal(e, &e["action"], "action", e["action"].clone(), Some(trace(e)));
    }
    for e in coverage["guards"].as_array().into_iter().flatten() {
        let inputs = (!e["probe"].is_null()).then(|| {
            let mut steps = trace(e);
            steps.push(input(&e["probe"], "refused"));
            steps
        });
        goal(e, &e["action"], "guard", e["condition"].clone(), inputs);
    }
    for d in coverage["conditions"].as_array().into_iter().flatten() {
        for row in d["rows"].as_array().into_iter().flatten() {
            let inputs = (!row["probe"].is_null() && row["status"] == "reached").then(|| {
                let mut steps = trace(row);
                let expect = if row["outcome"] == true { "taken" } else { "refused" };
                steps.push(input(&row["probe"], expect));
                steps
            });
            let describes = json!({ "condition": d["condition"], "values": row["values"] });
            goal(row, &d["action"], "condition", describes, inputs);
        }
    }
    for e in coverage["writes"].as_array().into_iter().flatten() {
        let inputs = (!e["input"].is_null()).then(|| {
            let mut steps = trace(e);
            steps.push(input(&e["input"], "taken"));
            steps
        });
        let describes = json!({ "expression": e["expression"], "with": e["with"] });
        goal(e, &e["action"], "write", describes, inputs);
    }
    out
}

/// What writing the cases did, by file name.
#[derive(Default)]
pub(crate) struct Written {
    written: Vec<String>,
    identical: Vec<String>,
    /// Cases already there whose inputs this run gives differently: kept, and exit 21.
    pub(crate) conflicts: Vec<String>,
}

impl Written {
    pub(crate) fn summary(&self, dir: &Path, missed: usize, depth: usize) -> String {
        let mut text = format!(
            "wrote {} new case{} to {} ({} already there",
            self.written.len(),
            if self.written.len() == 1 { "" } else { "s" },
            dir.display(),
            self.identical.len() + self.conflicts.len()
        );
        if !self.conflicts.is_empty() {
            text += &format!(", {} different", self.conflicts.len());
        }
        text += ")";
        if missed > 0 {
            text += &format!(
                "; {missed} goal{} not reached within the budget (no witness of {depth} inputs \
                 or fewer) have no case yet",
                if missed == 1 { "" } else { "s" }
            );
        }
        text
    }

    pub(crate) fn json(&self, dir: &Path) -> Value {
        json!({
            "dir": dir.display().to_string(),
            "written": self.written,
            "identical": self.identical,
            "conflicts": self.conflicts,
        })
    }
}

/// Writes `text` to `path` whole, via a file of its own: a run killed while writing leaves no
/// half a file. With `replace`, an existing file is replaced; without, it is an error
/// ([`std::io::ErrorKind::AlreadyExists`]).
fn write_whole(path: &Path, text: &str, replace: bool) -> std::io::Result<()> {
    let dir = path.parent().expect("a file in a directory");
    let name = path.file_name().expect("a file name").to_string_lossy();
    let temp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let written = std::fs::File::create(&temp)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| {
            if replace { std::fs::rename(&temp, path) } else { std::fs::hard_link(&temp, path) }
        });
    let _ = std::fs::remove_file(&temp);
    written
}

/// Writes the cases and the manifest of a `--cover` run to `dir`. A case already there is
/// kept: with the same inputs it's skipped; with different inputs it's a conflict. A run the
/// budget stopped writes what it reached, the same cases a full run writes, so a larger budget
/// only adds files. The manifest keeps the goals of families this run didn't cover.
pub(crate) fn write(
    dir: &Path,
    spec: &str,
    model: &str,
    families: &[&str],
    coverage: &Value,
) -> Result<Written, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let manifest_path = dir.join(MANIFEST);
    let old: Option<Value> = match std::fs::read_to_string(&manifest_path) {
        Ok(text) => Some(
            serde_json::from_str(&text)
                .map_err(|e| format!("reading {}: {e}", manifest_path.display()))?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("reading {}: {e}", manifest_path.display())),
    };
    if let Some(old) = &old
        && old["model"] != model
    {
        return Err(format!(
            "{} holds the cases of model {}, not {model}: give each model its own directory",
            dir.display(),
            old["model"]
        ));
    }
    let mut out = Written::default();
    let mut listed = Vec::new();
    for goal in goals(coverage) {
        let name = format!("{}.json", goal.id);
        let path = dir.join(&name);
        if let Some(inputs) = &goal.inputs {
            let drivable = inputs.iter().all(|i| i["expect"] != "either");
            let case = json!({
                "version": VERSION,
                "spec": spec,
                "model": model,
                "goal": goal.id,
                "family": goal.family,
                "action": goal.action,
                "describes": goal.describes,
                "source": "generated",
                "drivable": drivable,
                "inputs": inputs,
            });
            let text = serde_json::to_string_pretty(&case).expect("a case is JSON") + "\n";
            match write_whole(&path, &text, false) {
                Ok(()) => out.written.push(name.clone()),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Only the inputs and their expectations decide: the spec's path or
                    // the text of the goal may be spelled differently by another run.
                    let kept: Option<Value> = std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|t| serde_json::from_str(&t).ok());
                    if kept.is_some_and(|k| k["inputs"] == case["inputs"]) {
                        out.identical.push(name.clone());
                    } else {
                        out.conflicts.push(name.clone());
                    }
                }
                Err(e) => return Err(format!("writing {}: {e}", path.display())),
            }
        }
        listed.push(json!({
            "id": goal.id,
            "family": goal.family,
            "action": goal.action,
            "describes": goal.describes,
            "status": goal.status,
            "case": path.exists().then_some(name),
        }));
    }
    for (family, key) in [
        ("action", "unreachable"),
        ("action", "unreachable_within_constraints"),
        ("action", "budget_exhausted"),
    ] {
        for action in coverage[key].as_array().into_iter().flatten() {
            listed.push(json!({
                "family": family,
                "action": action,
                "describes": action,
                "status": key,
                "case": null,
            }));
        }
    }
    let kept = old
        .as_ref()
        .and_then(|o| o["goals"].as_array())
        .into_iter()
        .flatten()
        .filter(|g| !families.contains(&g["family"].as_str().unwrap_or_default()))
        .cloned();
    let goals: Vec<Value> = kept.chain(listed).collect();
    let manifest = json!({
        "version": VERSION,
        "spec": spec,
        "model": model,
        "complete": coverage["complete"],
        // Goals a cap kept out of this run's families: they have no case, and no entry.
        "truncated": coverage.get("truncated").cloned().unwrap_or(json!([])),
        "goals": goals,
    });
    let text = serde_json::to_string_pretty(&manifest).expect("a manifest is JSON") + "\n";
    write_whole(&manifest_path, &text, true)
        .map_err(|e| format!("writing {}: {e}", manifest_path.display()))?;
    Ok(out)
}

#[derive(clap::Args)]
pub struct CasesArgs {
    #[command(subcommand)]
    command: CasesCommand,
}

#[derive(clap::Subcommand)]
enum CasesCommand {
    /// Re-check each case in DIR against the spec: from some initial state, the model must
    /// take every input the case expects taken and refuse every input it expects refused.
    /// Exits 0 when every case agrees, 21 when one conflicts, and 150 for an error.
    Check(CheckArgs),
}

#[derive(clap::Args)]
struct CheckArgs {
    /// The directory `spock check --cover F --cases DIR` wrote.
    dir: std::path::PathBuf,
    /// The `.spock` file, if not the one the manifest names.
    #[arg(long, value_name = "FILE")]
    spec: Option<String>,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
    /// Worker threads for checking the initial states.
    #[arg(long, value_name = "N")]
    workers: Option<usize>,
}

pub fn run(args: CasesArgs) -> ExitCode {
    match args.command {
        CasesCommand::Check(args) => check(&args),
    }
}

/// A case file, as [`write`] writes it. Anything else in the file is an error, so a typo or a
/// file from another tool is never read as a case that agrees.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseFile {
    version: u64,
    spec: String,
    model: String,
    goal: String,
    #[allow(dead_code)]
    family: String,
    #[allow(dead_code)]
    action: Value,
    #[allow(dead_code)]
    describes: Value,
    #[allow(dead_code)]
    source: String,
    #[allow(dead_code)]
    drivable: bool,
    inputs: Vec<CaseInput>,
}

/// A case file's model and inputs, for a command that replays them as taken (`spock reach
/// --inputs`). An input expected `refused` or `either` is an error: such a case isn't a
/// behavior of the model.
pub(crate) fn taken_inputs(json: Value) -> Result<(String, Vec<(String, Value)>), String> {
    let case: CaseFile = serde_json::from_value(json).map_err(|e| format!("a case file: {e}"))?;
    let inputs = case
        .inputs
        .into_iter()
        .enumerate()
        .map(|(i, input)| match input.expect {
            CaseExpect::Taken => Ok((input.action, Value::Array(input.args))),
            other => {
                Err(format!("input {i} ({}) is expected {}, not taken", input.action, other.name()))
            }
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((case.model, inputs))
}

/// One input of a case.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseInput {
    action: String,
    args: Vec<Value>,
    expect: CaseExpect,
}

#[derive(serde::Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum CaseExpect {
    Taken,
    Refused,
    Either,
}

impl CaseExpect {
    fn engine(self) -> spock_engine::walk::Expect {
        use spock_engine::walk::Expect;
        match self {
            CaseExpect::Taken => Expect::Taken,
            CaseExpect::Refused => Expect::Refused,
            CaseExpect::Either => Expect::Either,
        }
    }

    fn name(self) -> &'static str {
        match self {
            CaseExpect::Taken => "taken",
            CaseExpect::Refused => "refused",
            CaseExpect::Either => "either",
        }
    }
}

/// The manifest, as [`write`] writes it.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u64,
    spec: String,
    model: String,
    #[allow(dead_code)]
    complete: Value,
    #[allow(dead_code)]
    #[serde(default)]
    truncated: Value,
    #[allow(dead_code)]
    goals: Vec<Value>,
}

/// Reads a JSON file into `T`, saying which file failed and why.
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("reading {}: {e}", path.display()))
}

fn check(args: &CheckArgs) -> ExitCode {
    let fail = |message: String| {
        eprintln!("spock cases check: {message}");
        ExitCode::from(SPEC_ERROR)
    };
    let manifest_path = args.dir.join(MANIFEST);
    let manifest: Manifest = match read_json(&manifest_path) {
        Ok(m) => m,
        Err(e) => return fail(e),
    };
    if manifest.version != VERSION {
        return fail(format!(
            "{} is version {}; this spock reads version {VERSION}",
            manifest_path.display(),
            manifest.version
        ));
    }
    let model = Some(manifest.model.clone());
    let spec = args.spec.clone().unwrap_or_else(|| manifest.spec.clone());
    let (_, program) = match load(&spec, model.as_deref()) {
        Ok(loaded) => loaded,
        Err(not) => {
            eprint!("{}", not.text);
            return ExitCode::from(SPEC_ERROR);
        }
    };
    let mut names: Vec<String> = match std::fs::read_dir(&args.dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".json") && n != MANIFEST && !n.starts_with('.'))
            .collect(),
        Err(e) => return fail(format!("reading {}: {e}", args.dir.display())),
    };
    names.sort();
    let mut agree = Vec::new();
    let mut conflicts = Vec::new();
    for name in &names {
        let path = args.dir.join(name);
        let case: CaseFile = match read_json(&path) {
            Ok(c) => c,
            Err(e) => return fail(e),
        };
        // A case must be one this run of the manifest wrote: the same format, model and spec
        // (as the manifest names it, whatever `--spec` reads), and some inputs to check.
        let problem = if case.version != VERSION {
            Some(format!("is version {}; this spock reads version {VERSION}", case.version))
        } else if case.model != manifest.model {
            Some(format!("is a case of model {}, not {}", case.model, manifest.model))
        } else if case.spec != manifest.spec {
            Some(format!("is a case of {}, not {}", case.spec, manifest.spec))
        } else if case.inputs.is_empty() {
            Some("has no inputs".into())
        } else if format!("{}.json", case.goal) != *name {
            Some(format!("names goal {}, but its file name says otherwise", case.goal))
        } else {
            None
        };
        if let Some(problem) = problem {
            return fail(format!("{} {problem}", path.display()));
        }
        let inputs = &case.inputs;
        let expects: Vec<_> = inputs.iter().map(|i| i.expect.engine()).collect();
        let matches = |i: usize, action: spock_ir::ActionId, values: &[spock_engine::Value]| {
            let input = &inputs[i];
            if program.actions[action.index()].name != input.action {
                return false;
            }
            let got: Vec<Value> =
                values.iter().map(|v| spock_report::json::value_json(&program, v)).collect();
            input.args == got
        };
        let replay = spock_engine::walk::Replay {
            expect: &expects,
            matches: &matches,
            found: Default::default(),
        };
        let mut options = spock_engine::Options { progress: false, ..Default::default() };
        if let Some(n) = args.workers {
            options.workers = n;
        }
        let report = spock_engine::replay(&program, &options, &replay);
        match &report.outcome {
            spock_engine::Outcome::Ok => {}
            spock_engine::Outcome::Error { message, .. } => {
                return fail(format!("replaying {}: {message}", path.display()));
            }
            // The initial states break an invariant or a property: the spec has a bug to fix
            // before its cases mean anything.
            _ => {
                return fail(format!(
                    "replaying {}: the model's initial states fail its checks; run spock check",
                    path.display()
                ));
            }
        }
        match *replay.found.lock().expect("the replay") {
            None => agree.push(name.clone()),
            Some(d) => {
                let input = &inputs[d.input];
                let why = format!(
                    "input {} ({} {}) expects {}, but the model {} it",
                    d.input + 1,
                    input.action,
                    Value::Array(input.args.clone()),
                    input.expect.name(),
                    if d.taken { "takes" } else { "refuses" },
                );
                conflicts.push((name.clone(), d.input, why));
            }
        }
    }
    if args.json {
        let conflicts: Vec<Value> = conflicts
            .iter()
            .map(|(case, input, why)| json!({ "case": case, "input": input, "why": why }))
            .collect();
        let out = json!({
            "spec": spec,
            "model": program.model.name,
            "cases": names.len(),
            "agree": agree,
            "conflicts": conflicts,
        });
        println!("{out}");
    } else {
        for (case, _, why) in &conflicts {
            println!("conflict {case}: {why}");
        }
        println!(
            "{} of {} case{} agree with {spec}",
            agree.len(),
            names.len(),
            if names.len() == 1 { "" } else { "s" }
        );
    }
    if conflicts.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(CASE_CONFLICT) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_ignores_whitespace_and_counts_repeats() {
        let report = |cond: &str| {
            json!({ "guards": [
                { "action": "S::a", "condition": cond },
                { "action": "S::a", "condition": "x" },
                { "action": "S::a", "condition": "x" },
            ]})
        };
        let a = ids("m", &report("self.x  ==\n 1")).unwrap();
        let b = ids("m", &report("self.x == 1")).unwrap();
        assert_eq!(a, b);
        assert_ne!(a[1], a[2], "the same text twice is two goals");
        assert_ne!(ids("other", &report("self.x == 1")).unwrap(), b, "the model is in the id");
        assert_eq!(a[0].len(), 12);
    }

    #[test]
    fn an_id_ignores_comments_and_redundant_parentheses() {
        // Issue #71: each of these is the same condition as `self.tm_state == Init`.
        let id = |cond: &str| {
            ids("m", &json!({ "guards": [{ "action": "S::a", "condition": cond }] })).unwrap()
        };
        let plain = id("self.tm_state == Init");
        for same in [
            "self.tm_state==Init",
            "self . tm_state == Init",
            "(self.tm_state == Init)",
            "self.tm_state /* c */ == Init",
            "self.tm_state // c\n == Init",
            "((self.tm_state) == (Init))",
        ] {
            assert_eq!(id(same), plain, "{same}");
        }
        for other in ["self.tm_state != Init", "self.tm_state == Done", "(a || b) && c"] {
            assert_ne!(id(other), plain, "{other}");
        }
        // Parentheses that change the meaning change the id.
        assert_ne!(id("(a || b) && c"), id("a || (b && c)"));
    }

    #[test]
    fn the_id_format_is_pinned() {
        // Case files, pins and lint goldens are keyed by ids: a change to what an id digests
        // must be deliberate, and changes this value. The syntax tree's `Debug` text is part
        // of the digest, so a change to `spock_syntax::ast`'s shape fails here too.
        let ids = ids("m", &json!({ "guards": [{ "action": "S::a", "condition": "x == 1" }] }));
        assert_eq!(ids.unwrap(), ["8ceb91b8b2ea"]);
    }
}
