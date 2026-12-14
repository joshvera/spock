//! Peer-to-peer SWIM-lite gossip clustering & distributed execution for `spockd` and `spock cloud`.
//!
//! Architecture (zero SPOF, zero Cloudflare / external broker required):
//! - Every `spockd` node runs an authenticated HTTP/1.1 mesh server (default `:7420`) and keeps a
//!   local peer table persisted to `~/.config/spock/peers.json` (mode `0600`).
//! - Joining *any* single peer (`spock cloud join http://<peer>:7420 --token <key>`) triggers
//!   periodic SWIM-lite anti-entropy gossip (`POST /v1/mesh/gossip` every ~5s):
//!   - Each peer advertises its `spock_version`, `spock_dst_wasm_version`, OS/arch, cores, GPU,
//!     tags, slots, active jobs, and drained state.
//!   - Last-Write-Wins merge by `(node_id, incarnation)` with SWIM refutation on self-suspicion.
//!   - If the original seed peer dies, remaining peers keep discovering and executing seamlessly.
//! - Every node exposes both:
//!   - Content-addressed storage (`/cas/:sha256`, `/v1/artifacts`, `/v1/artifacts/check`)
//!   - Peer execution (`/v1/internal/exec-shard`, `/v1/internal/cancel-shard`, `/v1/internal/exec-cmd`)
//!   - Caller-coordinated distributed APIs (`/v1/test`, `/v1/check`, `/v1/prove`, `/v1/nodes`,
//!     `/v1/config`) wire-compatible with `spock test --cloud`, `spock check --cloud`, and
//!     `spock prove --cloud`.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Default TCP port for the P2P `spockd` mesh server.
pub const DEFAULT_MESH_PORT: u16 = 7420;

/// Persisted P2P mesh node settings stored in `~/.config/spock/mesh.json` (mode 0600).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshConfig {
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advertise: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

pub fn mesh_config_path() -> PathBuf {
    default_mesh_state_dir().join("mesh.json")
}

pub fn load_mesh_config() -> Option<MeshConfig> {
    let raw = fs::read_to_string(mesh_config_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_mesh_config(cfg: &MeshConfig) -> Result<(), String> {
    let dir = default_mesh_state_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    let path = dir.join("mesh.json");
    let tmp = dir.join(format!("mesh.json.tmp.{}", std::process::id()));
    let body =
        serde_json::to_string_pretty(cfg).map_err(|e| format!("serialize mesh.json: {e}"))?;
    fs::write(&tmp, body).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn load_or_init_mesh_config() -> MeshConfig {
    if let Some(cfg) = load_mesh_config()
        && !cfg.token.trim().is_empty()
    {
        return cfg;
    }
    let cfg = MeshConfig {
        token: generate_cluster_token(),
        listen: None,
        advertise: None,
        node_id: None,
        slots: None,
        tags: Vec::new(),
    };
    let _ = save_mesh_config(&cfg);
    cfg
}

/// Persist a seed peer URL in `~/.config/spock/peers.json` so `spockd` joins it automatically on boot.
pub fn save_seed_peer_url(peer_url: &str) -> Result<(), String> {
    let dir = default_mesh_state_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    let normalized = peer_url.trim().trim_end_matches('/').to_owned();
    if normalized.is_empty() {
        return Err("peer URL cannot be empty".into());
    }
    let path = dir.join("peers.json");
    let prev = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<PersistedPeers>(&s).ok());
    let incarnation = prev.as_ref().map(|p| p.incarnation).unwrap_or(1);
    let mut existing: Vec<PeerRecord> = prev.map(|p| p.peers).unwrap_or_default();
    if !existing.iter().any(|p| p.url.trim_end_matches('/') == normalized) {
        existing.push(PeerRecord {
            node_id: sanitize_node_id(&normalized),
            url: normalized,
            incarnation: 0,
            status: PeerStatus::Alive,
            drained: false,
            capabilities: NodeCapabilities::default(),
            telemetry: NodeTelemetry::default(),
            last_seen_ms: now_ms(),
        });
    }
    let persisted = PersistedPeers { version: MESH_PROTOCOL_VERSION, incarnation, peers: existing };
    let tmp = dir.join(format!("peers.json.tmp.{}", std::process::id()));
    let body = serde_json::to_string_pretty(&persisted)
        .map_err(|e| format!("serialize peers.json: {e}"))?;
    fs::write(&tmp, body).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    Ok(())
}

/// Detect the primary non-loopback IPv4 address used for LAN/WAN routing (zero packets sent).
fn detect_routable_ip() -> Option<std::net::IpAddr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("1.1.1.1:80").ok()?;
    let ip = sock.local_addr().ok()?.ip();
    if ip.is_loopback() || ip.is_unspecified() { None } else { Some(ip) }
}
/// Protocol version for P2P mesh gossip & execution wire compatibility.
pub const MESH_PROTOCOL_VERSION: u32 = 1;

const MAX_ARTIFACT_BYTES: usize = 128 * 1024 * 1024; // 128 MiB
const MAX_JSON_BODY_BYTES: usize = 16 * 1024 * 1024; // 16 MiB
const MAX_EXTRACTED_BYTES: usize = 256 * 1024 * 1024; // 256 MiB
const MAX_EXTRACTED_FILES: usize = 10_000;
const KILL_GRACE_MS: u64 = 2_000;
const DEFAULT_SHARD_TIMEOUT_MS: u64 = 15 * 60 * 1000;
const MAX_HTTP_CONNS: u32 = 128;

// ---------------------------------------------------------------------------
// Canonical SWIM-lite Gossip Types (aligned with cloudbuild peer-table schema)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerStatus {
    Alive,
    Suspect,
    Dead,
}

impl PeerStatus {
    fn rank(self) -> u8 {
        match self {
            PeerStatus::Alive => 0,
            PeerStatus::Suspect => 1,
            PeerStatus::Dead => 2,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeCapabilities {
    pub os: String,
    pub arch: String,
    pub cores: usize,
    pub spock_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spock_dst_wasm_version: Option<String>,
    #[serde(default)]
    pub protocol_version: u32,
    #[serde(default)]
    pub gpu: bool,
    #[serde(default)]
    pub has_z3: bool,
    #[serde(default)]
    pub has_docker: bool,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeTelemetry {
    pub slots: u32,
    pub active_jobs: u32,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerRecord {
    pub node_id: String,
    pub url: String,
    pub incarnation: u64,
    pub status: PeerStatus,
    #[serde(default)]
    pub drained: bool,
    pub capabilities: NodeCapabilities,
    pub telemetry: NodeTelemetry,
    pub last_seen_ms: u64,
}

impl PeerRecord {
    pub fn free_slots(&self) -> u32 {
        self.telemetry.slots.saturating_sub(self.telemetry.active_jobs)
    }

    pub fn is_schedulable(&self) -> bool {
        self.status == PeerStatus::Alive && !self.drained && self.telemetry.slots > 0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GossipExchange {
    pub protocol_version: u32,
    pub sender: PeerRecord,
    pub peers: Vec<PeerRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedPeers {
    version: u32,
    incarnation: u64,
    peers: Vec<PeerRecord>,
}

// ---------------------------------------------------------------------------
// Configuration & Options
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct MeshOptions {
    pub listen_addr: String,
    pub advertise_url: Option<String>,
    pub node_id: String,
    pub token: String,
    pub slots: u32,
    pub tags: Vec<String>,
    pub initial_peers: Vec<String>,
    pub state_dir: PathBuf,
    pub cas_dir: PathBuf,
    pub spock_bin: PathBuf,
    pub gossip_interval: Duration,
    pub suspect_after: Duration,
    pub dead_after: Duration,
    /// Optional capability override (useful in unit/integration tests).
    pub capabilities_override: Option<NodeCapabilities>,
    /// Optional per-check physical memory ceiling (bytes); host available-RAM reserve is always
    /// enforced even when `None`.
    pub max_memory_bytes: Option<u64>,
}

impl MeshOptions {
    pub fn with_defaults(listen_addr: String, token: String) -> Self {
        let cores = thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        let state_dir = default_mesh_state_dir();
        let cas_dir = default_cas_dir();
        let spock_bin = resolve_spock_binary();
        Self {
            listen_addr,
            advertise_url: None,
            node_id: sanitize_node_id(&detect_hostname()),
            token,
            slots: cores.clamp(1, 64) as u32,
            tags: Vec::new(),
            initial_peers: Vec::new(),
            state_dir,
            cas_dir,
            spock_bin,
            gossip_interval: Duration::from_secs(5),
            suspect_after: Duration::from_secs(15),
            dead_after: Duration::from_secs(45),
            capabilities_override: None,
            max_memory_bytes: spock_engine::memory::env_max_memory(),
        }
    }
}

pub fn default_mesh_state_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("spock");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".config").join("spock");
    }
    std::env::temp_dir().join("spock-mesh")
}

pub fn default_cas_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("spock").join("cas");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".cache").join("spock").join("cas");
    }
    std::env::temp_dir().join("spock-cas")
}

/// Generate a random cluster token (`spk_<48 hex chars>`).
pub fn generate_cluster_token() -> String {
    let mut buf = [0u8; 24];
    if let Ok(mut f) = fs::File::open("/dev/urandom")
        && f.read_exact(&mut buf).is_ok()
    {
        return format!("spk_{}", hex_encode(&buf));
    }
    // Fallback entropy if /dev/urandom is unavailable (e.g. non-Unix).
    let mut hasher = Sha256::new();
    hasher.update(now_ms().to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(detect_hostname().as_bytes());
    let digest = hasher.finalize();
    format!("spk_{}", hex_encode(&digest[..24]))
}

pub fn detect_hostname() -> String {
    if let Ok(out) = Command::new("hostname").output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !s.is_empty() {
            return s;
        }
    }
    std::env::var("HOSTNAME").unwrap_or_else(|_| "spock-node".to_owned())
}

pub fn sanitize_node_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    for ch in raw.chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' || c == '.' {
            out.push(c);
        } else {
            out.push('-');
        }
        if out.len() >= 64 {
            break;
        }
    }
    let trimmed = out.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    if trimmed.is_empty() { "node".to_owned() } else { trimmed.to_owned() }
}

pub fn detect_capabilities(extra_tags: &[String]) -> NodeCapabilities {
    let cores = thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let spock_version = env!("CARGO_PKG_VERSION").to_owned();
    let spock_dst_wasm_version =
        detect_tool_version("spock-dst-wasm").or_else(|| Some(spock_version.clone()));
    let has_z3 = Command::new("z3")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let has_docker = Command::new("docker")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let gpu = detect_gpu();

    let mut tags: BTreeSet<String> = extra_tags
        .iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    tags.insert(std::env::consts::OS.to_owned());
    tags.insert(std::env::consts::ARCH.to_owned());
    if gpu {
        tags.insert("gpu".to_owned());
    }
    if spock_dst_wasm_version.is_some() {
        tags.insert("wasi".to_owned());
    }
    if has_z3 {
        tags.insert("z3".to_owned());
    }
    if has_docker {
        tags.insert("docker".to_owned());
    }

    NodeCapabilities {
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        cores,
        spock_version,
        spock_dst_wasm_version,
        protocol_version: MESH_PROTOCOL_VERSION,
        gpu,
        has_z3,
        has_docker,
        tags: tags.into_iter().collect(),
    }
}

fn extra_tool_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.to_path_buf());
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".cargo/bin"));
        dirs.push(home.join(".pi/agent/bin"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs
}

fn enriched_tool_path() -> std::ffi::OsString {
    let mut paths: Vec<PathBuf> = extra_tool_search_dirs();
    if let Some(existing) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&existing) {
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
    }
    std::env::join_paths(paths).unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
}

fn detect_tool_version(bin: &str) -> Option<String> {
    let candidate = extra_tool_search_dirs().into_iter().map(|d| d.join(bin)).find(|p| p.is_file());
    let mut cmd = match candidate {
        Some(ref p) => Command::new(p),
        None => Command::new(bin),
    };
    cmd.env("PATH", enriched_tool_path());
    let out = cmd.arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout_line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_owned());
    if let Some(v) = stdout_line {
        return Some(v);
    }
    let stderr_line = String::from_utf8_lossy(&out.stderr)
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_owned());
    Some(stderr_line.unwrap_or_else(|| "installed".to_owned()))
}

fn detect_gpu() -> bool {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return true; // Apple Silicon Metal GPU
    }
    Command::new("nvidia-smi")
        .arg("-L")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn resolve_spock_binary() -> PathBuf {
    if let Ok(p) = std::env::var("SPOCK_BIN")
        && !p.trim().is_empty()
    {
        return PathBuf::from(p);
    }
    if let Ok(exe) = std::env::current_exe() {
        if exe.file_name().and_then(|n| n.to_str()) == Some("spock") {
            return exe;
        }
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("spock");
            if sibling.is_file() {
                return sibling;
            }
            // During `cargo test`, integration tests live in `target/debug/deps/` or `out/`
            if let Some(parent) = dir.parent() {
                let up = parent.join("spock");
                if up.is_file() {
                    return up;
                }
            }
        }
    }
    PathBuf::from("spock")
}

/// Compare two semver strings (`major.minor.patch`, ignoring pre-release/build metadata).
pub fn semver_ge(actual: &str, min_required: &str) -> bool {
    fn parse(s: &str) -> Option<(u64, u64, u64)> {
        let core = s.trim().trim_start_matches('v').split(['-', '+', ' ']).next()?;
        let mut parts = core.split('.');
        let maj = parts.next()?.parse().ok()?;
        let min = parts.next().unwrap_or("0").parse().ok()?;
        let pat = parts.next().unwrap_or("0").parse().ok()?;
        Some((maj, min, pat))
    }
    match (parse(actual), parse(min_required)) {
        (Some(a), Some(b)) => a >= b,
        _ => actual.trim() == min_required.trim(),
    }
}

// ---------------------------------------------------------------------------
// SWIM-lite Gossip Table
// ---------------------------------------------------------------------------

pub struct GossipTable {
    self_id: String,
    peers: BTreeMap<String, PeerRecord>,
    peers_file: PathBuf,
    rng_state: u64,
}

impl GossipTable {
    pub fn new(self_record: PeerRecord, peers_file: PathBuf) -> Self {
        let mut rng_state = now_ms() ^ 0x9e37_79b9_7f4a_7c15;
        for b in self_record.node_id.as_bytes() {
            rng_state = rng_state.wrapping_mul(31).wrapping_add(*b as u64);
        }
        if rng_state == 0 {
            rng_state = 0xdead_beef;
        }
        let mut table = Self {
            self_id: self_record.node_id.clone(),
            peers: BTreeMap::new(),
            peers_file,
            rng_state,
        };
        // Load previously persisted peers (excluding stale self).
        let mut self_rec = self_record;
        if let Ok(raw) = fs::read_to_string(&table.peers_file)
            && let Ok(saved) = serde_json::from_str::<PersistedPeers>(&raw)
        {
            if saved.incarnation >= self_rec.incarnation {
                self_rec.incarnation = saved.incarnation + 1;
            }
            for p in saved.peers {
                if p.node_id != self_rec.node_id && !p.url.is_empty() {
                    table.peers.insert(p.node_id.clone(), p);
                }
            }
        }
        table.peers.insert(self_rec.node_id.clone(), self_rec);
        table
    }

    pub fn self_record(&self) -> PeerRecord {
        self.peers.get(&self.self_id).cloned().expect("self peer record must always exist")
    }

    pub fn update_self_telemetry(&mut self, active_jobs: u32, drained: Option<bool>) {
        let now = now_ms();
        if let Some(me) = self.peers.get_mut(&self.self_id) {
            me.telemetry.active_jobs = active_jobs;
            me.telemetry.updated_at_ms = now;
            me.last_seen_ms = now;
            if let Some(d) = drained
                && me.drained != d
            {
                me.drained = d;
                me.incarnation += 1;
            }
        }
    }

    pub fn snapshot(&self) -> Vec<PeerRecord> {
        self.peers.values().cloned().collect()
    }

    pub fn get_peer(&self, node_id: &str) -> Option<PeerRecord> {
        self.peers.get(node_id).cloned()
    }

    /// Merge incoming peer records using LWW by `(incarnation, status_precedence)` with SWIM refutation.
    /// Returns `true` if membership/state changed (so caller can persist `peers.json`).
    pub fn merge(&mut self, incoming: &[PeerRecord], now: u64) -> bool {
        let mut changed = false;
        for rec in incoming {
            if rec.node_id.is_empty() || rec.url.is_empty() || rec.incarnation == 0 {
                continue;
            }
            // Evict any local bootstrap seed placeholder that matches this real peer's URL.
            let norm_url = rec.url.trim_end_matches('/');
            let before = self.peers.len();
            self.peers
                .retain(|_, p| !(p.incarnation == 0 && p.url.trim_end_matches('/') == norm_url));
            if self.peers.len() != before {
                changed = true;
            }
            if rec.node_id == self.self_id {
                // SWIM refutation: if someone thinks we are Suspect or Dead at >= our incarnation,
                // bump our incarnation so the cluster converges back to Alive!
                if let Some(me) = self.peers.get_mut(&self.self_id)
                    && rec.status != PeerStatus::Alive
                    && rec.incarnation >= me.incarnation
                {
                    me.incarnation = rec.incarnation + 1;
                    me.status = PeerStatus::Alive;
                    me.last_seen_ms = now;
                    me.telemetry.updated_at_ms = now;
                    changed = true;
                }
                continue;
            }
            match self.peers.get_mut(&rec.node_id) {
                None => {
                    let mut inserted = rec.clone();
                    if inserted.status == PeerStatus::Alive {
                        inserted.last_seen_ms = now;
                    }
                    self.peers.insert(rec.node_id.clone(), inserted);
                    changed = true;
                }
                Some(cur) => {
                    if rec.incarnation > cur.incarnation {
                        let mut next = rec.clone();
                        if next.status == PeerStatus::Alive {
                            next.last_seen_ms = now;
                        }
                        *cur = next;
                        changed = true;
                    } else if rec.incarnation == cur.incarnation {
                        if rec.status.rank() > cur.status.rank() {
                            cur.status = rec.status;
                            changed = true;
                        } else if rec.status == PeerStatus::Alive
                            && cur.status == PeerStatus::Alive
                            && rec.telemetry.updated_at_ms > cur.telemetry.updated_at_ms
                        {
                            cur.telemetry = rec.telemetry.clone();
                            cur.capabilities = rec.capabilities.clone();
                            cur.drained = rec.drained;
                            cur.url = rec.url.clone();
                            cur.last_seen_ms = now;
                            changed = true;
                        }
                    }
                }
            }
        }
        changed
    }

    /// Record a direct successful contact with `sender` (always promotes to Alive at latest incarnation).
    pub fn mark_direct_contact(&mut self, sender: &PeerRecord, now: u64) -> bool {
        if sender.node_id == self.self_id {
            return false;
        }
        let mut next = sender.clone();
        next.status = PeerStatus::Alive;
        next.last_seen_ms = now;
        let norm_url = next.url.trim_end_matches('/');
        self.peers.retain(|_, p| !(p.incarnation == 0 && p.url.trim_end_matches('/') == norm_url));
        match self.peers.get(&sender.node_id) {
            Some(cur) if cur.incarnation > next.incarnation => {
                // Keep higher incarnation only if remote hasn't caught up yet, but still mark alive.
                let mut updated = next;
                updated.incarnation = cur.incarnation;
                let changed = cur.status != PeerStatus::Alive
                    || cur.url != updated.url
                    || cur.drained != updated.drained;
                self.peers.insert(sender.node_id.clone(), updated);
                changed
            }
            Some(cur) => {
                let changed = cur.status != PeerStatus::Alive
                    || cur.incarnation != next.incarnation
                    || cur.url != next.url
                    || cur.drained != next.drained
                    || cur.telemetry.active_jobs != next.telemetry.active_jobs;
                self.peers.insert(sender.node_id.clone(), next);
                changed
            }
            None => {
                self.peers.insert(sender.node_id.clone(), next);
                true
            }
        }
    }

    /// Mark a peer as failed after a direct probe/RPC error (Alive -> Suspect, or Suspect -> Dead after timeout).
    pub fn mark_probe_failure(&mut self, node_id: &str, now: u64, dead_after_ms: u64) -> bool {
        if node_id == self.self_id {
            return false;
        }
        if let Some(peer) = self.peers.get_mut(node_id) {
            let elapsed = now.saturating_sub(peer.last_seen_ms);
            let next = if peer.status == PeerStatus::Dead || elapsed >= dead_after_ms {
                PeerStatus::Dead
            } else {
                PeerStatus::Suspect
            };
            if peer.status != next {
                peer.status = next;
                return true;
            }
        }
        false
    }

    /// Age out stale peers that have not been seen within `suspect_after_ms` / `dead_after_ms`.
    pub fn expire_stale(&mut self, now: u64, suspect_after_ms: u64, dead_after_ms: u64) -> bool {
        let mut changed = false;
        for (id, peer) in &mut self.peers {
            if id == &self.self_id {
                continue;
            }
            let elapsed = now.saturating_sub(peer.last_seen_ms);
            if elapsed >= dead_after_ms && peer.status != PeerStatus::Dead {
                peer.status = PeerStatus::Dead;
                changed = true;
            } else if elapsed >= suspect_after_ms && peer.status == PeerStatus::Alive {
                peer.status = PeerStatus::Suspect;
                changed = true;
            }
        }
        changed
    }

    /// Pick up to `count` random non-self peers for an anti-entropy gossip round.
    pub fn pick_gossip_targets(&mut self, count: usize) -> Vec<PeerRecord> {
        let mut candidates: Vec<PeerRecord> = self
            .peers
            .values()
            .filter(|p| p.node_id != self.self_id && !p.url.is_empty())
            .cloned()
            .collect();
        if candidates.len() <= count {
            return candidates;
        }
        // Fisher-Yates partial shuffle with local xorshift64
        for i in 0..count {
            let r = self.next_rand() as usize % (candidates.len() - i);
            candidates.swap(i, i + r);
        }
        candidates.truncate(count);
        candidates
    }

    fn next_rand(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }

    pub fn persist(&self) {
        if let Some(parent) = self.peers_file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let me = self.self_record();
        let data = PersistedPeers {
            version: MESH_PROTOCOL_VERSION,
            incarnation: me.incarnation,
            peers: self.peers.values().filter(|p| p.node_id != self.self_id).cloned().collect(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&data) {
            let tmp = self.peers_file.with_extension("json.tmp");
            if write_file_0600(&tmp, json.as_bytes()).is_ok() {
                let _ = fs::rename(&tmp, &self.peers_file);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Running Mesh Node Handle & Shared State
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MeshLogEntry {
    seq: u64,
    ts: u64,
    level: String,
    #[serde(rename = "runnerId")]
    runner_id: String,
    message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MeshJobRecord {
    id: String,
    kind: String,
    status: String,
    spec: String,
    #[serde(rename = "testName", skip_serializing_if = "Option::is_none")]
    test_name: Option<String>,
    #[serde(rename = "shardsRequested")]
    shards_requested: u64,
    #[serde(rename = "shardsCompleted")]
    shards_completed: u64,
    #[serde(rename = "startedAt")]
    started_at: u64,
    #[serde(rename = "finishedAt", skip_serializing_if = "Option::is_none")]
    finished_at: Option<u64>,
    #[serde(rename = "wallMs", skip_serializing_if = "Option::is_none")]
    wall_ms: Option<u64>,
    #[serde(skip_serializing)]
    logs: Vec<MeshLogEntry>,
}

struct MeshState {
    opts: MeshOptions,
    advertise_url: String,
    table: RwLock<GossipTable>,
    active_jobs: AtomicU32,
    active_shards: Mutex<HashMap<String, i32>>,
    jobs: RwLock<VecDeque<MeshJobRecord>>,
    job_cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    active_conns: AtomicU32,
    job_seq: AtomicU64,
    shutdown: AtomicBool,
}

impl MeshState {
    fn create_job(
        &self,
        kind: &str,
        spec: String,
        test_name: Option<String>,
        shards_requested: u64,
    ) -> (String, Arc<AtomicBool>) {
        let seq = self.job_seq.fetch_add(1, Ordering::Relaxed);
        let id = format!("{}-{seq}", self.opts.node_id);
        let now = now_ms();
        let rec = MeshJobRecord {
            id: id.clone(),
            kind: kind.to_owned(),
            status: "running".to_owned(),
            spec: spec.clone(),
            test_name,
            shards_requested,
            shards_completed: 0,
            started_at: now,
            finished_at: None,
            wall_ms: None,
            logs: vec![MeshLogEntry {
                seq: 1,
                ts: now,
                level: "info".to_owned(),
                runner_id: self.opts.node_id.clone(),
                message: format!("started {kind} job for {spec} ({shards_requested} shard(s))"),
            }],
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.job_cancels.lock().unwrap().insert(id.clone(), Arc::clone(&cancel));
        let mut jobs = self.jobs.write().unwrap();
        jobs.push_front(rec);
        while jobs.len() > 100 {
            jobs.pop_back();
        }
        (id, cancel)
    }

    fn append_job_log(&self, job_id: &str, level: &str, runner_id: &str, message: String) {
        let mut jobs = self.jobs.write().unwrap();
        if let Some(j) = jobs.iter_mut().find(|j| j.id == job_id) {
            let next_seq = j.logs.len() as u64 + 1;
            j.logs.push(MeshLogEntry {
                seq: next_seq,
                ts: now_ms(),
                level: level.to_owned(),
                runner_id: runner_id.to_owned(),
                message,
            });
        }
    }

    fn increment_job_shards(&self, job_id: &str) {
        let mut jobs = self.jobs.write().unwrap();
        if let Some(j) = jobs.iter_mut().find(|j| j.id == job_id) {
            j.shards_completed += 1;
        }
    }

    fn finish_job(&self, job_id: &str, status: &str, wall_ms: u64, summary: &str) {
        self.job_cancels.lock().unwrap().remove(job_id);
        let mut jobs = self.jobs.write().unwrap();
        if let Some(j) = jobs.iter_mut().find(|j| j.id == job_id) {
            if j.status != "cancelled" {
                j.status = status.to_owned();
            }
            j.finished_at = Some(now_ms());
            j.wall_ms = Some(wall_ms);
            let next_seq = j.logs.len() as u64 + 1;
            j.logs.push(MeshLogEntry {
                seq: next_seq,
                ts: now_ms(),
                level: if status == "passed" { "info" } else { "error" }.to_owned(),
                runner_id: self.opts.node_id.clone(),
                message: format!("finished ({}) in {wall_ms}ms: {summary}", j.status),
            });
        }
    }

    fn http_agent(&self, timeout: Duration) -> ureq::Agent {
        ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .http_status_as_error(false)
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .into()
    }

    fn gossip_with_url(&self, peer_url: &str) -> Result<GossipExchange, String> {
        let base = peer_url.trim_end_matches('/');
        if base == self.advertise_url.trim_end_matches('/') {
            return Err("cannot gossip with self".to_owned());
        }
        let payload = {
            let mut tbl = self.table.write().unwrap();
            tbl.update_self_telemetry(self.active_jobs.load(Ordering::SeqCst), None);
            GossipExchange {
                protocol_version: MESH_PROTOCOL_VERSION,
                sender: tbl.self_record(),
                peers: tbl.snapshot().into_iter().filter(|p| p.incarnation > 0).collect(),
            }
        };
        let agent = self.http_agent(Duration::from_secs(4));
        let mut resp = agent
            .post(&format!("{base}/v1/mesh/gossip"))
            .header("Authorization", &format!("Bearer {}", self.opts.token))
            .send_json(&payload)
            .map_err(|e| format!("gossip POST {base} failed: {e}"))?;
        let status = resp.status().as_u16();
        let body =
            resp.body_mut().read_to_string().map_err(|e| format!("gossip read body: {e}"))?;
        if !(200..300).contains(&status) {
            return Err(format!("gossip {base} returned HTTP {status}: {body}"));
        }
        let reply: GossipExchange =
            serde_json::from_str(&body).map_err(|e| format!("invalid gossip JSON: {e}"))?;
        let now = now_ms();
        let changed = {
            let mut tbl = self.table.write().unwrap();
            let c1 = tbl.mark_direct_contact(&reply.sender, now);
            let c2 = tbl.merge(&reply.peers, now);
            if c1 || c2 {
                tbl.persist();
            }
            c1 || c2
        };
        let _ = changed;
        Ok(reply)
    }

    fn cas_path(&self, hash: &str) -> Result<PathBuf, String> {
        if !is_hex_sha256(hash) {
            return Err("invalid sha256 hash".to_owned());
        }
        Ok(self.opts.cas_dir.join(hash))
    }

    fn put_cas_bytes(&self, expected_hash: Option<&str>, bytes: &[u8]) -> Result<String, String> {
        if bytes.len() > MAX_ARTIFACT_BYTES {
            return Err(format!(
                "artifact exceeds {} MiB limit",
                MAX_ARTIFACT_BYTES / (1024 * 1024)
            ));
        }
        let actual = sha256_hex(bytes);
        if let Some(exp) = expected_hash
            && exp != actual
        {
            return Err(format!("sha256 mismatch: expected {exp}, got {actual}"));
        }
        let path = self.cas_path(&actual)?;
        if path.is_file() {
            return Ok(actual);
        }
        fs::create_dir_all(&self.opts.cas_dir).map_err(|e| format!("mkdir cas: {e}"))?;
        let tmp = self
            .opts
            .cas_dir
            .join(format!("{actual}.{}.tmp", self.job_seq.fetch_add(1, Ordering::Relaxed)));
        fs::write(&tmp, bytes).map_err(|e| format!("write cas tmp: {e}"))?;
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            if !path.is_file() {
                return Err(format!("rename cas: {e}"));
            }
        }
        Ok(actual)
    }

    fn select_peers(&self, filter: &PlacementFilter) -> Result<Vec<PeerRecord>, String> {
        let snapshot = {
            let mut tbl = self.table.write().unwrap();
            tbl.update_self_telemetry(self.active_jobs.load(Ordering::SeqCst), None);
            tbl.snapshot()
        };
        let alive: Vec<PeerRecord> = snapshot.into_iter().filter(|p| p.is_schedulable()).collect();
        if alive.is_empty() {
            return Err("no schedulable mesh peers available".to_owned());
        }
        let mut matched: Vec<PeerRecord> = alive
            .iter()
            .filter(|p| {
                if let Some(ref target) = filter.node
                    && p.node_id != *target
                {
                    return false;
                }
                if let Some(ref min_ver) = filter.min_spock_version
                    && !semver_ge(&p.capabilities.spock_version, min_ver)
                {
                    return false;
                }
                if filter.require_wasi && p.capabilities.spock_dst_wasm_version.is_none() {
                    return false;
                }
                for tag in &filter.tags {
                    let t = tag.trim().to_ascii_lowercase();
                    if !t.is_empty() && !p.capabilities.tags.iter().any(|pt| pt == &t) {
                        return false;
                    }
                }
                true
            })
            .cloned()
            .collect();

        if matched.is_empty() {
            let available: Vec<String> = alive
                .iter()
                .map(|p| {
                    format!(
                        "{}(spock={}, tags=[{}])",
                        p.node_id,
                        p.capabilities.spock_version,
                        p.capabilities.tags.join(",")
                    )
                })
                .collect();
            return Err(format!(
                "no mesh peer matches constraints (node={:?}, min_spock_version={:?}, tags={:?}, require_wasi={}); available: {}",
                filter.node,
                filter.min_spock_version,
                filter.tags,
                filter.require_wasi,
                available.join(", ")
            ));
        }

        // Prefer peers with the most free slots (and deterministic tie-break by node_id).
        matched.sort_by(|a, b| {
            b.free_slots()
                .cmp(&a.free_slots())
                .then_with(|| b.telemetry.slots.cmp(&a.telemetry.slots))
                .then_with(|| a.node_id.cmp(&b.node_id))
        });
        Ok(matched)
    }

    fn sync_artifacts_to_peer(
        &self,
        peer: &PeerRecord,
        files: &[ArtifactRef],
    ) -> Result<(), String> {
        if peer.node_id == self.opts.node_id || files.is_empty() {
            return Ok(());
        }
        let hashes: Vec<String> =
            files.iter().map(|f| f.hash.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        let base = peer.url.trim_end_matches('/');
        let agent = self.http_agent(Duration::from_secs(60));
        let mut check_resp = agent
            .post(&format!("{base}/v1/artifacts/check"))
            .header("Authorization", &format!("Bearer {}", self.opts.token))
            .send_json(json!({ "hashes": hashes }))
            .map_err(|e| format!("peer {} artifact check failed: {e}", peer.node_id))?;
        let status = check_resp.status().as_u16();
        let body =
            check_resp.body_mut().read_to_string().map_err(|e| format!("read check body: {e}"))?;
        if !(200..300).contains(&status) {
            return Err(format!("peer {} artifact check HTTP {status}: {body}", peer.node_id));
        }
        let parsed: Value = serde_json::from_str(&body).map_err(|e| format!("check json: {e}"))?;
        let missing: Vec<String> = parsed["missing"]
            .as_array()
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();

        for hash in missing {
            let local_path = self.cas_path(&hash)?;
            let bytes =
                fs::read(&local_path).map_err(|e| format!("missing local CAS blob {hash}: {e}"))?;
            let mut put_resp = agent
                .put(&format!("{base}/cas/{hash}"))
                .header("Authorization", &format!("Bearer {}", self.opts.token))
                .header("Content-Type", "application/octet-stream")
                .send(&bytes[..])
                .map_err(|e| format!("peer {} CAS push {hash} failed: {e}", peer.node_id))?;
            let st = put_resp.status().as_u16();
            if !(200..300).contains(&st) {
                let err_body = put_resp.body_mut().read_to_string().unwrap_or_default();
                return Err(format!("peer {} CAS push {hash} HTTP {st}: {err_body}", peer.node_id));
            }
        }
        Ok(())
    }
}

/// Running handle for a background P2P mesh server (useful for `spockd` and tests).
pub struct MeshHandle {
    state: Arc<MeshState>,
    local_addr: SocketAddr,
    advertise_url: String,
    threads: Vec<thread::JoinHandle<()>>,
}

impl MeshHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn advertise_url(&self) -> &str {
        &self.advertise_url
    }

    pub fn node_id(&self) -> &str {
        &self.state.opts.node_id
    }

    pub fn token(&self) -> &str {
        &self.state.opts.token
    }

    pub fn peers(&self) -> Vec<PeerRecord> {
        self.state.table.read().unwrap().snapshot()
    }

    pub fn join_peer(&self, peer_url: &str) -> Result<Vec<PeerRecord>, String> {
        let _ = self.state.gossip_with_url(peer_url)?;
        Ok(self.peers())
    }

    pub fn shutdown(mut self) {
        self.state.shutdown.store(true, Ordering::SeqCst);
        // Unblock accept loop.
        let _ = TcpStream::connect(self.local_addr);
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for MeshHandle {
    fn drop(&mut self) {
        self.state.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.local_addr);
    }
}

/// Spawn a non-blocking P2P `spockd` mesh server + background SWIM-lite gossip loop.
pub fn spawn_mesh_server(opts: MeshOptions) -> Result<MeshHandle, String> {
    fs::create_dir_all(&opts.cas_dir)
        .map_err(|e| format!("failed to create CAS dir {}: {e}", opts.cas_dir.display()))?;
    fs::create_dir_all(&opts.state_dir)
        .map_err(|e| format!("failed to create state dir {}: {e}", opts.state_dir.display()))?;

    let listener = TcpListener::bind(&opts.listen_addr)
        .map_err(|e| format!("failed to bind mesh server on {}: {e}", opts.listen_addr))?;
    listener.set_nonblocking(false).map_err(|e| format!("set_nonblocking: {e}"))?;
    let local_addr = listener.local_addr().map_err(|e| format!("local_addr: {e}"))?;

    let advertise_url = match &opts.advertise_url {
        Some(u) if !u.trim().is_empty() => u.trim_end_matches('/').to_owned(),
        _ => {
            if local_addr.ip().is_loopback() {
                format!("http://127.0.0.1:{}", local_addr.port())
            } else if let Some(ip) = detect_routable_ip() {
                format!("http://{ip}:{}", local_addr.port())
            } else {
                let host = detect_hostname();
                let fqdn = if host.contains('.') { host } else { format!("{host}.local") };
                format!("http://{fqdn}:{}", local_addr.port())
            }
        }
    };

    let capabilities =
        opts.capabilities_override.clone().unwrap_or_else(|| detect_capabilities(&opts.tags));
    let now = now_ms();
    let self_record = PeerRecord {
        node_id: opts.node_id.clone(),
        url: advertise_url.clone(),
        incarnation: 1,
        status: PeerStatus::Alive,
        drained: false,
        capabilities,
        telemetry: NodeTelemetry { slots: opts.slots, active_jobs: 0, updated_at_ms: now },
        last_seen_ms: now,
    };

    let peers_file = opts.state_dir.join("peers.json");
    let table = GossipTable::new(self_record, peers_file);

    let initial_peers = opts.initial_peers.clone();
    let state = Arc::new(MeshState {
        opts,
        advertise_url: advertise_url.clone(),
        table: RwLock::new(table),
        active_jobs: AtomicU32::new(0),
        active_shards: Mutex::new(HashMap::new()),
        jobs: RwLock::new(VecDeque::new()),
        job_cancels: Mutex::new(HashMap::new()),
        active_conns: AtomicU32::new(0),
        job_seq: AtomicU64::new(1),
        shutdown: AtomicBool::new(false),
    });

    // Best-effort immediate join with any seed peers provided on startup.
    for seed in &initial_peers {
        let _ = state.gossip_with_url(seed);
    }

    // Background SWIM-lite anti-entropy gossip loop.
    let gossip_state = Arc::clone(&state);
    let gossip_thread = thread::spawn(move || run_gossip_loop(gossip_state));

    // HTTP accept loop.
    let accept_state = Arc::clone(&state);
    let accept_thread = thread::spawn(move || {
        for stream in listener.incoming() {
            if accept_state.shutdown.load(Ordering::SeqCst) {
                break;
            }
            let Ok(stream) = stream else { continue };
            let cur = accept_state.active_conns.fetch_add(1, Ordering::SeqCst);
            if cur >= MAX_HTTP_CONNS {
                accept_state.active_conns.fetch_sub(1, Ordering::SeqCst);
                let _ = write_http_json(
                    stream,
                    503,
                    &json!({ "error": "too many concurrent mesh connections" }),
                );
                continue;
            }
            let st = Arc::clone(&accept_state);
            thread::spawn(move || {
                let _ = handle_connection(stream, &st);
                st.active_conns.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });

    Ok(MeshHandle { state, local_addr, advertise_url, threads: vec![accept_thread, gossip_thread] })
}

fn run_gossip_loop(state: Arc<MeshState>) {
    let tick = state.opts.gossip_interval.max(Duration::from_millis(50));
    let suspect_ms = state.opts.suspect_after.as_millis() as u64;
    let dead_ms = state.opts.dead_after.as_millis() as u64;

    while !state.shutdown.load(Ordering::SeqCst) {
        // Sleep in small increments so shutdown is responsive.
        let deadline = Instant::now() + tick;
        while Instant::now() < deadline && !state.shutdown.load(Ordering::SeqCst) {
            thread::sleep(
                Duration::from_millis(25).min(deadline.saturating_duration_since(Instant::now())),
            );
        }
        if state.shutdown.load(Ordering::SeqCst) {
            break;
        }

        let targets = {
            let mut tbl = state.table.write().unwrap();
            tbl.update_self_telemetry(state.active_jobs.load(Ordering::SeqCst), None);
            let expired = tbl.expire_stale(now_ms(), suspect_ms, dead_ms);
            if expired {
                tbl.persist();
            }
            tbl.pick_gossip_targets(2)
        };

        for target in targets {
            if state.shutdown.load(Ordering::SeqCst) {
                break;
            }
            if state.gossip_with_url(&target.url).is_err() {
                let mut tbl = state.table.write().unwrap();
                if tbl.mark_probe_failure(&target.node_id, now_ms(), dead_ms) {
                    tbl.persist();
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Wire Request/Response Schemas
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArtifactRef {
    path: String,
    hash: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    extract: bool,
}

#[derive(Debug, Clone, Default)]
struct PlacementFilter {
    node: Option<String>,
    min_spock_version: Option<String>,
    tags: Vec<String>,
    require_wasi: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CloudTestRequest {
    files: Vec<ArtifactRef>,
    spec: String,
    #[serde(default)]
    test_name: Option<String>,
    #[serde(default)]
    seed_start: Option<u64>,
    #[serde(default)]
    seed_end: Option<u64>,
    #[serde(default)]
    seeds: Option<u64>,
    #[serde(default)]
    seed: Option<u64>,
    #[serde(default)]
    steps: Option<u64>,
    #[serde(default)]
    shards: Option<u32>,
    #[serde(default)]
    stop_on_fail: Option<bool>,
    #[serde(default)]
    root: Option<String>,
    #[serde(default)]
    single_seed: Option<bool>,
    #[serde(default)]
    entry_bins: Vec<String>,
    #[serde(default)]
    runtime_cmds: Vec<String>,
    #[serde(default)]
    shard_timeout_ms: Option<u64>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    min_spock_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExecShardRequest {
    shard_id: String,
    files: Vec<ArtifactRef>,
    spec: String,
    #[serde(default)]
    test_name: Option<String>,
    seed_start: u64,
    seed_end: u64,
    #[serde(default)]
    steps: Option<u64>,
    #[serde(default)]
    root: Option<String>,
    #[serde(default)]
    single_seed: bool,
    #[serde(default)]
    entry_bins: Vec<String>,
    #[serde(default)]
    shard_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ShardResponse {
    exit_code: i32,
    result: Option<Value>,
    stdout: String,
    stderr: String,
    elapsed_ms: u64,
    runner_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExecCmdRequest {
    command: String, // "check" | "prove"
    files: Vec<ArtifactRef>,
    #[serde(default)]
    spec: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    filter: Option<String>,
    #[serde(default)]
    root: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    min_spock_version: Option<String>,
}

// ---------------------------------------------------------------------------
// HTTP/1.1 Server & Request Routing
// ---------------------------------------------------------------------------

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn handle_connection(mut stream: TcpStream, state: &MeshState) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));

    let req = match read_http_request(&mut stream) {
        Ok(r) => r,
        Err((code, msg)) => {
            return write_http_json(stream, code, &json!({ "error": msg }));
        }
    };

    let path_only = req.path.split('?').next().unwrap_or(&req.path);

    // Unauthenticated health probe.
    if req.method == "GET" && path_only == "/health" {
        let tbl = state.table.read().unwrap();
        let peers = tbl.snapshot();
        let alive = peers.iter().filter(|p| p.status == PeerStatus::Alive).count();
        let me = tbl.self_record();
        return write_http_json(
            stream,
            200,
            &json!({
                "ok": true,
                "service": "spockd-mesh",
                "version": env!("CARGO_PKG_VERSION"),
                "protocol_version": MESH_PROTOCOL_VERSION,
                "node_id": me.node_id,
                "url": me.url,
                "spock_version": me.capabilities.spock_version,
                "spock_dst_wasm_version": me.capabilities.spock_dst_wasm_version,
                "peers_alive": alive,
                "peers_total": peers.len(),
                "slots": me.telemetry.slots,
                "active_jobs": state.active_jobs.load(Ordering::SeqCst),
            }),
        );
    }

    // Constant-time Bearer auth on every other endpoint.
    let provided = req
        .headers
        .get("authorization")
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .unwrap_or("");
    if !constant_time_eq(provided.as_bytes(), state.opts.token.as_bytes()) {
        return write_http_json(stream, 401, &json!({ "error": "unauthorized" }));
    }

    // Route dispatch.
    if req.method == "POST" && path_only == "/v1/mesh/gossip" {
        return route_gossip(stream, &req.body, state);
    }
    if req.method == "POST" && path_only == "/v1/mesh/join" {
        return route_join(stream, &req.body, state);
    }
    if req.method == "GET" && path_only == "/v1/nodes" {
        let tbl = state.table.read().unwrap();
        return write_http_json(
            stream,
            200,
            &json!({
                "ok": true,
                "self_node_id": state.opts.node_id,
                "nodes": tbl.snapshot(),
            }),
        );
    }
    if req.method == "POST" && path_only.starts_with("/v1/nodes/") {
        return route_node_drain(stream, path_only, state);
    }
    if req.method == "GET" && path_only == "/v1/config" {
        let tbl = state.table.read().unwrap();
        let peers = tbl.snapshot();
        let total_slots: u32 =
            peers.iter().filter(|p| p.is_schedulable()).map(|p| p.telemetry.slots).sum();
        return write_http_json(
            stream,
            200,
            &json!({
                "mode": "p2p-mesh",
                "node_id": state.opts.node_id,
                "config": {
                    "maxInstances": total_slots,
                    "defaultShards": total_slots.clamp(1, 16),
                    "defaultInstanceType": "p2p-node",
                    "inactivityTimeoutMs": 0,
                    "updatedAt": now_ms(),
                },
                "nodes": peers,
            }),
        );
    }
    if req.method == "POST" && path_only == "/v1/artifacts/check" {
        return route_artifacts_check(stream, &req.body, state);
    }
    if req.method == "POST" && path_only == "/v1/artifacts" {
        return route_artifacts_upload(stream, &req, state);
    }
    if let Some(hash) =
        path_only.strip_prefix("/cas/").or_else(|| path_only.strip_prefix("/v1/artifacts/"))
    {
        return route_cas_blob(stream, &req.method, hash, &req.body, state);
    }
    if req.method == "POST" && path_only == "/v1/internal/exec-shard" {
        return route_internal_exec_shard(stream, &req.body, state);
    }
    if req.method == "POST" && path_only == "/v1/internal/cancel-shard" {
        return route_internal_cancel_shard(stream, &req.body, state);
    }
    if req.method == "POST" && path_only == "/v1/internal/exec-cmd" {
        return route_internal_exec_cmd(stream, &req.body, state);
    }
    if req.method == "POST" && path_only == "/v1/test" {
        return route_distributed_test(stream, &req.body, state);
    }
    if req.method == "POST" && (path_only == "/v1/check" || path_only == "/v1/prove") {
        let cmd = if path_only == "/v1/prove" { "prove" } else { "check" };
        return route_distributed_cmd(stream, cmd, &req.body, state);
    }
    if req.method == "GET" && path_only == "/v1/jobs" {
        let running_only = req.path.contains("status=running");
        let jobs = state.jobs.read().unwrap();
        let list: Vec<&MeshJobRecord> =
            jobs.iter().filter(|j| !running_only || j.status == "running").collect();
        return write_http_json(stream, 200, &json!({ "jobs": list }));
    }
    if req.method == "GET"
        && let Some(rest) = path_only.strip_prefix("/v1/jobs/")
        && let Some(job_id) = rest.strip_suffix("/logs")
    {
        let jobs = state.jobs.read().unwrap();
        return match jobs.iter().find(|j| j.id == job_id) {
            Some(j) => write_http_json(stream, 200, &json!({ "job_id": j.id, "logs": j.logs })),
            None => write_http_json(
                stream,
                404,
                &json!({ "error": format!("job '{job_id}' not found") }),
            ),
        };
    }
    if req.method == "POST"
        && let Some(rest) = path_only.strip_prefix("/v1/jobs/")
        && let Some(job_id) = rest.strip_suffix("/cancel")
    {
        return route_job_cancel(stream, job_id, state);
    }
    if path_only == "/v1/findings" || path_only.starts_with("/v1/findings/") {
        return route_local_findings(stream, &req.method, path_only, &req.body, state);
    }

    write_http_json(
        stream,
        404,
        &json!({ "error": format!("not found: {} {path_only}", req.method) }),
    )
}

fn route_gossip(stream: TcpStream, body: &[u8], state: &MeshState) -> io::Result<()> {
    let incoming: GossipExchange = match serde_json::from_slice(body) {
        Ok(g) => g,
        Err(e) => {
            return write_http_json(
                stream,
                400,
                &json!({ "error": format!("invalid gossip: {e}") }),
            );
        }
    };
    let now = now_ms();
    let reply = {
        let mut tbl = state.table.write().unwrap();
        tbl.update_self_telemetry(state.active_jobs.load(Ordering::SeqCst), None);
        let c1 = tbl.mark_direct_contact(&incoming.sender, now);
        let c2 = tbl.merge(&incoming.peers, now);
        if c1 || c2 {
            tbl.persist();
        }
        GossipExchange {
            protocol_version: MESH_PROTOCOL_VERSION,
            sender: tbl.self_record(),
            peers: tbl.snapshot(),
        }
    };
    write_http_json(stream, 200, &serde_json::to_value(reply).unwrap())
}

fn route_join(stream: TcpStream, body: &[u8], state: &MeshState) -> io::Result<()> {
    let val: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            return write_http_json(stream, 400, &json!({ "error": format!("invalid JSON: {e}") }));
        }
    };
    let Some(url) = val["url"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return write_http_json(stream, 400, &json!({ "error": "missing 'url'" }));
    };
    match state.gossip_with_url(url) {
        Ok(_) => {
            let peers = state.table.read().unwrap().snapshot();
            write_http_json(stream, 200, &json!({ "ok": true, "peers": peers }))
        }
        Err(e) => write_http_json(stream, 502, &json!({ "error": e })),
    }
}

fn route_node_drain(stream: TcpStream, path: &str, state: &MeshState) -> io::Result<()> {
    let rest = path.strip_prefix("/v1/nodes/").unwrap_or("");
    let (node_id, drain) = if let Some(id) = rest.strip_suffix("/drain") {
        (id, true)
    } else if let Some(id) = rest.strip_suffix("/undrain") {
        (id, false)
    } else {
        return write_http_json(stream, 404, &json!({ "error": "unknown node action" }));
    };

    if node_id == state.opts.node_id {
        let updated = {
            let mut tbl = state.table.write().unwrap();
            tbl.update_self_telemetry(state.active_jobs.load(Ordering::SeqCst), Some(drain));
            tbl.persist();
            tbl.self_record()
        };
        return write_http_json(stream, 200, &json!({ "ok": true, "node": updated }));
    }

    let peer = state.table.read().unwrap().get_peer(node_id);
    let Some(peer) = peer else {
        return write_http_json(
            stream,
            404,
            &json!({ "error": format!("unknown node '{node_id}'") }),
        );
    };
    let action = if drain { "drain" } else { "undrain" };
    let agent = state.http_agent(Duration::from_secs(5));
    let url = format!("{}/v1/nodes/{node_id}/{action}", peer.url.trim_end_matches('/'));
    match agent
        .post(&url)
        .header("Authorization", &format!("Bearer {}", state.opts.token))
        .send_empty()
    {
        Ok(mut resp) => {
            let status = resp.status().as_u16();
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            if (200..300).contains(&status) {
                let _ = state.gossip_with_url(&peer.url);
                let val: Value =
                    serde_json::from_str(&text).unwrap_or_else(|_| json!({ "ok": true }));
                write_http_json(stream, 200, &val)
            } else {
                write_http_json(stream, status, &json!({ "error": text }))
            }
        }
        Err(e) => {
            write_http_json(stream, 502, &json!({ "error": format!("forward drain failed: {e}") }))
        }
    }
}

fn route_artifacts_check(stream: TcpStream, body: &[u8], state: &MeshState) -> io::Result<()> {
    let val: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            return write_http_json(stream, 400, &json!({ "error": format!("invalid JSON: {e}") }));
        }
    };
    let hashes: Vec<String> = val["hashes"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let mut present = Vec::new();
    let mut missing = Vec::new();
    for h in hashes {
        if let Ok(p) = state.cas_path(&h)
            && p.is_file()
        {
            present.push(h);
        } else {
            missing.push(h);
        }
    }
    write_http_json(stream, 200, &json!({ "present": present, "missing": missing }))
}

fn route_artifacts_upload(
    stream: TcpStream,
    req: &HttpRequest,
    state: &MeshState,
) -> io::Result<()> {
    let expected = req.headers.get("x-spock-sha256").map(String::as_str);
    match state.put_cas_bytes(expected, &req.body) {
        Ok(hash) => write_http_json(
            stream,
            200,
            &json!({ "hash": hash, "bytes": req.body.len(), "storage": "cas" }),
        ),
        Err(e) => write_http_json(stream, 400, &json!({ "error": e })),
    }
}

fn route_cas_blob(
    stream: TcpStream,
    method: &str,
    hash: &str,
    body: &[u8],
    state: &MeshState,
) -> io::Result<()> {
    let path = match state.cas_path(hash) {
        Ok(p) => p,
        Err(e) => return write_http_json(stream, 400, &json!({ "error": e })),
    };
    match method {
        "HEAD" => {
            if let Ok(meta) = fs::metadata(&path) {
                write_http_raw(stream, 200, "application/octet-stream", &[], Some(meta.len()))
            } else {
                write_http_raw(stream, 404, "application/octet-stream", &[], Some(0))
            }
        }
        "GET" => match fs::read(&path) {
            Ok(bytes) => write_http_raw(stream, 200, "application/octet-stream", &bytes, None),
            Err(_) => write_http_json(stream, 404, &json!({ "error": "artifact not found" })),
        },
        "PUT" => match state.put_cas_bytes(Some(hash), body) {
            Ok(h) => write_http_json(stream, 200, &json!({ "hash": h, "bytes": body.len() })),
            Err(e) => write_http_json(stream, 400, &json!({ "error": e })),
        },
        _ => write_http_json(stream, 405, &json!({ "error": "method not allowed" })),
    }
}

// ---------------------------------------------------------------------------
// Local Peer Execution & Cancellation
// ---------------------------------------------------------------------------

fn route_internal_exec_shard(stream: TcpStream, body: &[u8], state: &MeshState) -> io::Result<()> {
    let req: ExecShardRequest = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => {
            return write_http_json(
                stream,
                400,
                &json!({ "error": format!("invalid shard req: {e}") }),
            );
        }
    };
    match execute_shard_locally(state, &req) {
        Ok(res) => write_http_json(stream, 200, &serde_json::to_value(res).unwrap()),
        Err(e) => write_http_json(stream, 400, &json!({ "error": e })),
    }
}

fn route_internal_cancel_shard(
    stream: TcpStream,
    body: &[u8],
    state: &MeshState,
) -> io::Result<()> {
    let val: Value = serde_json::from_slice(body).unwrap_or_default();
    let shard_id = val["shard_id"].as_str().unwrap_or("");
    let killed = cancel_local_shard(state, shard_id);
    write_http_json(stream, 200, &json!({ "ok": true, "cancelled": killed }))
}

fn route_internal_exec_cmd(stream: TcpStream, body: &[u8], state: &MeshState) -> io::Result<()> {
    let req: ExecCmdRequest = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => {
            return write_http_json(
                stream,
                400,
                &json!({ "error": format!("invalid cmd req: {e}") }),
            );
        }
    };
    match execute_cmd_locally(state, &req) {
        Ok(val) => write_http_json(stream, 200, &val),
        Err(e) => write_http_json(stream, 400, &json!({ "error": e })),
    }
}

struct ActiveJobGuard<'a> {
    state: &'a MeshState,
}

impl<'a> ActiveJobGuard<'a> {
    fn enter(state: &'a MeshState) -> Self {
        let cur = state.active_jobs.fetch_add(1, Ordering::SeqCst) + 1;
        state.table.write().unwrap().update_self_telemetry(cur, None);
        Self { state }
    }
}

impl Drop for ActiveJobGuard<'_> {
    fn drop(&mut self) {
        let cur = self.state.active_jobs.fetch_sub(1, Ordering::SeqCst).saturating_sub(1);
        self.state.table.write().unwrap().update_self_telemetry(cur, None);
    }
}

fn execute_shard_locally(
    state: &MeshState,
    req: &ExecShardRequest,
) -> Result<ShardResponse, String> {
    let _guard = ActiveJobGuard::enter(state);
    let started = Instant::now();
    let work = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    materialize_files(state, work.path(), &req.files, &req.entry_bins)?;

    let spec_path = safe_join(work.path(), &req.spec)?;
    let mut args = vec![
        "test".to_owned(),
        spec_path.to_string_lossy().into_owned(),
        "--local".to_owned(),
        "--json".to_owned(),
    ];
    if let Some(ref name) = req.test_name
        && !name.is_empty()
    {
        args.push("--filter".to_owned());
        args.push(name.clone());
    }
    if req.single_seed && req.seed_end == req.seed_start + 1 {
        args.push("--seed".to_owned());
        args.push(req.seed_start.to_string());
    } else {
        args.push("--seed-start".to_owned());
        args.push(req.seed_start.to_string());
        args.push("--seeds".to_owned());
        args.push(req.seed_end.saturating_sub(req.seed_start).max(1).to_string());
    }
    if let Some(steps) = req.steps {
        args.push("--steps".to_owned());
        args.push(steps.to_string());
    }
    if let Some(ref root) = req.root {
        let r = safe_join(work.path(), root)?;
        args.push("--root".to_owned());
        args.push(r.to_string_lossy().into_owned());
    }
    for eb in &req.entry_bins {
        if let Some((name, rel)) = eb.split_once('=') {
            let _ = safe_join(work.path(), rel)?;
            args.push("--entry-bin".to_owned());
            args.push(format!("{name}={rel}"));
        }
    }

    let timeout = Duration::from_millis(req.shard_timeout_ms.unwrap_or(DEFAULT_SHARD_TIMEOUT_MS));
    let (exit_code, stdout, stderr) =
        run_spock_subprocess(state, Some(&req.shard_id), work.path(), &args, timeout)?;
    let parsed: Option<Value> = serde_json::from_str::<Value>(stdout.trim()).ok().and_then(|v| {
        if let Some(arr) = v.as_array() {
            if let Some(ref want) = req.test_name {
                arr.iter()
                    .find(|item| item.get("name").and_then(Value::as_str) == Some(want.as_str()))
                    .or_else(|| arr.first())
                    .cloned()
            } else {
                arr.first().cloned()
            }
        } else {
            Some(v)
        }
    });

    Ok(ShardResponse {
        exit_code,
        result: parsed,
        stdout,
        stderr,
        elapsed_ms: started.elapsed().as_millis() as u64,
        runner_id: state.opts.node_id.clone(),
    })
}

fn execute_cmd_locally(state: &MeshState, req: &ExecCmdRequest) -> Result<Value, String> {
    if req.command != "check" && req.command != "prove" {
        return Err(format!("unsupported command '{}'", req.command));
    }
    let _guard = ActiveJobGuard::enter(state);
    let started = Instant::now();
    let work = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    materialize_files(state, work.path(), &req.files, &[])?;

    let mut args = vec![req.command.clone(), "--local".to_owned()];
    if !req.paths.is_empty() {
        for p in &req.paths {
            let abs = safe_join(work.path(), p)?;
            args.push(abs.to_string_lossy().into_owned());
        }
    } else if !req.spec.is_empty() {
        let spec_path = safe_join(work.path(), &req.spec)?;
        args.push(spec_path.to_string_lossy().into_owned());
    }
    if let Some(ref model) = req.model {
        args.push("--model".to_owned());
        args.push(model.clone());
    }
    if let Some(ref filter) = req.filter {
        args.push("--filter".to_owned());
        args.push(filter.clone());
    }
    if let Some(ref root) = req.root {
        let r = safe_join(work.path(), root)?;
        args.push("--root".to_owned());
        args.push(r.to_string_lossy().into_owned());
    }
    args.extend(req.args.iter().cloned());

    let (exit_code, stdout, stderr) = run_spock_subprocess(
        state,
        None,
        work.path(),
        &args,
        Duration::from_millis(DEFAULT_SHARD_TIMEOUT_MS),
    )?;

    Ok(json!({
        "exit_code": exit_code,
        "stdout": stdout,
        "stderr": stderr,
        "elapsed_ms": started.elapsed().as_millis() as u64,
        "runner_id": state.opts.node_id,
    }))
}

fn run_spock_subprocess(
    state: &MeshState,
    shard_id: Option<&str>,
    cwd: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    let mem_budget = spock_engine::memory::Budget::from_max(state.opts.max_memory_bytes);
    if mem_budget.check_host_available().is_err() {
        return Ok((150, String::new(), spock_engine::memory::OUT_OF_MEMORY.to_owned()));
    }
    let mut cmd = Command::new(&state.opts.spock_bin);
    cmd.args(args)
        .env("PATH", enriched_tool_path())
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(max_mem) = mem_budget.max_bytes {
        cmd.env("SPOCK_MAX_MEMORY", max_mem.to_string());
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Put child in its own process group so cancel/timeout kills all grandchildren cleanly.
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", state.opts.spock_bin.display()))?;
    let pid = child.id() as i32;
    if let Some(id) = shard_id {
        state.active_shards.lock().unwrap().insert(id.to_owned(), pid);
    }

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_string(&mut buf);
        }
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_string(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let mut oom_killed = false;
    let mut poll_ticks: u32 = 0;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_process_group(pid);
                    let _ = child.wait();
                    break None;
                }
                poll_ticks = poll_ticks.wrapping_add(1);
                if poll_ticks.is_multiple_of(10) && mem_budget.check_host_available().is_err() {
                    oom_killed = true;
                    kill_process_group(pid);
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break None,
        }
    };

    if let Some(id) = shard_id {
        state.active_shards.lock().unwrap().remove(id);
    }

    let stdout = out_handle.join().unwrap_or_default();
    let mut stderr = err_handle.join().unwrap_or_default();
    let exit_code = match status {
        Some(st) => st.code().unwrap_or(1),
        None if oom_killed => {
            if !stderr.ends_with('\n') && !stderr.is_empty() {
                stderr.push('\n');
            }
            stderr.push_str(spock_engine::memory::OUT_OF_MEMORY);
            150
        }
        None => {
            if !stderr.ends_with('\n') && !stderr.is_empty() {
                stderr.push('\n');
            }
            stderr.push_str("shard timed out");
            124
        }
    };
    Ok((exit_code, stdout, stderr))
}

fn cancel_local_shard(state: &MeshState, shard_id: &str) -> bool {
    let pid = state.active_shards.lock().unwrap().get(shard_id).copied();
    if let Some(pid) = pid {
        kill_process_group(pid);
        true
    } else {
        false
    }
}

fn kill_process_group(pid: i32) {
    #[cfg(unix)]
    unsafe {
        if pid > 0 {
            libc::kill(-pid, libc::SIGTERM);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(KILL_GRACE_MS));
                libc::kill(-pid, libc::SIGKILL);
            });
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

// ---------------------------------------------------------------------------
// Caller-Coordinated Distributed Scheduling (Zero SPOF + Failover)
// ---------------------------------------------------------------------------

fn route_distributed_test(stream: TcpStream, body: &[u8], state: &MeshState) -> io::Result<()> {
    let req: CloudTestRequest = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => {
            return write_http_json(
                stream,
                400,
                &json!({ "error": format!("invalid test req: {e}") }),
            );
        }
    };
    if !req.runtime_cmds.is_empty() {
        return write_http_json(
            stream,
            400,
            &json!({ "error": "runtime_cmds is disabled for security" }),
        );
    }

    let require_wasi =
        req.files.iter().any(|f| f.kind.as_deref() == Some("wasm") || f.path.ends_with(".wasm"));
    let filter = PlacementFilter {
        node: req.node.clone(),
        min_spock_version: req.min_spock_version.clone(),
        tags: req.tags.clone(),
        require_wasi,
    };
    let peers = match state.select_peers(&filter) {
        Ok(p) => p,
        Err(e) => return write_http_json(stream, 503, &json!({ "error": e })),
    };

    let seed_start = req.seed_start.or(req.seed).unwrap_or(0);
    let total_seeds = if req.single_seed.unwrap_or(false) {
        1
    } else if let Some(end) = req.seed_end {
        end.saturating_sub(seed_start).clamp(1, 1_000_000)
    } else {
        req.seeds.unwrap_or(100).clamp(1, 1_000_000)
    };
    let total_slots: u32 = peers.iter().map(|p| p.telemetry.slots).sum();
    let shards_req = req.shards.unwrap_or(total_slots.clamp(1, 16)).clamp(1, 64);
    let ranges = partition_seeds(seed_start, total_seeds, shards_req);
    let stop_on_fail = req.stop_on_fail.unwrap_or(true);
    let started = Instant::now();
    let (job_id, stop_flag) =
        state.create_job("test", req.spec.clone(), req.test_name.clone(), ranges.len() as u64);
    let active_remote: Arc<Mutex<Vec<(PeerRecord, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let completed: Arc<Mutex<Vec<ShardResponse>>> = Arc::new(Mutex::new(Vec::new()));
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    // Pre-assign shards round-robin across eligible peers (already sorted by free slots).
    thread::scope(|s| {
        for (idx, (s_start, s_end)) in ranges.iter().copied().enumerate() {
            let shard_id = format!("{job_id}-s{idx}");
            let job_id_ref = job_id.as_str();
            let peers_ref = &peers;
            let req_ref = &req;
            let stop_flag = Arc::clone(&stop_flag);
            let active_remote = Arc::clone(&active_remote);
            let completed = Arc::clone(&completed);
            let errors = Arc::clone(&errors);
            let single_seed = req.single_seed.unwrap_or(false) && ranges.len() == 1;

            s.spawn(move || {
                if stop_flag.load(Ordering::SeqCst) {
                    return;
                }
                // Try primary assigned peer, then fail over across other eligible peers if transport fails!
                let mut last_err = String::new();
                for attempt in 0..peers_ref.len() {
                    if stop_flag.load(Ordering::SeqCst) {
                        return;
                    }
                    let peer = &peers_ref[(idx + attempt) % peers_ref.len()];
                    let shard_req = ExecShardRequest {
                        shard_id: shard_id.clone(),
                        files: req_ref.files.clone(),
                        spec: req_ref.spec.clone(),
                        test_name: req_ref.test_name.clone(),
                        seed_start: s_start,
                        seed_end: s_end,
                        steps: req_ref.steps,
                        root: req_ref.root.clone(),
                        single_seed,
                        entry_bins: req_ref.entry_bins.clone(),
                        shard_timeout_ms: req_ref.shard_timeout_ms,
                    };

                    let res = if peer.node_id == state.opts.node_id {
                        execute_shard_locally(state, &shard_req)
                    } else {
                        if let Err(e) = state.sync_artifacts_to_peer(peer, &req_ref.files) {
                            Err(e)
                        } else {
                            active_remote.lock().unwrap().push((peer.clone(), shard_id.clone()));
                            let timeout = Duration::from_millis(
                                req_ref.shard_timeout_ms.unwrap_or(DEFAULT_SHARD_TIMEOUT_MS)
                                    + 10_000,
                            );
                            let agent = state.http_agent(timeout);
                            let url = format!(
                                "{}/v1/internal/exec-shard",
                                peer.url.trim_end_matches('/')
                            );
                            let rpc = agent
                                .post(&url)
                                .header("Authorization", &format!("Bearer {}", state.opts.token))
                                .send_json(&shard_req);
                            match rpc {
                                Ok(mut resp) => {
                                    let st = resp.status().as_u16();
                                    let text = resp.body_mut().read_to_string().unwrap_or_default();
                                    if (200..300).contains(&st) {
                                        serde_json::from_str::<ShardResponse>(&text)
                                            .map_err(|e| format!("bad shard JSON: {e}"))
                                    } else {
                                        Err(format!("peer {} HTTP {st}: {text}", peer.node_id))
                                    }
                                }
                                Err(e) => {
                                    // Mark unreachable peer Suspect in gossip table immediately.
                                    let dead_ms = state.opts.dead_after.as_millis() as u64;
                                    let mut tbl = state.table.write().unwrap();
                                    if tbl.mark_probe_failure(&peer.node_id, now_ms(), dead_ms) {
                                        tbl.persist();
                                    }
                                    Err(format!("peer {} unreachable: {e}", peer.node_id))
                                }
                            }
                        }
                    };

                    match res {
                        Ok(shard_res) => {
                            let failed = shard_res.exit_code != 0
                                || shard_res
                                    .result
                                    .as_ref()
                                    .and_then(|r| r.get("passed").and_then(Value::as_bool))
                                    .is_some_and(|ok| !ok);
                            state.increment_job_shards(job_id_ref);
                            state.append_job_log(
                                job_id_ref,
                                if failed { "error" } else { "info" },
                                &shard_res.runner_id,
                                format!(
                                    "shard {idx} seeds [{s_start}, {s_end}) exit={} ({}ms)",
                                    shard_res.exit_code, shard_res.elapsed_ms
                                ),
                            );
                            completed.lock().unwrap().push(shard_res);
                            if stop_on_fail && failed && !stop_flag.swap(true, Ordering::SeqCst) {
                                // Cancel all sibling remote & local shards immediately!
                                let targets = active_remote.lock().unwrap().clone();
                                for (p, sid) in targets {
                                    if sid != shard_id {
                                        let _ = state
                                            .http_agent(Duration::from_secs(2))
                                            .post(&format!(
                                                "{}/v1/internal/cancel-shard",
                                                p.url.trim_end_matches('/')
                                            ))
                                            .header(
                                                "Authorization",
                                                &format!("Bearer {}", state.opts.token),
                                            )
                                            .send_json(json!({ "shard_id": sid }));
                                    }
                                }
                                let local_ids: Vec<String> = state
                                    .active_shards
                                    .lock()
                                    .unwrap()
                                    .keys()
                                    .filter(|k| *k != &shard_id)
                                    .cloned()
                                    .collect();
                                for sid in local_ids {
                                    cancel_local_shard(state, &sid);
                                }
                            }
                            return;
                        }
                        Err(e) => {
                            last_err = e;
                        }
                    }
                }
                if !stop_flag.load(Ordering::SeqCst) {
                    errors.lock().unwrap().push(last_err);
                }
            });
        }
    });

    let completed = completed.lock().unwrap().clone();
    let errors = errors.lock().unwrap().clone();
    let wall_ms = started.elapsed().as_millis() as u64;
    if completed.is_empty() {
        let msg = format!("all shards failed: {}", errors.join("; "));
        state.finish_job(&job_id, "error", wall_ms, &msg);
        return write_http_json(stream, 502, &json!({ "error": msg }));
    }

    let merged = aggregate_shard_results(&completed);
    let passed = merged["passed"].as_bool().unwrap_or(false);
    state.finish_job(
        &job_id,
        if passed { "passed" } else { "failed" },
        wall_ms,
        if passed { "all shards passed" } else { "counterexample found" },
    );
    let runner_ids: Vec<String> = completed
        .iter()
        .map(|s| s.runner_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    write_http_json(
        stream,
        200,
        &json!({
            "result": merged,
            "cloud": {
                "shards_requested": ranges.len(),
                "shards_completed": completed.len(),
                "stopped_early": stop_flag.load(Ordering::SeqCst),
                "wall_ms": started.elapsed().as_millis() as u64,
                "runner_ids": runner_ids,
            }
        }),
    )
}

fn route_distributed_cmd(
    stream: TcpStream,
    command: &str,
    body: &[u8],
    state: &MeshState,
) -> io::Result<()> {
    let mut req: ExecCmdRequest = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(_) => {
            // Also accept CloudCheckRequest / CloudProveRequest without `command` field.
            let val: Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => {
                    return write_http_json(
                        stream,
                        400,
                        &json!({ "error": format!("invalid JSON: {e}") }),
                    );
                }
            };
            ExecCmdRequest {
                command: command.to_owned(),
                files: serde_json::from_value(val["files"].clone()).unwrap_or_default(),
                spec: val["spec"].as_str().unwrap_or("").to_owned(),
                paths: serde_json::from_value(val["paths"].clone()).unwrap_or_default(),
                model: val["model"].as_str().map(str::to_owned),
                filter: val["filter"].as_str().map(str::to_owned),
                root: val["root"].as_str().map(str::to_owned),
                args: serde_json::from_value(val["args"].clone()).unwrap_or_default(),
                node: val["node"].as_str().map(str::to_owned),
                tags: serde_json::from_value(val["tags"].clone()).unwrap_or_default(),
                min_spock_version: val["min_spock_version"].as_str().map(str::to_owned),
            }
        }
    };
    req.command = command.to_owned();

    let filter = PlacementFilter {
        node: req.node.clone(),
        min_spock_version: req.min_spock_version.clone(),
        tags: req.tags.clone(),
        require_wasi: false,
    };
    let peers = match state.select_peers(&filter) {
        Ok(p) => p,
        Err(e) => return write_http_json(stream, 503, &json!({ "error": e })),
    };

    let spec_label =
        req.paths.first().cloned().filter(|s| !s.is_empty()).unwrap_or_else(|| req.spec.clone());
    let started = Instant::now();
    let (job_id, _cancel) = state.create_job(command, spec_label, req.model.clone(), 1);

    let mut last_err = String::new();
    for peer in &peers {
        if peer.node_id == state.opts.node_id {
            return match execute_cmd_locally(state, &req) {
                Ok(val) => {
                    state.increment_job_shards(&job_id);
                    let ok = val["exit_code"].as_i64() == Some(0);
                    state.finish_job(
                        &job_id,
                        if ok { "passed" } else { "failed" },
                        started.elapsed().as_millis() as u64,
                        &format!("ran on {} (exit {})", peer.node_id, val["exit_code"]),
                    );
                    write_http_json(stream, 200, &val)
                }
                Err(e) => {
                    state.finish_job(&job_id, "error", started.elapsed().as_millis() as u64, &e);
                    write_http_json(stream, 400, &json!({ "error": e }))
                }
            };
        }
        if let Err(e) = state.sync_artifacts_to_peer(peer, &req.files) {
            last_err = e;
            continue;
        }
        let agent = state.http_agent(Duration::from_millis(DEFAULT_SHARD_TIMEOUT_MS + 10_000));
        let url = format!("{}/v1/internal/exec-cmd", peer.url.trim_end_matches('/'));
        match agent
            .post(&url)
            .header("Authorization", &format!("Bearer {}", state.opts.token))
            .send_json(&req)
        {
            Ok(mut resp) => {
                let st = resp.status().as_u16();
                let text = resp.body_mut().read_to_string().unwrap_or_default();
                let val: Value =
                    serde_json::from_str(&text).unwrap_or_else(|_| json!({ "error": text }));
                state.increment_job_shards(&job_id);
                let ok = (200..300).contains(&st) && val["exit_code"].as_i64() == Some(0);
                state.finish_job(
                    &job_id,
                    if ok { "passed" } else { "failed" },
                    started.elapsed().as_millis() as u64,
                    &format!("ran on {} (HTTP {st}, exit {})", peer.node_id, val["exit_code"]),
                );
                return write_http_json(stream, st, &val);
            }
            Err(e) => {
                let dead_ms = state.opts.dead_after.as_millis() as u64;
                let mut tbl = state.table.write().unwrap();
                if tbl.mark_probe_failure(&peer.node_id, now_ms(), dead_ms) {
                    tbl.persist();
                }
                last_err = format!("peer {} failed: {e}", peer.node_id);
            }
        }
    }
    state.finish_job(&job_id, "error", started.elapsed().as_millis() as u64, &last_err);
    write_http_json(stream, 502, &json!({ "error": last_err }))
}

fn route_job_cancel(stream: TcpStream, job_id: &str, state: &MeshState) -> io::Result<()> {
    let flag = state.job_cancels.lock().unwrap().get(job_id).cloned();
    let mut cancelled = false;
    if let Some(f) = flag {
        f.store(true, Ordering::SeqCst);
        cancelled = true;
    }
    // Kill any local shards belonging to this job.
    let prefix = format!("{job_id}-s");
    let local_ids: Vec<String> = state
        .active_shards
        .lock()
        .unwrap()
        .keys()
        .filter(|k| k.starts_with(&prefix))
        .cloned()
        .collect();
    for sid in local_ids {
        cancel_local_shard(state, &sid);
    }
    let mut jobs = state.jobs.write().unwrap();
    match jobs.iter_mut().find(|j| j.id == job_id) {
        Some(j) => {
            if cancelled && j.status == "running" {
                j.status = "cancelled".to_owned();
                j.finished_at = Some(now_ms());
            }
            write_http_json(stream, 200, &json!({ "cancelled": cancelled, "job": j }))
        }
        None => {
            write_http_json(stream, 404, &json!({ "error": format!("job '{job_id}' not found") }))
        }
    }
}

fn route_local_findings(
    stream: TcpStream,
    method: &str,
    path_only: &str,
    body: &[u8],
    state: &MeshState,
) -> io::Result<()> {
    let file = state.opts.state_dir.join("findings.json");
    let mut items: Vec<Value> = fs::read_to_string(&file)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    if method == "GET" && path_only == "/v1/findings" {
        return write_http_json(stream, 200, &json!({ "findings": items }));
    }
    if method == "POST" && path_only == "/v1/findings" {
        let mut incoming: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(e) => {
                return write_http_json(
                    stream,
                    400,
                    &json!({ "error": format!("invalid JSON: {e}") }),
                );
            }
        };
        let id = format!("local-{}", now_ms());
        if let Some(obj) = incoming.as_object_mut() {
            obj.entry("id").or_insert_with(|| Value::String(id));
            obj.entry("status").or_insert_with(|| Value::String("pending_verify".to_owned()));
            obj.entry("createdAt").or_insert_with(|| json!(now_ms()));
        }
        items.insert(0, incoming.clone());
        if let Ok(raw) = serde_json::to_string_pretty(&items) {
            let _ = write_file_0600(&file, raw.as_bytes());
        }
        return write_http_json(stream, 201, &json!({ "finding": incoming }));
    }
    if let Some(id) = path_only.strip_prefix("/v1/findings/") {
        if method == "GET" {
            return match items.iter().find(|f| f["id"].as_str() == Some(id)) {
                Some(f) => write_http_json(stream, 200, &json!({ "finding": f })),
                None => write_http_json(
                    stream,
                    404,
                    &json!({ "error": format!("finding '{id}' not found") }),
                ),
            };
        }
        if method == "PATCH" {
            let patch: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
            if let Some(f) = items.iter_mut().find(|f| f["id"].as_str() == Some(id)) {
                if let Some(st) = patch["status"].as_str() {
                    f["status"] = Value::String(st.to_owned());
                }
                let updated = f.clone();
                if let Ok(raw) = serde_json::to_string_pretty(&items) {
                    let _ = write_file_0600(&file, raw.as_bytes());
                }
                return write_http_json(stream, 200, &json!({ "finding": updated }));
            }
            return write_http_json(
                stream,
                404,
                &json!({ "error": format!("finding '{id}' not found") }),
            );
        }
    }
    write_http_json(stream, 404, &json!({ "error": format!("not found: {method} {path_only}") }))
}

fn partition_seeds(seed_start: u64, total_seeds: u64, shards: u32) -> Vec<(u64, u64)> {
    let count = (shards as u64).min(total_seeds).max(1);
    let base = total_seeds / count;
    let rem = total_seeds % count;
    let mut out = Vec::with_capacity(count as usize);
    let mut cur = seed_start;
    for i in 0..count {
        let len = base + u64::from(i < rem);
        out.push((cur, cur + len));
        cur += len;
    }
    out
}

fn aggregate_shard_results(shards: &[ShardResponse]) -> Value {
    let parsed: Vec<&Value> = shards.iter().filter_map(|s| s.result.as_ref()).collect();
    if parsed.is_empty() {
        let first = &shards[0];
        return json!({
            "status": if first.exit_code == 0 { "pass" } else { "error" },
            "error": first.stderr,
        });
    }
    let mut seeds_run: u64 = 0;
    let mut total_steps: u64 = 0;
    let mut failing: Vec<(u64, &Value)> = Vec::new();
    let mut non_pass: Option<&Value> = None;

    for r in &parsed {
        seeds_run += r["seeds_run"].as_u64().unwrap_or(0);
        total_steps += r["total_steps"].as_u64().unwrap_or(0);
        let passed = r["passed"].as_bool().unwrap_or(true);
        if !passed {
            if let Some(fs) = r["failed_seed"].as_u64() {
                failing.push((fs, r));
            } else if non_pass.is_none() {
                non_pass = Some(r);
            }
        }
    }
    failing.sort_by_key(|(seed, _)| *seed);

    let mut base = if let Some((_, winner)) = failing.first() {
        (*winner).clone()
    } else if let Some(err) = non_pass {
        err.clone()
    } else {
        parsed[0].clone()
    };

    if let Some(obj) = base.as_object_mut() {
        obj.insert("seeds_run".to_owned(), json!(seeds_run));
        obj.insert("total_steps".to_owned(), json!(total_steps));
    }

    // Intersect coverage missing_actions / missing_fields across all shards that reported coverage.
    let covs: Vec<&Value> =
        parsed.iter().filter_map(|r| r.get("coverage").filter(|c| c.is_object())).collect();
    if !covs.is_empty() {
        let mut missing_actions: Option<BTreeSet<String>> = None;
        let mut missing_fields: Option<BTreeSet<String>> = None;
        for c in &covs {
            if let Some(arr) = c.get("missing_actions").and_then(Value::as_array) {
                let set: BTreeSet<String> =
                    arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
                missing_actions = Some(match missing_actions {
                    None => set,
                    Some(prev) => prev.intersection(&set).cloned().collect(),
                });
            }
            if let Some(arr) = c.get("missing_fields").and_then(Value::as_array) {
                let set: BTreeSet<String> =
                    arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
                missing_fields = Some(match missing_fields {
                    None => set,
                    Some(prev) => prev.intersection(&set).cloned().collect(),
                });
            }
        }
        if let Some(cov_obj) = base.get_mut("coverage").and_then(Value::as_object_mut) {
            if let Some(ma) = missing_actions {
                cov_obj.insert(
                    "missing_actions".to_owned(),
                    json!(ma.into_iter().collect::<Vec<_>>()),
                );
            }
            if let Some(mf) = missing_fields {
                cov_obj
                    .insert("missing_fields".to_owned(), json!(mf.into_iter().collect::<Vec<_>>()));
            }
        }
    }

    base
}

// ---------------------------------------------------------------------------
// Safe CAS Materialization & Hardened Ustar Tar Extraction
// ---------------------------------------------------------------------------

fn materialize_files(
    state: &MeshState,
    work_dir: &Path,
    files: &[ArtifactRef],
    entry_bins: &[String],
) -> Result<(), String> {
    for f in files {
        let blob = state.cas_path(&f.hash)?;
        if !blob.is_file() {
            return Err(format!("missing CAS artifact {} ({})", f.hash, f.path));
        }
        if f.extract {
            let tar_bytes = fs::read(&blob).map_err(|e| format!("read tar {}: {e}", f.path))?;
            let dest = safe_join(work_dir, &f.path)?;
            extract_tar_safe(&tar_bytes, &dest)?;
        } else {
            let dest = safe_join(work_dir, &f.path)?;
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
            }
            // Prefer hardlink from CAS for zero-copy speed; fall back to copy across filesystems.
            if fs::hard_link(&blob, &dest).is_err() {
                fs::copy(&blob, &dest).map_err(|e| format!("copy {}: {e}", f.path))?;
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for bin in entry_bins {
            let rel = bin.split_once('=').map(|(_, r)| r).unwrap_or(bin.as_str());
            let p = safe_join(work_dir, rel)?;
            if p.is_file() {
                let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o755));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = entry_bins;
    Ok(())
}

fn extract_tar_safe(buf: &[u8], dest_root: &Path) -> Result<(), String> {
    fs::create_dir_all(dest_root).map_err(|e| format!("mkdir tar dest: {e}"))?;
    let mut offset = 0usize;
    let mut extracted_bytes = 0usize;
    let mut extracted_files = 0usize;

    while offset + 512 <= buf.len() {
        let header = &buf[offset..offset + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let name = read_cstr(&header[0..100]);
        let prefix = read_cstr(&header[345..500]);
        let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let size_str = read_cstr(&header[124..136]);
        let size = usize::from_str_radix(size_str.trim(), 8)
            .map_err(|_| format!("invalid tar entry size for '{rel}'"))?;
        let typeflag = header[156];
        let data_start = offset + 512;
        let data_end = data_start
            .checked_add(size)
            .filter(|&end| end <= buf.len())
            .ok_or_else(|| format!("truncated tar entry '{rel}'"))?;
        let padded = size.div_ceil(512) * 512;
        offset = data_start + padded;

        match typeflag {
            b'2' | b'1' | b'3' | b'4' | b'6' => {
                return Err(format!("tar entry '{rel}' uses disallowed link/device typeflag"));
            }
            b'5' => {
                if !rel.is_empty() && rel != "." && rel != "./" {
                    let p = safe_join(dest_root, &rel)?;
                    fs::create_dir_all(&p).map_err(|e| format!("mkdir {rel}: {e}"))?;
                }
            }
            b'0' | 0 => {
                extracted_files += 1;
                if extracted_files > MAX_EXTRACTED_FILES {
                    return Err(format!("tar exceeds {MAX_EXTRACTED_FILES} files limit"));
                }
                extracted_bytes = extracted_bytes.saturating_add(size);
                if extracted_bytes > MAX_EXTRACTED_BYTES {
                    return Err("tar exceeds 256 MiB extraction limit".to_owned());
                }
                let p = safe_join(dest_root, &rel)?;
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent).map_err(|e| format!("mkdir parent {rel}: {e}"))?;
                }
                fs::write(&p, &buf[data_start..data_end])
                    .map_err(|e| format!("write tar file {rel}: {e}"))?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn read_cstr(slice: &[u8]) -> String {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_owned()
}

fn safe_join(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let cleaned = rel.trim();
    if cleaned.is_empty() {
        return Ok(root.to_path_buf());
    }
    let p = Path::new(cleaned);
    let mut out = root.to_path_buf();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("unsafe relative path '{rel}'"));
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Minimal Hardened HTTP/1.1 Parser & Response Writer
// ---------------------------------------------------------------------------

fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest, (u16, String)> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| (500, e.to_string()))?);
    let mut req_line = String::new();
    let n =
        reader.read_line(&mut req_line).map_err(|e| (400, format!("read request line: {e}")))?;
    if n == 0 {
        return Err((400, "empty request".to_owned()));
    }
    let mut parts = req_line.trim_end_matches(['\r', '\n']).split_whitespace();
    let method = parts.next().ok_or((400, "missing method".to_owned()))?.to_owned();
    let path = parts.next().ok_or((400, "missing path".to_owned()))?.to_owned();

    let mut headers = HashMap::new();
    let mut header_count = 0usize;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).map_err(|e| (400, format!("read header: {e}")))?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        header_count += 1;
        if header_count > 128 {
            return Err((431, "too many headers".to_owned()));
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    if headers.get("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let _ = stream.flush();
    }

    let content_len: usize =
        headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let max_allowed = if path.starts_with("/cas/") || path.starts_with("/v1/artifacts") {
        MAX_ARTIFACT_BYTES
    } else {
        MAX_JSON_BODY_BYTES
    };
    if content_len > max_allowed {
        return Err((413, format!("payload too large ({content_len} > {max_allowed})")));
    }

    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body).map_err(|e| (400, format!("read body: {e}")))?;
    }

    Ok(HttpRequest { method, path, headers, body })
}

fn write_http_json(stream: TcpStream, status: u16, value: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    write_http_raw(stream, status, "application/json", &body, None)
}

fn write_http_raw(
    mut stream: TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    explicit_len: Option<u64>,
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let len = explicit_len.unwrap_or(body.len() as u64);
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}

// ---------------------------------------------------------------------------
// Utility Helpers
// ---------------------------------------------------------------------------

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn is_hex_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn write_file_0600(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::write(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}
