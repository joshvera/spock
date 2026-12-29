//! `spock daemon`: manage the local Spock JSON-RPC 2.0 daemon.

use std::{path::PathBuf, process::ExitCode};

use serde_json::json;
use spock_cli::daemon::{
    client::Client,
    default_socket_path,
    mesh::{self, DEFAULT_MESH_PORT, MeshOptions},
    protocol::{PingInfo, StatusInfo, WatchParams, WatchResult},
    server::{self, ServeOptions},
};

#[derive(clap::Args)]
pub struct DaemonArgs {
    /// Override the daemon Unix domain socket path.
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,

    /// Emit JSON output.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    cmd: DaemonCmd,
}

#[derive(clap::Subcommand)]
enum DaemonCmd {
    /// Start the background daemon (idempotent if already running).
    Start {
        /// Prewarm the resident CUDA worker before returning.
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        #[arg(long)]
        gpu: bool,
        /// Directories or `.spock` files to watch and pre-warm immediately.
        #[arg(long = "watch", value_name = "PATH")]
        watch: Vec<PathBuf>,
    },
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    #[command(hide = true)]
    CudaWorker,
    /// Stop the running daemon gracefully.
    Stop,
    /// Show daemon status, memory usage, warm JIT cache, watched paths, and recent violations.
    Status,
    /// Register a directory or `.spock` file for live pre-warming on save.
    Watch {
        /// Path to a `.spock` file or directory.
        path: PathBuf,
    },
    /// Run the daemon in the foreground (on Unix domain socket or `--stdio`).
    Serve {
        /// Serve JSON-RPC 2.0 over stdin/stdout instead of a Unix domain socket.
        #[arg(long)]
        stdio: bool,
        /// Enable the experimental P2P gossip mesh HTTP listener (also enabled by `SPOCK_MESH=1`).
        #[arg(long, hide = true)]
        mesh: bool,
        /// Disable the built-in P2P gossip mesh HTTP listener.
        #[arg(long, hide = true)]
        no_mesh: bool,
        #[arg(long, hide = true)]
        no_cloud: bool,
        /// Bind address for the built-in P2P gossip mesh HTTP listener (default `127.0.0.1:7420`;
        /// pass `--mesh-bind 0.0.0.0:7420` to opt into LAN/WAN listening).
        #[arg(long, hide = true, value_name = "ADDR")]
        mesh_bind: Option<String>,
        /// Auto-exit after N seconds of inactivity (0 = run until stopped).
        #[arg(long, default_value_t = 0)]
        idle_secs: u64,
        /// Initial paths to watch and pre-warm.
        #[arg(long = "watch", value_name = "PATH")]
        watch: Vec<PathBuf>,
        /// Maximum physical memory allowed before stopping checks with "Out of available memory"
        /// (e.g. `16G`, `4096M`, `75%`).
        #[arg(long, value_name = "SIZE")]
        max_memory: Option<String>,
    },
}

pub fn run(args: DaemonArgs) -> ExitCode {
    let socket = args.socket.unwrap_or_else(default_socket_path);
    match args.cmd {
        #[cfg(all(target_os = "linux", not(target_env = "musl")))]
        DaemonCmd::CudaWorker => match spock_cli::daemon::cuda::worker() {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        DaemonCmd::Start {
            watch,
            #[cfg(all(target_os = "linux", not(target_env = "musl")))]
            gpu,
        } => {
            let mut client = match Client::connect_or_start(Some(&socket)) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("spock daemon start: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let ping: PingInfo = match client.call("ping", &json!({})) {
                Ok(p) => p,
                Err(err) => {
                    eprintln!("spock daemon start: {err}");
                    return ExitCode::FAILURE;
                }
            };
            #[cfg(all(target_os = "linux", not(target_env = "musl")))]
            let worker = if gpu {
                match spock_cli::daemon::cuda::prewarm(&mut client) {
                    Ok(pid) => Some(pid),
                    Err(e) => {
                        eprintln!("spock daemon start: cannot prewarm CUDA: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                None
            };
            #[cfg(not(all(target_os = "linux", not(target_env = "musl"))))]
            let worker: Option<u32> = None;
            let mut watched = Vec::new();
            for p in watch {
                let res: Result<WatchResult, String> =
                    client.call("watch.add", &WatchParams { path: p.display().to_string() });
                match res {
                    Ok(w) => watched.push(w),
                    Err(err) => eprintln!("spock daemon watch {}: {err}", p.display()),
                }
            }
            if args.json {
                let mut info = json!({
                    "status": "running",
                    "version": ping.version,
                    "pid": ping.pid,
                    "socket": socket.display().to_string(),
                    "watched": watched,
                });
                if let Some(pid) = worker {
                    info["cuda_worker_pid"] = json!(pid);
                }
                println!("{info}");
            } else {
                let term = crate::ui::Term::stdout();
                term.check_line(&format!(
                    "{} {} {}",
                    term.bold("spock daemon"),
                    term.cyan(&format!("v{}", ping.version)),
                    term.dim(&format!("(pid {})", ping.pid)),
                ));
                term.kv("socket", &socket.display().to_string());
                if let Some(pid) = worker {
                    term.kv("CUDA worker", &pid.to_string());
                }
                for w in watched {
                    term.kv("watching", &format!("{} ({} pre-warmed)", w.path, w.prewarmed));
                }
            }
            ExitCode::SUCCESS
        }
        DaemonCmd::Stop => {
            let mut client = match Client::connect(Some(&socket)) {
                Ok(c) => c,
                Err(_) => {
                    if args.json {
                        println!(
                            "{}",
                            json!({ "status": "not_running", "socket": socket.display().to_string() })
                        );
                    } else {
                        println!("spock daemon is not running ({})", socket.display());
                    }
                    return ExitCode::SUCCESS;
                }
            };
            let _: Result<serde_json::Value, _> = client.call("shutdown", &json!({}));
            if args.json {
                println!(
                    "{}",
                    json!({ "status": "stopped", "socket": socket.display().to_string() })
                );
            } else {
                let term = crate::ui::Term::stdout();
                term.check_line(&format!(
                    "spock daemon stopped {}",
                    term.dim(&format!("({})", socket.display()))
                ));
            }
            ExitCode::SUCCESS
        }
        DaemonCmd::Status => {
            let mut client = match Client::connect(Some(&socket)) {
                Ok(c) => c,
                Err(err) => {
                    if args.json {
                        println!(
                            "{}",
                            json!({ "running": false, "socket": socket.display().to_string(), "error": err })
                        );
                    } else {
                        println!("spock daemon is not running ({})", socket.display());
                    }
                    return ExitCode::FAILURE;
                }
            };
            let info: StatusInfo = match client.call("status", &json!({})) {
                Ok(i) => i,
                Err(err) => {
                    eprintln!("spock daemon status: {err}");
                    return ExitCode::FAILURE;
                }
            };
            if args.json {
                println!("{}", serde_json::to_string_pretty(&info).expect("status JSON"));
            } else {
                let term = crate::ui::Term::stdout();
                println!(
                    "{} {}  {}",
                    term.ok_badge(&term.bold("spock daemon")),
                    term.cyan(&format!("v{}", info.version)),
                    term.dim(&format!("pid {} · up {}ms", info.pid, info.uptime_ms)),
                );
                term.kv("socket", &info.socket);
                term.kv(
                    "stats",
                    &format!(
                        "{} requests · {} pre-warmed · {} cached · {} watched · {} sessions",
                        info.requests_served,
                        info.prewarmed_count,
                        info.cached_models.len(),
                        info.watched_dirs.len(),
                        info.active_sessions,
                    ),
                );
                for m in &info.cached_models {
                    println!(
                        "    - {} [{}]  hits={}  compile={:.1}ms",
                        m.spec, m.model, m.hits, m.compile_ms
                    );
                }
                if !info.recent_violations.is_empty() {
                    println!("  recent violations ({}):", info.recent_violations.len());
                    for v in info.recent_violations.iter().rev().take(5) {
                        println!(
                            "    #{} [{}] {} ({}): {}",
                            v.id, v.source, v.spec, v.model, v.outcome
                        );
                    }
                }
            }
            ExitCode::SUCCESS
        }
        DaemonCmd::Watch { path } => {
            let mut client = match Client::connect_or_start(Some(&socket)) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("spock daemon watch: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let res: WatchResult =
                match client.call("watch.add", &WatchParams { path: path.display().to_string() }) {
                    Ok(r) => r,
                    Err(err) => {
                        eprintln!("spock daemon watch: {err}");
                        return ExitCode::FAILURE;
                    }
                };
            if args.json {
                println!("{}", serde_json::to_string_pretty(&res).expect("watch JSON"));
            } else {
                println!(
                    "watching {} ({} model(s) pre-warmed, {} dir(s) watched)",
                    res.path, res.prewarmed, res.watched_dirs
                );
            }
            ExitCode::SUCCESS
        }
        DaemonCmd::Serve {
            stdio,
            mesh,
            no_mesh,
            no_cloud,
            mesh_bind,
            idle_secs,
            watch,
            max_memory,
        } => {
            let max_memory_bytes = match max_memory.as_deref() {
                Some(raw) => match spock_engine::memory::parse_size(raw) {
                    Ok(bytes) => Some(bytes),
                    Err(err) => {
                        eprintln!("spock daemon serve: invalid --max-memory: {err}");
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            let env_disabled = matches!(
                std::env::var("SPOCK_NO_MESH").ok().as_deref(),
                Some("1" | "true" | "TRUE" | "yes" | "YES")
            );
            let env_enabled = matches!(
                std::env::var("SPOCK_MESH").ok().as_deref(),
                Some("1" | "true" | "TRUE" | "yes" | "YES")
            );
            let _mesh_guard = if !stdio && !no_mesh && !env_disabled && (mesh || env_enabled) {
                let cfg = mesh::load_or_init_mesh_config();
                let listen_addr = mesh_bind
                    .or_else(|| cfg.listen.clone())
                    .unwrap_or_else(|| format!("127.0.0.1:{DEFAULT_MESH_PORT}"));
                let mut mopts = MeshOptions::with_defaults(listen_addr, cfg.token);
                mopts.advertise_url = cfg.advertise;
                if let Some(id) = cfg.node_id {
                    mopts.node_id = mesh::sanitize_node_id(&id);
                }
                if let Some(s) = cfg.slots {
                    mopts.slots = s.max(1);
                }
                mopts.tags = cfg.tags;
                if max_memory_bytes.is_some() {
                    mopts.max_memory_bytes = max_memory_bytes;
                }
                match mesh::spawn_mesh_server(mopts) {
                    Ok(h) => Some(h),
                    Err(err) => {
                        eprintln!("spock daemon mesh note: {err}");
                        None
                    }
                }
            } else {
                None
            };
            let cloud_node_handle = if !stdio && !no_cloud {
                crate::cloud_cmd::load_saved_node_options().and_then(|node_opts| {
                    let (shutdown_tx, shutdown_rx) = crate::cloud_node::node_shutdown_channel();
                    std::thread::Builder::new()
                        .name("spock-cloud-node".into())
                        .spawn(move || {
                            if let Err(err) = crate::cloud_node::run_node_connector_with_shutdown(
                                node_opts,
                                shutdown_rx,
                            ) {
                                eprintln!("spock daemon cloud node error: {err}");
                            }
                        })
                        .ok()
                        .map(|handle| (shutdown_tx, handle))
                })
            } else {
                None
            };
            let opts = ServeOptions {
                socket,
                idle_timeout_secs: idle_secs,
                initial_watch: watch,
                max_memory_bytes,
            };
            let res = if stdio { server::serve_stdio(opts) } else { server::serve_unix(opts) };
            if let Some((shutdown_tx, handle)) = cloud_node_handle {
                shutdown_tx.signal();
                let _ = handle.join();
            }
            match res {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("spock daemon: {err}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}
