//! `spock reach X.spock --inputs FILE [--model NAME] [--max-distinct N] [--json]`: replays a
//! behavior's inputs (a JSON array of `{action, args}`, or a case file whose inputs are all
//! expected `taken`) in a model from an initial state, then searches the model breadth-first,
//! for each place `i` of the replay, for a shortest behavior to a state the inputs from `i` on
//! replay from ([`spock_engine::walk::Reach`]). The search stops once it has found them all, so it costs
//! the states up to the deepest one's shortest depth, not the model's.
//!
//! A shrinker uses it to jump: a failing input's prefix up to its `i`th input can be swapped
//! for place `i`'s behavior, and the rest of the input still replays from there. Whether the
//! implementation still fails is for the shrinker to check.
//!
//! The JSON: `replayed`, how many inputs the model took; `paths`, for each place (the initial
//! state first), its shortest behavior as `spock check --json` writes a trace, or `null` if
//! the search stopped first; `complete`; and `stopped`, `null` or `max_distinct`. A model or
//! inputs it refuses give `refused`: `kind` (`symmetry`, `constraints`, `no_initial_state`,
//! `not_taken`, `ambiguous`), `at` (the 0-based input, for the last two) and `message`.
//!
//! Exit codes: 0 when every place was reached, 20 (the budget code, docs/exit-codes.md) when
//! `--max-distinct` stopped the search first, and 150 for refused inputs or models, an engine error or a spec error.

use std::process::ExitCode;

use spock_engine::Options;
use spock_report::json;

use crate::{SPEC_ERROR, load};

/// The exit code for a search `--max-distinct` stopped before it reached every place.
const INCOMPLETE: u8 = 20;

#[derive(Clone, Copy, clap::ValueEnum)]
enum Goal {
    Rest,
}

#[derive(clap::Args)]
pub struct ReachArgs {
    /// The `.spock` file.
    spec: String,
    /// The model to search, which a file with one model needn't name.
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// The inputs: a JSON array of `{"action": NAME, "args": [..]}`, or a case file
    /// (`spock check --cover F --cases DIR`), whose inputs must all be expected `taken` and
    /// whose model is the default.
    #[arg(long, value_name = "FILE")]
    inputs: String,
    /// What to search for at each place: only `rest` (a state the rest of the inputs replay
    /// from) is left. Kept so older callers that pass `--goal rest` still run.
    #[arg(long, value_enum, default_value_t = Goal::Rest, hide = true)]
    goal: Goal,
    /// Stop the search after this many distinct states.
    #[arg(long, value_name = "N")]
    max_distinct: Option<u64>,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
}

pub fn run(args: ReachArgs) -> ExitCode {
    let spec = args.spec.as_str();
    let read = std::fs::read_to_string(&args.inputs)
        .map_err(|e| e.to_string())
        .and_then(|text| {
            serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string())
        })
        .and_then(|json| match json {
            serde_json::Value::Object(_) => {
                let (model, inputs) = crate::cases::taken_inputs(json)?;
                Ok((Some(model), inputs))
            }
            serde_json::Value::Array(items) => {
                let inputs = items
                    .iter()
                    .map(|item| {
                        let action = item["action"].as_str().ok_or("an input without an action")?;
                        let args = match &item["args"] {
                            serde_json::Value::Null => serde_json::json!([]),
                            args => args.clone(),
                        };
                        Ok((action.to_string(), args))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                Ok((None, inputs))
            }
            _ => Err("the inputs are neither a JSON array nor a case file".to_string()),
        })
        .and_then(|(model, inputs)| match (model, args.model.clone()) {
            (Some(case), Some(asked)) if case != asked => {
                Err(format!("the case file is for model {case}, not {asked}"))
            }
            (case, asked) => Ok((asked.or(case), inputs)),
        });
    let (model, inputs) = match read {
        Ok(read) => read,
        Err(e) => {
            eprintln!("spock reach: reading {}: {e}", args.inputs);
            return ExitCode::from(SPEC_ERROR);
        }
    };
    let (_, program) = match load(spec, model.as_deref()) {
        Ok(loaded) => loaded,
        Err(not) => {
            if args.json {
                let json = json::spec_error(spec, model.as_deref(), &not.message, not.location);
                println!("{json}");
            }
            eprint!("{}", not.text);
            return ExitCode::from(SPEC_ERROR);
        }
    };
    let matches = |i: usize, action: spock_ir::ActionId, values: &[spock_engine::Value]| {
        let (name, want) = &inputs[i];
        if program.actions[action.index()].name != *name {
            return false;
        }
        let got: Vec<serde_json::Value> =
            values.iter().map(|v| json::value_json(&program, v)).collect();
        *want == serde_json::Value::Array(got)
    };
    let Goal::Rest = args.goal;
    let reach = spock_engine::walk::Reach {
        inputs: inputs.len(),
        matches: &matches,
        found: Default::default(),
    };
    let options =
        Options { progress: false, max_distinct: args.max_distinct, ..Options::default() };
    let report = spock_engine::reach(&program, &options, &reach);
    let found = reach.found.into_inner().expect("the reach");
    if let Some(why) = found.refused {
        if args.json {
            let out = serde_json::json!({
                "version": 1,
                "spec": spec,
                "model": program.model.name,
                "inputs": inputs.len(),
                "refused": {"kind": why.kind(), "at": why.at(), "message": why.message("reach")},
            });
            println!("{out}");
        }
        eprintln!("spock reach: {}", why.message("reach"));
        return ExitCode::from(SPEC_ERROR);
    }
    // A search the budget stopped still has what it found; any other stop is an error.
    match &report.outcome {
        spock_engine::Outcome::Ok => {}
        _ if found.budget_spent => {}
        spock_engine::Outcome::Error { message, .. } => {
            eprintln!("spock reach: {message}");
            return ExitCode::from(SPEC_ERROR);
        }
        other => {
            eprintln!(
                "spock reach: the initial states fail the check (exit {})",
                other.exit_code()
            );
            return ExitCode::from(SPEC_ERROR);
        }
    }
    let stopped = (!found.complete).then_some("max_distinct");
    if args.json {
        let paths: Vec<serde_json::Value> = found
            .paths
            .iter()
            .map(|p| p.as_ref().map_or(serde_json::Value::Null, |t| json::trace_json(&program, t)))
            .collect();
        let out = serde_json::json!({
            "version": 1,
            "spec": spec,
            "model": program.model.name,
            "inputs": inputs.len(),
            "replayed": found.replayed,
            "complete": found.complete,
            "distinct": report.distinct,
            "stopped": stopped,
            "paths": paths,
        });
        println!("{out}");
    } else {
        println!("replayed {} of {} inputs", found.replayed, inputs.len());
        for (i, path) in found.paths.iter().enumerate() {
            match path {
                Some(t) => println!("{i:>4}: shortest {}", t.len() - 1),
                None => println!("{i:>4}: not reached"),
            }
        }
        if stopped.is_some() {
            println!("stopped at --max-distinct {}", args.max_distinct.unwrap_or_default());
        }
    }
    if found.complete { ExitCode::SUCCESS } else { ExitCode::from(INCOMPLETE) }
}
