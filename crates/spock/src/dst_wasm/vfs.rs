//! Extension 1: Virtual Fault-Injecting POSIX Filesystem for WASI Preview 1.
//!
//! Exposes a hermetic in-memory root directory `/` at preopened `fd = 3` with separate
//! `dirty` (volatile) and `durable` (`fsync`-committed) layers per file.
//!
//! - `fd_write` / `fd_pwrite` / `fd_filestat_set_size` mutate `dirty`.
//! - `fd_sync` / `fd_datasync` commit `dirty` -> `durable`.
//! - `power_loss()` discards ALL unsynced `dirty` state across the entire VFS, reverting
//!   every file to its last `fsync`'d `durable` state.
//! - `inject_write_err_countdown` injects real POSIX `EIO` (`errno = 29`) on the Nth write.

use std::{collections::BTreeMap, fs, path::Path, sync::Arc};

use anyhow::{Context as _, Result};

// WASI Preview 1 errno constants.
pub const ESUCCESS: i32 = 0;
pub const EBADF: i32 = 8;
pub const EEXIST: i32 = 20;
pub const EINVAL: i32 = 28;
pub const EIO: i32 = 29;
pub const EISDIR: i32 = 31;
pub const ENOENT: i32 = 44;
pub const ENOSPC: i32 = 51;
pub const ENOTDIR: i32 = 54;
pub const ENOTEMPTY: i32 = 55;

// WASI Preview 1 file types.
pub const FILETYPE_CHARACTER_DEVICE: u8 = 2;
pub const FILETYPE_DIRECTORY: u8 = 3;
pub const FILETYPE_REGULAR_FILE: u8 = 4;

// WASI Preview 1 open flags (`oflags`).
pub const OFLAGS_CREAT: u16 = 1 << 0;
pub const OFLAGS_DIRECTORY: u16 = 1 << 1;
pub const OFLAGS_EXCL: u16 = 1 << 2;
pub const OFLAGS_TRUNC: u16 = 1 << 3;

// WASI Preview 1 fd flags (`fdflags`).
pub const FDFLAGS_APPEND: u16 = 1 << 0;

// WASI Preview 1 whence.
pub const WHENCE_SET: u8 = 0;
pub const WHENCE_CUR: u8 = 1;
pub const WHENCE_END: u8 = 2;

/// Preopened root directory fd.
pub const ROOT_FD: i32 = 3;

#[derive(Debug, Clone)]
pub struct VfsNode {
    pub is_dir: bool,
    pub dirty_exists: bool,
    pub dirty_data: Arc<Vec<u8>>,
    pub durable_exists: bool,
    pub durable_data: Arc<Vec<u8>>,
    pub mtime_ns: u64,
}

impl VfsNode {
    fn new_dir(now_ns: u64, durable: bool) -> Self {
        let empty = Arc::new(Vec::new());
        Self {
            is_dir: true,
            dirty_exists: true,
            dirty_data: empty.clone(),
            durable_exists: durable,
            durable_data: empty,
            mtime_ns: now_ns,
        }
    }

    fn new_file(now_ns: u64) -> Self {
        let empty = Arc::new(Vec::new());
        Self {
            is_dir: false,
            dirty_exists: true,
            dirty_data: empty.clone(),
            durable_exists: false,
            durable_data: empty,
            mtime_ns: now_ns,
        }
    }

    fn new_preloaded_file(bytes: Vec<u8>) -> Self {
        let shared = Arc::new(bytes);
        Self {
            is_dir: false,
            dirty_exists: true,
            dirty_data: shared.clone(),
            durable_exists: true,
            durable_data: shared,
            mtime_ns: 1_735_689_600_000_000_000,
        }
    }

    fn sync(&mut self) {
        self.durable_exists = self.dirty_exists;
        if self.dirty_exists {
            self.durable_data = self.dirty_data.clone();
        } else {
            self.durable_data = Arc::new(Vec::new());
        }
    }

    fn revert_to_durable(&mut self) {
        self.dirty_exists = self.durable_exists;
        if self.durable_exists {
            self.dirty_data = self.durable_data.clone();
        } else {
            self.dirty_data = Arc::new(Vec::new());
        }
    }
}

#[derive(Debug, Clone)]
pub struct OpenFd {
    pub path: String,
    pub offset: u64,
    pub append: bool,
    pub is_dir: bool,
}

#[derive(Debug, Clone)]
pub struct VirtualFs {
    pub nodes: BTreeMap<String, VfsNode>,
    pub fds: BTreeMap<i32, OpenFd>,
    pub next_fd: i32,
    /// When `Some(0)`, the next file write fails with `EIO`; decremented on each write.
    pub write_err_countdown: Option<u32>,
    /// When `Some(max_bytes)`, the next file write writes at most `max_bytes` and returns `EIO`.
    pub torn_write_max_bytes: Option<usize>,
    /// Optional disk-space quota in bytes; writes exceeding it fail with `ENOSPC`.
    pub max_bytes: Option<u64>,
    /// Optional ambient write-error chaos probability (0..=100).
    pub chaos_write_err_pct: u8,
    /// Total `fsync` calls performed (observable telemetry).
    pub sync_count: u64,
    /// Total file write calls performed.
    pub write_count: u64,
    /// Total file read calls performed.
    pub read_count: u64,
    /// Total injected `EIO` faults.
    pub ioerr_count: u64,
    /// Total injected `ENOSPC` faults.
    pub enospc_count: u64,
    /// Total injected torn-write faults.
    pub torn_write_count: u64,
    /// Total simulated power-loss crashes.
    pub power_loss_count: u64,
    /// Total injected silent file corruptions.
    pub corrupt_count: u64,
}

impl Default for VirtualFs {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualFs {
    pub fn new() -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert("/".to_owned(), VfsNode::new_dir(0, true));
        let mut fds = BTreeMap::new();
        fds.insert(
            ROOT_FD,
            OpenFd { path: "/".to_owned(), offset: 0, append: false, is_dir: true },
        );
        Self {
            nodes,
            fds,
            next_fd: ROOT_FD + 1,
            write_err_countdown: None,
            torn_write_max_bytes: None,
            max_bytes: None,
            chaos_write_err_pct: 0,
            sync_count: 0,
            write_count: 0,
            read_count: 0,
            ioerr_count: 0,
            enospc_count: 0,
            torn_write_count: 0,
            power_loss_count: 0,
            corrupt_count: 0,
        }
    }

    pub fn total_bytes(&self) -> u64 {
        self.nodes
            .values()
            .filter(|n| n.dirty_exists && !n.is_dir)
            .map(|n| n.dirty_data.len() as u64)
            .sum()
    }

    pub fn dirty_file_count(&self) -> u64 {
        self.nodes
            .values()
            .filter(|n| {
                !n.is_dir && (n.dirty_exists != n.durable_exists || n.dirty_data != n.durable_data)
            })
            .count() as u64
    }

    /// Flip bits in a file's durable & dirty storage to simulate silent on-disk bit-rot.
    pub fn corrupt_file(&mut self, path: &str, offset: usize, xor_mask: u8) -> bool {
        let Ok(norm) = self.resolve_path(ROOT_FD, path) else {
            return false;
        };
        let Some(node) = self.nodes.get_mut(&norm) else {
            return false;
        };
        if node.is_dir || !node.dirty_exists {
            return false;
        }
        let mask = if xor_mask == 0 { 0xFF } else { xor_mask };
        let mut changed = false;
        let dirty = Arc::make_mut(&mut node.dirty_data);
        if offset < dirty.len() {
            dirty[offset] ^= mask;
            changed = true;
        }
        if node.durable_exists {
            let durable = Arc::make_mut(&mut node.durable_data);
            if offset < durable.len() {
                durable[offset] ^= mask;
                changed = true;
            }
        }
        if changed {
            self.corrupt_count += 1;
        }
        changed
    }

    pub fn clear_faults(&mut self) {
        self.write_err_countdown = None;
        self.torn_write_max_bytes = None;
        self.max_bytes = None;
        self.chaos_write_err_pct = 0;
    }

    /// Load an entire host directory tree into a hermetic, Copy-on-Write durable `VirtualFs`.
    /// Cloned per seed in O(nodes) refcount bumps (zero file-byte copies until mutated).
    pub fn mount_host_dir(&mut self, host_dir: &Path, guest_prefix: &str) -> Result<()> {
        let mut stack = vec![(host_dir.to_path_buf(), guest_prefix.to_owned())];
        while let Some((cur_host, cur_guest)) = stack.pop() {
            if cur_guest != "/" {
                self.nodes
                    .entry(cur_guest.clone())
                    .or_insert_with(|| VfsNode::new_dir(1_735_689_600_000_000_000, true));
            }
            let mut entries: Vec<_> = fs::read_dir(&cur_host)
                .with_context(|| format!("failed to read VFS host dir {}", cur_host.display()))?
                .filter_map(|e| e.ok())
                .collect();
            // Deterministic sorted traversal order.
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else { continue };
                let guest_path = if cur_guest == "/" {
                    format!("/{name_str}")
                } else {
                    format!("{cur_guest}/{name_str}")
                };
                let Ok(meta) = fs::metadata(&path) else { continue };
                if meta.is_dir() {
                    stack.push((path, guest_path));
                } else if meta.is_file() {
                    let bytes = fs::read(&path)
                        .with_context(|| format!("failed to read VFS file {}", path.display()))?;
                    self.nodes.insert(guest_path, VfsNode::new_preloaded_file(bytes));
                }
            }
        }
        Ok(())
    }

    /// Normalize a relative or absolute path anchored at `dir_path`.
    pub fn resolve_path(&self, dirfd: i32, rel: &str) -> Result<String, i32> {
        let dir = self.fds.get(&dirfd).ok_or(EBADF)?;
        if !dir.is_dir {
            return Err(ENOTDIR);
        }
        let mut parts: Vec<&str> = Vec::new();
        if !rel.starts_with('/') {
            for seg in dir.path.split('/') {
                if !seg.is_empty() {
                    parts.push(seg);
                }
            }
        }
        for seg in rel.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        if parts.is_empty() { Ok("/".to_owned()) } else { Ok(format!("/{}", parts.join("/"))) }
    }

    fn parent_dir(path: &str) -> String {
        if path == "/" {
            return "/".to_owned();
        }
        match path.rfind('/') {
            Some(0) | None => "/".to_owned(),
            Some(idx) => path[..idx].to_owned(),
        }
    }

    pub fn path_open(
        &mut self,
        dirfd: i32,
        rel_path: &str,
        oflags: u16,
        fdflags: u16,
        now_ns: u64,
    ) -> Result<i32, i32> {
        let path = self.resolve_path(dirfd, rel_path)?;
        let parent = Self::parent_dir(&path);
        match self.nodes.get(&parent) {
            Some(p) if p.dirty_exists && p.is_dir => {}
            Some(p) if p.dirty_exists => return Err(ENOTDIR),
            _ => return Err(ENOENT),
        }

        let exists = self.nodes.get(&path).is_some_and(|n| n.dirty_exists);
        if exists {
            if (oflags & OFLAGS_CREAT) != 0 && (oflags & OFLAGS_EXCL) != 0 {
                return Err(EEXIST);
            }
            let node = self.nodes.get_mut(&path).expect("exists");
            if (oflags & OFLAGS_DIRECTORY) != 0 && !node.is_dir {
                return Err(ENOTDIR);
            }
            if (oflags & OFLAGS_TRUNC) != 0 {
                if node.is_dir {
                    return Err(EISDIR);
                }
                Arc::make_mut(&mut node.dirty_data).clear();
                node.mtime_ns = now_ns;
            }
            let is_dir = node.is_dir;
            let fd = self.alloc_fd(OpenFd {
                path,
                offset: 0,
                append: (fdflags & FDFLAGS_APPEND) != 0,
                is_dir,
            });
            Ok(fd)
        } else {
            if (oflags & OFLAGS_CREAT) == 0 {
                return Err(ENOENT);
            }
            if (oflags & OFLAGS_DIRECTORY) != 0 {
                return Err(EINVAL);
            }
            let entry = self.nodes.entry(path.clone()).or_insert_with(|| VfsNode::new_file(now_ns));
            entry.is_dir = false;
            entry.dirty_exists = true;
            Arc::make_mut(&mut entry.dirty_data).clear();
            entry.mtime_ns = now_ns;
            let fd = self.alloc_fd(OpenFd {
                path,
                offset: 0,
                append: (fdflags & FDFLAGS_APPEND) != 0,
                is_dir: false,
            });
            Ok(fd)
        }
    }

    fn alloc_fd(&mut self, open: OpenFd) -> i32 {
        let fd = self.next_fd;
        self.next_fd += 1;
        self.fds.insert(fd, open);
        fd
    }

    pub fn fd_close(&mut self, fd: i32) -> i32 {
        if fd == ROOT_FD {
            return ESUCCESS;
        }
        if self.fds.remove(&fd).is_some() { ESUCCESS } else { EBADF }
    }

    pub fn fd_write(&mut self, fd: i32, bytes: &[u8], now_ns: u64) -> Result<usize, i32> {
        let (path, offset, append) = {
            let f = self.fds.get(&fd).ok_or(EBADF)?;
            if f.is_dir {
                return Err(EISDIR);
            }
            (f.path.clone(), f.offset, f.append)
        };
        let written = self.write_at(&path, offset, append, bytes, now_ns)?;
        if let Some(f) = self.fds.get_mut(&fd) {
            if append {
                let len = self.nodes.get(&path).map(|n| n.dirty_data.len() as u64).unwrap_or(0);
                f.offset = len;
            } else {
                f.offset = f.offset.saturating_add(written as u64);
            }
        }
        Ok(written)
    }

    pub fn fd_pwrite(
        &mut self,
        fd: i32,
        offset: u64,
        bytes: &[u8],
        now_ns: u64,
    ) -> Result<usize, i32> {
        let path = {
            let f = self.fds.get(&fd).ok_or(EBADF)?;
            if f.is_dir {
                return Err(EISDIR);
            }
            f.path.clone()
        };
        self.write_at(&path, offset, false, bytes, now_ns)
    }

    fn write_at(
        &mut self,
        path: &str,
        offset: u64,
        append: bool,
        bytes: &[u8],
        now_ns: u64,
    ) -> Result<usize, i32> {
        self.write_count += 1;
        if let Some(cnt) = self.write_err_countdown {
            if cnt == 0 {
                self.write_err_countdown = None;
                self.ioerr_count += 1;
                return Err(EIO);
            }
            self.write_err_countdown = Some(cnt - 1);
        }
        if let Some(max_partial) = self.torn_write_max_bytes.take() {
            let node = self.nodes.get_mut(path).ok_or(EBADF)?;
            if !node.dirty_exists {
                return Err(ENOENT);
            }
            if node.is_dir {
                return Err(EISDIR);
            }
            let take = bytes.len().min(max_partial);
            if take > 0 {
                let data = Arc::make_mut(&mut node.dirty_data);
                let start = if append { data.len() } else { offset as usize };
                let end = start.checked_add(take).ok_or(EINVAL)?;
                if end > data.len() {
                    data.resize(end, 0);
                }
                data[start..end].copy_from_slice(&bytes[..take]);
                node.mtime_ns = now_ns;
            }
            self.torn_write_count += 1;
            self.ioerr_count += 1;
            return Err(EIO);
        }
        if let Some(limit) = self.max_bytes {
            let cur_total = self.total_bytes();
            let cur_file_len = self.nodes.get(path).map(|n| n.dirty_data.len() as u64).unwrap_or(0);
            let start = if append { cur_file_len } else { offset };
            let new_file_len = cur_file_len.max(start.saturating_add(bytes.len() as u64));
            let delta = new_file_len.saturating_sub(cur_file_len);
            if cur_total.saturating_add(delta) > limit {
                self.enospc_count += 1;
                return Err(ENOSPC);
            }
        }
        let node = self.nodes.get_mut(path).ok_or(EBADF)?;
        if !node.dirty_exists {
            return Err(ENOENT);
        }
        if node.is_dir {
            return Err(EISDIR);
        }
        let data = Arc::make_mut(&mut node.dirty_data);
        let start = if append { data.len() } else { offset as usize };
        let end = start.checked_add(bytes.len()).ok_or(EINVAL)?;
        if end > data.len() {
            data.resize(end, 0);
        }
        data[start..end].copy_from_slice(bytes);
        node.mtime_ns = now_ns;
        Ok(bytes.len())
    }

    pub fn fd_read(&mut self, fd: i32, out: &mut [u8]) -> Result<usize, i32> {
        self.read_count += 1;
        let (path, offset) = {
            let f = self.fds.get(&fd).ok_or(EBADF)?;
            if f.is_dir {
                return Err(EISDIR);
            }
            (f.path.clone(), f.offset)
        };
        let n = self.read_at(&path, offset, out)?;
        if let Some(f) = self.fds.get_mut(&fd) {
            f.offset = f.offset.saturating_add(n as u64);
        }
        Ok(n)
    }

    pub fn fd_pread(&self, fd: i32, offset: u64, out: &mut [u8]) -> Result<usize, i32> {
        let f = self.fds.get(&fd).ok_or(EBADF)?;
        if f.is_dir {
            return Err(EISDIR);
        }
        self.read_at(&f.path, offset, out)
    }

    fn read_at(&self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize, i32> {
        let node = self.nodes.get(path).ok_or(EBADF)?;
        if !node.dirty_exists {
            return Err(ENOENT);
        }
        let start = offset as usize;
        if start >= node.dirty_data.len() {
            return Ok(0);
        }
        let avail = node.dirty_data.len() - start;
        let take = avail.min(out.len());
        out[..take].copy_from_slice(&node.dirty_data[start..start + take]);
        Ok(take)
    }

    pub fn fd_seek(&mut self, fd: i32, delta: i64, whence: u8) -> Result<u64, i32> {
        let (path, cur) = {
            let f = self.fds.get(&fd).ok_or(EBADF)?;
            if f.is_dir {
                return Err(EISDIR);
            }
            (f.path.clone(), f.offset)
        };
        let len = self.nodes.get(&path).map(|n| n.dirty_data.len() as i64).unwrap_or(0);
        let base: i64 = match whence {
            WHENCE_SET => 0,
            WHENCE_CUR => cur as i64,
            WHENCE_END => len,
            _ => return Err(EINVAL),
        };
        let next = base.checked_add(delta).ok_or(EINVAL)?;
        if next < 0 {
            return Err(EINVAL);
        }
        let next_u = next as u64;
        if let Some(f) = self.fds.get_mut(&fd) {
            f.offset = next_u;
        }
        Ok(next_u)
    }

    pub fn fd_tell(&self, fd: i32) -> Result<u64, i32> {
        let f = self.fds.get(&fd).ok_or(EBADF)?;
        Ok(f.offset)
    }

    pub fn fd_sync(&mut self, fd: i32) -> i32 {
        let Some(f) = self.fds.get(&fd) else {
            return EBADF;
        };
        let path = f.path.clone();
        if let Some(node) = self.nodes.get_mut(&path) {
            node.sync();
            self.sync_count += 1;
            ESUCCESS
        } else {
            EBADF
        }
    }

    pub fn fd_set_size(&mut self, fd: i32, size: u64, now_ns: u64) -> i32 {
        let Some(f) = self.fds.get(&fd) else {
            return EBADF;
        };
        if f.is_dir {
            return EISDIR;
        }
        let path = f.path.clone();
        let Some(node) = self.nodes.get_mut(&path) else {
            return EBADF;
        };
        Arc::make_mut(&mut node.dirty_data).resize(size as usize, 0);
        node.mtime_ns = now_ns;
        ESUCCESS
    }

    pub fn stat_fd(&self, fd: i32) -> Result<(u8, u64, u64), i32> {
        let f = self.fds.get(&fd).ok_or(EBADF)?;
        let node = self.nodes.get(&f.path).ok_or(ENOENT)?;
        if !node.dirty_exists {
            return Err(ENOENT);
        }
        let ft = if node.is_dir { FILETYPE_DIRECTORY } else { FILETYPE_REGULAR_FILE };
        Ok((ft, node.dirty_data.len() as u64, node.mtime_ns))
    }

    pub fn stat_path(&self, dirfd: i32, rel: &str) -> Result<(u8, u64, u64), i32> {
        let path = self.resolve_path(dirfd, rel)?;
        let node = self.nodes.get(&path).ok_or(ENOENT)?;
        if !node.dirty_exists {
            return Err(ENOENT);
        }
        let ft = if node.is_dir { FILETYPE_DIRECTORY } else { FILETYPE_REGULAR_FILE };
        Ok((ft, node.dirty_data.len() as u64, node.mtime_ns))
    }

    pub fn create_dir(&mut self, dirfd: i32, rel: &str, now_ns: u64) -> i32 {
        let Ok(path) = self.resolve_path(dirfd, rel) else {
            return EBADF;
        };
        if self.nodes.get(&path).is_some_and(|n| n.dirty_exists) {
            return EEXIST;
        }
        let parent = Self::parent_dir(&path);
        if !self.nodes.get(&parent).is_some_and(|n| n.dirty_exists && n.is_dir) {
            return ENOENT;
        }
        self.nodes.insert(path, VfsNode::new_dir(now_ns, false));
        ESUCCESS
    }

    pub fn unlink_file(&mut self, dirfd: i32, rel: &str) -> i32 {
        let Ok(path) = self.resolve_path(dirfd, rel) else {
            return EBADF;
        };
        let Some(node) = self.nodes.get_mut(&path) else {
            return ENOENT;
        };
        if !node.dirty_exists {
            return ENOENT;
        }
        if node.is_dir {
            return EISDIR;
        }
        node.dirty_exists = false;
        node.dirty_data = Arc::new(Vec::new());
        ESUCCESS
    }

    pub fn remove_dir(&mut self, dirfd: i32, rel: &str) -> i32 {
        let Ok(path) = self.resolve_path(dirfd, rel) else {
            return EBADF;
        };
        if path == "/" {
            return EINVAL;
        }
        let prefix = format!("{path}/");
        if self.nodes.iter().any(|(k, v)| k.starts_with(&prefix) && v.dirty_exists) {
            return ENOTEMPTY;
        }
        let Some(node) = self.nodes.get_mut(&path) else {
            return ENOENT;
        };
        if !node.dirty_exists {
            return ENOENT;
        }
        if !node.is_dir {
            return ENOTDIR;
        }
        node.dirty_exists = false;
        ESUCCESS
    }

    pub fn rename(&mut self, old_dirfd: i32, old_rel: &str, new_dirfd: i32, new_rel: &str) -> i32 {
        let Ok(old_path) = self.resolve_path(old_dirfd, old_rel) else {
            return EBADF;
        };
        let Ok(new_path) = self.resolve_path(new_dirfd, new_rel) else {
            return EBADF;
        };
        let Some(old_node) = self.nodes.get(&old_path).cloned() else {
            return ENOENT;
        };
        if !old_node.dirty_exists {
            return ENOENT;
        }
        // Mark old path absent in dirty layer, copy dirty data to new path.
        if let Some(old_mut) = self.nodes.get_mut(&old_path) {
            old_mut.dirty_exists = false;
            old_mut.dirty_data = Arc::new(Vec::new());
        }
        let dst =
            self.nodes.entry(new_path).or_insert_with(|| VfsNode::new_file(old_node.mtime_ns));
        dst.is_dir = old_node.is_dir;
        dst.dirty_exists = true;
        dst.dirty_data = old_node.dirty_data;
        dst.mtime_ns = old_node.mtime_ns;
        ESUCCESS
    }

    pub fn list_dir(&self, fd: i32) -> Result<Vec<(String, u8)>, i32> {
        let f = self.fds.get(&fd).ok_or(EBADF)?;
        if !f.is_dir {
            return Err(ENOTDIR);
        }
        let dir_prefix = if f.path == "/" { "/".to_owned() } else { format!("{}/", f.path) };
        let mut out = Vec::new();
        for (path, node) in &self.nodes {
            if !node.dirty_exists || path == &f.path {
                continue;
            }
            if let Some(rest) = path.strip_prefix(&dir_prefix)
                && !rest.is_empty()
                && !rest.contains('/')
            {
                let ft = if node.is_dir { FILETYPE_DIRECTORY } else { FILETYPE_REGULAR_FILE };
                out.push((rest.to_owned(), ft));
            }
        }
        Ok(out)
    }

    /// Simulate sudden power loss: discard ALL unsynced dirty writes and revert every
    /// file/directory to its last `fsync`'d durable state; close non-root file descriptors.
    pub fn power_loss(&mut self) {
        self.power_loss_count += 1;
        self.write_err_countdown = None;
        for node in self.nodes.values_mut() {
            node.revert_to_durable();
        }
        self.fds.retain(|&fd, _| fd == ROOT_FD);
    }

    /// Sync all dirty entries (used when taking a clean post-boot checkpoint).
    pub fn sync_all(&mut self) {
        for node in self.nodes.values_mut() {
            node.sync();
        }
    }
}
