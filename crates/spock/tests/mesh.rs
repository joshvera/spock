//! Integration tests for peer-to-peer SWIM-lite gossip clustering in `spockd`.

use std::{
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use spock_cli::daemon::mesh::{
    MeshHandle, MeshOptions, NodeCapabilities, PeerStatus, spawn_mesh_server,
};

const COUNTER_SPEC: &[u8] = br#"
struct State {
    count: Int,
}

impl State {
    action init() -> State {
        State { count: 0 }
    }
    action inc(self) -> State {
        require self.count < 5;
        State { count: self.count + 1 }
    }
    action dec(self) -> State {
        require self.count > 0;
        State { count: self.count - 1 }
    }
    action next(self) -> State {
        any { self.inc(), self.dec() }
    }
    fn in_bounds(self) -> Bool {
        self.count >= 0 && self.count <= 5
    }
}

model counter {
    init = State::init;
    next = State::next;
    invariants = [State::in_bounds];
    deadlock = false;
}

test failing_on_17 {
    model = counter;
    mode = dst;
    runtime = js;
    entry = "sim.mjs";
    seeds = 32;
    steps = 10;
    coverage = strict;
}
"#;

const COUNTER_SIM: &[u8] = br#"
export function run(ctx) {
  let count = 0;
  ctx.init({ count });
  for (let i = 0; i < ctx.steps; i++) {
    if (ctx.seed === 17 && i === 3) {
      count += 2;
      ctx.step("inc", { count });
      return;
    }
    if (count < 5 && (count === 0 || ctx.chance(55))) {
      count += 1;
      ctx.step("inc", { count });
    } else if (count > 0) {
      count -= 1;
      ctx.step("dec", { count });
    }
  }
}
"#;

fn spock_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_spock"))
}

fn spawn_test_node(
    base_dir: &std::path::Path,
    node_id: &str,
    token: &str,
    tags: Vec<String>,
    spock_version_override: Option<&str>,
    initial_peers: Vec<String>,
) -> MeshHandle {
    let mut opts = MeshOptions::with_defaults("127.0.0.1:0".to_owned(), token.to_owned());
    opts.node_id = node_id.to_owned();
    opts.slots = 4;
    opts.tags = tags.clone();
    opts.initial_peers = initial_peers;
    opts.state_dir = base_dir.join(format!("state-{node_id}"));
    opts.cas_dir = base_dir.join(format!("cas-{node_id}"));
    opts.spock_bin = spock_bin();
    opts.gossip_interval = Duration::from_millis(80);
    opts.suspect_after = Duration::from_millis(300);
    opts.dead_after = Duration::from_millis(700);
    if let Some(ver) = spock_version_override {
        opts.capabilities_override = Some(NodeCapabilities {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            cores: 4,
            spock_version: ver.to_owned(),
            spock_dst_wasm_version: None,
            protocol_version: 1,
            gpu: false,
            has_z3: false,
            has_docker: false,
            tags,
        });
    }
    spawn_mesh_server(opts).expect("spawn mesh node")
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    pred()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .into()
}

#[test]
fn p2p_gossip_converges_survives_seed_failure_and_rejoins_on_reboot() {
    let tmp = tempfile::tempdir().unwrap();
    let token = "spk_test_cluster_secret";

    // Start 3 independent peer nodes:
    // B joins A; C joins B (never contacts A directly!).
    let node_a = spawn_test_node(tmp.path(), "node-a", token, vec!["alpha".into()], None, vec![]);
    let url_a = node_a.advertise_url().to_owned();

    let node_b = spawn_test_node(
        tmp.path(),
        "node-b",
        token,
        vec!["beta".into()],
        None,
        vec![url_a.clone()],
    );
    let url_b = node_b.advertise_url().to_owned();

    let node_c = spawn_test_node(
        tmp.path(),
        "node-c",
        token,
        vec!["gamma".into()],
        None,
        vec![url_b.clone()],
    );
    let url_c = node_c.advertise_url().to_owned();

    // 1. Transitive gossip convergence: A, B, and C all discover each other with spock_version.
    assert!(
        wait_until(Duration::from_secs(4), || {
            let a_alive = node_a.peers().iter().filter(|p| p.status == PeerStatus::Alive).count();
            let b_alive = node_b.peers().iter().filter(|p| p.status == PeerStatus::Alive).count();
            let c_alive = node_c.peers().iter().filter(|p| p.status == PeerStatus::Alive).count();
            a_alive == 3 && b_alive == 3 && c_alive == 3
        }),
        "expected all 3 peers to converge via gossip: a={:?} b={:?} c={:?}",
        node_a.peers(),
        node_b.peers(),
        node_c.peers()
    );
    for p in node_c.peers() {
        assert_eq!(p.capabilities.spock_version, env!("CARGO_PKG_VERSION"));
    }

    // 2. Kill the original seed node A -> B and C must detect A dead & keep working with zero SPOF!
    let addr_a = node_a.local_addr();
    node_a.shutdown();

    assert!(
        wait_until(Duration::from_secs(4), || {
            node_c.peers().iter().any(|p| p.node_id == "node-a" && p.status == PeerStatus::Dead)
        }),
        "node-c should mark dead seed node-a as Dead; peers={:?}",
        node_c.peers()
    );

    // Upload counter.spock + sim.mjs to node-c and run BOTH /v1/check on node-b AND sharded /v1/test across {B, C}!
    let spec_hash = sha256_hex(COUNTER_SPEC);
    let sim_hash = sha256_hex(COUNTER_SIM);
    let http = agent();
    for (hash, bytes) in [(&spec_hash, COUNTER_SPEC), (&sim_hash, COUNTER_SIM)] {
        let up = http
            .post(&format!("{url_c}/v1/artifacts"))
            .header("Authorization", &format!("Bearer {token}"))
            .header("x-spock-sha256", hash)
            .send(bytes)
            .unwrap();
        assert_eq!(up.status().as_u16(), 200);
    }

    // Force execution onto node-b from node-c (proving C -> B CAS sync & execution after seed A died!)
    let mut chk = http
        .post(&format!("{url_c}/v1/check"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [{ "path": "counter.spock", "hash": spec_hash, "kind": "spec" }],
            "paths": ["counter.spock"],
            "model": "counter",
            "node": "node-b"
        }))
        .unwrap();
    assert_eq!(chk.status().as_u16(), 200);
    let chk_val: Value = serde_json::from_str(&chk.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(chk_val["exit_code"].as_i64(), Some(0), "check failed: {chk_val}");
    assert_eq!(chk_val["runner_id"].as_str(), Some("node-b"));

    // Run 4-shard distributed `POST /v1/test` across surviving {node-b, node-c} and catch seed 17!
    let mut tst = http
        .post(&format!("{url_c}/v1/test"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [
                { "path": "counter.spock", "hash": spec_hash, "kind": "spec" },
                { "path": "sim.mjs", "hash": sim_hash, "kind": "entry" }
            ],
            "spec": "counter.spock",
            "test_name": "failing_on_17",
            "seed_start": 0,
            "seed_end": 32,
            "steps": 10,
            "shards": 4,
            "stop_on_fail": false
        }))
        .unwrap();
    assert_eq!(tst.status().as_u16(), 200);
    let tst_val: Value = serde_json::from_str(&tst.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(tst_val["result"]["passed"].as_bool(), Some(false), "tst={tst_val}");
    assert_eq!(tst_val["result"]["failed_seed"].as_u64(), Some(17), "tst={tst_val}");
    let runners: Vec<&str> = tst_val["cloud"]["runner_ids"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        runners.contains(&"node-b") && runners.contains(&"node-c"),
        "expected shards distributed across both surviving peers node-b and node-c, got {runners:?}"
    );

    // 3. Reboot node-a with NO --join flags -> must auto-rejoin from persisted peers.json & refute Dead!
    let mut opts_a2 = MeshOptions::with_defaults(addr_a.to_string(), token.to_owned());
    opts_a2.node_id = "node-a".to_owned();
    opts_a2.slots = 4;
    opts_a2.state_dir = tmp.path().join("state-node-a");
    opts_a2.cas_dir = tmp.path().join("cas-node-a");
    opts_a2.spock_bin = spock_bin();
    opts_a2.gossip_interval = Duration::from_millis(80);
    opts_a2.suspect_after = Duration::from_millis(300);
    opts_a2.dead_after = Duration::from_millis(700);
    let node_a2 = spawn_mesh_server(opts_a2).expect("reboot node-a");

    assert!(
        wait_until(Duration::from_secs(4), || {
            node_c.peers().iter().any(|p| {
                p.node_id == "node-a" && p.status == PeerStatus::Alive && p.incarnation >= 2
            })
        }),
        "rebooted node-a should auto-rejoin & refute Dead with bumped incarnation; c peers={:?}",
        node_c.peers()
    );

    node_a2.shutdown();
    node_b.shutdown();
    node_c.shutdown();
}

#[test]
fn p2p_mesh_version_filter_drain_and_cas_auth() {
    let tmp = tempfile::tempdir().unwrap();
    let token = "spk_ver_test";

    let node_old = spawn_test_node(
        tmp.path(),
        "old-box",
        token,
        vec!["legacy".into()],
        Some("0.15.0"),
        vec![],
    );
    let url_old = node_old.advertise_url().to_owned();

    let node_new = spawn_test_node(
        tmp.path(),
        "new-box",
        token,
        vec!["fast".into()],
        Some("0.18.0"),
        vec![url_old.clone()],
    );
    let url_new = node_new.advertise_url().to_owned();

    assert!(wait_until(Duration::from_secs(3), || {
        node_old.peers().iter().filter(|p| p.status == PeerStatus::Alive).count() == 2
    }));

    let spec_hash = sha256_hex(COUNTER_SPEC);
    let http = agent();
    let up = http
        .post(&format!("{url_old}/v1/artifacts"))
        .header("Authorization", &format!("Bearer {token}"))
        .header("x-spock-sha256", &spec_hash)
        .send(COUNTER_SPEC)
        .unwrap();
    assert_eq!(up.status().as_u16(), 200);

    // 1. min_spock_version = 0.18.0 submitted to old-box MUST route to new-box!
    let mut r1 = http
        .post(&format!("{url_old}/v1/check"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [{ "path": "counter.spock", "hash": spec_hash, "kind": "spec" }],
            "paths": ["counter.spock"],
            "model": "counter",
            "min_spock_version": "0.18.0"
        }))
        .unwrap();
    assert_eq!(r1.status().as_u16(), 200);
    let v1: Value = serde_json::from_str(&r1.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(v1["exit_code"].as_i64(), Some(0), "v1={v1}");
    assert_eq!(v1["runner_id"].as_str(), Some("new-box"));

    // 2. Impossible min_spock_version = 99.0.0 must fail with 503 listing peer versions.
    let mut r2 = http
        .post(&format!("{url_old}/v1/check"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [{ "path": "counter.spock", "hash": spec_hash, "kind": "spec" }],
            "paths": ["counter.spock"],
            "model": "counter",
            "min_spock_version": "99.0.0"
        }))
        .unwrap();
    assert_eq!(r2.status().as_u16(), 503);
    let err_txt = r2.body_mut().read_to_string().unwrap();
    assert!(err_txt.contains("0.18.0") && err_txt.contains("0.15.0"), "err={err_txt}");

    // 3. Drain new-box via old-box -> requests requiring 0.18.0 are now rejected (503).
    let dr = http
        .post(&format!("{url_old}/v1/nodes/new-box/drain"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_empty()
        .unwrap();
    assert_eq!(dr.status().as_u16(), 200);

    let r3 = http
        .post(&format!("{url_old}/v1/check"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [{ "path": "counter.spock", "hash": spec_hash, "kind": "spec" }],
            "paths": ["counter.spock"],
            "model": "counter",
            "min_spock_version": "0.18.0"
        }))
        .unwrap();
    assert_eq!(r3.status().as_u16(), 503);

    // 4. Undrain new-box -> verify GET /v1/nodes, CAS HEAD/GET, and 401 guard.
    let undr = http
        .post(&format!("{url_new}/v1/nodes/new-box/undrain"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_empty()
        .unwrap();
    assert_eq!(undr.status().as_u16(), 200);

    let mut nodes_resp = http
        .get(&format!("{url_new}/v1/nodes"))
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .unwrap();
    assert_eq!(nodes_resp.status().as_u16(), 200);
    let nodes_val: Value =
        serde_json::from_str(&nodes_resp.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(nodes_val["nodes"].as_array().map(|a| a.len()), Some(2));

    let unauth = http.get(&format!("{url_new}/v1/nodes")).call().unwrap();
    assert_eq!(unauth.status().as_u16(), 401);

    let head = http
        .head(&format!("{url_new}/cas/{spec_hash}"))
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .unwrap();
    assert_eq!(head.status().as_u16(), 200);

    let _ = fs::read_to_string(tmp.path().join("state-old-box/peers.json")).unwrap();

    node_old.shutdown();
    node_new.shutdown();
}

#[test]
fn p2p_mesh_end_to_end_cli_nodes_and_sharded_test() {
    let tmp = tempfile::tempdir().unwrap();
    let token = "spk_cli_e2e";
    let cfg_path = tmp.path().join("cloud.json");

    let node_1 = spawn_test_node(tmp.path(), "studio", token, vec!["arm64".into()], None, vec![]);
    let url_1 = node_1.advertise_url().to_owned();
    let node_2 = spawn_test_node(
        tmp.path(),
        "starbase",
        token,
        vec!["gpu".into()],
        None,
        vec![url_1.clone()],
    );

    assert!(wait_until(Duration::from_secs(3), || {
        node_1.peers().iter().filter(|p| p.status == PeerStatus::Alive).count() == 2
    }));

    // Write project files for real CLI invocation.
    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("spec")).unwrap();
    fs::write(proj.join("spock.toml"), "").unwrap();
    fs::write(proj.join("spec/counter.spock"), COUNTER_SPEC).unwrap();
    fs::write(proj.join("sim.mjs"), COUNTER_SIM).unwrap();

    // 1. Connect CLI to node_1.
    let conn = std::process::Command::new(spock_bin())
        .env("SPOCK_CLOUD_CONFIG", &cfg_path)
        .args(["cloud", "connect", &url_1, "--token", token])
        .output()
        .unwrap();
    assert!(conn.status.success(), "stderr={}", String::from_utf8_lossy(&conn.stderr));

    // 2. `spock cloud status --json` returns both peers with spock_version.
    let nodes = std::process::Command::new(spock_bin())
        .env("SPOCK_CLOUD_CONFIG", &cfg_path)
        .args(["cloud", "status", "--json"])
        .output()
        .unwrap();
    assert!(nodes.status.success(), "stderr={}", String::from_utf8_lossy(&nodes.stderr));
    let nodes_val: Value = serde_json::from_slice(&nodes.stdout).unwrap();
    assert_eq!(nodes_val["nodes"].as_array().map(|a| a.len()), Some(2));

    // 3. `spock test --cloud --shards 4 --json` executes across both nodes and finds seed 17!
    let tst = std::process::Command::new(spock_bin())
        .env("SPOCK_CLOUD_CONFIG", &cfg_path)
        .current_dir(&proj)
        .args(["test", "spec/counter.spock", "--cloud", "--shards", "4", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        tst.status.code(),
        Some(1),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&tst.stdout),
        String::from_utf8_lossy(&tst.stderr)
    );
    let arr: Vec<Value> = serde_json::from_slice(&tst.stdout).unwrap();
    assert_eq!(arr[0]["passed"], false);
    assert_eq!(arr[0]["failed_seed"], 17);

    // 4. `spock check --cloud` succeeds cleanly against the P2P mesh.
    let chk = std::process::Command::new(spock_bin())
        .env("SPOCK_CLOUD_CONFIG", &cfg_path)
        .current_dir(&proj)
        .args(["check", "spec/counter.spock", "--cloud"])
        .output()
        .unwrap();
    assert!(
        chk.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&chk.stdout),
        String::from_utf8_lossy(&chk.stderr)
    );

    // 5. `spock cloud jobs --json` and `spock cloud findings list --json` work directly on local spockd!
    let jobs = std::process::Command::new(spock_bin())
        .env("SPOCK_CLOUD_CONFIG", &cfg_path)
        .args(["cloud", "jobs", "--json"])
        .output()
        .unwrap();
    assert!(jobs.status.success(), "stderr={}", String::from_utf8_lossy(&jobs.stderr));
    let jobs_val: Value = serde_json::from_slice(&jobs.stdout).unwrap();
    assert!(
        jobs_val["jobs"].as_array().is_some_and(|a| a.len() >= 2),
        "expected >=2 tracked jobs (test + check), got {jobs_val}"
    );

    let findings = std::process::Command::new(spock_bin())
        .env("SPOCK_CLOUD_CONFIG", &cfg_path)
        .args(["cloud", "findings", "list", "--json"])
        .output()
        .unwrap();
    assert!(findings.status.success(), "stderr={}", String::from_utf8_lossy(&findings.stderr));

    node_1.shutdown();
    node_2.shutdown();
}
