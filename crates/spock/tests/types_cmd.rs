use std::{
    path::Path,
    process::{Command, Output},
};

const SPEC: &str = r#"
    type Who;
    type Msg = | Empty | One(u64) | Pair(Int, Bool) | Named { who: Who }
    type Chain = | End | Link { rest: Chain }
    struct Detail { export: Bool, score: 0..=9 }
    struct State {
        detail: Detail, items: Seq<Msg>, members: Set<Who>,
        ledger: Map<Who, (u64, Bool)>, last: Option<Who>, chain: Chain
    }
    impl State {
        action init() -> State {
            State { detail: Detail { export: false, score: 0 }, items: [],
                    members: {}, ledger: {}, last: None, chain: End }
        }
        action record(self, who: Who, data: u64, verdict: Option<Who>) -> State {
            Self { ..self, detail: Detail { export: true, score: 1 },
                   ledger: self.ledger.update(who, (data, true)), last: verdict }
        }
        action unused(self) -> State { self }
        action next(self) -> State {
            any who: Who { self.record(who, 18446744073709551615u64, None) }
        }
    }
    model demo {
        type Who = {alice, bob};
        init = State::init;
        next = State::next;
    }
"#;

const INITIAL: &str = r#"{"action":"init","args":[],"state":{"detail":{"score":0}}}"#;
const STEP: &str = r#"{"action":"State::record","args":["alice",{"type":"u64","value":"18446744073709551615"},null],"state":{"ledger":[["alice",[{"type":"u64","value":"18446744073709551615"},true]]],"last":null}}"#;

fn run(args: &[&str], spec: &Path, more: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_spock")).args(args).arg(spec).args(more).output().unwrap()
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn generates_types_for_trace_wire_shapes() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("demo.spock");
    std::fs::write(&spec, SPEC).unwrap();
    let ts = success(run(&["x", "types"], &spec, &[]));
    assert_eq!(ts, success(run(&["x", "types"], &spec, &["--model", "demo"])));
    for expected in [
        "export type State = Spock_State;",
        "export type StateObservation = Observed_State;",
        "export interface Spock_Detail {",
        "export type Spock_Who = \"alice\" | \"bob\";",
        "export type Spock_Msg = ",
        "only safe integers round-trip exactly in JS",
        "export type InitAction = \"State::init\" | \"init\";",
        "export type StepAction = \"State::record\" | \"record\";",
        "export type TraceEvent = InitEvent | StepEvent;",
        "readonly \"init\": readonly [];",
        "readonly \"State::record\": readonly [Spock_Who",
        "readonly \"export\"?: boolean;",
        "\"alice\" | \"bob\"",
        "readonly \"type\": \"u64\"; readonly \"value\": `${bigint}`",
        "readonly \"One\": { readonly \"type\": \"u64\";",
        "readonly \"Pair\": readonly [number, boolean]",
        "readonly \"who\": Spock_Who",
        "null | \"None\" |",
        "readonly \"Some\": Spock_Who",
        "export type Spock_Chain = \"End\" |",
        "readonly \"Link\": { readonly \"rest\": Spock_Chain",
        "readonly \"ledger\": readonly (readonly [Spock_Who,",
    ] {
        assert!(ts.contains(expected), "missing {expected:?}\n{ts}");
    }
    assert!(!ts.contains("State::unused"));

    let trace = dir.path().join("run.jsonl");
    std::fs::write(&trace, format!("{INITIAL}\n{STEP}\n")).unwrap();
    let out = run(&["trace"], &spec, &[trace.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );

    if let Some(tsc) = std::env::var_os("SPOCK_TSC") {
        std::fs::write(dir.path().join("trace.ts"), ts).unwrap();
        let mut check = format!(
            "\
            import type {{ InitEvent, Spock_Who, State, StepEvent, TraceEvent }} from './trace';\n\
            export const start: InitEvent = {INITIAL};\n\
            export const step: StepEvent = {STEP};\n"
        );
        check.push_str(r#"
            const who: Spock_Who = 'bob';
            const wide = { type: 'u64', value: '18446744073709551615' } as const;
            export const unknown: TraceEvent = { action: null, args: null };
            export const state: State = { detail: { export: true, score: 1 }, members: [who], items: [{ One: wide }, { Pair: [2, true] }], ledger: [], last: { Some: 'bob' }, chain: { Link: { rest: 'End' } } };
            // @ts-expect-error Record is not an initial action.
            export const premature: InitEvent = { action: 'record' };
            // @ts-expect-error There is no arbitrary action name.
            export const arbitrary: TraceEvent = { action: 'made_up' };
            // @ts-expect-error An observation cannot introduce a new state field.
            export const extraField: StepEvent = { state: { secret: true } };
            // @ts-expect-error Named events preserve argument positions and arity.
            export const missing: StepEvent = { action: 'record', args: ['alice', wide] };
            // @ts-expect-error The model supplies the only atoms.
            export const wrongAtom: StepEvent = { action: 'record', args: ['mallory', wide, null] };
            // @ts-expect-error The fixed-width value is a decimal string, not a JS number.
            export const rounded: StepEvent = { action: 'record', args: ['alice', { type: 'u64', value: 18446744073709551615 }, null] };
            // @ts-expect-error The JSON trace reader requires a singleton constructor object.
            export const doubleTag: StepEvent = { state: { items: [{ One: wide, Pair: [2, true] }] } };
            // @ts-expect-error Only argument slots and Option fields accept null.
            export const nullField: StepEvent = { state: { items: null } };
            // @ts-expect-error A nested struct observation must name at least one field.
            export const emptyObservation: StepEvent = { state: { detail: {} } };
        "#);
        std::fs::write(dir.path().join("check.ts"), check).unwrap();
        let out = Command::new(tsc)
            .current_dir(dir.path())
            .args(["--strict", "--noEmit", "--skipLibCheck", "check.ts"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
    }
}

#[test]
fn model_selection_errors_do_not_write_types() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("selection.spock");
    std::fs::write(&spec, format!("{SPEC}\nmodel alternate {{ ..demo; type Who = {{carol}}; }}"))
        .unwrap();
    for args in [&[][..], &["--model", "missing"][..]] {
        let out = run(&["x", "types"], &spec, args);
        assert_eq!(out.status.code(), Some(150));
        assert!(out.stdout.is_empty());
        assert!(!out.stderr.is_empty());
    }
    let alternate = success(run(&["x", "types"], &spec, &["--model", "alternate"]));
    assert!(alternate.contains(" = \"carol\";"));
    assert!(!alternate.contains("alice"));
}

#[test]
fn float_types_include_non_finite_json_wire_strings() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("floats.spock");
    std::fs::write(
        &spec,
        r#"
struct State { a: f8, b: f16, c: f32, d: f64 }
impl State {
    action init() -> State { State { a: 1.0f8, b: 1.0f16, c: 1.0f32, d: 1.0 } }
    action next(self) -> State { self }
}
model m { init = State::init; next = State::next; }
"#,
    )
    .unwrap();
    let generated = success(run(&["x", "types"], &spec, &["--model", "m"]));
    assert!(generated.contains("readonly \"a\": number | \"NaN\";"), "{generated}");
    assert!(
        generated.contains("readonly \"b\": number | \"NaN\" | \"Infinity\" | \"-Infinity\";"),
        "{generated}"
    );
    assert!(
        generated.contains("readonly \"d\": number | \"NaN\" | \"Infinity\" | \"-Infinity\";"),
        "{generated}"
    );
}

#[test]
fn assumptions_only_model_has_no_trace_schema() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("assumes.spock");
    std::fs::write(&spec, "fn yes() -> Bool { true }\nmodel demo { assumptions = [yes]; }")
        .unwrap();
    let out = run(&["x", "types"], &spec, &[]);
    assert_eq!(out.status.code(), Some(150));
    assert!(out.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("a trace needs a model with `init` and `next`")
    );
}
