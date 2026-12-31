//! Deterministic Simulation Testing (DST) guest SDK for Rust targets running inside
//! `spock-dst-wasm` (or native Spock DST harnesses).
//!
//! Zero extra crate required — depend on `spock_trace` with `default-features = false` so your
//! `wasm32-wasip1` binary stays tiny and pulls in no native/JIT dependencies:
//!
//! ```no_run
//! use serde_json::json;
//! use spock_trace::dst::{Ctl, Emitter, Intensity, Rng};
//!
//! let mut rng = Rng::from_env();
//! let mut ctl = Ctl::connect().expect("running inside spock-dst-wasm");
//! let mut out = Emitter::stdout();
//!
//! ctl.faults_chaos(Intensity::Medium, &["vfs"]).unwrap();
//! ctl.time_advance_ms(60_000).unwrap();
//! out.init(json!({ "ok": true }));
//! out.step("MyModel::tick", json!([rng.usize(4)]), json!({ "ok": true }));
//! ```

use std::{
    cell::RefCell,
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, BufWriter, Write},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Path of the host DST control plane character device inside `spock-dst-wasm`.
pub const CTL_PATH: &str = "/dev/spock_ctl";

/// Read `SPOCK_SEED` from the environment (defaults to `0`).
pub fn env_seed() -> u64 {
    std::env::var("SPOCK_SEED").ok().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0)
}

/// Read `SPOCK_STEPS` from the environment (defaults to `default`).
pub fn env_steps(default: usize) -> usize {
    std::env::var("SPOCK_STEPS").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(default)
}

/// Read `SPOCK_FAULTS` JSON object from the environment (defaults to `{}`).
pub fn env_faults() -> Value {
    std::env::var("SPOCK_FAULTS")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}))
}

/// Deterministic SplitMix64 PRNG seeded from `SPOCK_SEED` (zero OS entropy).
#[derive(Debug, Clone)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn from_seed(seed: u64) -> Self {
        Self { state: seed ^ 0x9e37_79b9_7f4a_7c15 }
    }

    pub fn from_env() -> Self {
        Self::from_seed(env_seed())
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Uniform integer in `0..bound` (returns `0` if `bound == 0`).
    pub fn usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next_u64() % (bound as u64)) as usize
    }

    /// Returns `true` with probability `pct / 100`.
    pub fn chance_pct(&mut self, pct: u8) -> bool {
        pct > 0 && (self.next_u64() % 100) < u64::from(pct)
    }

    /// Pick a random element from a non-empty slice.
    pub fn choose<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() { None } else { Some(&items[self.usize(items.len())]) }
    }

    /// Fisher-Yates in-place shuffle.
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.usize(i + 1);
            items.swap(i, j);
        }
    }
}

/// Chaos intensity presets matching the host control plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intensity {
    Low,
    Medium,
    High,
}

impl Intensity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// Virtual filesystem telemetry returned by [`Ctl::vfs_stats`].
#[derive(Debug, Clone, Default, Deserialize)]
pub struct VfsStats {
    pub writes: u64,
    pub reads: u64,
    pub syncs: u64,
    pub ioerrs: u64,
    pub enospc: u64,
    pub torn_writes: u64,
    pub power_losses: u64,
    pub corrupts: u64,
    pub total_bytes: u64,
    pub dirty_files: u64,
}

/// Virtual clock snapshot returned by [`Ctl::time_now`].
#[derive(Debug, Clone, Default, Deserialize)]
pub struct VirtualTime {
    pub wall_ns: u64,
    pub wall_ms: u64,
    pub mono_ns: u64,
    pub mono_ms: u64,
    pub warped_ms: u64,
}

/// Client for the deterministic sandbox host control plane (`/dev/spock_ctl`).
pub struct Ctl {
    writer: File,
    reader: BufReader<File>,
}

fn invalid_field(field: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("missing or invalid spock_ctl field: {field}"),
    )
}

fn reply_u64(reply: &Value, field: &str) -> io::Result<u64> {
    reply.get(field).and_then(Value::as_u64).ok_or_else(|| invalid_field(field))
}

impl Ctl {
    /// Open `/dev/spock_ctl`. Fails with `NotFound` when running outside `spock-dst-wasm`.
    pub fn connect() -> io::Result<Self> {
        let writer = OpenOptions::new().read(true).write(true).open(CTL_PATH)?;
        let reader_file = OpenOptions::new().read(true).write(true).open(CTL_PATH)?;
        Ok(Self { writer, reader: BufReader::new(reader_file) })
    }

    /// Open `/dev/spock_ctl` if running inside `spock-dst-wasm`, or return `None` natively.
    pub fn try_connect() -> Option<Self> {
        Self::connect().ok()
    }

    /// Construct a control-plane client from an explicit `(writer, reader)` file pair.
    pub fn from_files(writer: File, reader: File) -> Self {
        Self { writer, reader: BufReader::new(reader) }
    }

    /// Send a raw JSON request to `/dev/spock_ctl` and parse the JSON reply.
    pub fn call(&mut self, req: &Value) -> io::Result<Value> {
        let mut line = serde_json::to_string(req)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        line.push('\n');
        self.writer.write_all(line.as_bytes())?;
        self.writer.flush()?;

        let mut resp_line = String::new();
        self.reader.read_line(&mut resp_line)?;
        let resp: Value = serde_json::from_str(resp_line.trim())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if resp.get("ok").and_then(Value::as_bool) != Some(true) {
            let msg =
                resp.get("error").and_then(Value::as_str).unwrap_or("spock_ctl request failed");
            return Err(io::Error::other(msg));
        }
        Ok(resp)
    }

    pub fn ping(&mut self) -> io::Result<Value> {
        self.call(&json!({ "op": "ping" }))
    }

    /// Discard all unsynced dirty VFS writes, reverting every file to its last `fsync` state.
    pub fn vfs_power_loss(&mut self) -> io::Result<u64> {
        let r = self.call(&json!({ "op": "vfs.power_loss" }))?;
        reply_u64(&r, "power_losses")
    }

    /// Inject `EIO` after `countdown` subsequent VFS writes (`0` = next write fails).
    pub fn vfs_inject_write_err(&mut self, countdown: u32) -> io::Result<()> {
        self.call(&json!({ "op": "vfs.inject_write_err", "count": countdown }))?;
        Ok(())
    }

    /// Tear the next VFS write after writing at most `max_bytes`, then return `EIO`.
    pub fn vfs_inject_torn_write(&mut self, max_bytes: usize) -> io::Result<()> {
        self.call(&json!({ "op": "vfs.inject_torn_write", "max_bytes": max_bytes }))?;
        Ok(())
    }

    /// Set or clear a virtual disk quota in bytes (`ENOSPC` when exceeded).
    pub fn vfs_set_max_bytes(&mut self, bytes: Option<u64>) -> io::Result<()> {
        self.call(&json!({ "op": "vfs.set_max_bytes", "bytes": bytes }))?;
        Ok(())
    }

    /// Flip bits in a VFS file (`dirty` and `durable`) to simulate silent on-disk bit-rot.
    pub fn vfs_corrupt_file(
        &mut self,
        path: &str,
        offset: usize,
        xor_mask: u8,
    ) -> io::Result<bool> {
        let r = self.call(&json!({
            "op": "vfs.corrupt_file",
            "path": path,
            "offset": offset,
            "xor_mask": xor_mask,
        }))?;
        r.get("changed").and_then(Value::as_bool).ok_or_else(|| invalid_field("changed"))
    }

    pub fn vfs_stats(&mut self) -> io::Result<VfsStats> {
        let r = self.call(&json!({ "op": "vfs.stats" }))?;
        serde_json::from_value(r).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn time_now(&mut self) -> io::Result<VirtualTime> {
        let r = self.call(&json!({ "op": "time.now" }))?;
        serde_json::from_value(r).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Instantly advance both monotonic and wall virtual clocks by `ms` milliseconds.
    pub fn time_advance_ms(&mut self, ms: u64) -> io::Result<u64> {
        let r = self.call(&json!({ "op": "time.advance_ms", "ms": ms }))?;
        reply_u64(&r, "wall_ms")
    }

    /// Jump ONLY the wall clock forward or backward by `delta_ms` (NTP skew / leap second).
    pub fn time_jump_wall_ms(&mut self, delta_ms: i64) -> io::Result<u64> {
        let r = self.call(&json!({ "op": "time.jump_wall_ms", "delta_ms": delta_ms }))?;
        reply_u64(&r, "wall_ms")
    }

    pub fn net_partition_node(&mut self, node: u32, isolated: bool) -> io::Result<()> {
        self.call(&json!({ "op": "net.partition", "node": node, "isolated": isolated }))?;
        Ok(())
    }

    pub fn net_partition_link(
        &mut self,
        from: u32,
        to: u32,
        blocked: bool,
        asymmetric: bool,
    ) -> io::Result<()> {
        self.call(&json!({
            "op": "net.partition",
            "from": from,
            "to": to,
            "blocked": blocked,
            "asymmetric": asymmetric,
        }))?;
        Ok(())
    }

    pub fn net_heal(&mut self) -> io::Result<()> {
        self.call(&json!({ "op": "net.heal" }))?;
        Ok(())
    }

    pub fn net_set_faults(
        &mut self,
        drop_pct: u8,
        reorder_pct: u8,
        duplicate_pct: u8,
    ) -> io::Result<()> {
        self.call(&json!({
            "op": "net.set_faults",
            "drop_pct": drop_pct,
            "reorder_pct": reorder_pct,
            "duplicate_pct": duplicate_pct,
        }))?;
        Ok(())
    }

    /// Enable ambient seeded chaos across the given domains (`"vfs"`, `"net"`).
    pub fn faults_chaos(&mut self, intensity: Intensity, domains: &[&str]) -> io::Result<Value> {
        self.call(&json!({
            "op": "faults.chaos",
            "intensity": intensity.as_str(),
            "domains": domains,
        }))
    }

    /// Clear all injected VFS/Net faults, quotas, and partitions.
    pub fn faults_clear(&mut self) -> io::Result<()> {
        self.call(&json!({ "op": "faults.clear" }))?;
        Ok(())
    }

    pub fn trace_enable(&mut self, channels: &[&str]) -> io::Result<()> {
        self.call(&json!({ "op": "trace.enable", "channels": channels }))?;
        Ok(())
    }

    pub fn trace_disable(&mut self) -> io::Result<()> {
        self.call(&json!({ "op": "trace.disable" }))?;
        Ok(())
    }

    pub fn trace_read(&mut self, channel: Option<&str>) -> io::Result<Vec<Value>> {
        let mut r = self.call(&json!({ "op": "trace.read", "channel": channel }))?;
        r.get_mut("events")
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .ok_or_else(|| invalid_field("events"))
    }

    /// Save a named host-side snapshot of VFS + virtual clocks mid-run.
    pub fn snapshot_save(&mut self, name: &str) -> io::Result<()> {
        self.call(&json!({ "op": "snapshot.save", "name": name }))?;
        Ok(())
    }

    /// Restore a previously saved host-side snapshot mid-run.
    pub fn snapshot_restore(&mut self, name: &str) -> io::Result<()> {
        self.call(&json!({ "op": "snapshot.restore", "name": name }))?;
        Ok(())
    }
}

/// Buffered JSONL trace emitter for `spock test` (`mode = dst`).
pub struct Emitter<W: Write = io::Stdout> {
    out: BufWriter<W>,
}

impl Emitter<io::Stdout> {
    pub fn stdout() -> Self {
        Self { out: BufWriter::new(io::stdout()) }
    }
}

impl<W: Write> Emitter<W> {
    pub fn new(writer: W) -> Self {
        Self { out: BufWriter::new(writer) }
    }

    /// Emit the initial state line (`{"state": ...}`).
    pub fn init<S: Serialize>(&mut self, state: S) {
        let line = json!({ "state": state });
        let _ = serde_json::to_writer(&mut self.out, &line);
        let _ = self.out.write_all(b"\n");
    }

    /// Emit a transition with arguments (`{"action": ..., "args": [...], "state": ...}`).
    pub fn step<A: Serialize, S: Serialize>(&mut self, action: &str, args: A, state: S) {
        let line = json!({ "action": action, "args": args, "state": state });
        let _ = serde_json::to_writer(&mut self.out, &line);
        let _ = self.out.write_all(b"\n");
    }

    /// Emit a zero-argument transition (`{"action": ..., "args": [], "state": ...}`).
    pub fn step0<S: Serialize>(&mut self, action: &str, state: S) {
        self.step(action, Vec::<Value>::new(), state);
    }

    pub fn flush(&mut self) {
        let _ = self.out.flush();
    }
}

impl<W: Write> Drop for Emitter<W> {
    fn drop(&mut self) {
        let _ = self.out.flush();
    }
}

/// Programmed behavior for a [`Spy`] invocation.
pub enum SpyAction<R> {
    CallThrough,
    Return(R),
}

/// In-process programmable spy for Rust DST harnesses (records calls and optionally overrides return values).
pub struct Spy<A, R> {
    calls: RefCell<Vec<A>>,
    queue: RefCell<VecDeque<SpyAction<R>>>,
}

impl<A, R> Default for Spy<A, R> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A, R> Spy<A, R> {
    pub fn new() -> Self {
        Self { calls: RefCell::new(Vec::new()), queue: RefCell::new(VecDeque::new()) }
    }

    /// Queue a specific sequence of behaviors (`CallThrough` or `Return(val)`).
    pub fn push(&self, action: SpyAction<R>) {
        self.queue.borrow_mut().push_back(action);
    }

    pub fn clear_behaviors(&self) {
        self.queue.borrow_mut().clear();
    }

    /// Invoke `real` unless a queued [`SpyAction::Return`] overrides it; records `arg`.
    pub fn invoke<F>(&self, arg: A, real: F) -> R
    where
        F: FnOnce(&A) -> R,
    {
        let next = self.queue.borrow_mut().pop_front();
        let out = match next {
            Some(SpyAction::Return(v)) => v,
            Some(SpyAction::CallThrough) | None => real(&arg),
        };
        self.calls.borrow_mut().push(arg);
        out
    }

    pub fn call_count(&self) -> usize {
        self.calls.borrow().len()
    }

    pub fn calls(&self) -> Vec<A>
    where
        A: Clone,
    {
        self.calls.borrow().clone()
    }
}

#[cfg(test)]
mod tests {
    use std::{fmt::Debug, io::Seek};

    use super::*;
    use tempfile::tempfile;

    fn exchange<T>(
        op: &str,
        reply: Value,
        call: impl FnOnce(&mut Ctl) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut reader = tempfile().unwrap();
        writeln!(reader, "{reply}").unwrap();
        reader.rewind().unwrap();
        let mut ctl = Ctl { reader: BufReader::new(reader), writer: tempfile().unwrap() };
        let result = call(&mut ctl);

        // Parsing the entire file as one request also catches accidental retries.
        ctl.writer.rewind().unwrap();
        let request: Value = serde_json::from_reader(ctl.writer).unwrap();
        assert_eq!(request["op"], op);
        result
    }

    fn check_payload<T: Debug + PartialEq + Serialize>(
        op: &str,
        field: &str,
        call: impl Fn(&mut Ctl) -> io::Result<T>,
        valid: [T; 2],
        invalid: &[Value],
    ) {
        for expected in valid {
            let reply = json!({ "ok": true, (field): expected, "extra": 1 });
            assert_eq!(exchange(op, reply, &call).unwrap(), expected);
        }
        let err = exchange(op, json!({ "ok": false, "error": "denied" }), &call).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert_eq!(err.to_string(), "denied");

        let missing = json!({ "ok": true });
        let malformed = invalid.iter().map(|value| json!({ "ok": true, (field): value }));
        for reply in std::iter::once(missing).chain(malformed) {
            let result = exchange(op, reply.clone(), &call);
            assert!(
                matches!(&result, Err(e) if e.kind() == io::ErrorKind::InvalidData),
                "{op} returned {result:?} for {reply}"
            );
        }
    }

    #[test]
    fn power_loss_requires_unsigned_count() {
        check_payload(
            "vfs.power_loss",
            "power_losses",
            Ctl::vfs_power_loss,
            [0, u64::MAX],
            &[Value::Null, json!("0"), json!(-1), json!(1.5)],
        );
    }

    #[test]
    fn corrupt_file_requires_boolean_changed() {
        check_payload(
            "vfs.corrupt_file",
            "changed",
            |ctl| ctl.vfs_corrupt_file("data", 0, 1),
            [false, true],
            &[Value::Null, json!(0), json!("false")],
        );
    }

    #[test]
    fn advance_requires_unsigned_wall_time() {
        check_payload(
            "time.advance_ms",
            "wall_ms",
            |ctl| ctl.time_advance_ms(1),
            [0, 42],
            &[Value::Null, json!("0"), json!(-1), json!(1.5)],
        );
    }

    #[test]
    fn jump_requires_unsigned_wall_time_even_for_negative_delta() {
        check_payload(
            "time.jump_wall_ms",
            "wall_ms",
            |ctl| ctl.time_jump_wall_ms(-1),
            [0, 42],
            &[Value::Null, json!("0"), json!(-1), json!(1.5)],
        );
    }

    #[test]
    fn trace_read_requires_event_array() {
        check_payload(
            "trace.read",
            "events",
            |ctl| ctl.trace_read(None),
            [vec![], vec![json!({ "channel": "clock", "ms": 42 })]],
            &[Value::Null, json!({}), json!("[]")],
        );
    }

    #[test]
    fn trace_disable_only_requires_acknowledgment() {
        exchange("trace.disable", json!({ "ok": true }), Ctl::trace_disable).unwrap();
    }
}
