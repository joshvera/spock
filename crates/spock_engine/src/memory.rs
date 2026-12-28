//! Host memory awareness and OOM protection for `spock_engine`, `spock_gpu`, and `spockd`.
//!
//! Model checking can allocate gigabytes of seen-state tables, value stores, and GPU buffers.
//! Rather than allowing a check to exhaust host RAM and trigger OS OOM-killing or desktop
//! freezes, [`Budget`] tracks both the process's physical footprint and the host's remaining
//! available memory and stops cleanly with [`OUT_OF_MEMORY`].
//!
//! # macOS
//!
//! "Available" is what the kernel can hand out without compressing or swapping any program's
//! memory: free pages, pageable file-backed pages (`external_page_count`) and purgeable ones.
//! It is not free plus inactive: inactive pages are program memory as much as file cache, and
//! the program kind has to go through the compressor or swap first.
//!
//! That figure alone does not stop a growing check. XNU's pageout keeps a minimum of file
//! cache (`vm_page_filecache_min` in `osfmk/vm/vm_pageout.c`, 10/27 of the memory neither
//! wired nor compressed) and compresses program memory to keep it, so the figure can stay well
//! above the reserve while the check pushes the host into the compressor and then swap. So a
//! check also stops:
//!
//! - when the process's footprint, which counts what has been compressed or swapped out, would
//!   pass what it was when the check started by more than was then available, less the reserve;
//! - at critical memory pressure (`kern.memorystatus_vm_pressure_level`);
//! - at warning pressure, once that footprint would pass its start by more than 512 MiB. XNU
//!   raises the warning when the compressor holds about half of the unwired memory, before it
//!   starts to swap the compressor out.
//!
//! The footprint is the whole process's, on purpose: it is the host that is being protected.
//! Checks that run at once (the cases of a suite) each count what the others allocate, and
//! share the 512 MiB, so a small case can be stopped by a large one's growth on a busy Mac.
//! Memory one of them gives back can likewise hide another's growth. A check that starts after
//! another has finished is measured from the footprint that one left.
//!
//! Swap in use is not looked at: macOS leaves pages in swap long after the pressure that put
//! them there has passed.
//!
//! The limits: this is checked between batches of a search's work, not at every allocation, and
//! not at all while a liveness check works on the finished graph. The growth bound counts the
//! whole file cache, so on the way to it the kernel may compress some of other programs' memory.
//! Memory that other programs free after a check starts does not raise that check's bound.

use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_family = "wasm"))]
use std::{sync::Arc, time::Duration};

/// Canonical error message returned when a check stops before exhausting host or configured RAM.
pub const OUT_OF_MEMORY: &str = "Out of available memory";

/// Minimum safety reserve kept free for the host OS (512 MiB).
const MIN_RESERVE_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum default safety reserve kept free for the host OS (4 GiB).
const MAX_RESERVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// How far the process may grow past a check's start while the host reports warning pressure
/// (512 MiB).
const PRESSURE_GRACE_BYTES: u64 = 512 * 1024 * 1024;

/// Process-wide OOM cancellation latch, tripped by a watchdog (e.g. `spockd`) or an engine check.
static OOM_TRIPPED: AtomicBool = AtomicBool::new(false);

/// Returns `true` if the process-wide OOM watchdog latch has been tripped.
#[inline]
pub fn is_oom_tripped() -> bool {
    OOM_TRIPPED.load(Ordering::Relaxed)
}

/// Trips the process-wide OOM cancellation latch so active searches exit immediately.
pub fn trip_oom() {
    OOM_TRIPPED.store(true, Ordering::Release);
}

/// Clears the process-wide OOM cancellation latch before starting a new check.
pub fn reset_oom() {
    OOM_TRIPPED.store(false, Ordering::Release);
}

/// Instantaneous view of host RAM and this process's physical footprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Total physical RAM installed on the host, in bytes.
    pub total_bytes: u64,
    /// Approximate physical RAM available without swapping, in bytes. On macOS, without
    /// compressing either.
    pub available_bytes: u64,
    /// This process's current physical memory footprint (including shared Metal buffers on macOS).
    pub process_bytes: u64,
    /// The host's memory pressure level.
    pub pressure: Pressure,
}

/// How hard the OS says it is pressed for memory. Only macOS is asked; elsewhere it is
/// [`Pressure::Normal`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    Normal,
    Warning,
    Critical,
}

impl Pressure {
    /// Reads `kern.memorystatus_vm_pressure_level`, whose values are libdispatch's
    /// `DISPATCH_MEMORYPRESSURE_NORMAL` (1), `_WARN` (2) and `_CRITICAL` (4).
    #[cfg(any(target_os = "macos", test))]
    fn from_darwin(level: i32) -> Self {
        match level {
            4 => Self::Critical,
            2 => Self::Warning,
            _ => Self::Normal,
        }
    }
}

/// Page counts from macOS's `vm_statistics64` (`<mach/vm_statistics.h>`).
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Default)]
struct DarwinPages {
    /// `free_count`, which includes the speculative pages.
    free: u64,
    /// `speculative_count`: file read ahead, so it is in `external` too.
    speculative: u64,
    /// `inactive_count`: program and file pages both, so it is not counted. It is here so that a
    /// test can say so.
    #[expect(dead_code, reason = "not counted")]
    inactive: u64,
    /// `external_page_count`: pageable pages backed by a file.
    external: u64,
    /// `purgeable_count`: pages their owner lets the kernel discard.
    purgeable: u64,
}

#[cfg(any(target_os = "macos", test))]
impl DarwinPages {
    /// What can be handed out without compressing or swapping any program's memory.
    fn available_bytes(self, page_size: u64, total_bytes: u64) -> u64 {
        self.free
            .saturating_sub(self.speculative)
            .saturating_add(self.external)
            .saturating_add(self.purgeable)
            .saturating_mul(page_size)
            .min(total_bytes)
    }
}

// A host reserve needs a fresh availability sample but no process footprint.
// Keep these separate so a host-only check never returns an incomplete Snapshot.
struct HostMemory {
    total_bytes: u64,
    available_bytes: u64,
    pressure: Pressure,
}

impl Snapshot {
    /// Samples the host's current memory state, or `None` on unsupported platforms.
    pub fn current() -> Option<Self> {
        let HostMemory { total_bytes, available_bytes, pressure } = platform::host_memory()?;
        Some(Self {
            total_bytes,
            available_bytes,
            process_bytes: platform::process_bytes(),
            pressure,
        })
    }
}

/// Default amount of host RAM kept available as a safety floor (10% of total RAM, clamped to
/// 512 MiB ..= 4 GiB).
pub fn default_min_free_bytes(total_bytes: u64) -> u64 {
    if total_bytes == 0 {
        return 0;
    }
    let tenth = total_bytes / 10;
    // Never demand a reserve larger than half the machine's RAM on tiny containers.
    let cap = (total_bytes / 2).min(MAX_RESERVE_BYTES);
    tenth.clamp(MIN_RESERVE_BYTES.min(cap), cap)
}

/// Parses a human-readable memory limit such as `"16G"`, `"4096M"`, `"512MiB"`, `"1073741824"`,
/// or a percentage of host RAM such as `"75%"`.
pub fn parse_size(raw: &str) -> Result<u64, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty memory size".to_owned());
    }
    if let Some(pct_str) = s.strip_suffix('%') {
        let pct: f64 =
            pct_str.trim().parse().map_err(|_| format!("invalid memory percentage `{raw}`"))?;
        if !(1.0..=99.0).contains(&pct) {
            return Err(format!("memory percentage `{raw}` must be between 1% and 99%"));
        }
        let total = platform::host_memory()
            .map(|sn| sn.total_bytes)
            .ok_or_else(|| "cannot resolve percentage memory limit on this platform".to_owned())?;
        return Ok(((total as f64) * (pct / 100.0)) as u64);
    }

    let split = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
    let (num_part, unit_part) = s.split_at(split);
    let value: f64 = num_part.parse().map_err(|_| format!("invalid memory size `{raw}`"))?;
    if !value.is_finite() || value <= 0.0 {
        return Err(format!("memory size `{raw}` must be positive"));
    }
    let mult: u64 = match unit_part.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        "t" | "tb" | "tib" => 1024 * 1024 * 1024 * 1024,
        other => return Err(format!("unknown memory unit `{other}` in `{raw}`")),
    };
    let bytes = value * (mult as f64);
    if !bytes.is_finite() || bytes >= (u64::MAX as f64) {
        return Err(format!("memory size `{raw}` overflows u64"));
    }
    Ok(bytes as u64)
}

/// Reads `$SPOCK_MAX_MEMORY` if set and valid.
pub fn env_max_memory() -> Option<u64> {
    #[cfg(target_family = "wasm")]
    {
        None
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let raw = std::env::var("SPOCK_MAX_MEMORY").ok()?;
        parse_size(&raw).ok()
    }
}

/// Effective memory ceiling for one model check or daemon instance.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    /// Explicit per-process physical footprint ceiling (bytes), if configured.
    pub max_bytes: Option<u64>,
    /// Minimum available host RAM to keep free (bytes).
    pub min_free_bytes: u64,
    /// The host and this process when the budget was made, on macOS: what the check's growth
    /// is measured against.
    start: Option<Start>,
}

/// What a [`Budget`] remembers of the moment it was made.
#[derive(Clone, Copy, Debug)]
struct Start {
    available_bytes: u64,
    process_bytes: u64,
}

impl Budget {
    /// Builds a budget combining an explicit ceiling (or `$SPOCK_MAX_MEMORY`) with the host's
    /// automatic safety reserve.
    pub fn from_max(max_bytes: Option<u64>) -> Self {
        let max_bytes = max_bytes.or_else(env_max_memory);
        // Only macOS needs to measure growth: its figure for available memory holds up while the
        // kernel compresses other programs to make room.
        if cfg!(target_os = "macos") {
            Self::starting_at(max_bytes, Snapshot::current())
        } else {
            let min_free_bytes =
                platform::host_memory().map(|s| default_min_free_bytes(s.total_bytes)).unwrap_or(0);
            Self { max_bytes, min_free_bytes, start: None }
        }
    }

    /// The budget of a check that starts when the host looks like `start`.
    fn starting_at(max_bytes: Option<u64>, start: Option<Snapshot>) -> Self {
        let min_free_bytes = start.map(|s| default_min_free_bytes(s.total_bytes)).unwrap_or(0);
        let start = start
            .map(|s| Start { available_bytes: s.available_bytes, process_bytes: s.process_bytes });
        Self { max_bytes, min_free_bytes, start }
    }

    /// The same budget, blind to how much this process has grown.
    #[cfg(any(not(target_family = "wasm"), test))]
    fn without_start(self) -> Self {
        Self { start: None, ..self }
    }

    /// Checks whether the current process footprint plus a planned allocation of `pending_bytes`
    /// stays safely within both the configured ceiling and the host's available RAM reserve.
    ///
    /// Returns `Err(OUT_OF_MEMORY)` if proceeding would risk OOMing the host.
    pub fn check(&self, pending_bytes: u64) -> Result<(), &'static str> {
        if is_oom_tripped() {
            return Err(OUT_OF_MEMORY);
        }
        let Some(host) = platform::host_memory() else {
            if let Some(max) = self.max_bytes
                && pending_bytes > max
            {
                return Err(OUT_OF_MEMORY);
            }
            return Ok(());
        };
        let process_bytes = if self.max_bytes.is_some() || self.start.is_some() {
            platform::process_bytes()
        } else {
            0
        };
        let snap = Snapshot {
            total_bytes: host.total_bytes,
            available_bytes: host.available_bytes,
            process_bytes,
            pressure: host.pressure,
        };
        self.judge(&snap, pending_bytes)
    }

    /// Re-read both proc files at offset zero on each poll. Keep the
    /// open handles only for the duration of one synchronous search.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(crate) fn sampler(&self) -> impl Fn() -> Result<(), &'static str> + '_ {
        let files = platform::Files::open();
        move || {
            if is_oom_tripped() {
                return Err(OUT_OF_MEMORY);
            }
            match files.as_ref().and_then(platform::Files::sample) {
                Some(snap) => self.judge(&snap, 0),
                None => self.check(0),
            }
        }
    }

    /// What [`Budget::check`] decides when the host looks like `snap`.
    fn judge(&self, snap: &Snapshot, pending_bytes: u64) -> Result<(), &'static str> {
        if let Some(max) = self.max_bytes
            && snap.process_bytes.saturating_add(pending_bytes) > max
        {
            return Err(OUT_OF_MEMORY);
        }
        // Needs no first sample, so it holds even when that probe failed and left no reserve.
        if snap.pressure == Pressure::Critical {
            return Err(OUT_OF_MEMORY);
        }
        if self.min_free_bytes > 0 {
            if pending_bytes > snap.total_bytes.saturating_sub(self.min_free_bytes) {
                return Err(OUT_OF_MEMORY);
            }
            if snap.available_bytes < self.min_free_bytes.saturating_add(pending_bytes) {
                return Err(OUT_OF_MEMORY);
            }
            if let Some(start) = self.start {
                // How far past its start the process would be: what it has given back since
                // makes room for what it asks now.
                let growth = snap
                    .process_bytes
                    .saturating_add(pending_bytes)
                    .saturating_sub(start.process_bytes);
                if growth > start.available_bytes.saturating_sub(self.min_free_bytes) {
                    return Err(OUT_OF_MEMORY);
                }
                if snap.pressure == Pressure::Warning && growth > PRESSURE_GRACE_BYTES {
                    return Err(OUT_OF_MEMORY);
                }
            }
        }
        Ok(())
    }

    /// Checks only whether the host itself is currently out of available memory (ignoring this
    /// process's footprint, useful when supervising external child processes in `spockd` mesh).
    pub fn check_host_available(&self) -> Result<(), &'static str> {
        let Some(host) = platform::host_memory() else {
            return Ok(());
        };
        self.judge_host(&Snapshot {
            total_bytes: host.total_bytes,
            available_bytes: host.available_bytes,
            process_bytes: 0,
            pressure: host.pressure,
        })
    }

    /// What [`Budget::check_host_available`] decides when the host looks like `snap`.
    fn judge_host(&self, snap: &Snapshot) -> Result<(), &'static str> {
        if snap.pressure == Pressure::Critical
            || (self.min_free_bytes > 0 && snap.available_bytes < self.min_free_bytes)
        {
            return Err(OUT_OF_MEMORY);
        }
        Ok(())
    }
}

/// Spawns a lightweight background watchdog thread that polls host memory every `interval` and
/// trips [`trip_oom`] if `budget.check(0)` fails. Stops automatically when `stop` is set.
#[cfg(not(target_family = "wasm"))]
pub fn spawn_watchdog(
    budget: Budget,
    interval: Duration,
    stop: Arc<AtomicBool>,
) -> Option<std::thread::JoinHandle<()>> {
    // The watchdog outlives any one check, so growth since it started means nothing.
    let budget = budget.without_start();
    std::thread::Builder::new()
        .name("spock-mem-watchdog".into())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if budget.check(0).is_err() {
                    trip_oom();
                }
                std::thread::sleep(interval);
            }
        })
        .ok()
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{DarwinPages, HostMemory, Pressure};
    use std::{
        ffi::{CStr, c_void},
        sync::OnceLock,
    };

    unsafe extern "C" {
        fn host_page_size(host: u32, page_size: *mut usize) -> i32;
    }

    /// Reads a fixed-size sysctl value, or `None` if the kernel does not give all of it.
    fn sysctl<T: Copy + Default>(name: &CStr) -> Option<T> {
        let mut value = T::default();
        let mut len = std::mem::size_of::<T>();
        // SAFETY: `value` is `len` writable bytes, and `T` is only used with integers.
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&raw mut value).cast::<c_void>(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        (rc == 0 && len == std::mem::size_of::<T>()).then_some(value)
    }

    // The RAM and page sizes are fixed for this host. Retry on a failed probe.
    fn sizes(host: libc::mach_port_t) -> Option<(u64, usize)> {
        static SIZES: OnceLock<(u64, usize)> = OnceLock::new();
        if let Some(&sizes) = SIZES.get() {
            return Some(sizes);
        }
        let total_bytes = sysctl::<u64>(c"hw.memsize").filter(|&bytes| bytes > 0)?;
        let mut page_size: usize = 0;
        // SAFETY: `page_size` is writable.
        if unsafe { host_page_size(host, &mut page_size) } != 0 || page_size == 0 {
            return None;
        }
        Some(*SIZES.get_or_init(|| (total_bytes, page_size)))
    }

    pub(super) fn host_memory() -> Option<HostMemory> {
        // Each mach_host_self call acquires a send right. Keep one for the process
        // instead of leaking one per sample, even when workers sample concurrently.
        static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
        #[allow(deprecated)]
        // SAFETY: takes no arguments.
        let host = *HOST.get_or_init(|| unsafe { libc::mach_host_self() });
        let (total_bytes, page_size) = sizes(host)?;

        // SAFETY: a struct of integers, for which all zeroes is a value.
        let mut vm: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: `vm` has room for the `count` words the kernel is told of. A kernel with fewer
        // fields fills fewer, and the rest stay zero.
        let rc = unsafe {
            libc::host_statistics64(
                host,
                libc::HOST_VM_INFO64,
                (&raw mut vm).cast::<libc::integer_t>(),
                &mut count,
            )
        };
        if rc != 0 {
            return None;
        }
        let available_bytes = DarwinPages {
            free: vm.free_count.into(),
            speculative: vm.speculative_count.into(),
            inactive: vm.inactive_count.into(),
            external: vm.external_page_count.into(),
            purgeable: vm.purgeable_count.into(),
        }
        .available_bytes(page_size as u64, total_bytes);

        let pressure = sysctl::<i32>(c"kern.memorystatus_vm_pressure_level")
            .map_or(Pressure::Normal, Pressure::from_darwin);

        Some(HostMemory { total_bytes, available_bytes, pressure })
    }

    pub(super) fn process_bytes() -> u64 {
        // SAFETY: a struct of integers, for which all zeroes is a value.
        let mut usage: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        // SAFETY: `usage` is the struct that the `RUSAGE_INFO_V2` flavor fills.
        let rc = unsafe {
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V2,
                (&raw mut usage).cast::<libc::rusage_info_t>(),
            )
        };
        if rc == 0 { usage.ri_phys_footprint } else { 0 }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    #[cfg(target_arch = "x86_64")]
    use super::Snapshot;
    use super::{HostMemory, Pressure};

    unsafe extern "C" {
        fn sysconf(name: i32) -> isize;
    }

    fn page_size() -> u64 {
        // SAFETY: sysconf takes a numeric query, with no pointer arguments.
        unsafe {
            sysconf(30 /* _SC_PAGESIZE */)
        }
        .max(4096) as u64
    }

    fn resident(statm: &str) -> Option<u64> {
        statm.split_whitespace().nth(1)?.parse::<u64>().ok()
    }

    pub(super) fn host_memory() -> Option<HostMemory> {
        // procfs reports a zero file length. Buffer the header in one read instead
        // of growing a string in small reads through the entire file on every poll.
        let file = std::fs::File::open("/proc/meminfo").ok()?;
        parse_meminfo(std::io::BufReader::with_capacity(512, file))
    }

    fn parse_meminfo(mut meminfo: impl std::io::BufRead) -> Option<HostMemory> {
        let mut line = String::with_capacity(64);
        let mut total_kib = None;
        let mut avail_kib = None;
        let mut free_kib = None;
        while meminfo.read_line(&mut line).ok()? != 0 {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total_kib = rest.split_whitespace().next()?.parse::<u64>().ok();
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                avail_kib = rest.split_whitespace().next()?.parse::<u64>().ok();
            } else if let Some(rest) = line.strip_prefix("MemFree:") {
                free_kib = rest.split_whitespace().next()?.parse::<u64>().ok();
            }
            if total_kib.is_some() && avail_kib.is_some() {
                break;
            }
            line.clear();
        }
        let total_bytes = total_kib?.saturating_mul(1024);
        let available_bytes = avail_kib.or(free_kib)?.saturating_mul(1024).min(total_bytes);

        Some(HostMemory { total_bytes, available_bytes, pressure: Pressure::Normal })
    }

    pub(super) fn process_bytes() -> u64 {
        std::fs::read_to_string("/proc/self/statm")
            .ok()
            .and_then(|s| resident(&s))
            .map(|pages| pages.saturating_mul(page_size()))
            .unwrap_or(0)
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) struct Files {
        host: std::fs::File,
        process: std::fs::File,
        size: u64,
    }

    #[cfg(target_arch = "x86_64")]
    impl Files {
        pub(super) fn open() -> Option<Self> {
            Some(Self {
                host: std::fs::File::open("/proc/meminfo").ok()?,
                process: std::fs::File::open("/proc/self/statm").ok()?,
                size: page_size(),
            })
        }
        pub(super) fn sample(&self) -> Option<Snapshot> {
            use std::os::unix::fs::FileExt;
            let mut host = [0; 256];
            let mut statm = [0; 128];
            let n = self.host.read_at(&mut host, 0).ok()?;
            let end = host[..n].iter().rposition(|&b| b == b'\n')?;
            let info = std::str::from_utf8(&host[..end]).ok()?;
            if !info.lines().any(|line| line.starts_with("MemAvailable:")) {
                return None;
            }
            let n = self.process.read_at(&mut statm, 0).ok()?;
            let row = std::str::from_utf8(&statm[..n]).ok()?;
            if !row.ends_with('\n') {
                return None;
            }
            let process_bytes = resident(row)?.saturating_mul(self.size);
            let HostMemory { total_bytes, available_bytes, pressure } =
                parse_meminfo(info.as_bytes())?;
            Some(Snapshot { total_bytes, available_bytes, process_bytes, pressure })
        }
    }

    #[test]
    fn meminfo_prefers_available_and_falls_back_to_free() {
        let input = b"MemFree: 2 kB\nMemTotal: 8 kB\nBuffers: 1 kB\nMemAvailable: 5 kB\n";
        let snap = parse_meminfo(std::io::BufReader::with_capacity(4, &input[..])).unwrap();
        assert_eq!((snap.total_bytes, snap.available_bytes), (8192, 5120));
        let legacy = parse_meminfo(&b"MemTotal: 8 kB\nMemFree: 2 kB"[..]).unwrap();
        assert_eq!(legacy.available_bytes, 2048);
        assert!(parse_meminfo(&b"MemTotal: 8 kB\n"[..]).is_none());
    }

    #[cfg(all(test, target_arch = "x86_64"))]
    #[test]
    fn sampling_rereads_usage_and_declines_incomplete_proc_records() {
        use std::os::unix::fs::FileExt;
        fn record(label: &str, bytes: &[u8]) -> std::fs::File {
            let p =
                std::env::temp_dir().join(format!("spock-usage-{}-{label}", std::process::id()));
            let f = std::fs::OpenOptions::new()
                .create_new(true)
                .read(true)
                .write(true)
                .open(&p)
                .unwrap();
            std::fs::remove_file(p).unwrap();
            f.write_all_at(bytes, 0).unwrap();
            f
        }
        let files = Files {
            host: record("host", b"MemTotal: 100 kB\nMemAvailable: 90 kB\n"),
            process: record("process", b"1 2 3\n"),
            size: 4096,
        };
        let a = files.sample().unwrap();
        assert_eq!(
            (a.total_bytes, a.available_bytes, a.process_bytes),
            (100 * 1024, 90 * 1024, 8192)
        );
        files.process.write_all_at(b"1 5 3\n", 0).unwrap();
        files.host.write_all_at(b"MemTotal: 100 kB\nMemAvailable: 42 kB\n", 0).unwrap();
        let b = files.sample().unwrap();
        assert_eq!((b.available_bytes, b.process_bytes), (42 * 1024, 20480));
        files.process.set_len(3).unwrap();
        assert!(files.sample().is_none());
        files.process.write_all_at(b"1 1 1\n", 0).unwrap();
        files.host.set_len(20).unwrap();
        assert!(files.sample().is_none());
    }
}

#[cfg(target_arch = "wasm32")]
mod platform {
    use super::{HostMemory, Pressure};

    pub(super) fn host_memory() -> Option<HostMemory> {
        // No host-reserve heuristics on wasm.
        Some(HostMemory { total_bytes: 0, available_bytes: 0, pressure: Pressure::Normal })
    }

    pub(super) fn process_bytes() -> u64 {
        // Linear memory size in 64 KiB pages enforces explicit ceilings (issue #29).
        (core::arch::wasm32::memory_size(0) as u64).saturating_mul(65_536)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_arch = "wasm32")))]
mod platform {
    use super::HostMemory;

    pub(super) fn host_memory() -> Option<HostMemory> {
        None
    }

    pub(super) fn process_bytes() -> u64 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_size_handles_units_and_percent() {
        assert_eq!(parse_size("1024").unwrap(), 1024);
        assert_eq!(parse_size("512K").unwrap(), 512 * 1024);
        assert_eq!(parse_size("256MiB").unwrap(), 256 * 1024 * 1024);
        assert_eq!(parse_size("4G").unwrap(), 4 * 1024 * 1024 * 1024);
        assert_eq!(parse_size("1.5G").unwrap(), (1.5 * 1024.0 * 1024.0 * 1024.0) as u64);
        assert!(parse_size("0").is_err());
        assert!(parse_size("-4G").is_err());
        assert!(parse_size("100%").is_err());
        if Snapshot::current().is_some() {
            let half = parse_size("50%").unwrap();
            assert!(half > 0);
        }
    }

    const GIB: u64 = 1024 * 1024 * 1024;
    /// Pages of 16 KiB in a GiB.
    const PAGES: u64 = GIB / 16384;

    /// A 64 GiB host as a check sees it: the reserve is 4 GiB.
    fn host(available_gib: u64, process_gib: u64) -> Snapshot {
        Snapshot {
            total_bytes: 64 * GIB,
            available_bytes: available_gib * GIB,
            process_bytes: process_gib * GIB,
            pressure: Pressure::Normal,
        }
    }

    #[test]
    fn darwin_available_leaves_out_inactive_program_memory() {
        let pages = DarwinPages {
            free: 10 * PAGES,
            speculative: PAGES,
            inactive: 60 * PAGES,
            external: 20 * PAGES,
            purgeable: 2 * PAGES,
        };
        // Free without the speculative pages (9), files (20) and purgeable (2).
        assert_eq!(pages.available_bytes(16384, 128 * GIB), 31 * GIB);
        let idle_programs = DarwinPages { inactive: 90 * PAGES, ..pages };
        assert_eq!(idle_programs.available_bytes(16384, 128 * GIB), 31 * GIB);
        assert_eq!(pages.available_bytes(16384, 16 * GIB), 16 * GIB);
    }

    #[test]
    fn a_large_file_cache_leaves_room_for_a_check() {
        // Nearly nothing is free on a healthy Mac: most of what can be taken is file cache.
        let pages = DarwinPages {
            free: PAGES / 4,
            inactive: 20 * PAGES,
            external: 40 * PAGES,
            ..DarwinPages::default()
        };
        let snap =
            Snapshot { available_bytes: pages.available_bytes(16384, 64 * GIB), ..host(0, 1) };
        let budget = Budget::starting_at(None, Some(snap));
        assert_eq!(budget.judge(&snap, 0), Ok(()));
        assert_eq!(budget.judge(&snap, 30 * GIB), Ok(()));
        assert_eq!(budget.judge(&snap, 40 * GIB), Err(OUT_OF_MEMORY));
    }

    #[test]
    fn a_check_grows_no_further_than_what_was_available_when_it_started() {
        let budget = Budget::starting_at(None, Some(host(30, 1)));
        // The kernel compresses other programs as the check grows, so the host's figure stays
        // high. The check may take the 30 GiB it started with, less the 4 GiB reserve.
        assert_eq!(budget.judge(&host(29, 27), 0), Ok(()));
        assert_eq!(budget.judge(&host(29, 28), 0), Err(OUT_OF_MEMORY));
        assert_eq!(budget.judge(&host(29, 20), 6 * GIB), Ok(()));
        assert_eq!(budget.judge(&host(29, 20), 8 * GIB), Err(OUT_OF_MEMORY));
    }

    #[test]
    fn memory_pressure_stops_a_growing_check() {
        let budget = Budget::starting_at(None, Some(host(30, 1)));
        // A warning does not refuse a small check, but stops one that grows.
        assert_eq!(budget.judge(&warning(host(30, 1)), GIB / 4), Ok(()));
        assert_eq!(budget.judge(&warning(host(30, 2)), 0), Err(OUT_OF_MEMORY));
        assert_eq!(budget.judge(&critical(host(30, 1)), 0), Err(OUT_OF_MEMORY));
        assert_eq!(budget.judge_host(&warning(host(30, 1))), Ok(()));
        assert_eq!(budget.judge_host(&critical(host(30, 1))), Err(OUT_OF_MEMORY));
    }

    #[test]
    fn without_a_start_growth_is_not_bounded() {
        // The daemon's watchdog, and every platform but macOS.
        let budget = Budget::starting_at(None, Some(host(30, 1))).without_start();
        assert_eq!(budget.judge(&host(29, 40), 0), Ok(()));
        assert_eq!(budget.judge(&host(3, 40), 0), Err(OUT_OF_MEMORY));
    }

    const MIB: u64 = 1024 * 1024;

    fn warning(snap: Snapshot) -> Snapshot {
        Snapshot { pressure: Pressure::Warning, ..snap }
    }

    fn critical(snap: Snapshot) -> Snapshot {
        Snapshot { pressure: Pressure::Critical, ..snap }
    }

    #[test]
    fn critical_pressure_stops_even_when_the_first_probe_failed() {
        // No first sample: no reserve and nothing to measure growth from.
        let budget = Budget::starting_at(None, None);
        assert_eq!(budget.judge(&host(8, 1), 0), Ok(()));
        assert_eq!(budget.judge_host(&host(8, 1)), Ok(()));
        assert_eq!(budget.judge(&critical(host(8, 1)), 0), Err(OUT_OF_MEMORY));
        assert_eq!(budget.judge_host(&critical(host(8, 1))), Err(OUT_OF_MEMORY));
    }

    #[test]
    fn a_process_that_shrank_has_room_for_what_it_asks() {
        // 128 MiB above the reserve at the start, with a 2 GiB process.
        let start = Snapshot { available_bytes: 4 * GIB + 128 * MIB, ..host(0, 2) };
        let budget = Budget::starting_at(None, Some(start));
        // Another case gave 1 GiB back, so 256 MiB more still ends below the start.
        let shrunk = Snapshot { available_bytes: 5 * GIB + 128 * MIB, ..host(0, 1) };
        assert_eq!(budget.judge(&shrunk, 256 * MIB), Ok(()));
        assert_eq!(budget.judge(&warning(shrunk), 256 * MIB), Ok(()));
        // Past the start, the bound is the one it was: 128 MiB, or 512 MiB at a warning.
        let roomy = Snapshot { available_bytes: 30 * GIB, ..shrunk };
        assert_eq!(budget.judge(&roomy, GIB + 128 * MIB), Ok(()));
        assert_eq!(budget.judge(&roomy, GIB + 128 * MIB + 1), Err(OUT_OF_MEMORY));
        let wide = Budget::starting_at(None, Some(host(30, 2)));
        assert_eq!(wide.judge(&warning(roomy), GIB + 512 * MIB), Ok(()));
        assert_eq!(wide.judge(&warning(roomy), GIB + 512 * MIB + 1), Err(OUT_OF_MEMORY));
        // The reserve and the explicit limit still hold.
        assert_eq!(budget.judge(&start, 256 * MIB), Err(OUT_OF_MEMORY));
        let limited = Budget::starting_at(Some(GIB), Some(start));
        assert_eq!(limited.judge(&shrunk, 1), Err(OUT_OF_MEMORY));
    }

    #[test]
    fn checks_that_overlap_share_the_processs_growth() {
        let start = host(30, 2);
        let first = Budget::starting_at(None, Some(start));
        let second = Budget::starting_at(None, Some(start));
        // 599 MiB by one and 1 MiB by the other: each sees 600 MiB.
        let both = warning(Snapshot { process_bytes: 2 * GIB + 600 * MIB, ..start });
        assert_eq!(first.judge(&both, 0), Err(OUT_OF_MEMORY));
        assert_eq!(second.judge(&both, 0), Err(OUT_OF_MEMORY));
        // One gives 1 GiB back as the other takes 600 MiB: the process has shrunk.
        let net = warning(Snapshot { process_bytes: GIB + 600 * MIB, ..start });
        assert_eq!(first.judge(&net, 0), Ok(()));
        assert_eq!(second.judge(&net, 0), Ok(()));
    }

    #[test]
    fn a_later_check_is_not_charged_for_an_earlier_ones_memory() {
        let first = Budget::starting_at(None, Some(host(30, 1)));
        // The first check is done and the allocator has kept 2 GiB of it.
        let after = warning(host(29, 3));
        assert_eq!(first.judge(&after, 0), Err(OUT_OF_MEMORY));
        let second = Budget::starting_at(None, Some(after));
        assert_eq!(second.judge(&after, 512 * MIB), Ok(()));
        assert_eq!(second.judge(&after, 512 * MIB + 1), Err(OUT_OF_MEMORY));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_snapshot_keeps_no_reference_to_the_host_port() {
        unsafe extern "C" {
            fn mach_port_get_refs(task: u32, name: u32, right: u32, refs: *mut u32) -> i32;
            fn mach_port_deallocate(task: u32, name: u32) -> i32;
        }
        const SEND: u32 = 0;
        #[allow(deprecated)]
        let refs = || unsafe {
            let (task, host) = (libc::mach_task_self(), libc::mach_host_self());
            let mut refs = 0;
            assert_eq!(mach_port_get_refs(task, host, SEND, &mut refs), 0);
            assert_eq!(mach_port_deallocate(task, host), 0);
            refs
        };
        let before = refs();
        for _ in 0..1000 {
            assert!(Snapshot::current().is_some());
        }
        // Tests running beside this one hold a reference each while they probe.
        let after = refs();
        assert!(after < before + 500, "host port references went from {before} to {after}");
    }

    #[test]
    fn darwin_pressure_levels_are_libdispatchs() {
        assert_eq!(Pressure::from_darwin(1), Pressure::Normal);
        assert_eq!(Pressure::from_darwin(2), Pressure::Warning);
        assert_eq!(Pressure::from_darwin(4), Pressure::Critical);
    }

    #[test]
    fn snapshot_and_budget_enforce_limit() {
        reset_oom();
        let Some(snap) = Snapshot::current() else {
            return;
        };
        assert!(snap.total_bytes > 0);
        assert!(snap.available_bytes <= snap.total_bytes);
        // A host-only budget still enforces its reserve with no explicit process limit.
        let reserve = Budget { max_bytes: None, min_free_bytes: u64::MAX, start: None };
        assert_eq!(reserve.check(0), Err(OUT_OF_MEMORY));
        assert_eq!(reserve.check_host_available(), Err(OUT_OF_MEMORY));
        // Tiny budget (1 byte) must fail immediately with OUT_OF_MEMORY.
        let tiny = Budget { max_bytes: Some(1), min_free_bytes: 0, start: None };
        assert_eq!(tiny.check(0), Err(OUT_OF_MEMORY));
        // Pending allocation larger than host RAM must fail immediately with OUT_OF_MEMORY.
        let host = Budget::from_max(None);
        assert_eq!(host.check(snap.total_bytes), Err(OUT_OF_MEMORY));
    }
}
