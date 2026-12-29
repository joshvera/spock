//! `spock daemon`: long-lived local Spock daemon speaking JSON-RPC 2.0 (`jsonrpc-core`) over a
//! Unix domain socket (or `--stdio`) with warm Cranelift JIT model caching, `notify`
//! background file-watching pre-warming, trace generation, and live trace/drive sessions.

pub mod client;
#[cfg(all(target_os = "linux", not(target_env = "musl")))]
pub mod cuda;
pub mod mesh;
pub mod protocol;
pub mod server;

use std::{
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

#[cfg(unix)]
use std::os::unix::net::UnixStream;

static SECRET_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Returns the default Unix domain socket path for `spock daemon`.
///
/// Precedence:
/// 1. `SPOCK_DAEMON_SOCKET` environment variable (explicit override)
/// 2. `$XDG_RUNTIME_DIR/spock/spockd.sock` (Linux systemd / XDG)
/// 3. `<temp_dir>/spockd-<uid>/spockd.sock` (macOS / fallback, inside a `0o700` per-user dir)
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
            return PathBuf::from(trimmed).join("spock").join("spockd.sock");
        }
    }
    #[cfg(unix)]
    let uid = unsafe { libc::geteuid() };
    #[cfg(not(unix))]
    let uid: u32 = 0;
    std::env::temp_dir().join(format!("spockd-{uid}")).join("spockd.sock")
}

/// Atomically writes sensitive data (tokens, keys, peer configs) with mode `0o600` inside a
/// `0o700` directory, using `O_CREAT | O_EXCL` (`create_new(true)`) so the file is never world-
/// or group-readable at any point in its lifecycle. Propagates all permission errors.
pub fn write_secret_file_0600(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent =
        path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));

    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};

        if fs::symlink_metadata(parent).is_err() {
            fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
        }
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;

        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("secret");
        let pid = std::process::id();
        let mut last_err = None;
        for _ in 0..16 {
            let seq = SECRET_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp_path = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));
            match fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&tmp_path) {
                Ok(mut file) => {
                    let res = (|| -> io::Result<()> {
                        file.write_all(bytes)?;
                        file.flush()?;
                        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
                        drop(file);
                        fs::rename(&tmp_path, path)?;
                        Ok(())
                    })();
                    if res.is_err() {
                        let _ = fs::remove_file(&tmp_path);
                    }
                    return res;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    last_err = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| {
            io::Error::new(io::ErrorKind::AlreadyExists, "failed to allocate temp secret file")
        }))
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(parent)?;
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("secret");
        let seq = SECRET_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
        let mut file = fs::OpenOptions::new().create_new(true).write(true).open(&tmp_path)?;
        let res = (|| -> io::Result<()> {
            file.write_all(bytes)?;
            file.flush()?;
            drop(file);
            let _ = fs::remove_file(path);
            fs::rename(&tmp_path, path)?;
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        res
    }
}

/// Ensures the parent directory for a daemon Unix socket exists, is not a symlink, is owned by
/// the current effective UID, and has safe permissions:
/// - For the default per-user socket directory (or newly created directories), strictly requires
///   `0o700` (`mode & 0o077 == 0`).
/// - For an explicit user-supplied `--socket` directory that already exists (e.g. a `0o755`
///   tempdir), refuses symlinks, foreign ownership, and group/world write bits (`mode & 0o022 != 0`).
#[cfg(unix)]
pub fn ensure_secure_socket_dir(socket_path: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};

    let Some(parent) = socket_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Err(format!("socket path {} has no parent directory", socket_path.display()));
    };
    let euid = unsafe { libc::geteuid() };
    let is_default_dir = default_socket_path().parent() == Some(parent);

    let created = match fs::symlink_metadata(parent) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|err| format!("create socket dir {}: {err}", parent.display()))?;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
                .map_err(|err| format!("chmod 0700 {}: {err}", parent.display()))?;
            true
        }
        Err(e) => {
            return Err(format!("stat socket dir {}: {e}", parent.display()));
        }
        Ok(_) => false,
    };

    let meta = fs::symlink_metadata(parent)
        .map_err(|e| format!("stat socket dir {}: {e}", parent.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("refusing symlinked socket directory {}", parent.display()));
    }
    if !meta.is_dir() {
        return Err(format!("socket parent {} is not a directory", parent.display()));
    }
    if meta.uid() != euid {
        return Err(format!(
            "socket directory {} is owned by uid {} (expected {euid})",
            parent.display(),
            meta.uid()
        ));
    }
    let mode = meta.mode() & 0o7777;
    if (is_default_dir || created) && (mode & 0o077) != 0 {
        return Err(format!(
            "socket directory {} has insecure permissions {:04o} (expected 0700)",
            parent.display(),
            mode
        ));
    }
    if (mode & 0o022) != 0 {
        return Err(format!(
            "socket directory {} is group/world-writable ({:04o})",
            parent.display(),
            mode
        ));
    }
    Ok(())
}

/// Verifies that the peer on a connected Unix domain socket has the same effective UID as the
/// current process (`getpeereid` on macOS/BSD, `SO_PEERCRED` on Linux).
#[cfg(unix)]
pub fn verify_peer_uid(stream: &UnixStream) -> Result<(), String> {
    use std::os::unix::io::AsRawFd as _;

    let my_uid = unsafe { libc::geteuid() };
    let fd = stream.as_raw_fd();

    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
    ))]
    {
        let mut peer_uid: libc::uid_t = 0;
        let mut peer_gid: libc::gid_t = 0;
        let rc = unsafe { libc::getpeereid(fd, &mut peer_uid, &mut peer_gid) };
        if rc != 0 {
            return Err(format!("getpeereid failed: {}", io::Error::last_os_error()));
        }
        if peer_uid != my_uid {
            return Err(format!(
                "refusing Unix socket peer with uid {peer_uid} (expected {my_uid})"
            ));
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast::<libc::c_void>(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(format!("getsockopt(SO_PEERCRED) failed: {}", io::Error::last_os_error()));
        }
        if cred.uid != my_uid {
            return Err(format!(
                "refusing Unix socket peer with uid {} (expected {my_uid})",
                cred.uid
            ));
        }
        Ok(())
    }

    #[cfg(not(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
        target_os = "linux",
        target_os = "android",
    )))]
    {
        let _ = (my_uid, fd);
        Ok(())
    }
}
