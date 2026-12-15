//! `spock daemon`: long-lived local Spock daemon speaking JSON-RPC 2.0 (`jsonrpc-core`) over a
//! Unix domain socket (or `--stdio`) with warm Cranelift JIT model caching, `notify`
//! background file-watching pre-warming, trace generation, and live trace/drive sessions.

pub mod client;
pub mod mesh;
pub mod protocol;
pub mod server;

use std::path::PathBuf;

/// Returns the default Unix domain socket path for `spock daemon`.
///
/// Precedence:
/// 1. `SPOCK_DAEMON_SOCKET` environment variable (explicit override)
/// 2. `$XDG_RUNTIME_DIR/spockd.sock` (Linux systemd / XDG)
/// 3. `<temp_dir>/spockd-<uid>.sock` (macOS / fallback)
pub fn default_socket_path() -> PathBuf {
    if let Ok(p) = std::env::var("SPOCK_DAEMON_SOCKET") {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("spockd.sock");
        }
    }
    #[cfg(unix)]
    let uid = unsafe { libc::geteuid() };
    #[cfg(not(unix))]
    let uid: u32 = 0;
    std::env::temp_dir().join(format!("spockd-{uid}.sock"))
}
