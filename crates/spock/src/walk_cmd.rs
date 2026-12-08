//! `spock walk X.spock --seed N [--steps K] [--model NAME] [--json]`: a random walk through a
//! model, from an initial state, of at most K steps, each chosen at random among the steps
//! that change the state, an action first and then one of its moves
//! ([`spock_engine::walk`]). The walk is printed as `spock check --json` prints a behavior,
//! so its steps' actions and arguments are a test's inputs. It ends sooner at a state with no
//! step but stutters, and says so: `stopped` is `limit` or `no_moves`. `ambiguous` lists the
//! steps whose input the model also takes to another state, which a replay can't pin.
//!
//! Exit codes: 0 for a walk, `spock check`'s for a problem in the initial states, and 150
//! for a model it refuses (a symmetry, constraints, no initial state) or a spec error.
//!
//! The default walk is W60 (eval 3c's A verdict): up to 60 steps, with action weights derived
//! from calibration walks of the model ([`crate::w60`]). `--uniform` picks uniformly, and
//! `--weight` gives the weights; `--show-weights` prints the derived ones.
//!
//! The same binary, spec, model, seed, step count and weights give the same walk; editing the
//! spec may change it, and the derived weights with it. Keep a walk's inputs, not its seed.

use std::process::ExitCode;

use spock_engine::{Options, Outcome};
use spock_report::{Sources, json};

use crate::{SPEC_ERROR, in_color, load, span_location};

#[derive(clap::Args)]
pub struct WalkArgs {
    /// The `.spock` file.
    spec: String,
    /// The model to walk, which a file with one model needn't name.
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// The walk's seed.
    #[arg(long, value_name = "N", required_unless_present = "show_weights")]
    seed: Option<u64>,
    /// The most steps the walk takes.
    #[arg(long, value_name = "K", default_value_t = crate::w60::STEPS)]
    steps: u32,
    /// Print the walk as JSON.
    #[arg(long)]
    json: bool,
    /// Weigh an action's pick: `ACTION=N` (the action's name, with or without its `Type::`).
    /// Unlisted actions weigh 1. Repeatable. Replaces the default walk's weights.
    #[arg(long = "weight", value_name = "ACTION=N")]
    weights: Vec<String>,
    /// Pick actions uniformly instead of with the default walk's weights (W60: derived from
    /// calibration walks of the model, seeds 1000 to 1099, see `--show-weights`).
    #[arg(long, conflicts_with = "weights")]
    uniform: bool,
    /// Print the default walk's weights for the model, how they were chosen, and exit.
    #[arg(long, conflicts_with_all = ["weights", "uniform", "arms"])]
    show_weights: bool,
    /// Also report each arm of the model's decisions and whether the walk took it. Every
    /// successor of each state the walk visits is computed, so an arm counts when the step to
    /// any of them took it, not only the step the walk chose.
    #[arg(long)]
    arms: bool,
}

pub fn run(args: WalkArgs) -> ExitCode {
    let spec = args.spec.as_str();
    let (source, program) = match load(spec, args.model.as_deref()) {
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
    // One worker: a walk explores one behavior, and only the initial states are searched.
    let options = Options { workers: 1, progress: false, ..Options::default() };
    let mut derived = None;
    let derive = args.weights.is_empty() && !args.uniform && (args.steps > 0 || args.show_weights);
    let weights = if derive {
        // The default walk: W60's weights for the model (eval 3c's A verdict); a walk of no
        // steps needs none. A model the calibration walks can't take falls back to uniform
        // picks, and says so.
        let cal = Options { progress: false, ..Options::default() };
        match crate::w60::derive(&program, &cal) {
            Ok(d) => {
                let w = d.weights.clone();
                derived = Some(Ok(d));
                w
            }
            Err(why) => {
                derived = Some(Err(why));
                Vec::new()
            }
        }
    } else {
        match parse_weights(&program, &args.weights) {
            Ok(w) => w,
            Err(message) => {
                eprintln!("spock walk: {message}");
                return ExitCode::from(SPEC_ERROR);
            }
        }
    };
    let weights_json = match &derived {
        Some(Ok(d)) => crate::w60::json(&program, d),
        Some(Err(why)) => serde_json::json!({"scheme": "uniform", "fallback": why}),
        None if args.uniform || args.weights.is_empty() => serde_json::json!({"scheme": "uniform"}),
        None => {
            let name = |id: spock_ir::ActionId| program.actions[id.index()].name.clone();
            let w: serde_json::Map<String, serde_json::Value> =
                weights.iter().map(|(a, n)| (name(*a), (*n).into())).collect();
            serde_json::json!({"scheme": "given", "weights": w})
        }
    };
    if args.show_weights {
        if args.json {
            println!("{weights_json}");
        } else {
            match &derived {
                Some(Ok(d)) => {
                    println!("default walk: {} ({} goals)", d.scheme, d.goals);
                    for (n, min, sum) in &d.scores {
                        println!("  {n:<10} min {min:>3}  sum {sum}");
                    }
                    for (a, w) in &d.weights {
                        println!("  {}={w}", program.actions[a.index()].name);
                    }
                }
                Some(Err(why)) => println!("default walk: uniform ({why})"),
                None => {}
            }
        }
        return match derived {
            Some(Err(_)) => ExitCode::from(SPEC_ERROR),
            _ => ExitCode::SUCCESS,
        };
    }
    if let Some(Err(why)) = &derived {
        eprintln!("spock walk: default weights unavailable, walking uniformly: {why}");
    }
    let walk = spock_engine::walk::Walk {
        seed: args.seed.unwrap_or_default(),
        steps: args.steps,
        weights,
        ..Default::default()
    };
    let (report, arms) = if args.arms {
        let (report, arms) = spock_engine::walk_arms(&program, &options, &walk);
        (report, Some(arms))
    } else {
        (spock_engine::walk(&program, &options, &walk), None)
    };
    let walked = walk.found.into_inner().expect("the walk");
    if let Some(why) = walked.refused {
        if args.json {
            let out = serde_json::json!({
                "version": 1,
                "spec": spec,
                "model": program.model.name,
                "refused": {"kind": why.kind(), "message": why.message("walk")},
            });
            println!("{out}");
        }
        eprintln!("spock walk: {}", why.message("walk"));
        return ExitCode::from(SPEC_ERROR);
    }
    let color = in_color(&std::io::stdout());
    let sources =
        Sources { spec, source: &source, program: &program, files: &spock_report::Disk, color };
    let location = match &report.outcome {
        Outcome::Error { span: Some(span), .. } => span_location(&sources, *span),
        _ => None,
    };
    if report.outcome != Outcome::Ok {
        if args.json {
            println!("{}", json::report(spec, &program, &report, location));
        } else {
            print!("{}", spock_report::check(&sources, &report));
        }
        return ExitCode::from(u8::try_from(report.outcome.exit_code()).unwrap_or(SPEC_ERROR));
    }
    let taken = walked.trace.len().saturating_sub(1);
    let arms = arms.map(|a| crate::arms::entries(&sources, &a, crate::arms::Untaken::NotWalked));
    if args.json {
        let mut out = serde_json::json!({
            "version": 1,
            "spec": spec,
            "model": program.model.name,
            "seed": args.seed.unwrap_or_default(),
            "steps": args.steps,
            "weights": weights_json,
            "taken": taken,
            "stopped": walked.stopped.name(),
            "ambiguous": walked.ambiguous,
            "trace": json::trace_json(&program, &walked.trace),
        });
        if let Some(arms) = arms {
            out["arms"] = arms.into();
        }
        println!("{out}");
    } else {
        for (i, state) in walked.trace.iter().enumerate().skip(1) {
            let name = state.action.map_or("?", |id| program.actions[id.index()].name.as_str());
            let args: Vec<String> =
                state.args.iter().map(|a| json::value_json(&program, a).to_string()).collect();
            let mark = if walked.ambiguous.contains(&i) { "  (ambiguous)" } else { "" };
            println!("{i:>4} {name}({}){mark}", args.join(", "));
        }
        let why = match walked.stopped {
            spock_engine::walk::Stopped::Limit => "the step limit",
            spock_engine::walk::Stopped::NoMoves => "a state with no move",
            // A violation is the outcome, reported above.
            spock_engine::walk::Stopped::Violated => "a violation",
        };
        println!("walk seed {}: {taken} steps, stopped at {why}", args.seed.unwrap_or_default());
        if let Some(arms) = &arms {
            print!("{}", crate::arms::text(arms));
        }
    }
    ExitCode::SUCCESS
}

/// `ACTION=N` weights (the action's name, with or without its `Type::`), as action ids.
pub fn parse_weights(
    program: &spock_ir::Program,
    weights: &[String],
) -> Result<Vec<(spock_ir::ActionId, u32)>, String> {
    let mut out = Vec::new();
    for w in weights {
        let (name, n) =
            w.split_once('=').ok_or_else(|| format!("a weight is ACTION=N, got {w}"))?;
        let n: u32 = n.parse().map_err(|_| format!("weight {w}: {n} is not a whole number"))?;
        let ids: Vec<_> = program
            .actions
            .iter()
            .enumerate()
            .filter(|(_, a)| a.name == name || a.name.rsplit("::").next() == Some(name))
            .map(|(i, _)| spock_ir::ActionId(i as u32))
            .collect();
        if ids.is_empty() {
            return Err(format!("weight {w}: no action {name}"));
        }
        out.extend(ids.into_iter().map(|id| (id, n)));
    }
    Ok(out)
}
