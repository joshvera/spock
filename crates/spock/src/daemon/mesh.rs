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
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs as _},
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::daemon::write_secret_file_0600;

/// Default TCP port for the P2P `spockd` mesh server.
pub const DEFAULT_MESH_PORT: u16 = 7420;

fn lock_or_recover<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_or_recover<T>(l: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|e| e.into_inner())
}

fn write_or_recover<T>(l: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|e| e.into_inner())
}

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
    let path = mesh_config_path();
    let body =
        serde_json::to_string_pretty(cfg).map_err(|e| format!("serialize mesh.json: {e}"))?;
    write_secret_file_0600(&path, body.as_bytes())
        .map_err(|e| format!("write {}: {e}", path.display()))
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
    let normalized = validate_peer_url(peer_url)?;
    let path = default_mesh_state_dir().join("peers.json");
    let prev = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<PersistedPeers>(&s).ok());
    let incarnation = prev
        .as_ref()
        .map(|p| p.incarnation)
        .filter(|&i| i > 0 && i < MAX_GOSSIP_INCARNATION)
        .unwrap_or(1);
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
    let body = serde_json::to_string_pretty(&persisted)
        .map_err(|e| format!("serialize peers.json: {e}"))?;
    write_secret_file_0600(&path, body.as_bytes())
        .map_err(|e| format!("write {}: {e}", path.display()))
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
const MAX_HTTP_REQUEST_LINE_BYTES: usize = 8 * 1024; // 8 KiB
const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024; // 64 KiB
const MAX_HTTP_HEADERS: usize = 128;
const HTTP_HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_SUBPROCESS_OUTPUT_BYTES: usize = 16 * 1024 * 1024; // 16 MiB
const MAX_EXTRACTED_BYTES: usize = 256 * 1024 * 1024; // 256 MiB
const MAX_EXTRACTED_FILES: usize = 10_000;
const MAX_GOSSIP_PEERS: usize = 256;
const MAX_GOSSIP_INCARNATION: u64 = u64::MAX - 1;
const KILL_GRACE_MS: u64 = 2_000;
const DEFAULT_SHARD_TIMEOUT_MS: u64 = 15 * 60 * 1000;
const MAX_HTTP_CONNS: u32 = 128;

/// Validates a mesh `node_id` (non-empty, <= 64 chars, safe ASCII identifier, no traversal).
pub fn is_valid_node_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && !id.contains("..")
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_blocked_peer_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local() || v4.octets()[0] == 0,
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return false;
            }
            if v6.is_unspecified() {
                return true;
            }
            let segs = v6.segments();
            // Link-local fe80::/10
            if (segs[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            // IPv4-mapped ::ffff:a.b.c.d (block 169.254.0.0/16 and 0.0.0.0/8)
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_peer_ip(IpAddr::V4(v4));
            }
            // Deprecated IPv4-compatible ::a.b.c.d (:: and ::1 already handled above)
            if segs[..6] == [0, 0, 0, 0, 0, 0] {
                return true;
            }
            // Well-known NAT64 prefix 64:ff9b::/96
            if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2..6] == [0, 0, 0, 0] {
                return true;
            }
            // Local-use NAT64 prefix 64:ff9b:1::/48 (RFC 8215)
            if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001 {
                return true;
            }
            // IPv4-translated SIIT ::ffff:0:a.b.c.d (RFC 2765)
            if segs[..6] == [0, 0, 0, 0, 0xffff, 0] {
                let v4 = Ipv4Addr::new(
                    (segs[6] >> 8) as u8,
                    (segs[6] & 0xff) as u8,
                    (segs[7] >> 8) as u8,
                    (segs[7] & 0xff) as u8,
                );
                return is_blocked_peer_ip(IpAddr::V4(v4));
            }
            // AWS EC2 IPv6 IMDS fd00:ec2::254
            segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254]
        }
    }
}

/// Detects non-standard/numeric IPv4 representations accepted by `inet_aton` / OS resolvers
/// (e.g. single-integer `2852039166`, hex `0xa9fea9fe` / `0xa9.0xfe.0xa9.0xfe`, octal leading
/// zeros `0251.0376.0251.0376` / `0177.0.0.1`, or shortened dotted forms `169.254.43518`).
fn is_nonstandard_numeric_ipv4(host: &str) -> bool {
    let mut labels = host.split('.').peekable();
    if labels.peek().is_none() {
        return false;
    }
    labels.all(|label| {
        if label.is_empty() {
            return false;
        }
        if let Some(hex) = label.strip_prefix("0x").or_else(|| label.strip_prefix("0X")) {
            !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
        } else {
            label.bytes().all(|b| b.is_ascii_digit())
        }
    })
}

fn parse_peer_url_parts(raw: &str) -> Result<(String, String, u16), String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let (default_port, rest) = if let Some(r) = trimmed.strip_prefix("http://") {
        (80u16, r)
    } else if let Some(r) = trimmed.strip_prefix("https://") {
        (443u16, r)
    } else {
        return Err(format!("invalid peer URL '{raw}': expected http:// or https://"));
    };
    if rest.is_empty()
        || rest.len() > 255
        || rest.chars().any(|c| c.is_whitespace() || c.is_control())
        || rest.contains('@')
        || rest.contains('/')
        || rest.contains('?')
        || rest.contains('#')
        || rest.contains('\\')
    {
        return Err(format!("invalid peer URL '{raw}': expected bare scheme://host[:port]"));
    }

    let (host, port_opt) = if let Some(after_open) = rest.strip_prefix('[') {
        let Some((ipv6, tail)) = after_open.split_once(']') else {
            return Err(format!("invalid IPv6 host in peer URL '{raw}'"));
        };
        let port = if tail.is_empty() {
            None
        } else if let Some(p) = tail.strip_prefix(':') {
            Some(p)
        } else {
            return Err(format!("invalid port syntax in peer URL '{raw}'"));
        };
        (ipv6, port)
    } else if let Some((h, p)) = rest.rsplit_once(':') {
        (h, Some(p))
    } else {
        (rest, None)
    };

    if host.is_empty() {
        return Err(format!("missing host in peer URL '{raw}'"));
    }
    let port = if let Some(port_str) = port_opt {
        let parsed: u16 =
            port_str.parse().map_err(|_| format!("invalid port in peer URL '{raw}'"))?;
        if parsed == 0 {
            return Err(format!("invalid port 0 in peer URL '{raw}'"));
        }
        parsed
    } else {
        default_port
    };

    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_blocked_peer_ip(ip) {
            return Err(format!("blocked link-local or unspecified peer IP '{ip}'"));
        }
    } else {
        // Validate DNS hostname characters and reject non-standard/numeric IPv4 forms.
        if host.starts_with('-')
            || host.starts_with('.')
            || host.ends_with('.')
            || host.contains("..")
            || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        {
            return Err(format!("invalid hostname '{host}' in peer URL '{raw}'"));
        }
        if is_nonstandard_numeric_ipv4(host) {
            return Err(format!("non-standard numeric IPv4 host '{host}' is not allowed"));
        }
    }

    Ok((trimmed.to_owned(), host.to_owned(), port))
}

/// Validates a peer URL (`http://` or `https://`, valid `host[:port]`, no userinfo/path/query,
/// rejects non-standard numeric IPv4 forms, and blocks `169.254.0.0/16`, `0.0.0.0/8`,
/// `fe80::/10`, IPv4-compatible `::a.b.c.d`, and NAT64 `64:ff9b::/96`).
pub fn validate_peer_url(raw: &str) -> Result<String, String> {
    parse_peer_url_parts(raw).map(|(normalized, _, _)| normalized)
}

/// Validates `raw` syntactically and resolves any DNS hostname via `ToSocketAddrs`, verifying
/// that EVERY resolved IP passes `!is_blocked_peer_ip(ip)` before making an outbound HTTP call.
fn resolve_and_validate_peer_url(raw: &str) -> Result<String, String> {
    let (normalized, host, port) = parse_peer_url_parts(raw)?;
    if host.parse::<IpAddr>().is_ok() {
        return Ok(normalized);
    }
    let resolved: Vec<SocketAddr> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("failed to resolve peer host '{host}': {e}"))?
        .collect();
    if resolved.is_empty() {
        return Err(format!("peer host '{host}' resolved to no addresses"));
    }
    for addr in resolved {
        if is_blocked_peer_ip(addr.ip()) {
            return Err(format!("peer host '{host}' resolved to blocked IP '{}'", addr.ip()));
        }
    }
    Ok(normalized)
}

/// Custom `ureq` resolver that validates every resolved `SocketAddr` against
/// `is_blocked_peer_ip` at dial time, eliminating DNS-rebinding TOCTOU between
/// pre-flight `ToSocketAddrs` validation and `ureq`'s TCP connect.
#[derive(Debug, Default)]
struct SafePeerResolver<R = ureq::unversioned::resolver::DefaultResolver>(R);

impl<R: ureq::unversioned::resolver::Resolver> ureq::unversioned::resolver::Resolver
    for SafePeerResolver<R>
{
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let resolved = self.0.resolve(uri, config, timeout)?;
        if resolved.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        for addr in &resolved {
            if is_blocked_peer_ip(addr.ip()) {
                return Err(ureq::Error::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("blocked peer IP '{}'", addr.ip()),
                )));
            }
        }
        Ok(resolved)
    }
}

fn sanitize_upstream_error(body: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(body.len().min(max_chars));
    for (idx, ch) in body.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        if ch.is_control() && ch != ' ' {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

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
        if self_rec.incarnation == 0 || self_rec.incarnation > MAX_GOSSIP_INCARNATION {
            self_rec.incarnation = 1;
        }
        if let Ok(raw) = fs::read_to_string(&table.peers_file)
            && let Ok(saved) = serde_json::from_str::<PersistedPeers>(&raw)
        {
            // Ignore/reset persisted incarnations at or above MAX_GOSSIP_INCARNATION so a
            // persisted u64::MAX (or ceiling value) can never wedge restarts.
            if saved.incarnation > 0
                && saved.incarnation < MAX_GOSSIP_INCARNATION
                && saved.incarnation >= self_rec.incarnation
            {
                self_rec.incarnation =
                    saved.incarnation.saturating_add(1).min(MAX_GOSSIP_INCARNATION);
            }
            for mut p in saved.peers {
                if table.peers.len() + 1 >= MAX_GOSSIP_PEERS {
                    break;
                }
                if p.node_id != self_rec.node_id
                    && p.incarnation <= MAX_GOSSIP_INCARNATION
                    && !(p.status != PeerStatus::Alive && p.incarnation >= MAX_GOSSIP_INCARNATION)
                    && is_valid_node_id(&p.node_id)
                    && let Ok(valid_url) = validate_peer_url(&p.url)
                {
                    p.url = valid_url;
                    table.peers.insert(p.node_id.clone(), p);
                }
            }
        }
        table.peers.insert(self_rec.node_id.clone(), self_rec);
        table
    }

    /// Ensures space for a new peer entry without exceeding `MAX_GOSSIP_PEERS`.
    /// Evicts oldest `Dead`, then oldest `Suspect` peer; returns `false` if full of `Alive` peers.
    fn make_room_for_peer(&mut self) -> bool {
        if self.peers.len() < MAX_GOSSIP_PEERS {
            return true;
        }
        for target_status in [PeerStatus::Dead, PeerStatus::Suspect] {
            if let Some(evict_id) = self
                .peers
                .iter()
                .filter(|(id, p)| id.as_str() != self.self_id && p.status == target_status)
                .min_by_key(|(_, p)| p.last_seen_ms)
                .map(|(id, _)| id.clone())
            {
                self.peers.remove(&evict_id);
                return true;
            }
        }
        false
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
                me.incarnation = me.incarnation.saturating_add(1).min(MAX_GOSSIP_INCARNATION);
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
            if rec.incarnation == 0
                || rec.incarnation > MAX_GOSSIP_INCARNATION
                || (rec.status != PeerStatus::Alive && rec.incarnation >= MAX_GOSSIP_INCARNATION)
                || !is_valid_node_id(&rec.node_id)
            {
                continue;
            }
            let Ok(norm_url) = validate_peer_url(&rec.url) else {
                continue;
            };
            // Evict any local bootstrap seed placeholder that matches this real peer's URL.
            let before = self.peers.len();
            self.peers
                .retain(|_, p| !(p.incarnation == 0 && p.url.trim_end_matches('/') == norm_url));
            if self.peers.len() != before {
                changed = true;
            }
            if rec.node_id == self.self_id {
                // SWIM refutation: if someone thinks we are Suspect or Dead at >= our incarnation,
                // bump our incarnation (capped at MAX_GOSSIP_INCARNATION, never reaching u64::MAX)
                // so the cluster converges back to Alive!
                if let Some(me) = self.peers.get_mut(&self.self_id)
                    && rec.status != PeerStatus::Alive
                    && rec.incarnation < MAX_GOSSIP_INCARNATION
                    && rec.incarnation >= me.incarnation
                {
                    me.incarnation = rec.incarnation.saturating_add(1).min(MAX_GOSSIP_INCARNATION);
                    me.status = PeerStatus::Alive;
                    me.last_seen_ms = now;
                    me.telemetry.updated_at_ms = now;
                    changed = true;
                }
                continue;
            }
            if !self.peers.contains_key(&rec.node_id) {
                if !self.make_room_for_peer() {
                    continue;
                }
                let mut inserted = rec.clone();
                inserted.url = norm_url;
                if inserted.status == PeerStatus::Alive {
                    inserted.last_seen_ms = now;
                }
                self.peers.insert(rec.node_id.clone(), inserted);
                changed = true;
                continue;
            }
            if let Some(cur) = self.peers.get_mut(&rec.node_id) {
                if rec.incarnation > cur.incarnation {
                    let mut next = rec.clone();
                    next.url = norm_url;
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
                        cur.url = norm_url;
                        cur.last_seen_ms = now;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// Record a direct successful contact with `sender` (always promotes to Alive at latest incarnation).
    pub fn mark_direct_contact(&mut self, sender: &PeerRecord, now: u64) -> bool {
        if sender.node_id == self.self_id
            || sender.incarnation == 0
            || sender.incarnation > MAX_GOSSIP_INCARNATION
            || !is_valid_node_id(&sender.node_id)
        {
            return false;
        }
        let Ok(norm_url) = validate_peer_url(&sender.url) else {
            return false;
        };
        let mut next = sender.clone();
        next.url = norm_url.clone();
        next.status = PeerStatus::Alive;
        next.last_seen_ms = now;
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
                if !self.make_room_for_peer() {
                    return false;
                }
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
        let me = self.self_record();
        let data = PersistedPeers {
            version: MESH_PROTOCOL_VERSION,
            incarnation: me.incarnation,
            peers: self.peers.values().filter(|p| p.node_id != self.self_id).cloned().collect(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&data) {
            let _ = write_secret_file_0600(&self.peers_file, json.as_bytes());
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
    active_shards: Mutex<HashMap<String, Arc<AtomicBool>>>,
    jobs: RwLock<VecDeque<MeshJobRecord>>,
    job_cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    job_remote_shards: Mutex<HashMap<String, Vec<(String, String)>>>,
    findings_lock: Mutex<()>,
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
        lock_or_recover(&self.job_cancels).insert(id.clone(), Arc::clone(&cancel));
        lock_or_recover(&self.job_remote_shards).insert(id.clone(), Vec::new());
        let mut jobs = write_or_recover(&self.jobs);
        jobs.push_front(rec);
        while jobs.len() > 100 {
            jobs.pop_back();
        }
        (id, cancel)
    }

    fn record_remote_shard(&self, job_id: &str, peer_url: String, shard_id: String) {
        let mut map = lock_or_recover(&self.job_remote_shards);
        map.entry(job_id.to_owned()).or_default().push((peer_url, shard_id));
    }

    fn append_job_log(&self, job_id: &str, level: &str, runner_id: &str, message: String) {
        let mut jobs = write_or_recover(&self.jobs);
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
        let mut jobs = write_or_recover(&self.jobs);
        if let Some(j) = jobs.iter_mut().find(|j| j.id == job_id) {
            j.shards_completed += 1;
        }
    }

    fn finish_job(&self, job_id: &str, status: &str, wall_ms: u64, summary: &str) {
        lock_or_recover(&self.job_cancels).remove(job_id);
        lock_or_recover(&self.job_remote_shards).remove(job_id);
        let mut jobs = write_or_recover(&self.jobs);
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
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .max_redirects(0)
            .http_status_as_error(false)
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build();
        ureq::Agent::with_parts(
            config,
            ureq::unversioned::transport::DefaultConnector::default(),
            SafePeerResolver::<ureq::unversioned::resolver::DefaultResolver>::default(),
        )
    }

    fn gossip_with_url(&self, peer_url: &str) -> Result<GossipExchange, String> {
        let base = resolve_and_validate_peer_url(peer_url)?;
        if base == self.advertise_url.trim_end_matches('/') {
            return Err("cannot gossip with self".to_owned());
        }
        let payload = {
            let mut tbl = write_or_recover(&self.table);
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
            let safe_body = sanitize_upstream_error(&body, 256);
            return Err(format!("gossip {base} returned HTTP {status}: {safe_body}"));
        }
        let reply: GossipExchange =
            serde_json::from_str(&body).map_err(|e| format!("invalid gossip JSON: {e}"))?;
        let now = now_ms();
        let changed = {
            let mut tbl = write_or_recover(&self.table);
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
        // Make CAS blobs immutable (0o444) so workspaces cannot poison shared CAS content.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o444))
                .map_err(|e| format!("chmod cas tmp 0444: {e}"))?;
        }
        #[cfg(not(unix))]
        {
            if let Ok(mut perms) = fs::metadata(&tmp).map(|m| m.permissions()) {
                perms.set_readonly(true);
                let _ = fs::set_permissions(&tmp, perms);
            }
        }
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
            let mut tbl = write_or_recover(&self.table);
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
        let base = resolve_and_validate_peer_url(&peer.url)?;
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
        read_or_recover(&self.state.table).snapshot()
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
        job_remote_shards: Mutex::new(HashMap::new()),
        findings_lock: Mutex::new(()),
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
            let Some(conn_guard) = ActiveConnGuard::try_acquire(&accept_state) else {
                let _ = write_http_json(
                    stream,
                    503,
                    &json!({ "error": "too many concurrent mesh connections" }),
                );
                continue;
            };
            let _ = thread::Builder::new().spawn(move || {
                let _conn_guard = conn_guard;
                let _ = handle_connection(stream, &_conn_guard.state);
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
            let mut tbl = write_or_recover(&state.table);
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
                let mut tbl = write_or_recover(&state.table);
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
    coverage: Option<String>,
    #[serde(default)]
    expect: Option<String>,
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
    #[serde(default)]
    shard_id: Option<String>,
    #[serde(default)]
    command: String, // "check" | "prove"
    #[serde(default)]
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
    json: bool,
    #[serde(default)]
    quiet: bool,
    #[serde(default)]
    ignore_expect: bool,
    #[serde(default)]
    no_cache: bool,
    #[serde(default)]
    workers: Option<u64>,
    #[serde(default)]
    max_distinct: Option<u64>,
    #[serde(default)]
    max_seconds: Option<u64>,
    #[serde(default)]
    max_memory: Option<String>,
    #[serde(default)]
    symbolic: bool,
    #[serde(default)]
    depth: Option<usize>,
    #[serde(default)]
    solver: Option<String>,
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default)]
    dump_smt: bool,
    #[serde(default)]
    no_coi: bool,
    #[serde(default)]
    no_por: bool,
    #[serde(default)]
    exact: bool,
    #[serde(default)]
    auto_symmetry: bool,
    #[serde(default)]
    no_vacuity: bool,
    #[serde(default)]
    triage_depth: Option<usize>,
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

#[derive(Debug)]
struct HttpHead {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    content_length: Option<usize>,
    has_transfer_encoding: bool,
}

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn handle_connection(mut stream: TcpStream, state: &MeshState) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(e) => return write_http_json(stream, 500, &json!({ "error": e.to_string() })),
    });

    // 1. Read ONLY the bounded request line and headers first (never allocating/reading body yet).
    let head = match read_http_headers(&mut reader) {
        Ok(h) => h,
        Err((code, msg)) => {
            return write_http_json(stream, code, &json!({ "error": msg }));
        }
    };
    let _ = reader.get_ref().set_read_timeout(Some(Duration::from_secs(60)));

    let path_only = head.path.split('?').next().unwrap_or(&head.path).to_owned();
    let auth_header = head.headers.get("authorization").map(String::as_str);
    let provided_token = auth_header
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim);
    let token_valid = provided_token
        .is_some_and(|tok| constant_time_eq(tok.as_bytes(), state.opts.token.as_bytes()));

    // 2. Health probe: validate Authorization if provided (401 on invalid token), otherwise allow
    // unauthenticated probe with `auth_required: true, authenticated: false`.
    if head.method == "GET" && path_only == "/health" {
        if auth_header.is_some() && !token_valid {
            return write_http_json(stream, 401, &json!({ "ok": false, "error": "unauthorized" }));
        }
        let tbl = read_or_recover(&state.table);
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
                "auth_required": true,
                "authenticated": token_valid,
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

    // 3. Constant-time Bearer auth runs BEFORE `100 Continue` and BEFORE reading request body.
    if !token_valid {
        return write_http_json(stream, 401, &json!({ "error": "unauthorized" }));
    }

    // 4. Now read the bounded request body incrementally (and emit `100 Continue` only if valid).
    let body = match read_http_body(&mut stream, &mut reader, &head) {
        Ok(b) => b,
        Err((code, msg)) => {
            return write_http_json(stream, code, &json!({ "error": msg }));
        }
    };
    let req = HttpRequest { method: head.method, path: head.path, headers: head.headers, body };

    // Route dispatch.
    if req.method == "POST" && path_only == "/v1/mesh/gossip" {
        return route_gossip(stream, &req.body, state);
    }
    if req.method == "POST" && path_only == "/v1/mesh/join" {
        return route_join(stream, &req.body, state);
    }
    if req.method == "GET" && path_only == "/v1/nodes" {
        let tbl = read_or_recover(&state.table);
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
        return route_node_drain(stream, &path_only, state);
    }
    if req.method == "GET" && path_only == "/v1/config" {
        let tbl = read_or_recover(&state.table);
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
        let jobs = read_or_recover(&state.jobs);
        let list: Vec<&MeshJobRecord> =
            jobs.iter().filter(|j| !running_only || j.status == "running").collect();
        return write_http_json(stream, 200, &json!({ "jobs": list }));
    }
    if req.method == "GET"
        && let Some(rest) = path_only.strip_prefix("/v1/jobs/")
        && let Some(job_id) = rest.strip_suffix("/logs")
    {
        let jobs = read_or_recover(&state.jobs);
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
        return route_local_findings(stream, &req.method, &req.path, &path_only, &req.body, state);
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
        let mut tbl = write_or_recover(&state.table);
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
    let val = serde_json::to_value(reply).unwrap_or_else(|_| json!({}));
    write_http_json(stream, 200, &val)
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
    if let Err(e) = validate_peer_url(url) {
        return write_http_json(stream, 400, &json!({ "error": e }));
    }
    match state.gossip_with_url(url) {
        Ok(_) => {
            let peers = read_or_recover(&state.table).snapshot();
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
            let mut tbl = write_or_recover(&state.table);
            tbl.update_self_telemetry(state.active_jobs.load(Ordering::SeqCst), Some(drain));
            tbl.persist();
            tbl.self_record()
        };
        return write_http_json(stream, 200, &json!({ "ok": true, "node": updated }));
    }

    let peer = read_or_recover(&state.table).get_peer(node_id);
    let Some(peer) = peer else {
        return write_http_json(
            stream,
            404,
            &json!({ "error": format!("unknown node '{node_id}'") }),
        );
    };
    let action = if drain { "drain" } else { "undrain" };
    let base = match resolve_and_validate_peer_url(&peer.url) {
        Ok(u) => u,
        Err(e) => return write_http_json(stream, 400, &json!({ "error": e })),
    };
    let agent = state.http_agent(Duration::from_secs(5));
    let url = format!("{base}/v1/nodes/{node_id}/{action}");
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
        Ok(res) => {
            let val = serde_json::to_value(res).unwrap_or_else(|_| json!({}));
            write_http_json(stream, 200, &val)
        }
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

fn parse_exec_cmd_request(
    body: &[u8],
    forced_command: Option<&str>,
) -> Result<ExecCmdRequest, String> {
    let raw: Value = serde_json::from_slice(body).map_err(|e| format!("invalid JSON: {e}"))?;
    if raw.get("args").is_some() {
        return Err("free-form `args` passthrough is disabled; use typed request fields".to_owned());
    }
    let mut req: ExecCmdRequest =
        serde_json::from_value(raw).map_err(|e| format!("invalid cmd req: {e}"))?;
    if let Some(cmd) = forced_command {
        req.command = cmd.to_owned();
    }
    validate_exec_cmd_request(&req)?;
    Ok(req)
}

fn validate_exec_cmd_request(req: &ExecCmdRequest) -> Result<(), String> {
    if req.command != "check" && req.command != "prove" {
        return Err(format!("unsupported command '{}'", req.command));
    }
    if req.json && req.quiet {
        return Err("`json` and `quiet` cannot both be true".to_owned());
    }
    if let Some(w) = req.workers
        && w == 0
    {
        return Err("`workers` must be >= 1".to_owned());
    }
    if let Some(ref solver) = req.solver
        && !solver.trim().is_empty()
        && !matches!(solver.trim(), "native" | "z3" | "cvc5")
    {
        return Err(format!("invalid solver '{}' (expected native, z3, or cvc5)", solver.trim()));
    }
    if req.command == "check" && req.symbolic && (req.exact || req.no_coi || req.no_por) {
        return Err("`symbolic` cannot be combined with `exact`, `no_coi`, or `no_por`".to_owned());
    }
    if req.max_seconds.is_some() && (req.command != "check" || req.symbolic) {
        return Err("max_seconds requires an explicit check".to_owned());
    }
    if req.auto_symmetry && (req.exact || req.symbolic) {
        return Err("`auto_symmetry` cannot be combined with `exact` or `symbolic`".to_owned());
    }
    if let Some(ref mm) = req.max_memory {
        if mm.chars().any(char::is_control) {
            return Err("invalid control character in `max_memory`".to_owned());
        }
        let trimmed = mm.trim();
        if !trimmed.is_empty() {
            if trimmed.starts_with('-') {
                return Err(format!("invalid `max_memory` value '{trimmed}'"));
            }
            spock_engine::memory::parse_size(trimmed)
                .map_err(|e| format!("invalid `max_memory` '{trimmed}': {e}"))?;
        }
    }
    if let Some(ref m) = req.model
        && m.contains('\0')
    {
        return Err("invalid NUL byte in `model`".to_owned());
    }
    if let Some(ref f) = req.filter
        && f.contains('\0')
    {
        return Err("invalid NUL byte in `filter`".to_owned());
    }
    Ok(())
}

fn route_internal_exec_cmd(stream: TcpStream, body: &[u8], state: &MeshState) -> io::Result<()> {
    let req = match parse_exec_cmd_request(body, None) {
        Ok(r) => r,
        Err(e) => return write_http_json(stream, 400, &json!({ "error": e })),
    };
    match execute_cmd_locally(state, &req, None) {
        Ok(val) => write_http_json(stream, 200, &val),
        Err(e) => write_http_json(stream, 400, &json!({ "error": e })),
    }
}

struct ActiveConnGuard {
    state: Arc<MeshState>,
}

impl ActiveConnGuard {
    fn try_acquire(state: &Arc<MeshState>) -> Option<Self> {
        let cur = state.active_conns.fetch_add(1, Ordering::SeqCst);
        if cur >= MAX_HTTP_CONNS {
            state.active_conns.fetch_sub(1, Ordering::SeqCst);
            None
        } else {
            Some(Self { state: Arc::clone(state) })
        }
    }
}

impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.state.active_conns.fetch_sub(1, Ordering::SeqCst);
    }
}

struct ActiveJobGuard<'a> {
    state: &'a MeshState,
}

impl<'a> ActiveJobGuard<'a> {
    fn enter(state: &'a MeshState) -> Self {
        let cur = state.active_jobs.fetch_add(1, Ordering::SeqCst) + 1;
        write_or_recover(&state.table).update_self_telemetry(cur, None);
        Self { state }
    }
}

impl Drop for ActiveJobGuard<'_> {
    fn drop(&mut self) {
        let cur = self.state.active_jobs.fetch_sub(1, Ordering::SeqCst).saturating_sub(1);
        write_or_recover(&self.state.table).update_self_telemetry(cur, None);
    }
}

/// Registers a shard/command in `state.active_shards` BEFORE `materialize_files` so early
/// cancellations are never missed, and removes it unconditionally on Drop.
struct ActiveShardGuard<'a> {
    state: &'a MeshState,
    shard_id: String,
    cancel_flag: Arc<AtomicBool>,
}

impl<'a> ActiveShardGuard<'a> {
    fn register(state: &'a MeshState, shard_id: &str) -> Self {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        lock_or_recover(&state.active_shards).insert(shard_id.to_owned(), Arc::clone(&cancel_flag));
        Self { state, shard_id: shard_id.to_owned(), cancel_flag }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst)
    }
}

impl Drop for ActiveShardGuard<'_> {
    fn drop(&mut self) {
        lock_or_recover(&self.state.active_shards).remove(&self.shard_id);
    }
}

fn execute_shard_locally(
    state: &MeshState,
    req: &ExecShardRequest,
) -> Result<ShardResponse, String> {
    let _guard = ActiveJobGuard::enter(state);
    let shard_guard = ActiveShardGuard::register(state, &req.shard_id);
    let started = Instant::now();
    if shard_guard.is_cancelled() {
        return Ok(ShardResponse {
            exit_code: 143,
            result: None,
            stdout: String::new(),
            stderr: "shard cancelled".to_owned(),
            elapsed_ms: started.elapsed().as_millis() as u64,
            runner_id: state.opts.node_id.clone(),
        });
    }
    let work = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    materialize_files(state, work.path(), &req.files, &req.entry_bins)?;
    if shard_guard.is_cancelled() {
        return Ok(ShardResponse {
            exit_code: 143,
            result: None,
            stdout: String::new(),
            stderr: "shard cancelled".to_owned(),
            elapsed_ms: started.elapsed().as_millis() as u64,
            runner_id: state.opts.node_id.clone(),
        });
    }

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
        args.push(format!("--test={name}"));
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
            let abs = safe_join(work.path(), rel)?;
            args.push("--entry-bin".to_owned());
            args.push(format!("{name}={}", abs.to_string_lossy()));
        }
    }

    let timeout = Duration::from_millis(req.shard_timeout_ms.unwrap_or(DEFAULT_SHARD_TIMEOUT_MS));
    let (exit_code, stdout, stderr) = run_spock_subprocess(
        state,
        Some(&shard_guard.cancel_flag),
        None,
        work.path(),
        &args,
        timeout,
    )?;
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

fn execute_cmd_locally(
    state: &MeshState,
    req: &ExecCmdRequest,
    job_cancel: Option<&AtomicBool>,
) -> Result<Value, String> {
    validate_exec_cmd_request(req)?;
    let _guard = ActiveJobGuard::enter(state);
    let shard_guard = req.shard_id.as_deref().map(|id| ActiveShardGuard::register(state, id));
    let started = Instant::now();
    let is_cancelled = || {
        shard_guard.as_ref().is_some_and(ActiveShardGuard::is_cancelled)
            || job_cancel.is_some_and(|f| f.load(Ordering::SeqCst))
    };
    if is_cancelled() {
        return Ok(json!({
            "exit_code": 143,
            "stdout": "",
            "stderr": "shard cancelled",
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "runner_id": state.opts.node_id,
        }));
    }
    let work = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    materialize_files(state, work.path(), &req.files, &[])?;
    if is_cancelled() {
        return Ok(json!({
            "exit_code": 143,
            "stdout": "",
            "stderr": "shard cancelled",
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "runner_id": state.opts.node_id,
        }));
    }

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
    if let Some(ref model) = req.model
        && !model.is_empty()
    {
        args.push(format!("--model={model}"));
    }
    if let Some(ref filter) = req.filter
        && !filter.is_empty()
    {
        args.push(format!("--filter={filter}"));
    }
    if let Some(ref root) = req.root {
        let r = safe_join(work.path(), root)?;
        args.push("--root".to_owned());
        args.push(r.to_string_lossy().into_owned());
    }
    if req.json {
        args.push("--json".to_owned());
    }
    if req.quiet {
        args.push("--quiet".to_owned());
    }
    if req.ignore_expect {
        args.push("--ignore-expect".to_owned());
    }
    if req.no_cache {
        args.push("--no-cache".to_owned());
    }
    if let Some(workers) = req.workers {
        args.push("--workers".to_owned());
        args.push(workers.to_string());
    }
    if let Some(ref solver) = req.solver
        && !solver.trim().is_empty()
    {
        args.push("--solver".to_owned());
        args.push(solver.trim().to_owned());
    }
    // Older clients always send the default solver timeout, including
    // for explicit checks. Never pass it to an explicit search.
    if (req.command == "prove" || req.symbolic)
        && let Some(timeout) = req.timeout
    {
        args.push("--timeout".to_owned());
        args.push(timeout.to_string());
    }
    if req.dump_smt {
        args.push("--dump-smt".to_owned());
    }

    if req.command == "check" {
        if let Some(seconds) = req.max_seconds {
            args.push("--max-seconds".to_owned());
            args.push(seconds.to_string());
        }
        if let Some(max_distinct) = req.max_distinct {
            args.push("--max-distinct".to_owned());
            args.push(max_distinct.to_string());
        }
        if let Some(ref max_memory) = req.max_memory
            && !max_memory.trim().is_empty()
        {
            args.push("--max-memory".to_owned());
            args.push(max_memory.trim().to_owned());
        }
        if req.symbolic {
            args.push("--symbolic".to_owned());
        }
        if let Some(depth) = req.depth {
            args.push("--depth".to_owned());
            args.push(depth.to_string());
        }
        if req.no_coi {
            args.push("--no-coi".to_owned());
        }
        if req.no_por {
            args.push("--no-por".to_owned());
        }
        if req.exact {
            args.push("--exact".to_owned());
        }
        if req.auto_symmetry {
            args.push("--auto-symmetry".to_owned());
        }
    } else if req.command == "prove" {
        if req.no_vacuity {
            args.push("--no-vacuity".to_owned());
        }
        if let Some(triage_depth) = req.triage_depth {
            args.push("--triage-depth".to_owned());
            args.push(triage_depth.to_string());
        }
    }

    let (exit_code, stdout, stderr) = run_spock_subprocess(
        state,
        shard_guard.as_ref().map(|g| g.cancel_flag.as_ref()),
        job_cancel,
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

fn read_capped_stream(mut reader: impl Read, max_bytes: usize) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < max_bytes {
                    let take = n.min(max_bytes - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let mut out = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        out.push_str("\n... [output truncated at 16 MiB]");
    }
    out
}

fn run_spock_subprocess(
    state: &MeshState,
    shard_cancel: Option<&AtomicBool>,
    job_cancel: Option<&AtomicBool>,
    cwd: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    let is_cancelled = || {
        shard_cancel.is_some_and(|f| f.load(Ordering::SeqCst))
            || job_cancel.is_some_and(|f| f.load(Ordering::SeqCst))
    };
    if is_cancelled() {
        return Ok((143, String::new(), "shard cancelled".to_owned()));
    }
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

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = thread::spawn(move || match stdout_pipe {
        Some(r) => read_capped_stream(r, MAX_SUBPROCESS_OUTPUT_BYTES),
        None => String::new(),
    });
    let err_handle = thread::spawn(move || match stderr_pipe {
        Some(r) => read_capped_stream(r, MAX_SUBPROCESS_OUTPUT_BYTES),
        None => String::new(),
    });

    let deadline = Instant::now() + timeout;
    let mut oom_killed = false;
    let mut cancelled = false;
    let mut poll_ticks: u32 = 0;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if is_cancelled() {
                    cancelled = true;
                    terminate_child_group(&mut child, pid);
                    break None;
                }
                if Instant::now() >= deadline {
                    terminate_child_group(&mut child, pid);
                    break None;
                }
                poll_ticks = poll_ticks.wrapping_add(1);
                if poll_ticks.is_multiple_of(10) && mem_budget.check_host_available().is_err() {
                    oom_killed = true;
                    terminate_child_group(&mut child, pid);
                    break None;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break None,
        }
    };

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
        None if cancelled => {
            if !stderr.ends_with('\n') && !stderr.is_empty() {
                stderr.push('\n');
            }
            stderr.push_str("shard cancelled");
            143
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
    let flag = lock_or_recover(&state.active_shards).get(shard_id).cloned();
    if let Some(f) = flag {
        f.store(true, Ordering::SeqCst);
        true
    } else {
        false
    }
}

/// Terminates a child process group cleanly without PID reuse races or leaked grandchildren:
/// sends `SIGTERM` to `-pid`, polls without reaping (`waitid(..., WNOWAIT)`) during the grace
/// window so `pid` cannot be reused, then sends `SIGKILL` to `-pid` (killing any
/// `SIGTERM`-ignoring grandchildren still holding stdout/stderr pipes) BEFORE calling `wait()`.
fn terminate_child_group(child: &mut Child, pid: i32) {
    #[cfg(unix)]
    {
        if pid > 0 {
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }
            let grace_deadline = Instant::now() + Duration::from_millis(KILL_GRACE_MS);
            let mut leader_exited = false;
            while Instant::now() < grace_deadline {
                // Poll without reaping (`WNOWAIT`) so `pid` stays pinned until after `SIGKILL`.
                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                let rc = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        pid as libc::id_t,
                        &mut info,
                        libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                    )
                };
                if rc != 0 {
                    break;
                }
                if info.si_signo == libc::SIGCHLD {
                    leader_exited = true;
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            if leader_exited {
                // Give well-behaved grandchildren a brief moment to finish handling SIGTERM,
                // then SIGKILL any SIGTERM-ignoring stragglers in `-pid` BEFORE reaping leader.
                thread::sleep(Duration::from_millis(50));
            }
            // Leader is still unreaped, so PID reuse of `pid` / pgrp `-pid` is impossible.
            if unsafe { libc::kill(-pid, 0) } == 0 {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        } else {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn is_semantic_shard_failure(shard: &ShardResponse) -> bool {
    match shard.result.as_ref() {
        Some(res) => {
            let actual = res.get("actual").and_then(Value::as_str).unwrap_or("");
            if actual == "error" {
                return true;
            }
            let has_failed_seed = res.get("failed_seed").and_then(Value::as_u64).is_some();
            has_failed_seed && actual != "ok" && actual != "coverage"
        }
        None => true,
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
    let job_prefix = format!("{job_id}-s");

    // Pre-assign shards round-robin across eligible peers (already sorted by free slots).
    thread::scope(|s| {
        for (idx, (s_start, s_end)) in ranges.iter().copied().enumerate() {
            let shard_id = format!("{job_id}-s{idx}");
            let job_id_ref = job_id.as_str();
            let job_prefix_ref = job_prefix.as_str();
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
                        } else if stop_flag.load(Ordering::SeqCst) {
                            return;
                        } else {
                            let peer_base = match resolve_and_validate_peer_url(&peer.url) {
                                Ok(u) => u,
                                Err(e) => {
                                    last_err = e;
                                    continue;
                                }
                            };
                            lock_or_recover(&active_remote).push((peer.clone(), shard_id.clone()));
                            state.record_remote_shard(
                                job_id_ref,
                                peer_base.clone(),
                                shard_id.clone(),
                            );
                            if stop_flag.load(Ordering::SeqCst) {
                                return;
                            }
                            let timeout = Duration::from_millis(
                                req_ref.shard_timeout_ms.unwrap_or(DEFAULT_SHARD_TIMEOUT_MS)
                                    + 10_000,
                            );
                            let agent = state.http_agent(timeout);
                            let url = format!("{peer_base}/v1/internal/exec-shard");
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
                                    let mut tbl = write_or_recover(&state.table);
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
                            let semantic_fail = is_semantic_shard_failure(&shard_res);
                            let any_fail = shard_res.exit_code != 0
                                || shard_res.result.is_none()
                                || shard_res
                                    .result
                                    .as_ref()
                                    .and_then(|r| r.get("passed").and_then(Value::as_bool))
                                    .is_some_and(|ok| !ok);
                            state.increment_job_shards(job_id_ref);
                            state.append_job_log(
                                job_id_ref,
                                if any_fail { "error" } else { "info" },
                                &shard_res.runner_id,
                                format!(
                                    "shard {idx} seeds [{s_start}, {s_end}) exit={} ({}ms)",
                                    shard_res.exit_code, shard_res.elapsed_ms
                                ),
                            );
                            lock_or_recover(&completed).push(shard_res);
                            // Only trigger stop_on_fail on true semantic failures, NOT per-shard
                            // coverage misses (another shard may still cover remaining actions/fields).
                            if stop_on_fail
                                && semantic_fail
                                && !stop_flag.swap(true, Ordering::SeqCst)
                            {
                                // Cancel all sibling remote & local shards belonging to THIS job.
                                let targets = lock_or_recover(&active_remote).clone();
                                for (p, sid) in targets {
                                    if sid != shard_id
                                        && let Ok(peer_base) = resolve_and_validate_peer_url(&p.url)
                                    {
                                        let _ = state
                                            .http_agent(Duration::from_secs(2))
                                            .post(&format!("{peer_base}/v1/internal/cancel-shard"))
                                            .header(
                                                "Authorization",
                                                &format!("Bearer {}", state.opts.token),
                                            )
                                            .send_json(json!({ "shard_id": sid }));
                                    }
                                }
                                let local_ids: Vec<String> = lock_or_recover(&state.active_shards)
                                    .keys()
                                    .filter(|k| {
                                        k.starts_with(job_prefix_ref) && k.as_str() != shard_id
                                    })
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
                    lock_or_recover(&errors).push(last_err);
                }
            });
        }
    });

    let completed = lock_or_recover(&completed).clone();
    let errors = lock_or_recover(&errors).clone();
    let stopped_early = stop_flag.load(Ordering::SeqCst);
    let wall_ms = started.elapsed().as_millis() as u64;
    if completed.is_empty() {
        let msg = format!("all shards failed: {}", errors.join("; "));
        state.finish_job(&job_id, "error", wall_ms, &msg);
        return write_http_json(
            stream,
            502,
            &json!({
                "error": msg,
                "shard_errors": errors,
                "shards_completed": 0,
                "shards_requested": ranges.len(),
            }),
        );
    }

    let has_semantic_failure = completed.iter().any(is_semantic_shard_failure);
    if (!errors.is_empty() || completed.len() < ranges.len()) && !has_semantic_failure {
        let msg = if errors.is_empty() {
            format!(
                "incomplete distributed run: {}/{} shards completed",
                completed.len(),
                ranges.len()
            )
        } else {
            format!(
                "incomplete distributed run ({}/{} shards completed): {}",
                completed.len(),
                ranges.len(),
                errors.join("; ")
            )
        };
        state.finish_job(&job_id, "error", wall_ms, &msg);
        return write_http_json(
            stream,
            502,
            &json!({
                "error": msg,
                "shard_errors": errors,
                "shards_completed": completed.len(),
                "shards_requested": ranges.len(),
            }),
        );
    }

    let merged = aggregate_shard_results(
        &completed,
        req.single_seed.unwrap_or(false),
        req.coverage.as_deref(),
        req.expect.as_deref(),
    );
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
                "stopped_early": stopped_early,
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
    let mut req = match parse_exec_cmd_request(body, Some(command)) {
        Ok(r) => r,
        Err(e) => return write_http_json(stream, 400, &json!({ "error": e })),
    };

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
    let (job_id, cancel_flag) = state.create_job(command, spec_label, req.model.clone(), 1);
    let shard_id = format!("{job_id}-s0");
    req.shard_id = Some(shard_id.clone());

    let mut last_err = String::new();
    for peer in &peers {
        if cancel_flag.load(Ordering::SeqCst) {
            state.finish_job(
                &job_id,
                "cancelled",
                started.elapsed().as_millis() as u64,
                "cancelled before dispatch",
            );
            return write_http_json(
                stream,
                200,
                &json!({
                    "exit_code": 143,
                    "stdout": "",
                    "stderr": "shard cancelled",
                    "elapsed_ms": started.elapsed().as_millis() as u64,
                    "runner_id": state.opts.node_id,
                }),
            );
        }
        if peer.node_id == state.opts.node_id {
            return match execute_cmd_locally(state, &req, Some(cancel_flag.as_ref())) {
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
        if cancel_flag.load(Ordering::SeqCst) {
            state.finish_job(
                &job_id,
                "cancelled",
                started.elapsed().as_millis() as u64,
                "cancelled after artifact sync",
            );
            return write_http_json(
                stream,
                200,
                &json!({
                    "exit_code": 143,
                    "stdout": "",
                    "stderr": "shard cancelled",
                    "elapsed_ms": started.elapsed().as_millis() as u64,
                    "runner_id": peer.node_id,
                }),
            );
        }
        let peer_base = match resolve_and_validate_peer_url(&peer.url) {
            Ok(u) => u,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        state.record_remote_shard(&job_id, peer_base.clone(), shard_id.clone());
        if cancel_flag.load(Ordering::SeqCst) {
            state.finish_job(
                &job_id,
                "cancelled",
                started.elapsed().as_millis() as u64,
                "cancelled before remote exec",
            );
            return write_http_json(
                stream,
                200,
                &json!({
                    "exit_code": 143,
                    "stdout": "",
                    "stderr": "shard cancelled",
                    "elapsed_ms": started.elapsed().as_millis() as u64,
                    "runner_id": peer.node_id,
                }),
            );
        }
        let agent = state.http_agent(Duration::from_millis(DEFAULT_SHARD_TIMEOUT_MS + 10_000));
        let url = format!("{peer_base}/v1/internal/exec-cmd");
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
                let mut tbl = write_or_recover(&state.table);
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
    let flag = lock_or_recover(&state.job_cancels).get(job_id).cloned();
    let mut cancelled = false;
    if let Some(f) = flag {
        f.store(true, Ordering::SeqCst);
        cancelled = true;
    }
    // Kill any local shards belonging to this job.
    let prefix = format!("{job_id}-s");
    let local_ids: Vec<String> = lock_or_recover(&state.active_shards)
        .keys()
        .filter(|k| k.starts_with(&prefix))
        .cloned()
        .collect();
    for sid in local_ids {
        cancel_local_shard(state, &sid);
    }
    // Forward cancellation to any remote peers running shards of this job.
    let remote_shards: Vec<(String, String)> =
        lock_or_recover(&state.job_remote_shards).get(job_id).cloned().unwrap_or_default();
    for (peer_url, sid) in remote_shards {
        if let Ok(peer_base) = resolve_and_validate_peer_url(&peer_url) {
            let _ = state
                .http_agent(Duration::from_secs(2))
                .post(&format!("{peer_base}/v1/internal/cancel-shard"))
                .header("Authorization", &format!("Bearer {}", state.opts.token))
                .send_json(json!({ "shard_id": sid }));
        }
    }
    let mut jobs = write_or_recover(&state.jobs);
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

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query_params(full_path: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some((_, qs)) = full_path.split_once('?') else {
        return map;
    };
    for pair in qs.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn normalize_finding_camel_case(val: &mut Value) {
    let Some(obj) = val.as_object_mut() else {
        return;
    };
    const RENAMES: &[(&str, &str)] = &[
        ("base_sha", "baseSha"),
        ("bug_slug", "bugSlug"),
        ("repro_cmd", "reproCmd"),
        ("suite_cmd", "suiteCmd"),
        ("repro_patch", "reproPatch"),
        ("fix_patch", "fixPatch"),
        ("report_md", "reportMd"),
        ("repo_artifact_hash", "repoArtifactHash"),
        ("vendor_artifact_hash", "vendorArtifactHash"),
        ("spock_seed", "spockSeed"),
        ("spock_replay_cmd", "spockReplayCmd"),
        ("pr_url", "prUrl"),
        ("rejection_reason", "rejectionReason"),
        ("created_at", "createdAt"),
        ("updated_at", "updatedAt"),
    ];
    for &(snake, camel) in RENAMES {
        if let Some(v) = obj.remove(snake) {
            obj.entry(camel.to_owned()).or_insert(v);
        }
    }
}

fn route_local_findings(
    stream: TcpStream,
    method: &str,
    full_path: &str,
    path_only: &str,
    body: &[u8],
    state: &MeshState,
) -> io::Result<()> {
    let _guard = lock_or_recover(&state.findings_lock);
    let file = state.opts.state_dir.join("findings.json");
    let mut items: Vec<Value> = fs::read_to_string(&file)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    if method == "GET" && path_only == "/v1/findings" {
        let query = parse_query_params(full_path);
        let status_filter = query.get("status").map(String::as_str).filter(|s| !s.is_empty());
        let repo_filter = query.get("repo").map(|s| s.to_ascii_lowercase());
        let filtered: Vec<&Value> = items
            .iter()
            .filter(|f| {
                if let Some(st) = status_filter
                    && f["status"].as_str() != Some(st)
                {
                    return false;
                }
                if let Some(ref rf) = repo_filter
                    && !rf.is_empty()
                    && !f["repo"].as_str().unwrap_or("").to_ascii_lowercase().contains(rf)
                {
                    return false;
                }
                true
            })
            .collect();
        return write_http_json(stream, 200, &json!({ "findings": filtered }));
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
        normalize_finding_camel_case(&mut incoming);
        let now = now_ms();
        let id = format!("local-{now}-{}", state.job_seq.fetch_add(1, Ordering::Relaxed));
        if let Some(obj) = incoming.as_object_mut() {
            obj.entry("id").or_insert_with(|| Value::String(id));
            obj.entry("status").or_insert_with(|| Value::String("pending_verify".to_owned()));
            obj.entry("createdAt").or_insert_with(|| json!(now));
            obj.entry("updatedAt").or_insert_with(|| json!(now));
        }
        items.insert(0, incoming.clone());
        if let Ok(raw) = serde_json::to_string_pretty(&items) {
            let _ = write_secret_file_0600(&file, raw.as_bytes());
        }
        return write_http_json(stream, 201, &json!({ "finding": incoming }));
    }
    if let Some(id_raw) = path_only.strip_prefix("/v1/findings/") {
        let id = percent_decode(id_raw);
        if method == "GET" {
            return match items.iter().find(|f| f["id"].as_str() == Some(id.as_str())) {
                Some(f) => write_http_json(stream, 200, &json!({ "finding": f })),
                None => write_http_json(
                    stream,
                    404,
                    &json!({ "error": format!("finding '{id}' not found") }),
                ),
            };
        }
        if method == "PATCH" {
            let mut patch: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
            normalize_finding_camel_case(&mut patch);
            if let Some(f) = items.iter_mut().find(|f| f["id"].as_str() == Some(id.as_str())) {
                if let Some(st) = patch["status"].as_str() {
                    f["status"] = Value::String(st.to_owned());
                }
                if let Some(pr) = patch["prUrl"].as_str() {
                    f["prUrl"] = Value::String(pr.to_owned());
                }
                f["updatedAt"] = json!(now_ms());
                let updated = f.clone();
                if let Ok(raw) = serde_json::to_string_pretty(&items) {
                    let _ = write_secret_file_0600(&file, raw.as_bytes());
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

fn intersect_string_list<'a>(
    items: impl Iterator<Item = Option<&'a Vec<Value>>>,
) -> Option<Vec<String>> {
    let mut acc: Option<BTreeSet<String>> = None;
    for arr_opt in items {
        let Some(arr) = arr_opt else { continue };
        let set: BTreeSet<String> =
            arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
        acc = Some(match acc {
            None => set,
            Some(prev) => prev.intersection(&set).cloned().collect(),
        });
    }
    acc.map(|s| s.into_iter().collect())
}

fn matches_expect(expected: &str, actual: &str) -> bool {
    match expected {
        "ok" | "diverges" | "refused_enabled" | "coverage" => actual == expected,
        "invariant" => actual.starts_with("invariant("),
        "property" => actual.starts_with("property("),
        _ => {
            if let Some(exp_inner) =
                expected.strip_prefix("invariant(").and_then(|s| s.strip_suffix(')'))
            {
                let Some(got_inner) =
                    actual.strip_prefix("invariant(").and_then(|s| s.strip_suffix(')'))
                else {
                    return false;
                };
                return got_inner == exp_inner || got_inner.ends_with(&format!("::{exp_inner}"));
            }
            if let Some(exp_inner) =
                expected.strip_prefix("property(").and_then(|s| s.strip_suffix(')'))
            {
                let Some(got_inner) =
                    actual.strip_prefix("property(").and_then(|s| s.strip_suffix(')'))
                else {
                    return false;
                };
                return got_inner == exp_inner || got_inner.ends_with(&format!("::{exp_inner}"));
            }
            expected == actual
        }
    }
}

fn aggregate_shard_results(
    shards: &[ShardResponse],
    single_seed: bool,
    coverage: Option<&str>,
    expect_override: Option<&str>,
) -> Value {
    let parsed: Vec<&Value> = shards.iter().filter_map(|s| s.result.as_ref()).collect();
    if parsed.is_empty() {
        let first = &shards[0];
        let detail = if !first.stderr.trim().is_empty() {
            first.stderr.trim().to_owned()
        } else {
            format!("shard exited with code {} without JSON result", first.exit_code)
        };
        return json!({
            "passed": false,
            "actual": "error",
            "status": "error",
            "detail": detail,
            "error": first.stderr,
        });
    }
    let mut seeds_run: u64 = 0;
    let mut total_steps: u64 = 0;
    let mut has_total_steps = false;
    let mut semantic_failures: Vec<(u64, &Value)> = Vec::new();
    let mut pre_seed_error: Option<&Value> = None;
    let mut other_non_coverage_fail: Option<&Value> = None;

    for r in &parsed {
        seeds_run += r["seeds_run"].as_u64().unwrap_or(0);
        if let Some(ts) = r["total_steps"].as_u64() {
            total_steps += ts;
            has_total_steps = true;
        }
        let actual = r["actual"].as_str().unwrap_or("");
        let passed = r["passed"].as_bool().unwrap_or(true);
        let failed_seed = r["failed_seed"].as_u64();
        if actual == "error" && failed_seed.is_none() {
            if pre_seed_error.is_none() {
                pre_seed_error = Some(r);
            }
        } else if let Some(fs) = failed_seed
            && actual != "ok"
            && actual != "coverage"
        {
            semantic_failures.push((fs, r));
        } else if !passed && actual != "coverage" && other_non_coverage_fail.is_none() {
            other_non_coverage_fail = Some(r);
        }
    }
    semantic_failures.sort_by_key(|(seed, _)| *seed);

    let has_winning_failure = !semantic_failures.is_empty() || pre_seed_error.is_some();
    if let Some(bad) =
        shards.iter().find(|s| s.result.is_none() && !(s.exit_code == 143 && has_winning_failure))
    {
        let detail = if !bad.stderr.trim().is_empty() {
            format!("shard failed (exit {}): {}", bad.exit_code, bad.stderr.trim())
        } else {
            format!("shard exited with code {} without JSON result", bad.exit_code)
        };
        let mut base = parsed[0].clone();
        if let Some(obj) = base.as_object_mut() {
            obj.insert("passed".to_owned(), json!(false));
            obj.insert("actual".to_owned(), json!("error"));
            obj.insert("failed_seed".to_owned(), Value::Null);
            obj.insert("detail".to_owned(), json!(detail));
            obj.insert("seeds_run".to_owned(), json!(seeds_run));
            if has_total_steps {
                obj.insert("total_steps".to_owned(), json!(total_steps));
            }
            if let Some(exp) = expect_override {
                obj.insert("expected".to_owned(), json!(exp));
            }
            return base;
        }
        return json!({
            "passed": false,
            "actual": "error",
            "detail": detail,
            "seeds_run": seeds_run,
        });
    }

    if let Some(err) = pre_seed_error {
        let mut base = err.clone();
        if let Some(obj) = base.as_object_mut() {
            obj.insert("passed".to_owned(), json!(false));
            obj.insert("actual".to_owned(), json!("error"));
            obj.insert("failed_seed".to_owned(), Value::Null);
            if obj.get("detail").and_then(Value::as_str).is_none_or(|d| d.trim().is_empty()) {
                obj.insert("detail".to_owned(), json!("shard reported pre-seed error"));
            }
            obj.insert("seeds_run".to_owned(), json!(seeds_run));
            if has_total_steps {
                obj.insert("total_steps".to_owned(), json!(total_steps));
            }
            if let Some(exp) = expect_override {
                obj.insert("expected".to_owned(), json!(exp));
            }
        }
        return base;
    }

    if let Some((_, winner)) = semantic_failures.first() {
        let mut base = (*winner).clone();
        if let Some(obj) = base.as_object_mut() {
            obj.insert("seeds_run".to_owned(), json!(seeds_run));
            if has_total_steps {
                obj.insert("total_steps".to_owned(), json!(total_steps));
            }
            if let Some(exp) = expect_override {
                let actual = obj.get("actual").and_then(Value::as_str).unwrap_or("").to_owned();
                obj.insert("expected".to_owned(), json!(exp));
                obj.insert("passed".to_owned(), json!(matches_expect(exp, &actual)));
            }
        }
        return base;
    }

    if let Some(err) = other_non_coverage_fail {
        let mut base = err.clone();
        if let Some(obj) = base.as_object_mut() {
            obj.insert("seeds_run".to_owned(), json!(seeds_run));
            if has_total_steps {
                obj.insert("total_steps".to_owned(), json!(total_steps));
            }
            if let Some(exp) = expect_override {
                let actual = obj.get("actual").and_then(Value::as_str).unwrap_or("").to_owned();
                obj.insert("expected".to_owned(), json!(exp));
                obj.insert("passed".to_owned(), json!(matches_expect(exp, &actual)));
            }
        }
        return base;
    }

    let mut base = parsed[0].clone();
    if let Some(obj) = base.as_object_mut() {
        obj.insert("seeds_run".to_owned(), json!(seeds_run));
        if has_total_steps {
            obj.insert("total_steps".to_owned(), json!(total_steps));
        }

        // Primary schema (TestResultJson): top-level `missing_actions`, `missing_fields`,
        // `actions_total`, `fields_total`, `actions_covered`, `fields_covered`.
        let top_missing_actions = intersect_string_list(
            parsed.iter().map(|r| r.get("missing_actions").and_then(Value::as_array)),
        );
        let top_missing_fields = intersect_string_list(
            parsed.iter().map(|r| r.get("missing_fields").and_then(Value::as_array)),
        );
        if top_missing_actions.is_some() || top_missing_fields.is_some() {
            let ma = top_missing_actions.unwrap_or_default();
            let mf = top_missing_fields.unwrap_or_default();
            let actions_total = obj.get("actions_total").and_then(Value::as_u64).unwrap_or(0);
            let fields_total = obj.get("fields_total").and_then(Value::as_u64).unwrap_or(0);
            let actions_covered = actions_total.saturating_sub(ma.len() as u64);
            let fields_covered = fields_total.saturating_sub(mf.len() as u64);
            let cov_ok = ma.is_empty() && mf.is_empty();
            let strict_failed = !single_seed && coverage != Some("partial") && !cov_ok;
            let expected = expect_override
                .or_else(|| obj.get("expected").and_then(Value::as_str))
                .unwrap_or("ok")
                .to_owned();
            let actual = if strict_failed { "coverage" } else { "ok" };
            let passed = matches_expect(&expected, actual);
            obj.insert("missing_actions".to_owned(), json!(ma));
            obj.insert("missing_fields".to_owned(), json!(mf));
            obj.insert("actions_covered".to_owned(), json!(actions_covered));
            obj.insert("fields_covered".to_owned(), json!(fields_covered));
            obj.insert("expected".to_owned(), json!(expected));
            obj.insert("actual".to_owned(), json!(actual));
            obj.insert("passed".to_owned(), json!(passed));
            if !strict_failed {
                obj.remove("detail");
            }
        }
    }

    // Also support legacy nested `coverage` object if present.
    let covs: Vec<&Value> =
        parsed.iter().filter_map(|r| r.get("coverage").filter(|c| c.is_object())).collect();
    if !covs.is_empty() {
        let missing_actions = intersect_string_list(
            covs.iter().map(|c| c.get("missing_actions").and_then(Value::as_array)),
        );
        let missing_fields = intersect_string_list(
            covs.iter().map(|c| c.get("missing_fields").and_then(Value::as_array)),
        );
        if let Some(cov_obj) = base.get_mut("coverage").and_then(Value::as_object_mut) {
            if let Some(ma) = missing_actions {
                cov_obj.insert("missing_actions".to_owned(), json!(ma));
            }
            if let Some(mf) = missing_fields {
                cov_obj.insert("missing_fields".to_owned(), json!(mf));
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
            // Always copy from read-only CAS blob (never hardlink) so job execution cannot
            // mutate shared CAS blobs or chmod them in place.
            fs::copy(&blob, &dest).map_err(|e| format!("copy {}: {e}", f.path))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode =
                    if matches!(f.kind.as_deref(), Some("exec" | "bin")) { 0o755 } else { 0o644 };
                let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(mode));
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

/// Parses POSIX PAX `'x'` extended header records (`<len> <key>=<value>\n`) and extracts `path=`.
fn parse_pax_path(data: &[u8]) -> Result<Option<String>, String> {
    let mut pos = 0usize;
    let mut found = None;
    while pos < data.len() {
        let Some(sp_rel) = data[pos..].iter().position(|&b| b == b' ') else {
            return Err("malformed PAX header: missing space".to_owned());
        };
        let len_str = std::str::from_utf8(&data[pos..pos + sp_rel])
            .map_err(|_| "malformed PAX header: non-UTF8 length".to_owned())?;
        let rec_len: usize =
            len_str.parse().map_err(|_| format!("malformed PAX header length '{len_str}'"))?;
        if rec_len == 0 || pos + rec_len > data.len() || rec_len <= sp_rel + 1 {
            return Err("malformed PAX header: record length out of bounds".to_owned());
        }
        let kv_slice = &data[pos + sp_rel + 1..pos + rec_len];
        let kv_trimmed = kv_slice.strip_suffix(b"\n").unwrap_or(kv_slice);
        if let Some(eq) = kv_trimmed.iter().position(|&b| b == b'=')
            && &kv_trimmed[..eq] == b"path"
        {
            let val = std::str::from_utf8(&kv_trimmed[eq + 1..])
                .map_err(|_| "invalid UTF-8 in PAX path".to_owned())?;
            if val.contains('\0') {
                return Err("NUL byte in PAX path".to_owned());
            }
            found = Some(val.to_owned());
        }
        pos += rec_len;
    }
    Ok(found)
}

fn extract_tar_safe(buf: &[u8], dest_root: &Path) -> Result<(), String> {
    fs::create_dir_all(dest_root).map_err(|e| format!("mkdir tar dest: {e}"))?;
    let mut offset = 0usize;
    let mut extracted_bytes = 0usize;
    let mut extracted_files = 0usize;
    let mut pending_pax_path: Option<String> = None;

    while offset + 512 <= buf.len() {
        let header = &buf[offset..offset + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let name = read_cstr(&header[0..100]);
        let prefix = read_cstr(&header[345..500]);
        let ustar_rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let size_str = read_cstr(&header[124..136]);
        let size = usize::from_str_radix(size_str.trim(), 8)
            .map_err(|_| format!("invalid tar entry size for '{ustar_rel}'"))?;
        let typeflag = header[156];
        let data_start = offset + 512;
        let data_end = data_start
            .checked_add(size)
            .filter(|&end| end <= buf.len())
            .ok_or_else(|| format!("truncated tar entry '{ustar_rel}'"))?;
        let padded = size.div_ceil(512) * 512;
        offset = data_start + padded;

        if typeflag == b'x' {
            if size > 64 * 1024 {
                return Err("PAX header exceeds 64 KiB limit".to_owned());
            }
            pending_pax_path = parse_pax_path(&buf[data_start..data_end])?;
            continue;
        }

        let rel = pending_pax_path.take().unwrap_or(ustar_rel);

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

fn read_bounded_http_line_with_deadline(
    reader: &mut BufReader<TcpStream>,
    max_bytes: usize,
    too_large_status: u16,
    label: &str,
    deadline: Instant,
) -> Result<(String, usize), (u16, String)> {
    let mut buf = Vec::new();
    loop {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            return Err((408, "request header timeout".to_owned()));
        };
        if rem.is_zero() {
            return Err((408, "request header timeout".to_owned()));
        }
        let _ = reader.get_ref().set_read_timeout(Some(rem));
        let avail = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                return Err((408, "request header timeout".to_owned()));
            }
            Err(e) => return Err((400, format!("read {label}: {e}"))),
        };
        if avail.is_empty() {
            break;
        }
        if let Some(nl_pos) = avail.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if buf.len().saturating_add(take) > max_bytes {
                reader.consume(take);
                return Err((too_large_status, format!("{label} exceeds {max_bytes} byte limit")));
            }
            buf.extend_from_slice(&avail[..take]);
            reader.consume(take);
            break;
        } else {
            let avail_len = avail.len();
            if buf.len().saturating_add(avail_len) > max_bytes {
                reader.consume(avail_len);
                return Err((too_large_status, format!("{label} exceeds {max_bytes} byte limit")));
            }
            buf.extend_from_slice(avail);
            reader.consume(avail_len);
        }
    }
    let n = buf.len();
    let text =
        String::from_utf8(buf).map_err(|e| (400, format!("invalid UTF-8 in {label}: {e}")))?;
    Ok((text, n))
}

fn read_http_headers(reader: &mut BufReader<TcpStream>) -> Result<HttpHead, (u16, String)> {
    read_http_headers_with_timeout(reader, HTTP_HEADER_TIMEOUT)
}

fn read_http_headers_with_timeout(
    reader: &mut BufReader<TcpStream>,
    timeout: Duration,
) -> Result<HttpHead, (u16, String)> {
    let deadline = Instant::now() + timeout;
    let (req_line, n) = read_bounded_http_line_with_deadline(
        reader,
        MAX_HTTP_REQUEST_LINE_BYTES,
        414,
        "request line",
        deadline,
    )?;
    if n == 0 {
        return Err((400, "empty request".to_owned()));
    }
    let mut parts = req_line.trim_end_matches(['\r', '\n']).split_whitespace();
    let method = parts.next().ok_or((400, "missing method".to_owned()))?.to_owned();
    let path = parts.next().ok_or((400, "missing path".to_owned()))?.to_owned();

    let mut headers = HashMap::new();
    let mut header_count = 0usize;
    let mut total_header_bytes = 0usize;
    let mut content_length: Option<usize> = None;
    let mut has_transfer_encoding = false;

    loop {
        let remaining = MAX_HTTP_HEADER_BYTES.saturating_sub(total_header_bytes);
        let (line, read) = read_bounded_http_line_with_deadline(
            reader,
            remaining.max(2),
            431,
            "header",
            deadline,
        )?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        total_header_bytes = total_header_bytes.saturating_add(read);
        if total_header_bytes > MAX_HTTP_HEADER_BYTES {
            return Err((431, "request headers exceed 64 KiB limit".to_owned()));
        }
        header_count += 1;
        if header_count > MAX_HTTP_HEADERS {
            return Err((431, "too many headers".to_owned()));
        }
        let Some((k, v)) = line.split_once(':') else {
            return Err((400, "malformed header line".to_owned()));
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_owned();
        if key == "transfer-encoding" {
            has_transfer_encoding = true;
        }
        if key == "content-length" {
            let parsed = val
                .parse::<usize>()
                .map_err(|_| (400, format!("invalid Content-Length header: '{val}'")))?;
            if let Some(prev) = content_length
                && prev != parsed
            {
                return Err((400, "conflicting Content-Length headers".to_owned()));
            }
            content_length = Some(parsed);
        }
        headers.insert(key, val);
    }

    Ok(HttpHead { method, path, headers, content_length, has_transfer_encoding })
}

fn read_http_body(
    stream: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    head: &HttpHead,
) -> Result<Vec<u8>, (u16, String)> {
    if head.has_transfer_encoding {
        return Err((501, "Transfer-Encoding is not supported; send Content-Length".to_owned()));
    }

    let content_len = head.content_length.unwrap_or(0);
    let max_allowed = if head.path.starts_with("/cas/") || head.path.starts_with("/v1/artifacts") {
        MAX_ARTIFACT_BYTES
    } else {
        MAX_JSON_BODY_BYTES
    };
    if content_len > max_allowed {
        return Err((413, format!("payload too large ({content_len} > {max_allowed})")));
    }

    if head.headers.get("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let _ = stream.flush();
    }

    if content_len == 0 {
        return Ok(Vec::new());
    }

    // Read body incrementally rather than eagerly allocating `vec![0u8; content_len]`.
    let mut body = Vec::with_capacity(content_len.min(64 * 1024));
    let mut limited = reader.take(content_len as u64);
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let n = limited.read(&mut chunk).map_err(|e| (400, format!("read body: {e}")))?;
        if n == 0 {
            break;
        }
        if body.len().saturating_add(n) > max_allowed {
            return Err((413, format!("payload exceeded {max_allowed} bytes")));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    if body.len() != content_len {
        return Err((
            400,
            format!("truncated request body: expected {content_len} bytes, got {}", body.len()),
        ));
    }

    Ok(body)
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
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        411 => "Length Required",
        413 => "Payload Too Large",
        414 => "URI Too Long",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_peer_url_blocks_link_local_and_invalid_urls() {
        assert_eq!(validate_peer_url("http://127.0.0.1:7420/").unwrap(), "http://127.0.0.1:7420");
        assert_eq!(validate_peer_url("http://[::1]:7420").unwrap(), "http://[::1]:7420");
        assert_eq!(
            validate_peer_url("https://mac-studio.local:7420").unwrap(),
            "https://mac-studio.local:7420"
        );
        for bad in [
            "",
            "ftp://127.0.0.1:7420",
            "http://169.254.169.254:80",
            "http://169.254.0.1:7420",
            "http://[fe80::1]:7420",
            "http://[::ffff:169.254.169.254]:80",
            "http://[::ffff:0.1.2.3]:80",
            "http://[::169.254.169.254]:80",
            "http://[64:ff9b::169.254.169.254]:80",
            "http://[64:ff9b:1::169.254.169.254]:80",
            "http://[::ffff:0:169.254.169.254]:80",
            "http://[::ffff:0:0.1.2.3]:80",
            "http://[fd00:ec2::254]:80",
            "http://0.0.0.0:7420",
            "http://0.1.2.3:7420",
            "http://2852039166:80",
            "http://0xa9fea9fe:80",
            "http://0xa9.0xfe.0xa9.0xfe:80",
            "http://0251.0376.0251.0376:80",
            "http://0177.0.0.1:7420",
            "http://169.254.43518:80",
            "http://user:pass@127.0.0.1:7420",
            "http://127.0.0.1:7420/extra",
            "http://127.0.0.1:7420?q=1",
            "http://127.0.0.1:0",
        ] {
            assert!(validate_peer_url(bad).is_err(), "expected rejection for `{bad}`");
        }
    }

    #[test]
    fn safe_peer_resolver_blocks_dns_rebinding_at_dial_time() {
        use std::sync::atomic::AtomicUsize;
        use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};

        #[derive(Debug)]
        struct RebindingResolver {
            calls: AtomicUsize,
            safe_addr: SocketAddr,
            evil_addr: SocketAddr,
        }

        impl Resolver for RebindingResolver {
            fn resolve(
                &self,
                _uri: &ureq::http::Uri,
                _config: &ureq::config::Config,
                _timeout: ureq::unversioned::transport::NextTimeout,
            ) -> Result<ResolvedSocketAddrs, ureq::Error> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                let mut addrs = self.empty();
                addrs.push(if n == 0 { self.safe_addr } else { self.evil_addr });
                Ok(addrs)
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let safe_addr = listener.local_addr().unwrap();
        let server_thread = thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        });

        let resolver = SafePeerResolver(RebindingResolver {
            calls: AtomicUsize::new(0),
            safe_addr,
            evil_addr: "169.254.169.254:80".parse().unwrap(),
        });
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(2)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        let agent = ureq::Agent::with_parts(
            config,
            ureq::unversioned::transport::DefaultConnector::default(),
            resolver,
        );

        // First call resolves to safe loopback address -> succeeds.
        let mut ok_resp = agent.get("http://rebind.example:80/first").call().unwrap();
        assert_eq!(ok_resp.status().as_u16(), 200);
        assert_eq!(ok_resp.body_mut().read_to_string().unwrap(), "ok");
        let _ = server_thread.join();

        // Second call simulates DNS rebinding to 169.254.169.254 -> blocked by SafePeerResolver!
        let err = agent
            .get("http://rebind.example:80/second")
            .call()
            .expect_err("rebound blocked IP must fail at dial time");
        let msg = err.to_string();
        assert!(msg.contains("blocked peer IP"), "expected blocked peer IP error, got: {msg}");

        // Also verify AWS IPv6 IMDS fd00:ec2::254 is blocked even if returned by DNS.
        let imds_resolver = SafePeerResolver(RebindingResolver {
            calls: AtomicUsize::new(1),
            safe_addr,
            evil_addr: "[fd00:ec2::254]:80".parse().unwrap(),
        });
        let imds_agent = ureq::Agent::with_parts(
            ureq::Agent::config_builder().max_redirects(0).build(),
            ureq::unversioned::transport::DefaultConnector::default(),
            imds_resolver,
        );
        let imds_err = imds_agent
            .get("http://imds.example:80/")
            .call()
            .expect_err("AWS IPv6 IMDS must be blocked");
        assert!(imds_err.to_string().contains("blocked peer IP"));
    }

    #[test]
    fn aggregate_shard_results_intersects_top_level_coverage_and_picks_lowest_seed() {
        let s1 = ShardResponse {
            exit_code: 1,
            result: Some(json!({
                "passed": false,
                "expected": "ok",
                "actual": "coverage",
                "seeds_run": 10,
                "failed_seed": null,
                "actions_total": 2,
                "actions_covered": 1,
                "fields_total": 2,
                "fields_covered": 1,
                "missing_actions": ["dec"],
                "missing_fields": ["b"],
                "detail": "missing actions: [dec]",
            })),
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 5,
            runner_id: "n1".into(),
        };
        let s2 = ShardResponse {
            exit_code: 1,
            result: Some(json!({
                "passed": false,
                "expected": "ok",
                "actual": "coverage",
                "seeds_run": 10,
                "failed_seed": null,
                "actions_total": 2,
                "actions_covered": 1,
                "fields_total": 2,
                "fields_covered": 1,
                "missing_actions": ["inc"],
                "missing_fields": ["a"],
                "detail": "missing actions: [inc]",
            })),
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 5,
            runner_id: "n2".into(),
        };
        assert!(!is_semantic_shard_failure(&s1));
        assert!(!is_semantic_shard_failure(&s2));
        let merged = aggregate_shard_results(&[s1.clone(), s2], false, Some("strict"), None);
        assert_eq!(merged["passed"], json!(true));
        assert_eq!(merged["actual"], json!("ok"));
        assert_eq!(merged["seeds_run"], json!(20));
        assert_eq!(merged["actions_covered"], json!(2));
        assert_eq!(merged["fields_covered"], json!(2));
        assert_eq!(merged["missing_actions"], json!([]));
        assert_eq!(merged["missing_fields"], json!([]));

        // R2-CLI-13: single_seed or coverage=partial must NOT fail strict coverage gate!
        let partial =
            aggregate_shard_results(std::slice::from_ref(&s1), false, Some("partial"), None);
        assert_eq!(partial["actual"], json!("ok"));
        assert_eq!(partial["passed"], json!(true));

        let single = aggregate_shard_results(std::slice::from_ref(&s1), true, Some("strict"), None);
        assert_eq!(single["actual"], json!("ok"));
        assert_eq!(single["passed"], json!(true));

        let strict_fail =
            aggregate_shard_results(std::slice::from_ref(&s1), false, Some("strict"), None);
        assert_eq!(strict_fail["actual"], json!("coverage"));
        assert_eq!(strict_fail["passed"], json!(false));

        let expect_cov = aggregate_shard_results(
            std::slice::from_ref(&s1),
            false,
            Some("strict"),
            Some("coverage"),
        );
        assert_eq!(expect_cov["actual"], json!("coverage"));
        assert_eq!(expect_cov["expected"], json!("coverage"));
        assert_eq!(expect_cov["passed"], json!(true));
    }

    #[cfg(unix)]
    #[test]
    fn terminate_child_group_kills_sigterm_ignoring_grandchild_without_hanging_pipes() {
        use std::os::unix::process::CommandExt as _;

        // Leader spawns a grandchild that ignores SIGTERM and holds stdout open for 30s,
        // while the leader itself exits immediately on SIGTERM.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "(trap '' TERM; sleep 30) & wait"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
        let mut child = cmd.spawn().expect("spawn sh");
        let pid = child.id() as i32;
        let stdout = child.stdout.take().unwrap();
        let out_handle = thread::spawn(move || read_capped_stream(stdout, 1024));
        // Give shell a moment to spawn the grandchild.
        thread::sleep(Duration::from_millis(80));
        let started = Instant::now();
        terminate_child_group(&mut child, pid);
        let _ = out_handle.join().expect("pipe reader must not hang");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "terminate_child_group took too long ({:?}) — grandchild leaked?",
            started.elapsed()
        );
    }

    #[test]
    fn read_http_headers_enforces_wall_clock_deadline_with_408() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client_handle = thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            let _ = s.write_all(b"GET /health HTTP/1.1\r\n");
            let _ = s.flush();
            // Drip 1 header every 60ms so per-read timeout wouldn't fire unless wall-clock deadline is enforced.
            for i in 0..10 {
                thread::sleep(Duration::from_millis(60));
                if s.write_all(format!("X-Slow-{i}: v\r\n").as_bytes()).is_err() {
                    break;
                }
                let _ = s.flush();
            }
        });
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let err = read_http_headers_with_timeout(&mut reader, Duration::from_millis(200))
            .expect_err("slowloris headers must time out");
        assert_eq!(err.0, 408, "expected 408 Request Timeout, got {err:?}");
        let _ = client_handle.join();
    }

    #[test]
    fn extract_tar_safe_supports_pax_long_paths() {
        let long_path = format!("a/{}/leaf.txt", "deep_segment_".repeat(12));
        assert!(long_path.len() > 120);
        let payload = b"hello pax";

        // Build PAX extended header ('x') + ustar regular file header ('0').
        let mut tar = Vec::new();
        let rec_body = format!(" path={long_path}\n");
        let len_guess = rec_body.len() + 1;
        let digits = len_guess.to_string().len();
        let total = rec_body.len() + digits;
        let final_len = if total.to_string().len() > digits { total + 1 } else { total };
        let rec = format!("{final_len}{rec_body}");

        let write_hdr = |out: &mut Vec<u8>, name: &str, tf: u8, size: usize| {
            let mut h = [0u8; 512];
            let nb = name.as_bytes();
            let n = nb.len().min(100);
            h[..n].copy_from_slice(&nb[..n]);
            h[100..108].copy_from_slice(b"0000644\0");
            h[108..116].copy_from_slice(b"0000000\0");
            h[116..124].copy_from_slice(b"0000000\0");
            let sz = format!("{size:011o}\0");
            h[124..136].copy_from_slice(sz.as_bytes());
            h[136..148].copy_from_slice(b"00000000000\0");
            h[148..156].fill(b' ');
            h[156] = tf;
            h[257..263].copy_from_slice(b"ustar\0");
            h[263..265].copy_from_slice(b"00");
            let ck: u32 = h.iter().map(|&b| u32::from(b)).sum();
            h[148..156].copy_from_slice(format!("{ck:06o}\0 ").as_bytes());
            out.extend_from_slice(&h);
        };

        write_hdr(&mut tar, "PaxHeaders/path", b'x', rec.len());
        tar.extend_from_slice(rec.as_bytes());
        tar.resize(tar.len() + (512 - (rec.len() % 512)) % 512, 0);

        write_hdr(&mut tar, "truncated_short_name", b'0', payload.len());
        tar.extend_from_slice(payload);
        tar.resize(tar.len() + (512 - (payload.len() % 512)) % 512, 0);
        tar.resize(tar.len() + 1024, 0);

        let dest = tempfile::tempdir().unwrap();
        extract_tar_safe(&tar, dest.path()).unwrap();
        assert_eq!(fs::read(dest.path().join(&long_path)).unwrap(), payload);
        assert!(!dest.path().join("truncated_short_name").exists());
    }

    #[test]
    fn gossip_table_caps_peers_at_256() {
        let tmp = tempfile::tempdir().unwrap();
        let make_peer = |id: &str, port: u16| PeerRecord {
            node_id: id.to_owned(),
            url: format!("http://127.0.0.1:{port}"),
            incarnation: 1,
            status: PeerStatus::Alive,
            drained: false,
            capabilities: NodeCapabilities::default(),
            telemetry: NodeTelemetry { slots: 4, active_jobs: 0, updated_at_ms: 1 },
            last_seen_ms: 1,
        };
        let mut tbl = GossipTable::new(make_peer("self-node", 7420), tmp.path().join("peers.json"));
        let incoming: Vec<PeerRecord> =
            (1..=300).map(|i| make_peer(&format!("peer-{i}"), 10_000 + i as u16)).collect();
        tbl.merge(&incoming, 100);
        assert_eq!(tbl.snapshot().len(), MAX_GOSSIP_PEERS);
    }

    #[test]
    fn r4_c_02_shard_failure_and_aggregation_fail_closed() {
        let ok_shard = ShardResponse {
            exit_code: 0,
            result: Some(json!({
                "passed": true,
                "expected": "ok",
                "actual": "ok",
                "seeds_run": 10,
                "failed_seed": null,
                "actions_total": 1,
                "actions_covered": 1,
                "fields_total": 1,
                "fields_covered": 1,
                "missing_actions": [],
                "missing_fields": [],
            })),
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 10,
            runner_id: "n1".to_owned(),
        };
        let crashed_shard = ShardResponse {
            exit_code: 124,
            result: None,
            stdout: String::new(),
            stderr: "shard timed out".to_owned(),
            elapsed_ms: 5000,
            runner_id: "n2".to_owned(),
        };
        let cancelled_shard = ShardResponse {
            exit_code: 143,
            result: None,
            stdout: String::new(),
            stderr: "shard cancelled".to_owned(),
            elapsed_ms: 50,
            runner_id: "n2".to_owned(),
        };
        let pre_seed_err_shard = ShardResponse {
            exit_code: 1,
            result: Some(json!({
                "passed": false,
                "expected": "ok",
                "actual": "error",
                "seeds_run": 0,
                "failed_seed": null,
                "detail": "worker failed to boot",
            })),
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 5,
            runner_id: "n2".to_owned(),
        };
        let seed_fail_shard = ShardResponse {
            exit_code: 1,
            result: Some(json!({
                "passed": false,
                "expected": "ok",
                "actual": "invariant(Safety)",
                "seeds_run": 3,
                "failed_seed": 2,
                "detail": "invariant Safety violated",
            })),
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 12,
            runner_id: "n1".to_owned(),
        };

        assert!(!is_semantic_shard_failure(&ok_shard));
        assert!(is_semantic_shard_failure(&crashed_shard));
        assert!(is_semantic_shard_failure(&pre_seed_err_shard));
        assert!(is_semantic_shard_failure(&seed_fail_shard));

        // 1. Passing shard + crashed unparsed shard must fail closed (never pass!).
        let m1 = aggregate_shard_results(&[ok_shard.clone(), crashed_shard], false, None, None);
        assert_eq!(m1["passed"], json!(false));
        assert_eq!(m1["actual"], json!("error"));
        assert!(m1["detail"].as_str().unwrap_or("").contains("shard timed out"));

        // 2. Passing shard + cancelled shard (no winning failure) must also fail closed.
        let m2 = aggregate_shard_results(
            &[ok_shard.clone(), cancelled_shard.clone()],
            false,
            None,
            None,
        );
        assert_eq!(m2["passed"], json!(false));
        assert_eq!(m2["actual"], json!("error"));

        // 3. Passing shard + pre-seed error (actual == "error", failed_seed: None) must fail closed.
        let m3 =
            aggregate_shard_results(&[ok_shard, pre_seed_err_shard.clone()], false, None, None);
        assert_eq!(m3["passed"], json!(false));
        assert_eq!(m3["actual"], json!("error"));
        assert!(m3["detail"].as_str().unwrap_or("").contains("worker failed to boot"));

        // 4. Lower-seed semantic failure + cancelled sibling (exit 143) preserves the winning failure.
        let m4 =
            aggregate_shard_results(&[seed_fail_shard, cancelled_shard.clone()], false, None, None);
        assert_eq!(m4["passed"], json!(false));
        assert_eq!(m4["actual"], json!("invariant(Safety)"));
        assert_eq!(m4["failed_seed"], json!(2));

        // 5. Pre-seed error + cancelled sibling preserves the pre-seed error detail.
        let m5 = aggregate_shard_results(&[pre_seed_err_shard, cancelled_shard], false, None, None);
        assert_eq!(m5["passed"], json!(false));
        assert_eq!(m5["actual"], json!("error"));
        assert!(m5["detail"].as_str().unwrap_or("").contains("worker failed to boot"));
    }

    #[test]
    fn r4_c_04_exec_cmd_validation_auto_symmetry_and_max_memory() {
        let base =
            |raw: Value| parse_exec_cmd_request(&serde_json::to_vec(&raw).unwrap(), Some("check"));

        let ok = base(json!({ "spec": "a.spock", "auto_symmetry": true, "max_memory": "256M" }))
            .expect("valid auto_symmetry + max_memory");
        assert!(ok.auto_symmetry);
        assert_eq!(ok.max_memory.as_deref(), Some("256M"));

        for bad in [
            json!({ "spec": "a.spock", "auto_symmetry": true, "exact": true }),
            json!({ "spec": "a.spock", "auto_symmetry": true, "symbolic": true }),
            json!({ "spec": "a.spock", "max_memory": "-64M" }),
            json!({ "spec": "a.spock", "max_memory": "64M\n--exact" }),
            json!({ "spec": "a.spock", "max_memory": "not_a_size" }),
        ] {
            assert!(base(bad.clone()).is_err(), "expected validation error for {bad}");
        }
    }

    #[test]
    fn r4_c_08_gossip_incarnation_bounds_and_active_conn_drop_guard() {
        let tmp = tempfile::tempdir().unwrap();
        let make_peer = |id: &str, port: u16, inc: u64, status: PeerStatus| PeerRecord {
            node_id: id.to_owned(),
            url: format!("http://127.0.0.1:{port}"),
            incarnation: inc,
            status,
            drained: false,
            capabilities: NodeCapabilities::default(),
            telemetry: NodeTelemetry { slots: 4, active_jobs: 0, updated_at_ms: 1 },
            last_seen_ms: 1,
        };

        // Persisted incarnation >= MAX_GOSSIP_INCARNATION (including u64::MAX) must be ignored/reset
        // so a persisted ceiling value can never wedge restarts.
        let peers_file = tmp.path().join("peers.json");
        let persisted = PersistedPeers {
            version: MESH_PROTOCOL_VERSION,
            incarnation: u64::MAX,
            peers: vec![
                make_peer("bad-max", 7421, u64::MAX, PeerStatus::Alive),
                make_peer("bad-suspect-ceil", 7426, MAX_GOSSIP_INCARNATION, PeerStatus::Suspect),
            ],
        };
        fs::write(&peers_file, serde_json::to_vec(&persisted).unwrap()).unwrap();
        let mut tbl =
            GossipTable::new(make_peer("self-node", 7420, 1, PeerStatus::Alive), peers_file);
        assert_eq!(tbl.self_record().incarnation, 1);
        assert!(tbl.get_peer("bad-max").is_none());
        assert!(tbl.get_peer("bad-suspect-ceil").is_none());

        // Incoming gossip with incarnation == 0 or u64::MAX, or non-Alive at >= MAX_GOSSIP_INCARNATION,
        // must be ignored (including SWIM refutation).
        let changed = tbl.merge(
            &[
                make_peer("peer-zero", 7422, 0, PeerStatus::Alive),
                make_peer("peer-max", 7423, u64::MAX, PeerStatus::Alive),
                make_peer("self-node", 7420, u64::MAX, PeerStatus::Dead),
                make_peer("self-node", 7420, MAX_GOSSIP_INCARNATION, PeerStatus::Suspect),
            ],
            100,
        );
        assert!(!changed);
        assert_eq!(tbl.self_record().incarnation, 1);
        assert!(tbl.get_peer("peer-zero").is_none());
        assert!(tbl.get_peer("peer-max").is_none());
        assert!(!tbl.mark_direct_contact(&make_peer("peer-zero", 7422, 0, PeerStatus::Alive), 100));
        assert!(
            !tbl.mark_direct_contact(
                &make_peer("peer-max", 7423, u64::MAX, PeerStatus::Alive),
                100
            )
        );

        // SWIM refutation at MAX_GOSSIP_INCARNATION - 1 bumps to MAX_GOSSIP_INCARNATION (never u64::MAX),
        // remains accepted by peers, and drain toggles stay capped at MAX_GOSSIP_INCARNATION.
        let mut tbl2 = GossipTable::new(
            make_peer("self-2", 7425, 1, PeerStatus::Alive),
            tmp.path().join("p2.json"),
        );
        let refut = tbl2.merge(
            &[make_peer("self-2", 7425, MAX_GOSSIP_INCARNATION - 1, PeerStatus::Suspect)],
            200,
        );
        assert!(refut);
        assert_eq!(tbl2.self_record().incarnation, MAX_GOSSIP_INCARNATION);
        assert_eq!(tbl2.self_record().status, PeerStatus::Alive);
        tbl2.update_self_telemetry(0, Some(true));
        assert_eq!(tbl2.self_record().incarnation, MAX_GOSSIP_INCARNATION);
        // Another peer must still accept self-2's Alive record at MAX_GOSSIP_INCARNATION!
        assert!(tbl.mark_direct_contact(&tbl2.self_record(), 210));
        assert_eq!(tbl.get_peer("self-2").unwrap().incarnation, MAX_GOSSIP_INCARNATION);

        // ActiveConnGuard decrements `active_conns` even if the connection handler panics.
        let mut opts = MeshOptions::with_defaults("127.0.0.1:0".to_owned(), "tok".to_owned());
        opts.node_id = "guard-node".to_owned();
        opts.state_dir = tmp.path().join("guard-state");
        let state = Arc::new(MeshState {
            opts,
            advertise_url: "http://127.0.0.1:7420".to_owned(),
            table: RwLock::new(tbl2),
            active_jobs: AtomicU32::new(0),
            active_shards: Mutex::new(HashMap::new()),
            jobs: RwLock::new(VecDeque::new()),
            job_cancels: Mutex::new(HashMap::new()),
            job_remote_shards: Mutex::new(HashMap::new()),
            findings_lock: Mutex::new(()),
            active_conns: AtomicU32::new(0),
            job_seq: AtomicU64::new(1),
            shutdown: AtomicBool::new(false),
        });
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = ActiveConnGuard::try_acquire(&state).expect("acquire");
            assert_eq!(state.active_conns.load(Ordering::SeqCst), 1);
            panic!("simulated handler panic");
        }));
        assert!(res.is_err());
        assert_eq!(
            state.active_conns.load(Ordering::SeqCst),
            0,
            "ActiveConnGuard must release slot on unwind"
        );
    }

    #[test]
    fn r5_d_02_missing_json_result_fails_closed_even_with_exit_zero() {
        let ok_shard = ShardResponse {
            runner_id: "node-a".to_owned(),
            exit_code: 0,
            result: Some(json!({
                "name": "t",
                "passed": true,
                "actual": "ok",
                "seeds_run": 10,
                "total_steps": 20,
            })),
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 5,
        };
        let empty_exit0 = ShardResponse {
            runner_id: "node-b".to_owned(),
            exit_code: 0,
            result: None,
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 5,
        };
        assert!(
            is_semantic_shard_failure(&empty_exit0),
            "shard with result: None and exit_code 0 must be treated as failure"
        );
        let merged = aggregate_shard_results(&[ok_shard.clone(), empty_exit0], false, None, None);
        assert_eq!(
            merged["passed"],
            json!(false),
            "exit 0 missing JSON must fail closed: {merged}"
        );
        assert_eq!(merged["actual"], json!("error"));

        // Killed shard (exit 143) WITHOUT a winning failure must ALSO fail closed.
        let sigterm_shard = ShardResponse {
            runner_id: "node-c".to_owned(),
            exit_code: 143,
            result: None,
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 5,
        };
        let merged_cancel =
            aggregate_shard_results(&[ok_shard, sigterm_shard.clone()], false, None, None);
        assert_eq!(
            merged_cancel["passed"],
            json!(false),
            "SIGTERM shard without winning failure must fail closed: {merged_cancel}"
        );
        assert_eq!(merged_cancel["actual"], json!("error"));

        // Killed shard (exit 143) WITH a real winning failure preserves the winning counterexample.
        let winning_fail = ShardResponse {
            runner_id: "node-a".to_owned(),
            exit_code: 1,
            result: Some(json!({
                "name": "t",
                "passed": false,
                "actual": "invariant(ok)",
                "failed_seed": 7,
                "seeds_run": 8,
            })),
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 5,
        };
        let merged_win = aggregate_shard_results(&[winning_fail, sigterm_shard], false, None, None);
        assert_eq!(merged_win["passed"], json!(false));
        assert_eq!(merged_win["actual"], json!("invariant(ok)"));
        assert_eq!(merged_win["failed_seed"], json!(7));
    }
}
