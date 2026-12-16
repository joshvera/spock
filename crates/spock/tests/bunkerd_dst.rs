//! End-to-end tests for `runtime = bunkerd` (in-process `libbunkerd_bun` ABI v4).
//!
//! Runs automatically whenever `libbunkerd_bun.{dylib,so}` (ABI v4+) is discoverable via
//! `SPOCK_BUNKERD_LIB` / `~/.spock/lib/` / local `bunkerd` checkout; skips cleanly otherwise
//! so CI environments without `libbunkerd_bun` stay green.

use std::{fs, process::Command};

use spock_cli::dst_bunkerd::{BunkerdLib, BunkerdWorld, load_world_spec};

fn spock_bin() -> &'static str {
    env!("CARGO_BIN_EXE_spock")
}

#[test]
fn bunkerd_dst_end_to_end_workers_do_and_spock_test() {
    let lib = match BunkerdLib::global() {
        Ok(lib) => lib,
        Err(msg) => {
            eprintln!("skipping live bunkerd ABI v4 E2E test (library not installed yet): {msg}");
            return;
        }
    };
    assert!(lib.abi_version() >= 4, "expected ABI v4+, got v{}", lib.abi_version());
    eprintln!(
        "loaded libbunkerd_bun v{} (ABI v{}, static={})",
        lib.version(),
        lib.abi_version(),
        lib.is_statically_linked(),
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    // 1. A real Cloudflare Worker + Durable Object (SQLite + Alarm + virtual clock)
    let worker_js = r#"
export class LedgerDO {
  constructor(ctx, env) {
    this.ctx = ctx;
    this.sql = ctx.storage.sql;
    this.sql.exec("CREATE TABLE IF NOT EXISTS ledger (k TEXT PRIMARY KEY, free INT NOT NULL, held INT NOT NULL)");
    const row = this.sql.exec("SELECT free, held FROM ledger WHERE k = 'main'").toArray()[0];
    if (!row) {
      this.sql.exec("INSERT INTO ledger (k, free, held) VALUES ('main', 3, 0)");
    }
  }

  state() {
    const row = this.sql.exec("SELECT free, held FROM ledger WHERE k = 'main'").toArray()[0];
    return { free: Number(row.free), held: Number(row.held) };
  }

  async fetch(req) {
    const url = new URL(req.url);
    const s = this.state();
    if (url.pathname === "/state") {
      return Response.json(s);
    }
    if (url.pathname === "/hold") {
      if (s.free > 0) {
        this.sql.exec("UPDATE ledger SET free = ?, held = ? WHERE k = 'main'", s.free - 1, s.held + 1);
      }
      return Response.json({ ok: s.free > 0, state: this.state() });
    }
    if (url.pathname === "/cancel") {
      if (s.held > 0) {
        this.sql.exec("UPDATE ledger SET free = ?, held = ? WHERE k = 'main'", s.free + 1, s.held - 1);
      }
      return Response.json({ ok: s.held > 0, state: this.state() });
    }
    return new Response("not found", { status: 404 });
  }
}

export default {
  async fetch(req, env) {
    const id = env.LEDGER.idFromName("primary");
    const stub = env.LEDGER.get(id);
    return stub.fetch(req);
  },
};
"#;
    fs::write(root.join("worker.js"), worker_js).unwrap();

    // 2. DST Driver using in-process `http://spock.ctl/rpc` + `bunkerd:dst`
    let driver_js = r#"
import { ctl, rng, emitter } from "bunkerd:dst";

export default {
  async run(app, { seed, steps }) {
    const ping = await fetch("http://spock.ctl/rpc", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ op: "ping" }),
    }).then((r) => r.json());
    if (!ping.ok) throw new Error("spock.ctl ping failed");

    const init = await app.fetch("http://app/state").then((r) => r.json());
    emitter.init(init);

    for (let i = 0; i < steps; i++) {
      const op = rng.chancePct(55) ? "hold" : "cancel";
      if (rng.chancePct(20)) {
        ctl.do.evictAll();
      }
      if (rng.chancePct(25)) {
        ctl.time.advanceMs(500);
      }
      const res = await app.fetch(`http://app/${op}`).then((r) => r.json());
      if (res.ok) {
        const action = op === "hold" ? "State::hold" : "State::cancel";
        emitter.step(action, [], res.state);
      }
    }
  },
};
"#;
    fs::write(root.join("driver.js"), driver_js).unwrap();

    // 3. Multi-Worker + DO manifest
    let manifest = r#"{
  "app_service": "app",
  "driver_service": "driver",
  "workers": [
    {
      "name": "app",
      "modules": [{ "path": "worker.js" }],
      "bindings": [
        { "kind": "durable_object", "name": "LEDGER", "value": "LedgerDO" }
      ]
    },
    {
      "name": "driver",
      "modules": [{ "path": "driver.js" }],
      "bindings": [
        { "kind": "service", "name": "APP", "value": "app" }
      ]
    }
  ]
}"#;
    fs::write(root.join("bunkerd.json"), manifest).unwrap();

    // 4. Direct library A/B/A determinism proof across warm realm resets
    let spec = load_world_spec(root, "bunkerd.json", None).expect("load spec");
    let mut world = BunkerdWorld::create(lib, &spec, 42, 30, "{}").expect("create world");
    let trace_a1 = world.run("").expect("run seed 42 (1)");
    assert!(!trace_a1.is_empty(), "expected non-empty JSONL trace");
    world.reset(99, 30, "{}").expect("reset seed 99");
    let trace_b = world.run("").expect("run seed 99");
    assert_ne!(trace_a1, trace_b, "seed 42 and seed 99 must diverge");
    world.reset(42, 30, "{}").expect("reset seed 42 (2)");
    let trace_a2 = world.run("").expect("run seed 42 (2)");
    assert_eq!(trace_a1, trace_a2, "A/B/A warm reset determinism violated");
    drop(world);

    // 5. Full `spock test` CLI run with `runtime = bunkerd`
    let spock_spec = r#"
struct State {
    free: 0..=3,
    held: 0..=3,
}

impl State {
    action init() -> State {
        State { free: 3, held: 0 }
    }

    action hold(self) -> State {
        require self.free > 0;
        State { free: self.free - 1, held: self.held + 1 }
    }

    action cancel(self) -> State {
        require self.held > 0;
        State { free: self.free + 1, held: self.held - 1 }
    }

    action next(self) -> State {
        any {
            self.hold(),
            self.cancel(),
        }
    }
}

fn conservation(s: State) -> Bool {
    s.free + s.held == 3
}

model Ledger {
    init = State::init;
    next = State::next;
    invariants = [conservation];
}

test bunkerd_do_ledger {
    model = Ledger;
    runtime = bunkerd;
    entry = "bunkerd.json";
    seeds = 10;
    steps = 30;
    coverage = strict;
}
"#;
    let spec_path = root.join("ledger.spock");
    fs::write(&spec_path, spock_spec).unwrap();

    let out = Command::new(spock_bin())
        .args(["test", "--local", "--json"])
        .arg(&spec_path)
        .current_dir(root)
        .output()
        .expect("run spock test");
    assert!(
        out.status.success(),
        "spock test (runtime = bunkerd) failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let rows: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("parse spock test JSON");
    let row = &rows[0];
    assert_eq!(row["passed"], true, "expected passed=true in JSON: {rows}");
    assert_eq!(row["seeds_run"], 10, "expected 10 seeds run in JSON: {rows}");
    assert_eq!(row["actions_covered"], 2, "expected 2/2 actions covered: {rows}");
    assert_eq!(row["fields_covered"], 2, "expected 2/2 fields covered: {rows}");

    // 6. Bug-catching E2E test: a buggy Durable Object that caches `held` in JS memory without
    //    persisting it to SQLite breaks conservation after `ctl.do.crash("BuggyDO", "primary")`!
    let buggy_worker_js = r#"
export class BuggyDO {
  constructor(ctx) {
    this.sql = ctx.storage.sql;
    this.sql.exec("CREATE TABLE IF NOT EXISTS ledger (k TEXT PRIMARY KEY, free INT NOT NULL)");
    const row = this.sql.exec("SELECT free FROM ledger WHERE k = 'main'").toArray()[0];
    if (!row) {
      this.sql.exec("INSERT INTO ledger (k, free) VALUES ('main', 3)");
    }
    // BUG: `held` lives only in volatile JS memory and is lost on DO crash/eviction!
    this.held = 0;
  }

  state() {
    const row = this.sql.exec("SELECT free FROM ledger WHERE k = 'main'").toArray()[0];
    return { free: Number(row.free), held: this.held };
  }

  async fetch(req) {
    const url = new URL(req.url);
    const s = this.state();
    if (url.pathname === "/state") return Response.json(s);
    if (url.pathname === "/hold") {
      if (s.free > 0) {
        this.sql.exec("UPDATE ledger SET free = ? WHERE k = 'main'", s.free - 1);
        this.held += 1;
      }
      return Response.json({ ok: s.free > 0, state: this.state() });
    }
    if (url.pathname === "/cancel") {
      if (this.held > 0) {
        this.sql.exec("UPDATE ledger SET free = ? WHERE k = 'main'", s.free + 1);
        this.held -= 1;
      }
      return Response.json({ ok: s.held > 0, state: this.state() });
    }
    return new Response("not found", { status: 404 });
  }
}

export default {
  async fetch(req, env) {
    return env.LEDGER.get(env.LEDGER.idFromName("primary")).fetch(req);
  },
};
"#;
    fs::write(root.join("buggy_worker.js"), buggy_worker_js).unwrap();
    let buggy_driver_js = r#"
import { ctl, rng, emitter } from "bunkerd:dst";

export default {
  async run(app, { steps }) {
    const init = await app.fetch("http://app/state").then((r) => r.json());
    emitter.init(init);
    for (let i = 0; i < steps; i++) {
      const op = rng.chancePct(60) ? "hold" : "cancel";
      if (i > 0 && rng.chancePct(30)) {
        ctl.do.crashAll();
      }
      const res = await app.fetch(`http://app/${op}`).then((r) => r.json());
      if (res.ok) {
        emitter.step(op === "hold" ? "State::hold" : "State::cancel", [], res.state);
      }
    }
  },
};
"#;
    fs::write(root.join("buggy_driver.js"), buggy_driver_js).unwrap();
    let buggy_manifest = r#"{
  "app_service": "app",
  "driver_service": "driver",
  "workers": [
    {
      "name": "app",
      "modules": [{ "path": "buggy_worker.js" }],
      "bindings": [{ "kind": "durable_object", "name": "LEDGER", "value": "BuggyDO" }]
    },
    {
      "name": "driver",
      "modules": [{ "path": "buggy_driver.js" }],
      "bindings": [{ "kind": "service", "name": "APP", "value": "app" }]
    }
  ]
}"#;
    fs::write(root.join("buggy_bunkerd.json"), buggy_manifest).unwrap();

    let buggy_spec = r#"
struct State {
    free: 0..=3,
    held: 0..=3,
}

impl State {
    action init() -> State { State { free: 3, held: 0 } }
    action hold(self) -> State {
        require self.free > 0;
        State { free: self.free - 1, held: self.held + 1 }
    }
    action cancel(self) -> State {
        require self.held > 0;
        State { free: self.free + 1, held: self.held - 1 }
    }
    action next(self) -> State { any { self.hold(), self.cancel() } }
}

fn conservation(s: State) -> Bool { s.free + s.held == 3 }

model Ledger {
    init = State::init;
    next = State::next;
    invariants = [conservation];
}

test bunkerd_do_crash_catches_bug {
    model = Ledger;
    runtime = bunkerd;
    entry = "buggy_bunkerd.json";
    seeds = 10;
    steps = 20;
    coverage = partial;
    expect = diverges;
}
"#;
    let buggy_spec_path = root.join("buggy_ledger.spock");
    fs::write(&buggy_spec_path, buggy_spec).unwrap();

    let buggy_out = Command::new(spock_bin())
        .args(["test", "--local", "--json"])
        .arg(&buggy_spec_path)
        .current_dir(root)
        .output()
        .expect("run buggy spock test");
    assert!(
        buggy_out.status.success(),
        "expected buggy DO crash test to catch diverges:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&buggy_out.stdout),
        String::from_utf8_lossy(&buggy_out.stderr),
    );
    let buggy_rows: serde_json::Value =
        serde_json::from_slice(&buggy_out.stdout).expect("parse buggy spock test JSON");
    let buggy_row = &buggy_rows[0];
    assert_eq!(
        buggy_row["passed"], true,
        "expected buggy DO crash test to match expect=diverges: {buggy_rows}"
    );
    assert_eq!(
        buggy_row["actual"], "diverges",
        "expected diverges in JSON: {buggy_rows}"
    );
    assert_eq!(
        buggy_row["failed_seed"], 0,
        "expected failed_seed=0 in JSON: {buggy_rows}"
    );

    // 7. Parallel multi-thread sweep over 50 seeds verifies M:N multi-thread isolation + speed
    let parallel_out = Command::new(spock_bin())
        .args(["test", "--local", "--json", "--seeds", "50"])
        .arg(&spec_path)
        .current_dir(root)
        .output()
        .expect("run parallel spock test");
    assert!(
        parallel_out.status.success(),
        "parallel 50-seed spock test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&parallel_out.stdout),
        String::from_utf8_lossy(&parallel_out.stderr),
    );
    let par_rows: serde_json::Value =
        serde_json::from_slice(&parallel_out.stdout).expect("parse parallel JSON");
    assert_eq!(par_rows[0]["passed"], true, "parallel test failed: {par_rows}");
    assert_eq!(par_rows[0]["seeds_run"], 50, "expected 50 seeds run: {par_rows}");
    eprintln!(
        "LIVE bunkerd 50-seed parallel sweep: {:.3}s ({:.1} seeds/sec)",
        par_rows[0]["seconds"].as_f64().unwrap_or(0.0),
        par_rows[0]["seeds_per_sec"].as_f64().unwrap_or(0.0),
    );

    // 8. Nested subdirectory spec (`dst/sub/nested.spock`) resolves `entry = "bunkerd.json"`
    //    relative to the `.spock` file's parent directory even when invoked from repo root.
    let nested_dir = root.join("dst").join("sub");
    fs::create_dir_all(&nested_dir).unwrap();
    fs::write(nested_dir.join("worker.js"), worker_js).unwrap();
    fs::write(nested_dir.join("driver.js"), driver_js).unwrap();
    fs::write(nested_dir.join("bunkerd.json"), manifest).unwrap();
    let nested_spec = nested_dir.join("nested.spock");
    fs::write(&nested_spec, spock_spec).unwrap();
    let nested_out = Command::new(spock_bin())
        .args(["test", "--local", "--json", "--seeds", "2"])
        .arg(&nested_spec)
        .current_dir(root)
        .output()
        .expect("run nested spock test");
    assert!(
        nested_out.status.success(),
        "nested spec relative entry resolution failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&nested_out.stdout),
        String::from_utf8_lossy(&nested_out.stderr),
    );
}
