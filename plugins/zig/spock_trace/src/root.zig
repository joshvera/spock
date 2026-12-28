//! Zero-dependency Zig SDK for Spock:
//! - NDJSON trace recording & streaming (`DstEmitter`)
//! - Universal WASI & native deterministic simulation (`DstEnv`, `DstRng`)
//! - `/dev/spock_ctl` fault-injection control plane (`DstCtl`)
//! - Closed-loop model-driven stdio loop (`runDrive`)

const std = @import("std");
const builtin = @import("builtin");

pub const max_faults = 32;

pub const FaultEntry = struct {
    key_buf: [64]u8 = undefined,
    key_len: usize = 0,
    pct: u8 = 0,

    pub fn key(self: *const FaultEntry) []const u8 {
        return self.key_buf[0..self.key_len];
    }
};

/// Environment configuration injected by `spock test` (`SPOCK_SEED`, `SPOCK_STEPS`, `SPOCK_FAULTS`).
pub const DstEnv = struct {
    seed: u64 = 0,
    steps: usize = 20,
    faults: [max_faults]FaultEntry = @splat(.{}),
    fault_count: usize = 0,

    pub fn fromStrings(
        seed_str: ?[]const u8,
        steps_str: ?[]const u8,
        faults_json: ?[]const u8,
        default_seed: u64,
        default_steps: usize,
    ) DstEnv {
        var env = DstEnv{
            .seed = if (seed_str) |s| std.fmt.parseInt(u64, std.mem.trim(u8, s, " \t\r\n"), 10) catch default_seed else default_seed,
            .steps = if (steps_str) |s| std.fmt.parseInt(usize, std.mem.trim(u8, s, " \t\r\n"), 10) catch default_steps else default_steps,
        };
        if (faults_json) |fj| {
            env.parseFaults(fj);
        }
        return env;
    }

    /// Reads `SPOCK_SEED`, `SPOCK_STEPS`, and `SPOCK_FAULTS` from the process environment.
    /// Works on both `wasm32-wasi` (via `wasi.environ_get`) and native targets.
    pub fn read(default_seed: u64, default_steps: usize) DstEnv {
        if (builtin.os.tag == .wasi) {
            return readWasi(default_seed, default_steps);
        }
        return fromStrings(
            getEnvSlice("SPOCK_SEED"),
            getEnvSlice("SPOCK_STEPS"),
            getEnvSlice("SPOCK_FAULTS"),
            default_seed,
            default_steps,
        );
    }

    pub fn faultPct(self: *const DstEnv, name: []const u8) u8 {
        for (self.faults[0..self.fault_count]) |*entry| {
            if (std.mem.eql(u8, entry.key(), name)) return entry.pct;
        }
        return 0;
    }

    pub fn hasFault(self: *const DstEnv, name: []const u8) bool {
        return self.faultPct(name) > 0;
    }

    fn parseFaults(self: *DstEnv, json: []const u8) void {
        self.fault_count = 0;
        var i: usize = 0;
        while (i < json.len and self.fault_count < max_faults) {
            const q1 = std.mem.indexOfScalarPos(u8, json, i, '"') orelse break;
            var j = q1 + 1;
            var entry = FaultEntry{};
            while (j < json.len and json[j] != '"') : (j += 1) {
                if (json[j] == '\\' and j + 1 < json.len) j += 1;
                if (entry.key_len < entry.key_buf.len) {
                    entry.key_buf[entry.key_len] = json[j];
                    entry.key_len += 1;
                }
            }
            const colon = std.mem.indexOfScalarPos(u8, json, j, ':') orelse break;
            var k = colon + 1;
            while (k < json.len and (json[k] == ' ' or json[k] == '\t')) : (k += 1) {}
            const start = k;
            while (k < json.len and json[k] >= '0' and json[k] <= '9') : (k += 1) {}
            if (k > start) {
                const raw = std.fmt.parseInt(u32, json[start..k], 10) catch 0;
                entry.pct = @intCast(@min(raw, 100));
                self.faults[self.fault_count] = entry;
                self.fault_count += 1;
            }
            i = k;
        }
    }

    fn readWasi(default_seed: u64, default_steps: usize) DstEnv {
        const wasi = std.os.wasi;
        var envc: usize = 0;
        var buf_size: usize = 0;
        if (wasi.environ_sizes_get(&envc, &buf_size) != .SUCCESS) {
            return .{ .seed = default_seed, .steps = default_steps };
        }
        if (envc == 0 or envc > 64 or buf_size > 4096) {
            return .{ .seed = default_seed, .steps = default_steps };
        }
        var ptrs: [64][*:0]u8 = undefined;
        var buf: [4096]u8 = undefined;
        if (wasi.environ_get(&ptrs, &buf) != .SUCCESS) {
            return .{ .seed = default_seed, .steps = default_steps };
        }
        var seed_s: ?[]const u8 = null;
        var steps_s: ?[]const u8 = null;
        var faults_s: ?[]const u8 = null;
        for (0..envc) |idx| {
            const entry = std.mem.span(ptrs[idx]);
            if (std.mem.startsWith(u8, entry, "SPOCK_SEED=")) {
                seed_s = entry["SPOCK_SEED=".len..];
            } else if (std.mem.startsWith(u8, entry, "SPOCK_STEPS=")) {
                steps_s = entry["SPOCK_STEPS=".len..];
            } else if (std.mem.startsWith(u8, entry, "SPOCK_FAULTS=")) {
                faults_s = entry["SPOCK_FAULTS=".len..];
            }
        }
        return fromStrings(seed_s, steps_s, faults_s, default_seed, default_steps);
    }
};

/// Returns true if `flag` appears in process `argv` (works on `wasm32-wasi`).
pub fn hasWasiArg(flag: []const u8) bool {
    if (builtin.os.tag != .wasi) return false;
    const wasi = std.os.wasi;
    var argc: usize = 0;
    var buf_size: usize = 0;
    if (wasi.args_sizes_get(&argc, &buf_size) != .SUCCESS) return false;
    if (argc == 0 or argc > 64 or buf_size > 2048) return false;
    var ptrs: [64][*:0]u8 = undefined;
    var buf: [2048]u8 = undefined;
    if (wasi.args_get(&ptrs, &buf) != .SUCCESS) return false;
    for (1..argc) |i| {
        if (std.mem.eql(u8, std.mem.span(ptrs[i]), flag)) return true;
    }
    return false;
}

/// Deterministic SplitMix64 PRNG (bit-identical across all Spock SDKs).
pub const DstRng = struct {
    state: u64,

    pub fn init(seed: u64) DstRng {
        return .{ .state = seed };
    }

    pub fn nextU64(self: *DstRng) u64 {
        self.state +%= 0x9E3779B97F4A7C15;
        var z = self.state;
        z = (z ^ (z >> 30)) *% 0xBF58476D1CE4E5B9;
        z = (z ^ (z >> 27)) *% 0x94D049BB133111EB;
        return z ^ (z >> 31);
    }

    pub fn bound(self: *DstRng, n: u64) u64 {
        if (n <= 1) return 0;
        return self.nextU64() % n;
    }

    pub fn range(self: *DstRng, lo: i64, hi_inclusive: i64) i64 {
        if (hi_inclusive <= lo) return lo;
        const span: u64 = @intCast(hi_inclusive - lo);
        return lo + @as(i64, @intCast(self.nextU64() % (span + 1)));
    }

    pub fn boolean(self: *DstRng) bool {
        return (self.nextU64() & 1) != 0;
    }

    pub fn chance(self: *DstRng, pct: u8) bool {
        if (pct == 0) return false;
        if (pct >= 100) return true;
        return (self.nextU64() % 100) < pct;
    }

    pub fn pick(self: *DstRng, comptime T: type, items: []const T) T {
        return items[@intCast(self.bound(items.len))];
    }
};

/// Returns the short suffix after `::` (e.g. `"State::inc"` -> `"inc"`).
pub fn actionShortName(action: []const u8) []const u8 {
    if (std.mem.lastIndexOf(u8, action, "::")) |idx| {
        return action[idx + 2 ..];
    }
    return action;
}

/// Escapes `src` as a JSON string body (without surrounding quotes) into `dst`.
pub fn jsonEscapeBuf(src: []const u8, dst: []u8) []const u8 {
    var w: usize = 0;
    for (src) |c| {
        switch (c) {
            '"', '\\' => {
                if (w + 2 > dst.len) break;
                dst[w] = '\\';
                dst[w + 1] = c;
                w += 2;
            },
            '\n' => {
                if (w + 2 > dst.len) break;
                dst[w] = '\\';
                dst[w + 1] = 'n';
                w += 2;
            },
            '\r' => {
                if (w + 2 > dst.len) break;
                dst[w] = '\\';
                dst[w + 1] = 'r';
                w += 2;
            },
            '\t' => {
                if (w + 2 > dst.len) break;
                dst[w] = '\\';
                dst[w + 1] = 't';
                w += 2;
            },
            else => {
                if (c < 0x20) {
                    if (w + 6 > dst.len) break;
                    const hex = std.fmt.bufPrint(dst[w..], "\\u{x:0>4}", .{c}) catch break;
                    w += hex.len;
                } else {
                    if (w + 1 > dst.len) break;
                    dst[w] = c;
                    w += 1;
                }
            },
        }
    }
    return dst[0..w];
}

/// NDJSON trace emitter targeting stdout (works natively and on `wasm32-wasi`).
pub const DstEmitter = struct {
    /// Optional sink callback for tests; when null, writes directly to fd 1 (stdout).
    sink: ?*const fn (ctx: ?*anyopaque, bytes: []const u8) void = null,
    sink_ctx: ?*anyopaque = null,

    pub fn stdout() DstEmitter {
        return .{};
    }

    pub fn emitInit(self: *const DstEmitter, state_json: []const u8) void {
        var buf: [4096]u8 = undefined;
        const line = std.fmt.bufPrint(&buf, "{{\"state\":{s}}}\n", .{state_json}) catch return;
        self.writeBytes(line);
    }

    pub fn emitStep(self: *const DstEmitter, action: []const u8, args_json: []const u8, state_json: []const u8) void {
        var esc_buf: [256]u8 = undefined;
        const esc_action = jsonEscapeBuf(action, &esc_buf);
        const args = if (args_json.len == 0) "[]" else args_json;
        var buf: [4096]u8 = undefined;
        const line = std.fmt.bufPrint(
            &buf,
            "{{\"action\":\"{s}\",\"args\":{s},\"state\":{s}}}\n",
            .{ esc_action, args, state_json },
        ) catch return;
        self.writeBytes(line);
    }

    pub fn emitStepNoArgs(self: *const DstEmitter, action: []const u8, state_json: []const u8) void {
        self.emitStep(action, "[]", state_json);
    }

    fn writeBytes(self: *const DstEmitter, bytes: []const u8) void {
        if (self.sink) |fn_ptr| {
            fn_ptr(self.sink_ctx, bytes);
            return;
        }
        writeFd1(bytes);
    }
};

fn writeFd1(bytes: []const u8) void {
    if (builtin.os.tag == .wasi) {
        const wasi = std.os.wasi;
        var rem = bytes;
        while (rem.len > 0) {
            const iov = wasi.ciovec_t{ .base = rem.ptr, .len = rem.len };
            var nwritten: usize = 0;
            if (wasi.fd_write(1, &.{iov}, 1, &nwritten) != .SUCCESS or nwritten == 0) break;
            rem = rem[nwritten..];
        }
    } else {
        var rem = bytes;
        while (rem.len > 0) {
            const rc = std.posix.system.write(1, rem.ptr, rem.len);
            if (rc <= 0) break;
            rem = rem[@intCast(rc)..];
        }
    }
}

fn getEnvSlice(name: [*:0]const u8) ?[]const u8 {
    if (builtin.os.tag == .wasi) return null;
    if (builtin.link_libc) {
        const c_val = std.c.getenv(name) orelse return null;
        return std.mem.span(c_val);
    }
    return null;
}

/// `/dev/spock_ctl` control plane client (no-ops gracefully when running outside `spock test`).
pub const DstCtl = struct {
    path_buf: [256]u8 = undefined,
    path_len: usize = 0,
    available: bool = false,

    pub fn open(path_override: ?[]const u8) DstCtl {
        var ctl = DstCtl{};
        const p = path_override orelse getEnvSlice("SPOCK_CTL_PATH") orelse "/dev/spock_ctl";
        const n = @min(p.len, ctl.path_buf.len - 1);
        @memcpy(ctl.path_buf[0..n], p[0..n]);
        ctl.path_buf[n] = 0;
        ctl.path_len = n;
        ctl.available = ctl.probe();
        return ctl;
    }

    pub fn path(self: *const DstCtl) []const u8 {
        return self.path_buf[0..self.path_len];
    }

    pub fn ping(self: *DstCtl, resp_buf: []u8) ?[]const u8 {
        return self.call("{\"op\":\"ping\"}", resp_buf);
    }

    pub fn timeAdvance(self: *DstCtl, ms: u64) bool {
        var req_buf: [128]u8 = undefined;
        const req = std.fmt.bufPrint(&req_buf, "{{\"op\":\"time.advance\",\"ms\":{d}}}", .{ms}) catch return false;
        var resp: [256]u8 = undefined;
        return self.call(req, &resp) != null;
    }

    pub fn timeJump(self: *DstCtl, delta_ms: i64) bool {
        var req_buf: [128]u8 = undefined;
        const req = std.fmt.bufPrint(&req_buf, "{{\"op\":\"time.jump\",\"delta_ms\":{d}}}", .{delta_ms}) catch return false;
        var resp: [256]u8 = undefined;
        return self.call(req, &resp) != null;
    }

    pub fn vfsPowerLoss(self: *DstCtl) bool {
        var resp: [256]u8 = undefined;
        return self.call("{\"op\":\"vfs.power_loss\"}", &resp) != null;
    }

    pub fn vfsCorrupt(self: *DstCtl, file_path: []const u8, offset: u64, len: u64) bool {
        var esc: [256]u8 = undefined;
        var req_buf: [512]u8 = undefined;
        const ep = jsonEscapeBuf(file_path, &esc);
        const req = std.fmt.bufPrint(
            &req_buf,
            "{{\"op\":\"vfs.corrupt\",\"path\":\"{s}\",\"offset\":{d},\"len\":{d}}}",
            .{ ep, offset, len },
        ) catch return false;
        var resp: [256]u8 = undefined;
        return self.call(req, &resp) != null;
    }

    pub fn netPartition(self: *DstCtl, a: []const u8, b: []const u8) bool {
        var ea: [128]u8 = undefined;
        var eb: [128]u8 = undefined;
        var req_buf: [384]u8 = undefined;
        const req = std.fmt.bufPrint(
            &req_buf,
            "{{\"op\":\"net.partition\",\"a\":\"{s}\",\"b\":\"{s}\"}}",
            .{ jsonEscapeBuf(a, &ea), jsonEscapeBuf(b, &eb) },
        ) catch return false;
        var resp: [256]u8 = undefined;
        return self.call(req, &resp) != null;
    }

    pub fn netHeal(self: *DstCtl) bool {
        var resp: [256]u8 = undefined;
        return self.call("{\"op\":\"net.heal\"}", &resp) != null;
    }

    pub fn faultsChaos(self: *DstCtl, intensity: []const u8) bool {
        var ei: [64]u8 = undefined;
        var req_buf: [192]u8 = undefined;
        const req = std.fmt.bufPrint(
            &req_buf,
            "{{\"op\":\"faults.chaos\",\"intensity\":\"{s}\"}}",
            .{jsonEscapeBuf(intensity, &ei)},
        ) catch return false;
        var resp: [256]u8 = undefined;
        return self.call(req, &resp) != null;
    }

    pub fn faultsClear(self: *DstCtl) bool {
        var resp: [256]u8 = undefined;
        return self.call("{\"op\":\"faults.clear\"}", &resp) != null;
    }

    pub fn traceNote(self: *DstCtl, note: []const u8) bool {
        var en: [512]u8 = undefined;
        var req_buf: [640]u8 = undefined;
        const req = std.fmt.bufPrint(
            &req_buf,
            "{{\"op\":\"trace.note\",\"note\":\"{s}\"}}",
            .{jsonEscapeBuf(note, &en)},
        ) catch return false;
        var resp: [256]u8 = undefined;
        return self.call(req, &resp) != null;
    }

    pub fn call(self: *DstCtl, req_json: []const u8, resp_buf: []u8) ?[]const u8 {
        if (!self.available) return null;
        if (builtin.os.tag == .wasi) {
            return self.callWasi(req_json, resp_buf);
        }
        return self.callPosix(req_json, resp_buf);
    }

    fn probe(self: *const DstCtl) bool {
        if (builtin.os.tag == .wasi) {
            const fd = openWasi(self.path()) orelse return false;
            _ = std.os.wasi.fd_close(fd);
            return true;
        }
        const path_z: [*:0]const u8 = @ptrCast(&self.path_buf);
        const fd = std.posix.system.open(path_z, .{ .ACCMODE = .RDWR }, 0);
        if (fd < 0) return false;
        _ = std.posix.system.close(fd);
        return true;
    }

    fn callPosix(self: *DstCtl, req_json: []const u8, resp_buf: []u8) ?[]const u8 {
        const path_z: [*:0]const u8 = @ptrCast(&self.path_buf);
        const fd = std.posix.system.open(path_z, .{ .ACCMODE = .RDWR }, 0);
        if (fd < 0) {
            self.available = false;
            return null;
        }
        defer _ = std.posix.system.close(fd);
        _ = std.posix.system.write(fd, req_json.ptr, req_json.len);
        if (req_json.len == 0 or req_json[req_json.len - 1] != '\n') {
            const nl = "\n";
            _ = std.posix.system.write(fd, nl.ptr, 1);
        }
        _ = std.posix.system.lseek(fd, 0, std.posix.SEEK.SET);
        const n = std.posix.system.read(fd, resp_buf.ptr, resp_buf.len);
        if (n <= 0) return resp_buf[0..0];
        var slice = resp_buf[0..@intCast(n)];
        if (std.mem.indexOfScalar(u8, slice, '\n')) |nl_idx| slice = slice[0..nl_idx];
        return std.mem.trimEnd(u8, slice, "\r");
    }

    fn callWasi(self: *DstCtl, req_json: []const u8, resp_buf: []u8) ?[]const u8 {
        const wasi = std.os.wasi;
        const fd = openWasi(self.path()) orelse {
            self.available = false;
            return null;
        };
        defer _ = wasi.fd_close(fd);
        var line_buf: [1024]u8 = undefined;
        const line = if (req_json.len > 0 and req_json[req_json.len - 1] == '\n')
            req_json
        else
            std.fmt.bufPrint(&line_buf, "{s}\n", .{req_json}) catch return null;
        const wi = wasi.ciovec_t{ .base = line.ptr, .len = line.len };
        var nw: usize = 0;
        if (wasi.fd_write(fd, &.{wi}, 1, &nw) != .SUCCESS) return null;
        var new_off: wasi.filesize_t = 0;
        _ = wasi.fd_seek(fd, 0, .SET, &new_off);
        const ri = wasi.iovec_t{ .base = resp_buf.ptr, .len = resp_buf.len };
        var nr: usize = 0;
        if (wasi.fd_read(fd, &.{ri}, 1, &nr) != .SUCCESS) return resp_buf[0..0];
        var slice = resp_buf[0..nr];
        if (std.mem.indexOfScalar(u8, slice, '\n')) |nl_idx| slice = slice[0..nl_idx];
        return std.mem.trimEnd(u8, slice, "\r");
    }

    fn openWasi(raw_path: []const u8) ?std.os.wasi.fd_t {
        const wasi = std.os.wasi;
        const rel = std.mem.trimStart(u8, raw_path, "/");
        var fd: wasi.fd_t = 0;
        const rights = wasi.rights_t{
            .FD_READ = true,
            .FD_WRITE = true,
            .FD_SEEK = true,
        };
        // Preopen fd 3 is `/` in spock's WASI DST host.
        const rc = wasi.path_open(
            3,
            .{},
            rel.ptr,
            rel.len,
            .{},
            rights,
            rights,
            .{},
            &fd,
        );
        return if (rc == .SUCCESS) fd else null;
    }
};

/// `mode = drive` outcome tag.
pub const DriveOutcome = enum { took, refused, unsupported, err };

pub const DriveStepResult = struct {
    outcome: DriveOutcome = .took,
    state_json: []const u8 = "{}",
    error_msg: []const u8 = "",
};

/// Dispatches one JSON line of the `spock test` (`mode = drive`) protocol and writes the reply
/// into `reply_buf`. Returns `null` on `"quit"` or unrecognized lines.
pub fn handleDriveLine(
    line: []const u8,
    ctx: anytype,
    reply_buf: []u8,
) ?[]const u8 {
    const op = extractJsonString(line, "op") orelse return null;
    if (std.mem.eql(u8, op, "quit")) return null;
    if (std.mem.eql(u8, op, "reset")) {
        const run_id = extractJsonU64(line, "run", 0);
        const seed = extractJsonU64(line, "seed", 0);
        var state_buf: [2048]u8 = undefined;
        const state = ctx.onReset(run_id, seed, &state_buf);
        return std.fmt.bufPrint(reply_buf, "{{\"state\":{s}}}\n", .{state}) catch null;
    }
    if (std.mem.eql(u8, op, "step")) {
        const action = extractJsonString(line, "action") orelse "";
        const args = extractJsonCompound(line, "args", '[', ']') orelse "[]";
        var state_buf: [2048]u8 = undefined;
        const res: DriveStepResult = ctx.onStep(action, args, &state_buf);
        if (res.outcome == .err) {
            var esc: [512]u8 = undefined;
            const em = jsonEscapeBuf(if (res.error_msg.len > 0) res.error_msg else "step error", &esc);
            return std.fmt.bufPrint(reply_buf, "{{\"error\":\"{s}\"}}\n", .{em}) catch null;
        }
        const tag = switch (res.outcome) {
            .took => "took",
            .refused => "refused",
            .unsupported => "unsupported",
            .err => unreachable,
        };
        return std.fmt.bufPrint(
            reply_buf,
            "{{\"outcome\":\"{s}\",\"state\":{s}}}\n",
            .{ tag, res.state_json },
        ) catch null;
    }
    return null;
}

fn extractJsonString(line: []const u8, field: []const u8) ?[]const u8 {
    var needle_buf: [96]u8 = undefined;
    const needle = std.fmt.bufPrint(&needle_buf, "\"{s}\"", .{field}) catch return null;
    const pos = std.mem.indexOf(u8, line, needle) orelse return null;
    var i = pos + needle.len;
    while (i < line.len and (line[i] == ' ' or line[i] == '\t')) : (i += 1) {}
    if (i >= line.len or line[i] != ':') return null;
    i += 1;
    while (i < line.len and (line[i] == ' ' or line[i] == '\t')) : (i += 1) {}
    if (i >= line.len or line[i] != '"') return null;
    i += 1;
    const start = i;
    while (i < line.len and line[i] != '"') : (i += 1) {
        if (line[i] == '\\' and i + 1 < line.len) i += 1;
    }
    return line[start..i];
}

fn extractJsonU64(line: []const u8, field: []const u8, fallback: u64) u64 {
    var needle_buf: [96]u8 = undefined;
    const needle = std.fmt.bufPrint(&needle_buf, "\"{s}\"", .{field}) catch return fallback;
    const pos = std.mem.indexOf(u8, line, needle) orelse return fallback;
    var i = pos + needle.len;
    while (i < line.len and (line[i] == ' ' or line[i] == '\t')) : (i += 1) {}
    if (i >= line.len or line[i] != ':') return fallback;
    i += 1;
    while (i < line.len and (line[i] == ' ' or line[i] == '\t')) : (i += 1) {}
    const start = i;
    while (i < line.len and line[i] >= '0' and line[i] <= '9') : (i += 1) {}
    if (i == start) return fallback;
    return std.fmt.parseInt(u64, line[start..i], 10) catch fallback;
}

fn extractJsonCompound(line: []const u8, field: []const u8, open_ch: u8, close_ch: u8) ?[]const u8 {
    var needle_buf: [96]u8 = undefined;
    const needle = std.fmt.bufPrint(&needle_buf, "\"{s}\"", .{field}) catch return null;
    const pos = std.mem.indexOf(u8, line, needle) orelse return null;
    var i = pos + needle.len;
    while (i < line.len and (line[i] == ' ' or line[i] == '\t')) : (i += 1) {}
    if (i >= line.len or line[i] != ':') return null;
    i += 1;
    while (i < line.len and (line[i] == ' ' or line[i] == '\t')) : (i += 1) {}
    if (i >= line.len or line[i] != open_ch) return null;
    const start = i;
    var depth: usize = 0;
    var in_str = false;
    while (i < line.len) : (i += 1) {
        const c = line[i];
        if (in_str) {
            if (c == '\\' and i + 1 < line.len) {
                i += 1;
            } else if (c == '"') {
                in_str = false;
            }
        } else {
            if (c == '"') {
                in_str = true;
            } else if (c == open_ch) {
                depth += 1;
            } else if (c == close_ch) {
                depth -= 1;
                if (depth == 0) return line[start .. i + 1];
            }
        }
    }
    return null;
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

test "DstEnv parses seed, steps, and faults" {
    const env = DstEnv.fromStrings("42", "25", "{\"crash\":20,\"drop\":15}", 0, 10);
    try std.testing.expectEqual(@as(u64, 42), env.seed);
    try std.testing.expectEqual(@as(usize, 25), env.steps);
    try std.testing.expectEqual(@as(u8, 20), env.faultPct("crash"));
    try std.testing.expectEqual(@as(u8, 15), env.faultPct("drop"));
    try std.testing.expectEqual(@as(u8, 0), env.faultPct("missing"));
    try std.testing.expect(env.hasFault("crash"));
    try std.testing.expect(!env.hasFault("missing"));
}

test "DstRng SplitMix64 matches golden cross-language vectors" {
    var rng = DstRng.init(0);
    try std.testing.expectEqual(@as(u64, 0xE220A8397B1DCDAF), rng.nextU64());
    try std.testing.expectEqual(@as(u64, 0x6E789E6AA1B965F4), rng.nextU64());
    const r = rng.range(5, 10);
    try std.testing.expect(r >= 5 and r <= 10);
    try std.testing.expect(!rng.chance(0));
    try std.testing.expect(rng.chance(100));
}

test "DstEmitter formats NDJSON init and step lines" {
    const Collector = struct {
        buf: [512]u8 = undefined,
        len: usize = 0,
        fn push(raw: ?*anyopaque, bytes: []const u8) void {
            const self: *@This() = @ptrCast(@alignCast(raw.?));
            @memcpy(self.buf[self.len .. self.len + bytes.len], bytes);
            self.len += bytes.len;
        }
    };
    var col = Collector{};
    const em = DstEmitter{ .sink = Collector.push, .sink_ctx = &col };
    em.emitInit("{\"count\":0}");
    em.emitStep("State::inc", "[1]", "{\"count\":1}");
    const out = col.buf[0..col.len];
    try std.testing.expect(std.mem.indexOf(u8, out, "{\"state\":{\"count\":0}}\n") != null);
    try std.testing.expect(std.mem.indexOf(u8, out, "{\"action\":\"State::inc\",\"args\":[1],\"state\":{\"count\":1}}\n") != null);
}

test "handleDriveLine speaks mode=drive JSON protocol" {
    const Driver = struct {
        count: i64 = 0,
        pub fn onReset(self: *@This(), _: u64, _: u64, buf: []u8) []const u8 {
            self.count = 0;
            return std.fmt.bufPrint(buf, "{{\"count\":{d}}}", .{self.count}) catch "{}";
        }
        pub fn onStep(self: *@This(), action: []const u8, _: []const u8, buf: []u8) DriveStepResult {
            if (std.mem.eql(u8, actionShortName(action), "inc")) {
                if (self.count >= 1) {
                    return .{
                        .outcome = .refused,
                        .state_json = std.fmt.bufPrint(buf, "{{\"count\":{d}}}", .{self.count}) catch "{}",
                    };
                }
                self.count += 1;
                return .{
                    .outcome = .took,
                    .state_json = std.fmt.bufPrint(buf, "{{\"count\":{d}}}", .{self.count}) catch "{}",
                };
            }
            return .{ .outcome = .unsupported };
        }
    };
    var driver = Driver{};
    var reply: [256]u8 = undefined;
    const r0 = handleDriveLine("{\"op\":\"reset\",\"run\":0,\"seed\":7,\"faults\":{}}", &driver, &reply).?;
    try std.testing.expectEqualStrings("{\"state\":{\"count\":0}}\n", r0);
    const r1 = handleDriveLine("{\"op\":\"step\",\"action\":\"State::inc\",\"args\":[]}", &driver, &reply).?;
    try std.testing.expectEqualStrings("{\"outcome\":\"took\",\"state\":{\"count\":1}}\n", r1);
    const r2 = handleDriveLine("{\"op\":\"step\",\"action\":\"State::inc\",\"args\":[]}", &driver, &reply).?;
    try std.testing.expectEqualStrings("{\"outcome\":\"refused\",\"state\":{\"count\":1}}\n", r2);
    try std.testing.expect(handleDriveLine("{\"op\":\"quit\"}", &driver, &reply) == null);
}
