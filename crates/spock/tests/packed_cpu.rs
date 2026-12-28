#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::process::Command;

#[test]
fn packed_cpu_never_reuses_an_ordinary_result_or_hides_a_decline() {
    let cache = tempfile::tempdir().unwrap();
    let check = |mode: Option<&str>, workers: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_spock"));
        cmd.current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .env("SPOCK_CACHE_DIR", cache.path())
            .env_remove("SPOCK_PACKED_CPU")
            .env_remove("SPOCK_VM")
            .env_remove("SPOCK_SLEEP_AFTER")
            .args(["check", "specs/two_phase.spock", "--exact", "--json", "--workers", workers]);
        if let Some(mode) = mode {
            cmd.env("SPOCK_PACKED_CPU", mode);
        }
        let output = cmd.output().unwrap();
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        (output.status.success(), report, String::from_utf8(output.stderr).unwrap())
    };
    let (ok, ordinary, _) = check(None, "1");
    assert!(ok);
    let (ok, packed, notes) = check(Some("require"), "1");
    assert!(ok && notes.contains("experimental packed CPU") && notes.contains("jit"), "{notes}");
    let (ok, fallback, notes) = check(Some("try"), "2");
    assert!(ok && notes.contains("packed CPU declined"), "{notes}");
    for key in ["distinct", "generated", "depth", "outcome", "trace", "unchecked"] {
        assert_eq!(packed[key], ordinary[key], "{key}");
        assert_eq!(fallback[key], ordinary[key], "{key}");
    }
    let (ok, declined, _) = check(Some("require"), "2");
    assert!(!ok);
    assert_eq!(declined["outcome"]["kind"], "error");
}
