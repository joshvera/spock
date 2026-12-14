//! Hardened JSON-RPC 2.0 `spockd` server built on `jsonrpc-core` + `notify` background cache warming.
//!
//! Architecture & hardening:
//! - Standard JSON-RPC 2.0 dispatch via `jsonrpc_core::IoHandler` (serving Unix domain sockets
//!   with `0o600` permissions, plus `--stdio` mode on all platforms).
//! - Single dedicated engine actor thread owns all Cranelift JIT `Session`s and live trace/drive
//!   sessions (zero cross-thread JIT contention).
//! - Background `notify::RecommendedWatcher` watches directories of cached/registered `.spock`
//!   specs and pre-warms modified models automatically the moment a file is saved.
//! - Defensive bounds: 16 MiB max RPC line cap, max 128 concurrent live sessions with automatic
//!   idle session eviction, and stale-socket checks preventing clobbering a live daemon.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs,
    io::{self, BufRead, BufReader, Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::os::unix::{
    fs::PermissionsExt as _,
    net::{UnixListener, UnixStream},
};

use jsonrpc_core::{Error as RpcError, ErrorCode, IoHandler, Params, Value};
use notify::{Event as NotifyEvent, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use serde_json::json;
use spock_engine::trace::{
    GenerateOptions, GenerateStrategy, Options as TraceOptions, Outcome as TraceOutcome, Session,
};
use spock_ir::Program;
use spock_report::{Sources, TraceFile, json as report_json, json::TraceCoverage};
use spock_smt::{ProveOptions, ProveOutcome, Solver};

use crate::daemon::protocol::{
    CachedModelInfo, CheckParams, CheckResult, CoverageSummary, EnabledStepInfo,
    GeneratedTraceJson, PingInfo, ProveParams, ProveResult, SessionChooseParams,
    SessionChooseResult, SessionFinishParams, SessionFinishResult, SessionOpenParams,
    SessionOpenResult, SessionPushParams, SessionPushResult, SessionStepsParams,
    SessionStepsResult, SessionSummary, StatusInfo, TraceCheckParams, TraceCheckResult,
    TraceGenParams, TraceGenResult, ViolationSummary, WatchParams, WatchResult,
};

const MAX_RECENT_VIOLATIONS: usize = 50;
const MAX_ACTIVE_SESSIONS: usize = 128;
const SESSION_IDLE_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_RPC_LINE_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB

pub struct ServeOptions {
    pub socket: PathBuf,
    pub idle_timeout_secs: u64,
    pub initial_watch: Vec<PathBuf>,
    pub max_memory_bytes: Option<u64>,
}

enum EngineMsg {
    Rpc { method: String, params: Value, reply: mpsc::Sender<Result<Value, String>> },
    FileChanged(PathBuf),
}

#[derive(Hash, PartialEq, Eq, Clone)]
struct CacheKey {
    spec: PathBuf,
    model: Option<String>,
    root: Option<PathBuf>,
}

struct CachedModel {
    spec_display: String,
    model_name: String,
    fingerprint: [u8; 32],
    source: String,
    program: Program,
    session: Session,
    compile_ms: f64,
    hits: u64,
}

struct LiveSession {
    id: String,
    name: Option<String>,
    spec: String,
    model: String,
    source: String,
    program: Program,
    session: Session,
    opened_at: Instant,
    last_touched: Instant,
    events_ndjson: String,
    status: String,
    last_outcome: Option<String>,
    action_hits: HashMap<String, usize>,
    rng_state: u64,
}

struct EngineState {
    socket: PathBuf,
    max_memory_bytes: Option<u64>,
    started_at: Instant,
    last_activity: Instant,
    requests_served: u64,
    prewarmed_count: u64,
    next_session_id: u64,
    next_violation_id: u64,
    cache: HashMap<CacheKey, CachedModel>,
    sessions: BTreeMap<String, LiveSession>,
    violations: VecDeque<ViolationSummary>,
    watched_dirs: BTreeSet<PathBuf>,
    watcher: Option<RecommendedWatcher>,
}

fn build_rpc_handler(tx: mpsc::Sender<EngineMsg>, shutdown: Arc<AtomicBool>) -> IoHandler {
    let mut io = IoHandler::new();

    for method in [
        "ping",
        "status",
        "shutdown",
        "watch.add",
        "check",
        "prove",
        "trace.check",
        "trace.gen",
        "session.open",
        "session.steps",
        "session.choose",
        "session.push",
        "session.finish",
        "session.list",
        "violations.list",
    ] {
        let tx = tx.clone();
        let sd = Arc::clone(&shutdown);
        let method_owned = method.to_owned();
        io.add_sync_method(method, move |params: Params| {
            let val = match params {
                Params::None => json!({}),
                Params::Map(m) => Value::Object(m),
                Params::Array(a) => Value::Array(a),
            };
            let (reply_tx, reply_rx) = mpsc::channel();
            tx.send(EngineMsg::Rpc { method: method_owned.clone(), params: val, reply: reply_tx })
                .map_err(|_| RpcError {
                    code: ErrorCode::InternalError,
                    message: "spockd engine channel closed".into(),
                    data: None,
                })?;
            let result = reply_rx.recv().map_err(|_| RpcError {
                code: ErrorCode::InternalError,
                message: "spockd engine dropped reply".into(),
                data: None,
            })?;
            if method_owned == "shutdown" {
                sd.store(true, Ordering::SeqCst);
            }
            result.map_err(|msg| RpcError {
                code: ErrorCode::ServerError(-32000),
                message: msg,
                data: None,
            })
        });
    }

    io
}

/// Serves JSON-RPC 2.0 over a Unix domain socket until `shutdown` or idle timeout.
#[cfg(unix)]
pub fn serve_unix(opts: ServeOptions) -> Result<(), String> {
    if opts.socket.exists() {
        // Refuse to clobber an already-live daemon on the same socket.
        if UnixStream::connect(&opts.socket).is_ok() {
            return Err(format!("spockd is already running on {}", opts.socket.display()));
        }
        let _ = fs::remove_file(&opts.socket);
    }
    if let Some(parent) = opts.socket.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create socket dir {}: {e}", parent.display()))?;
    }
    let listener = UnixListener::bind(&opts.socket)
        .map_err(|e| format!("bind {}: {e}", opts.socket.display()))?;
    let _ = fs::set_permissions(&opts.socket, fs::Permissions::from_mode(0o600));
    listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking: {e}"))?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let watchdog = spock_engine::memory::spawn_watchdog(
        spock_engine::memory::Budget::from_max(opts.max_memory_bytes),
        Duration::from_millis(150),
        Arc::clone(&shutdown),
    );
    let (tx, engine_handle) = spawn_engine(
        opts.socket.clone(),
        opts.initial_watch,
        opts.max_memory_bytes,
        Arc::clone(&shutdown),
    );
    let io = Arc::new(build_rpc_handler(tx.clone(), Arc::clone(&shutdown)));

    let idle_limit =
        (opts.idle_timeout_secs > 0).then(|| Duration::from_secs(opts.idle_timeout_secs));
    let mut last_conn = Instant::now();

    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                // On macOS/BSD, accepted sockets inherit O_NONBLOCK from the listener!
                let _ = stream.set_nonblocking(false);
                last_conn = Instant::now();
                let io = Arc::clone(&io);
                let sd = Arc::clone(&shutdown);
                thread::spawn(move || handle_unix_client(stream, &io, &sd));
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                if let Some(limit) = idle_limit
                    && last_conn.elapsed() >= limit
                {
                    shutdown.store(true, Ordering::SeqCst);
                    break;
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(25));
            }
        }
    }

    shutdown.store(true, Ordering::SeqCst);
    drop(tx);
    let _ = engine_handle.join();
    if let Some(h) = watchdog {
        let _ = h.join();
    }
    let _ = fs::remove_file(&opts.socket);
    Ok(())
}

#[cfg(not(unix))]
pub fn serve_unix(_opts: ServeOptions) -> Result<(), String> {
    Err("spockd Unix domain socket mode is only supported on Unix platforms (use --stdio)".into())
}

/// Serves JSON-RPC 2.0 line-by-line over stdin/stdout (works on all platforms).
pub fn serve_stdio(opts: ServeOptions) -> Result<(), String> {
    let shutdown = Arc::new(AtomicBool::new(false));
    let _watchdog = spock_engine::memory::spawn_watchdog(
        spock_engine::memory::Budget::from_max(opts.max_memory_bytes),
        Duration::from_millis(150),
        Arc::clone(&shutdown),
    );
    let (tx, engine_handle) =
        spawn_engine(opts.socket, opts.initial_watch, opts.max_memory_bytes, Arc::clone(&shutdown));
    let io = build_rpc_handler(tx.clone(), Arc::clone(&shutdown));

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();

    while !shutdown.load(Ordering::SeqCst) {
        match read_bounded_line(&mut reader, MAX_RPC_LINE_BYTES) {
            Ok(None) => break,
            Ok(Some(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(resp) = io.handle_request_sync(trimmed) {
                    let _ = writeln!(writer, "{resp}");
                    let _ = writer.flush();
                }
            }
            Err(msg) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32600, "message": msg }
                });
                let _ = writeln!(writer, "{err_resp}");
                let _ = writer.flush();
                break;
            }
        }
    }

    drop(tx);
    let _ = engine_handle.join();
    Ok(())
}

#[cfg(unix)]
fn handle_unix_client(stream: UnixStream, io: &IoHandler, shutdown: &AtomicBool) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(120)));
    let Ok(writer_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut writer = writer_stream;

    while !shutdown.load(Ordering::SeqCst) {
        match read_bounded_line(&mut reader, MAX_RPC_LINE_BYTES) {
            Ok(None) => break,
            Ok(Some(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(resp) = io.handle_request_sync(trimmed)
                    && (writeln!(writer, "{resp}").is_err() || writer.flush().is_err())
                {
                    break;
                }
            }
            Err(msg) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32600, "message": msg }
                });
                let _ = writeln!(writer, "{err_resp}");
                let _ = writer.flush();
                break;
            }
        }
    }
}

/// Reads a single `\n`-delimited line while refusing lines larger than `max_bytes`.
fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: u64) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    let n = reader
        .take(max_bytes + 1)
        .read_until(b'\n', &mut buf)
        .map_err(|e| format!("read error: {e}"))?;
    if n == 0 {
        return Ok(None);
    }
    if (n as u64) > max_bytes {
        return Err(format!("JSON-RPC request exceeded max line size ({max_bytes} bytes)"));
    }
    String::from_utf8(buf).map(Some).map_err(|e| format!("invalid UTF-8 in JSON-RPC request: {e}"))
}

fn spawn_engine(
    socket: PathBuf,
    initial_watch: Vec<PathBuf>,
    max_memory_bytes: Option<u64>,
    shutdown: Arc<AtomicBool>,
) -> (mpsc::Sender<EngineMsg>, thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel::<EngineMsg>();
    let watch_tx = tx.clone();

    let handle = thread::Builder::new()
        .name("spockd-engine".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let watcher =
                notify::recommended_watcher(move |res: Result<NotifyEvent, notify::Error>| {
                    if let Ok(event) = res
                        && is_mutation_event(&event.kind)
                    {
                        for p in event.paths {
                            if p.extension().and_then(|e| e.to_str()) == Some("spock") {
                                let _ = watch_tx.send(EngineMsg::FileChanged(p));
                            }
                        }
                    }
                })
                .ok();

            let mut state = EngineState {
                socket,
                max_memory_bytes,
                started_at: Instant::now(),
                last_activity: Instant::now(),
                requests_served: 0,
                prewarmed_count: 0,
                next_session_id: 1,
                next_violation_id: 1,
                cache: HashMap::new(),
                sessions: BTreeMap::new(),
                violations: VecDeque::new(),
                watched_dirs: BTreeSet::new(),
                watcher,
            };

            for p in initial_watch {
                let _ = state.watch_path(&p);
            }

            while let Ok(msg) = rx.recv() {
                state.reap_idle_sessions();
                match msg {
                    EngineMsg::Rpc { method, params, reply } => {
                        state.last_activity = Instant::now();
                        state.requests_served += 1;
                        let is_shutdown = method == "shutdown";
                        let out = state.dispatch(&method, params);
                        let _ = reply.send(out);
                        if is_shutdown {
                            shutdown.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                    EngineMsg::FileChanged(path) => {
                        state.handle_file_changed(&path);
                    }
                }
            }
        })
        .expect("spawn spockd engine thread");

    (tx, handle)
}

impl EngineState {
    fn dispatch(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "ping" => to_val(PingInfo {
                pong: true,
                version: env!("CARGO_PKG_VERSION").to_owned(),
                pid: std::process::id(),
            }),
            "status" => to_val(self.status_info()),
            "shutdown" => Ok(json!({ "ok": true })),
            "watch.add" => {
                let p: WatchParams = from_val(params)?;
                to_val(self.watch_path(Path::new(&p.path))?)
            }
            "check" => {
                let p: CheckParams = from_val(params)?;
                to_val(self.handle_check(p)?)
            }
            "prove" => {
                let p: ProveParams = from_val(params)?;
                to_val(self.handle_prove(p)?)
            }
            "trace.check" => {
                let p: TraceCheckParams = from_val(params)?;
                to_val(self.handle_trace_check(p)?)
            }
            "trace.gen" => {
                let p: TraceGenParams = from_val(params)?;
                to_val(self.handle_trace_gen(p)?)
            }
            "session.open" => {
                let p: SessionOpenParams = from_val(params)?;
                to_val(self.handle_session_open(p)?)
            }
            "session.steps" => {
                let p: SessionStepsParams = from_val(params)?;
                to_val(self.handle_session_steps(p)?)
            }
            "session.choose" => {
                let p: SessionChooseParams = from_val(params)?;
                to_val(self.handle_session_choose(p)?)
            }
            "session.push" => {
                let p: SessionPushParams = from_val(params)?;
                to_val(self.handle_session_push(p)?)
            }
            "session.finish" => {
                let p: SessionFinishParams = from_val(params)?;
                to_val(self.handle_session_finish(p)?)
            }
            "session.list" => {
                let list: Vec<SessionSummary> = self
                    .sessions
                    .values()
                    .map(|s| SessionSummary {
                        session_id: s.id.clone(),
                        name: s.name.clone(),
                        spec: s.spec.clone(),
                        model: s.model.clone(),
                        matched: s.session.matched(),
                        status: s.status.clone(),
                        age_ms: s.opened_at.elapsed().as_millis() as u64,
                    })
                    .collect();
                to_val(list)
            }
            "violations.list" => {
                let list: Vec<ViolationSummary> = self.violations.iter().cloned().collect();
                to_val(list)
            }
            other => Err(format!("unknown RPC method: `{other}`")),
        }
    }

    fn status_info(&self) -> StatusInfo {
        let mut cached_models: Vec<CachedModelInfo> = self
            .cache
            .values()
            .map(|m| CachedModelInfo {
                spec: m.spec_display.clone(),
                model: m.model_name.clone(),
                hits: m.hits,
                compile_ms: m.compile_ms,
            })
            .collect();
        cached_models.sort_by(|a, b| a.spec.cmp(&b.spec).then(a.model.cmp(&b.model)));
        let mem = spock_engine::memory::Snapshot::current();
        let budget = spock_engine::memory::Budget::from_max(self.max_memory_bytes);
        StatusInfo {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            pid: std::process::id(),
            socket: self.socket.display().to_string(),
            uptime_ms: self.started_at.elapsed().as_millis() as u64,
            requests_served: self.requests_served,
            prewarmed_count: self.prewarmed_count,
            watched_dirs: self.watched_dirs.iter().map(|d| d.display().to_string()).collect(),
            cached_models,
            active_sessions: self.sessions.len(),
            recent_violations: self.violations.iter().cloned().collect(),
            memory_rss_bytes: mem.map(|s| s.process_bytes),
            memory_available_bytes: mem.map(|s| s.available_bytes),
            memory_limit_bytes: budget.max_bytes,
        }
    }

    fn record_violation(
        &mut self,
        source: &str,
        spec: &str,
        model: &str,
        outcome: &str,
        message: &str,
    ) {
        let id = self.next_violation_id;
        self.next_violation_id += 1;
        if self.violations.len() >= MAX_RECENT_VIOLATIONS {
            self.violations.pop_front();
        }
        self.violations.push_back(ViolationSummary {
            id,
            source: source.to_owned(),
            spec: spec.to_owned(),
            model: model.to_owned(),
            outcome: outcome.to_owned(),
            message: message.to_owned(),
        });
    }

    fn reap_idle_sessions(&mut self) {
        self.sessions.retain(|_, s| s.last_touched.elapsed() < SESSION_IDLE_TTL);
    }

    fn ensure_watching_parent(&mut self, spec_path: &Path) {
        let Some(dir) = spec_path.parent() else {
            return;
        };
        let canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        if self.watched_dirs.contains(&canon) {
            return;
        }
        if let Some(watcher) = &mut self.watcher
            && watcher.watch(&canon, RecursiveMode::NonRecursive).is_ok()
        {
            self.watched_dirs.insert(canon);
        }
    }

    fn watch_path(&mut self, path: &Path) -> Result<WatchResult, String> {
        let canon =
            fs::canonicalize(path).map_err(|e| format!("watch path {}: {e}", path.display()))?;
        let mut specs = Vec::new();
        if canon.is_file() {
            if let Some(parent) = canon.parent() {
                self.ensure_watching_dir(parent)?;
            }
            if canon.extension().and_then(|e| e.to_str()) == Some("spock") {
                specs.push(canon.clone());
            }
        } else if canon.is_dir() {
            self.ensure_watching_dir(&canon)?;
            collect_spock_files(&canon, &mut specs);
        }
        let mut prewarmed = 0usize;
        for spec in specs {
            if self.prewarm_spec_file(&spec) {
                prewarmed += 1;
            }
        }
        Ok(WatchResult {
            path: canon.display().to_string(),
            prewarmed,
            watched_dirs: self.watched_dirs.len(),
        })
    }

    fn ensure_watching_dir(&mut self, dir: &Path) -> Result<(), String> {
        let canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        if self.watched_dirs.contains(&canon) {
            return Ok(());
        }
        if let Some(watcher) = &mut self.watcher {
            watcher
                .watch(&canon, RecursiveMode::Recursive)
                .map_err(|e| format!("watch {}: {e}", canon.display()))?;
            self.watched_dirs.insert(canon);
        }
        Ok(())
    }

    fn prewarm_spec_file(&mut self, spec_path: &Path) -> bool {
        let spec_str = spec_path.to_string_lossy().to_string();
        match self.get_or_compile(&spec_str, None, None, None) {
            Ok((_, _)) => {
                self.prewarmed_count += 1;
                true
            }
            Err(_) => false,
        }
    }

    fn handle_file_changed(&mut self, changed: &Path) {
        let canon = fs::canonicalize(changed).unwrap_or_else(|_| changed.to_path_buf());
        let matching_keys: Vec<CacheKey> =
            self.cache.keys().filter(|k| k.spec == canon).cloned().collect();
        if matching_keys.is_empty() {
            let _ = self.prewarm_spec_file(&canon);
            return;
        }
        let Ok(fp) = file_fingerprint(&canon) else {
            return;
        };
        for key in matching_keys {
            if self.cache.get(&key).is_some_and(|entry| entry.fingerprint == fp) {
                continue;
            }
            let spec_str = key.spec.to_string_lossy().to_string();
            let root_str = key.root.as_ref().map(|r| r.to_string_lossy().to_string());
            if let Ok((_, false)) =
                self.get_or_compile(&spec_str, key.model.as_deref(), root_str.as_deref(), None)
            {
                self.prewarmed_count += 1;
            }
        }
    }

    fn get_or_compile(
        &mut self,
        spec: &str,
        model: Option<&str>,
        root: Option<&str>,
        max_states: Option<usize>,
    ) -> Result<(&mut CachedModel, bool), String> {
        let spec_path =
            fs::canonicalize(spec).map_err(|e| format!("cannot access spec `{spec}`: {e}"))?;
        let root_path = match root {
            Some(r) => {
                Some(fs::canonicalize(r).map_err(|e| format!("cannot access root `{r}`: {e}"))?)
            }
            None => None,
        };
        let key = CacheKey {
            spec: spec_path.clone(),
            model: model.map(ToOwned::to_owned),
            root: root_path.clone(),
        };
        let fp = file_fingerprint(&spec_path)?;
        if let Some(entry) = self.cache.get(&key)
            && entry.fingerprint == fp
        {
            let entry = self.cache.get_mut(&key).expect("checked");
            entry.hits += 1;
            return Ok((entry, true));
        }

        let started = Instant::now();
        let (source, program) = load_program(&spec_path, model, root_path.as_deref())?;
        let opts = TraceOptions {
            max_states: max_states.unwrap_or_else(|| TraceOptions::default().max_states),
        };
        let session = Session::open(&program, &opts).map_err(|outcome| match outcome {
            TraceOutcome::Error { message, .. } => message,
            other => format!("failed to compile trace session: {other:?}"),
        })?;
        let compile_ms = started.elapsed().as_secs_f64() * 1000.0;
        let model_name = program.model.name.clone();
        self.ensure_watching_parent(&spec_path);
        self.cache.insert(
            key.clone(),
            CachedModel {
                spec_display: spec_path.display().to_string(),
                model_name,
                fingerprint: fp,
                source,
                program,
                session,
                compile_ms,
                hits: 1,
            },
        );
        let entry = self.cache.get_mut(&key).expect("just inserted");
        Ok((entry, false))
    }

    fn handle_check(&mut self, p: CheckParams) -> Result<CheckResult, String> {
        let spec_path = fs::canonicalize(&p.spec)
            .map_err(|e| format!("cannot access spec `{}`: {e}", p.spec))?;
        let root_path = match &p.root {
            Some(r) => {
                Some(fs::canonicalize(r).map_err(|e| format!("cannot access root `{r}`: {e}"))?)
            }
            None => None,
        };
        let effective_max_mem = p.max_memory_bytes.or(self.max_memory_bytes);
        let budget = spock_engine::memory::Budget::from_max(effective_max_mem);
        spock_engine::memory::reset_oom();
        if budget.check(0).is_err() {
            // Reclaim warm JIT cache entries under memory pressure before refusing.
            self.cache.clear();
            if budget.check(0).is_err() {
                return Ok(CheckResult {
                    spec: spec_path.display().to_string(),
                    model: p.model.clone().unwrap_or_default(),
                    status: format!("error:{}", spock_engine::memory::OUT_OF_MEMORY),
                    passed: false,
                    distinct_states: 0,
                    generated_states: 0,
                    depth: 0,
                    elapsed_ms: 0.0,
                    report: Some(format!("error: {}\n", spock_engine::memory::OUT_OF_MEMORY)),
                });
            }
        }
        let (source, program) = load_program(&spec_path, p.model.as_deref(), root_path.as_deref())?;
        let mut opts = spock_engine::Options::default();
        if let Some(max) = p.max_states {
            opts.max_distinct = Some(max);
        }
        opts.max_memory_bytes = effective_max_mem;
        if p.exact {
            opts.coi = false;
            opts.por = false;
        }
        let started = Instant::now();
        let checked = spock_check::check(&program, &opts, None);
        if checked.report.outcome.is_out_of_memory() {
            // Drop warm cache entries to release RAM back to the host after an OOM stop.
            self.cache.clear();
            spock_engine::memory::reset_oom();
        }
        let report = checked.report;
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let (status, passed) = match &report.outcome {
            spock_engine::Outcome::Ok => ("ok".to_owned(), true),
            spock_engine::Outcome::AssumptionViolated { name } => {
                (format!("assumption_violated:{name}"), false)
            }
            spock_engine::Outcome::InvariantViolated { name, .. } => {
                (format!("invariant_violated:{name}"), false)
            }
            spock_engine::Outcome::PropertyViolated { name, .. } => {
                (format!("property_violated:{name}"), false)
            }
            spock_engine::Outcome::TemporalViolated { name, .. } => {
                (format!("temporal_violated:{name}"), false)
            }
            spock_engine::Outcome::Deadlock { .. } => ("deadlock".to_owned(), false),
            spock_engine::Outcome::Error { message, .. } => (format!("error:{message}"), false),
        };
        let spec_str = spec_path.display().to_string();
        let rendered = if !passed {
            let sources = Sources {
                spec: &spec_str,
                source: &source,
                program: &program,
                files: &spock_report::Disk,
                color: false,
            };
            let text = spock_report::check(&sources, &report);
            self.record_violation("check", &spec_str, &program.model.name, &status, &text);
            Some(text)
        } else {
            None
        };
        Ok(CheckResult {
            spec: spec_str,
            model: program.model.name.clone(),
            status,
            passed,
            distinct_states: report.distinct,
            generated_states: report.generated,
            depth: report.depth as u32,
            elapsed_ms,
            report: rendered,
        })
    }

    fn handle_prove(&mut self, p: ProveParams) -> Result<ProveResult, String> {
        let spec_path = fs::canonicalize(&p.spec)
            .map_err(|e| format!("cannot access spec `{}`: {e}", p.spec))?;
        let root_path = match &p.root {
            Some(r) => {
                Some(fs::canonicalize(r).map_err(|e| format!("cannot access root `{r}`: {e}"))?)
            }
            None => None,
        };
        let (_source, program) =
            load_program(&spec_path, p.model.as_deref(), root_path.as_deref())?;
        let solver = match p.solver.as_deref().unwrap_or("z3") {
            "z3" => Solver::Z3,
            "cvc5" => Solver::Cvc5,
            other => return Err(format!("unknown solver `{other}` (expected `z3` or `cvc5`)")),
        };
        let opts = ProveOptions {
            solver,
            timeout: Duration::from_secs(p.timeout_secs.unwrap_or(10).clamp(1, 300)),
            ..ProveOptions::default()
        };
        let started = Instant::now();
        let report = spock_smt::prove(&program, &opts);
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let (verdict, proved, summary) = match &report.outcome {
            ProveOutcome::Proved => (
                "proved".to_owned(),
                true,
                format!("proved ({}/{} obligations)", report.proved, report.obligations),
            ),
            ProveOutcome::Failed { failures } => {
                let first = failures
                    .first()
                    .map(|f| format!("{:?}: {}", f.kind, f.label))
                    .unwrap_or_else(|| "obligation failed".into());
                (
                    "failed".to_owned(),
                    false,
                    format!("failed ({} failed, {} proved): {first}", report.failed, report.proved),
                )
            }
            ProveOutcome::Unknown { unknowns } => {
                let first = unknowns
                    .first()
                    .map(|u| format!("{}: {}", u.label, u.reason))
                    .unwrap_or_else(|| "unknown".into());
                ("unknown".to_owned(), false, format!("unknown: {first}"))
            }
            ProveOutcome::Error { message, .. } => ("error".to_owned(), false, message.clone()),
        };
        if !proved {
            self.record_violation(
                "prove",
                &spec_path.display().to_string(),
                &program.model.name,
                &verdict,
                &summary,
            );
        }
        Ok(ProveResult {
            spec: spec_path.display().to_string(),
            model: program.model.name.clone(),
            verdict,
            proved,
            solver: match solver {
                Solver::Z3 => "z3".into(),
                Solver::Cvc5 => "cvc5".into(),
            },
            elapsed_ms,
            summary,
        })
    }

    fn handle_trace_check(&mut self, p: TraceCheckParams) -> Result<TraceCheckResult, String> {
        let started = Instant::now();
        let trace_path_display = p.trace_path.clone().unwrap_or_else(|| "<inline>".to_owned());

        let (entry, cache_hit) =
            self.get_or_compile(&p.spec, p.model.as_deref(), p.root.as_deref(), p.max_states)?;
        let trace = spock_types::trace(&entry.program, &trace_path_display, &p.ndjson).map_err(
            |diags| spock_report::diagnostics(&diags, &trace_path_display, &p.ndjson, false),
        )?;
        let report = entry.session.validate(&trace);

        let behavior = match &report.outcome {
            TraceOutcome::Matches { behavior }
            | TraceOutcome::InvariantViolated { behavior, .. }
            | TraceOutcome::PropertyViolated { behavior, .. }
            | TraceOutcome::Diverges { behavior, .. }
            | TraceOutcome::Error { behavior, .. } => behavior,
        };
        let coverage = Some(TraceCoverage::of(&entry.program, &trace, behavior));
        let coverage_errors = if matches!(report.outcome, TraceOutcome::Matches { .. }) {
            coverage.as_ref().map_or_else(Vec::new, |cov| {
                evaluate_coverage_gates(
                    cov,
                    p.require_all_actions,
                    &p.require_actions,
                    p.require_all_fields,
                    &p.require_fields,
                    p.max_stutters,
                )
            })
        } else {
            Vec::new()
        };

        let (outcome_str, exit_code) = match &report.outcome {
            TraceOutcome::Matches { .. } if coverage_errors.is_empty() => ("matches".to_owned(), 0),
            TraceOutcome::Matches { .. } => ("coverage_failed".to_owned(), 16),
            TraceOutcome::InvariantViolated { name, .. } => {
                (format!("invariant_violated:{name}"), 12)
            }
            TraceOutcome::PropertyViolated { name, .. } => {
                (format!("property_violated:{name}"), 13)
            }
            TraceOutcome::Diverges { at, .. } => (format!("diverges_at_event_{at}"), 14),
            TraceOutcome::Error { message, .. } => (format!("error:{message}"), 150),
        };

        let sources = Sources {
            spec: &entry.spec_display,
            source: &entry.source,
            program: &entry.program,
            files: &spock_report::Disk,
            color: false,
        };
        let file = TraceFile { path: &trace_path_display, text: &p.ndjson, trace: &trace };
        let rendered_report = if exit_code != 0 || !p.want_json_report {
            Some(spock_report::trace(&sources, &file, &report))
        } else {
            None
        };
        let json_report = if p.want_json_report {
            let lines: Vec<u32> = trace.events.iter().map(|e| e.line).collect();
            Some(report_json::trace_report(
                &entry.spec_display,
                &trace_path_display,
                &entry.program,
                &lines,
                &report,
                None,
                coverage.as_ref(),
                &coverage_errors,
            ))
        } else {
            None
        };

        let cov_summary = coverage.map(coverage_to_summary);
        let spec_display = entry.spec_display.clone();
        let model_name = entry.model_name.clone();
        let passed = exit_code == 0;
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

        if !passed {
            let msg = rendered_report
                .as_deref()
                .unwrap_or(&outcome_str)
                .lines()
                .take(4)
                .collect::<Vec<_>>()
                .join(" | ");
            self.record_violation("trace.check", &spec_display, &model_name, &outcome_str, &msg);
        }

        Ok(TraceCheckResult {
            spec: spec_display,
            model: model_name,
            outcome: outcome_str,
            passed,
            exit_code,
            matched: report.matched,
            cache_hit,
            elapsed_ms,
            coverage: cov_summary,
            coverage_errors,
            report: rendered_report,
            json_report,
        })
    }

    fn handle_trace_gen(&mut self, p: TraceGenParams) -> Result<TraceGenResult, String> {
        let started = Instant::now();
        let strategy_str = p.strategy.as_deref().unwrap_or("coverage");
        let strategy = match strategy_str {
            "coverage" => GenerateStrategy::Coverage,
            "random" => GenerateStrategy::Random,
            "bfs" => GenerateStrategy::Bfs,
            other => {
                return Err(format!(
                    "unknown strategy `{other}` (expected `coverage`, `random`, or `bfs`)"
                ));
            }
        };
        let opts = GenerateOptions {
            strategy,
            count: p.count.unwrap_or(5).clamp(1, 500),
            steps: p.steps.unwrap_or(25).clamp(1, 1000),
            seed: p.seed.unwrap_or(1),
            max_states: p.max_states.unwrap_or(100_000).clamp(1, 2_000_000),
        };
        let (entry, cache_hit) =
            self.get_or_compile(&p.spec, p.model.as_deref(), p.root.as_deref(), None)?;
        let generated = entry.session.generate_traces(&opts).map_err(|outcome| match outcome {
            TraceOutcome::Error { message, .. } => message,
            other => format!("trace generation failed: {other:?}"),
        })?;
        let mut traces = Vec::with_capacity(generated.traces.len());
        for t in &generated.traces {
            let events: Vec<Value> = t
                .states
                .iter()
                .map(|st| report_json::trace_event_json(&entry.program, st, p.include_ghost))
                .collect();
            let ndjson = events
                .iter()
                .map(|ev| serde_json::to_string(ev).expect("event JSON"))
                .collect::<Vec<_>>()
                .join("\n");
            traces.push(GeneratedTraceJson { events, ndjson });
        }
        Ok(TraceGenResult {
            spec: entry.spec_display.clone(),
            model: entry.model_name.clone(),
            strategy: strategy_str.to_owned(),
            seed: opts.seed,
            cache_hit,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            covered_actions: generated.covered_actions,
            total_leaf_actions: generated.total_leaf_actions,
            distinct_states: generated.distinct_states,
            traces,
        })
    }

    fn handle_session_open(&mut self, p: SessionOpenParams) -> Result<SessionOpenResult, String> {
        if self.sessions.len() >= MAX_ACTIVE_SESSIONS {
            return Err(format!(
                "maximum active sessions reached ({MAX_ACTIVE_SESSIONS}); finish an existing session first"
            ));
        }
        let (entry, cache_hit) =
            self.get_or_compile(&p.spec, p.model.as_deref(), p.root.as_deref(), None)?;
        let spec = entry.spec_display.clone();
        let model = entry.model_name.clone();
        let source = entry.source.clone();
        let program = entry.program.clone();
        let session = Session::open(&program, &TraceOptions::default()).map_err(|o| match o {
            TraceOutcome::Error { message, .. } => message,
            other => format!("failed to open session: {other:?}"),
        })?;
        let id = format!("sess-{}", self.next_session_id);
        self.next_session_id += 1;
        let now = Instant::now();
        self.sessions.insert(
            id.clone(),
            LiveSession {
                id: id.clone(),
                name: p.name,
                spec: spec.clone(),
                model: model.clone(),
                source,
                program,
                session,
                opened_at: now,
                last_touched: now,
                events_ndjson: String::new(),
                status: "active".to_owned(),
                last_outcome: None,
                action_hits: HashMap::new(),
                rng_state: 0x517c_c1b7_2722_0a95 ^ self.next_session_id,
            },
        );
        Ok(SessionOpenResult { session_id: id, spec, model, cache_hit })
    }

    fn handle_session_steps(
        &mut self,
        p: SessionStepsParams,
    ) -> Result<SessionStepsResult, String> {
        let sess = self
            .sessions
            .get_mut(&p.session_id)
            .ok_or_else(|| format!("unknown session `{}`", p.session_id))?;
        sess.last_touched = Instant::now();
        let limit = p.limit.unwrap_or(64).clamp(1, 512);
        let raw = sess.session.enabled_steps(limit).map_err(|o| match o {
            TraceOutcome::Error { message, .. } => message,
            other => format!("failed to enumerate enabled steps: {other:?}"),
        })?;
        let steps: Vec<EnabledStepInfo> = raw
            .into_iter()
            .map(|st| EnabledStepInfo {
                action: st.action_name,
                args: st.args.iter().map(|v| report_json::value_json(&sess.program, v)).collect(),
                next_state: p.include_next_state.then(|| {
                    report_json::state_json(&sess.program, &st.next_state, p.include_ghost)
                }),
            })
            .collect();
        Ok(SessionStepsResult {
            session_id: sess.id.clone(),
            matched: sess.session.matched(),
            deadlock: steps.is_empty(),
            steps,
        })
    }

    fn handle_session_choose(
        &mut self,
        p: SessionChooseParams,
    ) -> Result<SessionChooseResult, String> {
        let sess = self
            .sessions
            .get_mut(&p.session_id)
            .ok_or_else(|| format!("unknown session `{}`", p.session_id))?;
        sess.last_touched = Instant::now();
        if let Some(seed) = p.seed {
            sess.rng_state ^= seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
        let raw = sess.session.enabled_steps(256).map_err(|o| match o {
            TraceOutcome::Error { message, .. } => message,
            other => format!("failed to enumerate enabled steps: {other:?}"),
        })?;
        let enabled_count = raw.len();
        if raw.is_empty() {
            return Ok(SessionChooseResult {
                session_id: sess.id.clone(),
                matched: sess.session.matched(),
                deadlock: true,
                step: None,
                enabled_count: 0,
            });
        }
        let strategy = p.strategy.as_deref().unwrap_or("coverage");
        let idx = match strategy {
            "random" => next_rng_index(&mut sess.rng_state, raw.len()),
            "coverage" => {
                let mut best = usize::MAX;
                let mut candidates = Vec::new();
                for (i, st) in raw.iter().enumerate() {
                    let hits = sess.action_hits.get(&st.action_name).copied().unwrap_or(0);
                    if hits < best {
                        best = hits;
                        candidates.clear();
                        candidates.push(i);
                    } else if hits == best {
                        candidates.push(i);
                    }
                }
                candidates[next_rng_index(&mut sess.rng_state, candidates.len())]
            }
            other => {
                return Err(format!(
                    "unknown choose strategy `{other}` (expected `coverage` or `random`)"
                ));
            }
        };
        let chosen = &raw[idx];
        *sess.action_hits.entry(chosen.action_name.clone()).or_insert(0) += 1;
        let info = EnabledStepInfo {
            action: chosen.action_name.clone(),
            args: chosen.args.iter().map(|v| report_json::value_json(&sess.program, v)).collect(),
            next_state: p
                .include_next_state
                .then(|| report_json::state_json(&sess.program, &chosen.next_state, false)),
        };
        Ok(SessionChooseResult {
            session_id: sess.id.clone(),
            matched: sess.session.matched(),
            deadlock: false,
            step: Some(info),
            enabled_count,
        })
    }

    fn handle_session_push(&mut self, p: SessionPushParams) -> Result<SessionPushResult, String> {
        let started = Instant::now();
        let sess = self
            .sessions
            .get_mut(&p.session_id)
            .ok_or_else(|| format!("unknown session `{}`", p.session_id))?;
        sess.last_touched = Instant::now();
        let line = p.event_json.trim();
        let is_first = sess.session.matched() == 0;
        let line_no = (sess.session.matched() + 1) as u32;
        let event =
            spock_types::trace_json_event(&sess.program, "<session>", line, line_no, is_first)
                .map_err(|diag| spock_report::diagnostics(&[diag], "<session>", line, false))?;
        match sess.session.push(&event) {
            Ok(candidates) => {
                if !sess.events_ndjson.is_empty() {
                    sess.events_ndjson.push('\n');
                }
                sess.events_ndjson.push_str(line);
                if let Some((aid, _)) = &event.action
                    && let Some(act) = sess.program.actions.get(aid.index())
                {
                    *sess.action_hits.entry(act.name.clone()).or_insert(0) += 1;
                }
                Ok(SessionPushResult {
                    session_id: sess.id.clone(),
                    accepted: true,
                    matched: sess.session.matched(),
                    candidate_states: candidates,
                    outcome: "matches".to_owned(),
                    error: None,
                    elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                })
            }
            Err(report) => {
                let outcome = match &report.outcome {
                    TraceOutcome::InvariantViolated { name, .. } => {
                        format!("invariant_violated:{name}")
                    }
                    TraceOutcome::PropertyViolated { name, .. } => {
                        format!("property_violated:{name}")
                    }
                    TraceOutcome::Diverges { at, .. } => format!("diverges_at_event_{at}"),
                    TraceOutcome::Error { message, .. } => format!("error:{message}"),
                    TraceOutcome::Matches { .. } => "matches".to_owned(),
                };
                let mut combined = sess.events_ndjson.clone();
                if !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(line);
                let rendered = spock_types::trace(&sess.program, "<session>", &combined)
                    .ok()
                    .map(|trace| {
                        let sources = Sources {
                            spec: &sess.spec,
                            source: &sess.source,
                            program: &sess.program,
                            files: &spock_report::Disk,
                            color: false,
                        };
                        let file = TraceFile { path: "<session>", text: &combined, trace: &trace };
                        spock_report::trace(&sources, &file, &report)
                    })
                    .unwrap_or_else(|| outcome.clone());
                sess.status = "violated".to_owned();
                sess.last_outcome = Some(outcome.clone());
                let spec = sess.spec.clone();
                let model = sess.model.clone();
                let matched = sess.session.matched();
                let id = sess.id.clone();
                self.record_violation("session.push", &spec, &model, &outcome, &rendered);
                Ok(SessionPushResult {
                    session_id: id,
                    accepted: false,
                    matched,
                    candidate_states: 0,
                    outcome,
                    error: Some(rendered),
                    elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                })
            }
        }
    }

    fn handle_session_finish(
        &mut self,
        p: SessionFinishParams,
    ) -> Result<SessionFinishResult, String> {
        let mut sess = self
            .sessions
            .remove(&p.session_id)
            .ok_or_else(|| format!("unknown session `{}`", p.session_id))?;
        let matched = sess.session.matched();
        let coverage = if sess.status == "active" && matched > 0 {
            let behavior = sess.session.behavior().ok();
            let trace = spock_types::trace(&sess.program, "<session>", &sess.events_ndjson).ok();
            match (trace, behavior) {
                (Some(t), Some(b)) => Some(TraceCoverage::of(&sess.program, &t, &b)),
                _ => None,
            }
        } else {
            None
        };
        let coverage_errors = coverage.as_ref().map_or_else(Vec::new, |cov| {
            evaluate_coverage_gates(
                cov,
                p.require_all_actions,
                &p.require_actions,
                p.require_all_fields,
                &p.require_fields,
                p.max_stutters,
            )
        });
        let passed = sess.status == "active" && coverage_errors.is_empty();
        let status = if passed {
            "passed".to_owned()
        } else if !coverage_errors.is_empty() {
            "coverage_failed".to_owned()
        } else {
            sess.last_outcome.unwrap_or(sess.status)
        };
        Ok(SessionFinishResult {
            session_id: sess.id,
            passed,
            matched,
            status,
            coverage: coverage.map(coverage_to_summary),
            coverage_errors,
        })
    }
}

fn next_rng_index(state: &mut u64, len: usize) -> usize {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    let val = z ^ (z >> 31);
    if len <= 1 { 0 } else { (val as usize) % len }
}

fn coverage_to_summary(c: TraceCoverage) -> CoverageSummary {
    CoverageSummary {
        actions: c.actions,
        leaf_actions: c.leaf_actions,
        missing_actions: c.missing_actions,
        observed_fields: c.observed_fields,
        spec_fields: c.spec_fields,
        missing_fields: c.missing_fields,
        stutters: c.stutters,
    }
}

fn field_is_observed(cov: &TraceCoverage, wanted: &str) -> bool {
    if cov.observed_fields.iter().any(|f| f == wanted) {
        return true;
    }
    let prefix = format!("{wanted}.");
    let matching: Vec<&String> =
        cov.spec_fields.iter().filter(|f| f.starts_with(&prefix)).collect();
    !matching.is_empty()
        && matching.iter().all(|leaf| cov.observed_fields.iter().any(|obs| obs == *leaf))
}

fn action_matches(observed: &[String], req: &str) -> bool {
    if observed.iter().any(|name| name == req) {
        return true;
    }
    let suffix = format!("::{req}");
    observed.iter().any(|name| name.ends_with(&suffix))
}

pub fn evaluate_coverage_gates(
    cov: &TraceCoverage,
    require_all_actions: bool,
    require_actions: &[String],
    require_all_fields: bool,
    require_fields: &[String],
    max_stutters: Option<usize>,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut missing_actions = Vec::new();
    if require_all_actions {
        for a in &cov.missing_actions {
            if !missing_actions.contains(a) {
                missing_actions.push(a.clone());
            }
        }
    }
    for wanted in require_actions {
        if !action_matches(&cov.actions, wanted) && !missing_actions.contains(wanted) {
            missing_actions.push(wanted.clone());
        }
    }
    if !missing_actions.is_empty() {
        let covered = cov.leaf_actions.len().saturating_sub(cov.missing_actions.len());
        errors.push(format!(
            "actions covered {covered}/{}: missing {}",
            cov.leaf_actions.len(),
            missing_actions.join(", ")
        ));
    }

    let mut missing_fields = Vec::new();
    if require_all_fields {
        for f in &cov.missing_fields {
            if !missing_fields.contains(f) {
                missing_fields.push(f.clone());
            }
        }
    }
    for wanted in require_fields {
        if !field_is_observed(cov, wanted) && !missing_fields.contains(wanted) {
            missing_fields.push(wanted.clone());
        }
    }
    if !missing_fields.is_empty() {
        let covered = cov.spec_fields.len().saturating_sub(cov.missing_fields.len());
        errors.push(format!(
            "state fields observed {covered}/{}: never observed {}",
            cov.spec_fields.len(),
            missing_fields.join(", ")
        ));
    }

    if let Some(max) = max_stutters
        && cov.stutters > max
    {
        errors.push(format!("stutters {} exceeded --max-stutters {max}", cov.stutters));
    }
    errors
}

fn load_program(
    spec_path: &Path,
    model: Option<&str>,
    root: Option<&Path>,
) -> Result<(String, Program), String> {
    let spec_str = spec_path.to_string_lossy().to_string();
    let source =
        fs::read_to_string(spec_path).map_err(|e| format!("failed to read `{spec_str}`: {e}"))?;
    let source_root = match root {
        Some(dir) => spock_types::SourceRoot::new(dir),
        None => spock_types::SourceRoot::infer_on_disk(&spec_str)
            .map_err(|e| format!("source root for `{spec_str}`: {e}"))?,
    };
    let loaded = spock_types::load_entry(
        spock_types::Entry {
            path: &spec_str,
            source: &source,
            root: &source_root,
            files: &spock_report::Disk,
        },
        model,
        spock_types::Constants::Bound,
    )
    .map_err(|diags| spock_report::diagnostics(&diags, &spec_str, &source, false))?;
    Ok((source, loaded.program))
}

fn file_fingerprint(path: &Path) -> Result<[u8; 32], String> {
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok(*blake3::hash(&bytes).as_bytes())
}

fn collect_spock_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.starts_with('.') && name != "target" && name != "node_modules" {
                collect_spock_files(&p, out);
            }
        } else if p.extension().and_then(|e| e.to_str()) == Some("spock") {
            out.push(p);
        }
    }
}

/// Returns true only for filesystem mutations (create/modify/remove).
///
/// On Linux `inotify`, `notify` also delivers `EventKind::Access` (`Open` / `Read` /
/// `Close(NoWrite)`) whenever `spockd` itself or a client reads a watched `.spock` file.
/// Forwarding access events would trigger an unbounded self-recompilation loop.
fn is_mutation_event(kind: &EventKind) -> bool {
    matches!(kind, EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_))
}

fn from_val<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(|e| format!("invalid RPC params: {e}"))
}

fn to_val<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| format!("encode RPC result: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, AccessMode, CreateKind, ModifyKind, RemoveKind};

    #[test]
    fn watcher_ignores_read_access_events() {
        assert!(!is_mutation_event(&EventKind::Access(AccessKind::Open(AccessMode::Any))));
        assert!(!is_mutation_event(&EventKind::Access(AccessKind::Close(AccessMode::Read))));
        assert!(!is_mutation_event(&EventKind::Access(AccessKind::Read)));
        assert!(!is_mutation_event(&EventKind::Other));
        assert!(is_mutation_event(&EventKind::Create(CreateKind::File)));
        assert!(is_mutation_event(&EventKind::Modify(ModifyKind::Any)));
        assert!(is_mutation_event(&EventKind::Remove(RemoveKind::File)));
    }
}
