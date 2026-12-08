//! Records the commit `spock` was built from, for `spock --version` (F0010 provenance): the
//! short hash, with `-dirty` when tracked files had uncommitted changes, or `unknown` outside a
//! git checkout (a published crate).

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
}
