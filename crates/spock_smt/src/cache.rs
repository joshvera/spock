//! Per-VC BLAKE3 cache for `spock_smt::prove` (RFD0002 + RFD0009).
//!
//! Caches ONLY proved (`unsat`, post abstract-sort cross-check) verification conditions, keyed by:
//! - the running binary's [`BuildId`],
//! - the external solver binary name and `--version` string,
//! - whether the model has abstract sorts,
//! - the exact SMT-LIB2 `preamble`, `assumptions`, and per-VC query text.
//!
//! Never caches `sat`, `unknown`, timeouts, or errors, and is bypassed whenever `--dump-smt` or
//! `no_cache` (or `SPOCK_NO_CACHE=1`) is set. I/O failures degrade silently to cache misses.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

use spock_cache::{BuildId, CacheDir, Digest, Generation, Retention, Store};

use crate::solver::Solver;

/// On-disk layout version. Bump whenever VC cache semantics change.
const FORMAT: &str = "v1";
const BUILDS: &str = "builds";
const STORE: &str = "store";
/// Each proved VC entry is ~37 bytes; 4 MiB holds ~100,000 individual VCs.
const RETENTION: Retention = Retention { generations: 4096, max_bytes: 4 << 20 };

static WRITE_LOCK: Mutex<()> = Mutex::new(());

fn solver_version(solver: Solver) -> &'static str {
    static Z3_VER: OnceLock<String> = OnceLock::new();
    static CVC5_VER: OnceLock<String> = OnceLock::new();
    let cell = match solver {
        Solver::Z3 => &Z3_VER,
        Solver::Cvc5 => &CVC5_VER,
        Solver::Native => return concat!("spock-smt-native-", env!("CARGO_PKG_VERSION")),
    };
    cell.get_or_init(|| {
        Command::new(solver.binary())
            .arg("--version")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    })
}

fn env_disabled() -> bool {
    matches!(
        std::env::var("SPOCK_NO_CACHE").ok().as_deref(),
        Some("1" | "true" | "TRUE" | "yes" | "YES")
    )
}

/// Default on-disk SMT cache root (`<spock-cache-root>/smt`).
pub fn default_cache_root() -> Option<PathBuf> {
    let base = if let Some(dir) = std::env::var_os("SPOCK_CACHE_DIR") {
        PathBuf::from(dir)
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from)?;
        if cfg!(target_os = "macos") {
            home.join("Library/Caches/spock")
        } else {
            match std::env::var_os("XDG_CACHE_HOME") {
                Some(dir) => PathBuf::from(dir).join("spock"),
                None => home.join(".cache/spock"),
            }
        }
    };
    Some(base.join("smt"))
}

/// Read-mostly per-VC cache snapshot for a single `prove` run.
pub struct VcCache {
    dir: CacheDir,
    store: Store,
    prefix: Digest,
    generation: Mutex<Generation>,
}

impl VcCache {
    /// Opens the SMT VC cache respecting explicit `no_cache` and `cache_dir` overrides
    /// (storing VCs under `<cache_dir>/smt` when a cache directory is provided).
    pub fn open_with(
        no_cache: bool,
        cache_dir: Option<&Path>,
        solver: Solver,
        has_abstract_sorts: bool,
        preamble: &str,
        assumptions: &str,
    ) -> Option<Self> {
        if no_cache || env_disabled() {
            return None;
        }
        let root = match cache_dir {
            Some(dir) => dir.join("smt"),
            None => default_cache_root()?,
        };
        Self::open_at(&root, solver, has_abstract_sorts, preamble, assumptions)
    }

    /// Opens a VC cache at an explicit directory (used by tests and custom roots).
    pub fn open_at(
        root: &Path,
        solver: Solver,
        has_abstract_sorts: bool,
        preamble: &str,
        assumptions: &str,
    ) -> Option<Self> {
        let dir = CacheDir::open(&root.join(FORMAT))?;
        let build = BuildId::current(&dir, BUILDS)?;
        let store: Store = dir.read(STORE).unwrap_or_default();
        let prefix = Digest::of(&(
            "spock_smt_vc_v1",
            build,
            solver.binary(),
            solver_version(solver),
            has_abstract_sorts,
            preamble,
            assumptions,
        ));
        Some(VcCache { dir, store, prefix, generation: Mutex::new(Generation::default()) })
    }

    /// Content-addressed BLAKE3 key for one VC query under this run's prefix.
    pub fn key(&self, query: &str) -> Digest {
        Digest::of(&(self.prefix, query))
    }

    /// Returns true if `key` is already known proved (`unsat`), stamping it as used.
    pub fn is_proved(&self, key: Digest) -> bool {
        if self.store.get(&key) == Some(&[1u8][..]) {
            self.generation.lock().unwrap_or_else(|e| e.into_inner()).used.push(key);
            true
        } else {
            false
        }
    }

    /// Records `key` as newly proved (`unsat`) to be persisted at [`Self::commit`].
    pub fn record_proved(&self, key: Digest) {
        self.generation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .added
            .push((key, Box::new([1u8])));
    }

    /// Merges all hits and newly proved VCs into the on-disk store atomically.
    pub fn commit(&self) {
        let generation =
            std::mem::take(&mut *self.generation.lock().unwrap_or_else(|e| e.into_inner()));
        if generation.is_empty() {
            return;
        }
        let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut store: Store = self.dir.read(STORE).unwrap_or_default();
        if store.commit(&generation, RETENTION) {
            self.dir.write(STORE, &store);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vc_cache_round_trips_and_separates_prefixes() {
        let dir = std::env::temp_dir().join(format!("spock-smt-vc-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        {
            let cache = VcCache::open_at(&dir, Solver::Z3, false, "(preamble)", "(assump)")
                .expect("open cache");
            let k1 = cache.key("(assert (not p1))");
            let k2 = cache.key("(assert (not p2))");
            assert!(!cache.is_proved(k1));
            cache.record_proved(k1);
            cache.commit();
            assert!(!cache.is_proved(k2));
        }

        // Re-opening sees k1 as proved, k2 still missing.
        {
            let cache = VcCache::open_at(&dir, Solver::Z3, false, "(preamble)", "(assump)")
                .expect("reopen cache");
            let k1 = cache.key("(assert (not p1))");
            let k2 = cache.key("(assert (not p2))");
            assert!(cache.is_proved(k1));
            assert!(!cache.is_proved(k2));
        }

        // Changing solver, abstract_sorts flag, preamble, or assumptions must miss.
        for (solver, abs, pre, assump) in [
            (Solver::Cvc5, false, "(preamble)", "(assump)"),
            (Solver::Z3, true, "(preamble)", "(assump)"),
            (Solver::Z3, false, "(preamble2)", "(assump)"),
            (Solver::Z3, false, "(preamble)", "(assump2)"),
        ] {
            let cache = VcCache::open_at(&dir, solver, abs, pre, assump).expect("open variant");
            assert!(!cache.is_proved(cache.key("(assert (not p1))")));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
