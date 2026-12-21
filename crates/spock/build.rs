use std::path::PathBuf;

fn main() {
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
    let archive = if candidate.is_dir() {
        candidate.join("libbunkerd_bun.a")
    } else {
        candidate
    };

    if !archive.is_file() {
        panic!(
            "SPOCK_BUNKERD_STATIC_LIB is set to `{raw}`, but `{}` does not exist",
            archive.display()
        );
    }

    let dir = archive
        .parent()
        .expect("static archive path must have a parent directory");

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
