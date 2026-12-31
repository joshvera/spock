//! Checks a model, answered from the cache when nothing the answer depends on changed
//! (RFD0002, stage 1: results).
//!
//! A report's key is the spock build, the lowered program with its spans, and the options that
//! change the answer. The program is what the engine reads, so the key covers every file the
//! model was lowered from and nothing else. The worker count isn't in it: the engine reports the
//! same with any number of workers, violations included (RFD0004). GPU and CPU share the key for
//! the same reason: a completed GPU check is that answer, and an ineligible model is not stored
//! as one.
//!
//! The cache never changes an answer: anything missing, corrupt or unreadable is a miss, and
//! anything unwritable is skipped.

use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

use serde::{Deserialize, Serialize};
use spock_cache::{BuildId, CacheDir, Digest, Generation, Retention, Store};
use spock_engine::{Options, Report};
use spock_ir::Program;

/// The on-disk layout. Another version's directory is never read.
const FORMAT: &str = "v1";
/// Where the digests of the binaries that used the cache are remembered.
const BUILDS: &str = "builds";
/// Where reports are kept, by key.
const STORE: &str = "store";
/// How long reports are kept. A generation is one check that found something new, so a sweep of
/// the paired models is 150 of them, and this keeps a few builds' sweeps. Reports are small (the
/// 150 models' take 36 KB), and the store is read whole on every check: the size cap bounds that.
const RETENTION: Retention = Retention { generations: 4096, max_bytes: 16 << 20 };

/// A cache of reports, for the running build.
pub struct Cache {
    dir: CacheDir,
    build: BuildId,
    /// Serializes read-modify-write of `STORE` when several threads check models in parallel.
    write: Mutex<()>,
}

impl Cache {
    /// The cache in `path`, created if needed. `None` if it can't be created, or the running
    /// binary can't be read to tell its build: then a check runs without a cache.
    pub fn open(path: &Path) -> Option<Cache> {
        let dir = CacheDir::open(&path.join(FORMAT))?;
        let build = BuildId::current(&dir, BUILDS)?;
        Some(Cache { dir, build, write: Mutex::new(()) })
    }

    /// Open a cache directory with an explicit [`BuildId`] (for tests and WASI targets where the
    /// running executable path isn't exposed via `dladdr`).
    pub fn open_with_build(path: &Path, build: BuildId) -> Option<Cache> {
        let dir = CacheDir::open(&path.join(FORMAT))?;
        Some(Cache { dir, build, write: Mutex::new(()) })
    }

    /// Where the cache is unless a run says otherwise: `$SPOCK_CACHE_DIR`, or spock's folder in
    /// the user's cache directory, which every worktree shares.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(dir) = std::env::var_os("SPOCK_CACHE_DIR") {
            return Some(dir.into());
        }
        let home = || std::env::var_os("HOME").map(PathBuf::from);
        if cfg!(target_os = "macos") {
            return Some(home()?.join("Library/Caches/spock"));
        }
        match std::env::var_os("XDG_CACHE_HOME") {
            Some(dir) => Some(PathBuf::from(dir).join("spock")),
            None => Some(home()?.join(".cache/spock")),
        }
    }

    /// Opens a suite-level cache session: reads the store from disk once into an immutable
    /// snapshot, serves all hits from memory, and merges all `used`/`added` keys in a single
    /// atomic commit when [`Session::commit`] is called (or when the session is dropped).
    pub fn session(&self) -> Session<'_> {
        let snapshot: Store = self.dir.read(STORE).unwrap_or_default();
        Session {
            cache: self,
            snapshot,
            pending: Mutex::new(Generation { used: Vec::new(), added: Vec::new() }),
            committed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Merges what a run used and found into the store as it is on disk now, so that runs side
    /// by side lose as little as possible.
    fn commit(&self, generation: &Generation) {
        let _guard = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut store: Store = self.dir.read(STORE).unwrap_or_default();
        if store.commit(generation, RETENTION) {
            self.dir.write(STORE, &store);
        }
    }
}

/// A suite-scoped snapshot of a [`Cache`] that amortizes disk reads and writes across many models.
pub struct Session<'a> {
    cache: &'a Cache,
    snapshot: Store,
    pending: Mutex<Generation>,
    committed: std::sync::atomic::AtomicBool,
}

impl Session<'_> {
    /// Flushes all recorded hits and newly computed entries to disk in one atomic merge.
    pub fn commit(mut self) {
        self.flush();
    }

    fn flush(&mut self) {
        if self.committed.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let generation = self.pending.get_mut().unwrap_or_else(|e| e.into_inner());
        if !generation.used.is_empty() || !generation.added.is_empty() {
            self.cache.commit(generation);
            generation.used.clear();
            generation.added.clear();
        }
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

/// A report, and where it came from.
pub struct Checked {
    pub report: Report,
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The engine checked the model.
    Checked,
    /// The report of an earlier run of the same build on the same program and options, which
    /// finished at `when`.
    Cache { when: SystemTime },
}

impl Source {
    /// What to tell a person about where the report came from, if it wasn't this run's check:
    /// "answered from the cache (checked 2026-11-29T10:31:07Z)".
    pub fn note(&self) -> Option<String> {
        match self {
            Source::Checked => None,
            Source::Cache { when } => Some(format!(
                "answered from the cache (checked {})",
                humantime::format_rfc3339_seconds(*when)
            )),
        }
    }
}

/// What the cache keeps for a key.
#[derive(Serialize, Deserialize)]
struct Kept {
    report: Report,
    when: SystemTime,
}

/// Decode a hit before recording its use. A fresh hit needs no merge or second store read.
fn lookup(store: &Store, key: &Digest) -> Option<(Kept, bool)> {
    let (bytes, refresh) = store.get_with_refresh(key, RETENTION)?;
    Some((postcard::from_bytes(bytes).ok()?, refresh))
}

/// A stored report. `report` is borrowed while encoding so a GPU success can be
/// kept without cloning the engine's value. The bytes decode as [`Kept`].
#[derive(Serialize)]
struct KeptRef<'a> {
    report: &'a Report,
    when: SystemTime,
}

fn cacheable(report: &Report) -> bool {
    !report.outcome.is_engine_failure() && !report.outcome.is_out_of_memory()
}

fn encode(report: &Report) -> Option<Vec<u8>> {
    if !cacheable(report) {
        return None;
    }
    postcard::to_stdvec(&KeptRef { report, when: SystemTime::now() }).ok()
}

/// Which execution backend produced a cached report (RFD0002).
///
/// CPU and GPU cannot share a cache entry: the GPU engine ignores partial-order
/// reduction (`options.por`), stops at whole-frontier `--max-distinct` boundaries,
/// and leaves `distinct_by_depth` empty, so its counts and stop messages can differ
/// from the CPU engine for the same `Program` and `Options`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Backend {
    Cpu,
    Gpu,
}

/// The stored report for this program, options and backend, if `session` has one.
///
/// The printed time is the run that first stored it, as for any other hit (RFD0002).
pub fn cached_in_for(
    program: &Program,
    options: &Options,
    backend: Backend,
    session: &Session<'_>,
) -> Option<Checked> {
    let key = report_key(session.cache.build, program, options, backend)?;
    let (kept, refresh) = lookup(&session.snapshot, &key)?;
    if refresh {
        session.pending.lock().unwrap_or_else(|e| e.into_inner()).used.push(key);
    }
    Some(Checked { report: kept.report, source: Source::Cache { when: kept.when } })
}

/// The stored CPU report for this program and options, if `session` has one.
pub fn cached_in(program: &Program, options: &Options, session: &Session<'_>) -> Option<Checked> {
    cached_in_for(program, options, Backend::Cpu, session)
}

/// Remember a finished report for `backend` on `session`. Engine failures,
/// out-of-memory stops and timed searches are not answers and are not stored.
pub fn remember_for(
    program: &Program,
    options: &Options,
    backend: Backend,
    session: &Session<'_>,
    report: &Report,
) {
    let Some(key) = report_key(session.cache.build, program, options, backend) else { return };
    let Some(bytes) = encode(report) else { return };
    session.pending.lock().unwrap_or_else(|e| e.into_inner()).added.push((key, bytes.into()));
}

/// Remember a finished CPU report on `session`.
pub fn remember(program: &Program, options: &Options, session: &Session<'_>, report: &Report) {
    remember_for(program, options, Backend::Cpu, session, report);
}

/// What a report depends on.
#[derive(Serialize)]
struct Key<'a> {
    format: &'static str,
    build: BuildId,
    backend: Backend,
    program: &'a Program,
    max_distinct: Option<u64>,
    max_generated: Option<u64>,
    max_memory_bytes: Option<u64>,
    coi: bool,
    por: bool,
    auto_symmetry: bool,
    rewrites: bool,
    sleep: bool,
    sleep_after: u64,
}

fn report_key(
    build: BuildId,
    program: &Program,
    options: &Options,
    backend: Backend,
) -> Option<Digest> {
    // Name every option so a new limit or reduction cannot silently reuse
    // an incompatible result. Both single checks and suites use this key.
    let Options {
        workers: _,
        progress: _,
        max_duration,
        max_distinct,
        max_generated,
        max_memory_bytes,
        coi,
        por,
        auto_symmetry,
        rewrites,
        sleep,
        sleep_after,
    } = *options;
    // A timed search must run against this invocation's clock. Neither
    // reuse a prior verdict nor cache a machine-dependent timeout.
    if max_duration.is_some() {
        return None;
    }
    Digest::try_of(&Key {
        format: FORMAT,
        build,
        backend,
        program,
        max_distinct,
        max_generated,
        max_memory_bytes,
        coi,
        por,
        auto_symmetry,
        rewrites,
        sleep,
        sleep_after,
    })
}

/// Checks `program` as `spock_engine::check` does, answered from `session`'s in-memory snapshot
/// when present and batching cache updates until [`Session::commit`].
pub fn check_in(program: &Program, options: &Options, session: Option<&Session<'_>>) -> Checked {
    let Some(session) = session else {
        return Checked { report: spock_engine::check(program, options), source: Source::Checked };
    };
    if let Some(hit) = cached_in(program, options, session) {
        return hit;
    }
    let report = spock_engine::check(program, options);
    remember(program, options, session, &report);
    Checked { report, source: Source::Checked }
}

/// Checks `program` as `spock_engine::check` does, answered from `cache` when it has the report
/// of the same build on the same program and options.
pub fn check(program: &Program, options: &Options, cache: Option<&Cache>) -> Checked {
    let Some(cache) = cache else {
        return Checked { report: spock_engine::check(program, options), source: Source::Checked };
    };
    let key = report_key(cache.build, program, options, Backend::Cpu);
    // A program that doesn't serialize can't be keyed: it is checked without the cache.
    let Some(key) = key else {
        return Checked { report: spock_engine::check(program, options), source: Source::Checked };
    };
    let store: Store = cache.dir.read(STORE).unwrap_or_default();
    if let Some((kept, refresh)) = lookup(&store, &key) {
        if refresh {
            cache.commit(&Generation { used: vec![key], added: Vec::new() });
        }
        return Checked { report: kept.report, source: Source::Cache { when: kept.when } };
    }
    drop(store);
    let report = spock_engine::check(program, options);
    // An engine failure or host memory stop is not an answer about the model.
    if let Some(bytes) = encode(&report) {
        cache.commit(&Generation { used: Vec::new(), added: vec![(key, bytes.into())] });
    }
    Checked { report, source: Source::Checked }
}
