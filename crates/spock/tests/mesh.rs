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

fn raw_http_exchange(addr: std::net::SocketAddr, request: &str) -> String {
    use std::io::{Read as _, Write as _};
    let mut stream = std::net::TcpStream::connect(addr).expect("connect mesh");
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

#[test]
fn p2p_mesh_http_hardening_auth_before_body_health_and_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let token = "spk_http_harden_secret";
    let node = spawn_test_node(tmp.path(), "hardened-node", token, vec![], None, vec![]);
    let addr = node.local_addr();
    let url = node.advertise_url().to_owned();
    let http = agent();

    // 1. CLI-15: GET /health unauthenticated -> 200 with auth_required=true, authenticated=false.
    let mut h_unauth = http.get(&format!("{url}/health")).call().unwrap();
    assert_eq!(h_unauth.status().as_u16(), 200);
    let h_unauth_v: Value =
        serde_json::from_str(&h_unauth.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(h_unauth_v["auth_required"], true);
    assert_eq!(h_unauth_v["authenticated"], false);

    // 2. CLI-15: GET /health with valid Bearer -> 200 with authenticated=true.
    let mut h_ok = http
        .get(&format!("{url}/health"))
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .unwrap();
    assert_eq!(h_ok.status().as_u16(), 200);
    let h_ok_v: Value = serde_json::from_str(&h_ok.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(h_ok_v["auth_required"], true);
    assert_eq!(h_ok_v["authenticated"], true);

    // 3. CLI-15: GET /health with INVALID Bearer -> 401!
    let h_bad = http
        .get(&format!("{url}/health"))
        .header("Authorization", "Bearer wrong-token")
        .call()
        .unwrap();
    assert_eq!(h_bad.status().as_u16(), 401);

    // 4. CLI-06: Auth MUST run BEFORE `100 Continue` and BEFORE reading/allocating body!
    let unauth_continue = raw_http_exchange(
        addr,
        "POST /v1/artifacts/check HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: 999999999\r\n\r\n",
    );
    assert!(
        unauth_continue.starts_with("HTTP/1.1 401 "),
        "expected immediate 401 without 100 Continue, got: {unauth_continue}"
    );
    assert!(
        !unauth_continue.contains("100 Continue"),
        "must not send 100 Continue before auth: {unauth_continue}"
    );

    // 5. CLI-06: Reject invalid Content-Length (400) and Transfer-Encoding: chunked (501).
    let bad_cl = raw_http_exchange(
        addr,
        &format!(
            "POST /v1/artifacts/check HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Length: bogus\r\n\r\n"
        ),
    );
    assert!(bad_cl.starts_with("HTTP/1.1 400 "), "expected 400 for invalid CL, got: {bad_cl}");

    let chunked = raw_http_exchange(
        addr,
        &format!(
            "POST /v1/artifacts/check HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
        ),
    );
    assert!(
        chunked.starts_with("HTTP/1.1 501 "),
        "expected 501 for chunked Transfer-Encoding, got: {chunked}"
    );

    // 6. CLI-06: Reject oversized request line (> 8 KiB) and oversized headers (> 64 KiB).
    let long_path = "a".repeat(9 * 1024);
    let long_line_resp =
        raw_http_exchange(addr, &format!("GET /{long_path} HTTP/1.1\r\nHost: localhost\r\n\r\n"));
    assert!(
        long_line_resp.starts_with("HTTP/1.1 414 "),
        "expected 414 for oversized request line, got: {long_line_resp}"
    );

    let big_hdr = "x".repeat(70 * 1024);
    let big_hdr_resp = raw_http_exchange(
        addr,
        &format!("GET /health HTTP/1.1\r\nHost: localhost\r\nX-Pad: {big_hdr}\r\n\r\n"),
    );
    assert!(
        big_hdr_resp.starts_with("HTTP/1.1 431 "),
        "expected 431 for oversized headers, got: {big_hdr_resp}"
    );

    node.shutdown();
}

#[test]
fn p2p_mesh_rejects_freeform_args_forwards_typed_flags_and_protects_cas() {
    let tmp = tempfile::tempdir().unwrap();
    let token = "spk_typed_flags";
    let node = spawn_test_node(tmp.path(), "typed-box", token, vec![], None, vec![]);
    let url = node.advertise_url().to_owned();
    let http = agent();

    let spec_hash = sha256_hex(COUNTER_SPEC);
    let up = http
        .post(&format!("{url}/v1/artifacts"))
        .header("Authorization", &format!("Bearer {token}"))
        .header("x-spock-sha256", &spec_hash)
        .send(COUNTER_SPEC)
        .unwrap();
    assert_eq!(up.status().as_u16(), 200);

    // CLI-16: CAS blob must be read-only (0o444 on Unix).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let cas_blob = tmp.path().join("cas-typed-box").join(&spec_hash);
        let mode = fs::metadata(&cas_blob).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o444, "CAS blob must be read-only 0o444, got {:o}", mode);
    }

    // CLI-07: Free-form `args` must be rejected with 400!
    let mut bad_args = http
        .post(&format!("{url}/v1/check"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [{ "path": "counter.spock", "hash": spec_hash, "kind": "spec" }],
            "paths": ["counter.spock"],
            "args": ["--cache-dir", "/tmp/pwn"]
        }))
        .unwrap();
    assert_eq!(bad_args.status().as_u16(), 400);
    let bad_txt = bad_args.body_mut().read_to_string().unwrap();
    assert!(bad_txt.contains("args"), "err={bad_txt}");

    // CLI-07: Invalid `solver` must be rejected with 400!
    let bad_solver = http
        .post(&format!("{url}/v1/check"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [{ "path": "counter.spock", "hash": spec_hash, "kind": "spec" }],
            "paths": ["counter.spock"],
            "solver": "evil-shell"
        }))
        .unwrap();
    assert_eq!(bad_solver.status().as_u16(), 400);

    // CLI-07: Typed flags (`json`, `exact`, `no_cache`) are forwarded and respected!
    let mut ok_chk = http
        .post(&format!("{url}/v1/check"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [{ "path": "counter.spock", "hash": spec_hash, "kind": "spec" }],
            "paths": ["counter.spock"],
            "model": "counter",
            "json": true,
            "exact": true,
            "no_cache": true
        }))
        .unwrap();
    assert_eq!(ok_chk.status().as_u16(), 200);
    let ok_val: Value = serde_json::from_str(&ok_chk.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(ok_val["exit_code"].as_i64(), Some(0), "check failed: {ok_val}");
    let stdout_json: Value =
        serde_json::from_str(ok_val["stdout"].as_str().unwrap().trim()).expect("JSON check output");
    assert_eq!(stdout_json["outcome"]["kind"], "ok");

    node.shutdown();
}

#[test]
fn p2p_mesh_coverage_aggregation_does_not_stop_early_and_partial_failure_returns_502() {
    let tmp = tempfile::tempdir().unwrap();
    let token = "spk_cov_test";
    let node = spawn_test_node(tmp.path(), "cov-box", token, vec![], None, vec![]);
    let url = node.advertise_url().to_owned();
    let http = agent();

    // Spec with 2 actions (inc, dec) and strict coverage; simulator covers ONLY inc on seed 0
    // and ONLY dec on seed 1 (so each individual shard fails coverage, but combined they pass!).
    let cov_spec = br#"
struct State { count: Int }
impl State {
    action init() -> State { State { count: 1 } }
    action inc(self) -> State { require self.count < 3; State { count: self.count + 1 } }
    action dec(self) -> State { require self.count > 0; State { count: self.count - 1 } }
    action next(self) -> State { any { self.inc(), self.dec() } }
}
model m { init = State::init; next = State::next; deadlock = false; }
test split_cov {
    model = m;
    mode = dst;
    runtime = js;
    entry = "split.mjs";
    seeds = 2;
    steps = 2;
    coverage = strict;
}
"#;
    let cov_sim = br#"
export function run(ctx) {
  ctx.init({ count: 1 });
  if (ctx.seed === 0) {
    ctx.step("inc", { count: 2 });
  } else {
    ctx.step("dec", { count: 0 });
  }
}
"#;
    let spec_hash = sha256_hex(cov_spec);
    let sim_hash = sha256_hex(cov_sim);
    for (hash, bytes) in [(&spec_hash, &cov_spec[..]), (&sim_hash, &cov_sim[..])] {
        let up = http
            .post(&format!("{url}/v1/artifacts"))
            .header("Authorization", &format!("Bearer {token}"))
            .header("x-spock-sha256", hash)
            .send(bytes)
            .unwrap();
        assert_eq!(up.status().as_u16(), 200);
    }

    // CLI-08: With stop_on_fail=true across 2 shards, per-shard coverage misses must NOT stop
    // early, and top-level missing_actions intersection must produce passed=true, actual="ok"!
    let mut tst = http
        .post(&format!("{url}/v1/test"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [
                { "path": "cov.spock", "hash": spec_hash, "kind": "spec" },
                { "path": "split.mjs", "hash": sim_hash, "kind": "entry" }
            ],
            "spec": "cov.spock",
            "test_name": "split_cov",
            "seed_start": 0,
            "seed_end": 2,
            "steps": 2,
            "shards": 2,
            "stop_on_fail": true
        }))
        .unwrap();
    assert_eq!(tst.status().as_u16(), 200);
    let val: Value = serde_json::from_str(&tst.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(val["cloud"]["shards_completed"], 2, "must not stop early on coverage miss: {val}");
    assert_eq!(val["cloud"]["stopped_early"], false, "val={val}");
    assert_eq!(val["result"]["passed"], true, "merged coverage should pass: {val}");
    assert_eq!(val["result"]["actual"], "ok", "val={val}");
    assert_eq!(val["result"]["missing_actions"], json!([]), "val={val}");

    // CLI-05: Partial shard failure (1 passing shard + 1 shard error) MUST return 502, NEVER passed=true!
    // Spin up a faulty mock peer that succeeds on shard 0 and returns HTTP 500 on shard 1,
    // join it into `node`, drain `node` so all shards route to the faulty peer!
    let shard_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let shard_calls_srv = std::sync::Arc::clone(&shard_calls);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let faulty_addr = listener.local_addr().unwrap();
    let faulty_url = format!("http://{faulty_addr}");
    let faulty_url_srv = faulty_url.clone();
    let faulty_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let faulty_stop_srv = std::sync::Arc::clone(&faulty_stop);
    let faulty_handle = thread::spawn(move || {
        use std::io::{BufRead as _, BufReader, Read as _, Write as _};
        for stream in listener.incoming() {
            if faulty_stop_srv.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
            let mut cl = 0usize;
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                    break;
                }
                if let Some((k, v)) = h.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    cl = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; cl];
            if cl > 0 {
                let _ = reader.read_exact(&mut body);
            }
            let (st, resp_val) = match path.as_str() {
                "/v1/mesh/gossip" => {
                    let me = json!({
                        "node_id": "faulty-peer",
                        "url": faulty_url_srv,
                        "incarnation": 1,
                        "status": "alive",
                        "drained": false,
                        "capabilities": {
                            "os": "linux", "arch": "x86_64", "cores": 4,
                            "spock_version": env!("CARGO_PKG_VERSION"),
                            "protocol_version": 1, "tags": []
                        },
                        "telemetry": { "slots": 4, "active_jobs": 0, "updated_at_ms": 1 },
                        "last_seen_ms": 1
                    });
                    (200, json!({ "protocol_version": 1, "sender": me, "peers": [me] }))
                }
                "/v1/artifacts/check" => (200, json!({ "present": [], "missing": [] })),
                "/v1/internal/exec-shard" => {
                    let n = shard_calls_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if n == 0 {
                        (
                            200,
                            json!({
                                "exit_code": 0,
                                "result": {
                                    "passed": true, "expected": "ok", "actual": "ok",
                                    "seeds_run": 1, "failed_seed": null,
                                    "actions_total": 2, "actions_covered": 2,
                                    "fields_total": 1, "fields_covered": 1,
                                    "missing_actions": [], "missing_fields": []
                                },
                                "stdout": "", "stderr": "", "elapsed_ms": 1,
                                "runner_id": "faulty-peer"
                            }),
                        )
                    } else {
                        (500, json!({ "error": "injected shard crash" }))
                    }
                }
                _ => (200, json!({ "ok": true })),
            };
            let payload = resp_val.to_string();
            let raw = format!(
                "HTTP/1.1 {st} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = stream.write_all(raw.as_bytes());
            let _ = stream.flush();
        }
    });

    node.join_peer(&faulty_url).expect("join faulty peer");
    let dr = http
        .post(&format!("{url}/v1/nodes/cov-box/drain"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_empty()
        .unwrap();
    assert_eq!(dr.status().as_u16(), 200);

    let mut partial = http
        .post(&format!("{url}/v1/test"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [
                { "path": "cov.spock", "hash": spec_hash, "kind": "spec" },
                { "path": "split.mjs", "hash": sim_hash, "kind": "entry" }
            ],
            "spec": "cov.spock",
            "test_name": "split_cov",
            "seed_start": 0,
            "seed_end": 2,
            "steps": 2,
            "shards": 2,
            "stop_on_fail": true
        }))
        .unwrap();
    assert_eq!(
        partial.status().as_u16(),
        502,
        "partial shard failure must return 502, body={}",
        partial.body_mut().read_to_string().unwrap_or_default()
    );

    faulty_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = std::net::TcpStream::connect(faulty_addr);
    let _ = faulty_handle.join();
    node.shutdown();
}

#[test]
fn p2p_mesh_findings_camelcase_filters_and_link_local_join_rejection() {
    let tmp = tempfile::tempdir().unwrap();
    let token = "spk_find_test";
    let node = spawn_test_node(tmp.path(), "find-box", token, vec![], None, vec![]);
    let url = node.advertise_url().to_owned();
    let http = agent();

    // CLI-25: Joining link-local metadata IPv4 / IPv6 URLs must be rejected with 400.
    for bad in ["http://169.254.169.254:80", "http://[fe80::1]:7420"] {
        let r = http
            .post(&format!("{url}/v1/mesh/join"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "url": bad }))
            .unwrap();
        assert_eq!(r.status().as_u16(), 400, "expected 400 for link-local peer {bad}");
    }

    // CLI-24: Findings POST normalizes snake_case -> camelCase, PATCH updates prUrl, GET filters!
    let mut f1 = http
        .post(&format!("{url}/v1/findings"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "repo": "acme/alpha",
            "base_sha": "abcdef1",
            "bug_slug": "race-1",
            "title": "Race condition",
            "spock_replay_cmd": "spock test --seed 1"
        }))
        .unwrap();
    assert_eq!(f1.status().as_u16(), 201);
    let f1_val: Value = serde_json::from_str(&f1.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(f1_val["finding"]["baseSha"], "abcdef1");
    assert_eq!(f1_val["finding"]["bugSlug"], "race-1");
    assert_eq!(f1_val["finding"]["spockReplayCmd"], "spock test --seed 1");

    let mut f2 = http
        .post(&format!("{url}/v1/findings"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "repo": "acme/beta",
            "base_sha": "1234567",
            "bug_slug": "deadlock-2",
            "title": "Deadlock"
        }))
        .unwrap();
    assert_eq!(f2.status().as_u16(), 201);
    let f2_val: Value = serde_json::from_str(&f2.body_mut().read_to_string().unwrap()).unwrap();
    let f2_id = f2_val["finding"]["id"].as_str().unwrap().to_owned();

    let mut patched = http
        .patch(&format!("{url}/v1/findings/{f2_id}"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({ "status": "verified", "pr_url": "https://github.com/acme/beta/pull/9" }))
        .unwrap();
    assert_eq!(patched.status().as_u16(), 200);
    let p_val: Value = serde_json::from_str(&patched.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(p_val["finding"]["status"], "verified");
    assert_eq!(p_val["finding"]["prUrl"], "https://github.com/acme/beta/pull/9");

    let mut list = http
        .get(&format!("{url}/v1/findings?status=verified&repo=beta"))
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .unwrap();
    assert_eq!(list.status().as_u16(), 200);
    let list_val: Value = serde_json::from_str(&list.body_mut().read_to_string().unwrap()).unwrap();
    let arr = list_val["findings"].as_array().unwrap();
    assert_eq!(arr.len(), 1, "expected 1 filtered finding, got {list_val}");
    assert_eq!(arr[0]["id"], f2_id);

    node.shutdown();
}

/// R2-CLI-12: Mesh must block numeric/hex/octal/IPv4-compat/NAT64/0.0.0.0/8 peer URLs,
/// disable HTTP redirects (`.max_redirects(0)`), and truncate/sanitize upstream gossip error bodies.
#[test]
fn mesh_rejects_numeric_ipv4_ssrf_and_does_not_follow_redirects() {
    use std::{
        io::{Read as _, Write as _},
        net::TcpListener,
    };

    let tmp = tempfile::tempdir().unwrap();
    let token = "spk_ssrf_r2";
    let node = spawn_test_node(tmp.path(), "ssrf-node", token, vec![], None, vec![]);
    let url = node.advertise_url().to_owned();
    let http = agent();

    for bad in [
        "http://0.1.2.3:7420",
        "http://2852039166:80",
        "http://0xa9fea9fe:80",
        "http://0251.0376.0251.0376:80",
        "http://[::169.254.169.254]:80",
        "http://[64:ff9b::169.254.169.254]:80",
    ] {
        let r = http
            .post(&format!("{url}/v1/mesh/join"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "url": bad }))
            .unwrap();
        assert_eq!(r.status().as_u16(), 400, "expected 400 for SSRF peer `{bad}`");
    }

    // Redirecting server pointing at link-local metadata IP with huge noisy body.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let redir_addr = listener.local_addr().unwrap();
    let redir_srv = thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let big_body = format!("noisy\x07\r\n{}", "X".repeat(1024));
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                big_body.len(),
                big_body
            );
            let _ = s.write_all(resp.as_bytes());
            let _ = s.flush();
        }
    });

    let mut r = http
        .post(&format!("{url}/v1/mesh/join"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({ "url": format!("http://{redir_addr}") }))
        .unwrap();
    let _ = redir_srv.join();
    assert_eq!(r.status().as_u16(), 502, "302 redirect must not be followed");
    let body = r.body_mut().read_to_string().unwrap();
    assert!(body.contains("HTTP 302"), "expected HTTP 302 in error, got: {body}");
    assert!(body.len() < 600, "upstream error body must be truncated, got len {}", body.len());
    assert!(!body.contains('\x07'), "control chars must be sanitized: {body}");

    node.shutdown();
}

/// R2-CLI-13: `POST /v1/test` on mesh respects `coverage = "partial"`, `single_seed = true`,
/// and `expect` override when aggregating shard coverage.
#[test]
fn mesh_test_respects_coverage_partial_and_single_seed_flags() {
    const INC_ONLY_SIM: &[u8] = br#"
export function run(ctx) {
  let count = 0;
  ctx.init({ count });
  for (let i = 0; i < Math.min(ctx.steps, 3); i++) {
    count += 1;
    ctx.step("inc", { count });
  }
}
"#;
    let tmp = tempfile::tempdir().unwrap();
    let token = "spk_cov_r2";
    let node = spawn_test_node(tmp.path(), "cov-node", token, vec![], None, vec![]);
    let url = node.advertise_url().to_owned();
    let http = agent();

    let spec_hash = sha256_hex(COUNTER_SPEC);
    let sim_hash = sha256_hex(INC_ONLY_SIM);
    for (hash, bytes) in [(&spec_hash, COUNTER_SPEC), (&sim_hash, INC_ONLY_SIM)] {
        let up = http
            .post(&format!("{url}/v1/artifacts"))
            .header("Authorization", &format!("Bearer {token}"))
            .header("x-spock-sha256", hash)
            .send(bytes)
            .unwrap();
        assert_eq!(up.status().as_u16(), 200);
    }

    let files = json!([
        { "path": "counter.spock", "hash": spec_hash, "kind": "spec" },
        { "path": "sim.mjs", "hash": sim_hash, "kind": "entry" }
    ]);

    // 1. Strict multi-seed fails coverage because `dec` is never covered.
    let mut strict = http
        .post(&format!("{url}/v1/test"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": files,
            "spec": "counter.spock",
            "test_name": "failing_on_17",
            "seed_start": 0,
            "seed_end": 4,
            "steps": 3,
            "shards": 2,
            "coverage": "strict",
            "single_seed": false
        }))
        .unwrap();
    assert_eq!(strict.status().as_u16(), 200);
    let strict_v: Value =
        serde_json::from_str(&strict.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(strict_v["result"]["actual"], json!("coverage"), "got {strict_v}");
    assert_eq!(strict_v["result"]["passed"], json!(false), "got {strict_v}");

    // 2. `coverage = "partial"` passes despite missing `dec`.
    let mut partial = http
        .post(&format!("{url}/v1/test"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": files,
            "spec": "counter.spock",
            "test_name": "failing_on_17",
            "seed_start": 0,
            "seed_end": 4,
            "steps": 3,
            "shards": 2,
            "coverage": "partial",
            "single_seed": false
        }))
        .unwrap();
    assert_eq!(partial.status().as_u16(), 200);
    let partial_v: Value =
        serde_json::from_str(&partial.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(partial_v["result"]["actual"], json!("ok"), "got {partial_v}");
    assert_eq!(partial_v["result"]["passed"], json!(true), "got {partial_v}");

    // 3. `single_seed = true` passes strict coverage check (matching cloud/src/protocol.ts).
    let mut single = http
        .post(&format!("{url}/v1/test"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": files,
            "spec": "counter.spock",
            "test_name": "failing_on_17",
            "seed_start": 0,
            "seed_end": 1,
            "steps": 3,
            "shards": 1,
            "coverage": "strict",
            "single_seed": true
        }))
        .unwrap();
    assert_eq!(single.status().as_u16(), 200);
    let single_v: Value =
        serde_json::from_str(&single.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(single_v["result"]["actual"], json!("ok"), "got {single_v}");
    assert_eq!(single_v["result"]["passed"], json!(true), "got {single_v}");

    node.shutdown();
}

/// R2-CLI-14 & R2-CLI-15: `POST /v1/jobs/:id/cancel` must kill running local AND remote
/// `check`/`prove` subprocesses even if they spawn `SIGTERM`-ignoring grandchildren.
#[cfg(unix)]
#[test]
fn mesh_job_cancel_kills_running_local_and_remote_check_subprocess() {
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = tempfile::tempdir().unwrap();
    let fake_spock = tmp.path().join("fake-spock.sh");
    fs::write(&fake_spock, "#!/bin/sh\n(trap '' TERM; sleep 30) & wait\n").unwrap();
    fs::set_permissions(&fake_spock, fs::Permissions::from_mode(0o755)).unwrap();

    let token = "spk_cancel_r2";
    let spawn_fake = |id: &str, peers: Vec<String>| {
        let mut opts = MeshOptions::with_defaults("127.0.0.1:0".to_owned(), token.to_owned());
        opts.node_id = id.to_owned();
        opts.slots = 4;
        opts.initial_peers = peers;
        opts.state_dir = tmp.path().join(format!("state-{id}"));
        opts.cas_dir = tmp.path().join(format!("cas-{id}"));
        opts.spock_bin = fake_spock.clone();
        opts.gossip_interval = Duration::from_millis(80);
        opts.suspect_after = Duration::from_millis(400);
        opts.dead_after = Duration::from_millis(900);
        spawn_mesh_server(opts).expect("spawn fake mesh node")
    };

    let node_a = spawn_fake("cancel-a", vec![]);
    let url_a = node_a.advertise_url().to_owned();
    let node_b = spawn_fake("cancel-b", vec![url_a.clone()]);

    assert!(
        wait_until(Duration::from_secs(4), || {
            node_a.peers().iter().filter(|p| p.status == PeerStatus::Alive).count() == 2
        }),
        "nodes must discover each other"
    );

    let http = agent();
    let spec_hash = sha256_hex(COUNTER_SPEC);
    let up = http
        .post(&format!("{url_a}/v1/artifacts"))
        .header("Authorization", &format!("Bearer {token}"))
        .header("x-spock-sha256", &spec_hash)
        .send(COUNTER_SPEC)
        .unwrap();
    assert_eq!(up.status().as_u16(), 200);

    // Test cancelling both a remote `check` job (cancel-a -> cancel-b) and a local `check` job (cancel-a -> cancel-a).
    for target_node in ["cancel-b", "cancel-a"] {
        let url_bg = url_a.clone();
        let hash_bg = spec_hash.clone();
        let target_owned = target_node.to_owned();
        let started = Instant::now();
        let req_thread = thread::spawn(move || {
            let mut resp = agent()
                .post(&format!("{url_bg}/v1/check"))
                .header("Authorization", &format!("Bearer {token}"))
                .send_json(json!({
                    "files": [{ "path": "counter.spock", "hash": hash_bg, "kind": "spec" }],
                    "paths": ["counter.spock"],
                    "node": target_owned
                }))
                .unwrap();
            let st = resp.status().as_u16();
            let body: Value =
                serde_json::from_str(&resp.body_mut().read_to_string().unwrap()).unwrap();
            (st, body)
        });

        let mut running_job_id = None;
        assert!(
            wait_until(Duration::from_secs(4), || {
                let Ok(mut resp) = http
                    .get(&format!("{url_a}/v1/jobs"))
                    .header("Authorization", &format!("Bearer {token}"))
                    .call()
                else {
                    return false;
                };
                let Ok(txt) = resp.body_mut().read_to_string() else { return false };
                let Ok(val) = serde_json::from_str::<Value>(&txt) else { return false };
                if let Some(arr) = val["jobs"].as_array()
                    && let Some(j) =
                        arr.iter().find(|j| j["status"] == "running" && j["kind"] == "check")
                {
                    running_job_id = j["id"].as_str().map(str::to_owned);
                    return running_job_id.is_some();
                }
                false
            }),
            "running check job never appeared for target {target_node}"
        );

        let jid = running_job_id.unwrap();
        // Give subprocess a moment to spawn its grandchild before cancelling.
        thread::sleep(Duration::from_millis(120));
        let mut cancel_resp = http
            .post(&format!("{url_a}/v1/jobs/{jid}/cancel"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_empty()
            .unwrap();
        assert_eq!(cancel_resp.status().as_u16(), 200);
        let c_val: Value =
            serde_json::from_str(&cancel_resp.body_mut().read_to_string().unwrap()).unwrap();
        assert_eq!(c_val["cancelled"], json!(true), "cancel response: {c_val}");

        let (st, res_val) = req_thread.join().unwrap();
        assert_eq!(st, 200, "cancelled check returned unexpected HTTP {st}: {res_val}");
        assert_eq!(
            res_val["exit_code"],
            json!(143),
            "expected exit_code 143 on cancel for {target_node}, got {res_val}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "cancel on {target_node} took too long ({:?}) — subprocess or grandchild leaked!",
            started.elapsed()
        );
    }

    node_b.shutdown();
    node_a.shutdown();
}

#[test]
fn r3_swp_02_mesh_blocks_ipv6_imds_siit_and_local_nat64_peers() {
    let dir = tempfile::tempdir().unwrap();
    let token = "r3-swp-02-ssrf-token";
    let node = spawn_test_node(dir.path(), "ssrf-guard", token, vec![], None, vec![]);
    let url = node.advertise_url().to_owned();
    let http = agent();

    for blocked in [
        "http://[fd00:ec2::254]:80",
        "http://[::ffff:0:169.254.169.254]:80",
        "http://[::ffff:0:0.1.2.3]:80",
        "http://[64:ff9b:1::169.254.169.254]:80",
    ] {
        let mut resp = http
            .post(&format!("{url}/v1/mesh/join"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "url": blocked }))
            .unwrap();
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string().unwrap();
        assert_eq!(status, 400, "blocked peer URL {blocked} must return 400, got {status}: {body}");
    }

    node.shutdown();
}

#[cfg(unix)]
#[test]
fn r4_c_03_04_and_r4_d_03_mesh_exact_test_exec_chmod_entry_bin_and_check_flags() {
    let dir = tempfile::tempdir().unwrap();
    let token = "r4-mesh-parity-token";
    let node = spawn_test_node(dir.path(), "r4-node", token, vec![], None, vec![]);
    let url = node.advertise_url().to_owned();
    let http = agent();

    // Spec with two prefix-overlapping tests (`foo` and `foo_bar`) + `runtime = exec` + a model for check.
    let spec_bytes = br#"
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action inc(self) -> State {
        require self.x < 2;
        State { x: self.x + 1 }
    }
    action next(self) -> State { self.inc() }
    fn bound(self) -> Bool { self.x <= 2 }
}
model m {
    init = State::init;
    next = State::next;
    invariants = [State::bound];
    deadlock = false;
}
test foo {
    model = m;
    mode = dst;
    runtime = exec;
    entry = "worker.sh";
    seeds = 1;
    steps = 2;
    coverage = partial;
}
test foo_bar {
    model = m;
    mode = dst;
    runtime = exec;
    entry = "does_not_exist_exec";
    seeds = 1;
    steps = 2;
    coverage = partial;
}
"#;
    // Executable shell DST worker (emits valid init + inc + done for each stdin seed line).
    let worker_bytes = br#"#!/bin/sh
while IFS= read -r line; do
  [ -z "$line" ] && continue
  printf '{"action":"init","state":{"x":0}}\n'
  printf '{"action":"inc","state":{"x":1}}\n'
  printf '{"__spock_done":true}\n'
done
"#;
    let upload_blob = |bytes: &[u8]| -> String {
        let mut r = http
            .post(&format!("{url}/v1/artifacts"))
            .header("Authorization", &format!("Bearer {token}"))
            .send(bytes)
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let v: Value = serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap();
        v["hash"].as_str().unwrap().to_owned()
    };
    let spec_hash = upload_blob(spec_bytes);
    let worker_hash = upload_blob(worker_bytes);

    // 1. Exact `--test=foo` must run ONLY `foo` (never `foo_bar`), and `kind: "exec"` must chmod 0o755!
    let mut exec_resp = http
        .post(&format!("{url}/v1/test"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [
                { "path": "spec.spock", "hash": spec_hash, "kind": "spock" },
                { "path": "worker.sh", "hash": worker_hash, "kind": "exec" }
            ],
            "spec": "spec.spock",
            "test_name": "foo",
            "seeds": 2,
            "steps": 2,
            "shards": 1,
            "coverage": "partial"
        }))
        .unwrap();
    let st = exec_resp.status().as_u16();
    let txt = exec_resp.body_mut().read_to_string().unwrap();
    assert_eq!(st, 200, "exec test on mesh failed ({st}): {txt}");
    let val: Value = serde_json::from_str(&txt).unwrap();
    assert_eq!(val["result"]["name"], "foo", "expected exact test `foo`: {val}");
    assert_eq!(val["result"]["passed"], true, "expected `foo` to pass with chmod 0755: {val}");

    // 2. `--entry-bin` with bare relative path (`does_not_exist_exec=worker.sh`) resolves via
    //    validated absolute `safe_join(work.path(), rel)` and passes without searching $PATH!
    let mut eb_resp = http
        .post(&format!("{url}/v1/test"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [
                { "path": "spec.spock", "hash": spec_hash, "kind": "spock" },
                { "path": "worker.sh", "hash": worker_hash, "kind": "file" }
            ],
            "spec": "spec.spock",
            "test_name": "foo_bar",
            "seeds": 1,
            "steps": 2,
            "shards": 1,
            "coverage": "partial",
            "entry_bins": ["does_not_exist_exec=worker.sh"]
        }))
        .unwrap();
    let eb_st = eb_resp.status().as_u16();
    let eb_txt = eb_resp.body_mut().read_to_string().unwrap();
    assert_eq!(eb_st, 200, "entry-bin test on mesh failed ({eb_st}): {eb_txt}");
    let eb_val: Value = serde_json::from_str(&eb_txt).unwrap();
    assert_eq!(eb_val["result"]["name"], "foo_bar");
    assert_eq!(eb_val["result"]["passed"], true, "bare relative --entry-bin must run: {eb_val}");

    // 3. `/v1/check` accepts `auto_symmetry: true` and `max_memory: "128M"`, and rejects invalid combos/values!
    let mut chk_ok = http
        .post(&format!("{url}/v1/check"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "files": [{ "path": "spec.spock", "hash": spec_hash, "kind": "spock" }],
            "spec": "spec.spock",
            "json": true,
            "auto_symmetry": true,
            "max_memory": "128M"
        }))
        .unwrap();
    let chk_st = chk_ok.status().as_u16();
    let chk_txt = chk_ok.body_mut().read_to_string().unwrap();
    assert_eq!(chk_st, 200, "check with auto_symmetry + max_memory failed ({chk_st}): {chk_txt}");
    let chk_val: Value = serde_json::from_str(&chk_txt).unwrap();
    assert_eq!(chk_val["exit_code"], 0, "expected check exit_code 0: {chk_val}");

    for bad_req in [
        json!({
            "files": [{ "path": "spec.spock", "hash": spec_hash }],
            "spec": "spec.spock",
            "auto_symmetry": true,
            "exact": true
        }),
        json!({
            "files": [{ "path": "spec.spock", "hash": spec_hash }],
            "spec": "spec.spock",
            "auto_symmetry": true,
            "symbolic": true
        }),
        json!({
            "files": [{ "path": "spec.spock", "hash": spec_hash }],
            "spec": "spec.spock",
            "max_memory": "-128M"
        }),
    ] {
        let mut bad_resp = http
            .post(&format!("{url}/v1/check"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(bad_req.clone())
            .unwrap();
        assert_eq!(
            bad_resp.status().as_u16(),
            400,
            "invalid check payload must return 400: {bad_req}"
        );
        let _ = bad_resp.body_mut().read_to_string();
    }

    node.shutdown();
}

#[test]
fn r5_d_01_gossip_incarnation_ceiling_never_wedges_node_or_restart() {
    let dir = tempfile::tempdir().unwrap();
    let token = "r5-d-01-token".to_owned();

    // Seed peers.json with a persisted u64::MAX incarnation before boot.
    let state_a = dir.path().join("node-a");
    fs::create_dir_all(&state_a).unwrap();
    fs::write(
        state_a.join("peers.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "incarnation": u64::MAX,
            "peers": []
        }))
        .unwrap(),
    )
    .unwrap();

    let mut opts_a = MeshOptions::with_defaults("127.0.0.1:0".to_owned(), token.clone());
    opts_a.node_id = "r5-node-a".to_owned();
    opts_a.state_dir = state_a;
    opts_a.cas_dir = dir.path().join("cas-a");
    opts_a.spock_bin = spock_bin();
    let node_a = spawn_mesh_server(opts_a).expect("spawn node_a");
    let url_a = node_a.advertise_url().to_owned();

    let mut opts_b = MeshOptions::with_defaults("127.0.0.1:0".to_owned(), token.clone());
    opts_b.node_id = "r5-node-b".to_owned();
    opts_b.state_dir = dir.path().join("node-b");
    opts_b.cas_dir = dir.path().join("cas-b");
    opts_b.spock_bin = spock_bin();
    let node_b = spawn_mesh_server(opts_b).expect("spawn node_b");
    let url_b = node_b.advertise_url().to_owned();

    let http = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build()
        .new_agent();

    let get_self = |base: &str, id: &str| -> Value {
        let mut r = http
            .get(&format!("{base}/v1/nodes"))
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let v: Value = serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap();
        v["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["node_id"] == id)
            .cloned()
            .expect("self node in /v1/nodes")
    };

    // 1. Restart with persisted u64::MAX must reset incarnation to 1 (never wedge at u64::MAX).
    let self_a0 = get_self(&url_a, "r5-node-a");
    assert_eq!(
        self_a0["incarnation"],
        json!(1),
        "persisted u64::MAX must reset on boot: {self_a0}"
    );

    // 2. Suspect/Dead gossip at MAX_GOSSIP_INCARNATION (u64::MAX - 1) and u64::MAX must be ignored.
    let mut g1 = http
        .post(&format!("{url_a}/v1/mesh/gossip"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "protocol_version": 1,
            "sender": {
                "node_id": "r5-node-b",
                "url": url_b,
                "incarnation": 1,
                "status": "alive",
                "drained": false,
                "capabilities": NodeCapabilities::default(),
                "telemetry": { "slots": 2, "active_jobs": 0, "updated_at_ms": 1 },
                "last_seen_ms": 1
            },
            "peers": [
                {
                    "node_id": "r5-node-a",
                    "url": url_a,
                    "incarnation": u64::MAX - 1,
                    "status": "suspect",
                    "drained": false,
                    "capabilities": NodeCapabilities::default(),
                    "telemetry": { "slots": 2, "active_jobs": 0, "updated_at_ms": 1 },
                    "last_seen_ms": 1
                },
                {
                    "node_id": "r5-node-a",
                    "url": url_a,
                    "incarnation": u64::MAX,
                    "status": "dead",
                    "drained": false,
                    "capabilities": NodeCapabilities::default(),
                    "telemetry": { "slots": 2, "active_jobs": 0, "updated_at_ms": 1 },
                    "last_seen_ms": 1
                }
            ]
        }))
        .unwrap();
    assert_eq!(g1.status().as_u16(), 200);
    let _ = g1.body_mut().read_to_string();
    let self_a1 = get_self(&url_a, "r5-node-a");
    assert_eq!(
        self_a1["incarnation"],
        json!(1),
        "suspect/dead at >= MAX_GOSSIP_INCARNATION must not bump self: {self_a1}"
    );

    // 3. SWIM refutation at u64::MAX - 2 caps at MAX_GOSSIP_INCARNATION (u64::MAX - 1), NOT u64::MAX,
    //    and peer B still accepts A's gossip!
    let mut g2 = http
        .post(&format!("{url_a}/v1/mesh/gossip"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "protocol_version": 1,
            "sender": {
                "node_id": "r5-node-b",
                "url": url_b,
                "incarnation": 1,
                "status": "alive",
                "drained": false,
                "capabilities": NodeCapabilities::default(),
                "telemetry": { "slots": 2, "active_jobs": 0, "updated_at_ms": 2 },
                "last_seen_ms": 2
            },
            "peers": [
                {
                    "node_id": "r5-node-a",
                    "url": url_a,
                    "incarnation": u64::MAX - 2,
                    "status": "suspect",
                    "drained": false,
                    "capabilities": NodeCapabilities::default(),
                    "telemetry": { "slots": 2, "active_jobs": 0, "updated_at_ms": 2 },
                    "last_seen_ms": 2
                }
            ]
        }))
        .unwrap();
    assert_eq!(g2.status().as_u16(), 200);
    let _ = g2.body_mut().read_to_string();
    let self_a2 = get_self(&url_a, "r5-node-a");
    assert_eq!(
        self_a2["incarnation"],
        json!(u64::MAX - 1),
        "SWIM refutation must cap at MAX_GOSSIP_INCARNATION (never u64::MAX): {self_a2}"
    );

    // Peer B must still accept A's direct gossip at MAX_GOSSIP_INCARNATION.
    let mut g3 = http
        .post(&format!("{url_b}/v1/mesh/gossip"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(json!({
            "protocol_version": 1,
            "sender": self_a2,
            "peers": [self_a2]
        }))
        .unwrap();
    assert_eq!(g3.status().as_u16(), 200);
    let _ = g3.body_mut().read_to_string();
    let a_on_b = get_self(&url_b, "r5-node-a");
    assert_eq!(a_on_b["incarnation"], json!(u64::MAX - 1));
    assert_eq!(a_on_b["status"], json!("alive"));

    node_a.shutdown();
    node_b.shutdown();
}

#[cfg(unix)]
#[test]
fn r5_d_02_cancelled_partial_distributed_run_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let token = "r5-d-02-token".to_owned();
    let mut opts = MeshOptions::with_defaults("127.0.0.1:0".to_owned(), token.clone());
    opts.node_id = "r5-cancel-node".to_owned();
    opts.slots = 2;
    opts.state_dir = dir.path().join("state");
    opts.cas_dir = dir.path().join("cas");
    opts.spock_bin = spock_bin();
    let node = spawn_mesh_server(opts).expect("spawn mesh node");
    let url = node.advertise_url().to_owned();

    let http = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .new_agent();

    let spec_bytes = br#"
struct S { x: Int }
impl S {
    action init() -> S { S { x: 0 } }
    action inc(self) -> S { require self.x < 2; S { x: self.x + 1 } }
    action next(self) -> S { self.inc() }
}
model m { init = S::init; next = S::next; deadlock = false; }
test slow_split {
    model = m;
    mode = dst;
    runtime = exec;
    entry = "worker.sh";
    seeds = 2;
    steps = 2;
    coverage = partial;
}
"#;
    // Seed 0 passes immediately; seed 1 blocks until cancelled (SIGTERM).
    let worker_bytes = br#"#!/bin/sh
while IFS= read -r line; do
  [ -z "$line" ] && continue
  case "$line" in
    *'"seed":0'*)
      printf '{"action":"init","state":{"x":0}}\n'
      printf '{"action":"inc","state":{"x":1}}\n'
      printf '{"__spock_done":true}\n'
      ;;
    *)
      exec tail -f /dev/null
      ;;
  esac
done
"#;
    let upload = |bytes: &[u8]| -> String {
        let mut r = http
            .post(&format!("{url}/v1/artifacts"))
            .header("Authorization", &format!("Bearer {token}"))
            .send(bytes)
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let v: Value = serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap();
        v["hash"].as_str().unwrap().to_owned()
    };
    let spec_hash = upload(spec_bytes);
    let worker_hash = upload(worker_bytes);

    let url_bg = url.clone();
    let tok_bg = token.clone();
    let req_thread = thread::spawn(move || {
        let client = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        let mut resp = client
            .post(&format!("{url_bg}/v1/test"))
            .header("Authorization", &format!("Bearer {tok_bg}"))
            .send_json(json!({
                "files": [
                    { "path": "spec.spock", "hash": spec_hash, "kind": "spock" },
                    { "path": "worker.sh", "hash": worker_hash, "kind": "exec" }
                ],
                "spec": "spec.spock",
                "test_name": "slow_split",
                "seeds": 2,
                "steps": 2,
                "shards": 2,
                "coverage": "partial"
            }))
            .unwrap();
        let st = resp.status().as_u16();
        let body = resp.body_mut().read_to_string().unwrap();
        (st, body)
    });

    // Wait until shard 0 completes (shards_completed >= 1) while job is still running, then cancel.
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut cancelled_job = None;
    while Instant::now() < deadline {
        let mut r = http
            .get(&format!("{url}/v1/jobs"))
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        if r.status().as_u16() == 200 {
            let v: Value = serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap();
            if let Some(job) = v["jobs"].as_array().and_then(|arr| arr.first())
                && job["status"] == "running"
                && job["shardsCompleted"].as_u64().unwrap_or(0) >= 1
            {
                let jid = job["id"].as_str().unwrap().to_owned();
                let mut cr = http
                    .post(&format!("{url}/v1/jobs/{jid}/cancel"))
                    .header("Authorization", &format!("Bearer {token}"))
                    .send_json(json!({}))
                    .unwrap();
                assert_eq!(cr.status().as_u16(), 200);
                let _ = cr.body_mut().read_to_string();
                cancelled_job = Some(jid);
                break;
            }
        }
        thread::yield_now();
    }
    assert!(cancelled_job.is_some(), "timed out waiting for shard 0 to complete before cancel");

    let (status, body) = req_thread.join().unwrap();
    let parsed: Value = serde_json::from_str(&body)
        .unwrap_or_else(|e| panic!("expected JSON response (status {status}), got {body:?}: {e}"));
    // Cancelled partial run must NEVER return HTTP 200 with passed: true!
    if status == 200 {
        assert_eq!(
            parsed["result"]["passed"],
            json!(false),
            "cancelled partial distributed run must fail closed, never passed=true: {parsed}"
        );
    } else {
        assert_eq!(status, 502, "expected 502 incomplete error on cancelled partial run: {parsed}");
    }

    node.shutdown();
}
