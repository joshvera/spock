//! Suite reporting (RFD0021). The reporter sees completions but never changes their grading.
//! Full output shows every actual report, including expected counterexamples. Quiet output
//! shows completion marks, then unexpected details. JSON stays in discovery order; test's
//! version-1 aggregate and check/prove's actual report per model are separate wire contracts.

use std::{
    io::{self, Write},
    sync::Mutex,
};

use serde::Serialize;
use spock_report::{Sources, json};

use super::{
    assess::{Actual, Answer, Grading},
    run::{CaseRun, Observer},
    select::Case,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Output {
    Full,
    Quiet,
    JsonLines,
    TestJson,
}

#[derive(Clone, Copy)]
pub(crate) struct Presentation {
    pub(crate) output: Output,
    pub(crate) grading: Grading,
    pub(crate) proof: bool,
}

/// Completion output is serialized as whole blocks. Output errors are kept and returned by
/// `finish`, not swallowed or converted into model evidence.
pub(crate) struct Reporter {
    presentation: Presentation,
    state: Mutex<ReportState>,
    progress: crate::proof_progress::Progress,
}

#[derive(Default)]
struct ReportState {
    error: Option<io::Error>,
    marks: usize,
}

impl Reporter {
    pub(crate) fn new(presentation: Presentation) -> Self {
        Reporter {
            presentation,
            state: Mutex::new(ReportState::default()),
            progress: crate::proof_progress::Progress::new(presentation.output == Output::Full),
        }
    }

    pub(crate) fn watch<R>(&self, run: impl FnOnce() -> R) -> R {
        self.progress.watch(run)
    }

    pub(crate) fn finish(&self, cases: &[Case], runs: &[CaseRun], elapsed: f64) -> io::Result<()> {
        self.progress.suspend(|| self.finish_output(cases, runs, elapsed))
    }

    fn finish_output(&self, cases: &[Case], runs: &[CaseRun], elapsed: f64) -> io::Result<()> {
        let mut state =
            self.state.lock().map_err(|_| io::Error::other("reporter lock poisoned"))?;
        if let Some(error) = state.error.take() {
            return Err(error);
        }
        let stdout = io::stdout();
        let mut out = stdout.lock();
        match self.presentation.output {
            Output::JsonLines => {
                for (case, run) in cases.iter().zip(runs) {
                    writeln!(out, "{}", actual_json(case, run, self.presentation))?;
                }
            }
            Output::TestJson => {
                let report = aggregate(cases, runs, self.presentation.grading, elapsed);
                serde_json::to_writer_pretty(&mut out, &report)?;
                writeln!(out)?;
            }
            Output::Quiet => {
                if state.marks > 0 {
                    writeln!(out)?;
                }
                for (case, run) in cases.iter().zip(runs) {
                    if !run.actual.assess().passed(self.presentation.grading) {
                        write_case(&mut out, case, run, self.presentation.grading, true)?;
                    }
                }
                write_summary(&mut out, runs, self.presentation.grading, elapsed)?;
            }
            Output::Full => {
                if self.presentation.grading != Grading::ActualOutcomes {
                    write_summary(&mut out, runs, self.presentation.grading, elapsed)?;
                }
            }
        }
        out.flush()
    }
}

impl Reporter {
    fn emit_finished(&self, case: &Case, run: &CaseRun) {
        let Ok(mut state) = self.state.lock() else { return };
        if state.error.is_some() {
            return;
        }
        let result = match self.presentation.output {
            Output::Full => {
                write_case(&mut io::stdout().lock(), case, run, self.presentation.grading, false)
            }
            Output::Quiet => {
                state.marks += 1;
                let mark =
                    if run.actual.assess().passed(self.presentation.grading) { '.' } else { 'E' };
                let mut out = io::stdout().lock();
                write!(out, "{mark}").and_then(|_| out.flush())
            }
            Output::JsonLines | Output::TestJson => Ok(()),
        };
        if let Err(error) = result {
            state.error = Some(error);
        }
        // Notes are model-scoped and are emitted under the same lock as the result.
        // Quiet stays quiet; its unexpected reports below carry the authoritative detail.
        if self.presentation.output != Output::Quiet {
            let mut err = io::stderr().lock();
            if let Actual::NotRun(not) = &run.actual
                && let Err(error) = write!(err, "{}", not.problem.detail)
            {
                state.error = Some(error);
            }
            for note in &run.notes {
                if let Err(error) = writeln!(err, "{note}") {
                    state.error = Some(error);
                    break;
                }
            }
        }
    }
}

impl Observer for Reporter {
    fn started(&self, index: usize, case: &Case, _workers: std::num::NonZeroUsize) {
        if self.presentation.proof && self.presentation.output == Output::Full {
            self.progress.begin(index, &case.label());
        }
    }

    fn finished(&self, index: usize, case: &Case, run: &CaseRun) {
        // Removing bars must happen outside MultiProgress::suspend's draw lock.
        self.progress.finish(index);
        self.progress.suspend(|| self.emit_finished(case, run));
    }

    fn prove_event(&self, index: usize, case: &Case, event: spock_smt::ProveEvent) {
        self.progress.prove_event(index, &case.label(), event);
    }

    fn triage_event(&self, index: usize, case: &Case, event: spock_smt::TriageEvent) {
        self.progress.triage_event(index, &case.label(), event);
    }
}

fn write_case(
    out: &mut impl Write,
    case: &Case,
    run: &CaseRun,
    grading: Grading,
    source_detail: bool,
) -> io::Result<()> {
    let assessment = run.actual.assess();
    let passed = assessment.passed(grading);
    let actual = run.actual.describe();
    // Keep the actual report's behavior intact, and put the grading beside it, not inside it.
    if source_detail && let Actual::NotRun(not) = &run.actual {
        write!(out, "{}", not.problem.detail)?;
    }
    write!(out, "{}", actual_text(case, run))?;
    if grading == Grading::ActualOutcomes {
        return Ok(());
    }
    if passed {
        let cached = matches!(
            &run.actual,
            Actual::Answered { answer: Answer::Checked { cached: true, .. }, .. }
        );
        let cache_note = if cached { ", cached" } else { "" };
        writeln!(out, "ok    {} ({actual}{cache_note})", case.label())
    } else {
        match assessment.expected {
            Some(expected) if grading == Grading::Expectations => {
                writeln!(out, "FAIL  {}: expected {expected}, got {actual}", case.label())
            }
            _ => writeln!(out, "FAIL  {}: {actual}", case.label()),
        }
    }
}

fn write_summary(
    out: &mut impl Write,
    runs: &[CaseRun],
    grading: Grading,
    elapsed: f64,
) -> io::Result<()> {
    let passed = runs.iter().filter(|run| run.actual.assess().passed(grading)).count();
    let failed = runs.len() - passed;
    let noun = if runs.len() == 1 { "model" } else { "models" };
    let mark = if failed == 0 { "🖖 " } else { "" };
    writeln!(out, "{mark}{} {noun}: {passed} passed, {failed} failed ({elapsed:.2} s)", runs.len())
}

fn sources<'a>(case: &'a Case, program: &'a spock_ir::Program) -> Sources<'a> {
    Sources {
        spec: &case.spec,
        source: &case.source,
        program,
        files: &spock_report::Disk,
        color: crate::in_color(&io::stdout()),
    }
}

fn actual_text(case: &Case, run: &CaseRun) -> String {
    match &run.actual {
        Actual::NotRun(_) => String::new(),
        Actual::Answered { program, answer, .. } => {
            let sources = sources(case, program);
            match answer {
                Answer::Checked { report, .. } => spock_report::check(&sources, report),
                Answer::Symbolic { report, .. } => spock_report::symbolic(&sources, report),
                Answer::Proved { report, triage, .. } => {
                    spock_report::prove_with_triage(&sources, report, triage)
                }
            }
        }
    }
}

fn actual_json(case: &Case, run: &CaseRun, presentation: Presentation) -> String {
    let assessment = run.actual.assess().json(presentation.grading);
    let assessment = Some(&assessment);
    match &run.actual {
        Actual::NotRun(not) => {
            let problem = &not.problem;
            let error = if presentation.proof {
                json::prove_error_assessed
            } else {
                json::spec_error_assessed
            };
            error(&case.spec, case.model(), &problem.message, problem.location.clone(), assessment)
        }
        Actual::Answered { program, answer, .. } => {
            let sources = sources(case, program);
            match answer {
                Answer::Checked { report, warnings, .. } => {
                    let location = match &report.outcome {
                        spock_engine::Outcome::Error { span: Some(span), .. } => {
                            crate::span_location(&sources, *span)
                        }
                        _ => None,
                    };
                    let warnings = crate::warnings_json(&case.spec, &case.source, warnings);
                    json::report_assessed(
                        &case.spec,
                        program,
                        report,
                        location,
                        assessment,
                        Some(&warnings),
                    )
                }
                Answer::Symbolic { report, .. } => {
                    let location = match &report.outcome {
                        spock_smt::SymbolicOutcome::Error { span: Some(span), .. } => {
                            crate::span_location(&sources, *span)
                        }
                        _ => None,
                    };
                    json::symbolic_report_assessed(
                        &case.spec, program, report, location, assessment,
                    )
                }
                Answer::Proved { report, triage, .. } => {
                    let location = match &report.outcome {
                        spock_smt::ProveOutcome::Error { span: Some(span), .. } => {
                            crate::span_location(&sources, *span)
                        }
                        _ => None,
                    };
                    json::prove_report_assessed(
                        &case.spec, program, report, triage, location, assessment,
                    )
                }
            }
        }
    }
}

#[derive(Serialize)]
struct Aggregate {
    version: u32,
    passed: usize,
    failed: usize,
    seconds: f64,
    results: Vec<JsonCase>,
}

#[derive(Serialize)]
struct JsonCase {
    spec: String,
    model: String,
    passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected: Option<String>,
    actual: String,
    distinct: u64,
    generated: u64,
    depth: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    obligations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    proved: Option<usize>,
    seconds: f64,
    cached: bool,
}

fn aggregate(cases: &[Case], runs: &[CaseRun], grading: Grading, seconds: f64) -> Aggregate {
    let results: Vec<_> =
        cases.iter().zip(runs).map(|(case, run)| aggregate_case(case, run, grading)).collect();
    let passed = results.iter().filter(|r| r.passed).count();
    Aggregate { version: 1, passed, failed: results.len() - passed, seconds, results }
}

fn aggregate_case(case: &Case, run: &CaseRun, grading: Grading) -> JsonCase {
    let assessment = run.actual.assess();
    let mut row = JsonCase {
        spec: case.spec.clone(),
        model: case.model().unwrap_or("").to_owned(),
        passed: assessment.passed(grading),
        expected: assessment.expected.as_ref().map(ToString::to_string),
        actual: run.actual.describe(),
        distinct: 0,
        generated: 0,
        depth: 0,
        obligations: None,
        proved: None,
        seconds: 0.0,
        cached: false,
    };
    if let Actual::Answered { answer, .. } = &run.actual {
        match answer {
            Answer::Checked { report, cached, .. } => {
                row.distinct = report.distinct;
                row.generated = report.generated;
                row.depth = report.depth;
                row.seconds = report.elapsed.as_secs_f64();
                row.cached = *cached;
            }
            Answer::Symbolic { report, .. } => row.seconds = report.elapsed.as_secs_f64(),
            Answer::Proved { report, .. } => {
                row.obligations = Some(report.obligations);
                row.proved = Some(report.proved);
                row.seconds = report.elapsed.as_secs_f64();
            }
        }
    }
    row
}
