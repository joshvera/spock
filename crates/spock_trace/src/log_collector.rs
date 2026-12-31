//! Collect spock traces from `log` records (both structured `kv` fields and formatted messages).
//!
//! Production code only needs `log` — no dependency on `spock_trace`:
//!
//! ```no_run
//! // Structured `log::kv` fields:
//! log::info!(target: "spock", event = "init", x = 0, done = "[]"; "");
//! log::info!(target: "spock", action = "incr", arg = "a", x = 1; "");
//!
//! // Or JSON / key=value messages:
//! log::info!(target: "spock", r#"{{"action":"incr","args":["b"],"state":{{"x":2}}}}"#);
//! ```
//!
//! In `cargo test`, [`capture`] installs a process-global router once and isolates each test
//! thread so parallel tests record into separate traces:
//!
//! ```no_run
//! let run = spock_trace::log::capture();
//! // ... exercise code under test ...
//! run.check("specs/counter.spock", Some("two")).unwrap();
//! ```

use std::{
    collections::BTreeMap,
    fmt, io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use log::{
    Level as LogLevel, LevelFilter, Log, Metadata, Record, SetLoggerError,
    kv::{Error as KvError, Key, VisitSource},
};
use serde_json::{Number, Value};

use crate::{
    AsTrace, CapturedRecord, Level, TargetFilter, Trace, TraceEvent,
    event::{Mapper, default_mapper, parse_str_field},
};

#[cfg(feature = "check")]
use crate::{Matched, Rejected, check::DropExpectation};
#[cfg(feature = "check")]
use std::path::Path;

/// A standalone `log::Log` implementation that turns matching `log` records into [`Trace`] lines.
///
/// Can be composed into any custom logger dispatcher, or installed for tests via
/// [`Logger::install_thread`] (parallel-test safe) or [`Logger::install_global`].
#[derive(Clone)]
pub struct Logger {
    trace: Trace,
    target: TargetFilter,
    max_level: LevelFilter,
    mapper: Mapper,
}

impl Logger {
    /// A logger that records `log` entries targeting `"spock"` or `"spock::*"` into `trace`
    /// using spock's default conventions (see [`CapturedRecord::into_default_event`]).
    pub fn new(trace: Trace) -> Self {
        Self {
            trace,
            target: TargetFilter::default(),
            max_level: LevelFilter::Trace,
            mapper: default_mapper(),
        }
    }

    /// Filters records to `target == prefix` or `target.starts_with("{prefix}::")`.
    pub fn with_target(mut self, prefix: impl Into<String>) -> Self {
        self.target = TargetFilter::Prefix(prefix.into());
        self
    }

    /// Inspects records from every `log` target (typically combined with [`Self::with_mapper`]).
    pub fn all_targets(mut self) -> Self {
        self.target = TargetFilter::All;
        self
    }

    /// Sets the maximum log level accepted by this logger (default: `LevelFilter::Trace`).
    pub fn with_max_level(mut self, level: LevelFilter) -> Self {
        self.max_level = level;
        self
    }

    /// Supplies a custom mapper translating domain `log` records into [`TraceEvent`]s.
    /// Return `None` to ignore a record.
    pub fn with_mapper(
        mut self,
        mapper: impl Fn(&CapturedRecord) -> Option<TraceEvent> + Send + Sync + 'static,
    ) -> Self {
        self.mapper = std::sync::Arc::new(mapper);
        self
    }

    /// The [`Trace`] this logger records into.
    pub fn trace(&self) -> &Trace {
        &self.trace
    }

    /// Installs this logger for the current thread via spock's process-global router.
    ///
    /// Safe to call concurrently from parallel `cargo test` threads: each thread only captures
    /// its own `log::*!` calls. The most recently installed live guard takes precedence.
    pub fn try_install_thread(self) -> Result<Guard, SetLoggerError> {
        ensure_router()?;
        let trace = self.trace.clone();
        let logger = Arc::new(self);
        let sinks = THREAD_SINKS.with(Arc::clone);
        sinks.lock().unwrap_or_else(|p| p.into_inner()).push(Arc::clone(&logger));
        Ok(Guard {
            trace,
            sinks,
            logger: Some(logger),
            #[cfg(feature = "check")]
            expectation: None,
        })
    }

    /// Same as [`Self::try_install_thread`], panicking if another non-spock global logger was
    /// already installed before the first spock capture.
    pub fn install_thread(self) -> Guard {
        self.try_install_thread().expect(
            "a global `log` logger is already installed; compose `spock_trace::log::Logger` with it instead",
        )
    }

    /// Installs this logger across all threads without a thread-local guard (useful when a test
    /// spawns worker threads that emit `log::*!` records). Automatically unregistered on `Drop`.
    pub fn try_install_global(self) -> Result<GlobalGuard, SetLoggerError> {
        let router = ensure_router()?;
        let trace = self.trace.clone();
        let id = NEXT_SINK_ID.fetch_add(1, Ordering::Relaxed);
        router
            .global_sinks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(GlobalSink { id, logger: self });
        Ok(GlobalGuard {
            trace,
            id,
            active: true,
            #[cfg(feature = "check")]
            expectation: None,
        })
    }

    /// Same as [`Self::try_install_global`], panicking if another non-spock global logger was
    /// already installed.
    pub fn install_global(self) -> GlobalGuard {
        self.try_install_global().expect(
            "a global `log` logger is already installed; compose `spock_trace::log::Logger` with it instead",
        )
    }

    fn handle(&self, record: &Record<'_>) {
        if record.level() > self.max_level || !self.target.matches(record.target()) {
            return;
        }
        let mut visitor = KvVisitor::default();
        let _ = record.key_values().visit(&mut visitor);

        let raw_msg = record.args().to_string();
        let message = if raw_msg.is_empty() { None } else { Some(raw_msg) };
        let captured = CapturedRecord {
            target: record.target().to_owned(),
            level: map_level(record.level()),
            message,
            fields: visitor.fields,
            spans: Vec::new(),
        };
        if let Some(event) = (self.mapper)(&captured) {
            self.trace.push(event);
        }
    }
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= self.max_level && self.target.matches(metadata.target())
    }

    fn log(&self, record: &Record<'_>) {
        self.handle(record);
    }

    fn flush(&self) {}
}

impl fmt::Debug for Logger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Logger")
            .field("target", &self.target)
            .field("max_level", &self.max_level)
            .field("trace", &self.trace)
            .finish()
    }
}

/// Active thread-scoped `log` capture guard. Dropping it unregisters only this capture
/// and, if configured with [`Self::check_on_drop`] or [`expect`], validates the trace.
pub struct Guard {
    trace: Trace,
    sinks: ThreadSinks,
    logger: Option<Arc<Logger>>,
    #[cfg(feature = "check")]
    expectation: Option<DropExpectation>,
}

impl fmt::Debug for Guard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Guard").field("trace", &self.trace).finish()
    }
}

impl AsTrace for Guard {
    fn as_trace(&self) -> &Trace {
        &self.trace
    }
}

impl Guard {
    /// The [`Trace`] being collected.
    pub fn trace(&self) -> &Trace {
        &self.trace
    }

    /// Consumes the guard without running any drop check and returns the recorded [`Trace`].
    pub fn into_trace(mut self) -> Trace {
        #[cfg(feature = "check")]
        {
            self.expectation = None;
        }
        self.unregister();
        self.trace.clone()
    }

    /// Checks the collected trace against `model` of `spec` (or its only model).
    #[cfg(feature = "check")]
    pub fn check(&self, spec: impl AsRef<Path>, model: Option<&str>) -> Result<Matched, Rejected> {
        self.trace.check(spec, model)
    }

    /// Asserts that the collected trace conforms to `model` of `spec`.
    #[cfg(feature = "check")]
    #[track_caller]
    pub fn assert_conforms(&self, spec: impl AsRef<Path>, model: Option<&str>) -> Matched {
        self.trace.assert_conforms(spec, model)
    }

    /// Asserts that the collected trace diverges from `model` of `spec`.
    #[cfg(feature = "check")]
    #[track_caller]
    pub fn assert_diverges(&self, spec: impl AsRef<Path>, model: Option<&str>) -> Rejected {
        self.trace.assert_diverges(spec, model)
    }

    /// Automatically verifies the captured trace against `spec` / `model` when this guard is
    /// dropped (unless the thread is already panicking).
    #[cfg(feature = "check")]
    pub fn check_on_drop(mut self, spec: impl AsRef<Path>, model: Option<&str>) -> Self {
        self.expectation = Some(DropExpectation::new(spec, model));
        self
    }

    /// Stops capturing immediately, disarms any drop check, and validates against the
    /// configured expectation.
    #[cfg(feature = "check")]
    pub fn finish(mut self) -> Result<Matched, Rejected> {
        self.unregister();
        let expectation = self
            .expectation
            .take()
            .expect("Guard::finish requires check_on_drop(...) or log::expect(...)");
        expectation.verify(&self.trace)
    }

    fn unregister(&mut self) {
        if let Some(logger) = self.logger.take() {
            let mut sinks = self.sinks.lock().unwrap_or_else(|p| p.into_inner());
            sinks.retain(|sink| !Arc::ptr_eq(sink, &logger));
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.unregister();
        #[cfg(feature = "check")]
        if let Some(expectation) = self.expectation.take() {
            expectation.verify_on_drop(&self.trace);
        }
    }
}

/// Active process-wide `log` capture guard for multi-threaded tests. Dropping it unregisters
/// this sink and, if configured with [`Self::check_on_drop`] or [`expect_global`], validates
/// the trace.
pub struct GlobalGuard {
    trace: Trace,
    id: u64,
    active: bool,
    #[cfg(feature = "check")]
    expectation: Option<DropExpectation>,
}

impl fmt::Debug for GlobalGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GlobalGuard").field("id", &self.id).field("trace", &self.trace).finish()
    }
}

impl AsTrace for GlobalGuard {
    fn as_trace(&self) -> &Trace {
        &self.trace
    }
}

impl GlobalGuard {
    /// The [`Trace`] being collected.
    pub fn trace(&self) -> &Trace {
        &self.trace
    }

    /// Consumes the guard without running any drop check and returns the recorded [`Trace`].
    pub fn into_trace(mut self) -> Trace {
        #[cfg(feature = "check")]
        {
            self.expectation = None;
        }
        self.unregister();
        self.trace.clone()
    }

    /// Checks the collected trace against `model` of `spec` (or its only model).
    #[cfg(feature = "check")]
    pub fn check(&self, spec: impl AsRef<Path>, model: Option<&str>) -> Result<Matched, Rejected> {
        self.trace.check(spec, model)
    }

    /// Asserts that the collected trace conforms to `model` of `spec`.
    #[cfg(feature = "check")]
    #[track_caller]
    pub fn assert_conforms(&self, spec: impl AsRef<Path>, model: Option<&str>) -> Matched {
        self.trace.assert_conforms(spec, model)
    }

    /// Asserts that the collected trace diverges from `model` of `spec`.
    #[cfg(feature = "check")]
    #[track_caller]
    pub fn assert_diverges(&self, spec: impl AsRef<Path>, model: Option<&str>) -> Rejected {
        self.trace.assert_diverges(spec, model)
    }

    /// Automatically verifies the captured trace against `spec` / `model` when this guard is
    /// dropped (unless the thread is already panicking).
    #[cfg(feature = "check")]
    pub fn check_on_drop(mut self, spec: impl AsRef<Path>, model: Option<&str>) -> Self {
        self.expectation = Some(DropExpectation::new(spec, model));
        self
    }

    /// Stops capturing immediately, disarms any drop check, and validates against the
    /// configured expectation.
    #[cfg(feature = "check")]
    pub fn finish(mut self) -> Result<Matched, Rejected> {
        self.unregister();
        let expectation = self
            .expectation
            .take()
            .expect("GlobalGuard::finish requires check_on_drop(...) or log::expect_global(...)");
        expectation.verify(&self.trace)
    }

    fn unregister(&mut self) {
        if self.active {
            self.active = false;
            let mut sinks = ROUTER.global_sinks.lock().unwrap_or_else(|p| p.into_inner());
            sinks.retain(|sink| sink.id != self.id);
        }
    }
}

impl Drop for GlobalGuard {
    fn drop(&mut self) {
        self.unregister();
        #[cfg(feature = "check")]
        if let Some(expectation) = self.expectation.take() {
            expectation.verify_on_drop(&self.trace);
        }
    }
}

/// Starts capturing `log` records targeting `"spock"` / `"spock::*"` on the current thread into
/// a fresh in-memory [`Trace`].
pub fn capture() -> Guard {
    Logger::new(Trace::new()).install_thread()
}

/// Starts capturing `log` records targeting `"spock"` / `"spock::*"` on the current thread into
/// `trace`.
pub fn capture_to(trace: Trace) -> Guard {
    Logger::new(trace).install_thread()
}

/// Starts capturing `log` records for a test named `name`.
///
/// Honors `SPOCK_TRACE_DIR`: when set, streams each record to `$SPOCK_TRACE_DIR/<name>.jsonl`
/// so `spock trace` can validate the emitted file after `cargo test`.
pub fn capture_for_test(name: &str) -> io::Result<Guard> {
    Ok(capture_to(Trace::for_test(name)?))
}

/// Starts capturing `log` records targeting `"spock"` / `"spock::*"` across all threads.
pub fn capture_global() -> GlobalGuard {
    Logger::new(Trace::new()).install_global()
}

/// Starts capturing `log` records across all threads into `trace`.
pub fn capture_global_to(trace: Trace) -> GlobalGuard {
    Logger::new(trace).install_global()
}

/// Starts capturing `log` records across all threads for a test named `name`, honoring
/// `SPOCK_TRACE_DIR`.
pub fn capture_global_for_test(name: &str) -> io::Result<GlobalGuard> {
    Ok(capture_global_to(Trace::for_test(name)?))
}

/// Captures `log` records on the current thread and automatically asserts conformance against
/// `spec` / `model` when the returned [`Guard`] is dropped.
#[cfg(feature = "check")]
pub fn expect(spec: impl AsRef<Path>, model: Option<&str>) -> Guard {
    capture().check_on_drop(spec, model)
}

/// Captures `log` records across all threads and automatically asserts conformance against
/// `spec` / `model` when the returned [`GlobalGuard`] is dropped.
#[cfg(feature = "check")]
pub fn expect_global(spec: impl AsRef<Path>, model: Option<&str>) -> GlobalGuard {
    capture_global().check_on_drop(spec, model)
}

#[cfg(feature = "check")]
impl crate::Spec<'_> {
    /// Captures `log` records on the current thread and verifies conformance on drop.
    pub fn expect_log(&self) -> Guard {
        expect(self.path, self.model)
    }

    /// Captures `log` records across all threads and verifies conformance on drop.
    pub fn expect_log_global(&self) -> GlobalGuard {
        expect_global(self.path, self.model)
    }
}

/// Runs `f` with `log` records targeting `"spock"` / `"spock::*"` captured into `trace`.
pub fn with_capture<R>(trace: Trace, f: impl FnOnce() -> R) -> R {
    let _guard = capture_to(trace);
    f()
}

struct GlobalSink {
    id: u64,
    logger: Logger,
}

struct Router {
    global_sinks: Mutex<Vec<GlobalSink>>,
}

static ROUTER: Router = Router { global_sinks: Mutex::new(Vec::new()) };
static ROUTER_STATE: Mutex<Option<bool>> = Mutex::new(None);
static NEXT_SINK_ID: AtomicU64 = AtomicU64::new(1);

// A guard can be dropped on another thread. Keep its original registry with it.
type ThreadSinks = Arc<Mutex<Vec<Arc<Logger>>>>;

thread_local! {
    static THREAD_SINKS: ThreadSinks = ThreadSinks::default();
}

fn thread_logger() -> Option<Arc<Logger>> {
    // Release the lock before invoking the user-supplied mapper.
    THREAD_SINKS
        .try_with(|sinks| sinks.lock().unwrap_or_else(|p| p.into_inner()).last().cloned())
        .ok()
        .flatten()
}

fn ensure_router() -> Result<&'static Router, SetLoggerError> {
    let mut state = ROUTER_STATE.lock().unwrap_or_else(|p| p.into_inner());
    if *state == Some(true) {
        return Ok(&ROUTER);
    }
    match log::set_logger(&ROUTER) {
        Ok(()) => {
            log::set_max_level(LevelFilter::Trace);
            *state = Some(true);
            Ok(&ROUTER)
        }
        Err(err) => {
            *state = Some(false);
            Err(err)
        }
    }
}

impl Log for Router {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        if thread_logger().is_some_and(|logger| logger.enabled(metadata)) {
            return true;
        }
        let sinks = self.global_sinks.lock().unwrap_or_else(|p| p.into_inner());
        sinks.iter().any(|sink| sink.logger.enabled(metadata))
    }

    fn log(&self, record: &Record<'_>) {
        if let Some(logger) = thread_logger() {
            logger.handle(record);
            return;
        }
        let sinks = self.global_sinks.lock().unwrap_or_else(|p| p.into_inner());
        for sink in sinks.iter() {
            sink.logger.handle(record);
        }
    }

    fn flush(&self) {}
}

fn map_level(level: LogLevel) -> Level {
    match level {
        LogLevel::Error => Level::Error,
        LogLevel::Warn => Level::Warn,
        LogLevel::Info => Level::Info,
        LogLevel::Debug => Level::Debug,
        LogLevel::Trace => Level::Trace,
    }
}

#[derive(Default)]
struct KvVisitor {
    fields: BTreeMap<String, Value>,
}

impl<'kvs> VisitSource<'kvs> for KvVisitor {
    fn visit_pair(&mut self, key: Key<'kvs>, value: log::kv::Value<'kvs>) -> Result<(), KvError> {
        let json = if let Some(b) = value.to_bool() {
            Value::Bool(b)
        } else if let Some(n) = value.to_i64() {
            Value::Number(n.into())
        } else if let Some(n) = value.to_u64() {
            Value::Number(n.into())
        } else if let Some(f) = value.to_f64() {
            Number::from_f64(f).map(Value::Number).unwrap_or_else(|| Value::String(f.to_string()))
        } else if let Some(s) = value.to_borrowed_str() {
            parse_str_field(s)
        } else {
            parse_str_field(&value.to_string())
        };
        self.fields.insert(key.as_str().to_owned(), json);
        Ok(())
    }
}
