//! Outbound WebSocket compute-node connector for `spock cloud join`.
//!
//! Connects outbound over WSS to `<endpoint>/ws/node` (authenticated with the user's scoped
//! `spock_...` Bearer token), sends `hello` + periodic heartbeats, and executes remote-triggered
//! `ping`, `spock_check`, `spock_prove`, and `explore` RPCs locally (inside an ephemeral workspace;
//! `explore/run_cmd` is strictly confined to a hardened `--docker` container) with zero open
//! inbound ports.

use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::{SinkExt as _, StreamExt as _};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    process::Command as TokioCommand,
    sync::{Mutex, Semaphore, watch},
    task::AbortHandle,
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest as _, http::header::AUTHORIZATION},
};

const DEFAULT_RPC_TIMEOUT_MS: u64 = 120_000;
const MIN_RPC_TIMEOUT_MS: u64 = 1_000;
const MAX_RPC_TIMEOUT_MS: u64 = 600_000;
const MAX_RPC_STDOUT_CHARS: usize = 256_000;
const MAX_RPC_STDERR_CHARS: usize = 64_000;

#[derive(Debug, Clone)]
pub(crate) struct JoinNodeOptions {
    pub(crate) endpoint: String,
    pub(crate) token: String,
    pub(crate) node_id: String,
    pub(crate) name: String,
    pub(crate) slots: u32,
    pub(crate) docker_sandbox: bool,
    pub(crate) tags: Vec<String>,
}

/// Handle used by `spock daemon` to signal graceful shutdown to the background cloud-node loop.
pub(crate) struct NodeShutdownTx {
    tx: watch::Sender<bool>,
}

impl NodeShutdownTx {
    pub(crate) fn signal(&self) {
        let _ = self.tx.send(true);
    }
}

pub(crate) fn node_shutdown_channel() -> (NodeShutdownTx, watch::Receiver<bool>) {
    let (tx, rx) = watch::channel(false);
    (NodeShutdownTx { tx }, rx)
}

#[derive(Debug, Deserialize)]
struct IncomingFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, alias = "rpc_id")]
    call_id: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Debug, Serialize)]
struct HelloFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    node_id: &'a str,
    name: &'a str,
    os: &'static str,
    arch: &'static str,
    slots: u32,
    sandbox: &'static str,
    version: &'static str,
    lan_peers: u32,
    tags: &'a [String],
}

pub(crate) fn run_node_connector(opts: JoinNodeOptions) -> Result<(), String> {
    let (_tx, rx) = node_shutdown_channel();
    run_node_connector_with_shutdown(opts, rx)
}

pub(crate) fn run_node_connector_with_shutdown(
    opts: JoinNodeOptions,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to initialize tokio runtime: {e}"))?;
    rt.block_on(node_reconnect_loop(opts, shutdown_rx))
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn ws_node_url(opts: &JoinNodeOptions) -> Result<String, String> {
    let trimmed = opts.endpoint.trim().trim_end_matches('/');
    let base = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}/ws/node")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}/ws/node")
    } else if trimmed.starts_with("wss://") || trimmed.starts_with("ws://") {
        format!("{trimmed}/ws/node")
    } else {
        return Err(format!("unsupported endpoint scheme: {}", opts.endpoint));
    };

    let sandbox = if opts.docker_sandbox { "docker" } else { "local" };
    let query = format!(
        "node_id={}&name={}&os={}&arch={}&slots={}&sandbox={}&version={}",
        percent_encode(&opts.node_id),
        percent_encode(&opts.name),
        percent_encode(std::env::consts::OS),
        percent_encode(std::env::consts::ARCH),
        opts.slots.max(1),
        sandbox,
        percent_encode(env!("CARGO_PKG_VERSION")),
    );
    Ok(format!("{base}?{query}"))
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
    // Sender dropped — treat as shutdown so background connector never leaks.
}

struct BusyGuard {
    counter: Arc<AtomicU32>,
}

impl BusyGuard {
    fn enter(counter: Arc<AtomicU32>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self { counter }
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

struct TaskRegistryGuard {
    id: u64,
    tasks: Arc<Mutex<HashMap<u64, AbortHandle>>>,
}

impl Drop for TaskRegistryGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.tasks.try_lock() {
            map.remove(&self.id);
        }
    }
}

async fn abort_all_tasks(tasks: &Arc<Mutex<HashMap<u64, AbortHandle>>>) {
    let handles: Vec<AbortHandle> = {
        let mut map = tasks.lock().await;
        map.drain().map(|(_, h)| h).collect()
    };
    for h in handles {
        h.abort();
    }
}

async fn node_reconnect_loop(
    opts: JoinNodeOptions,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let ws_url = ws_node_url(&opts)?;
    let term = crate::ui::Term::stdout();
    let mut backoff_sec = 1u64;
    let semaphore = Arc::new(Semaphore::new(opts.slots.max(1) as usize));
    let busy_count = Arc::new(AtomicU32::new(0));
    let next_task_id = Arc::new(AtomicU64::new(1));

    loop {
        if *shutdown_rx.borrow() {
            return Ok(());
        }

        let mut req = ws_url
            .clone()
            .into_client_request()
            .map_err(|e| format!("invalid websocket URL {ws_url}: {e}"))?;
        let auth_val = format!("Bearer {}", opts.token)
            .parse()
            .map_err(|e| format!("invalid auth header: {e}"))?;
        req.headers_mut().insert(AUTHORIZATION, auth_val);

        let connect_outcome = tokio::select! {
            res = connect_async(req) => Some(res),
            _ = tokio::signal::ctrl_c() => None,
            _ = wait_for_shutdown(&mut shutdown_rx) => None,
        };
        let Some(connect_res) = connect_outcome else {
            eprintln!("\nspock cloud join: disconnected cleanly.");
            return Ok(());
        };

        match connect_res {
            Ok((ws_stream, _)) => {
                backoff_sec = 1;
                term.check_line(&format!(
                    "Joined {} as {} ({} slots, {})",
                    term.bold(&opts.endpoint),
                    term.cyan(&opts.name),
                    opts.slots.max(1),
                    if opts.docker_sandbox {
                        "docker hardened sandbox"
                    } else {
                        "local sandbox (run_cmd disabled)"
                    }
                ));

                let (sink, mut stream) = ws_stream.split();
                let sink = Arc::new(Mutex::new(sink));
                let active_tasks: Arc<Mutex<HashMap<u64, AbortHandle>>> =
                    Arc::new(Mutex::new(HashMap::new()));

                let hello = HelloFrame {
                    kind: "hello",
                    node_id: &opts.node_id,
                    name: &opts.name,
                    os: std::env::consts::OS,
                    arch: std::env::consts::ARCH,
                    slots: opts.slots.max(1),
                    sandbox: if opts.docker_sandbox { "docker" } else { "local" },
                    version: env!("CARGO_PKG_VERSION"),
                    lan_peers: 0,
                    tags: &opts.tags,
                };
                let hello_text =
                    serde_json::to_string(&hello).map_err(|e| format!("serialize hello: {e}"))?;
                if sink.lock().await.send(Message::Text(hello_text.into())).await.is_err() {
                    continue;
                }

                // Periodic 25s heartbeat task to keep DO hibernation + presence fresh.
                let hb_sink = Arc::clone(&sink);
                let hb_busy = Arc::clone(&busy_count);
                let hb_task = tokio::spawn(async move {
                    let mut interval = tokio::time::interval(Duration::from_secs(25));
                    loop {
                        interval.tick().await;
                        let payload = json!({
                            "type": "heartbeat",
                            "busy_count": hb_busy.load(Ordering::Relaxed),
                            "lan_peers": 0,
                        });
                        if hb_sink
                            .lock()
                            .await
                            .send(Message::Text(payload.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                });

                let mut shutting_down = false;
                loop {
                    let next_msg = tokio::select! {
                        msg = stream.next() => msg,
                        _ = tokio::signal::ctrl_c() => {
                            shutting_down = true;
                            None
                        }
                        _ = wait_for_shutdown(&mut shutdown_rx) => {
                            shutting_down = true;
                            None
                        }
                    };

                    let Some(msg) = next_msg else {
                        break;
                    };

                    match msg {
                        Ok(Message::Text(text)) => {
                            if let Ok(frame) = serde_json::from_str::<IncomingFrame>(&text)
                                && frame.kind == "rpc"
                                && let (Some(call_id), Some(method)) = (frame.call_id, frame.method)
                            {
                                let sink_clone = Arc::clone(&sink);
                                let opts_clone = opts.clone();
                                let sem_clone = Arc::clone(&semaphore);
                                let busy_clone = Arc::clone(&busy_count);
                                let tasks_clone = Arc::clone(&active_tasks);
                                let task_id = next_task_id.fetch_add(1, Ordering::Relaxed);
                                let timeout_ms = frame
                                    .timeout_ms
                                    .or_else(|| {
                                        frame.params.get("timeout_ms").and_then(Value::as_u64)
                                    })
                                    .unwrap_or(DEFAULT_RPC_TIMEOUT_MS)
                                    .clamp(MIN_RPC_TIMEOUT_MS, MAX_RPC_TIMEOUT_MS);

                                let tasks_insert = Arc::clone(&active_tasks);
                                let jh = tokio::spawn(async move {
                                    let _reg_guard =
                                        TaskRegistryGuard { id: task_id, tasks: tasks_clone };
                                    let started = Instant::now();
                                    let reply = match sem_clone.acquire_owned().await {
                                        Ok(_permit) => {
                                            let _busy_guard = BusyGuard::enter(busy_clone);
                                            let outcome = tokio::time::timeout(
                                                Duration::from_millis(timeout_ms),
                                                dispatch_rpc(&opts_clone, &method, &frame.params),
                                            )
                                            .await;
                                            let wall_ms = started.elapsed().as_millis() as u64;
                                            match outcome {
                                                Ok(Ok(data)) => json!({
                                                    "type": "rpc_result",
                                                    "call_id": call_id,
                                                    "ok": true,
                                                    "wall_ms": wall_ms,
                                                    "data": data,
                                                }),
                                                Ok(Err(err)) => json!({
                                                    "type": "rpc_result",
                                                    "call_id": call_id,
                                                    "ok": false,
                                                    "wall_ms": wall_ms,
                                                    "error": err,
                                                }),
                                                Err(_) => json!({
                                                    "type": "rpc_result",
                                                    "call_id": call_id,
                                                    "ok": false,
                                                    "wall_ms": wall_ms,
                                                    "error": format!("RPC `{method}` timed out after {timeout_ms}ms"),
                                                }),
                                            }
                                        }
                                        Err(_) => json!({
                                            "type": "rpc_result",
                                            "call_id": call_id,
                                            "ok": false,
                                            "wall_ms": started.elapsed().as_millis() as u64,
                                            "error": "node slot semaphore closed",
                                        }),
                                    };
                                    let _ = sink_clone
                                        .lock()
                                        .await
                                        .send(Message::Text(reply.to_string().into()))
                                        .await;
                                });
                                tasks_insert.lock().await.insert(task_id, jh.abort_handle());
                            }
                        }
                        Ok(Message::Ping(p)) => {
                            let _ = sink.lock().await.send(Message::Pong(p)).await;
                        }
                        Ok(Message::Close(_)) => break,
                        Err(e) => {
                            eprintln!("spock cloud join: connection closed ({e})");
                            break;
                        }
                        _ => {}
                    }
                }

                hb_task.abort();
                abort_all_tasks(&active_tasks).await;
                if shutting_down {
                    let _ = sink.lock().await.send(Message::Close(None)).await;
                    eprintln!("\nspock cloud join: disconnected cleanly.");
                    return Ok(());
                }
            }
            Err(e) => {
                eprintln!("spock cloud join: connect failed ({e}); retrying in {backoff_sec}s…");
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(backoff_sec)) => {}
            _ = tokio::signal::ctrl_c() => {
                eprintln!("\nspock cloud join: disconnected cleanly.");
                return Ok(());
            }
            _ = wait_for_shutdown(&mut shutdown_rx) => {
                return Ok(());
            }
        }
        backoff_sec = (backoff_sec * 2).min(30);
    }
}

async fn dispatch_rpc(
    opts: &JoinNodeOptions,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    match method {
        "ping" => Ok(json!({
            "pong": true,
            "node_id": opts.node_id,
            "name": opts.name,
            "version": env!("CARGO_PKG_VERSION"),
        })),
        "spock_check" => exec_spock_check(params).await,
        "spock_prove" => exec_spock_prove(params).await,
        "explore" => exec_explore(opts, params).await,
        other => Err(format!("unsupported node RPC method: {other}")),
    }
}

fn validate_model_name(raw: &str) -> Result<&str, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.contains('\0') {
        return Err(format!("invalid model name `{raw}`"));
    }
    Ok(trimmed)
}

async fn exec_spock_check(params: &Value) -> Result<Value, String> {
    let source = params
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing `source`".to_owned())?;
    let model = params.get("model").and_then(Value::as_str);
    let as_json = params.get("json").and_then(Value::as_bool).unwrap_or(false);
    let tmp = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    let spec_path = tmp.path().join("campaign.spock");
    fs::write(&spec_path, source).map_err(|e| format!("write spec: {e}"))?;

    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut cmd = TokioCommand::new(exe);
    cmd.kill_on_drop(true)
        .arg("check")
        .arg("--local")
        .arg("--root")
        .arg(tmp.path())
        .arg(&spec_path);
    if as_json {
        cmd.arg("--json");
    }
    if let Some(m) = model
        && !m.trim().is_empty()
    {
        let valid = validate_model_name(m)?;
        cmd.arg(format!("--model={valid}"));
    }
    let out = cmd.output().await.map_err(|e| format!("run spock check: {e}"))?;
    Ok(json!({
        "ok": out.status.success(),
        "exit_code": out.status.code().unwrap_or(-1),
        "stdout": truncate_lossy(&out.stdout, MAX_RPC_STDOUT_CHARS),
        "stderr": truncate_lossy(&out.stderr, MAX_RPC_STDERR_CHARS),
    }))
}

async fn exec_spock_prove(params: &Value) -> Result<Value, String> {
    let source = params
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing `source`".to_owned())?;
    let model = params.get("model").and_then(Value::as_str);
    let solver = params.get("solver").and_then(Value::as_str);
    let timeout = params.get("timeout").and_then(Value::as_u64).unwrap_or(10).clamp(1, 120);
    let as_json = params.get("json").and_then(Value::as_bool).unwrap_or(false);
    let tmp = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    let spec_path = tmp.path().join("campaign.spock");
    fs::write(&spec_path, source).map_err(|e| format!("write spec: {e}"))?;

    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut cmd = TokioCommand::new(exe);
    cmd.kill_on_drop(true)
        .arg("prove")
        .arg("--local")
        .arg("--root")
        .arg(tmp.path())
        .arg("--timeout")
        .arg(timeout.to_string())
        .arg(&spec_path);
    if let Some(s) = solver
        && !s.trim().is_empty()
    {
        let trimmed = s.trim();
        if !matches!(trimmed, "native" | "z3" | "cvc5") {
            return Err(format!("invalid solver `{trimmed}` (expected native, z3, or cvc5)"));
        }
        cmd.arg("--solver").arg(trimmed);
    }
    if as_json {
        cmd.arg("--json");
    }
    if let Some(m) = model
        && !m.trim().is_empty()
    {
        let valid = validate_model_name(m)?;
        cmd.arg(format!("--model={valid}"));
    }
    let out = cmd.output().await.map_err(|e| format!("run spock prove: {e}"))?;
    Ok(json!({
        "ok": out.status.success(),
        "exit_code": out.status.code().unwrap_or(-1),
        "stdout": truncate_lossy(&out.stdout, MAX_RPC_STDOUT_CHARS),
        "stderr": truncate_lossy(&out.stderr, MAX_RPC_STDERR_CHARS),
    }))
}

fn truncate_lossy(bytes: &[u8], max_chars: usize) -> String {
    String::from_utf8_lossy(bytes).chars().take(max_chars).collect()
}

/// Validates that `repo` strictly matches `<owner>/<repo>` with safe ASCII characters.
/// Rejects arbitrary URLs, `git@` SSH strings, path traversal (`..`), and leading `-` or `.`.
fn validate_repo_slug(repo: &str) -> Result<(&str, &str), String> {
    let trimmed = repo.trim();
    if trimmed.is_empty() || trimmed.len() > 201 {
        return Err(format!("invalid repo `{repo}`: expected `owner/repo`"));
    }
    if trimmed.contains("://") || trimmed.starts_with("git@") || trimmed.contains(':') {
        return Err(format!("invalid repo `{repo}`: arbitrary URLs are not allowed"));
    }
    let mut parts = trimmed.split('/');
    let Some(owner) = parts.next() else {
        return Err(format!("invalid repo `{repo}`: expected `owner/repo`"));
    };
    let Some(name) = parts.next() else {
        return Err(format!("invalid repo `{repo}`: expected `owner/repo`"));
    };
    if parts.next().is_some() {
        return Err(format!("invalid repo `{repo}`: expected exactly `owner/repo`"));
    }
    for seg in [owner, name] {
        if seg.is_empty()
            || seg.len() > 100
            || seg.starts_with('-')
            || seg.starts_with('.')
            || seg.contains("..")
            || !seg.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(format!("invalid repo `{repo}`: unsafe segment `{seg}`"));
        }
    }
    Ok((owner, name))
}

fn safe_rel_path(base: &Path, raw: &str) -> Result<PathBuf, String> {
    let p = Path::new(raw);
    if p.is_absolute() {
        return Err("absolute paths are not allowed".into());
    }
    for comp in p.components() {
        if matches!(comp, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            return Err(format!("path escapes workspace: {raw}"));
        }
    }
    Ok(base.join(p))
}

/// Resolves `raw` under `base` and verifies after canonicalization that the target stays
/// strictly inside the canonical `base` directory (preventing symlink escapes).
fn safe_canonical_path(base: &Path, raw: &str) -> Result<PathBuf, String> {
    let joined = safe_rel_path(base, raw)?;
    let canon_root = fs::canonicalize(base).map_err(|e| format!("canonicalize root: {e}"))?;
    let canon_target = fs::canonicalize(&joined).map_err(|e| format!("resolve {raw}: {e}"))?;
    if !canon_target.starts_with(&canon_root) {
        return Err(format!("path escapes workspace via symlink: {raw}"));
    }
    Ok(canon_target)
}

fn host_git_command() -> TokioCommand {
    let mut cmd = TokioCommand::new("git");
    cmd.kill_on_drop(true).args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null"]);
    cmd
}

async fn ensure_repo_checkout(repo: &str, base_sha: Option<&str>) -> Result<PathBuf, String> {
    let (owner, name) = validate_repo_slug(repo)?;
    let slug = format!("{owner}__{name}");
    let cache_root = std::env::temp_dir().join("spock-node-workspaces").join(slug);
    fs::create_dir_all(&cache_root).map_err(|e| format!("mkdir workspace: {e}"))?;
    let git_dir = cache_root.join(".git");
    if !git_dir.exists() {
        let clone_url = format!("https://github.com/{owner}/{name}.git");
        let status = host_git_command()
            .args(["clone", "--depth", "1", "--", &clone_url])
            .arg(&cache_root)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .status()
            .await
            .map_err(|e| format!("git clone failed: {e}"))?;
        if !status.success() {
            return Err(format!("git clone {repo} failed (exit {:?})", status.code()));
        }
    }
    if let Some(sha) = base_sha
        && (7..=40).contains(&sha.len())
        && sha.chars().all(|c| c.is_ascii_hexdigit())
    {
        let _ = host_git_command()
            .current_dir(&cache_root)
            .args(["checkout", "--quiet", sha, "--"])
            .status()
            .await;
    }
    Ok(cache_root)
}

/// Copies a clean snapshot of `src_root` into a fresh ephemeral directory excluding `.git` and
/// symlinks, so hardened container execution can never read or poison host `.git/hooks` or
/// `.git/config`.
fn export_clean_snapshot(src_root: &Path) -> Result<(tempfile::TempDir, PathBuf), String> {
    let parent = tempfile::tempdir().map_err(|e| format!("ephemeral tempdir: {e}"))?;
    let work_dir = parent.path().join("work");
    fs::create_dir(&work_dir).map_err(|e| format!("create snapshot workdir: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // `parent` is 0o700 (private to current host user); `work_dir` is 0o755 so the
        // non-root UID 65534 container user can read `/work`.
        let _ = fs::set_permissions(&work_dir, fs::Permissions::from_mode(0o755));
    }

    let mut stack = vec![(src_root.to_path_buf(), work_dir.clone())];
    while let Some((src, dst)) = stack.pop() {
        let entries = fs::read_dir(&src).map_err(|e| format!("read_dir {}: {e}", src.display()))?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let src_path = entry.path();
            let dst_path = dst.join(&name);
            if ft.is_dir() {
                fs::create_dir_all(&dst_path)
                    .map_err(|e| format!("mkdir {}: {e}", dst_path.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let _ = fs::set_permissions(&dst_path, fs::Permissions::from_mode(0o755));
                }
                stack.push((src_path, dst_path));
            } else if ft.is_file() {
                fs::copy(&src_path, &dst_path)
                    .map_err(|e| format!("copy {}: {e}", src_path.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let exec = fs::metadata(&src_path)
                        .map(|m| (m.permissions().mode() & 0o111) != 0)
                        .unwrap_or(false);
                    let mode = if exec { 0o755 } else { 0o644 };
                    let _ = fs::set_permissions(&dst_path, fs::Permissions::from_mode(mode));
                }
            }
        }
    }

    Ok((parent, work_dir))
}

fn build_hardened_docker_args(work_dir: &Path, cmd_str: &str) -> Vec<String> {
    vec![
        "run".to_owned(),
        "--rm".to_owned(),
        "--cap-drop=ALL".to_owned(),
        "--security-opt=no-new-privileges".to_owned(),
        "--memory=1g".to_owned(),
        "--pids-limit=128".to_owned(),
        "--cpus=2".to_owned(),
        "--network=none".to_owned(),
        "--user=65534:65534".to_owned(),
        "-v".to_owned(),
        format!("{}:/work", work_dir.display()),
        "-w".to_owned(),
        "/work".to_owned(),
        "debian:bookworm-slim".to_owned(),
        "sh".to_owned(),
        "-lc".to_owned(),
        cmd_str.to_owned(),
    ]
}

async fn exec_explore(opts: &JoinNodeOptions, params: &Value) -> Result<Value, String> {
    let action = params
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing `action`".to_owned())?;
    let repo = params
        .get("repo")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing `repo` for local node explore".to_owned())?;
    let base_sha = params.get("base_sha").and_then(Value::as_str);

    if action == "run_cmd" && !opts.docker_sandbox {
        return Err(
            "explore/run_cmd is refused without `--docker` hardened container isolation; host shell execution is disabled".to_owned(),
        );
    }

    let root = ensure_repo_checkout(repo, base_sha).await?;
    exec_explore_in_root(opts, action, &root, params).await
}

async fn exec_explore_in_root(
    opts: &JoinNodeOptions,
    action: &str,
    root: &Path,
    params: &Value,
) -> Result<Value, String> {
    let canon_root = fs::canonicalize(root).map_err(|e| format!("canonicalize root: {e}"))?;

    match action {
        "list_files" => {
            let subdir = params.get("subdir").and_then(Value::as_str).unwrap_or("");
            let max_entries =
                params.get("max_entries").and_then(Value::as_u64).unwrap_or(200).min(2_000)
                    as usize;
            let start = if subdir.is_empty() {
                canon_root.clone()
            } else {
                safe_canonical_path(&canon_root, subdir)?
            };
            let mut files = Vec::new();
            let mut stack = vec![start];
            while let Some(dir) = stack.pop() {
                if files.len() >= max_entries {
                    break;
                }
                let Ok(entries) = fs::read_dir(&dir) else { continue };
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    if name == ".git" || name == "target" || name == "node_modules" {
                        continue;
                    }
                    let Ok(ft) = entry.file_type() else { continue };
                    if ft.is_symlink() {
                        continue;
                    }
                    let path = entry.path();
                    if ft.is_dir() {
                        stack.push(path);
                    } else if ft.is_file()
                        && let Ok(rel) = path.strip_prefix(&canon_root)
                    {
                        files.push(rel.to_string_lossy().into_owned());
                        if files.len() >= max_entries {
                            break;
                        }
                    }
                }
            }
            files.sort();
            Ok(json!({ "ok": true, "files": files }))
        }
        "read_file" => {
            let rel = params.get("path").and_then(Value::as_str).unwrap_or("");
            let target = safe_canonical_path(&canon_root, rel)?;
            let raw = fs::read_to_string(&target).map_err(|e| format!("read {rel}: {e}"))?;
            let start_line =
                params.get("start_line").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
            let end_line =
                params.get("end_line").and_then(Value::as_u64).unwrap_or((start_line + 250) as u64)
                    as usize;
            let lines: Vec<&str> = raw.lines().collect();
            let slice = lines
                .iter()
                .enumerate()
                .skip(start_line.saturating_sub(1))
                .take(end_line.saturating_sub(start_line) + 1)
                .map(|(i, l)| format!("{}: {}", i + 1, l))
                .collect::<Vec<_>>()
                .join("\n");
            Ok(json!({
                "ok": true,
                "path": rel,
                "total_lines": lines.len(),
                "content": slice,
            }))
        }
        "grep" => {
            let query = params.get("query").and_then(Value::as_str).unwrap_or("");
            let max_matches =
                params.get("max_matches").and_then(Value::as_u64).unwrap_or(60).clamp(1, 500);
            let max_str = max_matches.to_string();
            let out = host_git_command()
                .current_dir(&canon_root)
                .args(["grep", "-n", "-I", "--max-count", &max_str, "-e", query, "--"])
                .output()
                .await
                .map_err(|e| format!("git grep: {e}"))?;
            let text = String::from_utf8_lossy(&out.stdout);
            let matches: Vec<&str> = text.lines().take(max_matches as usize).collect();
            Ok(json!({ "ok": true, "matches": matches }))
        }
        "run_cmd" => {
            if !opts.docker_sandbox {
                return Err(
                    "explore/run_cmd is refused without `--docker` hardened container isolation; host shell execution is disabled".to_owned(),
                );
            }
            let cmd_str = params.get("cmd").and_then(Value::as_str).unwrap_or("");
            let (_ephemeral_guard, snapshot_work) = export_clean_snapshot(&canon_root)?;
            let docker_args = build_hardened_docker_args(&snapshot_work, cmd_str);
            let out = TokioCommand::new("docker")
                .kill_on_drop(true)
                .args(&docker_args)
                .output()
                .await
                .map_err(|e| format!("docker run: {e}"))?;
            Ok(json!({
                "ok": out.status.success(),
                "exit_code": out.status.code().unwrap_or(-1),
                "stdout": truncate_lossy(&out.stdout, 16_000),
                "stderr": truncate_lossy(&out.stderr, 8_000),
            }))
        }
        other => Err(format!("unknown explore action: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_opts(docker_sandbox: bool) -> JoinNodeOptions {
        JoinNodeOptions {
            endpoint: "https://spock-cloud.leostera.dev".into(),
            token: "spock_test".into(),
            node_id: "mac-studio".into(),
            name: "Mac Studio #1".into(),
            slots: 8,
            docker_sandbox,
            tags: vec!["arm64".into()],
        }
    }

    #[test]
    fn incoming_frame_accepts_call_id_and_legacy_rpc_id() {
        let f1: IncomingFrame = serde_json::from_value(json!({
            "type": "rpc",
            "call_id": "call-123",
            "method": "ping",
            "params": {}
        }))
        .unwrap();
        assert_eq!(f1.call_id.as_deref(), Some("call-123"));

        let f2: IncomingFrame = serde_json::from_value(json!({
            "type": "rpc",
            "rpc_id": "legacy-456",
            "method": "ping",
            "params": {}
        }))
        .unwrap();
        assert_eq!(f2.call_id.as_deref(), Some("legacy-456"));
    }

    #[test]
    fn ws_node_url_includes_encoded_query_params() {
        let opts = sample_opts(true);
        let url = ws_node_url(&opts).unwrap();
        assert!(url.starts_with("wss://spock-cloud.leostera.dev/ws/node?"));
        assert!(url.contains("node_id=mac-studio"));
        assert!(url.contains("name=Mac%20Studio%20%231"));
        assert!(url.contains(&format!("os={}", std::env::consts::OS)));
        assert!(url.contains(&format!("arch={}", std::env::consts::ARCH)));
        assert!(url.contains("slots=8"));
        assert!(url.contains("sandbox=docker"));
        assert!(url.contains(&format!("version={}", env!("CARGO_PKG_VERSION"))));
    }

    #[test]
    fn validate_repo_slug_rejects_urls_and_traversal() {
        assert_eq!(validate_repo_slug("leostera/spock").unwrap(), ("leostera", "spock"));
        assert_eq!(validate_repo_slug("org_1/repo.rs-2").unwrap(), ("org_1", "repo.rs-2"));
        for bad in [
            "",
            "justone",
            "a/b/c",
            "https://github.com/a/b",
            "http://evil.com/a/b",
            "git@github.com:a/b.git",
            "file:///etc/passwd",
            "../evil",
            "owner/..",
            "owner/a..b",
            "-owner/repo",
            "owner/-repo",
            ".owner/repo",
            "owner/.repo",
            "owner/repo;rm -rf /",
        ] {
            assert!(validate_repo_slug(bad).is_err(), "should reject repo `{bad}`");
        }
    }

    #[test]
    fn hardened_docker_args_include_all_isolation_flags() {
        let args = build_hardened_docker_args(Path::new("/tmp/snap"), "echo hi");
        for required in [
            "--rm",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--memory=1g",
            "--pids-limit=128",
            "--cpus=2",
            "--network=none",
            "--user=65534:65534",
        ] {
            assert!(args.iter().any(|a| a == required), "missing docker flag {required}: {args:?}");
        }
    }

    #[test]
    fn clean_snapshot_excludes_git_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("repo");
        fs::create_dir_all(src.join(".git/hooks")).unwrap();
        fs::create_dir_all(src.join("src")).unwrap();
        fs::write(src.join(".git/config"), "host-git-config").unwrap();
        fs::write(src.join(".git/hooks/post-checkout"), "evil").unwrap();
        fs::write(src.join("src/main.rs"), "fn main() {}").unwrap();
        #[cfg(unix)]
        {
            let secret = tmp.path().join("secret.txt");
            fs::write(&secret, "top-secret").unwrap();
            std::os::unix::fs::symlink(&secret, src.join("leak.txt")).unwrap();
        }

        let (_guard, work) = export_clean_snapshot(&src).unwrap();
        assert!(!work.join(".git").exists(), ".git must never be copied into container snapshot");
        assert!(work.join("src/main.rs").is_file());
        #[cfg(unix)]
        assert!(!work.join("leak.txt").exists(), "symlinks must not be copied into snapshot");
    }

    #[tokio::test]
    async fn explore_refuses_run_cmd_without_docker_and_blocks_symlink_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("ok.txt"), "hello\n").unwrap();

        let opts = sample_opts(false);
        let err = exec_explore_in_root(&opts, "run_cmd", &root, &json!({ "cmd": "id" }))
            .await
            .expect_err("run_cmd without --docker must be refused");
        assert!(err.contains("--docker"), "unexpected err: {err}");

        #[cfg(unix)]
        {
            let outside = tmp.path().join("outside.txt");
            fs::write(&outside, "secret\n").unwrap();
            std::os::unix::fs::symlink(&outside, root.join("escape.txt")).unwrap();

            let read_err =
                exec_explore_in_root(&opts, "read_file", &root, &json!({ "path": "escape.txt" }))
                    .await
                    .expect_err("symlink escape in read_file must be refused");
            assert!(read_err.contains("escapes workspace"), "unexpected err: {read_err}");

            let listed =
                exec_explore_in_root(&opts, "list_files", &root, &json!({})).await.unwrap();
            let files: Vec<&str> =
                listed["files"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
            assert_eq!(files, vec!["ok.txt"], "list_files must skip symlinks");
        }
    }
}
