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
    path::{Path, PathBuf},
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
    pub wasm: Option<PathBuf>,
    pub solver: String,
    pub depth: usize,
    pub timeout: u64,
    pub wall_timeout: u64,
    pub only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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

#[derive(Clone, Debug, PartialEq, Eq)]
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

/// Keep what the solver did not check, even when the answer itself agrees.
#[derive(Debug, PartialEq, Eq)]
pub struct Report<T> {
    pub outcome: T,
    unchecked: Vec<String>,
}

#[derive(Deserialize)]
struct ProveJson {
    version: u32,
    unchecked: Vec<String>,
    proved: usize,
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
    decode_error: Option<String>,
}

#[derive(Deserialize)]
struct SymJson {
    version: u32,
    mode: Option<String>,
    unchecked: Vec<String>,
    outcome: SymOutcomeJson,
    // A diagnostic from loading the spec uses the ordinary check error schema.
    depth_checked: Option<usize>,
    trace_decode_error: Option<String>,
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
    Finished { success: bool, stdout: String, stderr: Vec<u8> },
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
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    // The external solver may still have the output pipe open.
                    return RunOutput::TimedOut;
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
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    RunOutput::Finished { success, stdout: String::from_utf8_lossy(&stdout).into_owned(), stderr }
}

/// The oracle's explicit-state checks request exact state counts. Neither
/// prove nor symbolic check accepts --exact, but both need raw outcomes.
fn smt_args(spock: &Path) -> impl Iterator<Item = &'static str> {
    crate::raw::args(spock).iter().copied().filter(|arg| *arg != "--exact")
}

pub fn run_prove(
    spock: &Path,
    workers: usize,
    smt: &SmtConfig,
    pair: &Pair,
) -> Result<Report<ProveOutcome>, String> {
    let mut cmd = Command::new(spock);
    if smt.wasm.is_some() {
        // Compare two fresh solver runs. The wasm binding has no disk cache.
        cmd.env("SPOCK_NO_CACHE", "1");
    }
    cmd.arg("prove")
        .args(smt_args(spock))
        .arg(&pair.spock)
        .args(["--model", &pair.model, "--json", "--solver", &smt.solver, "--timeout"])
        .arg(smt.timeout.to_string())
        .arg("--workers")
        .arg(workers.to_string());
    match run_with_timeout(cmd, Duration::from_secs(smt.wall_timeout)) {
        RunOutput::Failed(err) => Err(format!("running {} failed: {err}", spock.display())),
        RunOutput::TimedOut => Ok(Report {
            outcome: ProveOutcome::Unknown { obligations: 0, unknown: 1 },
            unchecked: Vec::new(),
        }),
        RunOutput::Finished { stdout, stderr, .. } => parse_prove_json(&stdout, &stderr),
    }
}

pub fn run_symbolic(
    spock: &Path,
    smt: &SmtConfig,
    depth: usize,
    pair: &Pair,
) -> Result<Report<SymOutcome>, String> {
    let mut cmd = Command::new(spock);
    if smt.wasm.is_some() {
        // Compare two fresh solver runs. The wasm binding has no disk cache.
        cmd.env("SPOCK_NO_CACHE", "1");
    }
    cmd.arg("check")
        .args(smt_args(spock))
        .arg(&pair.spock)
        .args(["--model", &pair.model, "--symbolic", "--json", "--solver", &smt.solver, "--depth"])
        .arg(depth.to_string())
        .arg("--timeout")
        .arg(smt.timeout.to_string());
    match run_with_timeout(cmd, Duration::from_secs(smt.wall_timeout)) {
        RunOutput::Failed(err) => Err(format!("running {} failed: {err}", spock.display())),
        RunOutput::TimedOut => Ok(Report {
            outcome: SymOutcome::Unknown {
                depth,
                reason: format!("wall timeout after {}s", smt.wall_timeout),
            },
            unchecked: Vec::new(),
        }),
        RunOutput::Finished { stdout, stderr, .. } => parse_sym_json(&stdout, &stderr),
    }
}

/// Run the public JS bindings. Compare the same projections that the TLC oracle
/// uses, ignoring host timing, optional CTI triage and the solver's choice of model.
pub fn compare_wasm(
    pkg: &Path,
    wall_timeout: u64,
    pair: &Pair,
    depth: usize,
    native_prove: &Report<ProveOutcome>,
    native_check: &Report<SymOutcome>,
) -> Result<(), String> {
    let mut cmd = Command::new("node");
    cmd.args(["--input-type=module", "--eval", include_str!("wasm.mjs"), "--"])
        .arg(pkg)
        .args([&pair.spock, &pair.model])
        .arg(depth.to_string());
    // The runner makes two calls, each with the same budget as its CLI counterpart.
    match run_with_timeout(cmd, Duration::from_secs(wall_timeout.saturating_mul(2))) {
        RunOutput::Failed(err) => Err(format!("running node failed: {err}")),
        RunOutput::TimedOut => Err("wasm SMT checks timed out".into()),
        RunOutput::Finished { success: false, stderr, .. } => {
            Err(format!("wasm runner failed: {}", String::from_utf8_lossy(&stderr)))
        }
        RunOutput::Finished { stdout, stderr, .. } => {
            let mut lines = stdout.lines();
            let (Some(prove), Some(check), None) = (lines.next(), lines.next(), lines.next())
            else {
                return Err(format!(
                    "expected two wasm reports: {}",
                    String::from_utf8_lossy(&stderr)
                ));
            };
            let proof = parse_prove_json(prove, &stderr)?;
            let symbolic = parse_sym_json(check, &stderr)?;
            if &proof != native_prove {
                return Err(format!("prove: wasm {proof:?}, native {native_prove:?}"));
            }
            if &symbolic != native_check {
                return Err(format!("symbolic: wasm {symbolic:?}, native {native_check:?}"));
            }
            Ok(())
        }
    }
}

fn parse_report<T: serde::de::DeserializeOwned>(stdout: &str, stderr: &[u8]) -> Result<T, String> {
    serde_json::from_str(stdout).map_err(|why| {
        let err = String::from_utf8_lossy(stderr);
        let last = err.lines().last().unwrap_or("").trim();
        format!(
            "no JSON report ({why}){}",
            if last.is_empty() { String::new() } else { format!(": {last}") }
        )
    })
}

fn parse_prove_json(stdout: &str, stderr: &[u8]) -> Result<Report<ProveOutcome>, String> {
    let r: ProveJson = parse_report(stdout, stderr)?;
    if r.version != 1 {
        return Err(format!("unsupported proof report version {}", r.version));
    }
    if let Some(reason) = r.failures.iter().find_map(|f| f.decode_error.as_deref()) {
        return Err(format!("incomplete proof counterexample: {reason}"));
    }
    let outcome = match r.outcome {
        ProveOutcomeJson::Proved
            if r.proved == r.obligations && r.failed == 0 && r.unknown == 0 =>
        {
            ProveOutcome::Proved { obligations: r.obligations }
        }
        ProveOutcomeJson::Failed if r.failed > 0 && r.failures.len() == r.failed => {
            let vacuous = r.failures.iter().all(|f| f.kind == "vacuity");
            ProveOutcome::Failed { obligations: r.obligations, failed: r.failed, vacuous }
        }
        ProveOutcomeJson::Unknown if r.unknown > 0 => {
            ProveOutcome::Unknown { obligations: r.obligations, unknown: r.unknown }
        }
        ProveOutcomeJson::Error { message } => ProveOutcome::Error(message),
        _ => return Err("proof outcome contradicts its obligation counts".into()),
    };
    Ok(Report { outcome, unchecked: r.unchecked })
}

fn parse_sym_json(stdout: &str, stderr: &[u8]) -> Result<Report<SymOutcome>, String> {
    let r: SymJson = parse_report(stdout, stderr)?;
    if r.version != 1 {
        return Err(format!("unsupported symbolic report version {}", r.version));
    }
    // Parity uses the full witness length. A decoded prefix can end
    // before the violation and happen to match an unrelated depth.
    if let Some(reason) = r.trace_decode_error {
        return Err(format!("incomplete symbolic counterexample: {reason}"));
    }
    let outcome = match r.outcome {
        SymOutcomeJson::Error { message } => SymOutcome::Error(message),
        _ if r.mode.as_deref() != Some("symbolic") || r.depth_checked.is_none() => {
            return Err("expected a bounded symbolic check report".into());
        }
        SymOutcomeJson::Ok => {
            SymOutcome::Ok { depth_checked: r.depth_checked.ok_or("missing checked depth")? }
        }
        SymOutcomeJson::Assumption { name } => SymOutcome::Assumption { name },
        SymOutcomeJson::Invariant { name } => {
            SymOutcome::Invariant { name, trace: r.trace.len() as u64 }
        }
        SymOutcomeJson::StepProperty { name } => {
            SymOutcome::StepProperty { name, trace: r.trace.len() as u64 }
        }
        SymOutcomeJson::Unknown { depth, reason } => SymOutcome::Unknown { depth, reason },
    };
    Ok(Report { outcome, unchecked: r.unchecked })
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
        ProveOutcome::Proved { obligations: 0 } => Verdict::Skip("no proof obligations".into()),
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
        SymOutcome::Invariant { trace, .. } | SymOutcome::StepProperty { trace, .. }
            if *trace > (depth as u64).saturating_add(1) =>
        {
            return Verdict::Fail(format!(
                "reported {trace} states beyond requested depth {depth}"
            ));
        }
        SymOutcome::Ok { depth_checked } if *depth_checked != depth => {
            return Verdict::Fail(format!("checked depth {depth_checked}, requested {depth}"));
        }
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
    fn malformed_reports_are_not_solver_answers() {
        assert!(parse_prove_json("", b"unexpected argument --exact").is_err());
        assert!(parse_prove_json(r#"{"version":1,"outcome":{"kind":"proved"},"obligations":1,"proved":0,"failed":1,"unknown":0,"unchecked":[]}"#, b"").is_err());
        assert!(
            parse_sym_json(
                r#"{"version":1,"outcome":{"kind":"ok"},"depth":0,"unchecked":[]}"#,
                b""
            )
            .is_err()
        );
        assert!(parse_sym_json(r#"{"version":2,"mode":"symbolic","outcome":{"kind":"ok"},"depth_checked":1,"unchecked":[]}"#, b"").is_err());
        let error = parse_sym_json(r#"{"version":1,"outcome":{"kind":"error","message":"failed to load"},"depth":0,"unchecked":[]}"#, b"").unwrap();
        assert_eq!(error.outcome, SymOutcome::Error("failed to load".into()));
    }

    #[test]
    fn incomplete_smt_witnesses_cannot_be_parity_evidence() {
        let partial = r#"{
            "version":1,"mode":"symbolic","depth_checked":2,"unchecked":[],
            "outcome":{"kind":"invariant","name":"Inv"},"trace":[{},{}],
            "trace_decode_error":"state 2: field q out of range"
        }"#;
        assert!(
            parse_sym_json(partial, b"").unwrap_err().contains("state 2: field q out of range")
        );
        let proof = r#"{
            "version":1,"unchecked":[],"outcome":{"kind":"failed"},
            "obligations":2,"proved":0,"failed":2,"unknown":0,
            "failures":[{"kind":"init"},{"kind":"step","pre":{},"decode_error":"post-state: field q out of range"}]
        }"#;
        assert!(
            parse_prove_json(proof, b"").unwrap_err().contains("post-state: field q out of range")
        );
        assert!(
            parse_prove_json(
                &proof.replace(r#","decode_error":"post-state: field q out of range""#, ""),
                b""
            )
            .is_ok()
        );
    }

    #[test]
    fn missing_coverage_never_passes_for_verified_safety() {
        let tlc = ans(Kind::Ok, None);
        let reference = Named { checker: "TLC", answer: &tlc };
        assert!(matches!(
            compare_prove(&ProveOutcome::Proved { obligations: 0 }, reference, &[]),
            Verdict::Skip(_)
        ));
        assert!(matches!(
            compare_symbolic(&SymOutcome::Ok { depth_checked: 1 }, reference, 2, &[]),
            Verdict::Fail(_)
        ));
        assert!(matches!(
            compare_symbolic(&SymOutcome::Invariant { name: "Inv".into(), trace: 4 }, reference, 2, &[]),
            Verdict::Fail(msg) if msg.contains("beyond requested depth")
        ));
        let raw = r#"{"version":1,"mode":"symbolic","outcome":{"kind":"ok"},"depth_checked":2,"unchecked":[]}"#;
        let checked = parse_sym_json(raw, b"").unwrap();
        let unchecked = parse_sym_json(&raw.replace("[]", r#"["deadlock"]"#), b"").unwrap();
        assert_ne!(checked, unchecked);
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
