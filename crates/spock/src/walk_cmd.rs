//! `spock walk X.spock --seed N [--steps K] [--model NAME] [--json]`: a random walk through a
//! model, from an initial state, of at most K steps, each chosen at random among the steps
//! that change the state ([`spock_engine::walk`]). The walk is printed as `spock check --json`
//! prints a behavior, so its steps' actions and arguments are a test's inputs. It ends sooner
//! at a state with no step but stutters, and says so.
//!
//! The same binary, spec, model, seed and step count give the same walk; editing the spec may
//! change it. Keep a walk's inputs, not its seed.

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
    #[arg(long, value_name = "N")]
    seed: u64,
    /// The most steps the walk takes.
    #[arg(long, value_name = "K", default_value_t = 50)]
    steps: u32,
    /// Print the walk as JSON.
    #[arg(long)]
    json: bool,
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
    let walk = spock_engine::walk::Walk { seed: args.seed, steps: args.steps };
    let (report, coverage) = spock_engine::walk(&program, &options, walk);
    let color = in_color(&std::io::stdout());
    let sources =
        Sources { spec, source: &source, program: &program, files: &spock_report::Disk, color };
    let location = match &report.outcome {
        Outcome::Error { span: Some(span), .. } => span_location(&sources, *span),
        _ => None,
    };
    let code = ExitCode::from(u8::try_from(report.outcome.exit_code()).unwrap_or(SPEC_ERROR));
    let Some(coverage) = coverage.filter(|_| report.outcome == Outcome::Ok) else {
        if args.json {
            println!("{}", json::report(spec, &program, &report, location));
        } else {
            print!("{}", spock_report::check(&sources, &report));
        }
        return code;
    };
    let taken = coverage.depth;
    let stopped = if taken < args.steps as usize { "no_moves" } else { "limit" };
    if args.json {
        let text = json::coverage_report(spec, &program, &report, Some(&coverage), location);
        let full: serde_json::Value = serde_json::from_str(&text).expect("a report is JSON");
        let out = serde_json::json!({
            "version": full["version"],
            "spec": full["spec"],
            "model": full["model"],
            "seed": args.seed,
            "steps": args.steps,
            "taken": taken,
            "stopped": stopped,
            "trace": full["coverage"]["actions"][0]["trace"],
        });
        println!("{out}");
    } else {
        let (_, trace) = &coverage.witnesses[0];
        for (i, state) in trace.iter().enumerate().skip(1) {
            let name = state.action.map_or("?", |id| program.actions[id.index()].name.as_str());
            let args: Vec<String> =
                state.args.iter().map(|a| json::value_json(&program, a).to_string()).collect();
            println!("{i:>4} {name}({})", args.join(", "));
        }
        let why = if stopped == "limit" { "the step limit" } else { "a state with no move" };
        println!("walk seed {}: {taken} steps, stopped at {why}", args.seed);
    }
    code
}
