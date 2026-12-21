//! Resolution and static validation of `test name { .. }` blocks in `.spock` files.

use std::collections::{BTreeMap, HashMap, HashSet};

use spock_syntax::{
    Diagnostic, Span,
    ast::{self, Item, TestEntry, TestItem, TestValue},
};

/// Execution mode for a `test` block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TestMode {
    /// Deterministic simulation testing: spawn a persistent DST runtime worker (`spock_dst`,
    /// `spock-dst-js`, `spock-dst-beam`, etc.) across deterministic seeds with fault injection.
    #[default]
    Dst,
    /// Closed-loop model-driven testing: drive an implementation process over JSON stdio
    /// (`reset` / `step` / `quit`), checking every step live and shrinking failures automatically.
    Drive,
}

impl TestMode {
    pub fn as_str(self) -> &'static str {
        match self {
            TestMode::Dst => "dst",
            TestMode::Drive => "drive",
        }
    }
}

/// Step-selection strategy used by `mode = drive;`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DriveStrategy {
    /// Prefer uncovered actions and unvisited states before random exploration.
    #[default]
    Coverage,
    /// Uniform pseudo-random walk over enabled transitions.
    Random,
}

impl DriveStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            DriveStrategy::Coverage => "coverage",
            DriveStrategy::Random => "random",
        }
    }
}

/// Coverage requirement for a `test` block sweep.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoverageMode {
    /// Require every reachable leaf action and every non-ghost `State` field to be observed
    /// across the sweep.
    #[default]
    Strict,
    /// Skip aggregate action/field coverage gates (still checks invariants and transitions).
    Partial,
}

impl CoverageMode {
    pub fn as_str(self) -> &'static str {
        match self {
            CoverageMode::Strict => "strict",
            CoverageMode::Partial => "partial",
        }
    }
}

/// Expected outcome of a `test` block sweep.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TestExpect {
    #[default]
    Ok,
    Invariant(Option<String>),
    Property(Option<String>),
    Diverges,
    RefusedEnabled,
    Coverage,
}

impl TestExpect {
    pub fn as_str(&self) -> String {
        match self {
            TestExpect::Ok => "ok".to_owned(),
            TestExpect::Invariant(None) => "invariant".to_owned(),
            TestExpect::Invariant(Some(n)) => format!("invariant({n})"),
            TestExpect::Property(None) => "property".to_owned(),
            TestExpect::Property(Some(n)) => format!("property({n})"),
            TestExpect::Diverges => "diverges".to_owned(),
            TestExpect::RefusedEnabled => "refused_enabled".to_owned(),
            TestExpect::Coverage => "coverage".to_owned(),
        }
    }
}

/// Fault-injection percentages (`0..=100`) declared on a `test` block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaultProfile {
    pub drop: u8,
    pub reorder: u8,
    pub duplicate: u8,
    pub crash: u8,
    pub partition: u8,
    pub do_crash: u8,
    pub do_evict: u8,
    pub r2_err: u8,
    pub kv_stale: u8,
    pub cache_drop: u8,
}

impl FaultProfile {
    pub fn as_map(&self) -> BTreeMap<&'static str, u8> {
        let mut map = BTreeMap::new();
        if self.drop > 0 {
            map.insert("drop", self.drop);
        }
        if self.reorder > 0 {
            map.insert("reorder", self.reorder);
        }
        if self.duplicate > 0 {
            map.insert("duplicate", self.duplicate);
        }
        if self.crash > 0 {
            map.insert("crash", self.crash);
        }
        if self.partition > 0 {
            map.insert("partition", self.partition);
        }
        if self.do_crash > 0 {
            map.insert("do_crash", self.do_crash);
        }
        if self.do_evict > 0 {
            map.insert("do_evict", self.do_evict);
        }
        if self.r2_err > 0 {
            map.insert("r2_err", self.r2_err);
        }
        if self.kv_stale > 0 {
            map.insert("kv_stale", self.kv_stale);
        }
        if self.cache_drop > 0 {
            map.insert("cache_drop", self.cache_drop);
        }
        map
    }
}

/// A resolved, validated `test` block ready for `spock test` discovery or execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTest {
    pub name: String,
    pub span: Span,
    pub model: String,
    pub model_span: Span,
    pub runtime: String,
    pub entry: String,
    /// Optional separate driver script (e.g. for `runtime = bunkerd` driving an app worker or manifest).
    pub driver: Option<String>,
    pub args: Vec<String>,
    pub mode: TestMode,
    pub strategy: DriveStrategy,
    pub shrink: bool,
    /// When `Some(n)` (`n >= 1`) in `mode = drive`, roughly every `n` steps send a
    /// strictly-disabled (`Enablement::None`) input to verify the driver refuses it without
    /// mutating state (F0022).
    pub disabled_every: Option<u64>,
    pub seeds: u64,
    pub steps: u64,
    pub faults: FaultProfile,
    pub coverage: CoverageMode,
    pub expect: TestExpect,
}

/// Resolves and validates every `test` block in `file` (handling `..base;` inheritance,
/// verifying that `model = ..;` refers to a declared `model` in the file, and checking
/// all setting names, types and bounds).
pub fn resolve_tests(file: &ast::File) -> Result<Vec<ResolvedTest>, Vec<Diagnostic>> {
    let models: HashSet<&str> = file
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Model(m) => Some(m.name.text.as_str()),
            _ => None,
        })
        .collect();

    let tests: Vec<&TestItem> = file
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Test(t) => Some(t),
            _ => None,
        })
        .collect();

    let mut errors = Vec::new();
    let mut seen = HashSet::new();
    for t in &tests {
        if !seen.insert(t.name.text.as_str()) {
            errors.push(Diagnostic::new(
                t.name.span,
                format!("test {} is declared twice", t.name.text),
            ));
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    let mut resolved = Vec::with_capacity(tests.len());
    for target in &tests {
        match resolve_one(target, &tests, &models) {
            Ok(test) => resolved.push(test),
            Err(diag) => errors.push(diag),
        }
    }
    if errors.is_empty() { Ok(resolved) } else { Err(errors) }
}

fn resolve_one<'a>(
    target: &'a TestItem,
    all: &[&'a TestItem],
    models: &HashSet<&str>,
) -> Result<ResolvedTest, Diagnostic> {
    let mut chain = vec![target];
    let mut cur = target;
    while let Some(base) = &cur.base {
        let Some(&parent) = all.iter().find(|t| t.name.text == base.text) else {
            return Err(Diagnostic::new(base.span, format!("there's no test named {}", base.text)));
        };
        if chain.iter().any(|t| t.name.text == parent.name.text) {
            let names: Vec<&str> = chain
                .iter()
                .map(|t| t.name.text.as_str())
                .chain(std::iter::once(parent.name.text.as_str()))
                .collect();
            return Err(Diagnostic::new(
                base.span,
                format!("tests can't inherit in a cycle: {}", names.join(" -> ")),
            ));
        }
        chain.push(parent);
        cur = parent;
    }
    chain.reverse();

    let mut entries: Vec<&'a TestEntry> = Vec::new();
    let mut slots: HashMap<&'a str, usize> = HashMap::new();
    for item in chain {
        let mut own = HashSet::new();
        for entry in &item.entries {
            let key = entry.key.text.as_str();
            if !own.insert(key) {
                return Err(Diagnostic::new(
                    entry.key.span,
                    format!("`{key}` is set twice in test {}", item.name.text),
                ));
            }
            if let Some(&pos) = slots.get(key) {
                entries[pos] = entry;
            } else {
                slots.insert(key, entries.len());
                entries.push(entry);
            }
        }
    }

    let mut model: Option<(String, Span)> = None;
    let mut runtime: Option<String> = None;
    let mut entry_point: Option<String> = None;
    let mut driver: Option<String> = None;
    let mut extra_args: Vec<String> = Vec::new();
    let mut mode = TestMode::Dst;
    let mut strategy = DriveStrategy::Coverage;
    let mut shrink = true;
    let mut disabled_every: Option<u64> = None;
    let mut seeds: u64 = 100;
    let mut steps: u64 = 100;
    let mut faults = FaultProfile::default();
    let mut coverage = CoverageMode::Strict;
    let mut expect = TestExpect::Ok;

    for e in entries {
        match e.key.text.as_str() {
            "model" => match &e.value {
                TestValue::Path(p) if p.segments.len() == 1 => {
                    let m = &p.segments[0];
                    if !models.contains(m.text.as_str()) {
                        return Err(Diagnostic::new(
                            m.span,
                            format!("there's no model named {}", m.text),
                        ));
                    }
                    model = Some((m.text.clone(), m.span));
                }
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`model` expects the name of a model in this file",
                    ));
                }
            },
            "runtime" => match &e.value {
                TestValue::Path(p) if p.segments.len() == 1 => {
                    runtime = Some(p.segments[0].text.clone());
                }
                TestValue::Str(s, span) => {
                    if s.is_empty() {
                        return Err(Diagnostic::new(*span, "`runtime` cannot be empty"));
                    }
                    runtime = Some(s.clone());
                }
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`runtime` expects a runtime name such as `rust`, `js`, `bun`, `beam`, `python`, `go` or `exec`",
                    ));
                }
            },
            "entry" => match &e.value {
                TestValue::Str(s, span) => {
                    if s.is_empty() {
                        return Err(Diagnostic::new(*span, "`entry` cannot be empty"));
                    }
                    entry_point = Some(s.clone());
                }
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`entry` expects a string literal, e.g. `entry = \"ledger_sim\"`",
                    ));
                }
            },
            "driver" => match &e.value {
                TestValue::Str(s, span) => {
                    if s.is_empty() {
                        return Err(Diagnostic::new(*span, "`driver` cannot be empty"));
                    }
                    driver = Some(s.clone());
                }
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`driver` expects a string literal, e.g. `driver = \"dst/driver.ts\"`",
                    ));
                }
            },
            "args" => match &e.value {
                TestValue::List { items, .. } => {
                    let mut parsed = Vec::with_capacity(items.len());
                    for item in items {
                        match item {
                            TestValue::Str(s, _) => parsed.push(s.clone()),
                            _ => {
                                return Err(Diagnostic::new(
                                    item.span(),
                                    "`args` items must be string literals",
                                ));
                            }
                        }
                    }
                    extra_args = parsed;
                }
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`args` expects a list of strings, e.g. `args = [\"--mode\", \"fast\"]`",
                    ));
                }
            },
            "mode" => match &e.value {
                TestValue::Path(p) if p.segments.len() == 1 => match p.segments[0].text.as_str() {
                    "dst" => mode = TestMode::Dst,
                    "drive" => mode = TestMode::Drive,
                    other => {
                        return Err(Diagnostic::new(
                            p.span,
                            format!("unknown test mode `{other}`; expected `dst` or `drive`"),
                        ));
                    }
                },
                _ => {
                    return Err(Diagnostic::new(e.value.span(), "`mode` expects `dst` or `drive`"));
                }
            },
            "strategy" => match &e.value {
                TestValue::Path(p) if p.segments.len() == 1 => match p.segments[0].text.as_str() {
                    "coverage" => strategy = DriveStrategy::Coverage,
                    "random" => strategy = DriveStrategy::Random,
                    other => {
                        return Err(Diagnostic::new(
                            p.span,
                            format!(
                                "unknown drive strategy `{other}`; expected `coverage` or `random`"
                            ),
                        ));
                    }
                },
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`strategy` expects `coverage` or `random`",
                    ));
                }
            },
            "shrink" => match &e.value {
                TestValue::Bool(b, _) => shrink = *b,
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`shrink` expects `true` or `false`",
                    ));
                }
            },
            "disabled_every" => match &e.value {
                TestValue::Int(0, _) => disabled_every = None,
                TestValue::Int(n, _) if *n >= 1 => disabled_every = Some(*n as u64),
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`disabled_every` expects a non-negative integer (0 disables refusal probing)",
                    ));
                }
            },
            "seeds" => match &e.value {
                TestValue::Int(n, _) if *n >= 1 => seeds = *n as u64,
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`seeds` expects a positive integer",
                    ));
                }
            },
            "steps" => match &e.value {
                TestValue::Int(n, _) if *n >= 1 => steps = *n as u64,
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`steps` expects a positive integer",
                    ));
                }
            },
            "coverage" => match &e.value {
                TestValue::Path(p) if p.segments.len() == 1 => match p.segments[0].text.as_str() {
                    "strict" => coverage = CoverageMode::Strict,
                    "partial" => coverage = CoverageMode::Partial,
                    other => {
                        return Err(Diagnostic::new(
                            p.span,
                            format!(
                                "unknown coverage mode `{other}`; expected `strict` or `partial`"
                            ),
                        ));
                    }
                },
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`coverage` expects `strict` or `partial`",
                    ));
                }
            },
            "faults" => match &e.value {
                TestValue::Map { entries: map, .. } => {
                    faults = parse_faults(map)?;
                }
                _ => {
                    return Err(Diagnostic::new(
                        e.value.span(),
                        "`faults` expects a map such as `{ drop: 10, reorder: 20 }`",
                    ));
                }
            },
            "expect" => {
                expect = parse_expect(&e.value)?;
            }
            other => {
                return Err(Diagnostic::new(
                    e.key.span,
                    format!(
                        "unknown test setting `{other}`; expected `model`, `runtime`, `entry`, `driver`, `args`, `mode`, `strategy`, `shrink`, `disabled_every`, `seeds`, `steps`, `faults`, `coverage` or `expect`"
                    ),
                ));
            }
        }
    }

    let (model, model_span) = model.ok_or_else(|| {
        Diagnostic::new(
            target.name.span,
            format!("test {} must set `model = <name>;`", target.name.text),
        )
    })?;
    let runtime = runtime.ok_or_else(|| {
        Diagnostic::new(
            target.name.span,
            format!("test {} must set `runtime = <name>;`", target.name.text),
        )
    })?;
    let entry = entry_point.ok_or_else(|| {
        Diagnostic::new(
            target.name.span,
            format!("test {} must set `entry = \"...\";`", target.name.text),
        )
    })?;

    Ok(ResolvedTest {
        name: target.name.text.clone(),
        span: target.span,
        model,
        model_span,
        runtime,
        entry,
        driver,
        args: extra_args,
        mode,
        strategy,
        shrink,
        disabled_every,
        seeds,
        steps,
        faults,
        coverage,
        expect,
    })
}

fn parse_faults(entries: &[(ast::Ident, TestValue)]) -> Result<FaultProfile, Diagnostic> {
    let mut profile = FaultProfile::default();
    let mut seen = HashSet::new();
    for (k, v) in entries {
        if !seen.insert(k.text.as_str()) {
            return Err(Diagnostic::new(k.span, format!("fault `{}` is set twice", k.text)));
        }
        let pct = match v {
            TestValue::Int(n, _) if (0..=100).contains(n) => *n as u8,
            _ => {
                return Err(Diagnostic::new(
                    v.span(),
                    format!("fault `{}` expects an integer percentage in 0..=100", k.text),
                ));
            }
        };
        match k.text.as_str() {
            "drop" => profile.drop = pct,
            "reorder" => profile.reorder = pct,
            "duplicate" => profile.duplicate = pct,
            "crash" => profile.crash = pct,
            "partition" => profile.partition = pct,
            "do_crash" => profile.do_crash = pct,
            "do_evict" => profile.do_evict = pct,
            "r2_err" => profile.r2_err = pct,
            "kv_stale" => profile.kv_stale = pct,
            "cache_drop" => profile.cache_drop = pct,
            other => {
                return Err(Diagnostic::new(
                    k.span,
                    format!(
                        "unknown fault `{other}`; expected `drop`, `reorder`, `duplicate`, `crash`, `partition`, `do_crash`, `do_evict`, `r2_err`, `kv_stale` or `cache_drop`"
                    ),
                ));
            }
        }
    }
    Ok(profile)
}

fn parse_expect(value: &TestValue) -> Result<TestExpect, Diagnostic> {
    match value {
        TestValue::Path(p) if p.segments.len() == 1 => match p.segments[0].text.as_str() {
            "ok" => Ok(TestExpect::Ok),
            "invariant" => Ok(TestExpect::Invariant(None)),
            "property" => Ok(TestExpect::Property(None)),
            "diverges" => Ok(TestExpect::Diverges),
            "refused_enabled" => Ok(TestExpect::RefusedEnabled),
            "coverage" => Ok(TestExpect::Coverage),
            other => Err(Diagnostic::new(
                p.span,
                format!(
                    "unknown test expectation `{other}`; expected `ok`, `invariant`, `invariant(Name)`, `property`, `property(Name)`, `diverges`, `refused_enabled` or `coverage`"
                ),
            )),
        },
        TestValue::Call { callee, arg, .. } if callee.text == "invariant" => {
            Ok(TestExpect::Invariant(Some(arg.text())))
        }
        TestValue::Call { callee, arg, .. } if callee.text == "property" => {
            Ok(TestExpect::Property(Some(arg.text())))
        }
        _ => Err(Diagnostic::new(
            value.span(),
            "`expect` expects `ok`, `invariant`, `invariant(Name)`, `property(Name)`, `diverges` or `coverage`",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_SPEC: &str = r#"
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { State { x: self.x + 1 } }
    fn inv(self) -> Bool { self.x >= 0 }
}
model m { init = State::init; next = State::next; invariants = [State::inv]; }
"#;

    #[test]
    fn resolves_test_blocks_and_inheritance() {
        let src = format!(
            "{BASE_SPEC}
test a {{
    model = m;
    runtime = rust;
    entry = \"sim_a\";
    seeds = 50;
    steps = 20;
    faults = {{ drop: 10, reorder: 25 }};
}}
test b {{
    ..a;
    entry = \"sim_b\";
    mode = drive;
    strategy = random;
    shrink = false;
    args = [\"--bug\"];
    coverage = partial;
    expect = invariant(State::inv);
}}
"
        );
        let file = spock_syntax::parse(&src).expect("parse");
        let tests = resolve_tests(&file).expect("resolve");
        assert_eq!(tests.len(), 2);
        assert_eq!(tests[0].name, "a");
        assert_eq!(tests[0].mode, TestMode::Dst);
        assert_eq!(tests[0].seeds, 50);
        assert_eq!(tests[0].faults.drop, 10);
        assert_eq!(tests[0].faults.reorder, 25);
        assert_eq!(tests[0].coverage, CoverageMode::Strict);
        assert_eq!(tests[1].name, "b");
        assert_eq!(tests[1].model, "m");
        assert_eq!(tests[1].entry, "sim_b");
        assert_eq!(tests[1].mode, TestMode::Drive);
        assert_eq!(tests[1].strategy, DriveStrategy::Random);
        assert!(!tests[1].shrink);
        assert_eq!(tests[1].args, vec!["--bug"]);
        assert_eq!(tests[1].coverage, CoverageMode::Partial);
        assert_eq!(tests[1].expect, TestExpect::Invariant(Some("State::inv".into())));
    }

    #[test]
    fn resolves_bunkerd_driver_and_workers_faults() {
        let src = format!(
            "{BASE_SPEC}\ntest workers_dst {{ model = m; runtime = bunkerd; entry = \"bunkerd.json\"; driver = \"dst/driver.ts\"; faults = {{ drop: 15, do_crash: 10, do_evict: 5, r2_err: 3, kv_stale: 20, cache_drop: 10 }}; }}\n"
        );
        let file = spock_syntax::parse(&src).expect("parse");
        let tests = resolve_tests(&file).expect("resolve");
        assert_eq!(tests.len(), 1);
        assert_eq!(tests[0].runtime, "bunkerd");
        assert_eq!(tests[0].entry, "bunkerd.json");
        assert_eq!(tests[0].driver.as_deref(), Some("dst/driver.ts"));
        let fm = tests[0].faults.as_map();
        assert_eq!(fm.get("drop"), Some(&15));
        assert_eq!(fm.get("do_crash"), Some(&10));
        assert_eq!(fm.get("do_evict"), Some(&5));
        assert_eq!(fm.get("r2_err"), Some(&3));
        assert_eq!(fm.get("kv_stale"), Some(&20));
        assert_eq!(fm.get("cache_drop"), Some(&10));
    }

    #[test]
    fn rejects_unknown_model_and_cycles() {
        let bad_model =
            format!("{BASE_SPEC}\ntest t {{ model = nope; runtime = rust; entry = \"x\"; }}\n");
        let file = spock_syntax::parse(&bad_model).expect("parse");
        let err = resolve_tests(&file).unwrap_err();
        assert!(err[0].message.contains("no model named nope"));

        let cycle = format!(
            "{BASE_SPEC}\ntest a {{ ..b; model = m; runtime = rust; entry = \"x\"; }}\ntest b {{ ..a; }}\n"
        );
        let file = spock_syntax::parse(&cycle).expect("parse");
        let err = resolve_tests(&file).unwrap_err();
        assert!(err[0].message.contains("cycle"));
    }
}
