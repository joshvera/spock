//! Built-in imports work without an on-disk source directory.
use spock_engine::{Backend, Options, Outcome, check_on};
use spock_types::{Files, load_all_with};

struct Memory(Option<&'static str>);

impl Files for Memory {
    fn read(&self, path: &str) -> Result<String, String> {
        if path.ends_with("spock/math.spock")
            && let Some(source) = self.0
        {
            return Ok(source.into());
        }
        Err(format!("no such module {path}"))
    }
}

#[test]
fn standard_modules_agree_on_both_backends() {
    let source = include_str!("fixtures/stdlib.spock");
    let program = load_all_with("demo.spock", source, None, &Memory(None)).unwrap();
    for backend in [Backend::Vm, Backend::MachineCode] {
        let report = check_on(&program, &Options::exact(), backend);
        assert_eq!(report.outcome, Outcome::Ok, "{backend:?}");
        assert!(report.unchecked.is_empty());
    }
}

#[test]
fn a_local_module_wins_and_its_errors_are_visible() {
    let source = include_str!("fixtures/stdlib.spock");
    let files = Memory(Some("fn clamp(x: Int, lo: Int, hi: Int) -> Int { 42 }"));
    let prog = load_all_with("demo.spock", source, None, &files).unwrap();
    assert!(matches!(
        check_on(&prog, &Options::exact(), Backend::Vm).outcome,
        Outcome::InvariantViolated { .. }
    ));
    assert!(load_all_with("demo.spock", source, None, &Memory(Some("fn invalid("))).is_err());
}
