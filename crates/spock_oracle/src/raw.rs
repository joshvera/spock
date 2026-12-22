//! Raw actual-outcome mode, including support for pre-RFD0021 and pre-default-COI/POR
//! baseline executables. Probe once per binary: `spock_oracle` checks 1:1 exact TLC counts,
//! so it passes `--exact` when supported alongside `--ignore-expect`.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

pub(crate) fn args(spock: &Path) -> &'static [&'static str] {
    static SUPPORT: OnceLock<Mutex<HashMap<PathBuf, (bool, bool)>>> = OnceLock::new();
    let support = SUPPORT.get_or_init(|| Mutex::new(HashMap::new()));
    let mut support = support.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (ignore_expect, exact) = *support.entry(spock.to_path_buf()).or_insert_with(|| {
        Command::new(spock)
            .args(["check", "--help"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|output| {
                let help = String::from_utf8_lossy(&output.stdout);
                (help.contains("--ignore-expect"), help.contains("--exact"))
            })
            .unwrap_or((false, false))
    });
    match (ignore_expect, exact) {
        (true, true) => &["--ignore-expect", "--exact"],
        (true, false) => &["--ignore-expect"],
        (false, true) => &["--exact"],
        (false, false) => &[],
    }
}
