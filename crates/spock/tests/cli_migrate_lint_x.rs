use std::process::Command;

fn spock() -> Command {
    Command::new(env!("CARGO_BIN_EXE_spock"))
}

const SAMPLE_SPOCK: &str = r#"
struct State {
    x: 0..=3,
}

impl State {
    action init() -> State {
        State { x: 0 }
    }

    action inc(self) -> State {
        require self.x < 3;
        Self { x: self.x + 1 }
    }

    action next(self) -> State {
        self.inc()
    }

    fn bounded(self) -> Bool {
        self.x <= 3
    }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::bounded];
    deadlock = false;
}
"#;

const SAMPLE_TLA: &str = r#"
---- MODULE Counter ----
EXTENDS Naturals
VARIABLE x

Init == x = 0
Next == x < 3 /\ x' = x + 1
Inv == x <= 3
====
"#;

const SAMPLE_CFG: &str = "INIT Init\nNEXT Next\nINVARIANT Inv\n";

const SAMPLE_QUINT: &str = r#"
module Counter {
  var x: int

  action init = { x' = 0 }
  action step = all {
    x < 3,
    x' = x + 1,
  }
  val inv = x <= 3
}
"#;

#[test]
fn spock_migrate_bidirectional_cli_flags_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let spock_path = dir.path().join("counter.spock");
    let tla_path = dir.path().join("Counter.tla");
    let cfg_path = dir.path().join("Counter.cfg");
    let qnt_path = dir.path().join("counter.qnt");
    std::fs::write(&spock_path, SAMPLE_SPOCK).unwrap();
    std::fs::write(&tla_path, SAMPLE_TLA).unwrap();
    std::fs::write(&cfg_path, SAMPLE_CFG).unwrap();
    std::fs::write(&qnt_path, SAMPLE_QUINT).unwrap();

    // 1. Export .spock -> TLA+ to stdout (inferred)
    let out = spock().args(["migrate", spock_path.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("MODULE"), "stdout:\n{stdout}");

    // 2. Export .spock -> TLA+ to files (-o + --cfg-output) and --json
    let out_tla = dir.path().join("Exported.tla");
    let out_cfg = dir.path().join("ExportedCustom.cfg");
    let out = spock()
        .args([
            "migrate",
            spock_path.to_str().unwrap(),
            "--to",
            "tla",
            "-o",
            out_tla.to_str().unwrap(),
            "--cfg-output",
            out_cfg.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(out_tla.exists());
    assert!(out_cfg.exists());

    let out_json = spock()
        .args(["migrate", spock_path.to_str().unwrap(), "--to", "tla", "--json"])
        .output()
        .unwrap();
    assert!(out_json.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&out_json.stdout).unwrap();
    assert_eq!(parsed["target"], "tla");
    assert!(parsed["code"].as_str().unwrap().contains("MODULE"));

    // 3. Export .spock -> Quint inferred from -o .qnt, plus --json
    let out_qnt = dir.path().join("exported.qnt");
    let out = spock()
        .args(["migrate", spock_path.to_str().unwrap(), "-o", out_qnt.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(std::fs::read_to_string(&out_qnt).unwrap().contains("module "));

    let out_qjson = spock()
        .args(["migrate", spock_path.to_str().unwrap(), "--to", "quint", "--json"])
        .output()
        .unwrap();
    assert!(out_qjson.status.success());
    let qparsed: serde_json::Value = serde_json::from_slice(&out_qjson.stdout).unwrap();
    assert_eq!(qparsed["target"], "quint");

    // 4. Import .tla + .cfg -> .spock (stdout, -o, --no-opt, --keep-typeok, --json)
    let migrated_spock = dir.path().join("from_tla.spock");
    let out = spock()
        .args([
            "migrate",
            tla_path.to_str().unwrap(),
            cfg_path.to_str().unwrap(),
            "-o",
            migrated_spock.to_str().unwrap(),
            "--model",
            "tla_m",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(std::fs::read_to_string(&migrated_spock).unwrap().contains("model tla_m"));

    let out_tla_json = spock()
        .args(["migrate", tla_path.to_str().unwrap(), "--no-opt", "--keep-typeok", "--json"])
        .output()
        .unwrap();
    assert!(out_tla_json.status.success());
    let imp: serde_json::Value = serde_json::from_slice(&out_tla_json.stdout).unwrap();
    assert_eq!(imp["target"], "spock");

    // 5. Import .qnt -> .spock
    let out_qimp =
        spock().args(["migrate", qnt_path.to_str().unwrap(), "--json"]).output().unwrap();
    assert!(out_qimp.status.success(), "stderr: {}", String::from_utf8_lossy(&out_qimp.stderr));
    let qimp: serde_json::Value = serde_json::from_slice(&out_qimp.stdout).unwrap();
    assert_eq!(qimp["target"], "spock");

    // 6. Error paths
    let bad1 =
        spock().args(["migrate", spock_path.to_str().unwrap(), "--to", "spock"]).output().unwrap();
    assert!(!bad1.status.success());

    let bad2 =
        spock().args(["migrate", tla_path.to_str().unwrap(), "--to", "quint"]).output().unwrap();
    assert!(!bad2.status.success());

    let bad3 = spock().args(["migrate", "/nonexistent/nope.tla"]).output().unwrap();
    assert!(!bad3.status.success());
}

#[test]
fn spock_lint_cli_clean_findings_verbose_measure_json_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let clean_path = dir.path().join("clean.spock");
    std::fs::write(&clean_path, SAMPLE_SPOCK).unwrap();

    // Spec with lint findings: dead action + undeclared symmetry + negative-test model + abstract model
    let noisy_spec = r#"
type Node;

struct State {
    active: Set<Node>,
    x: 0..=2,
}

impl State {
    action init() -> State {
        State { active: {}, x: 0 }
    }

    action join(self, n: Node) -> State {
        require !(n in self.active);
        Self { ..self, active: self.active | {n} }
    }

    action impossible(self) -> State {
        require self.x > 5;
        Self { ..self, x: 1 }
    }

    action next(self) -> State {
        any {
            any n: Node { self.join(n) },
            self.impossible(),
        }
    }

    fn ok(self) -> Bool {
        self.x <= 2
    }

    fn fails(self) -> Bool {
        self.active.is_empty()
    }
}

model noisy {
    type Node = {a, b};
    init = State::init;
    next = State::next;
    invariants = [State::ok];
    deadlock = false;
}

model neg {
    type Node = {a, b};
    init = State::init;
    next = State::next;
    invariants = [State::fails];
    expect = invariant(State::fails);
    deadlock = false;
}

model unbounded {
    init = State::init;
    next = State::next;
    invariants = [State::ok];
}
"#;
    let noisy_path = dir.path().join("noisy.spock");
    std::fs::write(&noisy_path, noisy_spec).unwrap();

    let broken_path = dir.path().join("broken.spock");
    std::fs::write(&broken_path, "struct Bad { x: UnknownType }").unwrap();

    // 1. Clean spec: default, --quiet, --json
    for extra in [&[][..], &["--quiet"][..], &["--json"][..]] {
        let mut cmd = spock();
        cmd.arg("lint").arg(&clean_path).args(extra);
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    }

    // 2. Noisy spec: --verbose + --measure 500, --no-search, and --json
    let out_v = spock()
        .args(["lint", noisy_path.to_str().unwrap(), "--verbose", "--measure", "500"])
        .output()
        .unwrap();
    assert!(out_v.status.success(), "stderr: {}", String::from_utf8_lossy(&out_v.stderr));
    let txt = String::from_utf8_lossy(&out_v.stdout);
    assert!(txt.contains("dead-action") || txt.contains("symmetry-undeclared"), "stdout:\n{txt}");

    let out_ns = spock()
        .args(["lint", noisy_path.to_str().unwrap(), "--no-search", "--json"])
        .output()
        .unwrap();
    assert!(out_ns.status.success());
    let json_lines: Vec<serde_json::Value> = String::from_utf8_lossy(&out_ns.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(json_lines.len(), 3);

    // 3. Broken spec fails in both plain and --json modes
    for extra in [&[][..], &["--json"][..]] {
        let mut cmd = spock();
        cmd.arg("lint").arg(&broken_path).args(extra);
        let out = cmd.output().unwrap();
        assert!(!out.status.success());
    }
}

#[test]
fn spock_x_subcommands_ir_dump_smt_memory_and_types() {
    let dir = tempfile::tempdir().unwrap();
    let spec_path = dir.path().join("counter.spock");
    std::fs::write(&spec_path, SAMPLE_SPOCK).unwrap();

    // `spock x ir` and `spock x ir --symbolic`
    let out_ir = spock().args(["x", "ir", spec_path.to_str().unwrap()]).output().unwrap();
    assert!(out_ir.status.success(), "stderr: {}", String::from_utf8_lossy(&out_ir.stderr));

    let out_ir_sym =
        spock().args(["x", "ir", "--symbolic", spec_path.to_str().unwrap()]).output().unwrap();
    assert!(out_ir_sym.status.success());

    // `spock x dump-smt` (inductive) and `spock x dump-smt --symbolic --depth 2`
    let out_smt = spock().args(["x", "dump-smt", spec_path.to_str().unwrap()]).output().unwrap();
    assert!(out_smt.status.success(), "stderr: {}", String::from_utf8_lossy(&out_smt.stderr));
    assert!(
        String::from_utf8_lossy(&out_smt.stdout).contains("(check-sat)")
            || String::from_utf8_lossy(&out_smt.stderr).contains("check-sat")
            || !out_smt.stdout.is_empty()
    );

    let out_smt_sym = spock()
        .args(["x", "dump-smt", "--symbolic", "--depth", "2", spec_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out_smt_sym.status.success());

    // `spock x memory` and `spock x memory --json`
    let out_mem = spock().args(["x", "memory"]).output().unwrap();
    assert!(out_mem.status.success());
    assert!(String::from_utf8_lossy(&out_mem.stdout).contains("host total"));

    let out_mem_json = spock().args(["x", "memory", "--json"]).output().unwrap();
    assert!(out_mem_json.status.success());
    let mem: serde_json::Value = serde_json::from_slice(&out_mem_json.stdout).unwrap();
    assert!(mem["total_bytes"].is_number());

    // `spock x types`
    let out_types = spock().args(["x", "types", spec_path.to_str().unwrap()]).output().unwrap();
    assert!(out_types.status.success(), "stderr: {}", String::from_utf8_lossy(&out_types.stderr));
    assert!(String::from_utf8_lossy(&out_types.stdout).contains("interface"));
}

#[test]
fn lint_dead_action_downgrades_to_note_when_sibling_model_takes_it_issue_77() {
    let dir = tempfile::tempdir().unwrap();
    let spec = r#"
const ALLOW_BAD: Bool;

struct State {
    ok: Bool,
}

impl State {
    action init() -> State {
        State { ok: true }
    }

    action good_step(self) -> State {
        Self { ok: true }
    }

    action bad_step(self) -> State {
        require ALLOW_BAD;
        Self { ok: false }
    }

    action next(self) -> State {
        any {
            self.good_step(),
            self.bad_step(),
        }
    }

    fn always_ok(self) -> Bool {
        self.ok
    }
}

model base {
    const ALLOW_BAD = false;
    init = State::init;
    next = State::next;
    invariants = [State::always_ok];
}

model mutant {
    ..base;
    const ALLOW_BAD = true;
    expect = invariant(State::always_ok);
}
"#;
    let spec_path = dir.path().join("dead_action_repro.spock");
    std::fs::write(&spec_path, spec).unwrap();

    let out = spock().args(["lint", spec_path.to_str().unwrap(), "--json"]).output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let reports: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let base = reports.iter().find(|r| r["model"] == "base").expect("base report");
    let dead = base["lints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["code"] == "dead-action")
        .expect("dead-action finding on base");
    assert_eq!(dead["severity"], "note", "dead-action must be downgraded to note: {dead}");
    assert_eq!(dead["class"], "configuration");
    assert!(
        dead["message"].as_str().unwrap().contains("model mutant takes it"),
        "expected sibling model name in message: {dead}"
    );
}

#[test]
fn lint_dead_arm_downgrades_across_use_with_root_issue_73() {
    let dir = tempfile::tempdir().unwrap();
    let lib = r#"
type Guard = | SideGuard | OtherGuard

const MUTED: Set<Guard>;

impl Guard {
    fn kept(self) -> Bool {
        !(self in MUTED)
    }
}

type Pc = | Start | Left | Right

struct State {
    pc: Pc,
}

impl State {
    action init() -> State {
        State { pc: Start }
    }

    fn side() -> Pc {
        if SideGuard.kept() { Left } else { Right }
    }

    action step(self) -> State {
        require self.pc == Start;
        State { pc: State::side() }
    }

    action next(self) -> State {
        self.step()
    }

    fn neverRight(self) -> Bool {
        self.pc != Right
    }
}
"#;
    let scenario = r#"
use lib as l {
    const MUTED = MUTED;
}

const MUTED: Set<l::Guard>;

model kept {
    const MUTED = {};
    init = l::State::init;
    next = l::State::next;
    deadlock = false;
}

model muted {
    ..kept;
    const MUTED = {l::SideGuard};
    invariants = [l::State::neverRight];
    expect = invariant(l::State::neverRight);
}
"#;
    std::fs::create_dir_all(dir.path().join("models")).unwrap();
    std::fs::write(dir.path().join("lib.spock"), lib).unwrap();
    std::fs::write(dir.path().join("models/scenario.spock"), scenario).unwrap();

    let out = spock()
        .current_dir(dir.path())
        .args(["lint", "models", "--root", ".", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let reports: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let kept = reports.iter().find(|r| r["model"] == "kept").expect("kept report");
    let dead = kept["lints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["code"] == "dead-arm")
        .expect("dead-arm finding on kept");
    assert_eq!(dead["severity"], "note", "dead-arm across use must be downgraded to note: {dead}");
    assert_eq!(dead["class"], "configuration");
    assert!(
        dead["message"].as_str().unwrap().contains("model muted takes it"),
        "expected sibling model muted in message: {dead}"
    );
}
