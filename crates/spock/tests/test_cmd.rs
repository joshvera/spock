//! End-to-end tests for `spock test`:
//! - `test name { .. }` discovery, inheritance (`..base;`), formatting (`spock fmt`), and filters
//! - `mode = trace` (persistent deterministic simulation workers for Python and JS/Bun)
//! - `mode = drive` (closed-loop model-driven testing with automatic `ddmin` shrinking)
//! - strict coverage gates, ghost-field exclusion, negative expectations, and `--seed` replay

use std::{fs, path::Path, process::Command};

use serde_json::Value;

fn spock_bin() -> &'static str {
    env!("CARGO_BIN_EXE_spock")
}

struct RunOut {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run_spock(dir: &Path, args: &[&str]) -> RunOut {
    let out = Command::new(spock_bin()).current_dir(dir).args(args).output().expect("spawn spock");
    RunOut {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

const LEDGER_BASE: &str = r#"
struct State {
    available: Int,
    reserved: Int,
    #ever_reserved: Bool,
}

impl State {
    action init() -> State {
        State { available: 4, reserved: 0, #ever_reserved: false }
    }

    action reserve(self) -> State {
        require self.available > 0;
        State {
            available: self.available - 1,
            reserved: self.reserved + 1,
            #ever_reserved: true,
        }
    }

    action release(self) -> State {
        require self.reserved > 0;
        State {
            ..self,
            available: self.available + 1,
            reserved: self.reserved - 1,
        }
    }

    action next(self) -> State {
        any {
            self.reserve(),
            self.release(),
        }
    }

    fn conserved(self) -> Bool {
        self.available + self.reserved == 4
    }

    fn nonnegative(self) -> Bool {
        self.available >= 0 && self.reserved >= 0
    }
}

model ledger {
    init = State::init;
    next = State::next;
    invariants = [State::conserved, State::nonnegative];
    deadlock = false;
}
"#;

const PY_TRACE_WORKER_GOOD: &str = r#"
def run(ctx):
    avail = 4
    res = 0
    ctx.init({"available": avail, "reserved": res})
    for _ in range(ctx.steps):
        if avail > 0 and (res == 0 or ctx.int(2) == 0):
            avail -= 1
            res += 1
            ctx.step("reserve", {"available": avail, "reserved": res})
        elif res > 0:
            avail += 1
            res -= 1
            ctx.step("release", {"available": avail, "reserved": res})
"#;

const PY_TRACE_WORKER_BUGGY: &str = r#"
def run(ctx):
    avail = 4
    res = 0
    ctx.init({"available": avail, "reserved": res})
    for i in range(ctx.steps):
        if i == 2 and avail > 0:
            # Bug: drops a unit on reserve (violates conservation / diverges).
            avail -= 1
            ctx.step("reserve", {"available": avail, "reserved": res})
            return
        if avail > 0:
            avail -= 1
            res += 1
            ctx.step("reserve", {"available": avail, "reserved": res})
"#;

const PY_TRACE_WORKER_PARTIAL_COV: &str = r#"
def run(ctx):
    avail = 4
    res = 0
    ctx.init({"available": avail, "reserved": res})
    # Only ever reserves, never releases -> fails strict action coverage.
    if avail > 0:
        avail -= 1
        res += 1
        ctx.step("reserve", {"available": avail, "reserved": res})
"#;

const PY_DRIVE_HARNESS: &str = r#"
import json, sys

buggy = "--buggy" in sys.argv
unguarded = "--unguarded" in sys.argv
avail = 4
res = 0

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    op = msg["op"]
    if op == "quit":
        break
    if op == "reset":
        avail = 4
        res = 0
        print(json.dumps({"state": {"available": avail, "reserved": res}}), flush=True)
    elif op == "step":
        action = msg["action"].split("::")[-1]
        if action == "reserve":
            if not unguarded and avail <= 0:
                print(json.dumps({"error": "no available units"}), flush=True)
                continue
            avail -= 1
            # Bug: when reserving down to 1 available, lose a unit!
            if buggy and avail == 1:
                pass
            else:
                res += 1
        elif action == "release":
            if not unguarded and res <= 0:
                print(json.dumps({"error": "no reserved units"}), flush=True)
                continue
            avail += 1
            res -= 1
        print(json.dumps({"state": {"available": avail, "reserved": res}}), flush=True)
"#;

const JS_TRACE_WORKER_GOOD: &str = r#"
export function run(ctx) {
  let available = 4;
  let reserved = 0;
  ctx.init({ available, reserved });
  for (let i = 0; i < ctx.steps; i++) {
    if (available > 0 && (reserved === 0 || ctx.int(2) === 0)) {
      available -= 1;
      reserved += 1;
      ctx.step("reserve", { available, reserved });
    } else if (reserved > 0) {
      available += 1;
      reserved -= 1;
      ctx.step("release", { available, reserved });
    }
  }
}
"#;

#[test]
fn spock_test_list_fmt_and_trace_mode_python_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("spec")).unwrap();
    fs::write(dir.path().join("worker_good.py"), PY_TRACE_WORKER_GOOD).unwrap();
    fs::write(dir.path().join("worker_buggy.py"), PY_TRACE_WORKER_BUGGY).unwrap();
    fs::write(dir.path().join("worker_partial.py"), PY_TRACE_WORKER_PARTIAL_COV).unwrap();

    let spec = format!(
        r#"{LEDGER_BASE}
test py_good {{
    model = ledger;
    runtime = python;
    entry = "worker_good.py";
    seeds = 15;
    steps = 12;
    faults = {{ drop: 10, reorder: 20 }};
    coverage = strict;
}}

test py_buggy_expected {{
    ..py_good;
    entry = "worker_buggy.py";
    seeds = 5;
    expect = diverges;
}}

test py_partial_cov_expected {{
    ..py_good;
    entry = "worker_partial.py";
    seeds = 5;
    expect = coverage;
}}
"#
    );
    fs::write(dir.path().join("spec/ledger.spock"), &spec).unwrap();

    // 1. Formatting a spec with `test` blocks succeeds cleanly.
    let fmt = run_spock(dir.path(), &["fmt", "spec/ledger.spock"]);
    assert_eq!(fmt.code, 0, "fmt failed:\n{}\n{}", fmt.stdout, fmt.stderr);

    // 2. `--list --json` discovers all 3 tests with inherited settings.
    let listed = run_spock(dir.path(), &["test", "--list", "--json"]);
    assert_eq!(listed.code, 0, "{}{}", listed.stdout, listed.stderr);
    let items: Vec<Value> = serde_json::from_str(&listed.stdout).expect("list json");
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["name"], "py_good");
    assert_eq!(items[0]["mode"], "dst");
    assert_eq!(items[0]["runtime"], "python");
    assert_eq!(items[0]["faults"]["drop"], 10);
    assert_eq!(items[1]["name"], "py_buggy_expected");
    assert_eq!(items[1]["expect"], "diverges");
    assert_eq!(items[2]["expect"], "coverage");

    // 3. Running all 3 tests passes (good passes strict coverage ignoring ghost `#ever_reserved`,
    //    buggy matches `expect = diverges`, partial matches `expect = coverage`).
    let run = run_spock(dir.path(), &["test", "--json"]);
    assert_eq!(run.code, 0, "spock test failed:\n{}\n{}", run.stdout, run.stderr);
    let results: Vec<Value> = serde_json::from_str(&run.stdout).expect("results json");
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["passed"], true);
    assert_eq!(results[0]["seeds_run"], 15);
    assert_eq!(results[0]["actions_covered"], 2);
    assert_eq!(results[0]["actions_total"], 2);
    assert_eq!(results[0]["fields_covered"], 2);
    assert_eq!(results[0]["fields_total"], 2);
    assert_eq!(results[1]["passed"], true);
    assert_eq!(results[1]["actual"], "diverges");
    assert_eq!(results[2]["passed"], true);
    assert_eq!(results[2]["actual"], "coverage");

    // 4. Single-seed replay `--seed 7` runs exactly 1 seed.
    let replay = run_spock(dir.path(), &["test", "--filter", "py_good", "--seed", "7", "--json"]);
    assert_eq!(replay.code, 0, "{}{}", replay.stdout, replay.stderr);
    let replay_res: Vec<Value> = serde_json::from_str(&replay.stdout).unwrap();
    assert_eq!(replay_res.len(), 1);
    assert_eq!(replay_res[0]["seeds_run"], 1);
}

#[test]
fn spock_test_drive_mode_passes_and_shrinks_buggy_implementation() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("spec")).unwrap();
    fs::write(dir.path().join("driver.py"), PY_DRIVE_HARNESS).unwrap();

    let spec = format!(
        r#"{LEDGER_BASE}
test drive_good {{
    model = ledger;
    mode = drive;
    runtime = python;
    entry = "driver.py";
    strategy = coverage;
    seeds = 6;
    steps = 12;
    coverage = strict;
}}

test drive_buggy {{
    ..drive_good;
    strategy = random;
    args = ["--buggy"];
    seeds = 20;
    steps = 25;
    shrink = true;
}}
"#
    );
    fs::write(dir.path().join("spec/drive.spock"), &spec).unwrap();

    // 1. `drive_good` passes strict coverage across all 6 runs.
    let good = run_spock(dir.path(), &["test", "--filter", "drive_good", "--json"]);
    assert_eq!(good.code, 0, "{}{}", good.stdout, good.stderr);
    let good_res: Vec<Value> = serde_json::from_str(&good.stdout).unwrap();
    assert_eq!(good_res.len(), 1);
    assert_eq!(good_res[0]["mode"], "drive");
    assert_eq!(good_res[0]["passed"], true);
    assert_eq!(good_res[0]["actions_covered"], 2);
    assert_eq!(good_res[0]["fields_covered"], 2);

    // 2. `drive_buggy` fails (since `expect = ok` default), shrinks via ddmin to exact 3-step
    //    minimal reproducer (never bogus 1-step "not enabled"), reports real prefix coverage
    //    and original_steps, and emits replay cmd.
    let buggy = run_spock(dir.path(), &["test", "--filter", "drive_buggy", "--json"]);
    assert_eq!(buggy.code, 1, "expected failure exit 1:\n{}\n{}", buggy.stdout, buggy.stderr);
    let buggy_res: Vec<Value> = serde_json::from_str(&buggy.stdout).unwrap();
    assert_eq!(buggy_res.len(), 1);
    assert_eq!(buggy_res[0]["passed"], false);
    assert_eq!(buggy_res[0]["actual"], "diverges");
    assert!(
        buggy_res[0]["fields_total"].as_u64() == Some(2)
            && buggy_res[0]["fields_covered"].as_u64() == Some(2),
        "expected real prefix field coverage on failure, got: {}",
        buggy_res[0]
    );
    assert!(
        buggy_res[0]["shrunk_steps"].as_u64() == Some(3),
        "expected ddmin to shrink cleanly to exact 3 steps (reserve x3), got: {}",
        buggy_res[0]
    );
    assert!(
        buggy_res[0]["detail"].as_str().is_some_and(|d| !d.contains("isn't enabled")),
        "ddmin must not shrink into a bogus disabled-action error: {}",
        buggy_res[0]
    );
    assert!(
        buggy_res[0]["replay"]
            .as_str()
            .is_some_and(|s| s.contains("spock test") && s.contains("--seed")),
        "missing replay command: {}",
        buggy_res[0]
    );

    // 3. Default `strategy = coverage` must NOT get trapped in a 2-state reserve<->release cycle:
    //    it must reach depth 3 (available == 1) and catch the buggy unguarded driver too!
    let cov_spec = format!(
        r#"{LEDGER_BASE}
test drive_cov_buggy_unguarded {{
    model = ledger;
    mode = drive;
    runtime = python;
    entry = "driver.py";
    args = ["--buggy", "--unguarded"];
    strategy = coverage;
    seeds = 15;
    steps = 25;
    shrink = true;
}}
"#
    );
    fs::write(dir.path().join("spec/cov_buggy.spock"), &cov_spec).unwrap();
    let cov_buggy = run_spock(dir.path(), &["test", "spec/cov_buggy.spock", "--json"]);
    assert_eq!(
        cov_buggy.code, 1,
        "strategy=coverage must catch depth-3 bug instead of oscillating:\n{}\n{}",
        cov_buggy.stdout, cov_buggy.stderr
    );
    let cov_res: Vec<Value> = serde_json::from_str(&cov_buggy.stdout).unwrap();
    assert_eq!(cov_res[0]["actual"], "diverges");
    assert_eq!(
        cov_res[0]["shrunk_steps"].as_u64(),
        Some(3),
        "unguarded driver must still shrink to exact 3-step conservation bug (never 1-step disabled release): {}",
        cov_res[0]
    );
    assert!(
        cov_res[0]["detail"].as_str().is_some_and(|d| !d.contains("isn't enabled")),
        "ddmin sent a disabled action to unguarded driver: {}",
        cov_res[0]
    );
}

#[test]
fn spock_test_trace_mode_js_runtime() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("spec")).unwrap();
    fs::write(dir.path().join("worker.mjs"), JS_TRACE_WORKER_GOOD).unwrap();

    let spec = format!(
        r#"{LEDGER_BASE}
test js_good {{
    model = ledger;
    runtime = js;
    entry = "worker.mjs";
    seeds = 10;
    steps = 10;
    coverage = strict;
}}
"#
    );
    fs::write(dir.path().join("spec/js.spock"), &spec).unwrap();

    let run = run_spock(dir.path(), &["test", "--runtime", "js", "--json"]);
    assert_eq!(run.code, 0, "js spock test failed:\n{}\n{}", run.stdout, run.stderr);
    let results: Vec<Value> = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["passed"], true);
    assert_eq!(results[0]["seeds_run"], 10);
    assert_eq!(results[0]["actions_covered"], 2);
}

const PY_F0022_DRIVER: &str = r#"
import json, sys

mode = sys.argv[1] if len(sys.argv) > 1 else "good"
avail = 4
res = 0

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    op = msg["op"]
    if op == "quit":
        break
    if op == "reset":
        avail = 4
        res = 0
        print(json.dumps({"state": {"available": avail, "reserved": res}}), flush=True)
    elif op == "step":
        action = msg["action"].split("::")[-1]
        if mode == "refuse_enabled" and action == "reserve" and avail == 4:
            print(json.dumps({"outcome": "refused", "state": {"available": avail, "reserved": res}}), flush=True)
            continue
        if action == "reserve":
            if avail <= 0:
                if mode == "accept_disabled":
                    avail -= 1
                    res += 1
                    print(json.dumps({"outcome": "took", "state": {"available": avail, "reserved": res}}), flush=True)
                elif mode == "mutate_on_refuse":
                    avail -= 1
                    print(json.dumps({"outcome": "refused", "state": {"available": avail, "reserved": res}}), flush=True)
                else:
                    print(json.dumps({"outcome": "refused", "state": {"available": avail, "reserved": res}}), flush=True)
                continue
            avail -= 1
            res += 1
            if mode == "bad_saw":
                # Final state is legal, but transient mid-call state drops a unit!
                print(json.dumps({
                    "outcome": "took",
                    "state": {"available": avail, "reserved": res},
                    "saw": [{"available": avail, "reserved": res - 1}],
                }), flush=True)
            else:
                print(json.dumps({"outcome": "took", "state": {"available": avail, "reserved": res}}), flush=True)
        elif action == "release":
            if res <= 0:
                if mode == "accept_disabled":
                    avail += 1
                    res -= 1
                    print(json.dumps({"outcome": "took", "state": {"available": avail, "reserved": res}}), flush=True)
                elif mode == "mutate_on_refuse":
                    avail += 1
                    print(json.dumps({"outcome": "refused", "state": {"available": avail, "reserved": res}}), flush=True)
                else:
                    print(json.dumps({"outcome": "refused", "state": {"available": avail, "reserved": res}}), flush=True)
                continue
            avail += 1
            res -= 1
            print(json.dumps({"outcome": "took", "state": {"available": avail, "reserved": res}}), flush=True)
"#;

#[test]
fn spock_test_f0022_refusal_probes_refused_enabled_and_midcall_saw() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("spec")).unwrap();
    fs::write(dir.path().join("f0022_driver.py"), PY_F0022_DRIVER).unwrap();

    let spec = format!(
        r#"{LEDGER_BASE}
test f0022_good {{
    model = ledger;
    mode = drive;
    runtime = python;
    entry = "f0022_driver.py";
    args = ["good"];
    disabled_every = 2;
    seeds = 8;
    steps = 16;
    coverage = strict;
}}

test f0022_accepts_disabled {{
    ..f0022_good;
    args = ["accept_disabled"];
    expect = diverges;
}}

test f0022_mutates_on_refuse {{
    ..f0022_good;
    args = ["mutate_on_refuse"];
    expect = diverges;
}}

test f0022_refuses_enabled {{
    ..f0022_good;
    args = ["refuse_enabled"];
    expect = refused_enabled;
}}

test f0022_bad_midcall_saw {{
    ..f0022_good;
    args = ["bad_saw"];
    disabled_every = 0;
    expect = diverges;
}}
"#
    );
    fs::write(dir.path().join("spec/f0022.spock"), &spec).unwrap();

    let run = run_spock(dir.path(), &["test", "spec/f0022.spock", "--json"]);
    assert_eq!(run.code, 0, "F0022 suite failed:\n{}\n{}", run.stdout, run.stderr);
    let results: Vec<Value> = serde_json::from_str(&run.stdout).expect("f0022 json");
    assert_eq!(results.len(), 5);
    assert_eq!(results[0]["name"], "f0022_good");
    assert_eq!(results[0]["passed"], true);
    assert_eq!(results[1]["actual"], "diverges");
    assert_eq!(results[1]["passed"], true);
    assert_eq!(results[2]["actual"], "diverges");
    assert_eq!(results[2]["passed"], true);
    assert_eq!(results[3]["actual"], "refused_enabled");
    assert_eq!(results[3]["passed"], true);
    assert_eq!(results[4]["actual"], "diverges");
    assert_eq!(results[4]["passed"], true);
}
