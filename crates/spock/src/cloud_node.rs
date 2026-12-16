//! Outbound WebSocket compute-node connector for `spock cloud join`.
//!
//! Connects outbound over WSS to `<endpoint>/ws/node` (authenticated with the user's scoped
//! `spock_...` Bearer token), sends `hello` + periodic heartbeats, and executes remote-triggered
//! `ping`, `spock_check`, and `explore` RPCs locally (inside an ephemeral workspace, optionally
//! isolated via `docker run --network=none`) with zero open inbound ports.

use std::{
    fs,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::{SinkExt as _, StreamExt as _};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest as _, http::header::AUTHORIZATION},
};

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

#[derive(Debug, Deserialize)]
struct IncomingFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    rpc_id: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Value,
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
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to initialize tokio runtime: {e}"))?;
    rt.block_on(node_reconnect_loop(opts))
}

fn ws_node_url(endpoint: &str) -> Result<String, String> {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("https://") {
        Ok(format!("wss://{rest}/ws/node"))
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        Ok(format!("ws://{rest}/ws/node"))
    } else if trimmed.starts_with("wss://") || trimmed.starts_with("ws://") {
        Ok(format!("{trimmed}/ws/node"))
    } else {
        Err(format!("unsupported endpoint scheme: {endpoint}"))
    }
}

async fn node_reconnect_loop(opts: JoinNodeOptions) -> Result<(), String> {
    let ws_url = ws_node_url(&opts.endpoint)?;
    let term = crate::ui::Term::stdout();
    let mut backoff_sec = 1u64;

    loop {
        let mut req = ws_url
            .clone()
            .into_client_request()
            .map_err(|e| format!("invalid websocket URL {ws_url}: {e}"))?;
        let auth_val = format!("Bearer {}", opts.token)
            .parse()
            .map_err(|e| format!("invalid auth header: {e}"))?;
        req.headers_mut().insert(AUTHORIZATION, auth_val);

        match connect_async(req).await {
            Ok((ws_stream, _)) => {
                backoff_sec = 1;
                term.check_line(&format!(
                    "Joined {} as {} ({} slots, {})",
                    term.bold(&opts.endpoint),
                    term.cyan(&opts.name),
                    opts.slots,
                    if opts.docker_sandbox { "docker --network=none" } else { "local sandbox" }
                ));

                let (sink, mut stream) = ws_stream.split();
                let sink = Arc::new(Mutex::new(sink));

                let hello = HelloFrame {
                    kind: "hello",
                    node_id: &opts.node_id,
                    name: &opts.name,
                    os: std::env::consts::OS,
                    arch: std::env::consts::ARCH,
                    slots: opts.slots,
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
                let hb_task = tokio::spawn(async move {
                    let mut interval = tokio::time::interval(Duration::from_secs(25));
                    loop {
                        interval.tick().await;
                        let payload = json!({
                            "type": "heartbeat",
                            "busy_count": 0,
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

                while let Some(msg) = stream.next().await {
                    match msg {
                        Ok(Message::Text(text)) => {
                            if let Ok(frame) = serde_json::from_str::<IncomingFrame>(&text)
                                && frame.kind == "rpc"
                                && let (Some(rpc_id), Some(method)) = (frame.rpc_id, frame.method)
                            {
                                let sink_clone = Arc::clone(&sink);
                                let opts_clone = opts.clone();
                                tokio::spawn(async move {
                                    let started = Instant::now();
                                    let result = tokio::task::spawn_blocking(move || {
                                        dispatch_rpc(&opts_clone, &method, &frame.params)
                                    })
                                    .await;
                                    let wall_ms = started.elapsed().as_millis() as u64;
                                    let reply = match result {
                                        Ok(Ok(data)) => json!({
                                            "type": "rpc_result",
                                            "rpc_id": rpc_id,
                                            "ok": true,
                                            "wall_ms": wall_ms,
                                            "data": data,
                                        }),
                                        Ok(Err(err)) => json!({
                                            "type": "rpc_result",
                                            "rpc_id": rpc_id,
                                            "ok": false,
                                            "wall_ms": wall_ms,
                                            "error": err,
                                        }),
                                        Err(join_err) => json!({
                                            "type": "rpc_result",
                                            "rpc_id": rpc_id,
                                            "ok": false,
                                            "wall_ms": wall_ms,
                                            "error": format!("worker task panicked: {join_err}"),
                                        }),
                                    };
                                    let _ = sink_clone
                                        .lock()
                                        .await
                                        .send(Message::Text(reply.to_string().into()))
                                        .await;
                                });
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
            }
            Err(e) => {
                eprintln!(
                    "spock cloud join: connect failed ({e}); retrying in {backoff_sec}s…"
                );
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(backoff_sec)) => {}
            _ = tokio::signal::ctrl_c() => {
                eprintln!("\nspock cloud join: disconnected cleanly.");
                return Ok(());
            }
        }
        backoff_sec = (backoff_sec * 2).min(30);
    }
}

fn dispatch_rpc(opts: &JoinNodeOptions, method: &str, params: &Value) -> Result<Value, String> {
    match method {
        "ping" => Ok(json!({
            "pong": true,
            "node_id": opts.node_id,
            "name": opts.name,
            "version": env!("CARGO_PKG_VERSION"),
        })),
        "spock_check" => exec_spock_check(params),
        "spock_prove" => exec_spock_prove(params),
        "explore" => exec_explore(opts, params),
        other => Err(format!("unsupported node RPC method: {other}")),
    }
}

fn exec_spock_check(params: &Value) -> Result<Value, String> {
    let source = params
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing `source`".to_owned())?;
    let model = params.get("model").and_then(Value::as_str);
    let tmp = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    let spec_path = tmp.path().join("campaign.spock");
    fs::write(&spec_path, source).map_err(|e| format!("write spec: {e}"))?;

    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut cmd = Command::new(exe);
    cmd.arg("check").arg(&spec_path);
    if let Some(m) = model
        && !m.trim().is_empty()
    {
        cmd.arg("--model").arg(m.trim());
    }
    let out = cmd.output().map_err(|e| format!("run spock check: {e}"))?;
    Ok(json!({
        "ok": out.status.success(),
        "exit_code": out.status.code().unwrap_or(-1),
        "stdout": String::from_utf8_lossy(&out.stdout),
        "stderr": String::from_utf8_lossy(&out.stderr),
    }))
}

fn exec_spock_prove(params: &Value) -> Result<Value, String> {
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
    let mut cmd = Command::new(exe);
    cmd.arg("prove")
        .arg("--local")
        .arg("--timeout")
        .arg(timeout.to_string())
        .arg(&spec_path);
    if let Some(s) = solver
        && !s.trim().is_empty()
    {
        cmd.arg("--solver").arg(s.trim());
    }
    if as_json {
        cmd.arg("--json");
    }
    if let Some(m) = model
        && !m.trim().is_empty()
    {
        cmd.arg("--model").arg(m.trim());
    }
    let out = cmd.output().map_err(|e| format!("run spock prove: {e}"))?;
    Ok(json!({
        "ok": out.status.success(),
        "exit_code": out.status.code().unwrap_or(-1),
        "stdout": String::from_utf8_lossy(&out.stdout),
        "stderr": String::from_utf8_lossy(&out.stderr),
    }))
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

fn ensure_repo_checkout(repo: &str, base_sha: Option<&str>) -> Result<PathBuf, String> {
    let slug: String = repo
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let cache_root = std::env::temp_dir().join("spock-node-workspaces").join(slug);
    fs::create_dir_all(&cache_root).map_err(|e| format!("mkdir workspace: {e}"))?;
    let git_dir = cache_root.join(".git");
    if !git_dir.exists() {
        let clone_url = if repo.starts_with("https://") || repo.starts_with("git@") {
            repo.to_owned()
        } else {
            format!("https://github.com/{repo}.git")
        };
        let status = Command::new("git")
            .args(["clone", "--depth", "1", &clone_url])
            .arg(&cache_root)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .status()
            .map_err(|e| format!("git clone failed: {e}"))?;
        if !status.success() {
            return Err(format!("git clone {repo} failed (exit {:?})", status.code()));
        }
    }
    if let Some(sha) = base_sha
        && sha.len() >= 7
        && sha.chars().all(|c| c.is_ascii_hexdigit())
    {
        let _ = Command::new("git")
            .current_dir(&cache_root)
            .args(["checkout", "--quiet", sha])
            .status();
    }
    Ok(cache_root)
}

fn exec_explore(opts: &JoinNodeOptions, params: &Value) -> Result<Value, String> {
    let action = params
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing `action`".to_owned())?;
    let repo = params
        .get("repo")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing `repo` for local node explore".to_owned())?;
    let base_sha = params.get("base_sha").and_then(Value::as_str);
    let root = ensure_repo_checkout(repo, base_sha)?;

    match action {
        "list_files" => {
            let subdir = params.get("subdir").and_then(Value::as_str).unwrap_or("");
            let max_entries = params.get("max_entries").and_then(Value::as_u64).unwrap_or(200) as usize;
            let start = if subdir.is_empty() { root.clone() } else { safe_rel_path(&root, subdir)? };
            let mut files = Vec::new();
            let mut stack = vec![start];
            while let Some(dir) = stack.pop() {
                if files.len() >= max_entries {
                    break;
                }
                let Ok(entries) = fs::read_dir(&dir) else { continue };
                for entry in entries.flatten() {
                    let path = entry.path();
                    let name = entry.file_name();
                    if name == ".git" || name == "target" || name == "node_modules" {
                        continue;
                    }
                    if path.is_dir() {
                        stack.push(path);
                    } else if let Ok(rel) = path.strip_prefix(&root) {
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
            let target = safe_rel_path(&root, rel)?;
            let raw = fs::read_to_string(&target).map_err(|e| format!("read {rel}: {e}"))?;
            let start_line = params.get("start_line").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
            let end_line = params.get("end_line").and_then(Value::as_u64).unwrap_or((start_line + 250) as u64) as usize;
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
            let max_matches = params.get("max_matches").and_then(Value::as_u64).unwrap_or(60);
            let out = Command::new("git")
                .current_dir(&root)
                .args(["grep", "-n", "-I", "--max-count", &max_matches.to_string(), query])
                .output()
                .map_err(|e| format!("git grep: {e}"))?;
            let text = String::from_utf8_lossy(&out.stdout);
            let matches: Vec<&str> = text.lines().take(max_matches as usize).collect();
            Ok(json!({ "ok": true, "matches": matches }))
        }
        "run_cmd" => {
            let cmd_str = params.get("cmd").and_then(Value::as_str).unwrap_or("");
            let out = if opts.docker_sandbox {
                Command::new("docker")
                    .args([
                        "run",
                        "--rm",
                        "--network=none",
                        "-v",
                        &format!("{}:/work", root.display()),
                        "-w",
                        "/work",
                        "debian:bookworm-slim",
                        "sh",
                        "-lc",
                        cmd_str,
                    ])
                    .output()
                    .map_err(|e| format!("docker run: {e}"))?
            } else {
                Command::new("sh")
                    .current_dir(&root)
                    .args(["-lc", cmd_str])
                    .output()
                    .map_err(|e| format!("run_cmd: {e}"))?
            };
            Ok(json!({
                "ok": out.status.success(),
                "exit_code": out.status.code().unwrap_or(-1),
                "stdout": String::from_utf8_lossy(&out.stdout).chars().take(16_000).collect::<String>(),
                "stderr": String::from_utf8_lossy(&out.stderr).chars().take(8_000).collect::<String>(),
            }))
        }
        other => Err(format!("unknown explore action: {other}")),
    }
}
