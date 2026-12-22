//! In-process `bunkerd` (`libbunkerd_bun` ABI v4) Deterministic Simulation Testing (DST) host.
//!
//! Dynamically loads `libbunkerd_bun.{dylib,so}` via `dlopen` (zero compile-time dependency on
//! Bun/JSC), giving `spock test` (`runtime = bunkerd`) full in-process Bun/JavaScriptCore +
//! Cloudflare Workers + Durable Objects + SQLite + R2/KV/D1/Cache DST with ~1 ms warm realm resets
//! and zero subprocesses or TCP sockets.
//!
//! ABI contract: `github.com/leostera/bunkerd/src/bunkerd/engine/bunkerd_bun.h` (`BUNKERD_BUN_ABI_VERSION = 4`).

use std::{
    collections::BTreeMap,
    ffi::{CStr, c_char, c_void},
    fs,
    path::{Path, PathBuf},
    ptr,
    sync::{Mutex, OnceLock},
};

use serde::Deserialize;

/// Minimum required `bunkerd_bun_abi_version()` for the in-process DST World API.
pub const BUNKERD_BUN_ABI_VERSION_MIN: u32 = 4;

/// Pass as `vm_slot` to auto-assign round-robin across `SchedulerPool` VM threads.
pub const BUNKERD_DST_VM_SLOT_AUTO: u32 = u32::MAX;

// ---------------------------------------------------------------------------
// Raw C ABI v4 declarations (byte-for-byte mirror of bunkerd_bun.h)
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct BunkerdDstWorld {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum BunkerdModuleKind {
    Es = 0,
    CommonJs = 1,
    Text = 2,
    Data = 3,
    Json = 4,
    Wasm = 5,
    ServiceWorker = 6,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum BunkerdBindingKind {
    Text = 0,
    Json = 1,
    Data = 2,
    Service = 3,
    DurableObjectNamespace = 4,
    KvNamespace = 5,
    R2Bucket = 6,
    Queue = 7,
    FromEnvironment = 8,
    Wrapped = 9,
    EphemeralActorNamespace = 10,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BunkerdSlice {
    pub ptr: *const u8,
    pub len: usize,
}

impl BunkerdSlice {
    pub const fn empty() -> Self {
        Self { ptr: ptr::null(), len: 0 }
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        if bytes.is_empty() {
            Self::empty()
        } else {
            Self { ptr: bytes.as_ptr(), len: bytes.len() }
        }
    }

    pub fn from_utf8(s: &str) -> Self {
        Self::from_bytes(s.as_bytes())
    }

    /// # Safety
    /// Caller must guarantee `self.ptr` is valid for `self.len` bytes for `'a`.
    pub unsafe fn as_bytes<'a>(self) -> &'a [u8] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BunkerdModuleSpec {
    pub kind: BunkerdModuleKind,
    pub name: BunkerdSlice,
    pub content: BunkerdSlice,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BunkerdBindingSpec {
    pub kind: BunkerdBindingKind,
    pub name: BunkerdSlice,
    pub value: BunkerdSlice,
    pub channel_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BunkerdWorkerConfig {
    pub service_name: BunkerdSlice,
    pub compatibility_date: BunkerdSlice,
    pub compatibility_flags: *const BunkerdSlice,
    pub compatibility_flags_len: usize,
    pub modules: *const BunkerdModuleSpec,
    pub modules_len: usize,
    pub bindings: *const BunkerdBindingSpec,
    pub bindings_len: usize,
    pub global_outbound_channel: u32,
    pub has_global_outbound: bool,
}

pub type BunkerdDstTraceFn = unsafe extern "C" fn(ctx: *mut c_void, json_line: BunkerdSlice);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BunkerdDstWorldConfig {
    pub seed: u64,
    pub steps: u64,
    pub faults_json: BunkerdSlice,
    pub vm_slot: u32,
    pub workers: *const BunkerdWorkerConfig,
    pub workers_len: usize,
    pub driver_service_name: BunkerdSlice,
    pub app_service_name: BunkerdSlice,
    pub trace_cb: Option<BunkerdDstTraceFn>,
    pub trace_ctx: *mut c_void,
}

type AbiVersionFn = unsafe extern "C" fn() -> u32;
type InitFn = unsafe extern "C" fn() -> i32;
type VersionFn = unsafe extern "C" fn() -> *const c_char;
type SetHarnessFn = unsafe extern "C" fn(BunkerdSlice);
type DstWorldCreateFn =
    unsafe extern "C" fn(*const BunkerdDstWorldConfig, *mut BunkerdSlice) -> *mut BunkerdDstWorld;
type DstWorldResetFn =
    unsafe extern "C" fn(*mut BunkerdDstWorld, u64, u64, BunkerdSlice, *mut BunkerdSlice) -> i32;
type DstWorldRunFn =
    unsafe extern "C" fn(*mut BunkerdDstWorld, BunkerdSlice, *mut BunkerdSlice) -> i32;
type DstWorldCtlFn = unsafe extern "C" fn(*mut BunkerdDstWorld, BunkerdSlice) -> BunkerdSlice;
type DstWorldDestroyFn = unsafe extern "C" fn(*mut BunkerdDstWorld);
type DstFreeSliceFn = unsafe extern "C" fn(BunkerdSlice);

// ---------------------------------------------------------------------------
// Dynamic loader (`dlopen` / `dlsym` on Unix)
// ---------------------------------------------------------------------------

/// Loaded `libbunkerd_bun` shared library handle (ABI v4+).
pub struct BunkerdLib {
    path: PathBuf,
    abi_version: u32,
    version: String,
    #[allow(dead_code)]
    set_harness_fn: Option<SetHarnessFn>,
    world_create: DstWorldCreateFn,
    world_reset: DstWorldResetFn,
    world_run: DstWorldRunFn,
    world_ctl: DstWorldCtlFn,
    world_destroy: DstWorldDestroyFn,
    free_slice: DstFreeSliceFn,
}

// SAFETY: `BunkerdLib` holds only immutable function pointers into a permanently loaded dylib.
unsafe impl Send for BunkerdLib {}
unsafe impl Sync for BunkerdLib {}

static LOADED_LIB: OnceLock<Result<BunkerdLib, String>> = OnceLock::new();

impl BunkerdLib {
    /// Load (or reuse the cached) `libbunkerd_bun` ABI v4+ shared library.
    pub fn global() -> Result<&'static BunkerdLib, String> {
        LOADED_LIB.get_or_init(Self::discover_and_load).as_ref().map_err(Clone::clone)
    }

    /// Load `libbunkerd_bun` from an explicit path (primarily for tests).
    pub fn load_from(path: &Path) -> Result<Self, String> {
        Self::load_unix(path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn abi_version(&self) -> u32 {
        self.abi_version
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn is_statically_linked(&self) -> bool {
        cfg!(spock_bunkerd_static) && self.path == Path::new("<static:libbunkerd_bun.a>")
    }

    #[cfg(spock_bunkerd_static)]
    fn load_static() -> Result<Self, String> {
        unsafe extern "C" {
            fn bunkerd_bun_abi_version() -> u32;
            fn bunkerd_bun_version() -> *const c_char;
            fn bunkerd_bun_init() -> i32;
            fn bunkerd_bun_set_harness(src: BunkerdSlice);
            fn bunkerd_bun_dst_world_create(
                config: *const BunkerdDstWorldConfig,
                err_out: *mut BunkerdSlice,
            ) -> *mut BunkerdDstWorld;
            fn bunkerd_bun_dst_world_reset(
                world: *mut BunkerdDstWorld,
                seed: u64,
                steps: u64,
                fault_profile_json: BunkerdSlice,
                err_out: *mut BunkerdSlice,
            ) -> i32;
            fn bunkerd_bun_dst_world_run(
                world: *mut BunkerdDstWorld,
                entrypoint: BunkerdSlice,
                err_out: *mut BunkerdSlice,
            ) -> i32;
            fn bunkerd_bun_dst_world_ctl(
                world: *mut BunkerdDstWorld,
                req_json: BunkerdSlice,
            ) -> BunkerdSlice;
            fn bunkerd_bun_dst_world_destroy(world: *mut BunkerdDstWorld);
            fn bunkerd_bun_dst_free_slice(slice: BunkerdSlice);
        }

        let abi = unsafe { bunkerd_bun_abi_version() };
        if abi < BUNKERD_BUN_ABI_VERSION_MIN {
            return Err(format!(
                "statically linked libbunkerd_bun ABI version mismatch: found v{abi}, require v{BUNKERD_BUN_ABI_VERSION_MIN}+"
            ));
        }

        let rc = unsafe { bunkerd_bun_init() };
        if rc != 0 {
            return Err(format!("bunkerd_bun_init() failed with status {rc}"));
        }

        let version = unsafe {
            let vp = bunkerd_bun_version();
            if vp.is_null() {
                "unknown".to_owned()
            } else {
                CStr::from_ptr(vp).to_string_lossy().into_owned()
            }
        };

        Ok(Self {
            path: PathBuf::from("<static:libbunkerd_bun.a>"),
            abi_version: abi,
            version,
            set_harness_fn: Some(bunkerd_bun_set_harness),
            world_create: bunkerd_bun_dst_world_create,
            world_reset: bunkerd_bun_dst_world_reset,
            world_run: bunkerd_bun_dst_world_run,
            world_ctl: bunkerd_bun_dst_world_ctl,
            world_destroy: bunkerd_bun_dst_world_destroy,
            free_slice: bunkerd_bun_dst_free_slice,
        })
    }

    fn discover_and_load() -> Result<Self, String> {
        #[cfg(spock_bunkerd_static)]
        {
            Self::load_static()
        }
        #[cfg(not(spock_bunkerd_static))]
        {
            let candidates = candidate_library_paths();
            let mut errors = Vec::new();
            for cand in &candidates {
                if cand.is_file() {
                    match Self::load_unix(cand) {
                        Ok(lib) => return Ok(lib),
                        Err(e) => errors.push(format!("{}: {e}", cand.display())),
                    }
                }
            }
            // Final fallback: let the OS dynamic loader search DYLD_LIBRARY_PATH / LD_LIBRARY_PATH.
            let bare = PathBuf::from(dylib_filename());
            match Self::load_unix(&bare) {
                Ok(lib) => Ok(lib),
                Err(e) => {
                    errors.push(format!("{}: {e}", bare.display()));
                    Err(format!(
                        "failed to load `{}` (ABI v{BUNKERD_BUN_ABI_VERSION_MIN}+) for `runtime = bunkerd`.\n\
                     Set `SPOCK_BUNKERD_LIB=/path/to/{}` or install it into `~/.spock/lib/`.\n\
                     Tried:\n  - {}",
                        dylib_filename(),
                        dylib_filename(),
                        errors.join("\n  - ")
                    ))
                }
            }
        }
    }

    #[cfg(unix)]
    fn load_unix(path: &Path) -> Result<Self, String> {
        use std::ffi::CString;

        let c_path = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| "library path contains interior NUL byte".to_owned())?;

        // RTLD_NOW | RTLD_LOCAL | RTLD_NODELETE (never unload JSC/Bun threads on drop)
        let flags = libc::RTLD_NOW | libc::RTLD_LOCAL;
        let handle = unsafe { libc::dlopen(c_path.as_ptr(), flags) };
        if handle.is_null() {
            let err = unsafe {
                let p = libc::dlerror();
                if p.is_null() {
                    "dlopen returned null".to_owned()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            return Err(err);
        }

        unsafe fn load_sym<T>(handle: *mut c_void, name: &str) -> Result<T, String> {
            let c_name = CString::new(name).expect("valid symbol");
            let ptr = unsafe { libc::dlsym(handle, c_name.as_ptr()) };
            if ptr.is_null() {
                return Err(format!("missing symbol `{name}`"));
            }
            Ok(unsafe { std::mem::transmute_copy(&ptr) })
        }

        let abi_fn: AbiVersionFn = unsafe { load_sym(handle, "bunkerd_bun_abi_version")? };
        let abi = unsafe { abi_fn() };
        if abi < BUNKERD_BUN_ABI_VERSION_MIN {
            return Err(format!(
                "ABI version mismatch: found v{abi}, require v{BUNKERD_BUN_ABI_VERSION_MIN}+"
            ));
        }

        let init_fn: InitFn = unsafe { load_sym(handle, "bunkerd_bun_init")? };
        let version_fn: VersionFn = unsafe { load_sym(handle, "bunkerd_bun_version")? };
        let set_harness_fn: Option<SetHarnessFn> =
            unsafe { load_sym(handle, "bunkerd_bun_set_harness").ok() };
        let world_create: DstWorldCreateFn =
            unsafe { load_sym(handle, "bunkerd_bun_dst_world_create")? };
        let world_reset: DstWorldResetFn =
            unsafe { load_sym(handle, "bunkerd_bun_dst_world_reset")? };
        let world_run: DstWorldRunFn = unsafe { load_sym(handle, "bunkerd_bun_dst_world_run")? };
        let world_ctl: DstWorldCtlFn = unsafe { load_sym(handle, "bunkerd_bun_dst_world_ctl")? };
        let world_destroy: DstWorldDestroyFn =
            unsafe { load_sym(handle, "bunkerd_bun_dst_world_destroy")? };
        let free_slice: DstFreeSliceFn = unsafe { load_sym(handle, "bunkerd_bun_dst_free_slice")? };

        let rc = unsafe { init_fn() };
        if rc != 0 {
            return Err(format!("bunkerd_bun_init() failed with status {rc}"));
        }

        let version = unsafe {
            let vp = version_fn();
            if vp.is_null() {
                "unknown".to_owned()
            } else {
                CStr::from_ptr(vp).to_string_lossy().into_owned()
            }
        };

        Ok(Self {
            path: path.to_path_buf(),
            abi_version: abi,
            version,
            set_harness_fn,
            world_create,
            world_reset,
            world_run,
            world_ctl,
            world_destroy,
            free_slice,
        })
    }

    #[cfg(not(unix))]
    fn load_unix(_path: &Path) -> Result<Self, String> {
        Err("in-process `libbunkerd_bun` loading is currently supported on macOS and Linux".into())
    }

    fn take_owned_slice(&self, slice: BunkerdSlice) -> String {
        if slice.ptr.is_null() || slice.len == 0 {
            return String::new();
        }
        let text = unsafe { String::from_utf8_lossy(slice.as_bytes()).into_owned() };
        unsafe { (self.free_slice)(slice) };
        text
    }
}

#[cfg(not(spock_bunkerd_static))]
fn dylib_filename() -> &'static str {
    if cfg!(target_os = "macos") { "libbunkerd_bun.dylib" } else { "libbunkerd_bun.so" }
}

#[cfg(not(spock_bunkerd_static))]
fn candidate_library_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let lib = dylib_filename();

    for env_key in ["SPOCK_BUNKERD_LIB", "BUNKERD_BUN_LIB"] {
        if let Ok(p) = std::env::var(env_key)
            && !p.is_empty()
        {
            out.push(PathBuf::from(p));
        }
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        out.push(dir.join(lib));
        out.push(dir.join("../lib").join(lib));
    }

    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(home);
        out.push(h.join(".spock/lib").join(lib));
        out.push(h.join(".cache/spock/lib").join(lib));
        out.push(
            h.join("Developer/github.com/leostera/bunkerd/main/third_party/bun-engine/lib")
                .join(lib),
        );
        out.push(
            h.join(
                "Developer/github.com/leostera/bunkerd/feat-bun-engine/third_party/bun-engine/lib",
            )
            .join(lib),
        );
    }

    out
}

// ---------------------------------------------------------------------------
// Safe RAII `BunkerdWorld`
// ---------------------------------------------------------------------------

struct TraceSink {
    lines: Mutex<Vec<String>>,
}

unsafe extern "C" fn trace_trampoline(ctx: *mut c_void, json_line: BunkerdSlice) {
    if ctx.is_null() || json_line.ptr.is_null() || json_line.len == 0 {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let sink = unsafe { &*(ctx as *const TraceSink) };
        let line = unsafe { String::from_utf8_lossy(json_line.as_bytes()) };
        let trimmed = line.trim();
        if !trimmed.is_empty()
            && let Ok(mut guard) = sink.lines.lock()
        {
            guard.push(trimmed.to_owned());
        }
    });
}

/// Owned, Rust-friendly specification of a single Worker in a DST world.
#[derive(Clone, Debug)]
pub struct WorkerDef {
    pub service_name: String,
    pub compatibility_date: String,
    pub compatibility_flags: Vec<String>,
    pub modules: Vec<ModuleDef>,
    pub bindings: Vec<BindingDef>,
}

#[derive(Clone, Debug)]
pub struct ModuleDef {
    pub kind: BunkerdModuleKind,
    pub name: String,
    pub content: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct BindingDef {
    pub kind: BunkerdBindingKind,
    pub name: String,
    pub value: String,
    pub channel_index: u32,
}

/// Owned specification of an entire in-process `bunkerd` DST world.
#[derive(Clone, Debug)]
pub struct WorldSpec {
    pub workers: Vec<WorkerDef>,
    pub driver_service_name: String,
    pub app_service_name: String,
    pub entry_export: String,
    pub vm_slot: u32,
}

/// Live in-process `BunkerdDstWorld` pinned to one `JSC::VM` thread slot.
pub struct BunkerdWorld<'lib> {
    lib: &'lib BunkerdLib,
    raw: *mut BunkerdDstWorld,
    trace_sink: *mut TraceSink,
}

impl<'lib> BunkerdWorld<'lib> {
    pub fn create(
        lib: &'lib BunkerdLib,
        spec: &WorldSpec,
        seed: u64,
        steps: u64,
        faults_json: &str,
    ) -> Result<Self, String> {
        // Keep all backing Vecs alive for the duration of `bunkerd_bun_dst_world_create`.
        let mut c_flags_per_worker: Vec<Vec<BunkerdSlice>> = Vec::with_capacity(spec.workers.len());
        let mut c_mods_per_worker: Vec<Vec<BunkerdModuleSpec>> =
            Vec::with_capacity(spec.workers.len());
        let mut c_binds_per_worker: Vec<Vec<BunkerdBindingSpec>> =
            Vec::with_capacity(spec.workers.len());

        for w in &spec.workers {
            c_flags_per_worker
                .push(w.compatibility_flags.iter().map(|s| BunkerdSlice::from_utf8(s)).collect());
            c_mods_per_worker.push(
                w.modules
                    .iter()
                    .map(|m| BunkerdModuleSpec {
                        kind: m.kind,
                        name: BunkerdSlice::from_utf8(&m.name),
                        content: BunkerdSlice::from_bytes(&m.content),
                    })
                    .collect(),
            );
            c_binds_per_worker.push(
                w.bindings
                    .iter()
                    .map(|b| BunkerdBindingSpec {
                        kind: b.kind,
                        name: BunkerdSlice::from_utf8(&b.name),
                        value: BunkerdSlice::from_utf8(&b.value),
                        channel_index: b.channel_index,
                    })
                    .collect(),
            );
        }

        let c_workers: Vec<BunkerdWorkerConfig> = spec
            .workers
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let flags = &c_flags_per_worker[i];
                let mods = &c_mods_per_worker[i];
                let binds = &c_binds_per_worker[i];
                BunkerdWorkerConfig {
                    service_name: BunkerdSlice::from_utf8(&w.service_name),
                    compatibility_date: BunkerdSlice::from_utf8(&w.compatibility_date),
                    compatibility_flags: if flags.is_empty() {
                        ptr::null()
                    } else {
                        flags.as_ptr()
                    },
                    compatibility_flags_len: flags.len(),
                    modules: if mods.is_empty() { ptr::null() } else { mods.as_ptr() },
                    modules_len: mods.len(),
                    bindings: if binds.is_empty() { ptr::null() } else { binds.as_ptr() },
                    bindings_len: binds.len(),
                    global_outbound_channel: 0,
                    has_global_outbound: false,
                }
            })
            .collect();

        let sink_ptr = Box::into_raw(Box::new(TraceSink { lines: Mutex::new(Vec::new()) }));

        let cfg = BunkerdDstWorldConfig {
            seed,
            steps,
            faults_json: BunkerdSlice::from_utf8(faults_json),
            vm_slot: spec.vm_slot,
            workers: if c_workers.is_empty() { ptr::null() } else { c_workers.as_ptr() },
            workers_len: c_workers.len(),
            driver_service_name: BunkerdSlice::from_utf8(&spec.driver_service_name),
            app_service_name: BunkerdSlice::from_utf8(&spec.app_service_name),
            trace_cb: Some(trace_trampoline),
            trace_ctx: sink_ptr as *mut c_void,
        };

        let mut err_slice = BunkerdSlice::empty();
        let raw = unsafe { (lib.world_create)(&cfg, &mut err_slice) };
        if raw.is_null() {
            let msg = lib.take_owned_slice(err_slice);
            // Safe: world was never created, so `trace_cb` cannot be called.
            unsafe { drop(Box::from_raw(sink_ptr)) };
            return Err(if msg.is_empty() {
                "bunkerd_bun_dst_world_create returned null".to_owned()
            } else {
                msg
            });
        }
        if !err_slice.ptr.is_null() {
            let _ = lib.take_owned_slice(err_slice);
        }

        Ok(Self { lib, raw, trace_sink: sink_ptr })
    }

    /// Warm realm reset (~0.5–1 ms) on the same `JSC::VM` thread.
    pub fn reset(&mut self, seed: u64, steps: u64, faults_json: &str) -> Result<(), String> {
        self.clear_trace();
        let mut err_slice = BunkerdSlice::empty();
        let rc = unsafe {
            (self.lib.world_reset)(
                self.raw,
                seed,
                steps,
                BunkerdSlice::from_utf8(faults_json),
                &mut err_slice,
            )
        };
        let err_msg = self.lib.take_owned_slice(err_slice);
        if rc != 0 {
            return Err(if err_msg.is_empty() {
                format!("bunkerd_bun_dst_world_reset failed with status {rc}")
            } else {
                err_msg
            });
        }
        Ok(())
    }

    /// Run the driver worker and return the collected Spock JSONL trace.
    pub fn run(&mut self, entry_export: &str) -> Result<String, String> {
        self.clear_trace();
        let mut err_slice = BunkerdSlice::empty();
        let rc = unsafe {
            (self.lib.world_run)(self.raw, BunkerdSlice::from_utf8(entry_export), &mut err_slice)
        };
        let err_msg = self.lib.take_owned_slice(err_slice);
        if rc != 0 {
            return Err(if err_msg.is_empty() {
                format!("bunkerd_bun_dst_world_run failed with status {rc}")
            } else {
                err_msg
            });
        }
        Ok(self.drain_trace_ndjson())
    }

    /// Invoke any `spock_ctl` JSON RPC op directly from Rust.
    pub fn ctl(&mut self, req_json: &str) -> String {
        let reply = unsafe { (self.lib.world_ctl)(self.raw, BunkerdSlice::from_utf8(req_json)) };
        self.lib.take_owned_slice(reply)
    }

    fn clear_trace(&self) {
        let sink = unsafe { &*self.trace_sink };
        if let Ok(mut guard) = sink.lines.lock() {
            guard.clear();
        }
    }

    fn drain_trace_ndjson(&self) -> String {
        let sink = unsafe { &*self.trace_sink };
        let lines = match sink.lines.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(_) => Vec::new(),
        };
        let mut out = String::new();
        for line in lines {
            if !line.starts_with('{') {
                continue;
            }
            out.push_str(&line);
            out.push('\n');
        }
        out
    }
}

impl Drop for BunkerdWorld<'_> {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { (self.lib.world_destroy)(self.raw) };
            self.raw = ptr::null_mut();
        }
        if !self.trace_sink.is_null() {
            unsafe { drop(Box::from_raw(self.trace_sink)) };
            self.trace_sink = ptr::null_mut();
        }
    }
}

// ---------------------------------------------------------------------------
// Manifest & File-Based World Loader (single-file, app+driver, or JSON graph)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ManifestJson {
    #[serde(default)]
    compatibility_date: Option<String>,
    #[serde(default)]
    driver_service: Option<String>,
    #[serde(default)]
    app_service: Option<String>,
    #[serde(default)]
    entry_export: Option<String>,
    workers: Vec<ManifestWorkerJson>,
}

#[derive(Deserialize)]
struct ManifestWorkerJson {
    name: String,
    #[serde(default)]
    compatibility_date: Option<String>,
    #[serde(default)]
    compatibility_flags: Vec<String>,
    modules: Vec<ManifestModuleJson>,
    #[serde(default)]
    bindings: Vec<ManifestBindingJson>,
}

#[derive(Deserialize)]
struct ManifestModuleJson {
    #[serde(default)]
    name: Option<String>,
    path: String,
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Deserialize)]
struct ManifestBindingJson {
    kind: String,
    name: String,
    value: String,
    #[serde(default)]
    channel_index: u32,
}

const DEFAULT_COMPAT_DATE: &str = "2026-01-01";

fn infer_module_kind(path: &Path, explicit: Option<&str>) -> Result<BunkerdModuleKind, String> {
    if let Some(k) = explicit {
        return match k.to_ascii_lowercase().as_str() {
            "es" | "esm" | "module" | "js" | "ts" => Ok(BunkerdModuleKind::Es),
            "cjs" | "commonjs" => Ok(BunkerdModuleKind::CommonJs),
            "text" | "txt" => Ok(BunkerdModuleKind::Text),
            "data" | "bin" => Ok(BunkerdModuleKind::Data),
            "json" => Ok(BunkerdModuleKind::Json),
            "wasm" => Ok(BunkerdModuleKind::Wasm),
            "sw" | "service_worker" | "service-worker" => Ok(BunkerdModuleKind::ServiceWorker),
            other => Err(format!("unknown bunkerd module kind `{other}`")),
        };
    }
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "cjs" => Ok(BunkerdModuleKind::CommonJs),
        "json" => Ok(BunkerdModuleKind::Json),
        "txt" | "md" | "sql" => Ok(BunkerdModuleKind::Text),
        "wasm" => Ok(BunkerdModuleKind::Wasm),
        _ => Ok(BunkerdModuleKind::Es),
    }
}

fn parse_binding_kind(s: &str) -> Result<BunkerdBindingKind, String> {
    match s.to_ascii_lowercase().as_str() {
        "text" => Ok(BunkerdBindingKind::Text),
        "json" => Ok(BunkerdBindingKind::Json),
        "data" => Ok(BunkerdBindingKind::Data),
        "service" => Ok(BunkerdBindingKind::Service),
        "do" | "durable_object" | "durable_object_namespace" => {
            Ok(BunkerdBindingKind::DurableObjectNamespace)
        }
        "kv" | "kv_namespace" => Ok(BunkerdBindingKind::KvNamespace),
        "r2" | "r2_bucket" | "bucket" => Ok(BunkerdBindingKind::R2Bucket),
        "queue" => Ok(BunkerdBindingKind::Queue),
        "env" | "from_environment" => Ok(BunkerdBindingKind::FromEnvironment),
        "wrapped" => Ok(BunkerdBindingKind::Wrapped),
        "ephemeral_actor" | "ephemeral_actor_namespace" => {
            Ok(BunkerdBindingKind::EphemeralActorNamespace)
        }
        other => Err(format!("unknown bunkerd binding kind `{other}`")),
    }
}

fn load_single_module(path: &Path) -> Result<ModuleDef, String> {
    let content = fs::read(path)
        .map_err(|e| format!("failed reading bunkerd module `{}`: {e}", path.display()))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid module filename `{}`", path.display()))?
        .to_owned();
    let kind = infer_module_kind(path, None)?;
    Ok(ModuleDef { kind, name, content })
}

/// Build a [`WorldSpec`] from a `spock test` (`runtime = bunkerd`) entry and optional `driver`.
///
/// Supports three layouts:
/// 1. `entry = "bunkerd.json"` (multi-Worker / DO / KV / R2 manifest, optional `driver` override)
/// 2. `entry = "src/worker.ts"` + `driver = "dst/driver.ts"` (2-Worker app + driver graph)
/// 3. `entry = "dst/sim.ts"` (standalone single-Worker JS/TS DST harness)
pub fn load_world_spec(
    project_dir: &Path,
    entry: &str,
    driver: Option<&str>,
) -> Result<WorldSpec, String> {
    let entry_path = resolve_rel(project_dir, entry);

    if entry_path.extension().and_then(|e| e.to_str()) == Some("json") {
        let raw = fs::read_to_string(&entry_path).map_err(|e| {
            format!("failed reading bunkerd manifest `{}`: {e}", entry_path.display())
        })?;
        let manifest: ManifestJson = serde_json::from_str(&raw)
            .map_err(|e| format!("invalid bunkerd manifest `{}`: {e}", entry_path.display()))?;
        let base_dir = entry_path.parent().unwrap_or(project_dir);
        let default_compat =
            manifest.compatibility_date.as_deref().unwrap_or(DEFAULT_COMPAT_DATE).to_owned();

        let mut workers =
            Vec::with_capacity(manifest.workers.len() + usize::from(driver.is_some()));
        for w in manifest.workers {
            let mut mods = Vec::with_capacity(w.modules.len());
            for m in w.modules {
                let mp = resolve_rel(base_dir, &m.path);
                let content = fs::read(&mp).map_err(|e| {
                    format!("failed reading module `{}` for worker `{}`: {e}", mp.display(), w.name)
                })?;
                let kind = infer_module_kind(&mp, m.kind.as_deref())?;
                let name = m.name.unwrap_or_else(|| {
                    mp.file_name().and_then(|n| n.to_str()).unwrap_or("index.js").to_owned()
                });
                mods.push(ModuleDef { kind, name, content });
            }
            let mut binds = Vec::with_capacity(w.bindings.len());
            for b in w.bindings {
                binds.push(BindingDef {
                    kind: parse_binding_kind(&b.kind)?,
                    name: b.name,
                    value: b.value,
                    channel_index: b.channel_index,
                });
            }
            workers.push(WorkerDef {
                service_name: w.name,
                compatibility_date: w.compatibility_date.unwrap_or_else(|| default_compat.clone()),
                compatibility_flags: w.compatibility_flags,
                modules: mods,
                bindings: binds,
            });
        }

        let mut driver_service_name = manifest.driver_service.unwrap_or_default();
        let app_service_name = manifest.app_service.unwrap_or_default();

        if let Some(drv) = driver {
            let drv_path = resolve_rel(project_dir, drv);
            let drv_mod = load_single_module(&drv_path)?;
            let target_app = if !app_service_name.is_empty() {
                app_service_name.clone()
            } else {
                workers.first().map(|w| w.service_name.clone()).unwrap_or_default()
            };
            let mut bindings = Vec::new();
            if !target_app.is_empty() {
                bindings.push(BindingDef {
                    kind: BunkerdBindingKind::Service,
                    name: "APP".to_owned(),
                    value: target_app,
                    channel_index: 0,
                });
            }
            driver_service_name = "__spock_driver".to_owned();
            workers.push(WorkerDef {
                service_name: driver_service_name.clone(),
                compatibility_date: default_compat,
                compatibility_flags: Vec::new(),
                modules: vec![drv_mod],
                bindings,
            });
        }

        if workers.is_empty() {
            return Err(format!(
                "bunkerd manifest `{}` defines zero workers",
                entry_path.display()
            ));
        }

        return Ok(WorldSpec {
            workers,
            driver_service_name,
            app_service_name,
            entry_export: manifest.entry_export.unwrap_or_default(),
            vm_slot: BUNKERD_DST_VM_SLOT_AUTO,
        });
    }

    if let Some(drv) = driver {
        let app_mod = load_single_module(&entry_path)?;
        let drv_path = resolve_rel(project_dir, drv);
        let drv_mod = load_single_module(&drv_path)?;
        return Ok(WorldSpec {
            workers: vec![
                WorkerDef {
                    service_name: "app".to_owned(),
                    compatibility_date: DEFAULT_COMPAT_DATE.to_owned(),
                    compatibility_flags: Vec::new(),
                    modules: vec![app_mod],
                    bindings: Vec::new(),
                },
                WorkerDef {
                    service_name: "driver".to_owned(),
                    compatibility_date: DEFAULT_COMPAT_DATE.to_owned(),
                    compatibility_flags: Vec::new(),
                    modules: vec![drv_mod],
                    bindings: vec![BindingDef {
                        kind: BunkerdBindingKind::Service,
                        name: "APP".to_owned(),
                        value: "app".to_owned(),
                        channel_index: 0,
                    }],
                },
            ],
            driver_service_name: "driver".to_owned(),
            app_service_name: "app".to_owned(),
            entry_export: String::new(),
            vm_slot: BUNKERD_DST_VM_SLOT_AUTO,
        });
    }

    let drv_mod = load_single_module(&entry_path)?;
    Ok(WorldSpec {
        workers: vec![WorkerDef {
            service_name: "driver".to_owned(),
            compatibility_date: DEFAULT_COMPAT_DATE.to_owned(),
            compatibility_flags: Vec::new(),
            modules: vec![drv_mod],
            bindings: Vec::new(),
        }],
        driver_service_name: "driver".to_owned(),
        app_service_name: String::new(),
        entry_export: String::new(),
        vm_slot: BUNKERD_DST_VM_SLOT_AUTO,
    })
}

fn resolve_rel(base: &Path, path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() { p.to_path_buf() } else { base.join(p) }
}

// ---------------------------------------------------------------------------
// Warm Multi-Seed Runner for `spock test` (`runtime = bunkerd`)
// ---------------------------------------------------------------------------

/// Runs a sequence of deterministic seeds on one warm in-process `BunkerdWorld`,
/// reusing `JSC::CodeCache` across seeds (~0.5–1 ms per warm realm reset).
pub struct BunkerdSeedRunner {
    spec: WorldSpec,
    world: Option<BunkerdWorld<'static>>,
}

impl BunkerdSeedRunner {
    pub fn new(project_dir: &Path, entry: &str, driver: Option<&str>) -> Result<Self, String> {
        let spec = load_world_spec(project_dir, entry, driver)?;
        // Eagerly check library availability so missing-dylib errors report clearly before seed 0.
        let _ = BunkerdLib::global()?;
        Ok(Self { spec, world: None })
    }

    pub fn run_seed(
        &mut self,
        seed: u64,
        steps: u64,
        faults: &BTreeMap<&'static str, u8>,
    ) -> Result<String, String> {
        let faults_json = serde_json::to_string(faults).unwrap_or_else(|_| "{}".to_owned());
        let lib = BunkerdLib::global()?;
        match self.world.as_mut() {
            None => {
                let mut w = BunkerdWorld::create(lib, &self.spec, seed, steps, &faults_json)?;
                let trace = w.run(&self.spec.entry_export)?;
                self.world = Some(w);
                Ok(trace)
            }
            Some(w) => {
                w.reset(seed, steps, &faults_json)?;
                w.run(&self.spec.entry_export)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, size_of};

    #[test]
    fn abi_v4_struct_layouts_match_c() {
        // Basic sanity checks against C ABI on 64-bit platforms.
        assert_eq!(size_of::<BunkerdSlice>(), 2 * size_of::<usize>());
        assert_eq!(align_of::<BunkerdSlice>(), align_of::<usize>());
        assert_eq!(size_of::<BunkerdModuleKind>(), size_of::<u32>());
        assert_eq!(size_of::<BunkerdBindingKind>(), size_of::<u32>());
        assert!(size_of::<BunkerdDstWorldConfig>() >= 10 * size_of::<usize>());
    }

    #[test]
    fn load_world_spec_single_file_and_app_driver_and_manifest() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("sim.ts"), "export default { run() {} }").unwrap();
        fs::write(
            dir.path().join("worker.ts"),
            "export default { fetch() { return new Response('ok'); } }",
        )
        .unwrap();
        fs::write(
            dir.path().join("driver.ts"),
            "export default { async run(app) { await app.fetch('http://app/'); } }",
        )
        .unwrap();

        // 1. Single-file driver
        let s1 = load_world_spec(dir.path(), "sim.ts", None).expect("single");
        assert_eq!(s1.workers.len(), 1);
        assert_eq!(s1.driver_service_name, "driver");
        assert!(s1.app_service_name.is_empty());

        // 2. App + Driver
        let s2 = load_world_spec(dir.path(), "worker.ts", Some("driver.ts")).expect("app+driver");
        assert_eq!(s2.workers.len(), 2);
        assert_eq!(s2.app_service_name, "app");
        assert_eq!(s2.driver_service_name, "driver");
        assert_eq!(s2.workers[1].bindings.len(), 1);
        assert_eq!(s2.workers[1].bindings[0].kind, BunkerdBindingKind::Service);
        assert_eq!(s2.workers[1].bindings[0].value, "app");

        // 3. Multi-Worker JSON manifest with DO + KV + R2 bindings
        let manifest = r#"{
          "app_service": "api",
          "driver_service": "sim",
          "workers": [
            {
              "name": "api",
              "modules": [{ "path": "worker.ts" }],
              "bindings": [
                { "kind": "durable_object", "name": "SHARDS", "value": "ShardDO" },
                { "kind": "kv", "name": "KV", "value": "meta" },
                { "kind": "r2", "name": "BUCKET", "value": "blobs" }
              ]
            },
            {
              "name": "sim",
              "modules": [{ "path": "driver.ts" }],
              "bindings": [
                { "kind": "service", "name": "APP", "value": "api" }
              ]
            }
          ]
        }"#;
        fs::write(dir.path().join("bunkerd.json"), manifest).unwrap();
        let s3 = load_world_spec(dir.path(), "bunkerd.json", None).expect("manifest");
        assert_eq!(s3.workers.len(), 2);
        assert_eq!(s3.app_service_name, "api");
        assert_eq!(s3.driver_service_name, "sim");
        assert_eq!(s3.workers[0].bindings.len(), 3);
        assert_eq!(s3.workers[0].bindings[0].kind, BunkerdBindingKind::DurableObjectNamespace);
        assert_eq!(s3.workers[0].bindings[1].kind, BunkerdBindingKind::KvNamespace);
        assert_eq!(s3.workers[0].bindings[2].kind, BunkerdBindingKind::R2Bucket);
    }
}
