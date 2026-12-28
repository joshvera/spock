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

#[test]
fn generates_a_rust_driver_with_a_method_per_step_action() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("demo.spock");
    std::fs::write(&spec, SPEC).unwrap();
    let rust = success(run(&["types"], &spec, &["--lang", "rust"]));
    // A typed method per step action, none for an action `next` never takes.
    assert!(rust.contains("pub trait Driver: Sized {"), "{rust}");
    assert!(
        rust.contains(
            "fn record(&mut self, who: Who, data: BitVec, verdict: SpockOption<Who>) -> Result<Applied, DriverError>;"
        ),
        "{rust}"
    );
    assert!(!rust.contains("fn unused("), "{rust}");
    assert!(rust.contains("fn observe(&self) -> Result<Observation, DriverError>;"), "{rust}");
    // The driver contract: a step is taken, refused or unsupported, and an `Err` is the
    // driver's own failure, which aborts a run, or an output the model's types exclude,
    // which fails it.
    assert!(rust.contains("pub enum Applied {\n"), "{rust}");
    assert!(rust.contains("    Refused(String),\n    /// The driver can't"), "{rust}");
    assert!(rust.contains("    Unsupported(String),\n}"), "{rust}");
    assert!(rust.contains("pub enum DriverError {\n"), "{rust}");
    assert!(rust.contains("    Broken(String),\n"), "{rust}");
    assert!(rust.contains("    Unmodelled(String),\n}"), "{rust}");
    assert!(rust.contains("    fn close(self) -> Result<(), DriverError> {"), "{rust}");
    assert!(
        rust.contains(
            "pub fn dispatch<D: Driver>(driver: &mut D, action: &Action) -> Result<Applied, DriverError> {"
        ),
        "{rust}"
    );
    assert!(
        rust.contains(
            "        Action::Record { who: a0, data: a1, verdict: a2 } => driver.record(a0, a1, a2),"
        ),
        "{rust}"
    );
    // Wire shapes the trace reader takes: maps as pairs, a recursive variant boxed.
    assert!(rust.contains("pub ledger: Option<Map<Who, (BitVec, bool)>>,"), "{rust}");
    assert!(rust.contains("rest: Box<Chain>"), "{rust}");
    assert!(rust.contains("\"State::record\" | \"record\" => Ok(Action::Record {"), "{rust}");
}

const FINITE: &str = r#"
    type Who;
    const TOP: Int = { w for w: Who }.len();
    struct Note { who: Who, urgent: Bool }
    struct State { at: Map<Who, 0..=2>, notes: Set<Note> }
    impl State {
        action init() -> State { State { at: { w -> 0 for w: Who }, notes: {} } }
        action move(self, who: Who, to: 0..=2) -> State {
            require self.at[who] != to;
            Self { ..self, at: self.at.update(who, to) }
        }
        action post(self, note: Note, also: Option<Who>) -> State {
            Self { ..self, notes: self.notes | {note} }
        }
        action count(self, n: Int) -> State { self }
        action skip(self, n: Int) -> State { self }
        action wait(self, k: 1..=TOP) -> State { self }
        action pick(self, who: Who, n: Int) -> State { self }
        action step(self) -> State {
            any w: Who { any c in 1..=(TOP + 1) { self.pick(w, -c) } }
        }
        action next(self) -> State {
            any {
                any who: Who, to: 0..=2 { self.move(who, to) },
                any n: Note { self.post(n, None) },
                self.count(0),
                self.count(2),
                any w: Who { self.skip(self.at[w] + 1) },
                any k: 1..=TOP { self.wait(k) },
                self.step(),
                any w: Who { self.pick(w, 7) },
            }
        }
    }
    model demo {
        type Who = {alice, bob};
        init = State::init;
        next = State::next;
    }
"#;

#[test]
fn generates_a_typescript_driver_on_request() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("demo.spock");
    std::fs::write(&spec, FINITE).unwrap();
    // Without --driver the output stays declarations only.
    let types = success(run(&["types"], &spec, &[]));
    assert!(!types.contains("export interface Driver"), "{types}");
    assert!(!types.contains("export function"), "{types}");

    let ts = success(run(&["types"], &spec, &["--driver"]));
    assert!(ts.starts_with("// Generated by `spock types --driver`."), "{ts}");
    assert!(
        ts.contains(
            "  | { readonly action: \"State::post\"; readonly args: readonly [Spock_Note, Spock_Option_Who_] }"
        ),
        "{ts}"
    );
    assert!(ts.contains("  init(state: State): Promise<void>;"), "{ts}");
    assert!(ts.contains("  move(who: Spock_Who, to: number): Promise<Applied>;"), "{ts}");
    assert!(
        ts.contains("export function dispatch(driver: Driver, step: Action): Promise<Applied> {"),
        "{ts}"
    );
    assert!(ts.contains("  | { readonly kind: \"refused\"; readonly reason: string }"), "{ts}");
    assert!(
        ts.contains("  | { readonly kind: \"unsupported\"; readonly reason: string };"),
        "{ts}"
    );
    assert!(ts.contains("export class DriverError extends Error {"), "{ts}");
    assert!(ts.contains("export class Unmodelled extends Error {"), "{ts}");
    assert!(ts.contains("  observe(): Promise<StateObservation>;"), "{ts}");
    assert!(ts.contains("      return driver.move(...step.args);"), "{ts}");
    // Inputs over finite domains: an Option is "None" or {"Some": v}, a struct an object; an
    // Int argument takes the values next binds it to, and an action whose Int argument next
    // reads from the state is left out of Action.all(), and says why.
    assert!(ts.contains(r#"  ["State::move", [["alice","bob"],[0,1,2]]],"#), "{ts}");
    // A computed constant bounds a range as the engine evaluates it.
    assert!(ts.contains(r#"  ["State::wait", [[1,2]]],"#), "{ts}");
    assert!(ts.contains(r#"["None",{"Some":"alice"},{"Some":"bob"}]"#), "{ts}");
    assert!(ts.contains(r#"{"urgent":false,"who":"alice"}"#), "{ts}");
    assert!(ts.contains(r#"  ["State::count", [[0,2]]],"#), "{ts}");
    // Through an action next calls, with arithmetic on the constants and binders.
    assert!(ts.contains(r#"  ["State::pick", [["alice","bob"],[-1,-2,-3,7]]],"#), "{ts}");
    assert!(!ts.contains(r#"  ["State::skip","#), "{ts}");
    assert!(
        ts.contains(
            r#"omitted: { "State::skip": "an Int argument has no finite list of values" }"#
        ),
        "{ts}"
    );
    assert!(ts.contains("  \"move\": [\"State::move\", 2],"), "{ts}");
    // With --driver an observation may say one key of a map at a time, as `"at[alice]"`.
    assert!(ts.contains("  readonly [key: `at[${string}]`]: number;"), "{ts}");
    assert!(ts.contains("  close?(): Promise<void>;"), "{ts}");
}

#[test]
fn rust_driver_lists_every_finite_input() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("demo.spock");
    std::fs::write(&spec, FINITE).unwrap();
    let rust = success(run(&["types"], &spec, &["--lang", "rust"]));
    assert!(rust.contains("    pub fn all() -> Vec<Action> {"), "{rust}");
    assert!(rust.contains(r#"["State::move",[["alice","bob"],[0,1,2]]]"#), "{rust}");
    assert!(rust.contains(r#"["State::count",[[0,2]]]"#), "{rust}");
    assert!(
        rust.contains(
            r#"pub const OMITTED: &[(&str, &str)] = &[("State::skip", "an Int argument has no finite list of values")];"#
        ),
        "{rust}"
    );
}

fn spec_error(out: Output) -> String {
    assert_eq!(out.status.code(), Some(150), "{}", String::from_utf8_lossy(&out.stdout));
    assert!(out.stdout.is_empty(), "{}", String::from_utf8_lossy(&out.stdout));
    String::from_utf8(out.stderr).unwrap()
}

/// A model with `body` in `impl State` and `state` as the state's fields.
fn names_spec(state: &str, body: &str) -> String {
    format!(
        "type Who;\nstruct State {{ {state} }}\nimpl State {{\n{body}\n}}\n\
         model demo {{ type Who = {{alice}}; init = State::init; next = State::next; }}\n"
    )
}

#[test]
fn rust_refuses_names_that_collide() {
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (
            "fields",
            names_spec(
                "foo_bar: Bool, fooBar: Bool",
                "action init() -> State { State { foo_bar: false, fooBar: false } }\n\
                 action next(self) -> State { self }",
            ),
            r#"fields of State: "foo_bar" and "fooBar" are both `foo_bar` in Rust; rename one"#,
        ),
        (
            "parameters",
            names_spec(
                "on: Bool",
                "action init() -> State { State { on: false } }\n\
                 action set(self, to_who: Who, toWho: Who) -> State { self }\n\
                 action next(self) -> State { any a: Who, b: Who { self.set(a, b) } }",
            ),
            r#"parameters of State::set: "to_who" and "toWho" are both `to_who` in Rust"#,
        ),
        (
            "methods",
            names_spec(
                "on: Bool",
                "action init() -> State { State { on: false } }\n\
                 action go_on(self) -> State { Self { ..self, on: true } }\n\
                 action goOn(self) -> State { Self { ..self, on: false } }\n\
                 action next(self) -> State { any { self.go_on(), self.goOn() } }",
            ),
            r#"actions: "State::go_on" and "State::goOn" are both `GoOn` in Rust"#,
        ),
    ];
    for (name, text, expected) in cases {
        let spec = dir.path().join(format!("{name}.spock"));
        std::fs::write(&spec, text).unwrap();
        let err = spec_error(run(&["types", "--lang", "rust"], &spec, &[]));
        assert!(err.contains(expected), "{name}: {err}");
    }
}

#[test]
fn rust_driver_names_avoid_its_own_code() {
    // A parameter named `driver`, actions named like the driver's own methods, and a field
    // named `crate` (which can't be `r#crate`) all compile: the CI corpus job compiles
    // redteam/codegen/fixtures/awkward_names.spock; here the names are checked.
    let spec = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../redteam/codegen/fixtures/awkward_names.spock");
    let rust = success(run(&["types", "--lang", "rust"], &spec, &[]));
    for expected in [
        "    fn close_action(&mut self, driver: bool, step: Vec_1) -> Result<Applied, DriverError>;",
        "    fn observe_action(&mut self, args: Result_0) -> Result<Applied, DriverError>;",
        "        Action::Close { driver: a0, step: a1 } => driver.close_action(a0, a1),",
        "    pub crate_: Option<Box_4>,",
        "pub enum Result_0 {",
        "    Self_,",
        "    fn sort(&mut self, o: Ord_2, s: Sized_3) -> Result<Applied, DriverError>;",
    ] {
        assert!(rust.contains(expected), "missing {expected:?}\n{rust}");
    }
    let ts = success(run(&["types", "--driver"], &spec, &[]));
    assert!(
        ts.contains("  close_action(driver: boolean, step: Spock_Vec): Promise<Applied>;"),
        "{ts}"
    );
    assert!(ts.contains("  \"State::new\"(): Promise<Applied>;"), "{ts}");
}

#[test]
fn driver_flag_is_for_typescript() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("demo.spock");
    std::fs::write(&spec, FINITE).unwrap();
    let out = run(&["types", "--lang", "rust", "--driver"], &spec, &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--driver is for --lang ts"));
}

#[test]
fn serves_models_with_properties_a_trace_does_not_decide() {
    // A branching property doesn't stop a driver: `spock trace` lists it as unchecked.
    let spec = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../specs/recovery_choices.spock");
    for lang in ["rust", "ts"] {
        let out = run(&["types", "--lang", lang], &spec, &["--model", "recoverable"]);
        assert_eq!(out.status.code(), Some(0), "{lang}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(!out.stdout.is_empty(), "{lang}");
    }
}

/// A driver gives the test's inputs and lists the system's own steps, which it waits for
/// (F0011); a hidden step is neither.
#[test]
fn a_driver_gives_inputs_and_lists_own_steps() {
    let spec_text = r#"
        struct State { sent: Bool, got: Bool, lost: Bool }
        impl State {
            action init() -> State { State { sent: false, got: false, lost: false } }
            action send(self) -> State { require !self.sent; Self { ..self, sent: true } }
            action reply(self) -> State { require self.sent && !self.got; Self { ..self, got: true } }
            action lose(self) -> State { require self.sent; Self { ..self, lost: true } }
            action next(self) -> State { any { self.send(), self.reply(), self.lose() } }
        }
        model m {
            init = State::init; next = State::next;
            hidden = [State::lose]; inputs = [State::send];
        }
    "#;
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("own.spock");
    std::fs::write(&spec, spec_text).unwrap();
    let rust = success(run(&["types"], &spec, &["--lang", "rust"]));
    assert!(rust.contains(r#"pub const OWN: &[&str] = &["State::reply"];"#), "{rust}");
    assert!(rust.contains("fn send("), "{rust}");
    assert!(!rust.contains("fn reply(") && !rust.contains("fn lose("), "{rust}");
    let ts = success(run(&["types"], &spec, &["--lang", "ts", "--driver"]));
    assert!(ts.contains(r#"export const OWN: readonly string[] = ["State::reply"];"#), "{ts}");
    assert!(!ts.contains("readonly \"State::reply\":"), "{ts}");
}
