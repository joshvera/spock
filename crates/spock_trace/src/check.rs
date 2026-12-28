//! Checking recorded traces and specs in-process with spock's front end and engine.
//!
//! Rejections format identically to `spock trace`, so `cargo test` failures show the exact
//! trace line, nearest spec transition, and mismatching state fields.

use std::{
    collections::BTreeSet,
    fmt,
    path::{Path, PathBuf},
};

pub use spock_engine::trace::Options as CheckOptions;
use spock_engine::{
    Outcome as CheckOutcome,
    trace::{Options, Outcome, Unchecked},
};
use spock_ir::{Program, Seen, Ty, Type, TypeDefKind};
use spock_report::{Sources, TraceFile};

use crate::{AsTrace, Trace};

/// What a rejection calls an in-memory trace, which has no file.
const TRACE: &str = "the trace";

/// Coverage requirements checked against a single [`Matched`] trace, a [`DirReport`], or an
/// accumulated [`CoverageSuite`].
///
/// Prevents trivial or incomplete test suites from passing trace conformance without exercising
/// the specification's actions or observing its state fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    /// Require every leaf action reachable from the model's `next` action to be exercised.
    pub all_actions: bool,
    /// Specific action names that must be exercised (matches either `"State::foo"` or `"foo"`).
    pub actions: Vec<String>,
    /// Require every field declared on the spec's `State` struct to be observed at least once.
    pub all_fields: bool,
    /// Specific `State` field names that must be observed at least once.
    pub fields: Vec<String>,
    /// Optional upper bound on pure-stutter observations (events after `init` that matched
    /// without firing any action).
    pub max_stutters: Option<usize>,
    /// Require the trace check to decide every property of the model: fail when the model
    /// has a liveness, branching, past or probability property, which only `spock check`
    /// decides (RFD0008, what a trace checks).
    pub all_properties: bool,
}

impl Coverage {
    /// Creates an empty coverage requirement (passes any conforming trace).
    pub fn new() -> Self {
        Self::default()
    }

    /// Requires every leaf action reachable from the model's `next` action to be exercised.
    pub fn require_all_actions(mut self) -> Self {
        self.all_actions = true;
        self
    }

    /// Requires each named action (short `"incr"` or qualified `"State::incr"`) to be exercised.
    pub fn require_actions<I, S>(mut self, actions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.actions.extend(actions.into_iter().map(Into::into));
        self
    }

    /// Requires every field on the spec's `State` struct to be observed at least once.
    pub fn require_all_fields(mut self) -> Self {
        self.all_fields = true;
        self
    }

    /// Requires each named `State` field to be observed at least once.
    pub fn require_fields<I, S>(mut self, fields: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.fields.extend(fields.into_iter().map(Into::into));
        self
    }

    /// Requires the trace check to decide every property: fails on a model with a property
    /// listed in `unchecked`.
    pub fn require_all_properties(mut self) -> Self {
        self.all_properties = true;
        self
    }

    /// Fails if more than `limit` matched non-initial observations were pure stutters.
    pub fn max_stutters(mut self, limit: usize) -> Self {
        self.max_stutters = Some(limit);
        self
    }
}

/// Failure returned when conforming trace(s) do not satisfy a [`Coverage`] gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageError {
    pub missing_actions: Vec<String>,
    pub missing_fields: Vec<String>,
    pub stutters: usize,
    pub max_stutters: Option<usize>,
    /// With `all_properties`: the properties the trace check didn't decide.
    pub unchecked: Vec<Unchecked>,
    message: String,
}

impl fmt::Display for CoverageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CoverageError {}

/// Accumulates action coverage, field observations, and stutter counts across multiple
/// [`Matched`] traces (for example, across an entire `cargo test` module).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoverageSuite {
    pub traces: usize,
    pub lines: usize,
    pub stutters: usize,
    pub actions: BTreeSet<String>,
    pub leaf_actions: Vec<String>,
    pub observed_fields: BTreeSet<String>,
    pub spec_fields: Vec<String>,
    /// The model's properties the trace check doesn't decide: liveness, branching, past and
    /// probability properties, which only `spock check` decides. A match says nothing of
    /// them; `Coverage::require_all_properties` fails on any.
    pub unchecked: Vec<Unchecked>,
}

impl CoverageSuite {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a [`Matched`] trace into this suite's aggregate coverage.
    pub fn record(&mut self, matched: &Matched) {
        self.traces += 1;
        self.lines += matched.lines;
        self.stutters += matched.stutters;
        self.actions.extend(matched.actions.iter().cloned());
        if self.leaf_actions.is_empty() {
            self.leaf_actions = matched.leaf_actions.clone();
        }
        self.observed_fields.extend(matched.observed_fields.iter().cloned());
        if self.spec_fields.is_empty() {
            self.spec_fields = matched.spec_fields.clone();
        }
        for u in &matched.unchecked {
            if !self.unchecked.contains(u) {
                self.unchecked.push(u.clone());
            }
        }
    }

    /// Leaf actions declared by the spec that have not yet been exercised.
    pub fn missing_actions(&self) -> Vec<String> {
        missing_from(&self.leaf_actions, &self.actions)
    }

    /// `State` fields declared by the spec that have not yet been observed.
    pub fn missing_fields(&self) -> Vec<String> {
        missing_from(&self.spec_fields, &self.observed_fields)
    }

    /// `(exercised_leaf_actions, total_leaf_actions)`.
    pub fn action_coverage(&self) -> (usize, usize) {
        let covered = self.leaf_actions.iter().filter(|a| self.actions.contains(*a)).count();
        (covered, self.leaf_actions.len())
    }

    /// `(observed_state_fields, total_state_fields)`.
    pub fn field_coverage(&self) -> (usize, usize) {
        let covered = self.spec_fields.iter().filter(|f| self.observed_fields.contains(*f)).count();
        (covered, self.spec_fields.len())
    }

    /// Verifies this suite satisfies `req`.
    pub fn check_coverage(&self, req: &Coverage) -> Result<(), CoverageError> {
        evaluate_coverage(
            Exercised {
                actions: &self.actions,
                leaf_actions: &self.leaf_actions,
                observed_fields: &self.observed_fields,
                spec_fields: &self.spec_fields,
                stutters: self.stutters,
                unchecked: &self.unchecked,
            },
            req,
        )
    }

    /// Asserts this suite satisfies `req`, panicking with a clear coverage report on failure.
    #[track_caller]
    pub fn assert_coverage(&self, req: &Coverage) {
        if let Err(err) = self.check_coverage(req) {
            panic!("spock trace coverage failed:\n{err}");
        }
    }
}

/// A trace that a behavior of the model matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matched {
    /// The lines checked.
    pub lines: usize,
    /// The most states the run could have been in at one line: 1 when every line pins the
    /// state down, more when the trace leaves the state open.
    pub most: usize,
    /// Number of matched non-initial observations that advanced purely by stuttering.
    pub stutters: usize,
    /// Distinct spec action names exercised by the matched behavior.
    pub actions: BTreeSet<String>,
    /// All action names declared in the spec, in declaration order.
    pub spec_actions: Vec<String>,
    /// Leaf actions reachable from the model's `next` action (excluding `init` and pure
    /// dispatcher wrappers), in declaration order.
    pub leaf_actions: Vec<String>,
    /// Distinct `State` field names explicitly observed by at least one event in the trace.
    pub observed_fields: BTreeSet<String>,
    /// All `State` field names declared in the spec, in declaration order.
    pub spec_fields: Vec<String>,
    /// The model's properties the trace check doesn't decide: liveness, branching, past and
    /// probability properties, which only `spock check` decides. A match says nothing of
    /// them; `Coverage::require_all_properties` fails on any.
    pub unchecked: Vec<Unchecked>,
}

impl Matched {
    /// Leaf actions declared by the spec that were not exercised in this trace.
    pub fn missing_actions(&self) -> Vec<String> {
        missing_from(&self.leaf_actions, &self.actions)
    }

    /// `State` fields declared by the spec that were never observed in this trace.
    pub fn missing_fields(&self) -> Vec<String> {
        missing_from(&self.spec_fields, &self.observed_fields)
    }

    /// `(exercised_leaf_actions, total_leaf_actions)`.
    pub fn action_coverage(&self) -> (usize, usize) {
        let covered = self.leaf_actions.iter().filter(|a| self.actions.contains(*a)).count();
        (covered, self.leaf_actions.len())
    }

    /// `(observed_state_fields, total_state_fields)`.
    pub fn field_coverage(&self) -> (usize, usize) {
        let covered = self.spec_fields.iter().filter(|f| self.observed_fields.contains(*f)).count();
        (covered, self.spec_fields.len())
    }

    /// Verifies that this trace satisfies the given [`Coverage`] requirements.
    pub fn check_coverage(&self, req: &Coverage) -> Result<(), CoverageError> {
        evaluate_coverage(
            Exercised {
                actions: &self.actions,
                leaf_actions: &self.leaf_actions,
                observed_fields: &self.observed_fields,
                spec_fields: &self.spec_fields,
                stutters: self.stutters,
                unchecked: &self.unchecked,
            },
            req,
        )
    }

    /// Asserts that this trace satisfies `req`, panicking at the caller on failure.
    #[track_caller]
    pub fn assert_coverage(&self, req: &Coverage) {
        if let Err(err) = self.check_coverage(req) {
            panic!("spock trace coverage failed:\n{err}");
        }
    }
}

/// Summary returned by [`check_dir`] when every `.jsonl` trace in a directory conforms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirReport {
    /// Number of `.jsonl` trace files validated.
    pub files: usize,
    /// Total trace lines checked across all files.
    pub lines: usize,
    /// Maximum candidate states across all files.
    pub most: usize,
    /// Total pure-stutter observations across all files.
    pub stutters: usize,
    /// Union of spec actions exercised across all trace files.
    pub actions: BTreeSet<String>,
    /// All action names declared in the spec, in declaration order.
    pub spec_actions: Vec<String>,
    /// Leaf actions reachable from the model's `next` action, in declaration order.
    pub leaf_actions: Vec<String>,
    /// Union of `State` fields observed across all trace files.
    pub observed_fields: BTreeSet<String>,
    /// All `State` field names declared in the spec, in declaration order.
    pub spec_fields: Vec<String>,
    /// The model's properties the trace check doesn't decide: liveness, branching, past and
    /// probability properties, which only `spock check` decides. A match says nothing of
    /// them; `Coverage::require_all_properties` fails on any.
    pub unchecked: Vec<Unchecked>,
}

impl DirReport {
    /// Leaf actions declared by the spec not exercised by any trace in this directory.
    pub fn missing_actions(&self) -> Vec<String> {
        missing_from(&self.leaf_actions, &self.actions)
    }

    /// `State` fields declared by the spec never observed by any trace in this directory.
    pub fn missing_fields(&self) -> Vec<String> {
        missing_from(&self.spec_fields, &self.observed_fields)
    }

    /// `(exercised_leaf_actions, total_leaf_actions)`.
    pub fn action_coverage(&self) -> (usize, usize) {
        let covered = self.leaf_actions.iter().filter(|a| self.actions.contains(*a)).count();
        (covered, self.leaf_actions.len())
    }

    /// `(observed_state_fields, total_state_fields)`.
    pub fn field_coverage(&self) -> (usize, usize) {
        let covered = self.spec_fields.iter().filter(|f| self.observed_fields.contains(*f)).count();
        (covered, self.spec_fields.len())
    }

    /// Verifies that the traces in this directory satisfy `req`.
    pub fn check_coverage(&self, req: &Coverage) -> Result<(), CoverageError> {
        evaluate_coverage(
            Exercised {
                actions: &self.actions,
                leaf_actions: &self.leaf_actions,
                observed_fields: &self.observed_fields,
                spec_fields: &self.spec_fields,
                stutters: self.stutters,
                unchecked: &self.unchecked,
            },
            req,
        )
    }

    /// Asserts that the traces in this directory satisfy `req`, panicking at the caller on failure.
    #[track_caller]
    pub fn assert_coverage(&self, req: &Coverage) {
        if let Err(err) = self.check_coverage(req) {
            panic!("spock trace coverage failed:\n{err}");
        }
    }
}

/// Why a trace doesn't check: no behavior of the model matches it, or the spec or the trace
/// has an error. It prints what `spock trace` would, so a test that unwraps the check fails
/// with it.
pub struct Rejected {
    /// The line, from 1, that no behavior explains, or that has an error.
    pub line: Option<u32>,
    message: String,
}

impl Rejected {
    fn error(message: String) -> Rejected {
        Rejected { line: None, message }
    }
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl fmt::Debug for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\n{}", self.message)
    }
}

impl std::error::Error for Rejected {}

/// A reusable `(spec, model)` pair for a `cargo test` module.
///
/// ```no_run
/// const COUNTER: spock_trace::Spec<'static> =
///     spock_trace::Spec::new("specs/counter.spock", Some("two"));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec<'a> {
    pub path: &'a str,
    pub model: Option<&'a str>,
}

impl<'a> Spec<'a> {
    /// Binds a spec path and optional model name (usable in `const` items).
    pub const fn new(path: &'a str, model: Option<&'a str>) -> Self {
        Self { path, model }
    }

    /// Binds a spec path that declares a single model.
    pub const fn only(path: &'a str) -> Self {
        Self { path, model: None }
    }

    /// Checks a recorded trace or collector guard against this spec.
    pub fn check(&self, trace: &impl AsTrace) -> Result<Matched, Rejected> {
        check(self.path, self.model, trace.as_trace())
    }

    /// Checks a recorded trace or collector guard against this spec with explicit options
    /// (such as `max_states` and `max_hidden`).
    pub fn check_with_options(
        &self,
        trace: &impl AsTrace,
        options: &CheckOptions,
    ) -> Result<Matched, Rejected> {
        check_with_options(self.path, self.model, trace.as_trace(), options)
    }

    /// Asserts that `trace` conforms to this spec, panicking at the caller with spock's
    /// divergence report on failure.
    #[track_caller]
    pub fn assert_conforms(&self, trace: &impl AsTrace) -> Matched {
        assert_conforms(self.path, self.model, trace)
    }

    /// Start a deterministic [`crate::turmoil::Simulation`] checked against this spec.
    #[cfg(feature = "turmoil")]
    pub fn turmoil(&self) -> crate::turmoil::Simulation<'a> {
        crate::turmoil::Simulation::new(*self)
    }

    /// Asserts that `trace` is rejected by this spec (useful for negative conformance tests).
    #[track_caller]
    pub fn assert_diverges(&self, trace: &impl AsTrace) -> Rejected {
        assert_diverges(self.path, self.model, trace)
    }

    /// Checks a `.jsonl` trace file on disk against this spec.
    pub fn check_file(&self, trace_path: impl AsRef<Path>) -> Result<Matched, Rejected> {
        check_file(self.path, self.model, trace_path)
    }

    /// Checks a `.jsonl` trace file on disk against this spec with explicit options.
    pub fn check_file_with_options(
        &self,
        trace_path: impl AsRef<Path>,
        options: &CheckOptions,
    ) -> Result<Matched, Rejected> {
        check_file_with_options(self.path, self.model, trace_path, options)
    }

    /// Checks every `.jsonl` trace file in `dir` against this spec.
    pub fn check_dir(&self, dir: impl AsRef<Path>) -> Result<DirReport, Rejected> {
        check_dir(self.path, self.model, dir)
    }

    /// Runs spock's explicit-state model checker on this spec/model inside `cargo test`.
    pub fn check_model(&self) -> Result<spock_engine::Report, Rejected> {
        check_model(self.path, self.model)
    }

    /// Asserts that this spec/model passes model checking cleanly inside `cargo test`.
    #[track_caller]
    pub fn assert_model_ok(&self) -> spock_engine::Report {
        assert_model_ok(self.path, self.model)
    }
}

/// Optional drop-time conformance check attached to a collector guard.
#[cfg(any(feature = "tracing", feature = "log"))]
pub(crate) struct DropExpectation {
    spec: PathBuf,
    model: Option<String>,
}

#[cfg(any(feature = "tracing", feature = "log"))]
impl DropExpectation {
    pub(crate) fn new(spec: impl AsRef<Path>, model: Option<&str>) -> Self {
        Self { spec: spec.as_ref().to_path_buf(), model: model.map(str::to_owned) }
    }

    pub(crate) fn verify(&self, trace: &Trace) -> Result<Matched, Rejected> {
        check(&self.spec, self.model.as_deref(), trace)
    }

    pub(crate) fn verify_on_drop(&self, trace: &Trace) {
        // Avoid double-panicking when an earlier assertion in the test already failed.
        if std::thread::panicking() {
            return;
        }
        if let Err(err) = self.verify(trace) {
            panic!("spock trace conformance failed:\n{err}");
        }
    }
}

/// Resolves a spec path relative to `cwd`, or walks up from `CARGO_MANIFEST_DIR` / `cwd` so
/// `"specs/foo.spock"` works identically from a Cargo workspace root or a member crate.
pub(crate) fn resolve_spec_path(spec: &Path) -> PathBuf {
    if spec.is_absolute() || spec.exists() {
        return spec.to_path_buf();
    }
    let mut roots = Vec::new();
    if let Some(manifest) = std::env::var_os("CARGO_MANIFEST_DIR") {
        roots.push(PathBuf::from(manifest));
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    for root in roots {
        let mut dir = Some(root.as_path());
        while let Some(cur) = dir {
            let candidate = cur.join(spec);
            if candidate.exists() {
                return candidate;
            }
            dir = cur.parent();
        }
    }
    spec.to_path_buf()
}

/// Checks `trace` against the model `model` of the spec at `spec`, or its only model: `Ok`
/// if some behavior of the model matches every line.
pub fn check(
    spec: impl AsRef<Path>,
    model: Option<&str>,
    trace: &Trace,
) -> Result<Matched, Rejected> {
    check_with_options(spec, model, trace, &Options::default())
}

/// [`check`], with explicit trace-checking options (such as `max_states` and `max_hidden`).
pub fn check_with_options(
    spec: impl AsRef<Path>,
    model: Option<&str>,
    trace: &Trace,
    options: &CheckOptions,
) -> Result<Matched, Rejected> {
    let text = trace.text();
    let label = trace.path().map(|p| p.display().to_string());
    check_text(spec.as_ref(), model, label.as_deref().unwrap_or(TRACE), &text, options)
}

/// Checks raw NDJSON / spock-syntax trace text against `spec` and `model`.
pub fn check_str(
    spec: impl AsRef<Path>,
    model: Option<&str>,
    trace_text: &str,
) -> Result<Matched, Rejected> {
    check_str_with_options(spec, model, trace_text, &Options::default())
}

/// [`check_str`], with explicit trace-checking options.
pub fn check_str_with_options(
    spec: impl AsRef<Path>,
    model: Option<&str>,
    trace_text: &str,
    options: &CheckOptions,
) -> Result<Matched, Rejected> {
    check_text(spec.as_ref(), model, TRACE, trace_text, options)
}

/// Reads a `.jsonl` trace file (e.g. written by [`Trace::to_file`] or [`Trace::for_test`])
/// and checks it against `spec` and `model`.
pub fn check_file(
    spec: impl AsRef<Path>,
    model: Option<&str>,
    trace_path: impl AsRef<Path>,
) -> Result<Matched, Rejected> {
    check_file_with_options(spec, model, trace_path, &Options::default())
}

/// [`check_file`], with explicit trace-checking options.
pub fn check_file_with_options(
    spec: impl AsRef<Path>,
    model: Option<&str>,
    trace_path: impl AsRef<Path>,
    options: &CheckOptions,
) -> Result<Matched, Rejected> {
    let trace_display = trace_path.as_ref().display().to_string();
    let text = std::fs::read_to_string(trace_path.as_ref())
        .map_err(|err| Rejected::error(format!("can't read {trace_display}: {err}")))?;
    check_text(spec.as_ref(), model, &trace_display, &text, options)
}

/// Validates every `.jsonl` file inside `dir` (sorted by filename) against `spec` and `model`.
///
/// Useful for continuous CI conformance checks over a directory populated via
/// `SPOCK_TRACE_DIR=... cargo test`.
pub fn check_dir(
    spec: impl AsRef<Path>,
    model: Option<&str>,
    dir: impl AsRef<Path>,
) -> Result<DirReport, Rejected> {
    let dir_path = dir.as_ref();
    let entries = std::fs::read_dir(dir_path)
        .map_err(|err| Rejected::error(format!("can't read {}: {err}", dir_path.display())))?;
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry
            .map_err(|err| Rejected::error(format!("can't list {}: {err}", dir_path.display())))?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            files.push(path);
        }
    }
    files.sort();
    if files.is_empty() {
        return Err(Rejected::error(format!(
            "no .jsonl trace files found in {}",
            dir_path.display()
        )));
    }

    let resolved = resolve_spec_path(spec.as_ref());
    let path_str = resolved.display().to_string();
    let source = std::fs::read_to_string(&resolved)
        .map_err(|err| Rejected::error(format!("can't read {path_str}: {err}")))?;
    let program = spock_types::load_all(&path_str, &source, model).map_err(|errors| {
        Rejected::error(spock_report::diagnostics(&errors, &path_str, &source, false))
    })?;
    let spec_actions: Vec<String> = program.actions.iter().map(|a| a.name.clone()).collect();
    let leaf_actions = spock_engine::trace::step_actions(&program);
    let spec_fields = state_field_paths(&program);
    let unchecked = spock_engine::trace::unchecked(&program);

    let sources = Sources {
        spec: &path_str,
        source: &source,
        program: &program,
        files: &spock_report::Disk,
        color: false,
    };
    let mut total_lines = 0usize;
    let mut max_most = 0usize;
    let mut total_stutters = 0usize;
    let mut all_actions = BTreeSet::new();
    let mut all_fields = BTreeSet::new();
    for file_path in &files {
        let label = file_path.display().to_string();
        let text = std::fs::read_to_string(file_path)
            .map_err(|err| Rejected::error(format!("can't read {label}: {err}")))?;
        let matched = check_loaded(&sources, &label, &text, &unchecked, &Options::default())?;
        total_lines += matched.lines;
        max_most = max_most.max(matched.most);
        total_stutters += matched.stutters;
        all_actions.extend(matched.actions);
        all_fields.extend(matched.observed_fields);
    }

    Ok(DirReport {
        files: files.len(),
        lines: total_lines,
        most: max_most,
        stutters: total_stutters,
        actions: all_actions,
        spec_actions,
        leaf_actions,
        observed_fields: all_fields,
        spec_fields,
        unchecked,
    })
}

/// Runs spock's compiled model checker on `spec` (and `model`, or its only model) in-process.
pub fn check_model(
    spec: impl AsRef<Path>,
    model: Option<&str>,
) -> Result<spock_engine::Report, Rejected> {
    let resolved = resolve_spec_path(spec.as_ref());
    let path_str = resolved.display().to_string();
    let source = std::fs::read_to_string(&resolved)
        .map_err(|err| Rejected::error(format!("can't read {path_str}: {err}")))?;
    let program = spock_types::load_all(&path_str, &source, model).map_err(|errors| {
        Rejected::error(spock_report::diagnostics(&errors, &path_str, &source, false))
    })?;
    let report = spock_engine::check(&program, &spock_engine::Options::default());
    if matches!(report.outcome, CheckOutcome::Ok) {
        return Ok(report);
    }
    let sources = Sources {
        spec: &path_str,
        source: &source,
        program: &program,
        files: &spock_report::Disk,
        color: false,
    };
    Err(Rejected::error(spock_report::check(&sources, &report)))
}

/// Asserts that `spec` / `model` passes model checking cleanly inside `cargo test`.
#[track_caller]
pub fn assert_model_ok(spec: impl AsRef<Path>, model: Option<&str>) -> spock_engine::Report {
    match check_model(spec, model) {
        Ok(report) => report,
        Err(err) => panic!("spock model check failed:\n{err}"),
    }
}

/// Asserts that `trace` conforms to `spec` / `model`, panicking at the caller on divergence.
#[track_caller]
pub fn assert_conforms(
    spec: impl AsRef<Path>,
    model: Option<&str>,
    trace: &impl AsTrace,
) -> Matched {
    match check(spec, model, trace.as_trace()) {
        Ok(matched) => matched,
        Err(err) => panic!("spock trace conformance failed:\n{err}"),
    }
}

/// Asserts that `trace` is rejected by `spec` / `model`, returning the [`Rejected`] details.
#[track_caller]
pub fn assert_diverges(
    spec: impl AsRef<Path>,
    model: Option<&str>,
    trace: &impl AsTrace,
) -> Rejected {
    match check(&spec, model, trace.as_trace()) {
        Err(rejected) => rejected,
        Ok(matched) => panic!(
            "expected trace to diverge from {}, but all {} line(s) matched",
            spec.as_ref().display(),
            matched.lines,
        ),
    }
}

fn check_text(
    spec: &Path,
    model: Option<&str>,
    trace_label: &str,
    text: &str,
    options: &Options,
) -> Result<Matched, Rejected> {
    let resolved = resolve_spec_path(spec);
    let path = resolved.display().to_string();
    let source = std::fs::read_to_string(&resolved)
        .map_err(|err| Rejected::error(format!("can't read {path}: {err}")))?;
    let program = spock_types::load_all(&path, &source, model).map_err(|errors| {
        Rejected::error(spock_report::diagnostics(&errors, &path, &source, false))
    })?;
    let sources = Sources {
        spec: &path,
        source: &source,
        program: &program,
        files: &spock_report::Disk,
        color: false,
    };
    check_loaded(&sources, trace_label, text, &spock_engine::trace::unchecked(&program), options)
}

fn check_loaded(
    sources: &Sources<'_>,
    trace_label: &str,
    text: &str,
    unchecked: &[Unchecked],
    options: &Options,
) -> Result<Matched, Rejected> {
    let program = sources.program;
    let read = spock_types::trace(program, trace_label, text).map_err(|errors| {
        // The first bad line: a trace's errors are in line order.
        let line = errors.first().map(|e| text[..e.span.lo as usize].matches('\n').count() + 1);
        Rejected {
            line: line.map(|n| n as u32),
            message: spock_report::diagnostics(&errors, trace_label, text, false),
        }
    })?;
    let report = spock_engine::validate(program, &read, options);
    let file = TraceFile { path: trace_label, text, trace: &read };
    let line = match &report.outcome {
        Outcome::Matches { behavior } => {
            let mut actions = BTreeSet::new();
            let mut stutters = 0usize;
            for (idx, step) in behavior.iter().enumerate() {
                if let Some(action_id) = step.state.action {
                    actions.insert(program.actions[action_id.index()].name.clone());
                } else if idx > 0 && step.event.is_some() {
                    stutters += 1;
                }
            }
            let spec_actions = program.actions.iter().map(|a| a.name.clone()).collect();
            let leaf_actions = spock_engine::trace::step_actions(program);
            let spec_fields = state_field_paths(program);
            let observed_fields = collect_observed_fields(program, &read);
            return Ok(Matched {
                lines: read.events.len(),
                most: report.most,
                stutters,
                actions,
                spec_actions,
                leaf_actions,
                observed_fields,
                spec_fields,
                unchecked: unchecked.to_vec(),
            });
        }
        Outcome::InvariantViolated { at, .. }
        | Outcome::PropertyViolated { at, .. }
        | Outcome::Diverges { at, .. } => Some(file.line(*at)),
        Outcome::Error { at, .. } => at.map(|at| file.line(at)),
    };
    Err(Rejected { line, message: spock_report::trace(sources, &file, &report, unchecked) })
}

/// Lists every leaf field path on `State`, expanding nested structs as `p.a`, `p.b`
/// (matching `spock trace`'s coverage reporting).
fn state_field_paths(program: &Program) -> Vec<String> {
    fn walk(program: &Program, ty: Ty, prefix: &str, out: &mut Vec<String>) {
        if let Type::Def(id) = program.ty(ty)
            && let TypeDefKind::Struct(fields) = &program.def(*id).kind
            && !fields.is_empty()
        {
            for f in fields {
                let path =
                    if prefix.is_empty() { f.name.clone() } else { format!("{prefix}.{}", f.name) };
                walk(program, f.ty, &path, out);
            }
            return;
        }
        if !prefix.is_empty() {
            out.push(prefix.to_owned());
        }
    }
    let mut out = Vec::new();
    if let TypeDefKind::Struct(fields) = &program.def(program.state).kind {
        for f in fields {
            walk(program, f.ty, &f.name, &mut out);
        }
    }
    out
}

fn seen_has_observation(seen: &Seen) -> bool {
    match seen {
        Seen::Unknown => false,
        Seen::Is(_) => true,
        Seen::Fields(parts) => parts.iter().any(seen_has_observation),
        Seen::Keys(entries) => entries.iter().any(|(_, v)| seen_has_observation(v)),
        Seen::Items(items) => items.iter().any(|(_, v)| seen_has_observation(v)),
    }
}

fn collect_observed_paths(
    program: &Program,
    ty: Ty,
    prefix: &str,
    seen: &Seen,
    out: &mut BTreeSet<String>,
) {
    match seen {
        Seen::Unknown => {}
        Seen::Is(_) => {
            if let Type::Def(id) = program.ty(ty)
                && let TypeDefKind::Struct(fields) = &program.def(*id).kind
                && !fields.is_empty()
            {
                for f in fields {
                    let path = if prefix.is_empty() {
                        f.name.clone()
                    } else {
                        format!("{prefix}.{}", f.name)
                    };
                    collect_observed_paths(program, f.ty, &path, seen, out);
                }
            } else if !prefix.is_empty() {
                out.insert(prefix.to_owned());
            }
        }
        Seen::Fields(parts) => {
            if let Type::Def(id) = program.ty(ty)
                && let TypeDefKind::Struct(fields) = &program.def(*id).kind
                && !fields.is_empty()
            {
                for (f, part) in fields.iter().zip(parts) {
                    let path = if prefix.is_empty() {
                        f.name.clone()
                    } else {
                        format!("{prefix}.{}", f.name)
                    };
                    collect_observed_paths(program, f.ty, &path, part, out);
                }
            } else if !prefix.is_empty() && seen_has_observation(seen) {
                out.insert(prefix.to_owned());
            }
        }
        Seen::Keys(_) | Seen::Items(_) => {
            if !prefix.is_empty() && seen_has_observation(seen) {
                out.insert(prefix.to_owned());
            }
        }
    }
}

fn collect_observed_fields(program: &Program, trace: &spock_ir::Trace) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(ty_idx) = program.tys.iter().position(|t| *t == Type::Def(program.state)) else {
        return out;
    };
    let state_ty = Ty(ty_idx as u32);
    // Derived fields (F0012) are observed over the state's observed type, whose fields have
    // the state's names.
    let observed = program.derived.as_ref().and_then(|d| d.observed(state_ty));
    for ev in &trace.events {
        collect_observed_paths(program, state_ty, "", &ev.state, &mut out);
        if let Some(observed) = observed {
            collect_observed_paths(program, observed, "", &ev.derived, &mut out);
        }
    }
    out
}

fn field_is_observed(observed: &BTreeSet<String>, spec_fields: &[String], wanted: &str) -> bool {
    if observed.contains(wanted) {
        return true;
    }
    let prefix = format!("{wanted}.");
    let matching: Vec<&String> = spec_fields.iter().filter(|f| f.starts_with(&prefix)).collect();
    !matching.is_empty() && matching.iter().all(|leaf| observed.contains(*leaf))
}

fn missing_from(expected: &[String], observed: &BTreeSet<String>) -> Vec<String> {
    expected.iter().filter(|item| !observed.contains(*item)).cloned().collect()
}

fn action_matches(observed: &BTreeSet<String>, req: &str) -> bool {
    if observed.contains(req) {
        return true;
    }
    let suffix = format!("::{req}");
    observed.iter().any(|name| name.ends_with(&suffix))
}

/// What one trace or several exercised, as a coverage gate judges it.
struct Exercised<'a> {
    actions: &'a BTreeSet<String>,
    leaf_actions: &'a [String],
    observed_fields: &'a BTreeSet<String>,
    spec_fields: &'a [String],
    stutters: usize,
    unchecked: &'a [Unchecked],
}

fn evaluate_coverage(seen: Exercised<'_>, req: &Coverage) -> Result<(), CoverageError> {
    let Exercised { actions, leaf_actions, observed_fields, spec_fields, stutters, unchecked } =
        seen;
    let mut missing_actions = Vec::new();
    if req.all_actions {
        for a in leaf_actions {
            if !actions.contains(a) && !missing_actions.contains(a) {
                missing_actions.push(a.clone());
            }
        }
    }
    for wanted in &req.actions {
        if !action_matches(actions, wanted) && !missing_actions.contains(wanted) {
            missing_actions.push(wanted.clone());
        }
    }

    let mut missing_fields = Vec::new();
    if req.all_fields {
        for f in spec_fields {
            if !observed_fields.contains(f) && !missing_fields.contains(f) {
                missing_fields.push(f.clone());
            }
        }
    }
    for wanted in &req.fields {
        if !field_is_observed(observed_fields, spec_fields, wanted)
            && !missing_fields.contains(wanted)
        {
            missing_fields.push(wanted.clone());
        }
    }

    let too_many_stutters = req.max_stutters.is_some_and(|max| stutters > max);
    let unchecked = if req.all_properties { unchecked.to_vec() } else { Vec::new() };
    if missing_actions.is_empty()
        && missing_fields.is_empty()
        && !too_many_stutters
        && unchecked.is_empty()
    {
        return Ok(());
    }

    let mut parts = Vec::new();
    if !missing_actions.is_empty() {
        let covered = leaf_actions.iter().filter(|a| actions.contains(*a)).count();
        parts.push(format!(
            "actions covered {covered}/{}: missing {}",
            leaf_actions.len(),
            missing_actions.join(", ")
        ));
    }
    if !missing_fields.is_empty() {
        let covered = spec_fields.iter().filter(|f| observed_fields.contains(*f)).count();
        parts.push(format!(
            "state fields observed {covered}/{}: never observed {}",
            spec_fields.len(),
            missing_fields.join(", ")
        ));
    }
    if let Some(max) = req.max_stutters
        && stutters > max
    {
        parts.push(format!("stutters {stutters} exceeded max_stutters({max})"));
    }
    if !unchecked.is_empty() {
        let names = spock_report::unchecked_names(&unchecked);
        parts.push(format!("properties not decided by a trace: {names}"));
    }

    Err(CoverageError {
        missing_actions,
        missing_fields,
        stutters,
        max_stutters: req.max_stutters,
        unchecked,
        message: parts.join("\n"),
    })
}
