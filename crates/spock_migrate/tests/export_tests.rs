use std::path::Path;

use spock_migrate::{ExportOptions, ExportTarget, export_spock_file, export_spock_str};

fn repo_spec(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../specs").join(name)
}

#[test]
fn export_die_hard_to_tla_and_quint() {
    let path = repo_spec("die_hard.spock");
    let tla = export_spock_file(&path, ExportTarget::Tla, &ExportOptions::default()).expect("tla");
    assert!(tla.code.contains("---- MODULE DieHard ----"), "{}", tla.code);
    assert!(tla.code.contains("Init =="), "{}", tla.code);
    assert!(tla.code.contains("Next =="), "{}", tla.code);
    assert!(tla.warnings.is_empty(), "unexpected warnings: {:?}", tla.warnings);
    let cfg = tla.cfg.expect("cfg");
    assert!(cfg.contains("INIT Init"), "{cfg}");
    assert!(cfg.contains("NEXT Next"), "{cfg}");
    // Exported TLA+ must parse cleanly with tree-sitter-tlaplus!
    spock_migrate::parse::parse_tla(&tla.code).expect("exported TLA+ parses cleanly");

    let qnt =
        export_spock_file(&path, ExportTarget::Quint, &ExportOptions::default()).expect("quint");
    assert!(qnt.code.contains("module DieHard {"), "{}", qnt.code);
    assert!(qnt.code.contains("action init ="), "{}", qnt.code);
    assert!(qnt.code.contains("action step ="), "{}", qnt.code);
    assert!(qnt.cfg.is_none());
}

#[test]
fn export_tcommit_maps_atoms_and_symmetry_to_tla_and_quint() {
    let path = repo_spec("tcommit.spock");
    let tla = export_spock_file(&path, ExportTarget::Tla, &ExportOptions::default()).expect("tla");
    assert!(tla.code.contains("CONSTANT"), "{}", tla.code);
    assert!(tla.code.contains("VARIABLES"), "{}", tla.code);
    spock_migrate::parse::parse_tla(&tla.code).expect("exported TCommit TLA+ parses cleanly");
    let cfg = tla.cfg.expect("cfg");
    assert!(cfg.contains("CONSTANTS"), "{cfg}");

    let qnt =
        export_spock_file(&path, ExportTarget::Quint, &ExportOptions::default()).expect("quint");
    assert!(qnt.code.contains("module Tcommit {"), "{}", qnt.code);
    assert!(qnt.code.contains("mapBy("), "{}", qnt.code);
}

#[test]
fn export_two_phase_and_fifo_parse_as_valid_tla() {
    for (spec, model) in [
        ("two_phase.spock", None),
        ("hour_clock.spock", Some("hc")),
        ("coffee_can.spock", Some("hundred_beans")),
        ("fifo.spock", None),
    ] {
        let path = repo_spec(spec);
        let opts = ExportOptions { model: model.map(String::from), module_name: None };
        let tla = export_spock_file(&path, ExportTarget::Tla, &opts).expect(spec);
        spock_migrate::parse::parse_tla(&tla.code)
            .unwrap_or_else(|e| panic!("{spec} exported TLA+ failed to parse: {e}\n{}", tla.code));
        let qnt = export_spock_file(&path, ExportTarget::Quint, &opts).expect(spec);
        assert!(qnt.code.contains("action init ="), "{spec}:\n{}", qnt.code);
        assert!(qnt.code.contains("action step ="), "{spec}:\n{}", qnt.code);
    }
}

#[test]
fn export_warns_cleanly_on_spock_only_features() {
    let src = r#"
struct State {
    x: f64,
    q: Rational,
    done: Bool,
}
impl State {
    action init() -> State {
        State { x: f64::from_int(1), q: Rational::new(1, 2), done: false }
    }
    action next(self) -> State {
        Self { ..self, done: true }
    }
    fn goal(self) -> Bool { self.done }
    fn reach() -> Temporal { possibly(State::goal) }
}
model m {
    init = State::init;
    next = State::next;
    properties = [State::reach];
    deadlock = false;
}
"#;
    let tla = export_spock_str(src, ExportTarget::Tla, &ExportOptions::default()).expect("tla");
    assert!(tla.warnings.iter().any(|w| w.contains("float")), "{:?}", tla.warnings);
    assert!(tla.warnings.iter().any(|w| w.contains("Rational")), "{:?}", tla.warnings);
    assert!(tla.warnings.iter().any(|w| w.contains("branching")), "{:?}", tla.warnings);

    let qnt = export_spock_str(src, ExportTarget::Quint, &ExportOptions::default()).expect("quint");
    assert!(qnt.warnings.iter().any(|w| w.contains("float")), "{:?}", qnt.warnings);
    assert!(qnt.warnings.iter().any(|w| w.contains("Rational")), "{:?}", qnt.warnings);
    assert!(qnt.warnings.iter().any(|w| w.contains("temporal")), "{:?}", qnt.warnings);
}
