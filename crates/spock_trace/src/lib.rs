//! Record a run of your system as a trace, and check it against the system's spock spec
//! (RFD0008).
//!
//! There are three ways to record traces from Rust code:
//!
//! 1. **Directly with [`Trace`]:** call [`Trace::init`], [`Trace::step`], and [`Trace::saw`].
//! 2. **From `tracing` events** (`feature = "tracing"`): attach [`tracing::Layer`] to any
//!    `tracing_subscriber::Registry`, or call [`tracing::capture`] inside `cargo test` so
//!    production code only depends on `tracing`.
//! 3. **From `log` records** (`feature = "log"`): use [`log::Logger`] or call [`log::capture`]
//!    inside `cargo test` so production code only depends on `log`.
//!
//! Every collector records into a [`Trace`], which can be checked in-process with [`check`] /
//! [`Trace::check`] or streamed to a `.jsonl` file (via [`Trace::to_file`] or
//! [`Trace::for_test`] with `SPOCK_TRACE_DIR`) for `spock trace` on the command line.
//!
//! ```no_run
//! use serde_json::json;
//!
//! let trace = spock_trace::Trace::new();
//! trace.init(json!({ "x": 0, "done": [] }));
//! trace.step("incr", ["a"], json!({ "x": 1 }));
//! trace.check("specs/counter.spock", Some("two")).unwrap();
//! ```
//!
//! A line may leave out any field, and say one key of a map with a path: `"pc[a]"`. A field
//! left out can be anything the spec allows.
//!
//! The order of the lines is the order of the calls. A step of a concurrent system must be
//! recorded while the code still holds whatever makes the step atomic, such as its lock:
//! then no other step can come between the change and its line.

use std::{
    fmt,
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use serde::Serialize;

mod adapters;
pub use adapters::{
    Mapped, OtelSpan, OtelSpanEvent, Unmapped, default_json_mapper, default_otel_span_mapper,
    from_json_logs, from_json_logs_default, from_otel_json, from_otel_json_default,
    try_from_json_logs,
};
pub mod dst;
mod event;
pub use event::{CapturedRecord, CapturedSpan, Level, TargetFilter, TraceEvent};

#[cfg(feature = "check")]
mod check;
#[cfg(feature = "check")]
pub use check::{
    CheckOptions, Coverage, CoverageError, CoverageSuite, DirReport, Matched, Rejected, Spec,
    assert_conforms, assert_diverges, assert_model_ok, check, check_dir, check_file,
    check_file_with_options, check_model, check_str, check_str_with_options, check_with_options,
};

#[cfg(feature = "tracing")]
#[path = "tracing_collector.rs"]
pub mod tracing;

#[cfg(feature = "log")]
#[path = "log_collector.rs"]
pub mod log;

#[cfg(feature = "turmoil")]
#[path = "turmoil_runner.rs"]
pub mod turmoil;

/// Types that hold a recorded [`Trace`] (such as [`Trace`] itself and collector guards).
pub trait AsTrace {
    fn as_trace(&self) -> &Trace;
}

impl AsTrace for Trace {
    fn as_trace(&self) -> &Trace {
        self
    }
}

impl<T: AsTrace + ?Sized> AsTrace for &T {
    fn as_trace(&self) -> &Trace {
        (**self).as_trace()
    }
}

/// Environment variable naming a directory where [`Trace::for_test`] automatically writes
/// `<test_name>.jsonl` trace files during `cargo test`, ready for `spock trace`.
pub const TRACE_DIR_ENV: &str = "SPOCK_TRACE_DIR";

/// A trace being recorded. Cloning it shares it, so every thread can record into one.
#[derive(Clone, Default)]
pub struct Trace {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    lines: Vec<String>,
    file: Option<File>,
    path: Option<PathBuf>,
}

impl Trace {
    pub fn new() -> Trace {
        Trace::default()
    }

    /// A trace that also writes each line to the file at `path` as it records it, for
    /// `spock trace` to check. Parent directories are created if needed.
    pub fn to_file(path: impl AsRef<Path>) -> io::Result<Trace> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let trace = Trace::new();
        {
            let mut inner = trace.lock();
            inner.file = Some(File::create(path)?);
            inner.path = Some(path.to_path_buf());
        }
        Ok(trace)
    }

    /// A trace that writes to `<dir>/<sanitized_name>.jsonl`, creating `dir` if needed.
    pub fn to_dir(dir: impl AsRef<Path>, name: &str) -> io::Result<Trace> {
        let filename = format!("{}.jsonl", sanitize_filename(name));
        Self::to_file(dir.as_ref().join(filename))
    }

    /// A trace for a `cargo test` case named `name`.
    ///
    /// When the `SPOCK_TRACE_DIR` environment variable is set and non-empty, each recorded line
    /// is also streamed to `$SPOCK_TRACE_DIR/<sanitized_name>.jsonl` so `spock trace` can
    /// validate or inspect the emitted traces after `cargo test`. Otherwise records in memory.
    pub fn for_test(name: &str) -> io::Result<Trace> {
        match std::env::var_os(TRACE_DIR_ENV) {
            Some(dir) if !dir.is_empty() => Self::to_dir(dir, name),
            _ => Ok(Self::new()),
        }
    }

    /// The initial state, as far as the code sees it: the first line.
    pub fn init(&self, state: impl Serialize) {
        self.push(TraceEvent::init(state));
    }

    /// A step of the spec's action `action`, its name or its last part (`write`), with its
    /// arguments after `self`, and what the code sees of the state after it. The arguments
    /// are a list, or one value for an action of one argument, or `()` for none.
    pub fn step(&self, action: &str, args: impl Serialize, state: impl Serialize) {
        self.push(TraceEvent::step(action, args, state));
    }

    /// A step the code doesn't name: any step of the spec's `next`, or none, that leaves the
    /// state as the code sees it.
    pub fn saw(&self, state: impl Serialize) {
        self.push(TraceEvent::saw(state));
    }

    /// A line of the system's own log, which the model's `log` action maps to the steps it
    /// stands for (RFD0008 Slice 2): a value of its line type, as serde writes it.
    pub fn line(&self, line: impl Serialize) {
        self.push(TraceEvent::line(line));
    }

    /// Appends a [`TraceEvent`] to the trace (and streams it to disk if backed by a file).
    pub fn push(&self, event: TraceEvent) {
        let line = event.into_json_line();
        let mut inner = self.lock();
        if let Some(file) = &mut inner.file {
            // A trace that can't be written fails its check later for being short.
            let _ = writeln!(file, "{line}");
        }
        inner.lines.push(line);
    }

    /// The lines recorded so far, each a JSON object.
    pub fn lines(&self) -> Vec<String> {
        self.lock().lines.clone()
    }

    /// Number of trace lines recorded so far.
    pub fn len(&self) -> usize {
        self.lock().lines.len()
    }

    /// Whether no lines have been recorded yet.
    pub fn is_empty(&self) -> bool {
        self.lock().lines.is_empty()
    }

    /// Output file path if this trace is streaming to disk (via [`Trace::to_file`],
    /// [`Trace::to_dir`], or [`Trace::for_test`] with `SPOCK_TRACE_DIR`).
    pub fn path(&self) -> Option<PathBuf> {
        self.lock().path.clone()
    }

    /// Writes all recorded lines to `path` as NDJSON for `spock trace`.
    pub fn write_to(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, self.text())
    }

    /// The trace as `spock trace` reads it: a line each.
    pub fn text(&self) -> String {
        let inner = self.lock();
        let mut text = String::with_capacity(inner.lines.iter().map(|l| l.len() + 1).sum());
        for line in &inner.lines {
            text.push_str(line);
            text.push('\n');
        }
        text
    }

    /// Checks this trace against `model` of the spec at `spec` (or its only model).
    #[cfg(feature = "check")]
    pub fn check(&self, spec: impl AsRef<Path>, model: Option<&str>) -> Result<Matched, Rejected> {
        check(spec, model, self)
    }

    /// Checks this trace against `model` of the spec at `spec` with explicit trace-checking
    /// options (such as `max_states` and `max_hidden`).
    #[cfg(feature = "check")]
    pub fn check_with_options(
        &self,
        spec: impl AsRef<Path>,
        model: Option<&str>,
        options: &CheckOptions,
    ) -> Result<Matched, Rejected> {
        check_with_options(spec, model, self, options)
    }

    /// Asserts that this trace conforms to `model` of `spec`, panicking at the caller with
    /// spock's full divergence report on failure.
    #[cfg(feature = "check")]
    #[track_caller]
    pub fn assert_conforms(&self, spec: impl AsRef<Path>, model: Option<&str>) -> Matched {
        assert_conforms(spec, model, self)
    }

    /// Asserts that this trace diverges from `model` of `spec` (useful for negative tests).
    #[cfg(feature = "check")]
    #[track_caller]
    pub fn assert_diverges(&self, spec: impl AsRef<Path>, model: Option<&str>) -> Rejected {
        assert_diverges(spec, model, self)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A thread that panicked while recording leaves whole lines behind it.
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl fmt::Debug for Trace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.lock();
        f.debug_struct("Trace")
            .field("lines", &inner.lines.len())
            .field("path", &inner.path)
            .finish()
    }
}

fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() { "trace".to_owned() } else { out }
}

/// Asserts that a [`Trace`] (or collector guard) conforms to a `.spock` specification.
///
/// ```no_run
/// let trace = spock_trace::Trace::new();
/// spock_trace::assert_conforms!(trace, "specs/counter.spock", "two");
/// spock_trace::assert_conforms!(trace, "specs/single_model.spock");
/// ```
#[cfg(feature = "check")]
#[macro_export]
macro_rules! assert_conforms {
    ($trace:expr, $spec:expr $(,)?) => {
        $crate::assert_conforms($spec, ::core::option::Option::None, &$trace)
    };
    ($trace:expr, $spec:expr, $model:expr $(,)?) => {
        $crate::assert_conforms($spec, ::core::option::Option::Some($model), &$trace)
    };
}

/// Asserts that a [`Trace`] (or collector guard) diverges from a `.spock` specification.
///
/// ```no_run
/// let trace = spock_trace::Trace::new();
/// spock_trace::assert_diverges!(trace, "specs/counter.spock", "two");
/// spock_trace::assert_diverges!(trace, "specs/single_model.spock");
/// ```
#[cfg(feature = "check")]
#[macro_export]
macro_rules! assert_diverges {
    ($trace:expr, $spec:expr $(,)?) => {
        $crate::assert_diverges($spec, ::core::option::Option::None, &$trace)
    };
    ($trace:expr, $spec:expr, $model:expr $(,)?) => {
        $crate::assert_diverges($spec, ::core::option::Option::Some($model), &$trace)
    };
}
