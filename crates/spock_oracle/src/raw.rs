//! Raw actual-outcome mode, including support for pre-RFD0021 baseline executables.
//! Probe once per binary: a baseline that predates `--ignore-expect` already has raw exits.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

pub(crate) fn args(spock: &Path) -> &'static [&'static str] {
    static SUPPORT: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    let support = SUPPORT.get_or_init(|| Mutex::new(HashMap::new()));
    let mut support = support.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let supported = *support.entry(spock.to_path_buf()).or_insert_with(|| {
        Command::new(spock).args(["check", "--help"]).output().is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("--ignore-expect")
        })
    });
    if supported { &["--ignore-expect"] } else { &[] }
}
