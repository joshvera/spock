//! How big a search of several logs is, and how much an ideal partial-order reduction could
//! save it (RFD0008 slice 3, RFD0017). A measurement, not an interface: `spock trace` has no
//! flag for it. See redteam/perf/multilog/README.md for the cases and the decision rule.
//!
//! usage: multilog_stats SPEC MODEL [--depth-first] NAME=PATH...
//!
//! Prints one JSON object: the outcome's kind, the seconds the measured search took (its
//! time includes the measuring), and the counters of [`spock_engine::trace::Stats`].

use spock_engine::trace::{Options, Outcome, Search};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: multilog_stats SPEC MODEL [--depth-first] NAME=PATH...";
    let [spec, model, rest @ ..] = &args[..] else {
        eprintln!("{usage}");
        std::process::exit(2);
    };
    let search =
        if rest.iter().any(|a| a == "--depth-first") { Search::Depth } else { Search::Breadth };
    let named: Vec<(&str, &str)> = rest
        .iter()
        .filter(|a| *a != "--depth-first")
        .map(|a| a.split_once('=').unwrap_or_else(|| panic!("{a}: give a log as NAME=PATH")))
        .collect();
    if named.is_empty() {
        eprintln!("{usage}");
        std::process::exit(2);
    }
    let source = std::fs::read_to_string(spec).unwrap_or_else(|e| panic!("{spec}: {e}"));
    let program = spock_types::load_all(spec, &source, Some(model))
        .unwrap_or_else(|d| panic!("{spec}: {}", d[0].message));
    let texts: Vec<String> = named
        .iter()
        .map(|(_, path)| std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}")))
        .collect();
    let files: Vec<spock_types::LogFile> = named
        .iter()
        .zip(&texts)
        .map(|(&(name, path), text)| spock_types::LogFile { name, path, text })
        .collect();
    let (logs, _) = spock_types::logs(&program, &files, spock_types::Sends::Once)
        .unwrap_or_else(|d| panic!("{}", d[0].message));
    let report = spock_engine::validate_logs_stats(&program, &logs, &Options::default(), search);
    let outcome = match &report.report.outcome {
        Outcome::Matches { .. } => "matches",
        Outcome::InvariantViolated { .. } => "invariant",
        Outcome::PropertyViolated { .. } => "step_property",
        Outcome::Diverges { .. } => "diverges",
        Outcome::Error { .. } => "error",
    };
    let stats = report.stats.expect("validate_logs_stats measures");
    let bound = stats.pairs as f64 / stats.reduced_pairs.max(1) as f64;
    println!(
        "{}",
        serde_json::json!({
            "search": if search == Search::Depth { "depth_first" } else { "breadth_first" },
            "outcome": outcome,
            "seconds": report.report.elapsed.as_secs_f64(),
            "stats": stats,
            "bound": if search == Search::Breadth { Some(bound) } else { None },
        })
    );
}
