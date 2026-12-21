//! Cross-checking `spock prove` and `spock check --symbolic` against TLC / everystate
//! (RFD0003, RFD0009).
//!
//! Soundness rules against a TLC / everystate reference answer:
//! - **`spock prove`:** if it claims `proved`, TLC/everystate must NOT find an `Assumption`,
//!   `Invariant`, or `StepProperty` violation (deadlock and non-safety temporal properties are
//!   unchecked by SMT). If `prove` reports contradictory assumptions (`vacuity`), TLC must agree.
//! - **`spock check --symbolic --depth D`:**
//!   - If TLC found a false assumption, `--symbolic` must find one too.
//!   - If TLC found an `Invariant` or `StepProperty` violation of length `L` states with
//!     `L - 1 <= D`, `--symbolic` must find an `Invariant` or `StepProperty` violation of the
//!     exact shortest length `L`.
//!   - If TLC reported `Ok`, `Deadlock`, or `Temporal` (meaning every invariant and step property
//!     holds in every reachable state), `--symbolic` must NOT find any violation.

use std::{
    io::Read as _,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde::Deserialize;

use crate::{
    Pair,
    answer::Kind,
    parity::{Named, Verdict},
};

#[derive(Clone, Debug)]
pub struct SmtConfig {
    pub solver: String,
    pub depth: usize,
    pub timeout: u64,
    pub wall_timeout: u64,
    pub only: bool,
}

#[derive(Clone, Debug)]
pub enum ProveOutcome {
    Proved { obligations: usize },
    Failed { obligations: usize, failed: usize, vacuous: bool },
    Unknown { obligations: usize, unknown: usize },
    Error(String),
}

impl ProveOutcome {
    pub fn describe(&self) -> String {
        match self {
            ProveOutcome::Proved { obligations } => format!("proved ({obligations} obligations)"),
            ProveOutcome::Failed { obligations, failed, vacuous: true } => {
                format!("vacuous assumptions ({failed}/{obligations} failed)")
            }
            ProveOutcome::Failed { obligations, failed, vacuous: false } => {
                format!("not inductive ({failed}/{obligations} failed)")
            }
            ProveOutcome::Unknown { obligations, unknown } => {
                format!("unknown ({unknown}/{obligations} unknown)")
            }
            ProveOutcome::Error(msg) => format!("error: {msg}"),
        }
    }
}

#[derive(Clone, Debug)]
pub enum SymOutcome {
    Ok { depth_checked: usize },
    Assumption { name: String },
    Invariant { name: String, trace: u64 },
    StepProperty { name: String, trace: u64 },
    Unknown { depth: usize, reason: String },
    Error(String),
}

impl SymOutcome {
    pub fn describe(&self) -> String {
        match self {
            SymOutcome::Ok { depth_checked } => format!("no error up to depth {depth_checked}"),
            SymOutcome::Assumption { name } => format!("assumption {name} false"),
            SymOutcome::Invariant { name, trace } => {
                format!("invariant {name} violated, after {trace} states")
            }
            SymOutcome::StepProperty { name, trace } => {
                format!("step property {name} violated, after {trace} states")
            }
            SymOutcome::Unknown { depth, reason } => format!("unknown at depth {depth}: {reason}"),
            SymOutcome::Error(msg) => format!("error: {msg}"),
        }
    }
}

#[derive(Deserialize)]
struct ProveJson {
    outcome: ProveOutcomeJson,
    obligations: usize,
    failed: usize,
    unknown: usize,
    #[serde(default)]
    failures: Vec<ProveFailureJson>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ProveOutcomeJson {
    Proved,
    Failed,
    Unknown,
    Error { message: String },
}

#[derive(Deserialize)]
struct ProveFailureJson {
    kind: String,
}

#[derive(Deserialize)]
struct SymJson {
    outcome: SymOutcomeJson,
    depth_checked: usize,
    #[serde(default)]
    trace: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SymOutcomeJson {
    Ok,
    Assumption { name: String },
    Invariant { name: String },
    StepProperty { name: String },
    Unknown { depth: usize, reason: String },
    Error { message: String },
}

enum RunOutput {
    Finished { stdout: String, stderr: Vec<u8> },
    TimedOut,
    Failed(String),
}

fn run_with_timeout(mut cmd: Command, limit: Duration) -> RunOutput {
    let mut child = match cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(err) => return RunOutput::Failed(err.to_string()),
    };
    let mut out_pipe = child.stdout.take().expect("piped stdout");
    let mut err_pipe = child.stderr.take().expect("piped stderr");
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out_pipe.read_to_end(&mut buf);
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err_pipe.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + limit;
    let timed_out = loop {
        match child.try_wait() {
            Ok(Some(_)) => break false,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break true;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return RunOutput::Failed(err.to_string());
            }
        }
    };
    if timed_out {
        // Don't block on pipe EOF if a grandchild solver is still shutting down.
        return RunOutput::TimedOut;
    }
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    RunOutput::Finished { stdout: String::from_utf8_lossy(&stdout).into_owned(), stderr }
}

pub fn run_prove(spock: &Path, workers: usize, smt: &SmtConfig, pair: &Pair) -> ProveOutcome {
    let mut cmd = Command::new(spock);
    cmd.arg("prove")
        .args(crate::raw::args(spock))
        .arg(&pair.spock)
        .args(["--model", &pair.model, "--json", "--solver", &smt.solver, "--timeout"])
        .arg(smt.timeout.to_string())
        .arg("--workers")
        .arg(workers.to_string());
    match run_with_timeout(cmd, Duration::from_secs(smt.wall_timeout)) {
        RunOutput::Failed(err) => {
            ProveOutcome::Error(format!("running {} failed: {err}", spock.display()))
        }
        RunOutput::TimedOut => ProveOutcome::Unknown { obligations: 0, unknown: 1 },
        RunOutput::Finished { stdout, stderr } => parse_prove_json(&stdout, &stderr),
    }
}

pub fn run_symbolic(spock: &Path, smt: &SmtConfig, depth: usize, pair: &Pair) -> SymOutcome {
    let mut cmd = Command::new(spock);
    cmd.arg("check")
        .args(crate::raw::args(spock))
        .arg(&pair.spock)
        .args(["--model", &pair.model, "--symbolic", "--json", "--solver", &smt.solver, "--depth"])
        .arg(depth.to_string())
        .arg("--timeout")
        .arg(smt.timeout.to_string());
    match run_with_timeout(cmd, Duration::from_secs(smt.wall_timeout)) {
        RunOutput::Failed(err) => {
            SymOutcome::Error(format!("running {} failed: {err}", spock.display()))
        }
        RunOutput::TimedOut => SymOutcome::Unknown {
            depth,
            reason: format!("wall timeout after {}s", smt.wall_timeout),
        },
        RunOutput::Finished { stdout, stderr } => parse_sym_json(&stdout, &stderr),
    }
}

fn parse_prove_json(stdout: &str, stderr: &[u8]) -> ProveOutcome {
    match serde_json::from_str::<ProveJson>(stdout) {
        Ok(r) => match r.outcome {
            ProveOutcomeJson::Proved => ProveOutcome::Proved { obligations: r.obligations },
            ProveOutcomeJson::Failed => {
                let vacuous =
                    !r.failures.is_empty() && r.failures.iter().all(|f| f.kind == "vacuity");
                ProveOutcome::Failed { obligations: r.obligations, failed: r.failed, vacuous }
            }
            ProveOutcomeJson::Unknown => {
                ProveOutcome::Unknown { obligations: r.obligations, unknown: r.unknown }
            }
            ProveOutcomeJson::Error { message } => ProveOutcome::Error(message),
        },
        Err(why) => {
            let err = String::from_utf8_lossy(stderr);
            let last = err.lines().last().unwrap_or("").trim();
            ProveOutcome::Error(format!(
                "no JSON report ({why}){}",
                if last.is_empty() { String::new() } else { format!(": {last}") }
            ))
        }
    }
}

fn parse_sym_json(stdout: &str, stderr: &[u8]) -> SymOutcome {
    match serde_json::from_str::<SymJson>(stdout) {
        Ok(r) => match r.outcome {
            SymOutcomeJson::Ok => SymOutcome::Ok { depth_checked: r.depth_checked },
            SymOutcomeJson::Assumption { name } => SymOutcome::Assumption { name },
            SymOutcomeJson::Invariant { name } => {
                SymOutcome::Invariant { name, trace: r.trace.len() as u64 }
            }
            SymOutcomeJson::StepProperty { name } => {
                SymOutcome::StepProperty { name, trace: r.trace.len() as u64 }
            }
            SymOutcomeJson::Unknown { depth, reason } => SymOutcome::Unknown { depth, reason },
            SymOutcomeJson::Error { message } => SymOutcome::Error(message),
        },
        Err(why) => {
            let err = String::from_utf8_lossy(stderr);
            let last = err.lines().last().unwrap_or("").trim();
            SymOutcome::Error(format!(
                "no JSON report ({why}){}",
                if last.is_empty() { String::new() } else { format!(": {last}") }
            ))
        }
    }
}

fn unported_step_property(reference: Named, unported: &[String]) -> bool {
    !unported.is_empty()
        && reference.answer.kind == Kind::StepProperty
        && reference.answer.name.as_ref().is_none_or(|n| n.contains('!') || unported.contains(n))
}

/// Checks `spock prove`'s answer for soundness against TLC / everystate.
pub fn compare_prove(prove: &ProveOutcome, reference: Named, unported: &[String]) -> Verdict {
    let (expected, by) = (reference.answer, reference.checker);
    if !expected.answered() {
        return Verdict::Skip(format!("{by}: {}", expected.describe()));
    }
    match prove {
        ProveOutcome::Proved { obligations } => match expected.kind {
            Kind::Ok | Kind::Deadlock | Kind::Temporal => {
                Verdict::Pass(format!("proved ({obligations} obligations), consistent with {by}"))
            }
            Kind::StepProperty if unported_step_property(reference, unported) => Verdict::Skip(
                format!("{by} finds an unported step property ({})", unported.join(", ")),
            ),
            Kind::Invariant | Kind::StepProperty => Verdict::Fail(format!(
                "UNSOUND: spock prove claimed proved, but {by} found {}",
                expected.describe()
            )),
            Kind::Assumption => Verdict::Fail(format!(
                "UNSOUND: spock prove claimed proved, but {by} found {}",
                expected.describe()
            )),
            Kind::Error | Kind::NotRun => unreachable!(),
        },
        ProveOutcome::Failed { vacuous: true, .. } => match expected.kind {
            Kind::Assumption => Verdict::Pass(format!("both found false assumptions ({by})")),
            Kind::Ok if expected.distinct == Some(0) => {
                Verdict::Pass(format!("vacuous assumptions, {by} found 0 states"))
            }
            _ => Verdict::Fail(format!(
                "spock prove claimed vacuous assumptions, but {by} found {}",
                expected.describe()
            )),
        },
        ProveOutcome::Failed { obligations, failed, vacuous: false } => {
            Verdict::Skip(format!("not inductive ({failed}/{obligations} failed)"))
        }
        ProveOutcome::Unknown { obligations, unknown } => {
            Verdict::Skip(format!("unknown ({unknown}/{obligations} unknown)"))
        }
        ProveOutcome::Error(msg) => Verdict::Skip(format!("unsupported: {msg}")),
    }
}

/// Checks `spock check --symbolic --depth {depth}` against TLC / everystate.
pub fn compare_symbolic(
    sym: &SymOutcome,
    reference: Named,
    depth: usize,
    unported: &[String],
) -> Verdict {
    let (expected, by) = (reference.answer, reference.checker);
    if !expected.answered() {
        return Verdict::Skip(format!("{by}: {}", expected.describe()));
    }
    match sym {
        SymOutcome::Unknown { depth, reason } => {
            return Verdict::Skip(format!("unknown at depth {depth}: {reason}"));
        }
        SymOutcome::Error(msg) => return Verdict::Skip(format!("unsupported: {msg}")),
        _ => {}
    }
    match expected.kind {
        Kind::Assumption => match sym {
            SymOutcome::Assumption { .. } => {
                Verdict::Pass(format!("both found false assumption ({by})"))
            }
            _ => Verdict::Fail(format!(
                "UNSOUND: {by} found false assumption, symbolic found {}",
                sym.describe()
            )),
        },
        Kind::StepProperty if unported_step_property(reference, unported) => {
            Verdict::Skip(format!("{by} finds an unported step property ({})", unported.join(", ")))
        }
        Kind::Invariant | Kind::StepProperty => {
            let Some(tlc_len) = expected.trace else {
                return Verdict::Skip(format!("{by} reported no counterexample length"));
            };
            let within = tlc_len.saturating_sub(1) <= depth as u64;
            match sym {
                SymOutcome::Invariant { trace, .. } | SymOutcome::StepProperty { trace, .. } => {
                    if *trace == tlc_len {
                        Verdict::Pass(format!(
                            "exact shortest counterexample ({trace} states), matching {by}"
                        ))
                    } else if *trace < tlc_len {
                        Verdict::Fail(format!(
                            "UNSOUND: spurious shorter counterexample ({trace} states < {by}'s {tlc_len})"
                        ))
                    } else {
                        Verdict::Fail(format!(
                            "counterexample of {trace} states, {by}'s shortest has {tlc_len}"
                        ))
                    }
                }
                SymOutcome::Ok { .. } if within => Verdict::Fail(format!(
                    "UNSOUND: missed {by}'s violation of {tlc_len} states within depth {depth}"
                )),
                SymOutcome::Ok { .. } => Verdict::Pass(format!(
                    "no bug within depth {depth} ({by}'s bug is at {tlc_len} states)"
                )),
                SymOutcome::Assumption { name } => Verdict::Fail(format!(
                    "spurious assumption {name} failure; {by} found {}",
                    expected.describe()
                )),
                SymOutcome::Unknown { .. } | SymOutcome::Error(_) => unreachable!(),
            }
        }
        Kind::Ok | Kind::Deadlock | Kind::Temporal => match sym {
            SymOutcome::Ok { depth_checked } => {
                Verdict::Pass(format!("safe up to depth {depth_checked}, consistent with {by}"))
            }
            SymOutcome::Invariant { name, trace } => Verdict::Fail(format!(
                "UNSOUND: spurious symbolic invariant {name} violation ({trace} states), but {by} found {}",
                expected.describe()
            )),
            SymOutcome::StepProperty { name, trace } => Verdict::Fail(format!(
                "UNSOUND: spurious symbolic step property {name} violation ({trace} states), but {by} found {}",
                expected.describe()
            )),
            SymOutcome::Assumption { name } => Verdict::Fail(format!(
                "UNSOUND: spurious symbolic assumption {name} failure, but {by} found {}",
                expected.describe()
            )),
            SymOutcome::Unknown { .. } | SymOutcome::Error(_) => unreachable!(),
        },
        Kind::Error | Kind::NotRun => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answer::Answer;

    fn ans(kind: Kind, trace: Option<u64>) -> Answer {
        Answer {
            kind,
            name: Some("Inv".into()),
            message: None,
            distinct: Some(10),
            generated: Some(20),
            depth: Some(5),
            trace,
            unchecked: Vec::new(),
        }
    }

    #[test]
    fn prove_flags_unsound_proof_against_tlc_violation() {
        let tlc = ans(Kind::Invariant, Some(4));
        let r = Named { checker: "TLC", answer: &tlc };
        assert!(matches!(
            compare_prove(&ProveOutcome::Proved { obligations: 5 }, r, &[]),
            Verdict::Fail(msg) if msg.contains("UNSOUND")
        ));
    }

    #[test]
    fn prove_accepts_proof_when_tlc_finds_deadlock_or_ok() {
        for kind in [Kind::Ok, Kind::Deadlock, Kind::Temporal] {
            let tlc = ans(kind, None);
            let r = Named { checker: "TLC", answer: &tlc };
            assert!(matches!(
                compare_prove(&ProveOutcome::Proved { obligations: 5 }, r, &[]),
                Verdict::Pass(_)
            ));
        }
    }

    #[test]
    fn symbolic_checks_exact_shortest_depth_and_spurious_bugs() {
        let tlc_bug = ans(Kind::Invariant, Some(5));
        let r = Named { checker: "TLC", answer: &tlc_bug };
        assert!(matches!(
            compare_symbolic(&SymOutcome::Invariant { name: "I".into(), trace: 5 }, r, 6, &[]),
            Verdict::Pass(_)
        ));
        assert!(matches!(
            compare_symbolic(&SymOutcome::Ok { depth_checked: 6 }, r, 6, &[]),
            Verdict::Fail(msg) if msg.contains("UNSOUND")
        ));
        assert!(matches!(
            compare_symbolic(&SymOutcome::Invariant { name: "I".into(), trace: 3 }, r, 6, &[]),
            Verdict::Fail(msg) if msg.contains("UNSOUND")
        ));

        let tlc_ok = ans(Kind::Ok, None);
        let r_ok = Named { checker: "TLC", answer: &tlc_ok };
        assert!(matches!(
            compare_symbolic(&SymOutcome::Invariant { name: "I".into(), trace: 2 }, r_ok, 5, &[]),
            Verdict::Fail(msg) if msg.contains("UNSOUND")
        ));
    }
}
