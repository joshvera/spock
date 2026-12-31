use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_file};

#[test]
fn scoped_cfg_assignments_reach_internal_calls_and_leave_other_bindings_alone() {
    let dir = std::env::temp_dir().join(format!("spock-scope-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("Library.tla"),
        r#"---- MODULE Library ----
EXTENDS Naturals
Seed == 17
N == 99
Width == 99
Cost(x) == 2 * x
Size(s) == 0
Bill == Cost(N)
===="#,
    )
    .unwrap();
    let path = dir.join("Root.tla");
    std::fs::write(
        &path,
        r#"---- MODULE Root ----
EXTENDS Naturals, Sequences
A == INSTANCE Library
B == INSTANCE Library
Seed == 3
N == 21
Triple(x) == 3 * x
ASSUME A!N = 3
ASSUME B!Bill = 9
ASSUME A!Seed = 17
ASSUME N = 21
ASSUME A!Width = 5
ASSUME A!Size(<<3, 4>>) = 2
ASSUME B!Size(<<5>>) = 1
===="#,
    )
    .unwrap();
    let cfg = "CONSTANT N <- [Library] Seed\nCONSTANT Width = [Library] 5\nCONSTANT Cost <- [Library] Triple\nCONSTANT Size <- [Library] Len\n";
    let translate = |config: &str| {
        std::fs::write(path.with_extension("cfg"), config).unwrap();
        migrate_file(&path, None, &MigrateOptions::default())
    };
    for (config, valid) in [(cfg.to_string(), true), (cfg.replace("] 5", "] 4"), false)] {
        let result = translate(&config).unwrap();
        assert!(
            result.typecheck_errors.is_empty(),
            "{:?}\n{}",
            result.typecheck_errors,
            result.code
        );
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        let model = spock_types::load("root.spock", &result.code, None).unwrap();
        match check(&model, &Options::exact()).outcome {
            Outcome::Ok if valid => (),
            Outcome::AssumptionViolated { .. } if !valid => (),
            other => panic!("unexpected outcome {other:?}"),
        }
    }
    assert!(translate(&cfg.replace("] Len", "] Seed")).is_err());
    assert!(translate(&cfg.replace("Width =", "Unknown =")).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
