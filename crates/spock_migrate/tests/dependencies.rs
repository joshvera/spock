use spock_migrate::{MigrateOptions, migrate_file};
use std::fs;

fn graph(files: &[(&str, &str)]) -> Result<(), String> {
    let root = std::env::temp_dir().join(format!(
        "spock-import-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    fs::create_dir(&root).unwrap();
    for (name, body) in files {
        let text = format!("---- MODULE {name} ----\n{body}\n====\n");
        fs::write(root.join(format!("{name}.tla")), text).unwrap();
    }
    let out = migrate_file(&root.join("Entry.tla"), None, &MigrateOptions::default()).map(|_| ());
    fs::remove_dir_all(&root).unwrap();
    out
}

#[test]
fn missing_dependencies_cannot_disappear_from_a_passing_model() {
    for import in [
        "EXTENDS Naturals, MissingSpockModule",
        "INSTANCE MissingSpockModule",
        "M == INSTANCE MissingSpockModule",
    ] {
        let src = format!("{import}\nVARIABLE x\nInit == x = 0\nNext == UNCHANGED x");
        let err = graph(&[("Entry", &src)]).unwrap_err();
        assert!(err.contains("MissingSpockModule"), "{import}: {err}");
    }
    let err = graph(&[("Entry", "M == INSTANCE Inner"), ("Inner", "EXTENDS MissingSpockModule")])
        .unwrap_err();
    assert!(err.contains("MissingSpockModule"), "{err}");
}

#[test]
fn dependencies_distinguish_a_diamond_from_a_cycle() {
    graph(&[
        ("Entry", "EXTENDS Left, Right"),
        ("Left", "EXTENDS Base"),
        ("Right", "EXTENDS Base"),
        ("Base", "EXTENDS Integers"),
    ])
    .unwrap();
    let err = graph(&[("Entry", "EXTENDS Left"), ("Left", "EXTENDS Entry")]).unwrap_err();
    assert!(err.contains("cyclic"), "{err}");
}
