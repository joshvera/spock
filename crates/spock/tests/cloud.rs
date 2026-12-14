//! Integration tests for `spock cloud` CLI (`connect`, `status`, `disconnect`) and
//! `--cloud` / `--local` / auto-cloud execution for `test`, `check`, and `prove`,
//! including content-addressed artifact deduplication, parallel seed sharding, and
//! bit-for-bit local replay of a cloud-discovered failing seed.

use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Instant,
};

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

const TEST_TOKEN: &str = "spock-test-secret-token";

struct MockCloudState {
    spock_bin: PathBuf,
    artifacts: Mutex<HashMap<String, Vec<u8>>>,
    upload_count: AtomicUsize,
    shard_dispatch_count: AtomicUsize,
    check_calls: AtomicUsize,
    prove_calls: AtomicUsize,
    shutdown: AtomicBool,
}

struct MockCloudServer {
    url: String,
    state: Arc<MockCloudState>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockCloudServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(false).expect("blocking accept");

        let state = Arc::new(MockCloudState {
            spock_bin: PathBuf::from(env!("CARGO_BIN_EXE_spock")),
            artifacts: Mutex::new(HashMap::new()),
            upload_count: AtomicUsize::new(0),
            shard_dispatch_count: AtomicUsize::new(0),
            check_calls: AtomicUsize::new(0),
            prove_calls: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
        });

        let srv_state = Arc::clone(&state);
        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if srv_state.shutdown.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let st = Arc::clone(&srv_state);
                thread::spawn(move || handle_connection(stream, &st));
            }
        });

        Self { url: format!("http://{addr}"), state, handle: Some(handle) }
    }
}

impl Drop for MockCloudServer {
    fn drop(&mut self) {
        self.state.shutdown.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn handle_connection(mut stream: TcpStream, state: &MockCloudState) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone tcp stream"));
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let path = parts[1];

    let mut headers: HashMap<String, String> = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    let content_len: usize =
        headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }

    let auth_header = headers.get("authorization").map(String::as_str);
    let provided_token = auth_header.and_then(|h| h.strip_prefix("Bearer ")).map(str::trim);
    let token_valid = provided_token == Some(TEST_TOKEN);

    let (status, resp_body) = match (method, path) {
        ("GET", "/health") => {
            if auth_header.is_some() && !token_valid {
                (401, json!({ "ok": false, "error": "invalid bearer token" }))
            } else {
                (
                    200,
                    json!({
                        "ok": true,
                        "service": "spock-cloud-mock",
                        "version": "0.17.0",
                        "protocol_version": 1,
                        "runtimes": ["wasm", "check", "prove", "js"],
                        "auth_required": true,
                        "authenticated": token_valid,
                        "container_pool": {
                            "max_instances": 8,
                            "default_instance_type": "standard-1",
                            "default_shards": 4,
                            "scheduling_policy": "durable_object",
                            "inactivity_timeout_ms": 300000
                        }
                    }),
                )
            }
        }
        _ if path.starts_with("/v1/") && !token_valid => {
            (401, json!({ "error": "unauthorized: valid Bearer token required" }))
        }
        ("POST", "/v1/artifacts/check") => {
            let req: Value = serde_json::from_slice(&body).unwrap_or_default();
            let hashes = req["hashes"].as_array().cloned().unwrap_or_default();
            let store = state.artifacts.lock().unwrap();
            let mut present = Vec::new();
            let mut missing = Vec::new();
            for h in hashes {
                if let Some(s) = h.as_str() {
                    if store.contains_key(s) {
                        present.push(s.to_owned());
                    } else {
                        missing.push(s.to_owned());
                    }
                }
            }
            (200, json!({ "present": present, "missing": missing }))
        }
        ("POST", "/v1/artifacts") => {
            let actual_hash = sha256_hex(&body);
            if let Some(claimed) = headers.get("x-spock-hash")
                && claimed != &actual_hash
            {
                (400, json!({ "error": "sha256 mismatch" }))
            } else {
                let mut store = state.artifacts.lock().unwrap();
                let existed = store.contains_key(&actual_hash);
                let size = body.len();
                store.entry(actual_hash.clone()).or_insert(body);
                state.upload_count.fetch_add(1, Ordering::Relaxed);
                (200, json!({ "hash": actual_hash, "size": size, "existed": existed }))
            }
        }
        ("POST", "/v1/test") => handle_v1_test(&body, state),
        ("POST", "/v1/check") => {
            state.check_calls.fetch_add(1, Ordering::Relaxed);
            handle_v1_suite(&body, state, "check")
        }
        ("POST", "/v1/prove") => {
            state.prove_calls.fetch_add(1, Ordering::Relaxed);
            handle_v1_suite(&body, state, "prove")
        }
        _ => (404, json!({ "error": format!("not found: {method} {path}") })),
    };

    let payload = resp_body.to_string();
    let status_text = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        422 => "Unprocessable Entity",
        _ => "Internal Server Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn materialize_workspace(
    files: &[Value],
    state: &MockCloudState,
) -> Result<tempfile::TempDir, String> {
    let dir = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    let store = state.artifacts.lock().unwrap();
    for f in files {
        let rel = f["path"].as_str().ok_or("missing file.path")?;
        let hash = f["hash"].as_str().ok_or("missing file.hash")?;
        let bytes = store.get(hash).ok_or_else(|| format!("missing artifact {hash}"))?;
        let dest = dir.path().join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
        }
        fs::write(&dest, bytes).map_err(|e| format!("write: {e}"))?;
    }
    Ok(dir)
}

fn handle_v1_test(body: &[u8], state: &MockCloudState) -> (u16, Value) {
    let started = Instant::now();
    let req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => return (400, json!({ "error": format!("bad json: {e}") })),
    };
    let files = req["files"].as_array().cloned().unwrap_or_default();
    let spec = req["spec"].as_str().unwrap_or("").to_owned();
    let test_name = req["test_name"].as_str().unwrap_or("").to_owned();
    let seed_start = req["seed_start"].as_u64().unwrap_or(0);
    let seed_end = req["seed_end"].as_u64().unwrap_or(1);
    let steps = req["steps"].as_u64();
    let requested_shards = req["shards"].as_u64().unwrap_or(4).max(1);
    let total = seed_end.saturating_sub(seed_start);
    let shard_count = total.min(requested_shards).clamp(1, 8);

    let base = total / shard_count;
    let rem = total % shard_count;
    let mut ranges = Vec::new();
    let mut cursor = seed_start;
    for i in 0..shard_count {
        let size = base + u64::from(i < rem);
        ranges.push((i, cursor, cursor + size));
        cursor += size;
    }

    // Fan out shards concurrently across worker threads (mirroring Cloudflare Containers fan-out).
    let results: Vec<Result<Value, String>> = thread::scope(|scope| {
        let handles: Vec<_> = ranges
            .into_iter()
            .map(|(idx, s_start, s_end)| {
                let files_ref = &files;
                let spec_ref = &spec;
                let name_ref = &test_name;
                scope.spawn(move || {
                    state.shard_dispatch_count.fetch_add(1, Ordering::Relaxed);
                    let dir = materialize_workspace(files_ref, state)?;
                    let mut cmd = Command::new(&state.spock_bin);
                    cmd.current_dir(dir.path()).args([
                        "test",
                        spec_ref,
                        "--local",
                        "--json",
                        "--filter",
                        name_ref,
                        "--seed-start",
                        &s_start.to_string(),
                        "--seeds",
                        &(s_end - s_start).to_string(),
                    ]);
                    if let Some(st) = steps {
                        cmd.args(["--steps", &st.to_string()]);
                    }
                    let out = cmd.output().map_err(|e| format!("spawn spock: {e}"))?;
                    let arr: Vec<Value> = serde_json::from_slice(&out.stdout).map_err(|e| {
                        format!(
                            "shard {idx} non-json: {e} stderr={}",
                            String::from_utf8_lossy(&out.stderr)
                        )
                    })?;
                    arr.into_iter()
                        .find(|r| r["name"].as_str() == Some(name_ref.as_str()))
                        .ok_or_else(|| format!("test {name_ref} not found"))
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut shard_vals = Vec::new();
    for r in results {
        match r {
            Ok(v) => shard_vals.push(v),
            Err(e) => return (502, json!({ "error": e })),
        }
    }

    let total_seeds_run: u64 =
        shard_vals.iter().map(|v| v["seeds_run"].as_u64().unwrap_or(0)).sum();

    // Pick lowest failed_seed across shards with semantic violations.
    let mut failing: Vec<&Value> = shard_vals
        .iter()
        .filter(|v| {
            v["failed_seed"].is_u64() && !matches!(v["actual"].as_str(), Some("ok" | "coverage"))
        })
        .collect();
    failing.sort_by_key(|v| v["failed_seed"].as_u64().unwrap_or(u64::MAX));

    let wall_ms = started.elapsed().as_millis() as u64;
    let merged = if let Some(win) = failing.first() {
        let mut m = (*win).clone();
        m["seeds_run"] = json!(total_seeds_run);
        m
    } else {
        let mut m = shard_vals[0].clone();
        let miss_actions = intersect_string_arrays(&shard_vals, "missing_actions");
        let miss_fields = intersect_string_arrays(&shard_vals, "missing_fields");
        let a_total = m["actions_total"].as_u64().unwrap_or(0);
        let f_total = m["fields_total"].as_u64().unwrap_or(0);
        m["seeds_run"] = json!(total_seeds_run);
        m["missing_actions"] = json!(miss_actions);
        m["missing_fields"] = json!(miss_fields);
        m["actions_covered"] = json!(a_total.saturating_sub(miss_actions.len() as u64));
        m["fields_covered"] = json!(f_total.saturating_sub(miss_fields.len() as u64));
        let cov_ok = miss_actions.is_empty() && miss_fields.is_empty();
        m["actual"] = json!(if cov_ok { "ok" } else { "coverage" });
        m["passed"] = json!(cov_ok && m["expected"].as_str() == Some("ok"));
        m
    };

    (
        200,
        json!({
            "result": merged,
            "cloud": {
                "shards_requested": shard_count,
                "shards_completed": shard_vals.len(),
                "stopped_early": !failing.is_empty(),
                "wall_ms": wall_ms,
                "runner_ids": (0..shard_vals.len()).map(|i| format!("runner-{i}")).collect::<Vec<_>>(),
            }
        }),
    )
}

fn intersect_string_arrays(vals: &[Value], field: &str) -> Vec<String> {
    let mut iter = vals.iter().map(|v| {
        v[field]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect::<BTreeSet<_>>())
            .unwrap_or_default()
    });
    let Some(mut acc) = iter.next() else { return Vec::new() };
    for set in iter {
        acc.retain(|k| set.contains(k));
    }
    acc.into_iter().collect()
}

fn handle_v1_suite(body: &[u8], state: &MockCloudState, subcmd: &str) -> (u16, Value) {
    let started = Instant::now();
    let req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => return (400, json!({ "error": format!("bad json: {e}") })),
    };
    let files = req["files"].as_array().cloned().unwrap_or_default();
    let dir = match materialize_workspace(&files, state) {
        Ok(d) => d,
        Err(e) => return (422, json!({ "error": e })),
    };

    let mut cmd = Command::new(&state.spock_bin);
    cmd.current_dir(dir.path()).args([subcmd, "--local"]);
    if let Some(paths) = req["paths"].as_array() {
        for p in paths {
            if let Some(s) = p.as_str() {
                cmd.arg(s);
            }
        }
    }
    if let Some(m) = req["model"].as_str() {
        cmd.args(["--model", m]);
    }
    if let Some(f) = req["filter"].as_str() {
        cmd.args(["--filter", f]);
    }
    if req["json"].as_bool() == Some(true) {
        cmd.arg("--json");
    }
    if req["quiet"].as_bool() == Some(true) {
        cmd.arg("--quiet");
    }
    if req["ignore_expect"].as_bool() == Some(true) {
        cmd.arg("--ignore-expect");
    }
    if req["no_cache"].as_bool() == Some(true) {
        cmd.arg("--no-cache");
    }
    if let Some(s) = req["solver"].as_str()
        && (subcmd == "prove" || req["symbolic"].as_bool() == Some(true))
    {
        cmd.args(["--solver", s]);
    }

    let out = match cmd.output() {
        Ok(o) => o,
        Err(e) => return (500, json!({ "error": format!("spawn spock: {e}") })),
    };

    (
        200,
        json!({
            "exit_code": out.status.code().unwrap_or(1),
            "stdout": String::from_utf8_lossy(&out.stdout),
            "stderr": String::from_utf8_lossy(&out.stderr),
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "runner_id": format!("{subcmd}-0"),
        }),
    )
}

fn spock_cmd(config_file: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_spock"));
    cmd.env("SPOCK_CLOUD_CONFIG", config_file);
    cmd.env_remove("SPOCK_CLOUD_TOKEN");
    cmd
}

#[test]
fn cloud_connect_status_disconnect_and_permissions() {
    let server = MockCloudServer::start();
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");

    // 1. Wrong token is rejected and does NOT create config file.
    let bad = spock_cmd(&cfg_path)
        .args(["cloud", "connect", &server.url, "--token", "wrong-token"])
        .output()
        .unwrap();
    assert!(!bad.status.success(), "wrong token should fail");
    assert!(!cfg_path.exists(), "config should not be written on auth failure");

    // 2. Valid token + --default succeeds and saves config with 0600 permissions.
    let ok = spock_cmd(&cfg_path)
        .args(["cloud", "connect", &server.url, "--token", TEST_TOKEN, "--default", "--json"])
        .output()
        .unwrap();
    assert!(ok.status.success(), "stderr: {}", String::from_utf8_lossy(&ok.stderr));
    let conn_json: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(conn_json["connected"], true);
    assert_eq!(conn_json["default"], true);
    assert_eq!(conn_json["health"]["authenticated"], true);
    assert!(cfg_path.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "cloud.json must be mode 0600, got {:o}", mode);
    }

    // 3. `spock cloud status --json` reports healthy, runtimes, and default=true.
    let status = spock_cmd(&cfg_path).args(["cloud", "status", "--json"]).output().unwrap();
    assert!(status.status.success());
    let st_json: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(st_json["connected"], true);
    assert_eq!(st_json["healthy"], true);
    assert_eq!(st_json["default"], true);
    assert!(st_json["health"]["runtimes"].as_array().unwrap().iter().any(|v| v == "wasm"));

    // 4. `spock cloud disconnect` clears saved config.
    let disc = spock_cmd(&cfg_path).args(["cloud", "disconnect", "--json"]).output().unwrap();
    assert!(disc.status.success());
    assert!(!cfg_path.exists());

    let after = spock_cmd(&cfg_path).args(["cloud", "status", "--json"]).output().unwrap();
    assert!(after.status.success());
    let after_json: Value = serde_json::from_slice(&after.stdout).unwrap();
    assert_eq!(after_json["connected"], false);
}

#[test]
fn cloud_test_sharded_dedup_and_bit_for_bit_local_replay() {
    let server = MockCloudServer::start();
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");

    // Create a self-contained project with a spec + deterministic JS simulator
    // that triggers an illegal jump ONLY on seed == 17.
    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("spec")).unwrap();
    fs::write(proj.join("spock.toml"), "").unwrap();

    let spec_path = proj.join("spec/counter.spock");
    fs::write(
        &spec_path,
        r#"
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
"#,
    )
    .unwrap();

    fs::write(
        proj.join("sim.mjs"),
        r#"
export function run(ctx) {
  let count = 0;
  ctx.init({ count });
  for (let i = 0; i < ctx.steps; i++) {
    if (ctx.seed === 17 && i === 3) {
      // Deterministic bug on seed 17, step 3: illegal jump +2!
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
"#,
    )
    .unwrap();

    // Connect with --default enabled so `spock test` auto-routes to cloud.
    let conn = spock_cmd(&cfg_path)
        .args(["cloud", "connect", &server.url, "--token", TEST_TOKEN, "--default"])
        .output()
        .unwrap();
    assert!(conn.status.success(), "stderr: {}", String::from_utf8_lossy(&conn.stderr));

    // 1. Run `spock test` (auto-cloud) across 4 shards.
    let cloud_out = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "spec/counter.spock", "--shards", "4", "--json"])
        .output()
        .unwrap();
    assert_eq!(cloud_out.status.code(), Some(1), "failing test should exit 1");
    let cloud_arr: Vec<Value> = serde_json::from_slice(&cloud_out.stdout).unwrap();
    assert_eq!(cloud_arr.len(), 1);
    let cloud_res = &cloud_arr[0];
    assert_eq!(cloud_res["passed"], false);
    assert_eq!(cloud_res["actual"], "diverges");
    assert_eq!(cloud_res["failed_seed"], 17);
    assert_eq!(
        cloud_res["replay"],
        "spock test spec/counter.spock --test failing_on_17 --seed 17 --steps 10"
    );
    assert_eq!(
        server.state.shard_dispatch_count.load(Ordering::Relaxed),
        4,
        "expected 4 parallel container shards"
    );
    let uploads_after_first = server.state.upload_count.load(Ordering::Relaxed);
    assert!(uploads_after_first >= 2, "expected spec + sim uploaded, got {uploads_after_first}");

    // 2. Second cloud run must NOT re-upload unchanged artifacts (content-addressed dedup!).
    let cloud_out2 = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "spec/counter.spock", "--shards", "4", "--json"])
        .output()
        .unwrap();
    assert_eq!(cloud_out2.status.code(), Some(1));
    assert_eq!(
        server.state.upload_count.load(Ordering::Relaxed),
        uploads_after_first,
        "unchanged artifacts must not be re-uploaded"
    );

    // 3. Bit-for-bit local replay of cloud-discovered seed 17 with `--local` (overriding default cloud!).
    let shards_before_local = server.state.shard_dispatch_count.load(Ordering::Relaxed);
    let local_out = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args([
            "test",
            "spec/counter.spock",
            "--filter",
            "failing_on_17",
            "--seed",
            "17",
            "--local",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(local_out.status.code(), Some(1));
    assert_eq!(
        server.state.shard_dispatch_count.load(Ordering::Relaxed),
        shards_before_local,
        "--local must bypass cloud"
    );
    let local_arr: Vec<Value> = serde_json::from_slice(&local_out.stdout).unwrap();
    let local_res = &local_arr[0];
    assert_eq!(local_res["failed_seed"], cloud_res["failed_seed"]);
    assert_eq!(local_res["actual"], cloud_res["actual"]);
    assert_eq!(
        local_res["detail"], cloud_res["detail"],
        "local replay trace must match cloud-discovered failing seed bit-for-bit"
    );
}

#[test]
fn cloud_check_and_prove_match_local_output() {
    let server = MockCloudServer::start();
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");

    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("spec")).unwrap();
    fs::write(
        proj.join("spec/counter.spock"),
        r#"
struct State {
    count: Int,
}

impl State {
    action init() -> State {
        State { count: 0 }
    }
    action inc(self) -> State {
        require self.count < 4;
        State { count: self.count + 1 }
    }
    action next(self) -> State {
        self.inc()
    }
    fn in_bounds(self) -> Bool {
        self.count >= 0 && self.count <= 4
    }
}

model counter {
    init = State::init;
    next = State::next;
    invariants = [State::in_bounds];
    deadlock = false;
}
"#,
    )
    .unwrap();

    // Connect WITHOUT --default, then opt in explicitly with --cloud.
    let conn = spock_cmd(&cfg_path)
        .args(["cloud", "connect", &server.url, "--token", TEST_TOKEN])
        .output()
        .unwrap();
    assert!(conn.status.success());

    // `spock check --cloud --json` matches `spock check --local --json`.
    let cloud_check = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["check", "spec/counter.spock", "--cloud", "--json"])
        .output()
        .unwrap();
    let local_check = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["check", "spec/counter.spock", "--local", "--json"])
        .output()
        .unwrap();
    assert_eq!(cloud_check.status.code(), Some(0));
    assert_eq!(cloud_check.status.code(), local_check.status.code());
    assert_eq!(server.state.check_calls.load(Ordering::Relaxed), 1);

    let cloud_json: Value = serde_json::from_slice(&cloud_check.stdout).unwrap();
    let local_json: Value = serde_json::from_slice(&local_check.stdout).unwrap();
    assert_eq!(cloud_json["outcome"], local_json["outcome"]);
    assert_eq!(cloud_json["states"]["distinct"], local_json["states"]["distinct"]);

    // If `z3` is on PATH, also verify `spock prove --cloud --json` matches local.
    if Command::new("z3").arg("--version").output().is_ok_and(|o| o.status.success()) {
        let cloud_prove = spock_cmd(&cfg_path)
            .current_dir(&proj)
            .args(["prove", "spec/counter.spock", "--cloud", "--json"])
            .output()
            .unwrap();
        let local_prove = spock_cmd(&cfg_path)
            .current_dir(&proj)
            .args(["prove", "spec/counter.spock", "--local", "--json"])
            .output()
            .unwrap();
        assert_eq!(cloud_prove.status.code(), Some(0));
        assert_eq!(cloud_prove.status.code(), local_prove.status.code());
        assert_eq!(server.state.prove_calls.load(Ordering::Relaxed), 1);

        let cp: Value = serde_json::from_slice(&cloud_prove.stdout).unwrap();
        let lp: Value = serde_json::from_slice(&local_prove.stdout).unwrap();
        assert_eq!(cp["outcome"], lp["outcome"]);
    }
}
