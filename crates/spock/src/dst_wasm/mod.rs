//! `spock-dst-wasm`: Universal deterministic WASI Preview 1 sandbox host for `spock test` (`mode = dst`).
//!
//! Includes 4 deterministic host extensions (all 100% hermetic, zero OS leakage):
//!   1. **Virtual Fault-Injecting POSIX VFS (`vfs.rs`)**: preopened `/` at fd 3, separate
//!      dirty/durable buffers, `fsync`, `spock_dst::vfs_power_loss()`, `spock_dst::vfs_inject_write_err()`.
//!   2. **Virtual Deterministic Network (`net.rs`)**: `spock_dst::net_send`, `net_recv`,
//!      `net_partition`, `net_pending` with seeded `drop`/`reorder`/`duplicate`/`partition`.
//!   3. **Post-Boot WASM Memory Snapshots (`snapshot.rs`)**: boots `_start`/`_initialize` ONCE,
//!      snapshots linear memory + globals + VFS, restores in ~0.1ms per seed for `spock_run(seed, steps)`.
//!   4. **Deterministic Host Crypto & Compression (`crypto.rs`)**: native `crypto_sha256`,
//!      `crypto_hmac_sha256`, `compress_deflate`, `decompress_inflate` in `spock_dst`.

mod crypto;
mod ctl;
mod net;
mod snapshot;
mod sqlite_dev;
mod vfs;
mod warm;
mod wasi_p2;

use std::{
    collections::BTreeMap,
    fs,
    hash::{Hash as _, Hasher as _},
    io::{self, BufRead as _, Write as _},
    path::{Path, PathBuf},
    time::Instant,
};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use wasmtime::{Caller, Config, Engine, InstancePre, Linker, Module, Store};

use self::{
    ctl::{CTL_DEV_FD, CTL_DEV_PATH, CtlState, ctl_read, ctl_write},
    net::VirtualNet,
    snapshot::SnapshotRunner,
    sqlite_dev::{SQLITE_DEV_FD, SQLITE_DEV_PATH, SqliteDev},
    vfs::{
        EBADF, EINVAL, EIO, ESUCCESS, FILETYPE_CHARACTER_DEVICE, FILETYPE_DIRECTORY, ROOT_FD,
        VirtualFs,
    },
    warm::{WARM_DEV_FD, WARM_DEV_PATH, WarmCtrl, WarmRunner, warm_read, warm_write},
    wasi_p2::{ComponentRunner, is_wasm_component},
};

const ENOSYS: i32 = 52;

// WASI Preview 1 clock IDs.
const CLOCK_REALTIME: i32 = 0;
const CLOCK_MONOTONIC: i32 = 1;

// WASI Preview 1 subscription event types & flags.
const EVENTTYPE_CLOCK: u8 = 0;
const SUBCLOCKFLAGS_ABSTIME: u16 = 1;

// Fixed deterministic wall-clock epoch: 2025-01-01T00:00:00Z in nanoseconds.
pub(crate) const VIRTUAL_EPOCH_NS: u64 = 1_735_689_600_000_000_000;
pub(crate) const DEFAULT_FUEL_LIMIT: u64 = 50_000_000_000;

/// Content-addressed `.cwasm` cache key incorporating the exact `.wasm` bytes,
/// engine configuration tag, wasmtime precompile compatibility hash, host arch/OS,
/// and `spock-dst-wasm` crate version (never relies on filename/size/mtime).
pub(crate) fn cwasm_cache_key(
    engine: &Engine,
    wasm_bytes: &[u8],
    engine_config_tag: &str,
) -> String {
    let mut compat_hasher = std::collections::hash_map::DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut compat_hasher);
    let compat_hash = compat_hasher.finish();

    let mut hasher = Sha256::new();
    hasher.update(b"spock-dst-wasm-cwasm-v2\0");
    hasher.update(env!("CARGO_PKG_VERSION").as_bytes());
    hasher.update(b"\0");
    hasher.update(std::env::consts::ARCH.as_bytes());
    hasher.update(b"\0");
    hasher.update(std::env::consts::OS.as_bytes());
    hasher.update(b"\0");
    hasher.update(engine_config_tag.as_bytes());
    hasher.update(b"\0");
    hasher.update(compat_hash.to_le_bytes());
    hasher.update(b"\0");
    hasher.update(wasm_bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Load a pre-compiled `.cwasm` cache (from `SPOCK_CWASM_FILE` synced from R2, or
/// content-addressed temp cache), or compile once with Cranelift and save `.cwasm`.
fn load_or_compile_module(engine: &Engine, wasm_path: &Path) -> Result<(Module, bool)> {
    if let Ok(cwasm_env) = std::env::var("SPOCK_CWASM_FILE")
        && !cwasm_env.trim().is_empty()
    {
        let cwasm_path = PathBuf::from(cwasm_env.trim());
        if cwasm_path.is_file() {
            // SAFETY: `.cwasm` was produced by this exact `spock-dst-wasm` / wasmtime version.
            if let Ok(module) = unsafe { Module::deserialize_file(engine, &cwasm_path) } {
                return Ok((module, true));
            }
        }
    }

    let wasm_bytes =
        fs::read(wasm_path).with_context(|| format!("failed to read {}", wasm_path.display()))?;
    let key = cwasm_cache_key(engine, &wasm_bytes, "p1:consume_fuel=true");

    let cache_dir = std::env::temp_dir().join("spock-dst-wasm-cache");
    let cache_file = cache_dir.join(format!("{key}.cwasm"));

    if cache_file.exists() {
        // SAFETY: cache file is keyed by SHA-256 of wasm bytes, engine config, target, and wasmtime compat hash.
        if let Ok(module) = unsafe { Module::deserialize_file(engine, &cache_file) } {
            return Ok((module, true));
        }
    }

    let module = Module::new(engine, &wasm_bytes)
        .with_context(|| format!("failed to compile {}", wasm_path.display()))?;
    if fs::create_dir_all(&cache_dir).is_ok()
        && let Ok(bytes) = module.serialize()
    {
        let tmp = cache_dir.join(format!("{key}.{}.tmp", std::process::id()));
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &cache_file);
        }
    }
    Ok((module, false))
}

/// SplitMix64 deterministic PRNG — zero OS entropy.
pub(crate) struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub(crate) fn new(seed: u64) -> Self {
        Self { state: seed ^ 0x9e37_79b9_7f4a_7c15 }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub(crate) fn fill_bytes(&mut self, buf: &mut [u8]) {
        let mut i = 0;
        while i < buf.len() {
            let word = self.next_u64().to_le_bytes();
            let take = (buf.len() - i).min(8);
            buf[i..i + take].copy_from_slice(&word[..take]);
            i += take;
        }
    }
}

/// Custom trap error for clean WASI `proc_exit(code)` or `spock_dst::checkpoint()`.
#[derive(Debug)]
pub(crate) struct WasiExit(pub(crate) i32);

impl std::fmt::Display for WasiExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "wasi proc_exit({})", self.0)
    }
}

impl std::error::Error for WasiExit {}

/// Per-seed deterministic sandbox state.
pub(crate) struct SandboxState {
    pub(crate) rng: SplitMix64,
    /// Monotonic virtual time in nanoseconds (starts at 1s so Go runtime never sees 0).
    pub(crate) virtual_ns: u64,
    /// Signed offset applied only to wall clock (`CLOCK_REALTIME`) for NTP skew/backward jumps.
    pub(crate) wall_offset_ns: i64,
    pub(crate) args: Vec<String>,
    pub(crate) envs: Vec<String>,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) warped_ns: u64,
    pub(crate) random_bytes: u64,
    pub(crate) vfs: VirtualFs,
    pub(crate) net: VirtualNet,
    pub(crate) sqlite_dev: SqliteDev,
    pub(crate) ctl: CtlState,
    pub(crate) warm_ctrl: Option<WarmCtrl>,
}

impl SandboxState {
    pub(crate) fn new(
        seed: u64,
        steps: u64,
        faults: &BTreeMap<String, Value>,
        extra_args: &[String],
        vfs: VirtualFs,
    ) -> Self {
        let mut args = Vec::with_capacity(1 + extra_args.len());
        args.push("spock-dst-wasm".to_owned());
        args.extend(extra_args.iter().cloned());

        let faults_json = serde_json::to_string(faults).unwrap_or_else(|_| "{}".to_owned());
        let envs = vec![
            format!("SPOCK_SEED={seed}"),
            format!("SPOCK_STEPS={steps}"),
            format!("SPOCK_FAULTS={faults_json}"),
            "HOME=/".to_owned(),
            "TMPDIR=/tmp".to_owned(),
        ];

        Self {
            rng: SplitMix64::new(seed),
            // Non-zero deterministic monotonic start (Go's runtime panics if nanotime() == 0).
            virtual_ns: 1_000_000_000,
            wall_offset_ns: 0,
            args,
            envs,
            stdout: Vec::with_capacity(4096),
            stderr: Vec::new(),
            warped_ns: 0,
            random_bytes: 0,
            vfs,
            net: VirtualNet::from_faults(faults),
            sqlite_dev: SqliteDev::new(),
            ctl: CtlState::new(),
            warm_ctrl: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reset_for_seed(
        &mut self,
        seed: u64,
        steps: u64,
        faults: &BTreeMap<String, Value>,
        extra_args: &[String],
        vfs: VirtualFs,
        virtual_ns: u64,
        net: VirtualNet,
    ) {
        self.rng = SplitMix64::new(seed);
        self.virtual_ns = virtual_ns;
        self.wall_offset_ns = 0;
        self.args.clear();
        self.args.push("spock-dst-wasm".to_owned());
        self.args.extend(extra_args.iter().cloned());
        let faults_json = serde_json::to_string(faults).unwrap_or_else(|_| "{}".to_owned());
        self.envs = vec![
            format!("SPOCK_SEED={seed}"),
            format!("SPOCK_STEPS={steps}"),
            format!("SPOCK_FAULTS={faults_json}"),
        ];
        self.stdout.clear();
        self.stderr.clear();
        self.warped_ns = 0;
        self.random_bytes = 0;
        self.vfs = vfs;
        self.net = net;
        self.sqlite_dev = SqliteDev::new();
        self.ctl = CtlState::new();
    }

    pub(crate) fn wall_now_ns(&self) -> u64 {
        let base = VIRTUAL_EPOCH_NS.saturating_add(self.virtual_ns);
        if self.wall_offset_ns >= 0 {
            base.saturating_add(self.wall_offset_ns as u64)
        } else {
            base.saturating_sub(self.wall_offset_ns.unsigned_abs())
        }
    }

    fn clock_now(&self, clock_id: i32) -> Option<u64> {
        match clock_id {
            CLOCK_REALTIME => Some(self.wall_now_ns()),
            CLOCK_MONOTONIC | 2 | 3 => Some(self.virtual_ns),
            _ => None,
        }
    }
}

fn get_memory(caller: &mut Caller<'_, SandboxState>) -> Result<wasmtime::Memory> {
    caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .context("WASM module missing exported `memory`")
}

fn write_u32(mem: &mut [u8], ptr: u32, val: u32) -> Result<()> {
    let start = ptr as usize;
    let end = start.checked_add(4).context("u32 write overflow")?;
    mem.get_mut(start..end).context("u32 write out of bounds")?.copy_from_slice(&val.to_le_bytes());
    Ok(())
}

fn write_u64(mem: &mut [u8], ptr: u32, val: u64) -> Result<()> {
    let start = ptr as usize;
    let end = start.checked_add(8).context("u64 write overflow")?;
    mem.get_mut(start..end).context("u64 write out of bounds")?.copy_from_slice(&val.to_le_bytes());
    Ok(())
}

fn read_u32(mem: &[u8], ptr: u32) -> Result<u32> {
    let start = ptr as usize;
    let end = start.checked_add(4).context("u32 read overflow")?;
    let bytes: [u8; 4] = mem.get(start..end).context("u32 read out of bounds")?.try_into()?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(mem: &[u8], ptr: u32) -> Result<u64> {
    let start = ptr as usize;
    let end = start.checked_add(8).context("u64 read overflow")?;
    let bytes: [u8; 8] = mem.get(start..end).context("u64 read out of bounds")?.try_into()?;
    Ok(u64::from_le_bytes(bytes))
}

fn read_u16(mem: &[u8], ptr: u32) -> Result<u16> {
    let start = ptr as usize;
    let end = start.checked_add(2).context("u16 read overflow")?;
    let bytes: [u8; 2] = mem.get(start..end).context("u16 read out of bounds")?.try_into()?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_str(mem: &[u8], ptr: u32, len: u32) -> Result<String> {
    let start = ptr as usize;
    let end = start.checked_add(len as usize).context("str overflow")?;
    let bytes = mem.get(start..end).context("str oob")?;
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

fn write_filestat(mem: &mut [u8], ptr: u32, filetype: u8, size: u64, mtime_ns: u64) -> Result<()> {
    let start = ptr as usize;
    mem.get_mut(start..start + 64).context("filestat oob")?.fill(0);
    mem[start + 16] = filetype;
    write_u64(mem, ptr + 24, 1)?; // nlink = 1
    write_u64(mem, ptr + 32, size)?;
    write_u64(mem, ptr + 40, mtime_ns)?;
    write_u64(mem, ptr + 48, mtime_ns)?;
    write_u64(mem, ptr + 56, mtime_ns)?;
    Ok(())
}

fn register_deterministic_wasi(linker: &mut Linker<SandboxState>) -> Result<()> {
    const WASI: &str = "wasi_snapshot_preview1";

    // --- Args & Environ ---
    linker.func_wrap(
        WASI,
        "args_sizes_get",
        |mut caller: Caller<'_, SandboxState>, argc_ptr: u32, buf_size_ptr: u32| -> Result<i32> {
            let argc = caller.data().args.len() as u32;
            let buf_size: u32 = caller.data().args.iter().map(|s| (s.len() + 1) as u32).sum();
            let mem = get_memory(&mut caller)?;
            let data = mem.data_mut(&mut caller);
            write_u32(data, argc_ptr, argc)?;
            write_u32(data, buf_size_ptr, buf_size)?;
            Ok(ESUCCESS)
        },
    )?;

    linker.func_wrap(
        WASI,
        "args_get",
        |mut caller: Caller<'_, SandboxState>, argv_ptr: u32, argv_buf_ptr: u32| -> Result<i32> {
            let args = caller.data().args.clone();
            let mem = get_memory(&mut caller)?;
            let data = mem.data_mut(&mut caller);
            let mut ptr_off = argv_ptr;
            let mut buf_off = argv_buf_ptr;
            for arg in &args {
                write_u32(data, ptr_off, buf_off)?;
                ptr_off += 4;
                let bytes = arg.as_bytes();
                let start = buf_off as usize;
                let end = start + bytes.len();
                data.get_mut(start..end).context("args_get oob")?.copy_from_slice(bytes);
                *data.get_mut(end).context("args_get nul oob")? = 0;
                buf_off += (bytes.len() + 1) as u32;
            }
            Ok(ESUCCESS)
        },
    )?;

    linker.func_wrap(
        WASI,
        "environ_sizes_get",
        |mut caller: Caller<'_, SandboxState>, count_ptr: u32, buf_size_ptr: u32| -> Result<i32> {
            let count = caller.data().envs.len() as u32;
            let buf_size: u32 = caller.data().envs.iter().map(|s| (s.len() + 1) as u32).sum();
            let mem = get_memory(&mut caller)?;
            let data = mem.data_mut(&mut caller);
            write_u32(data, count_ptr, count)?;
            write_u32(data, buf_size_ptr, buf_size)?;
            Ok(ESUCCESS)
        },
    )?;

    linker.func_wrap(
        WASI,
        "environ_get",
        |mut caller: Caller<'_, SandboxState>, env_ptr: u32, env_buf_ptr: u32| -> Result<i32> {
            let envs = caller.data().envs.clone();
            let mem = get_memory(&mut caller)?;
            let data = mem.data_mut(&mut caller);
            let mut ptr_off = env_ptr;
            let mut buf_off = env_buf_ptr;
            for env in &envs {
                write_u32(data, ptr_off, buf_off)?;
                ptr_off += 4;
                let bytes = env.as_bytes();
                let start = buf_off as usize;
                let end = start + bytes.len();
                data.get_mut(start..end).context("environ_get oob")?.copy_from_slice(bytes);
                *data.get_mut(end).context("environ_get nul oob")? = 0;
                buf_off += (bytes.len() + 1) as u32;
            }
            Ok(ESUCCESS)
        },
    )?;

    // --- Seeded PRNG & Virtual Clocks ---
    linker.func_wrap(
        WASI,
        "random_get",
        |mut caller: Caller<'_, SandboxState>, buf_ptr: u32, buf_len: u32| -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let mut tmp = vec![0u8; buf_len as usize];
            caller.data_mut().rng.fill_bytes(&mut tmp);
            caller.data_mut().random_bytes =
                caller.data().random_bytes.saturating_add(buf_len as u64);
            let data = mem.data_mut(&mut caller);
            let start = buf_ptr as usize;
            let end = start.checked_add(buf_len as usize).context("random_get overflow")?;
            data.get_mut(start..end).context("random_get oob")?.copy_from_slice(&tmp);
            Ok(ESUCCESS)
        },
    )?;

    linker.func_wrap(
        WASI,
        "clock_res_get",
        |mut caller: Caller<'_, SandboxState>, clock_id: i32, res_ptr: u32| -> Result<i32> {
            if caller.data().clock_now(clock_id).is_none() {
                return Ok(EINVAL);
            }
            let mem = get_memory(&mut caller)?;
            write_u64(mem.data_mut(&mut caller), res_ptr, 1_000)?;
            Ok(ESUCCESS)
        },
    )?;

    linker.func_wrap(
        WASI,
        "clock_time_get",
        |mut caller: Caller<'_, SandboxState>,
         clock_id: i32,
         _precision: i64,
         time_ptr: u32|
         -> Result<i32> {
            let Some(now) = caller.data().clock_now(clock_id) else {
                return Ok(EINVAL);
            };
            let mem = get_memory(&mut caller)?;
            write_u64(mem.data_mut(&mut caller), time_ptr, now)?;
            Ok(ESUCCESS)
        },
    )?;

    linker.func_wrap(
        WASI,
        "poll_oneoff",
        |mut caller: Caller<'_, SandboxState>,
         in_ptr: u32,
         out_ptr: u32,
         nsubscriptions: u32,
         nevents_ptr: u32|
         -> Result<i32> {
            if nsubscriptions == 0 {
                return Ok(EINVAL);
            }
            let mem = get_memory(&mut caller)?;
            struct ClockSub {
                userdata: u64,
                deadline_mono_ns: u64,
            }
            let mut clock_subs = Vec::new();
            let cur_mono = caller.data().virtual_ns;
            {
                let data = mem.data(&caller);
                for i in 0..nsubscriptions {
                    let base = in_ptr + i * 48;
                    let userdata = read_u64(data, base)?;
                    let tag = *data.get((base + 8) as usize).context("poll tag oob")?;
                    if tag == EVENTTYPE_CLOCK {
                        let clock_id = read_u32(data, base + 16)? as i32;
                        let timeout = read_u64(data, base + 24)?;
                        let flags = read_u16(data, base + 40)?;
                        let deadline_mono_ns = if (flags & SUBCLOCKFLAGS_ABSTIME) != 0 {
                            if clock_id == CLOCK_REALTIME {
                                timeout.saturating_sub(VIRTUAL_EPOCH_NS)
                            } else {
                                timeout
                            }
                        } else {
                            cur_mono.saturating_add(timeout)
                        };
                        clock_subs.push(ClockSub { userdata, deadline_mono_ns });
                    }
                }
            }

            if clock_subs.is_empty() {
                let data = mem.data_mut(&mut caller);
                write_u32(data, nevents_ptr, 0)?;
                return Ok(ENOSYS);
            }

            let min_deadline =
                clock_subs.iter().map(|s| s.deadline_mono_ns).min().unwrap_or(cur_mono);
            if min_deadline > cur_mono {
                let delta = min_deadline - cur_mono;
                let st = caller.data_mut();
                st.virtual_ns = min_deadline;
                st.warped_ns = st.warped_ns.saturating_add(delta);
            }
            let now_mono = caller.data().virtual_ns;

            let mut emitted: u32 = 0;
            let data = mem.data_mut(&mut caller);
            for sub in &clock_subs {
                if sub.deadline_mono_ns <= now_mono {
                    let ev_base = out_ptr + emitted * 32;
                    write_u64(data, ev_base, sub.userdata)?;
                    let start = (ev_base + 8) as usize;
                    data.get_mut(start..start + 24).context("poll event oob")?.fill(0);
                    *data.get_mut((ev_base + 10) as usize).context("poll event type oob")? =
                        EVENTTYPE_CLOCK;
                    emitted += 1;
                }
            }
            write_u32(data, nevents_ptr, emitted)?;
            Ok(ESUCCESS)
        },
    )?;

    linker.func_wrap(WASI, "sched_yield", |mut caller: Caller<'_, SandboxState>| -> i32 {
        caller.data_mut().virtual_ns = caller.data().virtual_ns.saturating_add(1_000);
        ESUCCESS
    })?;

    // --- Extension 1: Virtual Fault-Injecting POSIX Filesystem + Stdio ---
    linker.func_wrap(
        WASI,
        "fd_prestat_get",
        |mut caller: Caller<'_, SandboxState>, fd: i32, prestat_ptr: u32| -> Result<i32> {
            if fd != ROOT_FD {
                return Ok(EBADF);
            }
            let mem = get_memory(&mut caller)?;
            let data = mem.data_mut(&mut caller);
            // prestat { tag: u8 = 0 (DIR), pad[3], pr_name_len: u32 = 1 ("/") }
            write_u32(data, prestat_ptr, 0)?;
            write_u32(data, prestat_ptr + 4, 1)?;
            Ok(ESUCCESS)
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_prestat_dir_name",
        |mut caller: Caller<'_, SandboxState>,
         fd: i32,
         path_ptr: u32,
         path_len: u32|
         -> Result<i32> {
            if fd != ROOT_FD {
                return Ok(EBADF);
            }
            if path_len < 1 {
                return Ok(EINVAL);
            }
            let mem = get_memory(&mut caller)?;
            let data = mem.data_mut(&mut caller);
            *data.get_mut(path_ptr as usize).context("prestat dir name oob")? = b'/';
            Ok(ESUCCESS)
        },
    )?;

    linker.func_wrap(
        WASI,
        "path_open",
        |mut caller: Caller<'_, SandboxState>,
         dirfd: i32,
         _dirflags: i32,
         path_ptr: u32,
         path_len: u32,
         oflags: i32,
         _rights_base: i64,
         _rights_inh: i64,
         fdflags: i32,
         opened_fd_ptr: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let rel_path = read_str(mem.data(&caller), path_ptr, path_len)?;
            if let Ok(resolved) = caller.data().vfs.resolve_path(dirfd, &rel_path) {
                if resolved == SQLITE_DEV_PATH {
                    write_u32(mem.data_mut(&mut caller), opened_fd_ptr, SQLITE_DEV_FD as u32)?;
                    return Ok(ESUCCESS);
                }
                if resolved == WARM_DEV_PATH {
                    write_u32(mem.data_mut(&mut caller), opened_fd_ptr, WARM_DEV_FD as u32)?;
                    return Ok(ESUCCESS);
                }
                if resolved == CTL_DEV_PATH {
                    write_u32(mem.data_mut(&mut caller), opened_fd_ptr, CTL_DEV_FD as u32)?;
                    return Ok(ESUCCESS);
                }
            }
            let now = caller.data().wall_now_ns();
            match caller.data_mut().vfs.path_open(
                dirfd,
                &rel_path,
                oflags as u16,
                fdflags as u16,
                now,
            ) {
                Ok(fd) => {
                    write_u32(mem.data_mut(&mut caller), opened_fd_ptr, fd as u32)?;
                    Ok(ESUCCESS)
                }
                Err(errno) => Ok(errno),
            }
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_write",
        |mut caller: Caller<'_, SandboxState>,
         fd: i32,
         iovs_ptr: u32,
         iovs_len: u32,
         nwritten_ptr: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let mut chunks = Vec::new();
            {
                let data = mem.data(&caller);
                for i in 0..iovs_len {
                    let base = iovs_ptr + i * 8;
                    let buf_ptr = read_u32(data, base)? as usize;
                    let buf_len = read_u32(data, base + 4)? as usize;
                    let end = buf_ptr.checked_add(buf_len).context("fd_write overflow")?;
                    let slice = data.get(buf_ptr..end).context("fd_write oob")?;
                    chunks.extend_from_slice(slice);
                }
            }
            if fd == 1 {
                caller.data_mut().stdout.extend_from_slice(&chunks);
                write_u32(mem.data_mut(&mut caller), nwritten_ptr, chunks.len() as u32)?;
                return Ok(ESUCCESS);
            }
            if fd == 2 {
                caller.data_mut().stderr.extend_from_slice(&chunks);
                write_u32(mem.data_mut(&mut caller), nwritten_ptr, chunks.len() as u32)?;
                return Ok(ESUCCESS);
            }
            if fd == SQLITE_DEV_FD {
                let n = caller.data_mut().sqlite_dev.write(&chunks);
                write_u32(mem.data_mut(&mut caller), nwritten_ptr, n as u32)?;
                return Ok(ESUCCESS);
            }
            if fd == WARM_DEV_FD {
                let fuel = caller.get_fuel().unwrap_or(0);
                let n = warm_write(caller.data_mut(), fuel, &chunks);
                write_u32(mem.data_mut(&mut caller), nwritten_ptr, n as u32)?;
                return Ok(ESUCCESS);
            }
            if fd == CTL_DEV_FD {
                let n = ctl_write(caller.data_mut(), &chunks);
                write_u32(mem.data_mut(&mut caller), nwritten_ptr, n as u32)?;
                return Ok(ESUCCESS);
            }
            let now = caller.data().wall_now_ns();
            let chaos_pct = caller.data().vfs.chaos_write_err_pct;
            if chaos_pct > 0 && (caller.data_mut().rng.next_u64() % 100) < u64::from(chaos_pct) {
                caller.data_mut().vfs.ioerr_count += 1;
                let at_ms = now / 1_000_000;
                caller.data_mut().ctl.record(
                    "vfs",
                    at_ms,
                    json!({ "op": "write_chaos_eio", "fd": fd }),
                );
                return Ok(EIO);
            }
            match caller.data_mut().vfs.fd_write(fd, &chunks, now) {
                Ok(n) => {
                    write_u32(mem.data_mut(&mut caller), nwritten_ptr, n as u32)?;
                    Ok(ESUCCESS)
                }
                Err(errno) => Ok(errno),
            }
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_pwrite",
        |mut caller: Caller<'_, SandboxState>,
         fd: i32,
         iovs_ptr: u32,
         iovs_len: u32,
         offset: i64,
         nwritten_ptr: u32|
         -> Result<i32> {
            if offset < 0 {
                return Ok(EINVAL);
            }
            let mem = get_memory(&mut caller)?;
            let mut chunks = Vec::new();
            {
                let data = mem.data(&caller);
                for i in 0..iovs_len {
                    let base = iovs_ptr + i * 8;
                    let buf_ptr = read_u32(data, base)? as usize;
                    let buf_len = read_u32(data, base + 4)? as usize;
                    let end = buf_ptr.checked_add(buf_len).context("fd_pwrite overflow")?;
                    chunks.extend_from_slice(data.get(buf_ptr..end).context("fd_pwrite oob")?);
                }
            }
            let now = caller.data().wall_now_ns();
            match caller.data_mut().vfs.fd_pwrite(fd, offset as u64, &chunks, now) {
                Ok(n) => {
                    write_u32(mem.data_mut(&mut caller), nwritten_ptr, n as u32)?;
                    Ok(ESUCCESS)
                }
                Err(errno) => Ok(errno),
            }
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_read",
        |mut caller: Caller<'_, SandboxState>,
         fd: i32,
         iovs_ptr: u32,
         iovs_len: u32,
         nread_ptr: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            if fd == 0 {
                write_u32(mem.data_mut(&mut caller), nread_ptr, 0)?;
                return Ok(ESUCCESS);
            }
            let mut iovs = Vec::with_capacity(iovs_len as usize);
            let mut total_cap = 0usize;
            {
                let data = mem.data(&caller);
                for i in 0..iovs_len {
                    let base = iovs_ptr + i * 8;
                    let ptr = read_u32(data, base)? as usize;
                    let len = read_u32(data, base + 4)? as usize;
                    iovs.push((ptr, len));
                    total_cap = total_cap.saturating_add(len);
                }
            }
            let mut buf = vec![0u8; total_cap];
            let read_res = if fd == SQLITE_DEV_FD {
                Ok(caller.data_mut().sqlite_dev.read(&mut buf))
            } else if fd == WARM_DEV_FD {
                let fuel = caller.get_fuel().unwrap_or(0);
                let (n, refill) = warm_read(caller.data_mut(), fuel, &mut buf)?;
                if refill {
                    let _ = caller.set_fuel(DEFAULT_FUEL_LIMIT);
                }
                Ok(n)
            } else if fd == CTL_DEV_FD {
                Ok(ctl_read(caller.data_mut(), &mut buf))
            } else {
                caller.data_mut().vfs.fd_read(fd, &mut buf)
            };
            match read_res {
                Ok(n) => {
                    let data = mem.data_mut(&mut caller);
                    let mut off = 0usize;
                    for (ptr, len) in iovs {
                        if off >= n {
                            break;
                        }
                        let take = (n - off).min(len);
                        data.get_mut(ptr..ptr + take)
                            .context("fd_read oob")?
                            .copy_from_slice(&buf[off..off + take]);
                        off += take;
                    }
                    write_u32(data, nread_ptr, n as u32)?;
                    Ok(ESUCCESS)
                }
                Err(errno) => Ok(errno),
            }
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_pread",
        |mut caller: Caller<'_, SandboxState>,
         fd: i32,
         iovs_ptr: u32,
         iovs_len: u32,
         offset: i64,
         nread_ptr: u32|
         -> Result<i32> {
            if offset < 0 {
                return Ok(EINVAL);
            }
            let mem = get_memory(&mut caller)?;
            let mut iovs = Vec::with_capacity(iovs_len as usize);
            let mut total_cap = 0usize;
            {
                let data = mem.data(&caller);
                for i in 0..iovs_len {
                    let base = iovs_ptr + i * 8;
                    let ptr = read_u32(data, base)? as usize;
                    let len = read_u32(data, base + 4)? as usize;
                    iovs.push((ptr, len));
                    total_cap = total_cap.saturating_add(len);
                }
            }
            let mut buf = vec![0u8; total_cap];
            match caller.data().vfs.fd_pread(fd, offset as u64, &mut buf) {
                Ok(n) => {
                    let data = mem.data_mut(&mut caller);
                    let mut off = 0usize;
                    for (ptr, len) in iovs {
                        if off >= n {
                            break;
                        }
                        let take = (n - off).min(len);
                        data.get_mut(ptr..ptr + take)
                            .context("fd_pread oob")?
                            .copy_from_slice(&buf[off..off + take]);
                        off += take;
                    }
                    write_u32(data, nread_ptr, n as u32)?;
                    Ok(ESUCCESS)
                }
                Err(errno) => Ok(errno),
            }
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_seek",
        |mut caller: Caller<'_, SandboxState>,
         fd: i32,
         offset: i64,
         whence: i32,
         newoffset_ptr: u32|
         -> Result<i32> {
            match caller.data_mut().vfs.fd_seek(fd, offset, whence as u8) {
                Ok(pos) => {
                    let mem = get_memory(&mut caller)?;
                    write_u64(mem.data_mut(&mut caller), newoffset_ptr, pos)?;
                    Ok(ESUCCESS)
                }
                Err(errno) => Ok(errno),
            }
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_tell",
        |mut caller: Caller<'_, SandboxState>, fd: i32, offset_ptr: u32| -> Result<i32> {
            match caller.data().vfs.fd_tell(fd) {
                Ok(pos) => {
                    let mem = get_memory(&mut caller)?;
                    write_u64(mem.data_mut(&mut caller), offset_ptr, pos)?;
                    Ok(ESUCCESS)
                }
                Err(errno) => Ok(errno),
            }
        },
    )?;

    linker.func_wrap(WASI, "fd_close", |mut caller: Caller<'_, SandboxState>, fd: i32| -> i32 {
        if (0..=2).contains(&fd) || fd == SQLITE_DEV_FD || fd == WARM_DEV_FD || fd == CTL_DEV_FD {
            ESUCCESS
        } else {
            caller.data_mut().vfs.fd_close(fd)
        }
    })?;

    linker.func_wrap(WASI, "fd_sync", |mut caller: Caller<'_, SandboxState>, fd: i32| -> i32 {
        if (0..=2).contains(&fd) || fd == CTL_DEV_FD {
            ESUCCESS
        } else {
            let now_ms = caller.data().wall_now_ns() / 1_000_000;
            caller.data_mut().ctl.record("vfs", now_ms, json!({ "op": "fsync", "fd": fd }));
            caller.data_mut().vfs.fd_sync(fd)
        }
    })?;

    linker.func_wrap(
        WASI,
        "fd_datasync",
        |mut caller: Caller<'_, SandboxState>, fd: i32| -> i32 {
            if (0..=2).contains(&fd) || fd == CTL_DEV_FD {
                ESUCCESS
            } else {
                let now_ms = caller.data().wall_now_ns() / 1_000_000;
                caller.data_mut().ctl.record("vfs", now_ms, json!({ "op": "fdatasync", "fd": fd }));
                caller.data_mut().vfs.fd_sync(fd)
            }
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_filestat_set_size",
        |mut caller: Caller<'_, SandboxState>, fd: i32, size: i64| -> i32 {
            if size < 0 {
                return EINVAL;
            }
            let now = caller.data().wall_now_ns();
            caller.data_mut().vfs.fd_set_size(fd, size as u64, now)
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_fdstat_get",
        |mut caller: Caller<'_, SandboxState>, fd: i32, stat_ptr: u32| -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let (ft, rights) = if (0..=2).contains(&fd) {
                (FILETYPE_CHARACTER_DEVICE, if fd == 0 { 1u64 << 1 } else { 1u64 << 6 })
            } else if fd == SQLITE_DEV_FD || fd == WARM_DEV_FD || fd == CTL_DEV_FD {
                (FILETYPE_CHARACTER_DEVICE, u64::MAX >> 2)
            } else if let Some(f) = caller.data().vfs.fds.get(&fd) {
                let ft = if f.is_dir { FILETYPE_DIRECTORY } else { vfs::FILETYPE_REGULAR_FILE };
                (ft, u64::MAX >> 2)
            } else {
                return Ok(EBADF);
            };
            let data = mem.data_mut(&mut caller);
            let start = stat_ptr as usize;
            data.get_mut(start..start + 24).context("fd_fdstat_get oob")?.fill(0);
            data[start] = ft;
            write_u64(data, stat_ptr + 8, rights)?;
            write_u64(data, stat_ptr + 16, rights)?;
            Ok(ESUCCESS)
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_filestat_get",
        |mut caller: Caller<'_, SandboxState>, fd: i32, stat_ptr: u32| -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            if (0..=2).contains(&fd) || fd == SQLITE_DEV_FD || fd == WARM_DEV_FD || fd == CTL_DEV_FD
            {
                write_filestat(
                    mem.data_mut(&mut caller),
                    stat_ptr,
                    FILETYPE_CHARACTER_DEVICE,
                    0,
                    0,
                )?;
                return Ok(ESUCCESS);
            }
            match caller.data().vfs.stat_fd(fd) {
                Ok((ft, size, mtime)) => {
                    write_filestat(mem.data_mut(&mut caller), stat_ptr, ft, size, mtime)?;
                    Ok(ESUCCESS)
                }
                Err(errno) => Ok(errno),
            }
        },
    )?;

    linker.func_wrap(
        WASI,
        "path_filestat_get",
        |mut caller: Caller<'_, SandboxState>,
         dirfd: i32,
         _flags: i32,
         path_ptr: u32,
         path_len: u32,
         stat_ptr: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let rel = read_str(mem.data(&caller), path_ptr, path_len)?;
            if let Ok(resolved) = caller.data().vfs.resolve_path(dirfd, &rel)
                && (resolved == SQLITE_DEV_PATH
                    || resolved == WARM_DEV_PATH
                    || resolved == CTL_DEV_PATH)
            {
                write_filestat(
                    mem.data_mut(&mut caller),
                    stat_ptr,
                    FILETYPE_CHARACTER_DEVICE,
                    0,
                    0,
                )?;
                return Ok(ESUCCESS);
            }
            match caller.data().vfs.stat_path(dirfd, &rel) {
                Ok((ft, size, mtime)) => {
                    write_filestat(mem.data_mut(&mut caller), stat_ptr, ft, size, mtime)?;
                    Ok(ESUCCESS)
                }
                Err(errno) => Ok(errno),
            }
        },
    )?;

    linker.func_wrap(
        WASI,
        "path_create_directory",
        |mut caller: Caller<'_, SandboxState>,
         dirfd: i32,
         path_ptr: u32,
         path_len: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let rel = read_str(mem.data(&caller), path_ptr, path_len)?;
            let now = caller.data().wall_now_ns();
            Ok(caller.data_mut().vfs.create_dir(dirfd, &rel, now))
        },
    )?;

    linker.func_wrap(
        WASI,
        "path_unlink_file",
        |mut caller: Caller<'_, SandboxState>,
         dirfd: i32,
         path_ptr: u32,
         path_len: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let rel = read_str(mem.data(&caller), path_ptr, path_len)?;
            Ok(caller.data_mut().vfs.unlink_file(dirfd, &rel))
        },
    )?;

    linker.func_wrap(
        WASI,
        "path_remove_directory",
        |mut caller: Caller<'_, SandboxState>,
         dirfd: i32,
         path_ptr: u32,
         path_len: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let rel = read_str(mem.data(&caller), path_ptr, path_len)?;
            Ok(caller.data_mut().vfs.remove_dir(dirfd, &rel))
        },
    )?;

    linker.func_wrap(
        WASI,
        "path_rename",
        |mut caller: Caller<'_, SandboxState>,
         old_dirfd: i32,
         old_ptr: u32,
         old_len: u32,
         new_dirfd: i32,
         new_ptr: u32,
         new_len: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let old_rel = read_str(mem.data(&caller), old_ptr, old_len)?;
            let new_rel = read_str(mem.data(&caller), new_ptr, new_len)?;
            Ok(caller.data_mut().vfs.rename(old_dirfd, &old_rel, new_dirfd, &new_rel))
        },
    )?;

    linker.func_wrap(
        WASI,
        "fd_readdir",
        |mut caller: Caller<'_, SandboxState>,
         fd: i32,
         buf_ptr: u32,
         buf_len: u32,
         cookie: i64,
         bufused_ptr: u32|
         -> Result<i32> {
            let entries = match caller.data().vfs.list_dir(fd) {
                Ok(e) => e,
                Err(errno) => return Ok(errno),
            };
            let mem = get_memory(&mut caller)?;
            let data = mem.data_mut(&mut caller);
            let mut written = 0usize;
            let cap = buf_len as usize;
            let start_idx = cookie.max(0) as usize;
            for (idx, (name, ft)) in entries.into_iter().enumerate().skip(start_idx) {
                let name_bytes = name.as_bytes();
                let rec_len = 24 + name_bytes.len();
                let mut rec = vec![0u8; rec_len];
                // d_next (u64), d_ino (u64), d_namlen (u32), d_type (u8)
                rec[0..8].copy_from_slice(&((idx + 1) as u64).to_le_bytes());
                rec[8..16].copy_from_slice(&((idx + 10) as u64).to_le_bytes());
                rec[16..20].copy_from_slice(&(name_bytes.len() as u32).to_le_bytes());
                rec[20] = ft;
                rec[24..].copy_from_slice(name_bytes);
                let take = (cap - written).min(rec.len());
                if take == 0 {
                    break;
                }
                let dst_start = buf_ptr as usize + written;
                data.get_mut(dst_start..dst_start + take)
                    .context("fd_readdir oob")?
                    .copy_from_slice(&rec[..take]);
                written += take;
                if take < rec.len() {
                    break;
                }
            }
            write_u32(data, bufused_ptr, written as u32)?;
            Ok(ESUCCESS)
        },
    )?;

    // Remaining WASI Preview 1 stubs.
    linker.func_wrap(
        WASI,
        "fd_fdstat_set_flags",
        |_: Caller<'_, SandboxState>, _: i32, _: i32| -> i32 { ESUCCESS },
    )?;
    linker.func_wrap(
        WASI,
        "fd_fdstat_set_rights",
        |_: Caller<'_, SandboxState>, _: i32, _: i64, _: i64| -> i32 { ESUCCESS },
    )?;
    linker.func_wrap(
        WASI,
        "fd_filestat_set_times",
        |_: Caller<'_, SandboxState>, _: i32, _: i64, _: i64, _: i32| -> i32 { ESUCCESS },
    )?;
    linker.func_wrap(
        WASI,
        "fd_advise",
        |_: Caller<'_, SandboxState>, _: i32, _: i64, _: i64, _: i32| -> i32 { ESUCCESS },
    )?;
    linker.func_wrap(
        WASI,
        "fd_allocate",
        |_: Caller<'_, SandboxState>, _: i32, _: i64, _: i64| -> i32 { ESUCCESS },
    )?;
    linker.func_wrap(
        WASI,
        "fd_renumber",
        |_: Caller<'_, SandboxState>, _: i32, _: i32| -> i32 { ENOSYS },
    )?;
    linker.func_wrap(
        WASI,
        "path_filestat_set_times",
        |_: Caller<'_, SandboxState>,
         _: i32,
         _: i32,
         _: u32,
         _: u32,
         _: i64,
         _: i64,
         _: i32|
         -> i32 { ESUCCESS },
    )?;
    linker.func_wrap(
        WASI,
        "path_link",
        |_: Caller<'_, SandboxState>,
         _: i32,
         _: i32,
         _: u32,
         _: u32,
         _: i32,
         _: u32,
         _: u32|
         -> i32 { ENOSYS },
    )?;
    linker.func_wrap(
        WASI,
        "path_readlink",
        |_: Caller<'_, SandboxState>, _: i32, _: u32, _: u32, _: u32, _: u32, _: u32| -> i32 {
            ENOSYS
        },
    )?;
    linker.func_wrap(
        WASI,
        "path_symlink",
        |_: Caller<'_, SandboxState>, _: u32, _: u32, _: i32, _: u32, _: u32| -> i32 { ENOSYS },
    )?;
    linker
        .func_wrap(WASI, "proc_raise", |_: Caller<'_, SandboxState>, _: i32| -> i32 { ENOSYS })?;
    linker.func_wrap(
        WASI,
        "sock_accept",
        |_: Caller<'_, SandboxState>, _: i32, _: i32, _: u32| -> i32 { ENOSYS },
    )?;
    linker.func_wrap(
        WASI,
        "sock_recv",
        |_: Caller<'_, SandboxState>, _: i32, _: u32, _: u32, _: i32, _: u32, _: u32| -> i32 {
            ENOSYS
        },
    )?;
    linker.func_wrap(
        WASI,
        "sock_send",
        |_: Caller<'_, SandboxState>, _: i32, _: u32, _: u32, _: i32, _: u32| -> i32 { ENOSYS },
    )?;
    linker.func_wrap(
        WASI,
        "sock_shutdown",
        |_: Caller<'_, SandboxState>, _: i32, _: i32| -> i32 { ENOSYS },
    )?;

    linker.func_wrap(
        WASI,
        "proc_exit",
        |_caller: Caller<'_, SandboxState>, code: i32| -> Result<()> { Err(WasiExit(code).into()) },
    )?;

    Ok(())
}

/// Register the `spock_dst` deterministic host extensions (VFS fault controls, Virtual Network,
/// Post-Boot Checkpoint, and Native Host Crypto & Compression).
fn register_spock_dst_extensions(linker: &mut Linker<SandboxState>) -> Result<()> {
    const EXT: &str = "spock_dst";

    // --- Extension 1 controls: Virtual VFS fault injection ---
    linker.func_wrap(EXT, "vfs_power_loss", |mut caller: Caller<'_, SandboxState>| {
        caller.data_mut().vfs.power_loss();
    })?;

    linker.func_wrap(
        EXT,
        "vfs_inject_write_err",
        |mut caller: Caller<'_, SandboxState>, countdown: i32| {
            caller.data_mut().vfs.write_err_countdown =
                if countdown < 0 { None } else { Some(countdown as u32) };
        },
    )?;

    // --- Extension 2: Deterministic Fault-Injecting Virtual Network ---
    linker.func_wrap(
        EXT,
        "net_send",
        |mut caller: Caller<'_, SandboxState>,
         from: u32,
         to: u32,
         ptr: u32,
         len: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let payload = {
                let data = mem.data(&caller);
                let start = ptr as usize;
                let end = start.checked_add(len as usize).context("net_send overflow")?;
                data.get(start..end).context("net_send oob")?.to_vec()
            };
            let st = caller.data_mut();
            let now = st.virtual_ns;
            let res = st.net.send(from, to, payload, now, || st.rng.next_u64());
            Ok(res)
        },
    )?;

    linker.func_wrap(
        EXT,
        "net_recv",
        |mut caller: Caller<'_, SandboxState>,
         node: u32,
         from_out_ptr: u32,
         buf_ptr: u32,
         buf_cap: u32|
         -> Result<i32> {
            let pkt = {
                let st = caller.data_mut();
                st.net.recv(node, || st.rng.next_u64())
            };
            let Some(pkt) = pkt else {
                return Ok(-1);
            };
            let mem = get_memory(&mut caller)?;
            let data = mem.data_mut(&mut caller);
            write_u32(data, from_out_ptr, pkt.from)?;
            let take = pkt.payload.len().min(buf_cap as usize);
            let start = buf_ptr as usize;
            data.get_mut(start..start + take)
                .context("net_recv oob")?
                .copy_from_slice(&pkt.payload[..take]);
            Ok(take as i32)
        },
    )?;

    linker.func_wrap(
        EXT,
        "net_partition",
        |mut caller: Caller<'_, SandboxState>, node: u32, isolated: i32| {
            caller.data_mut().net.set_partition(node, isolated != 0);
        },
    )?;

    linker.func_wrap(EXT, "net_pending", |caller: Caller<'_, SandboxState>, node: u32| -> u32 {
        caller.data().net.pending(node)
    })?;

    // --- Extension 3: Explicit Post-Boot Checkpoint ---
    linker.func_wrap(EXT, "checkpoint", |_caller: Caller<'_, SandboxState>| -> Result<()> {
        Err(WasiExit(0).into())
    })?;

    // --- Extension 4: Deterministic Host Crypto & Compression ---
    linker.func_wrap(
        EXT,
        "crypto_sha256",
        |mut caller: Caller<'_, SandboxState>,
         in_ptr: u32,
         in_len: u32,
         out32_ptr: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let digest = {
                let data = mem.data(&caller);
                let start = in_ptr as usize;
                let end = start.checked_add(in_len as usize).context("sha256 overflow")?;
                crypto::sha256(data.get(start..end).context("sha256 oob")?)
            };
            let data = mem.data_mut(&mut caller);
            let out_start = out32_ptr as usize;
            data.get_mut(out_start..out_start + 32)
                .context("sha256 out oob")?
                .copy_from_slice(&digest);
            Ok(0)
        },
    )?;

    linker.func_wrap(
        EXT,
        "crypto_hmac_sha256",
        |mut caller: Caller<'_, SandboxState>,
         key_ptr: u32,
         key_len: u32,
         msg_ptr: u32,
         msg_len: u32,
         out32_ptr: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let mac = {
                let data = mem.data(&caller);
                let ks = key_ptr as usize;
                let ke = ks.checked_add(key_len as usize).context("hmac key overflow")?;
                let ms = msg_ptr as usize;
                let me = ms.checked_add(msg_len as usize).context("hmac msg overflow")?;
                let key = data.get(ks..ke).context("hmac key oob")?;
                let msg = data.get(ms..me).context("hmac msg oob")?;
                crypto::hmac_sha256(key, msg)
            };
            let data = mem.data_mut(&mut caller);
            let out_start = out32_ptr as usize;
            data.get_mut(out_start..out_start + 32).context("hmac out oob")?.copy_from_slice(&mac);
            Ok(0)
        },
    )?;

    linker.func_wrap(
        EXT,
        "compress_deflate",
        |mut caller: Caller<'_, SandboxState>,
         in_ptr: u32,
         in_len: u32,
         out_ptr: u32,
         out_cap: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let compressed = {
                let data = mem.data(&caller);
                let start = in_ptr as usize;
                let end = start.checked_add(in_len as usize).context("deflate overflow")?;
                crypto::deflate(data.get(start..end).context("deflate oob")?)?
            };
            if compressed.len() > out_cap as usize {
                return Ok(-1);
            }
            let data = mem.data_mut(&mut caller);
            let out_start = out_ptr as usize;
            data.get_mut(out_start..out_start + compressed.len())
                .context("deflate out oob")?
                .copy_from_slice(&compressed);
            Ok(compressed.len() as i32)
        },
    )?;

    linker.func_wrap(
        EXT,
        "decompress_inflate",
        |mut caller: Caller<'_, SandboxState>,
         in_ptr: u32,
         in_len: u32,
         out_ptr: u32,
         out_cap: u32|
         -> Result<i32> {
            let mem = get_memory(&mut caller)?;
            let inflated = {
                let data = mem.data(&caller);
                let start = in_ptr as usize;
                let end = start.checked_add(in_len as usize).context("inflate overflow")?;
                match crypto::inflate(data.get(start..end).context("inflate oob")?) {
                    Ok(v) => v,
                    Err(_) => return Ok(-2),
                }
            };
            if inflated.len() > out_cap as usize {
                return Ok(-1);
            }
            let data = mem.data_mut(&mut caller);
            let out_start = out_ptr as usize;
            data.get_mut(out_start..out_start + inflated.len())
                .context("inflate out oob")?
                .copy_from_slice(&inflated);
            Ok(inflated.len() as i32)
        },
    )?;

    Ok(())
}

pub(crate) struct RunOutput {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) exit_code: i32,
    pub(crate) warped_ns: u64,
    pub(crate) random_bytes: u64,
    pub(crate) fuel_used: u64,
    pub(crate) used_snapshot: bool,
}

struct HostFlags {
    vfs: VirtualFs,
    preopen_dirs: Vec<(PathBuf, String)>,
    warm: bool,
    guest_args: Vec<String>,
}

/// Extract host-side `--vfs-dir=<path>`, `--vfs-mount=<host>:<guest>`, and `--warm` flags from argv,
/// preloading them into a Copy-on-Write `VirtualFs` (for WASI P1) and recording read-only
/// preopen dirs (for WASI P2 components).
fn parse_host_flags(raw_args: &[String], skip_vfs_preload: bool) -> Result<HostFlags> {
    let mut vfs = VirtualFs::new();
    let mut preopen_dirs = Vec::new();
    let mut guest_args = Vec::with_capacity(raw_args.len());
    let mut has_mounts = false;
    let mut warm = false;

    if let Ok(env_dir) = std::env::var("SPOCK_VFS_DIR")
        && !env_dir.is_empty()
    {
        if !skip_vfs_preload {
            vfs.mount_host_dir(Path::new(&env_dir), "/")?;
        }
        preopen_dirs.push((PathBuf::from(&env_dir), "/".to_owned()));
        has_mounts = true;
    }

    let mut i = 0;
    while i < raw_args.len() {
        let arg = &raw_args[i];
        if arg == "--" {
            guest_args.extend_from_slice(&raw_args[i + 1..]);
            break;
        }
        if arg == "--warm" {
            warm = true;
        } else if let Some(dir) = arg.strip_prefix("--vfs-dir=") {
            if !skip_vfs_preload {
                vfs.mount_host_dir(Path::new(dir), "/")?;
            }
            preopen_dirs.push((PathBuf::from(dir), "/".to_owned()));
            has_mounts = true;
        } else if arg == "--vfs-dir" && i + 1 < raw_args.len() {
            i += 1;
            if !skip_vfs_preload {
                vfs.mount_host_dir(Path::new(&raw_args[i]), "/")?;
            }
            preopen_dirs.push((PathBuf::from(&raw_args[i]), "/".to_owned()));
            has_mounts = true;
        } else if let Some(spec) = arg.strip_prefix("--vfs-mount=") {
            let (host, guest) = spec.rsplit_once(':').with_context(|| {
                format!("--vfs-mount expects <host_dir>:<guest_dir>, got {spec}")
            })?;
            let guest = if guest.starts_with('/') { guest.to_owned() } else { format!("/{guest}") };
            if !skip_vfs_preload {
                vfs.mount_host_dir(Path::new(host), &guest)?;
            }
            preopen_dirs.push((PathBuf::from(host), guest));
            has_mounts = true;
        } else {
            guest_args.push(arg.clone());
        }
        i += 1;
    }

    if has_mounts && !skip_vfs_preload {
        // Ensure `/tmp` exists for interpreters like Ruby/Python/Rails.
        let _ = vfs.create_dir(ROOT_FD, "/tmp", 1_735_689_600_000_000_000);
        vfs.sync_all();
    }

    Ok(HostFlags { vfs, preopen_dirs, warm, guest_args })
}

#[allow(clippy::too_many_arguments)]
fn run_seed_fresh(
    engine: &Engine,
    instance_pre: &InstancePre<SandboxState>,
    seed: u64,
    steps: u64,
    faults: &BTreeMap<String, Value>,
    extra_args: &[String],
    base_vfs: &VirtualFs,
) -> Result<RunOutput> {
    let state = SandboxState::new(seed, steps, faults, extra_args, base_vfs.clone());
    let mut store = Store::new(engine, state);
    store.set_fuel(DEFAULT_FUEL_LIMIT)?;

    let instance = instance_pre.instantiate(&mut store)?;
    let start = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .context("WASM module must export WASI `_start` function")?;

    let exit_code = match start.call(&mut store, ()) {
        Ok(()) => 0,
        Err(err) => {
            if let Some(exit) = err.downcast_ref::<WasiExit>() {
                exit.0
            } else {
                return Err(err);
            }
        }
    };

    let fuel_remaining = store.get_fuel().unwrap_or(0);
    let fuel_used = DEFAULT_FUEL_LIMIT.saturating_sub(fuel_remaining);
    let st = store.into_data();
    Ok(RunOutput {
        stdout: String::from_utf8_lossy(&st.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&st.stderr).into_owned(),
        exit_code,
        warped_ns: st.warped_ns,
        random_bytes: st.random_bytes,
        fuel_used,
        used_snapshot: false,
    })
}

enum CachedRunner {
    Fresh(InstancePre<SandboxState>),
    Snapshot(Box<SnapshotRunner>),
    Warm(Box<WarmRunner>),
    Component(Box<ComponentRunner>),
}

impl CachedRunner {
    fn open(
        engine: &Engine,
        linker: &Linker<SandboxState>,
        wasm_path: &Path,
        extra_args: &[String],
        base_vfs: &VirtualFs,
        preopen_dirs: &[(PathBuf, String)],
        warm: bool,
    ) -> Result<(Self, bool)> {
        if is_wasm_component(wasm_path) {
            let (runner, cache_hit) = ComponentRunner::open(wasm_path, preopen_dirs.to_vec())?;
            return Ok((Self::Component(Box::new(runner)), cache_hit));
        }
        let (module, cache_hit) = load_or_compile_module(engine, wasm_path)?;
        if warm {
            let runner = WarmRunner::spawn(
                engine.clone(),
                linker.clone(),
                module,
                extra_args.to_vec(),
                base_vfs.clone(),
            )?;
            Ok((Self::Warm(Box::new(runner)), cache_hit))
        } else if let Some(snap) =
            SnapshotRunner::try_new(engine, linker, &module, extra_args, base_vfs)?
        {
            Ok((Self::Snapshot(Box::new(snap)), cache_hit))
        } else {
            let instance_pre = linker.instantiate_pre(&module)?;
            Ok((Self::Fresh(instance_pre), cache_hit))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_seed(
        &mut self,
        engine: &Engine,
        _linker: &Linker<SandboxState>,
        seed: u64,
        steps: u64,
        faults: &BTreeMap<String, Value>,
        extra_args: &[String],
        base_vfs: &VirtualFs,
    ) -> Result<RunOutput> {
        match self {
            Self::Fresh(pre) => {
                run_seed_fresh(engine, pre, seed, steps, faults, extra_args, base_vfs)
            }
            Self::Snapshot(s) => s.run_seed(seed, steps, faults, extra_args),
            Self::Warm(w) => w.run_seed(seed, steps, faults),
            Self::Component(c) => c.run_seed(seed, steps, faults, extra_args),
        }
    }
}

const SNAPSHOT_MAGIC: &[u8; 8] = b"SPOCKSNP";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WasiSnapshotMeta {
    version: u32,
    seed: u64,
    steps: u64,
    virtual_ns: u64,
    rng_state: u64,
    memory_pages: u64,
    memory_bytes: usize,
    prefix_ndjson: String,
}

struct LoadedSnapshot {
    meta: WasiSnapshotMeta,
    memory: Vec<u8>,
}

fn save_snapshot_file(path: &Path, meta: &WasiSnapshotMeta, memory: &[u8]) -> Result<()> {
    let meta_bytes = serde_json::to_vec(meta)?;
    let meta_len = u32::try_from(meta_bytes.len()).context("snapshot metadata too large")?;
    let mut out = Vec::with_capacity(8 + 4 + meta_bytes.len() + memory.len());
    out.extend_from_slice(SNAPSHOT_MAGIC);
    out.extend_from_slice(&meta_len.to_le_bytes());
    out.extend_from_slice(&meta_bytes);
    out.extend_from_slice(memory);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, out).with_context(|| format!("failed writing snapshot {}", path.display()))
}

fn load_snapshot_file(path: &Path) -> Result<LoadedSnapshot> {
    let raw =
        fs::read(path).with_context(|| format!("failed reading snapshot {}", path.display()))?;
    if raw.len() < 12 || &raw[..8] != SNAPSHOT_MAGIC {
        bail!("invalid snapshot header in {}", path.display());
    }
    let meta_len = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
    if raw.len() < 12 + meta_len {
        bail!("truncated snapshot metadata in {}", path.display());
    }
    let meta: WasiSnapshotMeta = serde_json::from_slice(&raw[12..12 + meta_len])
        .context("failed decoding snapshot metadata")?;
    let memory = raw[12 + meta_len..].to_vec();
    if memory.len() != meta.memory_bytes {
        bail!(
            "snapshot memory size mismatch: header={} actual={}",
            meta.memory_bytes,
            memory.len()
        );
    }
    Ok(LoadedSnapshot { meta, memory })
}

#[allow(clippy::too_many_arguments)]
fn run_seed_with_snapshot(
    engine: &Engine,
    linker: &Linker<SandboxState>,
    module: &Module,
    seed: u64,
    steps: u64,
    faults: &BTreeMap<String, Value>,
    extra_args: &[String],
    base_vfs: &VirtualFs,
    snapshot: &LoadedSnapshot,
) -> Result<RunOutput> {
    let mut state = SandboxState::new(seed, steps, faults, extra_args, base_vfs.clone());
    state.virtual_ns = snapshot.meta.virtual_ns;
    state.rng = SplitMix64::new(snapshot.meta.rng_state ^ seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    state.envs.push(format!("SPOCK_SNAPSHOT_STEP={}", snapshot.meta.steps));
    state.envs.push(format!("SPOCK_SNAPSHOT_SEED={}", snapshot.meta.seed));
    state.envs.push(format!("SPOCK_BRANCH_SEED={seed}"));

    let mut store = Store::new(engine, state);
    store.set_fuel(DEFAULT_FUEL_LIMIT)?;

    let instance = linker.instantiate(&mut store, module)?;
    if let Some(mem) = instance.get_memory(&mut store, "memory") {
        let cur_pages = mem.size(&store);
        if snapshot.meta.memory_pages > cur_pages {
            mem.grow(&mut store, snapshot.meta.memory_pages - cur_pages)
                .context("failed growing linear memory to match snapshot")?;
        }
        let data = mem.data_mut(&mut store);
        let copy_len = data.len().min(snapshot.memory.len());
        data[..copy_len].copy_from_slice(&snapshot.memory[..copy_len]);
    }

    let entry_func =
        if let Ok(resume) = instance.get_typed_func::<(), ()>(&mut store, "spock_resume") {
            resume
        } else {
            instance
                .get_typed_func::<(), ()>(&mut store, "_start")
                .context("WASM module must export WASI `_start` function")?
        };

    let exit_code = match entry_func.call(&mut store, ()) {
        Ok(()) => 0,
        Err(err) => {
            if let Some(exit) = err.downcast_ref::<WasiExit>() {
                exit.0
            } else {
                return Err(err);
            }
        }
    };

    let fuel_remaining = store.get_fuel().unwrap_or(0);
    let fuel_used = DEFAULT_FUEL_LIMIT.saturating_sub(fuel_remaining);
    let st = store.into_data();
    let suffix = String::from_utf8_lossy(&st.stdout).into_owned();
    let suffix_restarts_initial = suffix
        .lines()
        .find(|l| !l.trim().is_empty())
        .and_then(|l| serde_json::from_str::<Value>(l).ok())
        .is_some_and(|v| v.get("state").is_some() && v.get("action").is_none());
    let stdout = if !snapshot.meta.prefix_ndjson.is_empty() && !suffix_restarts_initial {
        let mut combined = snapshot.meta.prefix_ndjson.clone();
        if !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&suffix);
        combined
    } else {
        suffix
    };
    Ok(RunOutput {
        stdout,
        stderr: String::from_utf8_lossy(&st.stderr).into_owned(),
        exit_code,
        warped_ns: st.warped_ns,
        random_bytes: st.random_bytes,
        fuel_used,
        used_snapshot: true,
    })
}

#[allow(clippy::too_many_arguments)]
fn capture_snapshot(
    engine: &Engine,
    linker: &Linker<SandboxState>,
    module: &Module,
    out_path: &Path,
    seed: u64,
    steps: u64,
    extra_args: &[String],
    base_vfs: &VirtualFs,
) -> Result<WasiSnapshotMeta> {
    let faults = BTreeMap::new();
    let state = SandboxState::new(seed, steps, &faults, extra_args, base_vfs.clone());
    let mut store = Store::new(engine, state);
    store.set_fuel(DEFAULT_FUEL_LIMIT)?;

    let instance = linker.instantiate(&mut store, module)?;
    let start = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .context("WASM module must export WASI `_start` function")?;

    let exit_code = match start.call(&mut store, ()) {
        Ok(()) => 0,
        Err(err) => {
            if let Some(exit) = err.downcast_ref::<WasiExit>() {
                exit.0
            } else {
                return Err(err);
            }
        }
    };
    if exit_code != 0 {
        let st = store.into_data();
        bail!(
            "snapshot guest exited with code {exit_code}: {}",
            String::from_utf8_lossy(&st.stderr)
        );
    }

    let (memory_pages, memory_bytes) = if let Some(mem) = instance.get_memory(&mut store, "memory")
    {
        (mem.size(&store), mem.data(&store).to_vec())
    } else {
        (0, Vec::new())
    };

    let st = store.into_data();
    let meta = WasiSnapshotMeta {
        version: 1,
        seed,
        steps,
        virtual_ns: st.virtual_ns,
        rng_state: st.rng.state,
        memory_pages,
        memory_bytes: memory_bytes.len(),
        prefix_ndjson: String::from_utf8_lossy(&st.stdout).into_owned(),
    };
    save_snapshot_file(out_path, &meta, &memory_bytes)?;
    Ok(meta)
}

#[derive(Deserialize)]
struct WorkerReq {
    #[serde(default)]
    entry: Option<String>,
    seed: u64,
    #[serde(default = "default_steps")]
    steps: u64,
    #[serde(default)]
    faults: BTreeMap<String, Value>,
}

fn default_steps() -> u64 {
    100
}

pub fn run(argv: Vec<String>) -> Result<()> {
    if argv.is_empty() || argv[0] == "--help" || argv[0] == "-h" {
        eprintln!(
            "Usage:\n  spock x dst-wasm <MODULE.wasm> [GUEST_ARGS...]          (spock test worker mode)\n  spock x dst-wasm --bench <MODULE.wasm> <SEEDS> [STEPS]  (standalone benchmark)"
        );
        return Ok(());
    }

    let mut config = Config::new();
    config.consume_fuel(true);
    let engine = Engine::new(&config)?;
    let mut linker: Linker<SandboxState> = Linker::new(&engine);
    register_deterministic_wasi(&mut linker)?;
    register_spock_dst_extensions(&mut linker)?;

    // Pre-compile mode for R2 `.cwasm` artifact snapshots: `--precompile <in.wasm> <out.cwasm>`.
    // Supports both WASI Preview 1 core modules and WASI Preview 2 components.
    if argv[0] == "--precompile" {
        if argv.len() < 3 {
            bail!("usage: spock-dst-wasm --precompile <MODULE.wasm> <OUT.cwasm>");
        }
        let wasm_path = PathBuf::from(&argv[1]);
        let out_path = PathBuf::from(&argv[2]);
        if is_wasm_component(&wasm_path) {
            let cwasm_bytes = wasi_p2::precompile_component(&wasm_path, &out_path)?;
            println!("{}", json!({ "ok": true, "kind": "component", "cwasm_bytes": cwasm_bytes }));
            return Ok(());
        }
        let module = Module::from_file(&engine, &wasm_path)
            .with_context(|| format!("failed to compile {}", wasm_path.display()))?;
        let bytes = module.serialize()?;
        if let Some(parent) = out_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(&out_path, &bytes)
            .with_context(|| format!("failed writing {}", out_path.display()))?;
        println!("{}", json!({ "ok": true, "kind": "module", "cwasm_bytes": bytes.len() }));
        return Ok(());
    }

    // Snapshot capture mode for R2 branching search:
    // `--snapshot-save <in.wasm> <out.snap> <seed> <steps> [guest_args...]`.
    if argv[0] == "--snapshot-save" {
        if argv.len() < 5 {
            bail!(
                "usage: spock-dst-wasm --snapshot-save <MODULE.wasm> <OUT.snap> <SEED> <STEPS> [ARGS...]"
            );
        }
        let wasm_path = PathBuf::from(&argv[1]);
        let out_path = PathBuf::from(&argv[2]);
        let seed: u64 = argv[3].parse().context("parse SEED")?;
        let steps: u64 = argv[4].parse().context("parse STEPS")?;
        let flags = parse_host_flags(&argv[5..], false)?;
        let (module, _) = load_or_compile_module(&engine, &wasm_path)?;
        let meta = capture_snapshot(
            &engine,
            &linker,
            &module,
            &out_path,
            seed,
            steps,
            &flags.guest_args,
            &flags.vfs,
        )?;
        println!(
            "{}",
            json!({
                "ok": true,
                "seed": meta.seed,
                "steps": meta.steps,
                "virtual_ns": meta.virtual_ns,
                "memory_pages": meta.memory_pages,
                "memory_bytes": meta.memory_bytes,
                "prefix_lines": meta.prefix_ndjson.lines().count(),
            })
        );
        return Ok(());
    }

    // Standalone benchmark mode: `--bench <wasm> <seeds> [steps] [--vfs-dir=...] [guest_args...]`.
    if argv[0] == "--bench" {
        if argv.len() < 3 {
            bail!(
                "usage: spock-dst-wasm --bench <MODULE.wasm> <SEEDS> [STEPS] [--vfs-dir=...] [GUEST_ARGS...]"
            );
        }
        let wasm_path = PathBuf::from(&argv[1]);
        let seeds: u64 = argv[2].parse().context("parse SEEDS")?;
        let steps: u64 = argv.get(3).and_then(|s| s.parse().ok()).unwrap_or(50);
        let tail = if argv.len() > 4 { &argv[4..] } else { &[] };
        let flags = parse_host_flags(tail, is_wasm_component(&wasm_path))?;
        let t_compile = Instant::now();
        let (mut runner, cache_hit) = CachedRunner::open(
            &engine,
            &linker,
            &wasm_path,
            &flags.guest_args,
            &flags.vfs,
            &flags.preopen_dirs,
            flags.warm,
        )?;
        let compile_ms = t_compile.elapsed().as_secs_f64() * 1000.0;
        let (snapshot_mode, boot_fuel, snap_kb) = match &runner {
            CachedRunner::Snapshot(s) => (true, s.boot_fuel(), s.snapshot_bytes() / 1024),
            CachedRunner::Warm(_) => (true, 0, 0),
            CachedRunner::Fresh(_) | CachedRunner::Component(_) => (false, 0, 0),
        };

        let faults = BTreeMap::new();
        let t_run = Instant::now();
        let mut total_warped_ns = 0u64;
        let mut total_random_bytes = 0u64;
        let mut total_fuel = 0u64;
        let mut first_out = String::new();
        for seed in 0..seeds {
            let out = runner.run_seed(
                &engine,
                &linker,
                seed,
                steps,
                &faults,
                &flags.guest_args,
                &flags.vfs,
            )?;
            if out.exit_code != 0 {
                bail!("seed {seed} exited with {}: {}", out.exit_code, out.stderr);
            }
            if seed == 0 {
                first_out = out.stdout;
            }
            total_warped_ns += out.warped_ns;
            total_random_bytes += out.random_bytes;
            total_fuel += out.fuel_used;
        }
        let elapsed = t_run.elapsed().as_secs_f64();
        let replay =
            runner.run_seed(&engine, &linker, 0, steps, &faults, &flags.guest_args, &flags.vfs)?;
        let deterministic = replay.stdout == first_out;
        println!(
            "{}",
            json!({
                "module": wasm_path.display().to_string(),
                "cache_hit": cache_hit,
                "snapshot_mode": snapshot_mode,
                "boot_fuel": boot_fuel,
                "snapshot_kb": snap_kb,
                "compile_ms": (compile_ms * 10.0).round() / 10.0,
                "seeds": seeds,
                "steps": steps,
                "elapsed_s": (elapsed * 1000.0).round() / 1000.0,
                "seeds_per_sec": (seeds as f64 / elapsed.max(1e-6)).round(),
                "warped_sim_secs": (total_warped_ns as f64 / 1e9).round(),
                "random_bytes": total_random_bytes,
                "avg_fuel": total_fuel / seeds.max(1),
                "bit_for_bit_deterministic": deterministic,
            })
        );
        if !deterministic {
            bail!("NONDETERMINISM DETECTED on seed 0 replay!");
        }
        return Ok(());
    }

    // Persistent `spock test` (`mode = dst`) worker mode.
    let default_wasm = PathBuf::from(&argv[0]);
    let flags = parse_host_flags(&argv[1..], is_wasm_component(&default_wasm))?;
    let loaded_snapshot = match std::env::var("SPOCK_WASI_SNAPSHOT") {
        Ok(path) if !path.trim().is_empty() => Some(load_snapshot_file(Path::new(path.trim()))?),
        _ => None,
    };
    let mut cached: Option<(PathBuf, CachedRunner)> = None;

    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let req: WorkerReq = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                writeln!(stdout, "{}", json!({ "__spock_error": format!("bad worker req: {e}") }))?;
                stdout.flush()?;
                continue;
            }
        };

        let wasm_path =
            req.entry.as_deref().map(PathBuf::from).unwrap_or_else(|| default_wasm.clone());
        let runner = match &mut cached {
            Some((p, r)) if *p == wasm_path => r,
            _ => match CachedRunner::open(
                &engine,
                &linker,
                &wasm_path,
                &flags.guest_args,
                &flags.vfs,
                &flags.preopen_dirs,
                flags.warm,
            ) {
                Ok((r, _)) => {
                    cached = Some((wasm_path, r));
                    &mut cached.as_mut().expect("cached").1
                }
                Err(e) => {
                    writeln!(
                        stdout,
                        "{}",
                        json!({ "__spock_error": format!("failed to load wasm {}: {e:#}", wasm_path.display()) })
                    )?;
                    stdout.flush()?;
                    continue;
                }
            },
        };

        let run_result =
            if let (Some(snap), CachedRunner::Fresh(m)) = (loaded_snapshot.as_ref(), &*runner) {
                run_seed_with_snapshot(
                    &engine,
                    &linker,
                    m.module(),
                    req.seed,
                    req.steps,
                    &req.faults,
                    &flags.guest_args,
                    &flags.vfs,
                    snap,
                )
            } else {
                runner.run_seed(
                    &engine,
                    &linker,
                    req.seed,
                    req.steps,
                    &req.faults,
                    &flags.guest_args,
                    &flags.vfs,
                )
            };
        match run_result {
            Ok(out) if out.exit_code == 0 => {
                let _ = out.used_snapshot;
                if !out.stdout.is_empty() {
                    write!(stdout, "{}", out.stdout)?;
                    if !out.stdout.ends_with('\n') {
                        writeln!(stdout)?;
                    }
                }
                writeln!(stdout, r#"{{"__spock_done":true}}"#)?;
            }
            Ok(out) => {
                let msg = if out.stderr.trim().is_empty() {
                    format!("wasm guest exited with code {}", out.exit_code)
                } else {
                    format!("wasm guest exited with code {}: {}", out.exit_code, out.stderr.trim())
                };
                writeln!(stdout, "{}", json!({ "__spock_error": msg }))?;
            }
            Err(e) => {
                writeln!(stdout, "{}", json!({ "__spock_error": format!("{e:#}") }))?;
            }
        }
        stdout.flush()?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cwasm_cache_key_distinguishes_content_and_engine_config() {
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).expect("engine");

        let wasm_a = b"\0asm\x01\x00\x00\x00AAAA";
        let wasm_b = b"\0asm\x01\x00\x00\x00BBBB";
        assert_eq!(wasm_a.len(), wasm_b.len());

        let key_a = cwasm_cache_key(&engine, wasm_a, "p1:consume_fuel=true");
        let key_b = cwasm_cache_key(&engine, wasm_b, "p1:consume_fuel=true");
        let key_a_other_cfg = cwasm_cache_key(&engine, wasm_a, "p1:consume_fuel=false");

        assert_ne!(key_a, key_b, "same-size distinct wasm bytes must not collide");
        assert_ne!(key_a, key_a_other_cfg, "engine config change must change cache key");
        assert_eq!(key_a, cwasm_cache_key(&engine, wasm_a, "p1:consume_fuel=true"));
    }

    #[test]
    fn snapshot_runner_resets_memory_size_after_growth_aba() {
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).expect("engine");
        let mut linker: Linker<SandboxState> = Linker::new(&engine);
        register_deterministic_wasi(&mut linker).expect("register wasi");
        register_spock_dst_extensions(&mut linker).expect("register dst");

        // Build a minimal WASI P1 snapshot guest module in raw Wasm binary format:
        // - imports `wasi_snapshot_preview1.fd_write(i32, i32, i32, i32) -> i32`
        // - exports `memory` (initial 1 page) and `spock_run(seed: i64, steps: i64)`
        // - prints `'0' + memory.size` to stdout (fd 1), then grows memory by 1 page iff seed == 0.
        fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
            out.push(id);
            out.push(payload.len() as u8);
            out.extend_from_slice(payload);
        }
        let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
        // Type section (id=1): 2 types
        push_section(
            &mut wasm,
            1,
            &[
                2, // count
                0x60, 4, 0x7f, 0x7f, 0x7f, 0x7f, 1, 0x7f, // (i32,i32,i32,i32) -> i32
                0x60, 2, 0x7e, 0x7e, 0, // (i64,i64) -> ()
            ],
        );
        // Import section (id=2): wasi_snapshot_preview1.fd_write -> func type 0
        let mut imp = vec![1];
        imp.push(b"wasi_snapshot_preview1".len() as u8);
        imp.extend_from_slice(b"wasi_snapshot_preview1");
        imp.push(b"fd_write".len() as u8);
        imp.extend_from_slice(b"fd_write");
        imp.extend_from_slice(&[0x00, 0x00]); // func, type 0
        push_section(&mut wasm, 2, &imp);
        // Function section (id=3): 1 func of type 1
        push_section(&mut wasm, 3, &[1, 1]);
        // Memory section (id=5): 1 memory with min 1 page
        push_section(&mut wasm, 5, &[1, 0x00, 1]);
        // Export section (id=7): "memory" (mem 0), "spock_run" (func 1)
        let mut exp = vec![2];
        exp.push(b"memory".len() as u8);
        exp.extend_from_slice(b"memory");
        exp.extend_from_slice(&[0x02, 0x00]);
        exp.push(b"spock_run".len() as u8);
        exp.extend_from_slice(b"spock_run");
        exp.extend_from_slice(&[0x00, 0x01]);
        push_section(&mut wasm, 7, &exp);
        // Code section (id=10): body of spock_run
        let body: Vec<u8> = vec![
            0x00, // 0 locals
            // mem[16] = '0' + memory.size
            0x41, 16, 0x3f, 0x00, 0x41, 48, 0x6a, 0x3a, 0x00, 0x00,
            // iov = { ptr: 16, len: 1 } at offset 0
            0x41, 0, 0x41, 16, 0x36, 0x02, 0x00, 0x41, 4, 0x41, 1, 0x36, 0x02, 0x00,
            // fd_write(1, 0, 1, 8)
            0x41, 1, 0x41, 0, 0x41, 1, 0x41, 8, 0x10, 0x00, 0x1a,
            // if seed == 0 { drop(memory.grow(1)) }
            0x20, 0x00, 0x50, 0x04, 0x40, 0x41, 1, 0x40, 0x00, 0x1a, 0x0b, 0x0b, // end func
        ];
        let mut code = vec![1, body.len() as u8];
        code.extend_from_slice(&body);
        push_section(&mut wasm, 10, &code);

        let module = Module::new(&engine, &wasm).expect("compile binary wasm");
        let base_vfs = VirtualFs::new();
        let mut runner = SnapshotRunner::try_new(&engine, &linker, &module, &[], &base_vfs)
            .expect("try_new")
            .expect("exports spock_run");
        let faults = BTreeMap::new();

        // A -> B -> A must observe identical initial memory.size (`1`) on every seed.
        let out_a1 = runner.run_seed(0, 1, &faults, &[]).expect("seed 0 first");
        let out_b = runner.run_seed(1, 1, &faults, &[]).expect("seed 1");
        let out_a2 = runner.run_seed(0, 1, &faults, &[]).expect("seed 0 replay");
        assert_eq!(out_a1.stdout, "1");
        assert_eq!(out_b.stdout, "1", "memory.size leaked across seeds");
        assert_eq!(out_a2.stdout, "1", "A/B/A replay observed drifted memory.size");
    }

    #[test]
    fn crypto_sha256_hmac_and_deflate_inflate_are_deterministic() {
        // NIST SHA-256("abc")
        let d = crypto::sha256(b"abc");
        assert_eq!(d[..4], [0xba, 0x78, 0x16, 0xbf], "SHA-256('abc') prefix mismatch: {d:02x?}");

        // HMAC-SHA256 with short key and >64-byte key
        let mac_short = crypto::hmac_sha256(b"key", b"The quick brown fox");
        assert_eq!(mac_short, crypto::hmac_sha256(b"key", b"The quick brown fox"));
        assert_ne!(mac_short, crypto::hmac_sha256(b"key2", b"The quick brown fox"));
        let long_key = vec![0xABu8; 100];
        let mac_long = crypto::hmac_sha256(&long_key, b"payload");
        assert_eq!(mac_long, crypto::hmac_sha256(&long_key, b"payload"));

        // Deflate + inflate round-trip
        let payload = b"spock deterministic simulation testing ".repeat(16);
        let compressed = crypto::deflate(&payload).expect("deflate");
        assert!(compressed.len() < payload.len());
        assert_eq!(crypto::inflate(&compressed).expect("inflate"), payload);
        assert!(crypto::inflate(b"not-valid-deflate-bytes").is_err());
    }

    #[test]
    fn virtual_net_routes_partitions_drops_duplicates_and_reorders() {
        let mut faults = BTreeMap::new();
        faults.insert("drop".to_owned(), json!(0));
        let mut net = VirtualNet::from_faults(&faults);
        let mut rng = SplitMix64::new(7);

        // Clean FIFO delivery
        assert_eq!(net.send(1, 2, b"a".to_vec(), 100, || rng.next_u64()), 1);
        assert_eq!(net.send(1, 2, b"b".to_vec(), 200, || rng.next_u64()), 1);
        assert_eq!(net.pending(2), 2);
        assert_eq!(net.recv(2, || rng.next_u64()).unwrap().payload, b"a");
        assert_eq!(net.recv(2, || rng.next_u64()).unwrap().payload, b"b");
        assert!(net.recv(2, || rng.next_u64()).is_none());

        // Node isolation & asymmetric link partition
        net.set_partition(1, true);
        assert_eq!(net.send(1, 2, b"blocked".to_vec(), 300, || rng.next_u64()), 0);
        net.set_partition(1, false);
        net.set_link_blocked(1, 2, true);
        assert_eq!(net.send(1, 2, b"blocked".to_vec(), 300, || rng.next_u64()), 0);
        assert_eq!(net.send(2, 1, b"ok".to_vec(), 300, || rng.next_u64()), 1);
        net.set_link_blocked(1, 2, false);

        // 100% drop, 100% duplicate + reorder, then clear_faults
        net.drop_pct = 100;
        assert_eq!(net.send(1, 2, b"dropped".to_vec(), 400, || rng.next_u64()), 0);
        net.drop_pct = 0;
        net.duplicate_pct = 100;
        net.reorder_pct = 100;
        assert_eq!(net.send(1, 2, b"dup".to_vec(), 500, || rng.next_u64()), 1);
        assert_eq!(net.pending(2), 2);
        assert!(net.duplicated_count >= 1);
        assert!(net.recv(2, || rng.next_u64()).is_some());
        net.clear_faults();
        assert_eq!(net.drop_pct, 0);
        assert!(net.partitioned.is_empty());
        assert!(net.blocked_links.is_empty());
    }

    #[test]
    fn virtual_fs_posix_ops_durability_power_loss_and_fault_injection() {
        use vfs::*;

        let mut fs = VirtualFs::default();
        // Directories, files, create/excl/trunc/append, seek/tell/pread/pwrite/set_size/stat/list/rename/unlink/rmdir
        assert_eq!(fs.create_dir(ROOT_FD, "data", 10), ESUCCESS);
        assert_eq!(fs.create_dir(ROOT_FD, "data", 10), EEXIST);
        assert_eq!(fs.create_dir(ROOT_FD, "missing/sub", 10), ENOENT);

        let fd = fs.path_open(ROOT_FD, "data/wal.log", OFLAGS_CREAT | OFLAGS_EXCL, 0, 20).unwrap();
        assert_eq!(
            fs.path_open(ROOT_FD, "data/wal.log", OFLAGS_CREAT | OFLAGS_EXCL, 0, 20),
            Err(EEXIST)
        );
        assert_eq!(fs.fd_write(fd, b"hello ", 30), Ok(6));
        assert_eq!(fs.fd_pwrite(fd, 6, b"world", 31), Ok(5));
        assert_eq!(fs.fd_seek(fd, 0, WHENCE_SET), Ok(0));
        assert_eq!(fs.fd_tell(fd), Ok(0));
        let mut buf = [0u8; 16];
        assert_eq!(fs.fd_read(fd, &mut buf), Ok(11));
        assert_eq!(&buf[..11], b"hello world");
        assert_eq!(fs.fd_seek(fd, -5, WHENCE_CUR), Ok(6));
        assert_eq!(fs.fd_seek(fd, 0, WHENCE_END), Ok(11));
        assert_eq!(fs.fd_seek(fd, -100, WHENCE_SET), Err(EINVAL));
        let mut pbuf = [0u8; 5];
        assert_eq!(fs.fd_pread(fd, 6, &mut pbuf), Ok(5));
        assert_eq!(&pbuf, b"world");
        assert_eq!(fs.stat_fd(fd).unwrap().1, 11);
        assert_eq!(fs.stat_path(ROOT_FD, "/data/wal.log").unwrap().1, 11);
        assert_eq!(fs.total_bytes(), 11);
        assert_eq!(fs.dirty_file_count(), 1);

        // fsync commits durable layer; subsequent unsynced write is reverted by power_loss
        assert_eq!(fs.fd_sync(fd), ESUCCESS);
        assert_eq!(fs.dirty_file_count(), 0);
        assert_eq!(fs.fd_set_size(fd, 5, 40), ESUCCESS);
        assert_eq!(fs.stat_fd(fd).unwrap().1, 5);
        assert_eq!(fs.dirty_file_count(), 1);

        // Open dir + fsync dir (POSIX directory durability) + list_dir + ENOTEMPTY on remove_dir
        let dfd = fs.path_open(ROOT_FD, "data", OFLAGS_DIRECTORY, 0, 41).unwrap();
        assert_eq!(fs.fd_sync(dfd), ESUCCESS);
        let entries = fs.list_dir(dfd).unwrap();
        assert_eq!(entries, vec![("wal.log".to_owned(), FILETYPE_REGULAR_FILE)]);
        assert_eq!(fs.remove_dir(ROOT_FD, "data"), ENOTEMPTY);
        assert_eq!(fs.fd_close(dfd), ESUCCESS);

        // Rename + corrupt + power_loss restores durable `/data/wal.log` = "hello world"
        let tmp_fd = fs.path_open(ROOT_FD, "tmp.txt", OFLAGS_CREAT, FDFLAGS_APPEND, 42).unwrap();
        assert_eq!(fs.fd_write(tmp_fd, b"abc", 43), Ok(3));
        assert_eq!(fs.rename(ROOT_FD, "tmp.txt", ROOT_FD, "tmp2.txt"), ESUCCESS);
        assert_eq!(fs.unlink_file(ROOT_FD, "tmp2.txt"), ESUCCESS);
        assert!(fs.corrupt_file("/data/wal.log", 0, 0x01));
        assert_eq!(fs.corrupt_count, 1);

        fs.power_loss();
        assert_eq!(fs.power_loss_count, 1);
        // After power_loss, `/data/wal.log` reverts to durable 11-byte content (with bit 0 flipped)
        let fd2 = fs.path_open(ROOT_FD, "/data/wal.log", 0, 0, 50).unwrap();
        let mut after = [0u8; 16];
        assert_eq!(fs.fd_read(fd2, &mut after), Ok(11));
        assert_eq!(after[0], b'h' ^ 0x01);
        assert_eq!(&after[1..11], b"ello world");

        // Fault injection: EIO countdown, torn write, and ENOSPC quota
        fs.write_err_countdown = Some(1);
        assert_eq!(fs.fd_write(fd2, b"1", 51), Ok(1));
        assert_eq!(fs.fd_write(fd2, b"2", 52), Err(EIO));
        fs.torn_write_max_bytes = Some(2);
        assert_eq!(fs.fd_write(fd2, b"WXYZ", 53), Err(EIO));
        assert_eq!(fs.torn_write_count, 1);
        fs.max_bytes = Some(14);
        assert_eq!(fs.fd_write(fd2, b"exceeds-quota", 54), Err(ENOSPC));
        assert_eq!(fs.enospc_count, 1);
        fs.clear_faults();

        // Remove file + empty dir
        assert_eq!(fs.fd_close(fd2), ESUCCESS);
        assert_eq!(fs.fd_close(ROOT_FD), ESUCCESS);
        assert_eq!(fs.unlink_file(ROOT_FD, "data/wal.log"), ESUCCESS);
        assert_eq!(fs.remove_dir(ROOT_FD, "data"), ESUCCESS);

        // mount_host_dir loads nested host files durably
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("sub/hello.txt"), b"mounted").unwrap();
        fs.mount_host_dir(tmp.path(), "/mnt").unwrap();
        let mfd = fs.path_open(ROOT_FD, "/mnt/sub/hello.txt", 0, 0, 60).unwrap();
        let mut mbuf = [0u8; 16];
        assert_eq!(fs.fd_read(mfd, &mut mbuf), Ok(7));
        assert_eq!(&mbuf[..7], b"mounted");
    }

    #[test]
    fn sqlite_dev_handles_sql_udfs_types_snapshots_and_errors() {
        let mut dev = SqliteDev::default();
        let mut rpc = |req: Value| -> Value {
            let mut s = serde_json::to_vec(&req).unwrap();
            s.push(b'\n');
            dev.write(&s);
            let mut out = vec![0u8; 8192];
            let n = dev.read(&mut out);
            serde_json::from_slice(&out[..n]).unwrap()
        };

        assert_eq!(rpc(json!({"op": "version"}))["ok"], json!(true));
        let db = rpc(json!({"op": "open"}))["db"].as_u64().unwrap();

        assert_eq!(
            rpc(json!({
                "op": "exec_batch",
                "db": db,
                "sql": "CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT, score REAL, raw BLOB, note TEXT);"
            }))["ok"],
            json!(true)
        );
        // Snapshot empty table, insert row with all JSON->SQL types, verify, then restore!
        assert_eq!(rpc(json!({"op": "snapshot"}))["ok"], json!(true));

        let ins = rpc(json!({
            "op": "exec",
            "db": db,
            "sql": "INSERT INTO t VALUES(?1, ?2, ?3, ?4, ?5)",
            "params": [1, "alice", 2.5, {"__blob": [1, 2, 3]}, null]
        }));
        assert_eq!(ins["ok"], json!(true));
        assert_eq!(ins["changes"], json!(1));

        // Duplicate PK -> ConstraintViolation error (code 19)
        let dup = rpc(json!({
            "op": "exec",
            "db": db,
            "sql": "INSERT INTO t(id) VALUES(1)"
        }));
        assert_eq!(dup["ok"], json!(false));
        assert_eq!(dup["code"], json!(19));

        // Built-in deterministic UDFs (`if`, `log10`, `sqrt`) + custom SQL UDF
        assert_eq!(
            rpc(json!({
                "op": "create_sql_function",
                "db": db,
                "name": "double_it",
                "argc": 1,
                "sql": "SELECT ?1 * 2"
            }))["ok"],
            json!(true)
        );
        let q = rpc(json!({
            "op": "exec",
            "db": db,
            "sql": "SELECT id, name, score, raw, note, if(1, 'yes', 'no'), sqrt(9.0), log10(100.0), double_it(21) FROM t"
        }));
        assert_eq!(q["ok"], json!(true));
        let row = &q["rows"][0];
        assert_eq!(row[0], json!(1));
        assert_eq!(row[1], json!("alice"));
        assert_eq!(row[3], json!({"__blob": [1, 2, 3]}));
        assert_eq!(row[5], json!("yes"));
        assert_eq!(row[6], json!(3.0));
        assert_eq!(row[7], json!(2.0));
        assert_eq!(row[8], json!(42));

        // Transaction state & empty SQL
        assert_eq!(
            rpc(json!({"op": "exec", "db": db, "sql": "BEGIN"}))["in_transaction"],
            json!(true)
        );
        assert_eq!(rpc(json!({"op": "in_transaction", "db": db}))["in_transaction"], json!(true));
        assert_eq!(
            rpc(json!({"op": "exec", "db": db, "sql": "COMMIT"}))["in_transaction"],
            json!(false)
        );
        assert_eq!(rpc(json!({"op": "exec", "db": db, "sql": "   "}))["ok"], json!(true));

        // Restore snapshot rolls back the inserted row
        assert_eq!(rpc(json!({"op": "restore"}))["ok"], json!(true));
        let after = rpc(json!({"op": "exec", "db": db, "sql": "SELECT COUNT(*) FROM t"}));
        assert_eq!(after["rows"][0][0], json!(0));

        // Close & error paths
        assert_eq!(rpc(json!({"op": "close", "db": db}))["ok"], json!(true));
        assert_eq!(rpc(json!({"op": "exec", "db": db, "sql": "SELECT 1"}))["ok"], json!(false));
        assert_eq!(rpc(json!({"op": "nope"}))["ok"], json!(false));
    }

    #[test]
    fn ctl_device_exercises_every_control_plane_op() {
        let mut st = SandboxState::new(42, 10, &BTreeMap::new(), &[], VirtualFs::new());
        let mut call = |req: Value| -> Value {
            let mut s = serde_json::to_vec(&req).unwrap();
            s.push(b'\n');
            ctl_write(&mut st, &s);
            let mut out = vec![0u8; 8192];
            let n = ctl_read(&mut st, &mut out);
            serde_json::from_slice(&out[..n]).unwrap()
        };

        assert_eq!(call(json!({"op": "ping"}))["ok"], json!(true));
        assert_eq!(
            call(
                json!({"op": "trace.enable", "channels": ["vfs", "net", "clock", "faults", "snapshot"]})
            )["ok"],
            json!(true)
        );

        assert_eq!(call(json!({"op": "snapshot.save", "name": "s0"}))["ok"], json!(true));
        assert_eq!(call(json!({"op": "vfs.inject_write_err", "count": 1}))["ok"], json!(true));
        assert_eq!(call(json!({"op": "vfs.inject_torn_write", "max_bytes": 4}))["ok"], json!(true));
        assert_eq!(call(json!({"op": "vfs.set_max_bytes", "bytes": 2048}))["ok"], json!(true));
        assert_eq!(
            call(json!({"op": "vfs.corrupt_file", "path": "/missing", "offset": 0}))["changed"],
            json!(false)
        );
        assert_eq!(call(json!({"op": "vfs.power_loss"}))["power_losses"], json!(1));
        assert_eq!(call(json!({"op": "vfs.stats"}))["power_losses"], json!(1));

        let t0 = call(json!({"op": "time.now"}))["mono_ms"].as_u64().unwrap();
        let t1 = call(json!({"op": "time.advance_ms", "ms": 500}))["mono_ms"].as_u64().unwrap();
        assert_eq!(t1, t0 + 500);
        assert_eq!(call(json!({"op": "time.jump_wall_ms", "delta_ms": -1000}))["ok"], json!(true));

        assert_eq!(
            call(json!({"op": "net.partition", "node": 1, "isolated": true}))["ok"],
            json!(true)
        );
        assert_eq!(
            call(
                json!({"op": "net.partition", "from": 1, "to": 2, "blocked": true, "asymmetric": false})
            )["ok"],
            json!(true)
        );
        assert_eq!(
            call(
                json!({"op": "net.set_faults", "drop_pct": 10, "reorder_pct": 20, "duplicate_pct": 5})
            )["ok"],
            json!(true)
        );
        assert_eq!(call(json!({"op": "net.stats"}))["ok"], json!(true));
        assert_eq!(call(json!({"op": "net.heal"}))["ok"], json!(true));

        for intensity in ["low", "medium", "high"] {
            assert_eq!(
                call(
                    json!({"op": "faults.chaos", "intensity": intensity, "domains": ["vfs", "net"]})
                )["ok"],
                json!(true)
            );
        }
        assert_eq!(call(json!({"op": "faults.clear"}))["ok"], json!(true));

        assert_eq!(call(json!({"op": "snapshot.restore", "name": "s0"}))["ok"], json!(true));
        assert_eq!(call(json!({"op": "snapshot.restore", "name": "nope"}))["ok"], json!(false));

        let evs = call(json!({"op": "trace.read", "channel": "faults"}))["events"]
            .as_array()
            .unwrap()
            .len();
        assert!(evs >= 4);
        assert_eq!(call(json!({"op": "trace.disable"}))["ok"], json!(true));
        assert_eq!(call(json!({"op": "unknown_op"}))["ok"], json!(false));

        // Bad JSON line returns ok: false
        ctl_write(&mut st, b"{not json\n");
        let mut err_buf = vec![0u8; 512];
        let n = ctl_read(&mut st, &mut err_buf);
        let err_v: Value = serde_json::from_slice(&err_buf[..n]).unwrap();
        assert_eq!(err_v["ok"], json!(false));
    }

    #[test]
    fn warm_ctrl_snapshots_resets_and_returns_seed_output() {
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let (resp_tx, resp_rx) = std::sync::mpsc::channel();

        let mut st = SandboxState::new(0, 0, &BTreeMap::new(), &[], VirtualFs::new());
        st.warm_ctrl = Some(WarmCtrl::new(req_rx, resp_tx));

        req_tx.send(warm::WarmSeedReq { seed: 77, steps: 5, faults: BTreeMap::new() }).unwrap();
        drop(req_tx);

        // First warm_read snapshots post-boot state and delivers seed 77 JSON line
        let mut buf = [0u8; 256];
        let (n, refilled) = warm_read(&mut st, DEFAULT_FUEL_LIMIT - 100, &mut buf).unwrap();
        assert!(refilled);
        let req_json: Value = serde_json::from_slice(&buf[..n]).unwrap();
        assert_eq!(req_json["seed"], json!(77));
        assert_eq!(req_json["steps"], json!(5));

        // Guest prints trace output and writes completion sentinel to /dev/spock_seed
        st.stdout.extend_from_slice(b"{\"state\":{\"x\":0}}\n");
        let _ = warm_write(&mut st, DEFAULT_FUEL_LIMIT - 500, b"done\n");
        let out = resp_rx.recv().unwrap();
        assert_eq!(out.stdout, "{\"state\":{\"x\":0}}\n");
        assert_eq!(out.exit_code, 0);

        // Next warm_read sees closed channel -> clean EOF (0 bytes)
        let (n2, refilled2) = warm_read(&mut st, DEFAULT_FUEL_LIMIT, &mut buf).unwrap();
        assert_eq!(n2, 0);
        assert!(!refilled2);
    }

    #[test]
    fn parse_host_flags_stops_at_double_dash() {
        let raw: Vec<String> =
            vec!["--warm", "--", "--vfs-dir=/etc", "--vfs-mount=/tmp:/mnt", "--warm", "guest-arg"]
                .into_iter()
                .map(String::from)
                .collect();
        let flags = parse_host_flags(&raw, true).expect("parse host flags");
        assert!(flags.warm);
        assert!(flags.preopen_dirs.is_empty());
        assert_eq!(
            flags.guest_args,
            vec!["--vfs-dir=/etc", "--vfs-mount=/tmp:/mnt", "--warm", "guest-arg"]
        );

        let raw2: Vec<String> =
            vec!["--", "--warm", "--vfs-dir", "/etc"].into_iter().map(String::from).collect();
        let flags2 = parse_host_flags(&raw2, true).expect("parse host flags 2");
        assert!(!flags2.warm);
        assert!(flags2.preopen_dirs.is_empty());
        assert_eq!(flags2.guest_args, vec!["--warm", "--vfs-dir", "/etc"]);
    }
}
