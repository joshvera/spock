//! Integration test for `spock x fuzz` (AFL coverage-guided differential fuzzer).

use std::process::Command;

fn spock_bin() -> &'static str {
    env!("CARGO_BIN_EXE_spock")
}

#[test]
fn fuzz_covers_all_archetypes_and_core_oracles_cleanly() {
    let out = Command::new(spock_bin())
        .args([
            "x",
            "fuzz",
            "--count",
            "20",
            "--seed",
            "0xC0FFEE",
            "--max-distinct",
            "300",
            "--metamorphic",
            "--parser-havoc",
            "--lint",
            "--lsp",
            "--migrate",
            "--coverage",
            "--json",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "spock x fuzz failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let last_line = stdout.lines().last().expect("expected JSON summary line");
    let v: serde_json::Value = serde_json::from_str(last_line)
        .unwrap_or_else(|e| panic!("invalid JSON summary `{last_line}`: {e}"));
    assert_eq!(v["kind"], "summary");
    assert_eq!(v["findings"], 0);
    assert!(v["models_checked"].as_u64().unwrap_or(0) >= 17, "summary: {v}");
    assert!(v["afl_edges"].as_u64().unwrap_or(0) > 100, "summary: {v}");
    assert!(v["vm_checks"].as_u64().unwrap_or(0) >= 17, "summary: {v}");
    assert!(v["fmt_checks"].as_u64().unwrap_or(0) >= 17, "summary: {v}");
    assert!(v["lsp_checks"].as_u64().unwrap_or(0) >= 17, "summary: {v}");
    assert!(v["migrate_checks"].as_u64().unwrap_or(0) >= 17, "summary: {v}");
    let sem_pct = v["semantic_coverage"]["pct"].as_f64().unwrap_or(0.0);
    assert!(sem_pct >= 98.0, "expected >=98% semantic coverage, got {sem_pct}%: {v}");
}
