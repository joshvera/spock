//! Records the commit `spock` was built from, for `spock --version` (F0010 provenance): the
//! short hash, with `-dirty` when tracked files had uncommitted changes, or `unknown` outside a
//! git checkout (a published crate). Also configures optional static linking of `bunkerd_bun`.

use std::path::PathBuf;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn main() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    for watched in [".git/HEAD", ".git/index", "crates", "Cargo.lock"] {
        println!("cargo:rerun-if-changed={root}/{watched}");
    }
    let commit = match git(&["-C", root, "rev-parse", "--short", "HEAD"]) {
        Some(hash) => {
            let dirty = git(&["-C", root, "status", "--porcelain", "--untracked-files=no"])
                .is_some_and(|s| !s.is_empty());
            if dirty { format!("{hash}-dirty") } else { hash }
        }
        None => "unknown".to_owned(),
    };
    println!("cargo:rustc-env=SPOCK_COMMIT={commit}");

    println!("cargo:rerun-if-changed=SKILL.md");
    println!("cargo:rustc-check-cfg=cfg(spock_bunkerd_static)");
    println!("cargo:rerun-if-env-changed=SPOCK_BUNKERD_STATIC_LIB");

    let Ok(raw) = std::env::var("SPOCK_BUNKERD_STATIC_LIB") else {
        return;
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return;
    }

    let candidate = PathBuf::from(raw);
    let archive = if candidate.is_dir() { candidate.join("libbunkerd_bun.a") } else { candidate };

    if !archive.is_file() {
        panic!(
            "SPOCK_BUNKERD_STATIC_LIB is set to `{raw}`, but `{}` does not exist",
            archive.display()
        );
    }

    let dir = archive.parent().expect("static archive path must have a parent directory");

    println!("cargo:rustc-cfg=spock_bunkerd_static");
    println!("cargo:rerun-if-changed={}", archive.display());
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static=bunkerd_bun");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    match target_os.as_str() {
        "macos" => {
            println!("cargo:rustc-link-lib=dylib=c++");
            println!("cargo:rustc-link-lib=dylib=icucore");
            println!("cargo:rustc-link-lib=dylib=resolv");
        }
        "linux" => {
            println!("cargo:rustc-link-lib=dylib=stdc++");
            println!("cargo:rustc-link-lib=dylib=pthread");
            println!("cargo:rustc-link-lib=dylib=dl");
            println!("cargo:rustc-link-lib=dylib=m");
        }
        _ => {}
    }
}
