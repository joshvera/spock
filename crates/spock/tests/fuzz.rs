//! Integration test for `spock x fuzz` (AFL coverage-guided differential fuzzer).

use std::path::Path;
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
    assert!(out.status.success(), "spock x fuzz failed:\nstdout:\n{stdout}\nstderr:\n{stderr}");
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

/// The inputs `spock x fuzz` with `args` names, each before it runs it.
fn inputs(args: &[&str]) -> Vec<String> {
    let out = Command::new(spock_bin()).args(["x", "fuzz"]).args(args).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "spock x fuzz failed:\n{stderr}");
    stderr
        .lines()
        .filter(|line| line.starts_with("spock x fuzz: input "))
        .map(str::to_owned)
        .collect()
}

/// What is fuzzed depends on the seed and the corpus, not on how long anything took, so a run
/// that stalls can be run again. Each input is named before it runs.
#[test]
fn fuzz_names_each_input_and_the_seed_decides_them() {
    // Copies of one spec cover the same edges with sources of one length, so anything else
    // that says which is preferred for an edge changes what is picked.
    let spec = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../specs/tcommit.spock");
    let dir = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        std::fs::copy(&spec, dir.path().join(format!("{name}.spock"))).unwrap();
    }
    let dir = dir.path().to_str().unwrap();
    let run = |workers| {
        let args = [dir, "--count", "40", "--seed", "0x59EC5", "--max-distinct", "300"];
        inputs(&[&args[..], &["--workers", workers]].concat())
    };
    let first = run("2");
    // 8 from the corpus and 40 more.
    assert_eq!(first.len(), 48, "{first:#?}");
    assert!(first[0].starts_with("spock x fuzz: input 1: ") && first[0].ends_with("a.spock"));
    // Different timing: more workers, and a second run.
    for workers in ["2", "4"] {
        assert_eq!(run(workers), first);
    }
}

/// A solver may answer in time on one run and not on the next, so what it answers doesn't
/// choose inputs: asking changes nothing about what is fuzzed.
#[test]
fn fuzz_inputs_do_not_depend_on_what_a_solver_answers() {
    // By input 19 of this seed, counting answers as coverage picks another spec.
    let args = ["--count", "25", "--seed", "0x5177", "--max-distinct", "500"];
    let asking = [&args[..], &["--smt", "--prove", "--solver", "native"]].concat();
    assert_eq!(inputs(&asking), inputs(&args));
}
