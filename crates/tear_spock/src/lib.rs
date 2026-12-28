//! Bridge between [`tear`](https://github.com/anomalyco/tear) model-based / property-based tests
//! in Rust and [`spock_trace`] runtime trace conformance.
//!
//! # Model-Based Testing (`SpockTrial`)
//!
//! Inside a `tear-host` `Test`, keep a [`SpockTrial`] alongside your host harness:
//!
//! - On boot (`step == 0`) and after every quiet step (`step >= 1`), call
//!   [`SpockTrial::check_step`] with the observed post-state snapshot.
//! - In `act`, optionally call [`SpockTrial::record_action`] to label single-action steps. When a
//!   concurrent round (`concurrency >= 2`) records multiple actions for the same `step`,
//!   `SpockTrial` automatically emits an unlabeled `{ state }` observation so `spock_trace` can
//!   match valid interleavings and hidden steps.
//! - On divergence or invariant violation, [`SpockTrial::check_step`] returns a
//!   [`ConformanceFailure`] with a Tear-compatible assertion `name`, `message`, `observed`
//!   payload, and [`ConformanceFailure::to_failure_wire`] JSON matching `tear_host::Failure`.
//!
//! # Property-Based Testing (`SpockProperty`)
//!
//! Inside `#[tear_pbt::test]` or `tear_pbt::property(...)`, create a fresh [`SpockProperty`] per
//! generated command sequence, record `.init(state)` and `.step(action, args, state)`, and call
//! `.assert_conforms()` so Tear's shrinker minimizes the failing command sequence directly against
//! the `.spock` specification.

use std::fmt;

use serde::Serialize;
use serde_json::{Value, json};
pub use spock_trace::{Coverage, CoverageError, CoverageSuite, Matched, Rejected, Spec, Trace};

/// When [`SpockTrial::check_step`] runs in-process Spock trace validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ValidationMode {
    /// Validate after boot and after every quiet step (default), so failures stop at the exact
    /// offending step and Tear's shrinker minimizes the failing sequence cleanly.
    #[default]
    EveryStep,
    /// Validate only once `step >= max_steps` (higher throughput on long trials).
    AtStep(usize),
    /// Never validate automatically in `check_step`; caller invokes [`SpockTrial::validate`].
    Manual,
}

/// What went wrong when checking a Tear trial or property run against a `.spock` spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureKind {
    /// No behavior of the model matched the observed trace.
    Diverges,
    /// A matching behavior violated a model invariant.
    Invariant,
    /// A matching behavior violated a step property.
    StepProperty,
    /// The trace matched, but failed a configured [`Coverage`] gate.
    Coverage,
    /// Spec or setup error (missing spec, syntax/type error, invalid trace value).
    /// Should be reported to Tear as a test defect rather than a shrunk implementation bug.
    SetupError,
}

/// Structured failure returned by [`SpockTrial`] and [`SpockProperty`].
///
/// Maps 1:1 to `tear_host::Failure` (`Failure::assert(&err.name, &err.message)` when
/// [`Self::is_assertion`] is `true`) and serializes to Tear's `FailureWire` JSON via
/// [`Self::to_failure_wire`].
#[derive(Debug, Clone, PartialEq)]
pub struct ConformanceFailure {
    /// Tear assertion identity (e.g. `"spock.diverges"`, `"spock.invariant"`, `"spock.coverage"`).
    pub name: String,
    /// Human-readable Spock diagnostic report.
    pub message: String,
    /// 1-based NDJSON line that failed, when reported by Spock.
    pub line: Option<u32>,
    /// The offending observed trace line JSON, when available.
    pub observed: Option<Value>,
    /// Classification of the failure.
    pub kind: FailureKind,
}

impl ConformanceFailure {
    /// Returns `true` when this failure is a genuine specification violation (report to Tear as an
    /// `"assert"` failure so Tear shrinks it), and `false` for setup/spec errors (report as a
    /// `"defect"`).
    pub fn is_assertion(&self) -> bool {
        !matches!(self.kind, FailureKind::SetupError)
    }

    /// Encode as a Tear `FailureWire`-compatible JSON object (`{ name, message, observed? }`).
    pub fn to_failure_wire(&self) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("name".to_owned(), Value::String(self.name.clone()));
        map.insert("message".to_owned(), Value::String(self.message.clone()));
        if let Some(ref obs) = self.observed {
            map.insert("observed".to_owned(), obs.clone());
        }
        Value::Object(map)
    }

    fn from_rejected(rejected: Rejected, trace: &Trace) -> Self {
        let message = rejected.to_string();
        let line = rejected.line;
        let observed = line.and_then(|ln| {
            let idx = ln.checked_sub(1)? as usize;
            trace.lines().get(idx).and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        });
        let (kind, name) = classify_rejection(&message, line);
        Self { name: name.to_owned(), message, line, observed, kind }
    }

    fn from_coverage(err: CoverageError) -> Self {
        Self {
            name: "spock.coverage".to_owned(),
            message: err.to_string(),
            line: None,
            observed: None,
            kind: FailureKind::Coverage,
        }
    }

    fn setup(message: impl Into<String>) -> Self {
        Self {
            name: "spock.error".to_owned(),
            message: message.into(),
            line: None,
            observed: None,
            kind: FailureKind::SetupError,
        }
    }
}

fn classify_rejection(message: &str, line: Option<u32>) -> (FailureKind, &'static str) {
    if line.is_none() || message.starts_with("can't read ") {
        return (FailureKind::SetupError, "spock.error");
    }
    if message.contains("invariant") && message.contains("violated") {
        return (FailureKind::Invariant, "spock.invariant");
    }
    if message.contains("property") && message.contains("violated") {
        return (FailureKind::StepProperty, "spock.step_property");
    }
    if message.contains("no behavior of") {
        return (FailureKind::Diverges, "spock.diverges");
    }
    (FailureKind::SetupError, "spock.error")
}

impl fmt::Display for ConformanceFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

impl std::error::Error for ConformanceFailure {}

#[derive(Debug, Clone)]
struct PendingAction {
    action: String,
    args: Value,
}

/// Per-trial conformance tracker for Tear model-based tests (`tear-host`).
///
/// Resets cleanly whenever `check_step(0, ...)` is called at trial boot, supports concurrent
/// rounds (`concurrency >= 2`), and never requires mutating Tear's serialized trial state.
pub struct SpockTrial<'a> {
    spec: Spec<'a>,
    mode: ValidationMode,
    coverage: Option<Coverage>,
    trace: Trace,
    last_step: Option<usize>,
    pending_step: Option<usize>,
    pending_actions: Vec<PendingAction>,
}

impl<'a> SpockTrial<'a> {
    /// Create a new trial tracker bound to `spec` with [`ValidationMode::EveryStep`].
    pub fn new(spec: Spec<'a>) -> Self {
        Self {
            spec,
            mode: ValidationMode::EveryStep,
            coverage: None,
            trace: Trace::new(),
            last_step: None,
            pending_step: None,
            pending_actions: Vec::new(),
        }
    }

    /// Configure when [`Self::check_step`] validates the accumulated trace.
    pub fn validation_mode(mut self, mode: ValidationMode) -> Self {
        self.mode = mode;
        self
    }

    /// Require a [`Coverage`] gate when validating (checked once `validate()` succeeds).
    pub fn coverage(mut self, req: Coverage) -> Self {
        self.coverage = Some(req);
        self
    }

    /// Explicitly reset for a new trial. Called automatically when `check_step` sees `step == 0`
    /// or a step number `<= last_step`.
    pub fn reset(&mut self) {
        self.trace = Trace::new();
        self.last_step = None;
        self.pending_step = None;
        self.pending_actions.clear();
    }

    /// Record a chosen action for Tear step `step` (1-based) from your `act` hook.
    ///
    /// If multiple actions are recorded for the same `step` (concurrent round), `check_step`
    /// automatically emits an unlabeled `{ state }` line so `spock_trace` can match interleavings.
    pub fn record_action(
        &mut self,
        step: usize,
        action: impl Into<String>,
        args: impl Serialize,
    ) -> Result<(), ConformanceFailure> {
        let args = serde_json::to_value(args).map_err(|e| {
            ConformanceFailure::setup(format!("failed to serialize action args: {e}"))
        })?;
        if self.pending_step != Some(step) {
            self.pending_step = Some(step);
            self.pending_actions.clear();
        }
        self.pending_actions.push(PendingAction { action: action.into(), args });
        Ok(())
    }

    /// Observe the post-state at quiet for Tear step `step` (`0` at boot, `1..=maxSteps` after
    /// each step) and validate according to [`ValidationMode`].
    pub fn check_step(
        &mut self,
        step: usize,
        observed: impl Serialize,
    ) -> Result<Option<Matched>, ConformanceFailure> {
        let state = serialize_state(observed)?;

        if step == 0 || self.last_step.is_some_and(|prev| step <= prev) {
            self.reset();
            self.trace.init(state);
            self.last_step = Some(step);
        } else {
            let actions = if self.pending_step == Some(step) {
                std::mem::take(&mut self.pending_actions)
            } else {
                Vec::new()
            };
            if actions.len() == 1 {
                let single = actions.into_iter().next().expect("checked len == 1");
                self.trace.step(&single.action, single.args, state);
            } else {
                // Omitted action or concurrent round (`actions.len() > 1`): let `spock trace`
                // match any valid action / interleaving / hidden steps.
                self.trace.saw(state);
            }
            self.last_step = Some(step);
        }

        let should_validate = match self.mode {
            ValidationMode::EveryStep => true,
            ValidationMode::AtStep(target) => step >= target,
            ValidationMode::Manual => false,
        };
        if should_validate {
            let enforce_coverage = match self.mode {
                ValidationMode::AtStep(target) => step >= target,
                _ => false,
            };
            let matched = self.validate_inner(enforce_coverage)?;
            Ok(Some(matched))
        } else {
            Ok(None)
        }
    }

    /// Run Spock trace validation immediately on the trace collected so far (and enforce any
    /// configured [`Coverage`] gate).
    pub fn validate(&self) -> Result<Matched, ConformanceFailure> {
        self.validate_inner(true)
    }

    fn validate_inner(&self, enforce_coverage: bool) -> Result<Matched, ConformanceFailure> {
        let matched = self
            .spec
            .check(&self.trace)
            .map_err(|rej| ConformanceFailure::from_rejected(rej, &self.trace))?;
        if enforce_coverage && let Some(ref req) = self.coverage {
            matched.check_coverage(req).map_err(ConformanceFailure::from_coverage)?;
        }
        Ok(matched)
    }

    /// Access the underlying recorded [`Trace`].
    pub fn trace(&self) -> &Trace {
        &self.trace
    }
}

/// Lightweight per-attempt recorder for Tear property-based tests (`#[tear_pbt::test]`,
/// `tear_pbt::property`, `quickcheck`, or `proptest`).
pub struct SpockProperty<'a> {
    spec: Spec<'a>,
    trace: Trace,
    coverage: Option<Coverage>,
}

impl<'a> SpockProperty<'a> {
    /// Start a fresh property-test trace bound to `spec`.
    pub fn new(spec: Spec<'a>) -> Self {
        Self { spec, trace: Trace::new(), coverage: None }
    }

    /// Attach a [`Coverage`] gate checked by [`Self::check`] and [`Self::assert_conforms`].
    pub fn coverage(mut self, req: Coverage) -> Self {
        self.coverage = Some(req);
        self
    }

    /// Record the initial observed state (line 1).
    pub fn init(&self, state: impl Serialize) -> &Self {
        self.trace.init(state);
        self
    }

    /// Record a labeled action step and observed post-state.
    pub fn step(&self, action: &str, args: impl Serialize, state: impl Serialize) -> &Self {
        self.trace.step(action, args, state);
        self
    }

    /// Record an unlabeled state observation (lets Spock match any action or hidden steps).
    pub fn saw(&self, state: impl Serialize) -> &Self {
        self.trace.saw(state);
        self
    }

    /// Check the recorded trace against `spec`.
    pub fn check(&self) -> Result<Matched, ConformanceFailure> {
        let matched = self
            .spec
            .check(&self.trace)
            .map_err(|rej| ConformanceFailure::from_rejected(rej, &self.trace))?;
        if let Some(ref req) = self.coverage {
            matched.check_coverage(req).map_err(ConformanceFailure::from_coverage)?;
        }
        Ok(matched)
    }

    /// Assert that the recorded trace conforms to `spec`, panicking at the caller on failure so
    /// Tear's PBT shrinker minimizes the failing input sequence.
    #[track_caller]
    pub fn assert_conforms(&self) -> Matched {
        match self.check() {
            Ok(matched) => matched,
            Err(err) => panic!("{err}"),
        }
    }

    /// Access the underlying [`Trace`].
    pub fn trace(&self) -> &Trace {
        &self.trace
    }
}

fn serialize_state(observed: impl Serialize) -> Result<Value, ConformanceFailure> {
    let val = serde_json::to_value(observed).map_err(|e| {
        ConformanceFailure::setup(format!("failed to serialize observed state: {e}"))
    })?;
    if !val.is_object() {
        return Err(ConformanceFailure::setup(format!(
            "observed state must serialize to a JSON object, got {}",
            json!(val)
        )));
    }
    Ok(val)
}
