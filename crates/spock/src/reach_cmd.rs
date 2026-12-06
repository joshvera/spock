//! `spock reach X.spock --inputs FILE [--goal rest|state] [--model NAME] [--max-distinct N]
//! [--json]`: replays a
//! behavior's inputs (a pinned case: a JSON array of `{action, args}`) in a model from an
//! initial state, then searches the model breadth-first for a shortest behavior to each state
//! the replay went through ([`spock_engine::walk::Reach`]). The search stops once it has found
//! them all, so it costs the states up to the deepest one's shortest depth, not the model's.
//!
//! A shrinker uses it to jump: a failing input's prefix up to its `i`th input can be swapped
//! for the shortest behavior to the same model state, and the rest of the input still
//! replays from there. Whether the implementation still fails is for the shrinker to check.
//!
//! The JSON: `replayed`, how many inputs the model took (from the initial state that took the
//! most); `paths`, for each state of the replay (the initial one first), its shortest behavior
//! as `spock check --json` writes a trace, or `null` if the search stopped (at
//! `--max-distinct`) first; and `complete`.

use std::process::ExitCode;

use spock_engine::Options;
use spock_report::json;

use crate::{SPEC_ERROR, load};

#[derive(clap::Args)]
pub struct ReachArgs {
    /// The `.spock` file.
    spec: String,
    /// The model to search, which a file with one model needn't name.
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// The inputs: a JSON array of `{"action": NAME, "args": [..]}`.
    #[arg(long, value_name = "FILE")]
    inputs: String,
    /// What to search for at each place `i`: `rest` (the default), any state the inputs from
    /// `i` on replay from; or `state`, the state the replay is in after `i` inputs. Each
    /// place's shortest behavior, then the rest of the inputs, is a behavior of the model
    /// either way. `rest` is what shortens a shrinker's cases: on models that keep history,
    /// every state a walk reaches is already at its shortest depth.
    #[arg(long, value_name = "GOAL", default_value = "rest")]
    goal: String,
    /// Stop the search after this many distinct states.
    #[arg(long, value_name = "N")]
    max_distinct: Option<u64>,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
}

pub fn run(args: ReachArgs) -> ExitCode {
    let spec = args.spec.as_str();
    let inputs: Vec<(String, serde_json::Value)> = match std::fs::read_to_string(&args.inputs)
        .map_err(|e| e.to_string())
        .and_then(|text| {
            serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string())
        })
        .and_then(|json| {
            let items = json.as_array().ok_or("the inputs aren't a JSON array")?;
            items
                .iter()
                .map(|item| {
                    let action = item["action"].as_str().ok_or("an input without an action")?;
                    let args = match &item["args"] {
                        serde_json::Value::Null => serde_json::json!([]),
                        args => args.clone(),
                    };
                    Ok((action.to_string(), args))
                })
                .collect::<Result<Vec<_>, String>>()
        }) {
        Ok(inputs) => inputs,
        Err(e) => {
            eprintln!("spock reach: reading {}: {e}", args.inputs);
            return ExitCode::from(SPEC_ERROR);
        }
    };
    let (_, program) = match load(spec, args.model.as_deref()) {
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
    let matches = |i: usize, action: spock_ir::ActionId, values: &[spock_engine::Value]| {
        let (name, want) = &inputs[i];
        if program.actions[action.index()].name != *name {
            return false;
        }
        let got: Vec<serde_json::Value> =
            values.iter().map(|v| json::value_json(&program, v)).collect();
        *want == serde_json::Value::Array(got)
    };
    let goal = match args.goal.as_str() {
        "state" => spock_engine::walk::Goal::State,
        "rest" => spock_engine::walk::Goal::Rest,
        other => {
            eprintln!("spock reach: --goal is state or rest, not {other}");
            return ExitCode::from(SPEC_ERROR);
        }
    };
    let reach = spock_engine::walk::Reach {
        inputs: inputs.len(),
        matches: &matches,
        goal,
        found: Default::default(),
    };
    let options =
        Options { progress: false, max_distinct: args.max_distinct, ..Options::default() };
    let report = spock_engine::reach(&program, &options, &reach);
    let found = reach.found.into_inner().expect("the reach");
    let error = match &report.outcome {
        spock_engine::Outcome::Ok => None,
        // A search the budget stopped still has what it found.
        _ if !found.paths.is_empty() => Some(format!("{:?}", report.outcome)),
        other => {
            eprintln!("spock reach: {other:?}");
            return ExitCode::from(SPEC_ERROR);
        }
    };
    if args.json {
        let paths: Vec<serde_json::Value> = found
            .paths
            .iter()
            .map(|p| p.as_ref().map_or(serde_json::Value::Null, |t| json::trace_json(&program, t)))
            .collect();
        let out = serde_json::json!({
            "spec": spec,
            "model": program.model.name,
            "inputs": inputs.len(),
            "replayed": found.replayed,
            "complete": found.complete,
            "distinct": report.distinct,
            "stopped": error,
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
        if let Some(e) = error {
            println!("stopped: {e}");
        }
    }
    ExitCode::SUCCESS
}
