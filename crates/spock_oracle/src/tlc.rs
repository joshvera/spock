//! Running TLC and reading its answer.

use std::path::{Path, PathBuf};

use crate::{
    answer::{Answer, Kind},
    tla::{Checker, Model, Scratch},
};

/// The Java system property that turns on TLC's action composition.
const ACTION_COMPOSITION: &str = "-Dtlc2.tool.impl.Tool.cdot=true";

pub struct Tlc {
    pub jar: PathBuf,
    pub java: PathBuf,
    /// Where TLC finds modules it doesn't ship, after its own jar.
    pub class_path: Vec<PathBuf>,
}

impl Tlc {
    /// The version TLC prints first, which names its build, or why there is none.
    pub fn version(&self) -> String {
        std::process::Command::new(&self.java)
            .arg("-cp")
            .arg(&self.jar)
            .arg("tlc2.TLC")
            .output()
            .map_err(|err| format!("running {} failed: {err}", self.java.display()))
            .and_then(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .find(|line| line.starts_with("TLC2 Version "))
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{} printed no version", self.jar.display()))
            })
            .unwrap_or_else(|why| format!("unknown: {why}"))
    }
}

impl Checker for Tlc {
    fn tools(&self) -> Vec<&Path> {
        std::iter::once(&self.jar).chain(&self.class_path).map(PathBuf::as_path).collect()
    }

    /// What TLC prints checking the model. TLC runs with one worker, since with several its
    /// depth is an estimate and its counterexample may not be a shortest one.
    fn output(&self, model: &Model) -> Result<String, String> {
        let scratch = Scratch::new("tlc")?;
        let cfg = model.config(&scratch)?;
        let class_path =
            std::env::join_paths(self.tools()).map_err(|err| format!("TLC's class path: {err}"))?;
        let output = std::process::Command::new(&self.java)
            .current_dir(scratch.path())
            .arg("-XX:+UseParallelGC")
            .args(model.action_composition.then_some(ACTION_COMPOSITION))
            .arg("-cp")
            .arg(class_path)
            .arg("tlc2.TLC")
            .args([
                "-workers",
                "1",
                "-lncheck",
                "final",
                "-cleanup",
                "-noGenerateSpecTE",
                "-metadir",
            ])
            .arg(scratch.path().join("meta"))
            .arg("-config")
            .arg(cfg)
            .arg(&model.tla)
            .output()
            .map_err(|err| format!("running {} failed: {err}", self.java.display()))?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn parse(&self, output: &str) -> Answer {
        parse(output)
    }
}

/// The name of the property TLC says is violated, from what follows "Property ". TLC names
/// a part of a formula by where it is instead, such as a refined spec's `[][Next]_vars`:
/// "line 33, col 5 to line 33, col 24 of module abstract", which names no property.
fn property_name(rest: &str) -> Option<String> {
    if rest.starts_with("line ") && rest.contains(" of module ") {
        return None;
    }
    rest.split(' ').next().map(str::to_owned)
}

/// TLC's answer, from what it printed.
pub fn parse(stdout: &str) -> Answer {
    let number = |line: &str, before: &str| -> Option<u64> {
        let end = line.find(before)?;
        line[..end].split_whitespace().last()?.replace(',', "").parse().ok()
    };
    let mut answer = Answer::not_run(String::new());
    let mut message = None;
    let mut trace = 0;
    for line in stdout.lines() {
        let line = line.trim_end();
        if line.contains("states generated,") && line.contains("distinct states found") {
            answer.distinct = number(line, " distinct states found");
            answer.generated = number(line, " states generated");
        } else if let Some(depth) =
            line.strip_prefix("The depth of the complete state graph search is ")
        {
            answer.depth = depth.trim_end_matches('.').parse().ok();
        } else if line == "Model checking completed. No error has been found." {
            answer.kind = Kind::Ok;
        } else if let Some(rest) = line.strip_prefix("Error: Invariant ") {
            answer.kind = Kind::Invariant;
            if let Some(name) = rest.strip_suffix(" is violated by the initial state:") {
                // TLC prints the state without a "State 1:" line.
                answer.name = Some(name.to_owned());
                trace = trace.max(1);
            } else {
                answer.name = rest.strip_suffix(" is violated.").map(str::to_owned);
            }
        } else if let Some(rest) = line.strip_prefix("Error: Action property ") {
            answer.kind = Kind::StepProperty;
            answer.name = property_name(rest);
        } else if let Some(rest) = line.strip_prefix("Error: Property ") {
            // A temporal property false of an initial state, such as a refined spec's Init.
            answer.kind = Kind::Temporal;
            answer.name = property_name(rest);
            trace = trace.max(1);
        } else if line.starts_with("Error: Temporal properties were violated") {
            answer.kind = Kind::Temporal;
        } else if let Some(rest) = line.strip_prefix("Error: Temporal property ") {
            // One property violated: "Temporal property ErrorTemporal was violated."
            answer.kind = Kind::Temporal;
            answer.name = property_name(rest);
        } else if line == "Error: Deadlock reached." {
            answer.kind = Kind::Deadlock;
        } else if line.starts_with("Error: Assumption ") {
            answer.kind = Kind::Assumption;
            answer.name = Some(line.trim_start_matches("Error: ").to_owned());
        } else if let Some(state) = line.strip_prefix("State ") {
            if let Some(n) = state.split(':').next().and_then(|n| n.parse::<u64>().ok()) {
                trace = trace.max(n);
            }
        } else if line.starts_with("Error: ") && message.is_none() && answer.kind == Kind::NotRun {
            message = Some(line.trim_start_matches("Error: ").to_owned());
        }
    }
    if trace > 0 && answer.kind != Kind::Ok {
        answer.trace = Some(trace);
    }
    if answer.kind == Kind::NotRun {
        if let Some(message) = message {
            answer.kind = Kind::Error;
            answer.message = Some(message);
        } else {
            let tail: Vec<&str> = stdout.lines().rev().take(3).collect();
            answer.message = Some(format!(
                "TLC gave no verdict: {}",
                tail.into_iter().rev().collect::<Vec<_>>().join(" / ")
            ));
        }
    } else {
        answer.message = None;
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_violation_and_its_trace() {
        let out = "Error: Invariant NotSolved is violated.\nError: The behavior up to this point is:\n\
            State 1: <Initial predicate>\n/\\ big = 0\n\nState 2: <FillBigJug line 68>\n/\\ big = 5\n\n\
            73 states generated, 14 distinct states found, 1 states left on queue.\n\
            The depth of the complete state graph search is 7.\n";
        let answer = parse(out);
        assert_eq!(answer.kind, Kind::Invariant);
        assert_eq!(answer.name.as_deref(), Some("NotSolved"));
        assert_eq!(
            (answer.distinct, answer.generated, answer.depth, answer.trace),
            (Some(14), Some(73), Some(7), Some(2))
        );
    }

    #[test]
    fn reads_a_success_and_an_error() {
        let ok = parse(
            "Model checking completed. No error has been found.\n\
             1,146 states generated, 288 distinct states found, 0 states left on queue.\n\
             The depth of the complete state graph search is 11.\n",
        );
        assert_eq!(
            (ok.kind, ok.distinct, ok.depth, ok.trace),
            (Kind::Ok, Some(288), Some(11), None)
        );
        let error = parse("Error: Cannot find source file for module Foo.\n");
        assert_eq!(error.kind, Kind::Error);
    }

    #[test]
    fn reads_a_model_of_assumptions() {
        // A model without a behavior spec: TLC checks the assumptions and finds no states.
        let ok = parse(
            "Finished computing initial states: 0 distinct states generated at 2026-11-29.\n\
             Model checking completed. No error has been found.\n\
             0 states generated, 0 distinct states found, 0 states left on queue.\n\
             The depth of the complete state graph search is 0.\n",
        );
        assert_eq!((ok.kind, ok.distinct, ok.depth), (Kind::Ok, Some(0), Some(0)));
        let assumption =
            parse("Error: Assumption line 5, col 8 to line 5, col 16 of module F is false.\n");
        assert_eq!((assumption.kind, assumption.trace), (Kind::Assumption, None));
        // An assumption whose evaluation fails is an error, as spock's is.
        let failed = parse(
            "Error: Evaluating assumption line 6, col 8 to line 6, col 26 of module G failed.\n\
             The second argument of \\div is 0.\n",
        );
        assert_eq!(failed.kind, Kind::Error);
    }

    #[test]
    fn reads_a_property_violated_where_tlc_names_it_by_its_place() {
        let step = parse(
            "Error: Action property line 33, col 5 to line 33, col 24 of module abstract is \
             violated.\nError: The behavior up to this point is:\nState 1: <Initial predicate>\n\
             x = 0\n\nState 2: <Next line 20>\nx = 1\n\n\
             13 states generated, 12 distinct states found, 3 states left on queue.\n",
        );
        assert_eq!((step.kind, step.name, step.trace), (Kind::StepProperty, None, Some(2)));
        let named = parse("Error: Action property NoSkip is violated.\n");
        assert_eq!(named.name.as_deref(), Some("NoSkip"));
        let init = parse(
            "Error: Property line 30, col 3 to line 30, col 9 of module abstract is violated by \
             the initial state:\nx = 1\n\n1 states generated, 1 distinct states found.\n",
        );
        assert_eq!((init.kind, init.name, init.trace), (Kind::Temporal, None, Some(1)));
        let one = parse("Error: Temporal property ErrorTemporal was violated.\n");
        assert_eq!((one.kind, one.name.as_deref()), (Kind::Temporal, Some("ErrorTemporal")));
    }

    #[test]
    fn reads_a_violation_by_an_initial_state() {
        let answer = parse(
            "Error: Invariant Inv is violated by the initial state:\nx = 5\n\n\
             2 states generated, 1 distinct states found, 0 states left on queue.\n",
        );
        assert_eq!(answer.kind, Kind::Invariant);
        assert_eq!((answer.name.as_deref(), answer.trace), (Some("Inv"), Some(1)));
    }
}
