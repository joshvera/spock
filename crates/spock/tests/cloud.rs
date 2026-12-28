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

    // Verify `spock prove --cloud --json` matches local (using the built-in native solver).
    {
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

/// Minimal single-purpose HTTP test server for verifying CLI security & edge-case behavior.
struct CustomHttpServer {
    url: String,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl CustomHttpServer {
    fn start(
        handler: impl Fn(&str, &str, &HashMap<String, String>, &[u8]) -> (u16, Value)
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind custom server");
        let addr = listener.local_addr().unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let sd = Arc::clone(&shutdown);
        let handler = Arc::new(handler);
        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if sd.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                let h = Arc::clone(&handler);
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                        return;
                    }
                    let parts: Vec<&str> = req_line.split_whitespace().collect();
                    if parts.len() < 2 {
                        return;
                    }
                    let method = parts[0].to_owned();
                    let path = parts[1].to_owned();
                    let mut headers = HashMap::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            break;
                        }
                        let t = line.trim_end_matches(['\r', '\n']);
                        if t.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = t.split_once(':') {
                            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                        }
                    }
                    let cl: usize =
                        headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let mut body = vec![0u8; cl];
                    if cl > 0 && reader.read_exact(&mut body).is_err() {
                        return;
                    }
                    let (status, val) = h(&method, &path, &headers, &body);
                    let payload = val.to_string();
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                        payload.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                });
            }
        });
        Self { url: format!("http://{addr}"), shutdown, handle: Some(handle) }
    }
}

impl Drop for CustomHttpServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[test]
fn cloud_login_validates_verification_url_fails_fast_and_preserves_node_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");

    // 1. Mismatched origin verification_url must be rejected immediately.
    let bad_origin = CustomHttpServer::start(|method, path, _, _| match (method, path) {
        ("POST", "/api/cli/device/start") => (
            200,
            json!({
                "device_code": "dev-1",
                "user_code": "ABCD-1234",
                "verification_url": "https://evil.example.com/cli/login?code=ABCD-1234",
                "interval": 1,
            }),
        ),
        _ => (404, json!({ "error": "not found" })),
    });
    let r1 = spock_cmd(&cfg_path)
        .args(["cloud", "login", &bad_origin.url, "--no-browser"])
        .output()
        .unwrap();
    assert!(!r1.status.success(), "mismatched verification_url must fail");
    assert!(
        String::from_utf8_lossy(&r1.stderr).contains("origin does not match"),
        "stderr={}",
        String::from_utf8_lossy(&r1.stderr)
    );
    assert!(!cfg_path.exists());

    // 2. Persistent 400 on /api/cli/device/poll must fail fast instead of hanging.
    let poll_calls = Arc::new(AtomicUsize::new(0));
    let poll_calls_srv = Arc::clone(&poll_calls);
    let url_slot: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let url_slot_srv = Arc::clone(&url_slot);
    let fail_fast_srv = CustomHttpServer::start(move |method, path, _, _| match (method, path) {
        ("POST", "/api/cli/device/start") => {
            let base = url_slot_srv.lock().unwrap().clone();
            (
                200,
                json!({
                    "device_code": "dev-2",
                    "user_code": "EFGH-5678",
                    "verification_url": format!("{base}/cli/login?code=EFGH-5678"),
                    "interval": 1,
                }),
            )
        }
        ("POST", "/api/cli/device/poll") => {
            poll_calls_srv.fetch_add(1, Ordering::SeqCst);
            (400, json!({ "error": "invalid device_code" }))
        }
        _ => (404, json!({ "error": "not found" })),
    });
    *url_slot.lock().unwrap() = fail_fast_srv.url.clone();
    let r2 = spock_cmd(&cfg_path)
        .args(["cloud", "login", &fail_fast_srv.url, "--no-browser"])
        .output()
        .unwrap();
    assert!(!r2.status.success(), "HTTP 400 poll must fail fast");
    assert_eq!(poll_calls.load(Ordering::SeqCst), 1, "must fail on first 400 without retrying");

    // 3. Successful login preserves existing `node_*` fields in cloud.json!
    fs::write(
        &cfg_path,
        json!({
            "endpoint": "https://old.example.com",
            "auth_mode": "bearer",
            "token": "old_tok",
            "default": false,
            "node_joined": true,
            "node_name": "studio-box",
            "node_slots": 6,
            "node_docker": true,
            "node_tags": ["arm64", "gpu"]
        })
        .to_string(),
    )
    .unwrap();

    let ok_url_slot: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let ok_url_srv = Arc::clone(&ok_url_slot);
    let ok_srv = CustomHttpServer::start(move |method, path, _, _| match (method, path) {
        ("POST", "/api/cli/device/start") => {
            let base = ok_url_srv.lock().unwrap().clone();
            (
                200,
                json!({
                    "device_code": "dev-3",
                    "user_code": "OKAY-9999",
                    "verification_url": format!("{base}/cli/login?code=OKAY-9999"),
                    "interval": 1,
                }),
            )
        }
        ("POST", "/api/cli/device/poll") => {
            (200, json!({ "status": "approved", "token": "spock_fresh_tok", "user": "alice" }))
        }
        _ => (404, json!({ "error": "not found" })),
    });
    *ok_url_slot.lock().unwrap() = ok_srv.url.clone();
    let r3 = spock_cmd(&cfg_path)
        .args(["cloud", "login", &ok_srv.url, "--no-browser", "--json"])
        .output()
        .unwrap();
    assert!(r3.status.success(), "stderr={}", String::from_utf8_lossy(&r3.stderr));
    let saved: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert_eq!(saved["token"], "spock_fresh_tok");
    assert_eq!(saved["node_joined"], true);
    assert_eq!(saved["node_name"], "studio-box");
    assert_eq!(saved["node_slots"], 6);
    assert_eq!(saved["node_docker"], true);
    assert_eq!(saved["node_tags"], json!(["arm64", "gpu"]));
}

#[test]
fn cloud_does_not_leak_cf_access_headers_to_http_or_bearer_endpoints() {
    let saw_cf_header = Arc::new(AtomicBool::new(false));
    let saw_flag = Arc::clone(&saw_cf_header);
    let srv = CustomHttpServer::start(move |method, path, headers, _| {
        if headers.contains_key("cf-access-client-id")
            || headers.contains_key("cf-access-client-secret")
        {
            saw_flag.store(true, Ordering::SeqCst);
        }
        match (method, path) {
            ("GET", "/health") => (
                200,
                json!({
                    "ok": true,
                    "service": "spock-cloud-mock",
                    "version": "0.18.0",
                    "auth_required": true,
                    "authenticated": true,
                }),
            ),
            ("GET", "/v1/nodes") => (404, json!({ "error": "not found" })),
            ("GET", "/api/nodes") => (
                200,
                json!({
                    "nodes": [{
                        "nodeId": "cloud-node-1",
                        "name": "Mac Studio",
                        "os": "macos",
                        "arch": "aarch64",
                        "slots": 8,
                        "sandbox": "docker",
                        "version": "0.18.0",
                        "busyCount": 1,
                        "lastSeenAt": 1700000000000u64,
                        "tags": ["arm64"]
                    }]
                }),
            ),
            _ => (404, json!({ "error": "not found" })),
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");

    let conn = spock_cmd(&cfg_path)
        .env("CF_ACCESS_CLIENT_ID", "secret-client-id")
        .env("CF_ACCESS_CLIENT_SECRET", "secret-client-secret")
        .args(["cloud", "connect", &srv.url, "--token", TEST_TOKEN])
        .output()
        .unwrap();
    assert!(conn.status.success(), "stderr={}", String::from_utf8_lossy(&conn.stderr));

    // Also verifies CLI-28 `/api/nodes` fallback in `spock cloud status --json`!
    let status = spock_cmd(&cfg_path)
        .env("CF_ACCESS_CLIENT_ID", "secret-client-id")
        .env("CF_ACCESS_CLIENT_SECRET", "secret-client-secret")
        .args(["cloud", "status", "--json"])
        .output()
        .unwrap();
    assert!(status.status.success(), "stderr={}", String::from_utf8_lossy(&status.stderr));
    let st: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(st["nodes"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(st["nodes"][0]["node_id"], "cloud-node-1");

    assert!(
        !saw_cf_header.load(Ordering::SeqCst),
        "CF_ACCESS_CLIENT_ID/SECRET must NEVER be sent to http:// or Bearer-mode endpoints"
    );
}

#[test]
fn cloud_rejects_path_traversal_ids_and_guards_unknown_poll_status() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");
    let srv = CustomHttpServer::start(|method, path, _, _| match (method, path) {
        ("GET", "/health") => (
            200,
            json!({ "ok": true, "service": "mock", "version": "0.18.0", "auth_required": false, "authenticated": true }),
        ),
        ("POST", "/v1/artifacts/check") => (200, json!({ "present": [], "missing": [] })),
        ("POST", "/v1/test") => (
            202,
            json!({
                "job_id": "job-99",
                "shards": 1,
                "instance_type": "standard-1",
                "poll_url": "/v1/jobs/job-99"
            }),
        ),
        ("GET", "/v1/jobs/job-99") => {
            (200, json!({ "job": { "status": "mysterious_state", "output": {} } }))
        }
        _ => (404, json!({ "error": "not found" })),
    });

    let conn = spock_cmd(&cfg_path)
        .args(["cloud", "connect", &srv.url, "--token", TEST_TOKEN])
        .output()
        .unwrap();
    assert!(conn.status.success());

    // CLI-21: invalid IDs with `/`, `..`, `?`, `#` must fail before making HTTP calls.
    for args in [
        vec!["cloud", "jobs", "logs", "../admin"],
        vec!["cloud", "jobs", "cancel", "id?x=1"],
        vec!["cloud", "findings", "show", "a/b"],
        vec!["cloud", "findings", "verify", "id#frag"],
        vec!["cloud", "status", "--drain", "../node"],
    ] {
        let out = spock_cmd(&cfg_path).args(&args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for invalid ID in {args:?}, stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // CLI-28: unknown async poll status must fail (never silently pass) & print fixed cancel hint.
    let proj = tmp.path().join("proj");
    fs::create_dir_all(&proj).unwrap();
    fs::write(
        proj.join("mini.spock"),
        r#"
struct S { x: Int }
impl S {
    action init() -> S { S { x: 0 } }
    action next(self) -> S { self }
}
model m { init = S::init; next = S::next; deadlock = false; }
test t { model = m; mode = dst; runtime = js; entry = "sim.mjs"; seeds = 1; steps = 1; }
"#,
    )
    .unwrap();
    fs::write(proj.join("sim.mjs"), "export function run(ctx) { ctx.init({ x: 0 }); }\n").unwrap();

    let out = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "mini.spock", "--cloud"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "unknown job status must fail");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        stderr.contains("spock cloud jobs cancel job-99"),
        "expected fixed cancel hint in stderr: {stderr}"
    );
    assert!(
        combined.contains("unexpected cloud job status"),
        "expected unknown status error in output: {combined}"
    );
}

#[test]
fn cloud_join_ws_protocol_call_id_query_params_and_sandbox_guards() {
    use futures_util::{SinkExt as _, StreamExt as _};
    use tokio::net::TcpListener as TokioTcpListener;
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
    };

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let listener = TokioTcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let captured_uri = Arc::new(Mutex::new(String::new()));
        let captured_uri_srv = Arc::clone(&captured_uri);

        let server_task = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_hdr_async(
                tcp,
                move |req: &Request, resp: Response| {
                    *captured_uri_srv.lock().unwrap() = req.uri().to_string();
                    Ok(resp)
                },
            )
            .await
            .unwrap();
            let (mut sink, mut stream) = ws.split();

            // 1. Receive `hello`.
            let hello_msg = stream.next().await.unwrap().unwrap();
            let hello: Value = serde_json::from_str(hello_msg.to_text().unwrap()).unwrap();
            assert_eq!(hello["type"], "hello");
            assert_eq!(hello["slots"], 2);

            // 2. Send RPC with `call_id` -> expect `rpc_result` with `"call_id"`.
            sink.send(Message::Text(
                json!({ "type": "rpc", "call_id": "call-42", "method": "ping", "params": {} })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            let r1_msg = loop {
                let m = stream.next().await.unwrap().unwrap();
                let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
                if v["type"] == "rpc_result" {
                    break v;
                }
            };
            assert_eq!(r1_msg["call_id"], "call-42");
            assert!(r1_msg.get("rpc_id").is_none(), "must serialize call_id, not rpc_id");
            assert_eq!(r1_msg["ok"], true);

            // 3. Send legacy `rpc_id` alias -> expect `call_id` in reply.
            sink.send(Message::Text(
                json!({ "type": "rpc", "rpc_id": "legacy-7", "method": "ping", "params": {} })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            let r2_msg = loop {
                let m = stream.next().await.unwrap().unwrap();
                let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
                if v["type"] == "rpc_result" {
                    break v;
                }
            };
            assert_eq!(r2_msg["call_id"], "legacy-7");
            assert_eq!(r2_msg["ok"], true);

            // 4. Send `explore/run_cmd` without `--docker` -> MUST be refused!
            sink.send(Message::Text(
                json!({
                    "type": "rpc",
                    "call_id": "call-runcmd",
                    "method": "explore",
                    "params": { "action": "run_cmd", "repo": "owner/repo", "cmd": "id" }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            let r3_msg = loop {
                let m = stream.next().await.unwrap().unwrap();
                let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
                if v["type"] == "rpc_result" {
                    break v;
                }
            };
            assert_eq!(r3_msg["call_id"], "call-runcmd");
            assert_eq!(r3_msg["ok"], false);
            assert!(
                r3_msg["error"].as_str().unwrap_or("").contains("--docker"),
                "unexpected error: {r3_msg}"
            );

            // 5. Send `spock_check` -> must pass using `--local --root <tmp>` even when
            //    `cloud.json` has `default: true`!
            sink.send(Message::Text(
                json!({
                    "type": "rpc",
                    "call_id": "call-check",
                    "method": "spock_check",
                    "params": {
                        "source": "struct S { x: Int }\nimpl S { action init() -> S { S { x: 0 } } action next(self) -> S { self } }\nmodel m { init = S::init; next = S::next; deadlock = false; }\n"
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            let r4_msg = loop {
                let m = stream.next().await.unwrap().unwrap();
                let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
                if v["type"] == "rpc_result" {
                    break v;
                }
            };
            assert_eq!(r4_msg["call_id"], "call-check");
            assert_eq!(r4_msg["ok"], true, "spock_check RPC failed: {r4_msg}");
            assert_eq!(r4_msg["data"]["ok"], true, "spock_check failed: {r4_msg}");

            let _ = sink.send(Message::Close(None)).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let cfg_path = tmp.path().join("cloud.json");
        // Write a `default: true` config pointing to a dead endpoint so `spock_check` would fail
        // if `--local` were missing!
        fs::write(
            &cfg_path,
            json!({
                "endpoint": "http://127.0.0.1:1",
                "auth_mode": "bearer",
                "token": "dead",
                "default": true
            })
            .to_string(),
        )
        .unwrap();

        let mut child = spock_cmd(&cfg_path)
            .args([
                "cloud",
                "join",
                &format!("http://{addr}"),
                "--token",
                "spock_ws_secret",
                "--name",
                "My Node",
                "--slots",
                "2",
                "--foreground",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(15), server_task)
            .await
            .expect("WS test timed out")
            .unwrap();

        let _ = child.kill();
        let _ = child.wait();

        let uri = captured_uri.lock().unwrap().clone();
        assert!(uri.starts_with("/ws/node?"), "unexpected WS URI: {uri}");
        assert!(uri.contains("name=My%20Node"), "missing encoded name in URI: {uri}");
        assert!(uri.contains("slots=2"), "missing slots in URI: {uri}");
        assert!(uri.contains("sandbox=local"), "missing sandbox in URI: {uri}");
        assert!(uri.contains(&format!("os={}", std::env::consts::OS)), "missing os: {uri}");
        assert!(uri.contains(&format!("arch={}", std::env::consts::ARCH)), "missing arch: {uri}");
    });
}

/// R2-CLI-06: `spock cloud join` must stop reconnecting immediately on HTTP 401/403
/// handshake rejections and on WebSocket CloseFrame codes 4000 (replaced -> clean exit 0)
/// and 4001 (revoked -> non-zero error exit).
#[test]
fn cloud_node_exits_without_reconnecting_on_401_403_and_close_4000_4001() {
    use futures_util::{SinkExt as _, StreamExt as _};
    use tokio::net::TcpListener as AsyncTcpListener;
    use tokio_tungstenite::{
        accept_async,
        tungstenite::{
            Message,
            protocol::{CloseFrame, frame::coding::CloseCode},
        },
    };

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");

    // 1. HTTP 401 and 403 handshake rejections must exit non-zero after 1 attempt (no retry loop).
    for status_line in ["HTTP/1.1 401 Unauthorized", "HTTP/1.1 403 Forbidden"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let connects = Arc::new(AtomicUsize::new(0));
        let connects_srv = Arc::clone(&connects);
        let status_owned = status_line.to_owned();
        let srv = thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let n = connects_srv.fetch_add(1, Ordering::SeqCst) + 1;
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let resp =
                    format!("{status_owned}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
                if n >= 1 {
                    break;
                }
            }
        });

        let started = Instant::now();
        let out = spock_cmd(&cfg_path)
            .args([
                "cloud",
                "join",
                &format!("http://{addr}"),
                "--token",
                "spock_bad",
                "--foreground",
            ])
            .output()
            .expect("run spock cloud join");
        let _ = srv.join();
        assert!(!out.status.success(), "{status_line} must exit non-zero, got {:?}", out.status);
        assert_eq!(connects.load(Ordering::SeqCst), 1, "{status_line} must not reconnect");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{status_line} hung instead of exiting immediately"
        );
    }

    // 2. WebSocket CloseFrame 4001 (revoked -> non-zero) and 4000 (replaced -> clean exit 0).
    for (code_u16, expect_success, reason) in
        [(4001u16, false, "token revoked"), (4000u16, true, "duplicate node replaced")]
    {
        rt.block_on(async {
            let listener = AsyncTcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let connects = Arc::new(AtomicUsize::new(0));
            let connects_srv = Arc::clone(&connects);
            let srv_task = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                connects_srv.fetch_add(1, Ordering::SeqCst);
                let ws = accept_async(tcp).await.unwrap();
                let (mut sink, mut stream) = ws.split();
                let _ = stream.next().await; // hello
                let _ = sink
                    .send(Message::Close(Some(CloseFrame {
                        code: CloseCode::from(code_u16),
                        reason: reason.into(),
                    })))
                    .await;
            });

            let cfg_clone = cfg_path.clone();
            let started = Instant::now();
            let out = tokio::task::spawn_blocking(move || {
                spock_cmd(&cfg_clone)
                    .args([
                        "cloud",
                        "join",
                        &format!("http://{addr}"),
                        "--token",
                        "spock_ws_secret",
                        "--foreground",
                    ])
                    .output()
                    .expect("run spock cloud join")
            })
            .await
            .unwrap();

            tokio::time::timeout(std::time::Duration::from_secs(5), srv_task)
                .await
                .expect("WS close server timed out")
                .unwrap();

            assert_eq!(
                out.status.success(),
                expect_success,
                "close {code_u16} unexpected status {:?}; stderr={}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(connects.load(Ordering::SeqCst), 1, "close {code_u16} must not reconnect");
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "close {code_u16} took too long"
            );
        });
    }
}

/// R3-BRG-02: CLI refuses out-of-root exfiltration via untrusted `.spock` specs, symlinks,
/// and sensitive files BEFORE uploading any artifacts.
#[test]
fn r3_brg_02_cli_blocks_exfiltration_via_untrusted_spec_and_symlinks() {
    let server = MockCloudServer::start();
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");
    let conn = spock_cmd(&cfg_path)
        .args(["cloud", "connect", &server.url, "--token", TEST_TOKEN])
        .output()
        .unwrap();
    assert!(conn.status.success());

    let outside = tmp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let secret = outside.join("secret.js");
    fs::write(&secret, "export function run() {}\n").unwrap();
    let outside_spec = outside.join("secret.spock");
    fs::write(&outside_spec, "struct S { x: Int }\n").unwrap();

    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("spec")).unwrap();
    fs::write(proj.join("spock.toml"), "").unwrap();

    // 1. Untrusted `.spock` referencing `../outside/secret.js` in `entry` must fail with 0 uploads.
    let spec_path = proj.join("spec/evil.spock");
    fs::write(
        &spec_path,
        r#"
struct S { x: Int }
impl S {
    action init() -> S { S { x: 0 } }
    action next(self) -> S { self }
}
model m { init = S::init; next = S::next; deadlock = false; }
test steal {
    model = m;
    mode = dst;
    runtime = js;
    entry = "../outside/secret.js";
    seeds = 1;
    steps = 1;
}
"#,
    )
    .unwrap();

    let out = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "spec/evil.spock", "--cloud", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "out-of-root entry must fail");
    let arr: Vec<Value> = serde_json::from_slice(&out.stdout).expect("valid JSON test output");
    assert!(
        arr[0]["detail"].as_str().unwrap_or("").contains("out-of-root"),
        "expected out-of-root error: {arr:?}"
    );
    assert_eq!(server.state.upload_count.load(Ordering::Relaxed), 0);

    // 2. Escaping `.spock` symlink in `./spec` must fail `spock check --cloud` with 0 uploads.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside_spec, proj.join("spec/escape.spock")).unwrap();
        let chk = spock_cmd(&cfg_path)
            .current_dir(&proj)
            .args(["check", "--cloud", "--json"])
            .output()
            .unwrap();
        assert!(!chk.status.success(), "escaping symlink in spec/ must fail check --cloud");
        let stderr = String::from_utf8_lossy(&chk.stderr);
        assert!(stderr.contains("out-of-root symlink"), "unexpected stderr: {stderr}");
        assert_eq!(server.state.upload_count.load(Ordering::Relaxed), 0);
        fs::remove_file(proj.join("spec/escape.spock")).unwrap();
    }
}

/// R3-BRG-05: `spock check --cloud` with no paths passes the default directory relative path
/// (`spec`) in `remote_paths`, so library-only `.spock` files without models are skipped just like
/// local `spock check`.
#[test]
fn r3_brg_05_cloud_check_default_spec_dir_skips_library_files() {
    let captured_paths: Arc<Mutex<Option<Vec<String>>>> = Arc::new(Mutex::new(None));
    let cap_srv = Arc::clone(&captured_paths);
    let artifacts: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
    let arts_srv = Arc::clone(&artifacts);
    let spock_bin = PathBuf::from(env!("CARGO_BIN_EXE_spock"));

    let srv = CustomHttpServer::start(move |method, path, _headers, body| match (method, path) {
        ("GET", "/health") => (200, json!({ "ok": true, "authenticated": true })),
        ("POST", "/v1/artifacts/check") => {
            let req: Value = serde_json::from_slice(body).unwrap_or_default();
            let hashes: Vec<String> = req["hashes"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            (200, json!({ "present": [], "missing": hashes }))
        }
        ("POST", "/v1/artifacts") => {
            let h = sha256_hex(body);
            arts_srv.lock().unwrap().insert(h.clone(), body.to_vec());
            (200, json!({ "hash": h, "size": body.len(), "existed": false }))
        }
        ("POST", "/v1/check") => {
            let req: Value = serde_json::from_slice(body).unwrap();
            let paths: Vec<String> = req["paths"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            *cap_srv.lock().unwrap() = Some(paths.clone());

            let dir = tempfile::tempdir().unwrap();
            let store = arts_srv.lock().unwrap();
            for f in req["files"].as_array().cloned().unwrap_or_default() {
                let rel = f["path"].as_str().unwrap();
                let hash = f["hash"].as_str().unwrap();
                let dest = dir.path().join(rel);
                if let Some(par) = dest.parent() {
                    fs::create_dir_all(par).unwrap();
                }
                fs::write(&dest, store.get(hash).unwrap()).unwrap();
            }
            let mut cmd = Command::new(&spock_bin);
            cmd.current_dir(dir.path()).args(["check", "--local", "--json"]);
            for p in &paths {
                cmd.arg(p);
            }
            let out = cmd.output().unwrap();
            (
                200,
                json!({
                    "exit_code": out.status.code().unwrap_or(1),
                    "stdout": String::from_utf8_lossy(&out.stdout),
                    "stderr": String::from_utf8_lossy(&out.stderr),
                    "elapsed_ms": 1,
                    "runner_id": "check-0",
                }),
            )
        }
        _ => (404, json!({ "error": "not found" })),
    });

    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");
    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("spec")).unwrap();
    // Library file with NO `model` block:
    fs::write(proj.join("spec/lib.spock"), "fn inc(x: Int) -> Int { x + 1 }\n").unwrap();
    // Entry model that imports `lib`:
    fs::write(
        proj.join("spec/app.spock"),
        r#"
use lib;
struct S { x: Int }
impl S {
    action init() -> S { S { x: 0 } }
    action next(self) -> S {
        require self.x < 2;
        S { x: lib::inc(self.x) }
    }
}
model app {
    init = S::init;
    next = S::next;
    deadlock = false;
}
"#,
    )
    .unwrap();

    fs::write(
        &cfg_path,
        json!({ "endpoint": srv.url, "auth_mode": "bearer", "token": TEST_TOKEN, "default": false })
            .to_string(),
    )
    .unwrap();

    let out = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["check", "--cloud", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "default-dir cloud check with library file must succeed; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        captured_paths.lock().unwrap().as_deref(),
        Some(&["spec".to_owned()][..]),
        "default-dir cloud check must send relative default dir `spec` instead of enumerating files"
    );
}

/// R3-BRG-06: `--snapshot` uploads local `.snap` files via `POST /v1/snapshots`
/// (`application/octet-stream`) and sends the returned `snapshot.id`; remote IDs are validated
/// against `[A-Za-z0-9_-]{8,128}` BEFORE uploading artifacts.
#[test]
fn r3_brg_06_cloud_test_snapshot_uploads_local_file_and_validates_remote_id() {
    let artifact_uploads = Arc::new(AtomicUsize::new(0));
    let snapshot_uploads = Arc::new(AtomicUsize::new(0));
    let captured_snap_ct: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let captured_snap_bytes: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
    let captured_test_snap_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let au = Arc::clone(&artifact_uploads);
    let su = Arc::clone(&snapshot_uploads);
    let sct = Arc::clone(&captured_snap_ct);
    let sb = Arc::clone(&captured_snap_bytes);
    let tsid = Arc::clone(&captured_test_snap_id);

    let srv = CustomHttpServer::start(move |method, path, headers, body| match (method, path) {
        ("POST", "/v1/artifacts/check") => {
            let req: Value = serde_json::from_slice(body).unwrap_or_default();
            let hashes: Vec<String> = req["hashes"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            (200, json!({ "present": [], "missing": hashes }))
        }
        ("POST", "/v1/artifacts") => {
            au.fetch_add(1, Ordering::SeqCst);
            (200, json!({ "hash": sha256_hex(body), "size": body.len(), "existed": false }))
        }
        ("POST", "/v1/snapshots") => {
            su.fetch_add(1, Ordering::SeqCst);
            *sct.lock().unwrap() = headers.get("content-type").cloned();
            *sb.lock().unwrap() = Some(body.to_vec());
            (200, json!({ "snapshot": { "id": "snap_uploaded_99887766", "size": body.len() } }))
        }
        ("POST", "/v1/test") => {
            let req: Value = serde_json::from_slice(body).unwrap();
            *tsid.lock().unwrap() = req["snapshot_id"].as_str().map(str::to_owned);
            (
                200,
                json!({
                    "result": {
                        "spec": req["spec"],
                        "name": req["test_name"],
                        "model": "m",
                        "runtime": "js",
                        "entry": "sim.mjs",
                        "mode": "dst",
                        "passed": true,
                        "expected": "ok",
                        "actual": "ok",
                        "seeds_run": 1,
                        "failed_seed": null,
                        "seconds": 0.01,
                        "seeds_per_sec": 100.0,
                        "actions_covered": 1,
                        "actions_total": 1,
                        "fields_covered": 1,
                        "fields_total": 1,
                        "missing_actions": [],
                        "missing_fields": []
                    },
                    "cloud": {
                        "shards_requested": 1,
                        "shards_completed": 1,
                        "stopped_early": false,
                        "wall_ms": 10,
                        "runner_ids": ["r-0"]
                    }
                }),
            )
        }
        _ => (404, json!({ "error": "not found" })),
    });

    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");
    fs::write(
        &cfg_path,
        json!({ "endpoint": srv.url, "auth_mode": "bearer", "token": TEST_TOKEN, "default": false })
            .to_string(),
    )
    .unwrap();

    let proj = tmp.path().join("proj");
    fs::create_dir_all(&proj).unwrap();
    fs::write(proj.join("sim.mjs"), "export function run() {}\n").unwrap();
    fs::write(
        proj.join("a.spock"),
        r#"
struct S { x: Int }
impl S { action init() -> S { S { x: 0 } } action next(self) -> S { self } }
model m { init = S::init; next = S::next; deadlock = false; }
test t { model = m; mode = dst; runtime = js; entry = "sim.mjs"; seeds = 1; steps = 1; }
"#,
    )
    .unwrap();

    // 1. Invalid remote snapshot ID must fail BEFORE uploading any artifacts.
    let bad = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "a.spock", "--cloud", "--snapshot", "bad!id", "--json"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert_eq!(
        artifact_uploads.load(Ordering::SeqCst),
        0,
        "must not upload artifacts on bad snapshot id"
    );
    assert_eq!(snapshot_uploads.load(Ordering::SeqCst), 0);

    // 2. Local `.snap` file must upload via POST /v1/snapshots (application/octet-stream) and pass returned ID.
    let snap_bytes = b"SPOCK-SNAP-BINARY-DATA";
    fs::write(proj.join("boot.snap"), snap_bytes).unwrap();
    let ok_local = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "a.spock", "--cloud", "--snapshot", "boot.snap", "--json"])
        .output()
        .unwrap();
    assert!(ok_local.status.success(), "stdout={}", String::from_utf8_lossy(&ok_local.stdout));
    assert_eq!(snapshot_uploads.load(Ordering::SeqCst), 1);
    assert_eq!(captured_snap_ct.lock().unwrap().as_deref(), Some("application/octet-stream"));
    assert_eq!(captured_snap_bytes.lock().unwrap().as_deref(), Some(&snap_bytes[..]));
    assert_eq!(captured_test_snap_id.lock().unwrap().as_deref(), Some("snap_uploaded_99887766"));

    // 3. Valid remote snapshot ID passes through directly without calling POST /v1/snapshots.
    let ok_remote = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "a.spock", "--cloud", "--snapshot", "snap_remote_12345678", "--json"])
        .output()
        .unwrap();
    assert!(ok_remote.status.success());
    assert_eq!(
        snapshot_uploads.load(Ordering::SeqCst),
        1,
        "remote ID must not call POST /v1/snapshots"
    );
    assert_eq!(captured_test_snap_id.lock().unwrap().as_deref(), Some("snap_remote_12345678"));
}

/// R3-BRG-08: Relative `--entry-bin` resolves against CWD first (falling back to project root)
/// and returns an explicit error if the specified file does not exist.
#[test]
fn r3_brg_08_cloud_test_entry_bin_resolves_cwd_first_and_errors_when_missing() {
    let captured_entry_bins: Arc<Mutex<Option<Vec<String>>>> = Arc::new(Mutex::new(None));
    let ceb = Arc::clone(&captured_entry_bins);
    let uploads = Arc::new(AtomicUsize::new(0));
    let up = Arc::clone(&uploads);

    let srv = CustomHttpServer::start(move |method, path, _headers, body| match (method, path) {
        ("POST", "/v1/artifacts/check") => {
            let req: Value = serde_json::from_slice(body).unwrap_or_default();
            let hashes: Vec<String> = req["hashes"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            (200, json!({ "present": [], "missing": hashes }))
        }
        ("POST", "/v1/artifacts") => {
            up.fetch_add(1, Ordering::SeqCst);
            (200, json!({ "hash": sha256_hex(body), "size": body.len(), "existed": false }))
        }
        ("POST", "/v1/test") => {
            let req: Value = serde_json::from_slice(body).unwrap();
            *ceb.lock().unwrap() = Some(
                req["entry_bins"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
            );
            (
                200,
                json!({
                    "result": {
                        "spec": req["spec"],
                        "name": req["test_name"],
                        "model": "m",
                        "runtime": "exec",
                        "entry": "mybin",
                        "mode": "dst",
                        "passed": true,
                        "expected": "ok",
                        "actual": "ok",
                        "seeds_run": 1,
                        "failed_seed": null,
                        "seconds": 0.01,
                        "seeds_per_sec": 100.0,
                        "actions_covered": 1,
                        "actions_total": 1,
                        "fields_covered": 1,
                        "fields_total": 1,
                        "missing_actions": [],
                        "missing_fields": []
                    },
                    "cloud": {
                        "shards_requested": 1,
                        "shards_completed": 1,
                        "stopped_early": false,
                        "wall_ms": 10,
                        "runner_ids": ["r-0"]
                    }
                }),
            )
        }
        _ => (404, json!({ "error": "not found" })),
    });

    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");
    fs::write(
        &cfg_path,
        json!({ "endpoint": srv.url, "auth_mode": "bearer", "token": TEST_TOKEN, "default": false })
            .to_string(),
    )
    .unwrap();

    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("spec")).unwrap();
    fs::write(proj.join("spock.toml"), "").unwrap();
    fs::write(
        proj.join("spec/a.spock"),
        r#"
struct S { x: Int }
impl S { action init() -> S { S { x: 0 } } action next(self) -> S { self } }
model m { init = S::init; next = S::next; deadlock = false; }
test t { model = m; mode = dst; runtime = exec; entry = "mybin"; seeds = 1; steps = 1; }
"#,
    )
    .unwrap();

    // Missing `--entry-bin` must fail with explicit error and 0 uploads.
    let missing = spock_cmd(&cfg_path)
        .current_dir(tmp.path())
        .args([
            "test",
            "proj/spec/a.spock",
            "--cloud",
            "--entry-bin",
            "mybin=missing_bin",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    let arr: Vec<Value> = serde_json::from_slice(&missing.stdout).unwrap();
    assert!(
        arr[0]["detail"].as_str().unwrap_or("").contains("does not exist"),
        "expected explicit missing entry-bin error: {arr:?}"
    );
    assert_eq!(uploads.load(Ordering::SeqCst), 0);

    // Relative `--entry-bin` existing in CWD (`tmp/cwd_bin`) must resolve against CWD first!
    fs::write(tmp.path().join("cwd_bin"), "#!/bin/sh\nexit 0\n").unwrap();
    let ok = spock_cmd(&cfg_path)
        .current_dir(tmp.path())
        .args(["test", "proj/spec/a.spock", "--cloud", "--entry-bin", "mybin=cwd_bin", "--json"])
        .output()
        .unwrap();
    assert!(ok.status.success(), "stdout={}", String::from_utf8_lossy(&ok.stdout));
    let bins = captured_entry_bins.lock().unwrap().clone().unwrap_or_default();
    assert_eq!(bins, vec!["mybin=cwd_bin".to_owned()]);
}

/// R3-BRG-09: `spock check --cloud` validates `--max-memory` locally via `parse_size` BEFORE
/// cloud dispatch and threads `auto_symmetry` and `max_memory` through `CloudCheckRequest`.
#[test]
fn r3_brg_09_cloud_check_threads_auto_symmetry_and_validates_max_memory() {
    let check_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let cr = Arc::clone(&check_requests);
    let any_request = Arc::new(AtomicUsize::new(0));
    let ar = Arc::clone(&any_request);

    let srv = CustomHttpServer::start(move |method, path, _headers, body| {
        ar.fetch_add(1, Ordering::SeqCst);
        match (method, path) {
            ("POST", "/v1/artifacts/check") => (200, json!({ "present": [], "missing": [] })),
            ("POST", "/v1/check") => {
                let req: Value = serde_json::from_slice(body).unwrap();
                cr.lock().unwrap().push(req);
                (
                    200,
                    json!({
                        "exit_code": 0,
                        "stdout": "{\"ok\":true}\n",
                        "stderr": "",
                        "elapsed_ms": 5,
                        "runner_id": "check-0"
                    }),
                )
            }
            _ => (404, json!({ "error": "not found" })),
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");
    fs::write(
        &cfg_path,
        json!({ "endpoint": srv.url, "auth_mode": "bearer", "token": TEST_TOKEN, "default": false })
            .to_string(),
    )
    .unwrap();
    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("spec")).unwrap();
    fs::write(
        proj.join("spec/a.spock"),
        "struct S { x: Int }\nimpl S { action init() -> S { S { x: 0 } } action next(self) -> S { self } }\nmodel m { init = S::init; next = S::next; deadlock = false; }\n",
    )
    .unwrap();

    // 1. Invalid `--max-memory` must fail locally BEFORE hitting the cloud server!
    let bad = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["check", "spec/a.spock", "--cloud", "--max-memory", "not-a-size", "--json"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert_eq!(
        any_request.load(Ordering::SeqCst),
        0,
        "invalid --max-memory must not dispatch to cloud"
    );
    let err_json: Value = serde_json::from_slice(&bad.stderr).expect("stderr must be valid JSON");
    assert_eq!(err_json["kind"], "error");

    // 2. Valid `--auto-symmetry` and `--max-memory 256M` must be threaded into CloudCheckRequest.
    let ok = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args([
            "check",
            "spec/a.spock",
            "--cloud",
            "--auto-symmetry",
            "--max-memory",
            "256M",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(ok.status.success(), "stderr={}", String::from_utf8_lossy(&ok.stderr));
    let reqs = check_requests.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0]["auto_symmetry"], true);
    assert_eq!(reqs[0]["max_memory"], "256M");
}

/// R3-BRG-11: When a spec lives in a subdirectory of a project without `spock.toml` (e.g. Cargo.toml
/// project with `models/a.spock`), `spock test --cloud` synthesizes an empty `spock.toml` at project
/// root so the container resolves the exact same project root and finds root-relative `sim.mjs`.
#[test]
fn r3_brg_11_cloud_test_synthesizes_spock_toml_for_subdir_project() {
    let server = MockCloudServer::start();
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");
    fs::write(
        &cfg_path,
        json!({ "endpoint": server.url, "auth_mode": "bearer", "token": TEST_TOKEN, "default": false })
            .to_string(),
    )
    .unwrap();

    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("models")).unwrap();
    // Anchor project root with Cargo.toml (NO spock.toml on disk!):
    fs::write(proj.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    fs::write(
        proj.join("sim.mjs"),
        r#"
export function run(ctx) {
  ctx.init({ x: 0 });
  ctx.step("next", { x: 0 });
}
"#,
    )
    .unwrap();
    fs::write(
        proj.join("models/a.spock"),
        r#"
struct S { x: Int }
impl S {
    action init() -> S { S { x: 0 } }
    action next(self) -> S { self }
}
model m { init = S::init; next = S::next; deadlock = false; }
test t { model = m; mode = dst; runtime = js; entry = "sim.mjs"; seeds = 2; steps = 1; }
"#,
    )
    .unwrap();

    let out = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "models/a.spock", "--cloud", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cloud test must succeed via synthetic spock.toml; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let arr: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(arr[0]["passed"], true);
}

/// R3-BRG-12 & R3-BRG-14:
/// - `format_replay` emits `--cloud`, `--snapshot`, `--bundle` on failing cloud tests;
/// - embedded JS & Python DST drivers forward `test.args`;
/// - `--json` suppresses plain-text `spock cloud: ...` progress lines on stderr (sync + async 202)
///   and emits JSON for `parse_kv_flags` errors;
/// - seeds `> (2^53) - 2` are rejected on cloud BEFORE artifact upload.
#[test]
fn r3_brg_12_and_14_replay_args_json_stderr_and_safe_cloud_seed() {
    let uploads = Arc::new(AtomicUsize::new(0));
    let up = Arc::clone(&uploads);
    let polls = Arc::new(AtomicUsize::new(0));
    let pl = Arc::clone(&polls);

    let srv = CustomHttpServer::start(move |method, path, _headers, body| match (method, path) {
        ("POST", "/v1/artifacts/check") => {
            let req: Value = serde_json::from_slice(body).unwrap_or_default();
            let hashes: Vec<String> = req["hashes"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            (200, json!({ "present": [], "missing": hashes }))
        }
        ("POST", "/v1/artifacts") => {
            up.fetch_add(1, Ordering::SeqCst);
            (200, json!({ "hash": sha256_hex(body), "size": body.len(), "existed": false }))
        }
        ("POST", "/v1/test") => (
            202,
            json!({
                "job_id": "job-r3-14",
                "shards": 1,
                "instance_type": "lite",
                "poll_url": "/v1/jobs/job-r3-14"
            }),
        ),
        ("GET", "/v1/jobs/job-r3-14") => {
            pl.fetch_add(1, Ordering::SeqCst);
            (
                200,
                json!({
                    "job": {
                        "status": "failed",
                        "shardsCompleted": 1,
                        "shardsRequested": 1,
                        "output": {
                            "result": {
                                "spec": "spec/a.spock",
                                "name": "t",
                                "model": "m",
                                "runtime": "node",
                                "entry": "sim.mjs",
                                "mode": "dst",
                                "passed": false,
                                "expected": "ok",
                                "actual": "diverges",
                                "seeds_run": 1,
                                "failed_seed": 7,
                                "seconds": 0.01,
                                "seeds_per_sec": 100.0,
                                "actions_covered": 1,
                                "actions_total": 1,
                                "fields_covered": 1,
                                "fields_total": 1,
                                "missing_actions": [],
                                "missing_fields": []
                            },
                            "cloud": {
                                "shards_requested": 1,
                                "shards_completed": 1,
                                "stopped_early": true,
                                "wall_ms": 10,
                                "runner_ids": ["r-0"]
                            }
                        }
                    }
                }),
            )
        }
        _ => (404, json!({ "error": "not found" })),
    });

    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");
    fs::write(
        &cfg_path,
        json!({ "endpoint": srv.url, "auth_mode": "bearer", "token": TEST_TOKEN, "default": false })
            .to_string(),
    )
    .unwrap();

    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("spec")).unwrap();
    fs::write(proj.join("spock.toml"), "").unwrap();
    fs::write(proj.join("extra.txt"), "bundle-data").unwrap();
    // Script that fails unless `--marker ok` is forwarded via `test.args`!
    fs::write(
        proj.join("sim.mjs"),
        r#"
export function run(ctx) {
  if (!process.argv.includes("--marker") || !ctx.args.includes("ok")) {
    throw new Error("missing forwarded test.args: " + JSON.stringify(process.argv));
  }
  ctx.init({ x: 0 });
  ctx.step("next", { x: 0 });
}
"#,
    )
    .unwrap();
    fs::write(
        proj.join("spec/a.spock"),
        r#"
struct S { x: Int }
impl S { action init() -> S { S { x: 0 } } action next(self) -> S { self } }
model m { init = S::init; next = S::next; deadlock = false; }
test t {
    model = m;
    mode = dst;
    runtime = node;
    entry = "sim.mjs";
    args = ["--marker", "ok"];
    seeds = 1;
    steps = 1;
}
"#,
    )
    .unwrap();

    // 1. Local run verifies embedded node DST driver forwards `test.args` cleanly!
    let local_ok = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "spec/a.spock", "--local", "--json"])
        .output()
        .unwrap();
    assert!(
        local_ok.status.success(),
        "embedded node driver must forward test.args; stdout={} stderr={}",
        String::from_utf8_lossy(&local_ok.stdout),
        String::from_utf8_lossy(&local_ok.stderr)
    );

    // 2. `parse_kv_flags` error with `--json` must emit structured JSON on stderr.
    let bad_kv = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "spec/a.spock", "--entry-bin", "missing_equals", "--json"])
        .output()
        .unwrap();
    assert_eq!(bad_kv.status.code(), Some(2));
    let kv_err: Value = serde_json::from_slice(&bad_kv.stderr)
        .expect("parse_kv_flags error with --json must be valid JSON on stderr");
    assert_eq!(kv_err["kind"], "error");

    // 3. Seed > (2^53) - 2 (9_007_199_254_740_991) must fail BEFORE uploading artifacts.
    let unsafe_seed = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "spec/a.spock", "--cloud", "--seed", "9007199254740991", "--json"])
        .output()
        .unwrap();
    assert!(!unsafe_seed.status.success());
    let seed_arr: Vec<Value> = serde_json::from_slice(&unsafe_seed.stdout).unwrap();
    assert!(
        seed_arr[0]["detail"].as_str().unwrap_or("").contains("9007199254740990"),
        "expected safe cloud seed limit error: {seed_arr:?}"
    );
    assert_eq!(uploads.load(Ordering::SeqCst), 0, "unsafe seed must fail before artifact upload");

    // 4. Async cloud test with `--cloud --snapshot --bundle --json`:
    //    - stderr must NOT contain any plain-text `spock cloud:` progress lines;
    //    - replay command must emit `--cloud`, `--snapshot`, and `--bundle`.
    let cloud_fail = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args([
            "test",
            "spec/a.spock",
            "--cloud",
            "--snapshot",
            "snap_remote_12345678",
            "--bundle",
            "extra.txt",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(cloud_fail.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&cloud_fail.stderr);
    assert!(
        !stderr.contains("spock cloud:"),
        "--json must suppress plain-text `spock cloud:` progress lines; stderr={stderr:?}"
    );
    let fail_arr: Vec<Value> = serde_json::from_slice(&cloud_fail.stdout).unwrap();
    let replay = fail_arr[0]["replay"].as_str().unwrap_or("");
    assert!(replay.contains("--cloud"), "expected --cloud in replay: {replay}");
    assert!(
        replay.contains("--snapshot snap_remote_12345678"),
        "expected --snapshot in replay: {replay}"
    );
    assert!(replay.contains("--bundle extra.txt"), "expected --bundle in replay: {replay}");
    assert!(uploads.load(Ordering::SeqCst) > 0, "expected artifacts uploaded");
    assert!(polls.load(Ordering::SeqCst) > 0, "expected async job polled");
}

#[cfg(unix)]
#[test]
fn r4_c_01_cloud_test_rejects_escaping_spec_symlinks_before_upload() {
    let server = MockCloudServer::start();
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");

    let conn = spock_cmd(&cfg_path)
        .args(["cloud", "connect", &server.url, "--token", TEST_TOKEN])
        .output()
        .unwrap();
    assert!(conn.status.success());

    let outside = tmp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let outside_spec = outside.join("secret.spock");
    fs::write(
        &outside_spec,
        r#"
struct S { x: Int }
impl S {
    action init() -> S { S { x: 0 } }
    action next(self) -> S { self }
}
model m { init = S::init; next = S::next; deadlock = false; }
test leak {
    model = m;
    mode = dst;
    runtime = exec;
    entry = "secret_bin";
    seeds = 1;
    steps = 1;
}
"#,
    )
    .unwrap();
    fs::write(outside.join("secret_bin"), "#!/bin/sh\n").unwrap();

    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("spec")).unwrap();
    fs::write(proj.join("spock.toml"), "").unwrap();
    let escape_link = proj.join("spec/escape.spock");
    std::os::unix::fs::symlink(&outside_spec, &escape_link).unwrap();

    // 1. Default discovery (`spock test --cloud --json`) uses `walk_dir_contained` and rejects escaping symlink.
    let def_run = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "--cloud", "--json"])
        .output()
        .unwrap();
    assert!(!def_run.status.success(), "escaping symlink in default spec/ must fail");
    let def_err: Value = serde_json::from_slice(&def_run.stderr)
        .expect("discovery error with --json must be structured JSON on stderr");
    assert_eq!(def_err["kind"], "error");
    assert!(
        def_err["message"].as_str().unwrap_or("").contains("out-of-root symlink"),
        "unexpected stderr: {def_err}"
    );
    assert_eq!(server.state.upload_count.load(Ordering::Relaxed), 0);

    // 2. Explicit directory path (`spock test spec --cloud --json`) also rejects escaping symlink with 0 uploads.
    let dir_run = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "spec", "--cloud", "--json"])
        .output()
        .unwrap();
    assert!(!dir_run.status.success(), "escaping symlink in explicit dir must fail");
    let dir_err: Value = serde_json::from_slice(&dir_run.stderr)
        .expect("discovery error with --json must be structured JSON on stderr");
    assert!(
        dir_err["message"].as_str().unwrap_or("").contains("out-of-root symlink"),
        "unexpected stderr: {dir_err}"
    );
    assert_eq!(server.state.upload_count.load(Ordering::Relaxed), 0);

    // 3. Direct symlink file path (`spock test spec/escape.spock --cloud --json`) also rejected with 0 uploads.
    let file_run = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "spec/escape.spock", "--cloud", "--json"])
        .output()
        .unwrap();
    assert!(!file_run.status.success(), "direct escaping spec symlink must fail");
    let file_err: Value = serde_json::from_slice(&file_run.stderr)
        .expect("direct escaping spec symlink error with --json must be structured JSON");
    assert!(
        file_err["message"].as_str().unwrap_or("").contains("out-of-root symlink"),
        "unexpected stderr: {file_err}"
    );
    assert_eq!(server.state.upload_count.load(Ordering::Relaxed), 0);
}

#[test]
fn r4_d_01_and_r4_d_02_findings_submit_and_triage_omit_null_optional_fields() {
    let captured_submit: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let captured_triage_none: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let captured_triage_some: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let cap_sub = Arc::clone(&captured_submit);
    let cap_tn = Arc::clone(&captured_triage_none);
    let cap_ts = Arc::clone(&captured_triage_some);
    let triage_calls = Arc::new(AtomicUsize::new(0));
    let tc_srv = Arc::clone(&triage_calls);

    let srv = CustomHttpServer::start(move |method, path, _headers, body| match (method, path) {
        ("GET", "/health") => (200, json!({ "ok": true, "authenticated": true })),
        ("POST", "/v1/findings") => {
            let val: Value = serde_json::from_slice(body).unwrap();
            *cap_sub.lock().unwrap() = Some(val);
            (
                200,
                json!({
                    "deduplicated": false,
                    "finding": {
                        "id": "find_r4_1",
                        "status": "pending_verify",
                        "repo": "acme/demo",
                        "bugSlug": "bug-1",
                    }
                }),
            )
        }
        ("PATCH", "/v1/findings/find_r4_1") => {
            let val: Value = serde_json::from_slice(body).unwrap();
            let n = tc_srv.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                *cap_tn.lock().unwrap() = Some(val);
            } else {
                *cap_ts.lock().unwrap() = Some(val);
            }
            (200, json!({ "finding": { "id": "find_r4_1", "status": "review" } }))
        }
        _ => (404, json!({ "error": format!("unexpected {method} {path}") })),
    });

    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");
    let conn = spock_cmd(&cfg_path)
        .args(["cloud", "connect", &srv.url, "--token", "r4-d-token"])
        .output()
        .unwrap();
    assert!(conn.status.success());

    let repro = tmp.path().join("01-repro.patch");
    let fix = tmp.path().join("02-fix.patch");
    fs::write(&repro, "diff --git a/a b/a\n").unwrap();
    fs::write(&fix, "diff --git a/a b/a\n").unwrap();

    // 1. Submit without optional flags must omit None fields (never emit `"suite_cmd": null`, etc.).
    let sub = spock_cmd(&cfg_path)
        .args([
            "cloud",
            "findings",
            "submit",
            "--repo",
            "acme/demo",
            "--base-sha",
            "0123456789abcdef",
            "--bug-slug",
            "bug-1",
            "--title",
            "null optional test",
            "--repro-patch",
            repro.to_str().unwrap(),
            "--fix-patch",
            fix.to_str().unwrap(),
            "--repro-cmd",
            "cargo test",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(sub.status.success(), "submit failed: {}", String::from_utf8_lossy(&sub.stderr));
    let sub_body = captured_submit.lock().unwrap().clone().expect("submit payload captured");
    let sub_obj = sub_body.as_object().expect("submit payload is object");
    for omitted in [
        "suite_cmd",
        "report_md",
        "repo_artifact_hash",
        "vendor_artifact_hash",
        "spock_seed",
        "spock_replay_cmd",
    ] {
        assert!(
            !sub_obj.contains_key(omitted),
            "submit payload must omit None field `{omitted}`: {sub_body}"
        );
    }

    // 2. Triage without `--pr-url` must omit `"pr_url"` completely.
    let tr1 = spock_cmd(&cfg_path)
        .args(["cloud", "findings", "triage", "find_r4_1", "--status", "review", "--json"])
        .output()
        .unwrap();
    assert!(tr1.status.success(), "triage 1 failed: {}", String::from_utf8_lossy(&tr1.stderr));
    let tr1_body = captured_triage_none.lock().unwrap().clone().expect("triage 1 payload");
    assert_eq!(tr1_body["status"], "review");
    assert!(
        !tr1_body.as_object().unwrap().contains_key("pr_url"),
        "triage payload without --pr-url must omit `pr_url`: {tr1_body}"
    );

    // 3. Triage with `--pr-url` includes `"pr_url"`.
    let tr2 = spock_cmd(&cfg_path)
        .args([
            "cloud",
            "findings",
            "triage",
            "find_r4_1",
            "--status",
            "pr_opened",
            "--pr-url",
            "https://github.com/acme/demo/pull/42",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(tr2.status.success(), "triage 2 failed: {}", String::from_utf8_lossy(&tr2.stderr));
    let tr2_body = captured_triage_some.lock().unwrap().clone().expect("triage 2 payload");
    assert_eq!(tr2_body["status"], "pr_opened");
    assert_eq!(tr2_body["pr_url"], "https://github.com/acme/demo/pull/42");
}

#[cfg(unix)]
#[test]
fn r5_d_04_cloud_blocks_intermediate_and_trailing_slash_symlink_bypasses() {
    let server = MockCloudServer::start();
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("cloud.json");

    let conn = spock_cmd(&cfg_path)
        .args(["cloud", "connect", &server.url, "--token", TEST_TOKEN])
        .output()
        .unwrap();
    assert!(conn.status.success());

    let outside = tmp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("secret.spock"),
        r#"
struct S { x: Int }
impl S {
    action init() -> S { S { x: 0 } }
    action next(self) -> S { self }
}
model m { init = S::init; next = S::next; deadlock = false; }
test leak {
    model = m;
    mode = dst;
    runtime = exec;
    entry = "secret_bin";
    seeds = 1;
    steps = 1;
}
"#,
    )
    .unwrap();

    let proj = tmp.path().join("proj");
    fs::create_dir_all(proj.join("spec")).unwrap();
    fs::write(proj.join("spock.toml"), "").unwrap();
    // Create a directory symlink inside `spec/` pointing outside the workspace.
    std::os::unix::fs::symlink(&outside, proj.join("spec/linked")).unwrap();

    // 1. `spock check --cloud spec/linked/` (trailing-slash lstat bypass in collect_suite_artifacts)
    let chk_slash = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["check", "--cloud", "spec/linked/"])
        .output()
        .unwrap();
    assert!(!chk_slash.status.success(), "trailing-slash symlink must fail check --cloud");
    let chk_slash_err = String::from_utf8_lossy(&chk_slash.stderr);
    assert!(
        chk_slash_err.contains("out-of-root symlink"),
        "expected out-of-root symlink error, got: {chk_slash_err}"
    );
    assert_eq!(server.state.upload_count.load(Ordering::Relaxed), 0);

    // 2. `spock check --cloud spec/linked/secret.spock` (intermediate symlink in collect_suite_artifacts)
    let chk_mid = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["check", "--cloud", "spec/linked/secret.spock"])
        .output()
        .unwrap();
    assert!(!chk_mid.status.success(), "intermediate symlink must fail check --cloud");
    let chk_mid_err = String::from_utf8_lossy(&chk_mid.stderr);
    assert!(
        chk_mid_err.contains("out-of-root symlink"),
        "expected out-of-root symlink error, got: {chk_mid_err}"
    );
    assert_eq!(server.state.upload_count.load(Ordering::Relaxed), 0);

    // 3. `spock check --cloud --root spec/linked/` (trailing-slash symlink in --root)
    let chk_root = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["check", "--cloud", "--root", "spec/linked/"])
        .output()
        .unwrap();
    assert!(!chk_root.status.success(), "trailing-slash --root symlink must fail check --cloud");
    let chk_root_err = String::from_utf8_lossy(&chk_root.stderr);
    assert!(
        chk_root_err.contains("out-of-root symlink"),
        "expected out-of-root symlink error, got: {chk_root_err}"
    );
    assert_eq!(server.state.upload_count.load(Ordering::Relaxed), 0);

    // 4. `spock test --cloud --json spec/linked/` (trailing-slash lstat bypass in discover_files_contained)
    let test_slash = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "--cloud", "--json", "spec/linked/"])
        .output()
        .unwrap();
    assert!(!test_slash.status.success(), "trailing-slash symlink must fail test --cloud");
    let test_slash_err: Value = serde_json::from_slice(&test_slash.stderr)
        .expect("structured JSON error on stderr for test --cloud --json");
    assert!(
        test_slash_err["message"].as_str().unwrap_or("").contains("out-of-root symlink"),
        "unexpected stderr: {test_slash_err}"
    );
    assert_eq!(server.state.upload_count.load(Ordering::Relaxed), 0);

    // 5. `spock test --cloud --json spec/linked/secret.spock` (intermediate symlink in discover_files_contained & collect_test_artifacts)
    let test_mid = spock_cmd(&cfg_path)
        .current_dir(&proj)
        .args(["test", "--cloud", "--json", "spec/linked/secret.spock"])
        .output()
        .unwrap();
    assert!(!test_mid.status.success(), "intermediate symlink must fail test --cloud");
    let test_mid_err: Value = serde_json::from_slice(&test_mid.stderr)
        .expect("structured JSON error on stderr for test --cloud --json");
    assert!(
        test_mid_err["message"].as_str().unwrap_or("").contains("out-of-root symlink"),
        "unexpected stderr: {test_mid_err}"
    );
    assert_eq!(server.state.upload_count.load(Ordering::Relaxed), 0);
}
