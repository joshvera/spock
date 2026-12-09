use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const RAW: &str = "const N:Int=2;";
const FORMATTED: &str = "const N: Int = 2;\n";

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn run(root: &Path, args: &[&str], input: Option<&[u8]>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_spock"));
    command
        .current_dir(root)
        .args(args)
        .env("NO_COLOR", "1")
        .env("SPOCK_CACHE_DIR", root.join("cache"));
    if let Some(input) = input {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    } else {
        command.output().unwrap()
    }
}

#[test]
fn default_discovery_is_recursive_and_formats_libraries_without_models() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in [
        "spec/a.spock",
        "spec/deep/b.spock",
        "spec/deep/helper.spock",
        "outside.spock",
        "specs/ignored.spock",
        "spec/.hidden/ignored.spock",
        "spec/target/ignored.spock",
        "spec/node_modules/ignored.spock",
        "spec/dist/ignored.spock",
    ] {
        write(root, name, RAW);
    }
    write(root, "spec/readme.txt", "do not change");
    let output = run(root, &["fmt"], None);
    assert!(output.status.success(), "{output:?}");
    for name in ["spec/a.spock", "spec/deep/b.spock", "spec/deep/helper.spock"] {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), FORMATTED);
    }
    for name in [
        "outside.spock",
        "specs/ignored.spock",
        "spec/.hidden/ignored.spock",
        "spec/target/ignored.spock",
        "spec/node_modules/ignored.spock",
        "spec/dist/ignored.spock",
    ] {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), RAW);
    }
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().lines().collect::<Vec<_>>(),
        [
            "formatted spec/a.spock",
            "formatted spec/deep/b.spock",
            "formatted spec/deep/helper.spock"
        ]
    );
    let again = run(root, &["fmt", "--check"], None);
    assert!(again.status.success(), "{again:?}");
    assert!(again.stdout.is_empty());
}

#[test]
fn check_mode_never_writes_and_returns_one_only_for_formatting_differences() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "lib.spock", RAW);
    let out = run(dir.path(), &["fmt", "--check", "lib.spock"], None);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(fs::read_to_string(dir.path().join("lib.spock")).unwrap(), RAW);
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "would format lib.spock\n");
    assert!(run(dir.path(), &["fmt", "lib.spock"], None).status.success());
    assert!(run(dir.path(), &["fmt", "--check", "lib.spock"], None).status.success());
}

#[test]
fn explicit_directories_paths_with_spaces_and_overlapping_arguments_work_once() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "other dir/a.spock", RAW);
    write(dir.path(), "other dir/nested/b.spock", RAW);
    let out = run(dir.path(), &["fmt", "other dir", "other dir/a.spock", "./other dir"], None);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap().lines().count(), 2);
    assert_eq!(fs::read_to_string(dir.path().join("other dir/nested/b.spock")).unwrap(), FORMATTED);
}

#[test]
fn one_bad_file_prevents_all_writes_and_reports_its_location() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/a.spock", RAW);
    write(dir.path(), "spec/z.spock", "const BAD: Int = ;");
    for args in [vec!["fmt"], vec!["fmt", "--check"]] {
        let out = run(dir.path(), &args, None);
        assert_eq!(out.status.code(), Some(150), "{out:?}");
        assert_eq!(fs::read_to_string(dir.path().join("spec/a.spock")).unwrap(), RAW);
        assert_eq!(
            fs::read_to_string(dir.path().join("spec/z.spock")).unwrap(),
            "const BAD: Int = ;"
        );
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains("spec/z.spock") && err.contains("const BAD"), "{err}");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn absent_empty_and_non_directory_default_roots_are_errors_without_fallback() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "outside.spock", RAW);
    let missing = run(dir.path(), &["fmt"], None);
    assert_eq!(missing.status.code(), Some(150));
    fs::create_dir(dir.path().join("spec")).unwrap();
    assert_eq!(run(dir.path(), &["fmt"], None).status.code(), Some(150));
    fs::remove_dir(dir.path().join("spec")).unwrap();
    write(dir.path(), "spec", RAW);
    assert_eq!(run(dir.path(), &["fmt"], None).status.code(), Some(150));
    assert_eq!(fs::read_to_string(dir.path().join("outside.spock")).unwrap(), RAW);
}

#[test]
fn stdin_is_source_only_and_check_mode_is_silent() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), &["fmt", "-"], Some(RAW.as_bytes()));
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, FORMATTED.as_bytes());
    assert!(out.stderr.is_empty());
    let changed = run(dir.path(), &["fmt", "--check", "-"], Some(RAW.as_bytes()));
    assert_eq!(changed.status.code(), Some(1));
    assert!(changed.stdout.is_empty());
    let same = run(dir.path(), &["fmt", "--check", "-"], Some(FORMATTED.as_bytes()));
    assert!(same.status.success(), "{same:?}");
    assert!(same.stdout.is_empty() && same.stderr.is_empty());
    let empty = run(dir.path(), &["fmt", "-"], Some(b" \r\n"));
    assert!(empty.status.success() && empty.stdout.is_empty());
}

#[test]
fn malformed_stdin_invalid_utf8_and_mixed_stdin_paths_produce_no_output() {
    let dir = tempfile::tempdir().unwrap();
    for input in [b"const = ;".as_slice(), b"\xff"] {
        let out = run(dir.path(), &["fmt", "-"], Some(input));
        assert_eq!(out.status.code(), Some(150), "{out:?}");
        assert!(out.stdout.is_empty());
    }
    write(dir.path(), "lib.spock", RAW);
    let mixed = run(dir.path(), &["fmt", "-", "lib.spock"], None);
    assert_eq!(mixed.status.code(), Some(150));
    assert_eq!(fs::read_to_string(dir.path().join("lib.spock")).unwrap(), RAW);
}

#[test]
fn unresolved_imports_and_type_errors_do_not_require_a_checker() {
    let dir = tempfile::tempdir().unwrap();
    let source = "use nonexistent as b;const N:Bool=42;";
    write(dir.path(), "library.spock", source);
    let out = run(dir.path(), &["fmt", "library.spock"], None);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join("library.spock")).unwrap(),
        "use nonexistent as b;\n\nconst N: Bool = 42;\n"
    );
    assert!(!dir.path().join("cache").exists());
}

#[cfg(unix)]
#[test]
fn readonly_files_block_a_write_batch_but_remain_checkable() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "spec/a.spock", RAW);
    write(dir.path(), "spec/z.spock", RAW);
    fs::set_permissions(dir.path().join("spec/z.spock"), fs::Permissions::from_mode(0o444))
        .unwrap();
    let out = run(dir.path(), &["fmt"], None);
    assert_eq!(out.status.code(), Some(150), "{out:?}");
    assert_eq!(fs::read_to_string(dir.path().join("spec/a.spock")).unwrap(), RAW);
    assert_eq!(run(dir.path(), &["fmt", "--check"], None).status.code(), Some(1));
}

#[cfg(unix)]
#[test]
fn replacement_preserves_mode_bits_and_leaves_no_temporary_files() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lib.spock");
    fs::write(&path, RAW).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let out = run(dir.path(), &["fmt", "lib.spock"], None);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o640);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    use std::os::unix::fs::MetadataExt;
    let inode = fs::metadata(dir.path().join("lib.spock")).unwrap().ino();
    assert!(run(dir.path(), &["fmt", "lib.spock"], None).status.success());
    assert_eq!(fs::metadata(dir.path().join("lib.spock")).unwrap().ino(), inode);
}

#[cfg(unix)]
#[test]
fn file_symlinks_can_be_checked_but_are_not_replaced_or_followed_for_writes() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "target.spock", RAW);
    write(dir.path(), "spec/a.spock", RAW);
    symlink("../target.spock", dir.path().join("spec/z.spock")).unwrap();
    symlink(".", dir.path().join("spec/loop")).unwrap();
    let out = run(dir.path(), &["fmt"], None);
    assert_eq!(out.status.code(), Some(150), "{out:?}");
    assert_eq!(fs::read_to_string(dir.path().join("spec/a.spock")).unwrap(), RAW);
    assert_eq!(fs::read_to_string(dir.path().join("target.spock")).unwrap(), RAW);
    assert!(
        fs::symlink_metadata(dir.path().join("spec/z.spock")).unwrap().file_type().is_symlink()
    );
    assert_eq!(run(dir.path(), &["fmt", "--check", "spec/z.spock"], None).status.code(), Some(1));
    let explicit = run(dir.path(), &["fmt", "target.spock"], None);
    assert!(explicit.status.success(), "{explicit:?}");
    assert!(run(dir.path(), &["fmt", "--check", "spec/z.spock"], None).status.success());
    symlink("missing", dir.path().join("spec/broken.spock")).unwrap();
    assert_eq!(run(dir.path(), &["fmt", "--check"], None).status.code(), Some(150));
}

#[test]
fn real_checker_results_are_equal_before_and_after_formatting() {
    let dir = tempfile::tempdir().unwrap();
    let source = "struct State{x:0..=3,y:Int}impl State{action init()->State{State{x:0,y:0}}action next(self)->State{(Self{..self,x:(self.x+1)%4,y:if self.x==0{0}else{0}}).probe()}fn probe(self)->State{self}fn safe(self)->Bool{self.x<3}}model bug{init=State::init;next=State::next;invariants=[State::safe];expect=invariant(State::safe);}";
    write(dir.path(), "bug.spock", source);
    let peer = source
        .replace("self.x<3", "self.x<=3")
        .replace("expect=invariant(State::safe);", "expect=ok;");
    write(dir.path(), "peer.spock", &peer);
    let check = |path| {
        run(
            dir.path(),
            &["check", path, "--ignore-expect", "--json", "--workers", "1", "--no-cache"],
            None,
        )
    };
    let before = [check("bug.spock"), check("peer.spock")];
    assert_eq!(before[0].status.code(), Some(12), "{:?}", before[0]);
    assert!(before[1].status.success(), "{:?}", before[1]);
    let fmt = run(dir.path(), &["fmt", "bug.spock"], None);
    assert!(fmt.status.success(), "{fmt:?}");
    let after = [check("bug.spock"), check("peer.spock")];
    assert_eq!(fs::read_to_string(dir.path().join("peer.spock")).unwrap(), peer);
    for (before, after) in before.into_iter().zip(after) {
        assert_eq!(before.status.code(), after.status.code());
        let mut a: serde_json::Value = serde_json::from_slice(&before.stdout).unwrap();
        let mut b: serde_json::Value = serde_json::from_slice(&after.stdout).unwrap();
        a.as_object_mut().unwrap().remove("seconds");
        b.as_object_mut().unwrap().remove("seconds");
        assert_eq!(a, b);
    }
}
