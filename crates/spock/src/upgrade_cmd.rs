//! `spock upgrade`: self-update the `spock` binary from GitHub Releases with mandatory
//! SHA-256 verification against `SHA256SUMS.txt` and atomic same-directory replacement.

use std::cmp::Ordering;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use flate2::read::{DeflateDecoder, GzDecoder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const DEFAULT_REPO: &str = "leostera/spock";
const DEFAULT_API_BASE: &str = "https://api.github.com";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(clap::Args)]
pub struct UpgradeArgs {
    /// Only check whether a newer release is available without modifying the binary.
    #[arg(long)]
    pub check: bool,

    /// Install a specific version (e.g. `0.18.0` or `v0.18.0`) instead of the latest release.
    #[arg(long, value_name = "VERSION")]
    pub version: Option<String>,

    /// Reinstall even if already on the target version or managed by a package manager.
    #[arg(long)]
    pub force: bool,

    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,

    /// Override GitHub repository (`owner/repo`).
    #[arg(long, hide = true, default_value = DEFAULT_REPO)]
    pub repo: String,

    /// Override GitHub API base URL (for testing).
    #[arg(long, hide = true, default_value = DEFAULT_API_BASE)]
    pub api_base: String,
}

#[derive(Debug, Deserialize)]
struct ReleasePayload {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Serialize)]
struct UpgradeReport {
    status: &'static str,
    current: String,
    target: String,
    latest: String,
    update_available: bool,
    asset: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    exe: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    release_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallKind {
    Standalone,
    Homebrew,
    Npm,
    CargoTarget,
}

impl InstallKind {
    fn detect(exe: &Path) -> Self {
        let s = exe.to_string_lossy();
        if s.contains("Cellar/spock") || s.contains("homebrew/bin/spock") {
            InstallKind::Homebrew
        } else if s.contains("node_modules/spock-cli") || s.contains("node_modules\\spock-cli") {
            InstallKind::Npm
        } else if s.contains("/target/debug/")
            || s.contains("/target/release/")
            || s.contains("\\target\\debug\\")
            || s.contains("\\target\\release\\")
        {
            InstallKind::CargoTarget
        } else {
            InstallKind::Standalone
        }
    }

    fn upgrade_hint(self) -> Option<&'static str> {
        match self {
            InstallKind::Standalone => None,
            InstallKind::Homebrew => Some(
                "spock appears to be managed by Homebrew — run `brew upgrade spock` (or pass `--force` to overwrite).",
            ),
            InstallKind::Npm => Some(
                "spock appears to be managed by npm — run `npm install -g spock-cli@latest` (or pass `--force` to overwrite).",
            ),
            InstallKind::CargoTarget => Some(
                "spock is running from a local Cargo build directory (`target/`) — pull and rebuild, or pass `--force` to overwrite.",
            ),
        }
    }
}

pub fn run(args: UpgradeArgs) -> ExitCode {
    let preferred =
        match target_triple(std::env::consts::ARCH, std::env::consts::OS, cfg!(target_env = "gnu"))
        {
            Some(t) => t,
            None => {
                eprintln!(
                    "spock upgrade: no prebuilt release binaries for {}-{}",
                    std::env::consts::ARCH,
                    std::env::consts::OS
                );
                return ExitCode::FAILURE;
            }
        };
    let exe_path = std::env::current_exe().ok().and_then(|p| fs::canonicalize(&p).ok().or(Some(p)));

    let release = match fetch_release(&args.api_base, &args.repo, args.version.as_deref()) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("spock upgrade: {err}");
            return ExitCode::FAILURE;
        }
    };

    let latest_ver = normalize_version(&release.tag_name).to_owned();
    if let Some(requested) = &args.version
        && normalize_version(requested) != latest_ver
    {
        eprintln!("spock upgrade: requested {requested}, got {}", release.tag_name);
        return ExitCode::FAILURE;
    }
    let current_ver = normalize_version(CURRENT_VERSION).to_owned();
    let cmp = compare_semver(&latest_ver, &current_ver);
    let update_available = cmp == Ordering::Greater;
    let target = release_target(preferred, &release.assets, args.version.is_some() && cmp.is_lt());
    let asset_name = archive_name(target);
    let abi_hint = (target != preferred).then_some(
        "This older release has only a portable Linux build for your CPU. It cannot use CUDA.",
    );
    if !args.json
        && let Some(hint) = abi_hint
    {
        eprintln!("spock upgrade: {hint}");
    }

    // `--check` mode: report without modifying anything.
    if args.check {
        let status = if update_available { "update_available" } else { "up_to_date" };
        let report = UpgradeReport {
            status,
            current: current_ver.clone(),
            target: target.to_owned(),
            latest: latest_ver.clone(),
            update_available,
            asset: asset_name.clone(),
            exe: exe_path.as_ref().map(|p| p.display().to_string()),
            sha256: None,
            release_url: (!release.html_url.is_empty()).then_some(release.html_url),
            hint: exe_path
                .as_deref()
                .and_then(|p| InstallKind::detect(p).upgrade_hint())
                .or(abi_hint)
                .map(ToOwned::to_owned),
        };
        if args.json {
            println!("{}", serde_json::to_string(&report).expect("serialize upgrade report"));
        } else {
            let term = crate::ui::Term::stdout();
            if update_available {
                println!(
                    "{} spock {} -> {} ({})",
                    term.yellow("update available:"),
                    current_ver,
                    latest_ver,
                    asset_name
                );
                if let Some(hint) = &report.hint {
                    println!("  {hint}");
                } else {
                    println!("  run `spock upgrade` to install.");
                }
            } else {
                println!("{} spock {} is up to date", term.green("ok:"), current_ver);
            }
        }
        return ExitCode::SUCCESS;
    }

    // Already on target version (unless `--force` or explicit version switch).
    if !args.force && args.version.is_none() && cmp != Ordering::Greater {
        let report = UpgradeReport {
            status: "up_to_date",
            current: current_ver.clone(),
            target: target.to_owned(),
            latest: latest_ver.clone(),
            update_available: false,
            asset: asset_name,
            exe: exe_path.as_ref().map(|p| p.display().to_string()),
            sha256: None,
            release_url: (!release.html_url.is_empty()).then_some(release.html_url),
            hint: None,
        };
        if args.json {
            println!("{}", serde_json::to_string(&report).expect("serialize upgrade report"));
        } else {
            let term = crate::ui::Term::stdout();
            println!("{} spock {} is already the latest version", term.green("ok:"), current_ver);
        }
        return ExitCode::SUCCESS;
    }

    let Some(exe) = exe_path else {
        eprintln!("spock upgrade: could not determine current executable path");
        return ExitCode::FAILURE;
    };

    if !args.force
        && let Some(hint) = InstallKind::detect(&exe).upgrade_hint()
    {
        if args.json {
            let report = UpgradeReport {
                status: "managed_externally",
                current: current_ver,
                target: target.to_owned(),
                latest: latest_ver,
                update_available,
                asset: asset_name,
                exe: Some(exe.display().to_string()),
                sha256: None,
                release_url: (!release.html_url.is_empty()).then_some(release.html_url),
                hint: Some(hint.to_owned()),
            };
            println!("{}", serde_json::to_string(&report).expect("serialize upgrade report"));
        } else {
            eprintln!("spock upgrade: {hint}");
        }
        return ExitCode::FAILURE;
    }

    let Some(asset) = release.assets.iter().find(|a| a.name == asset_name) else {
        eprintln!(
            "spock upgrade: release {} does not contain asset `{asset_name}`",
            release.tag_name
        );
        return ExitCode::FAILURE;
    };
    let Some(sums_asset) = release.assets.iter().find(|a| a.name == "SHA256SUMS.txt") else {
        eprintln!(
            "spock upgrade: release {} is missing `SHA256SUMS.txt` — refusing unverified download",
            release.tag_name
        );
        return ExitCode::FAILURE;
    };

    if !args.json {
        eprintln!("Downloading spock {} ({asset_name})...", latest_ver);
    }

    let sums_text = match download_text(&sums_asset.browser_download_url) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("spock upgrade: failed to fetch SHA256SUMS.txt: {err}");
            return ExitCode::FAILURE;
        }
    };
    let Some(expected_sha) = parse_sha256_sums(&sums_text, &asset_name) else {
        eprintln!("spock upgrade: `SHA256SUMS.txt` does not list a checksum for `{asset_name}`");
        return ExitCode::FAILURE;
    };

    let archive_bytes = match download_bytes(&asset.browser_download_url) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("spock upgrade: failed to download `{asset_name}`: {err}");
            return ExitCode::FAILURE;
        }
    };

    let actual_sha = sha256_hex(&archive_bytes);
    if !actual_sha.eq_ignore_ascii_case(&expected_sha) {
        eprintln!(
            "spock upgrade: SHA-256 mismatch for `{asset_name}`!\n  expected: {expected_sha}\n  actual:   {actual_sha}"
        );
        return ExitCode::FAILURE;
    }

    let bin_name = if target.contains("windows") { "spock.exe" } else { "spock" };
    let bin_bytes = if asset_name.ends_with(".tar.gz") {
        extract_from_tar_gz(&archive_bytes, bin_name)
    } else if asset_name.ends_with(".zip") {
        extract_from_zip(&archive_bytes, bin_name)
    } else {
        Err(format!("unsupported archive format: {asset_name}"))
    };
    let bin_bytes = match bin_bytes {
        Ok(b) => b,
        Err(err) => {
            eprintln!("spock upgrade: failed to extract `{bin_name}` from `{asset_name}`: {err}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = install_binary_atomically(&exe, &bin_bytes, &latest_ver) {
        eprintln!("spock upgrade: failed to replace {}: {err}", exe.display());
        return ExitCode::FAILURE;
    }

    let report = UpgradeReport {
        status: "upgraded",
        current: current_ver.clone(),
        target: target.to_owned(),
        latest: latest_ver.clone(),
        update_available,
        asset: asset_name,
        exe: Some(exe.display().to_string()),
        sha256: Some(actual_sha),
        release_url: (!release.html_url.is_empty()).then_some(release.html_url),
        hint: abi_hint.map(ToOwned::to_owned),
    };
    if args.json {
        println!("{}", serde_json::to_string(&report).expect("serialize upgrade report"));
    } else {
        let term = crate::ui::Term::stdout();
        println!(
            "{} upgraded spock {} -> {} ({})",
            term.green("ok:"),
            current_ver,
            latest_ver,
            exe.display()
        );
    }
    ExitCode::SUCCESS
}

fn target_triple(arch: &str, os: &str, gnu: bool) -> Option<&'static str> {
    match (arch, os) {
        ("aarch64", "macos") => Some("aarch64-apple-darwin"),
        ("x86_64", "macos") => Some("x86_64-apple-darwin"),
        ("aarch64", "linux") if gnu => Some("aarch64-unknown-linux-gnu"),
        ("x86_64", "linux") if gnu => Some("x86_64-unknown-linux-gnu"),
        ("aarch64", "linux") => Some("aarch64-unknown-linux-musl"),
        ("x86_64", "linux") => Some("x86_64-unknown-linux-musl"),
        ("x86_64", "windows") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

// Preserve the installed ABI. Only an explicit downgrade can target an older
// musl-only release. Once a GNU asset is listed, a bad or missing checksum for
// it must fail the upgrade instead of changing binaries.
fn release_target(
    preferred: &'static str,
    assets: &[ReleaseAsset],
    downgrade: bool,
) -> &'static str {
    if !downgrade {
        return preferred;
    }
    let portable = match preferred {
        "aarch64-unknown-linux-gnu" => "aarch64-unknown-linux-musl",
        "x86_64-unknown-linux-gnu" => "x86_64-unknown-linux-musl",
        _ => return preferred,
    };
    let contains = |target| {
        let name = archive_name(target);
        assets.iter().any(|asset| asset.name == name)
    };
    if !contains(preferred) && contains(portable) { portable } else { preferred }
}

fn archive_name(target: &str) -> String {
    if target.contains("windows") {
        format!("spock-{target}.zip")
    } else {
        format!("spock-{target}.tar.gz")
    }
}

fn normalize_version(v: &str) -> &str {
    v.trim().strip_prefix('v').unwrap_or(v.trim())
}

fn parse_semver(v: &str) -> (u64, u64, u64, String) {
    let clean = normalize_version(v);
    let (core, pre) = match clean.split_once('-') {
        Some((c, p)) => (c, p.to_owned()),
        None => (clean, String::new()),
    };
    let mut parts = core.split('.');
    let major = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor, patch, pre)
}

fn compare_semver(a: &str, b: &str) -> Ordering {
    let (amaj, amin, apat, apre) = parse_semver(a);
    let (bmaj, bmin, bpat, bpre) = parse_semver(b);
    (amaj, amin, apat).cmp(&(bmaj, bmin, bpat)).then_with(|| {
        // Stable release (empty pre-release) sorts higher than pre-release of the same version.
        match (apre.is_empty(), bpre.is_empty()) {
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            _ => apre.cmp(&bpre),
        }
    })
}

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .user_agent(format!("spock-cli/{CURRENT_VERSION}"))
        .build()
        .into()
}

fn fetch_release(
    api_base: &str,
    repo: &str,
    version: Option<&str>,
) -> Result<ReleasePayload, String> {
    let base = api_base.trim_end_matches('/');
    let url = match version {
        Some(v) => {
            let tag = if v.starts_with('v') { v.to_owned() } else { format!("v{v}") };
            format!("{base}/repos/{repo}/releases/tags/{tag}")
        }
        None => format!("{base}/repos/{repo}/releases/latest"),
    };
    let agent = http_agent();
    let mut req = agent.get(&url).header("Accept", "application/vnd.github+json");
    if let Ok(tok) = std::env::var("GITHUB_TOKEN").or_else(|_| std::env::var("GH_TOKEN"))
        && !tok.trim().is_empty()
    {
        req = req.header("Authorization", &format!("Bearer {}", tok.trim()));
    }
    let mut resp = req.call().map_err(|e| format!("failed to query {url}: {e}"))?;
    resp.body_mut()
        .read_json::<ReleasePayload>()
        .map_err(|e| format!("invalid GitHub release JSON from {url}: {e}"))
}

fn download_text(url: &str) -> Result<String, String> {
    let agent = http_agent();
    let mut resp = agent.get(url).call().map_err(|e| format!("{e}"))?;
    resp.body_mut().read_to_string().map_err(|e| format!("{e}"))
}

fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    let agent = http_agent();
    let mut resp = agent.get(url).call().map_err(|e| format!("{e}"))?;
    let mut buf = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(128 * 1024 * 1024)
        .read_to_end(&mut buf)
        .map_err(|e| format!("{e}"))?;
    Ok(buf)
}

fn parse_sha256_sums(sums: &str, asset_name: &str) -> Option<String> {
    for line in sums.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let file = parts.next()?.trim_start_matches('*');
        let base = Path::new(file).file_name().and_then(|n| n.to_str()).unwrap_or(file);
        if file == asset_name || base == asset_name {
            return Some(hash.to_owned());
        }
    }
    None
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Minimal POSIX ustar `.tar.gz` extractor for a single named binary entry.
fn extract_from_tar_gz(archive: &[u8], target_name: &str) -> Result<Vec<u8>, String> {
    let mut gz = GzDecoder::new(archive);
    let mut tar = Vec::new();
    gz.read_to_end(&mut tar).map_err(|e| format!("gzip decode failed: {e}"))?;

    let mut off = 0usize;
    while off + 512 <= tar.len() {
        let hdr = &tar[off..off + 512];
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let raw_name = cstr(&hdr[0..100]);
        let prefix = cstr(&hdr[345..500]);
        let full_name =
            if prefix.is_empty() { raw_name.to_owned() } else { format!("{prefix}/{raw_name}") };
        let size_str = cstr(&hdr[124..136]).trim();
        let size = usize::from_str_radix(size_str, 8)
            .map_err(|e| format!("invalid tar entry size `{size_str}`: {e}"))?;
        let typeflag = hdr[156];
        off += 512;
        if off + size > tar.len() {
            return Err("truncated tar entry".to_owned());
        }
        let data = &tar[off..off + size];
        let base = Path::new(&full_name).file_name().and_then(|n| n.to_str()).unwrap_or(&full_name);
        if (typeflag == 0 || typeflag == b'0') && base == target_name {
            return Ok(data.to_vec());
        }
        // Advance to next 512-byte boundary.
        let padded = (size + 511) & !511;
        off = off.saturating_add(padded);
    }
    Err(format!("entry `{target_name}` not found in tar.gz archive"))
}

fn cstr(bytes: &[u8]) -> &str {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).unwrap_or("")
}

/// Minimal `.zip` extractor (stored or deflate) for Windows release archives.
fn extract_from_zip(archive: &[u8], target_name: &str) -> Result<Vec<u8>, String> {
    // Locate End of Central Directory (EOCD) signature 0x06054b50 from the tail.
    let min_eocd = archive.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    for i in (min_eocd..=archive.len().saturating_sub(22)).rev() {
        if &archive[i..i + 4] == b"PK\x05\x06" {
            eocd_pos = Some(i);
            break;
        }
    }
    let eocd = eocd_pos.ok_or_else(|| "invalid zip: missing EOCD".to_owned())?;
    let cd_entries = u16::from_le_bytes([archive[eocd + 10], archive[eocd + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        archive[eocd + 16],
        archive[eocd + 17],
        archive[eocd + 18],
        archive[eocd + 19],
    ]) as usize;

    let mut pos = cd_offset;
    for _ in 0..cd_entries {
        if pos + 46 > archive.len() || &archive[pos..pos + 4] != b"PK\x01\x02" {
            return Err("invalid zip central directory header".to_owned());
        }
        let method = u16::from_le_bytes([archive[pos + 10], archive[pos + 11]]);
        let comp_size = u32::from_le_bytes([
            archive[pos + 20],
            archive[pos + 21],
            archive[pos + 22],
            archive[pos + 23],
        ]) as usize;
        let name_len = u16::from_le_bytes([archive[pos + 28], archive[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([archive[pos + 30], archive[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([archive[pos + 32], archive[pos + 33]]) as usize;
        let local_off = u32::from_le_bytes([
            archive[pos + 42],
            archive[pos + 43],
            archive[pos + 44],
            archive[pos + 45],
        ]) as usize;
        let name = std::str::from_utf8(&archive[pos + 46..pos + 46 + name_len]).unwrap_or("");
        let base = Path::new(name).file_name().and_then(|n| n.to_str()).unwrap_or(name);
        if base.eq_ignore_ascii_case(target_name) {
            if local_off + 30 > archive.len() || &archive[local_off..local_off + 4] != b"PK\x03\x04"
            {
                return Err("invalid zip local file header".to_owned());
            }
            let l_name_len =
                u16::from_le_bytes([archive[local_off + 26], archive[local_off + 27]]) as usize;
            let l_extra_len =
                u16::from_le_bytes([archive[local_off + 28], archive[local_off + 29]]) as usize;
            let data_start = local_off + 30 + l_name_len + l_extra_len;
            let data_end = data_start.saturating_add(comp_size);
            if data_end > archive.len() {
                return Err("truncated zip entry".to_owned());
            }
            let raw = &archive[data_start..data_end];
            return match method {
                0 => Ok(raw.to_vec()),
                8 => {
                    let mut dec = DeflateDecoder::new(raw);
                    let mut out = Vec::new();
                    dec.read_to_end(&mut out).map_err(|e| format!("deflate decode failed: {e}"))?;
                    Ok(out)
                }
                other => Err(format!("unsupported zip compression method {other}")),
            };
        }
        pos += 46 + name_len + extra_len + comment_len;
    }
    Err(format!("entry `{target_name}` not found in zip archive"))
}

fn install_binary_atomically(
    dest: &Path,
    bin_bytes: &[u8],
    expected_version: &str,
) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| format!("executable has no parent directory: {}", dest.display()))?;

    let mut tmp =
        tempfile::Builder::new().prefix(".spock-upgrade-").tempfile_in(parent).map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied {
                format!("{e} (try `sudo spock upgrade`)")
            } else {
                format!("{e}")
            }
        })?;
    tmp.write_all(bin_bytes).map_err(|e| format!("write failed: {e}"))?;
    tmp.flush().map_err(|e| format!("flush failed: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o755);
        fs::set_permissions(tmp.path(), perms).map_err(|e| format!("chmod failed: {e}"))?;
    }

    // Persist to a named staging path before executing `--version` smoke check (avoids ETXTBSY).
    let staged: PathBuf = parent.join(format!(".spock-upgrade-staged-{}", std::process::id()));
    tmp.persist(&staged).map_err(|e| format!("staging persist failed: {}", e.error))?;

    // Smoke-test the downloaded binary before replacing the live executable.
    let check_out = Command::new(&staged).arg("--version").output();
    match check_out {
        Ok(out) if out.status.success() => {
            if String::from_utf8_lossy(&out.stdout).trim() != format!("spock {expected_version}") {
                let _ = fs::remove_file(&staged);
                return Err(format!(
                    "downloaded binary failed version check for {expected_version}"
                ));
            }
        }
        Ok(out) => {
            let _ = fs::remove_file(&staged);
            return Err(format!(
                "downloaded binary failed `--version` smoke check (exit {:?}): {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Err(e) => {
            let _ = fs::remove_file(&staged);
            return Err(format!("downloaded binary could not execute: {e}"));
        }
    }

    #[cfg(windows)]
    {
        let backup = dest.with_extension("exe.old");
        let _ = fs::remove_file(&backup);
        fs::rename(dest, &backup).map_err(|e| format!("backup rename failed: {e}"))?;
        if let Err(e) = fs::rename(&staged, dest) {
            let _ = fs::rename(&backup, dest);
            let _ = fs::remove_file(&staged);
            return Err(format!("install rename failed: {e}"));
        }
        let _ = fs::remove_file(&backup);
    }

    #[cfg(not(windows))]
    {
        if let Err(e) = fs::rename(&staged, dest) {
            let _ = fs::remove_file(&staged);
            return Err(format!("atomic rename failed: {e}"));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    #[test]
    fn linux_upgrades_preserve_the_abi_and_only_downgrade_to_an_older_portable_build() {
        let asset = |target| ReleaseAsset {
            name: archive_name(target),
            browser_download_url: String::new(),
        };
        for arch in ["x86_64", "aarch64"] {
            let gnu = target_triple(arch, "linux", true).unwrap();
            let musl = target_triple(arch, "linux", false).unwrap();
            assert_eq!(gnu, format!("{arch}-unknown-linux-gnu"));
            assert_eq!(musl, format!("{arch}-unknown-linux-musl"));
            let both = [asset(musl), asset(gnu)];
            for downgrade in [false, true] {
                assert_eq!(release_target(gnu, &both, downgrade), gnu);
                assert_eq!(release_target(musl, &both, downgrade), musl);
            }
            assert_eq!(release_target(gnu, &[asset(musl)], false), gnu);
            assert_eq!(release_target(gnu, &[asset(musl)], true), musl);
            assert_eq!(release_target(musl, &[asset(gnu)], true), musl);
            assert_eq!(release_target(gnu, &[], true), gnu);
        }
    }

    #[cfg(unix)]
    #[test]
    fn wrong_version_does_not_replace_installed_binary() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("spock");
        fs::write(&dest, "original").unwrap();
        let app = b"#!/bin/sh\necho spock 0.19.0\n";
        let err = install_binary_atomically(&dest, app, "0.20.0").unwrap_err();
        assert!(err.contains("version check"), "{err}");
        assert_eq!(fs::read(&dest).unwrap(), b"original");
        install_binary_atomically(&dest, app, "0.19.0").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), app);
    }

    #[test]
    fn semver_ordering_handles_v_prefix_and_prerelease() {
        assert_eq!(compare_semver("v0.19.0", "0.18.0"), Ordering::Greater);
        assert_eq!(compare_semver("0.18.0", "v0.18.0"), Ordering::Equal);
        assert_eq!(compare_semver("0.18.0", "0.18.0-rc.1"), Ordering::Greater);
        assert_eq!(compare_semver("0.17.9", "0.18.0"), Ordering::Less);
    }

    #[test]
    fn parse_sha256_sums_matches_standard_and_binary_formats() {
        let sums = "\
cb3fd0a39edd98c1d041ace0ef5afedc836e6079f7145d88aea2ce55d37ec4c0  spock-aarch64-apple-darwin.tar.gz
f7ae5ca79a7386361ebc39b60920ed438e6a8679867cfeaae2e8efba856f08ee *./spock-x86_64-unknown-linux-musl.tar.gz
";
        assert_eq!(
            parse_sha256_sums(sums, "spock-aarch64-apple-darwin.tar.gz").as_deref(),
            Some("cb3fd0a39edd98c1d041ace0ef5afedc836e6079f7145d88aea2ce55d37ec4c0")
        );
        assert_eq!(
            parse_sha256_sums(sums, "spock-x86_64-unknown-linux-musl.tar.gz").as_deref(),
            Some("f7ae5ca79a7386361ebc39b60920ed438e6a8679867cfeaae2e8efba856f08ee")
        );
        assert!(parse_sha256_sums(sums, "missing.tar.gz").is_none());
    }

    #[test]
    fn tar_gz_extractor_recovers_binary_bytes() {
        let payload = b"#!/bin/sh\necho spock 0.19.0\n";
        let mut tar = vec![0u8; 512];
        tar[0..5].copy_from_slice(b"spock");
        let size_oct = format!("{:011o}\0", payload.len());
        tar[124..136].copy_from_slice(size_oct.as_bytes());
        tar[156] = b'0';
        tar.extend_from_slice(payload);
        let pad = (512 - (payload.len() % 512)) % 512;
        tar.extend(std::iter::repeat_n(0u8, pad));
        tar.extend(std::iter::repeat_n(0u8, 1024));

        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&tar).unwrap();
        let gz = enc.finish().unwrap();

        let extracted = extract_from_tar_gz(&gz, "spock").expect("extract");
        assert_eq!(extracted, payload);
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn install_kind_detects_package_managers() {
        assert_eq!(
            InstallKind::detect(Path::new("/opt/homebrew/Cellar/spock/0.18.0/bin/spock")),
            InstallKind::Homebrew
        );
        assert_eq!(
            InstallKind::detect(Path::new("/usr/local/lib/node_modules/spock-cli/vendor/spock")),
            InstallKind::Npm
        );
        assert_eq!(
            InstallKind::detect(Path::new("/Users/me/spock/target/release/spock")),
            InstallKind::CargoTarget
        );
        assert_eq!(
            InstallKind::detect(Path::new("/Users/me/.local/bin/spock")),
            InstallKind::Standalone
        );
    }
}
