use std::collections::HashSet;

use spock_engine::{
    Options, Outcome,
    cover::{Family, cover, plan},
    writes::{MAX_PER_ACTION, Op},
};

fn load(src: &str) -> spock_ir::Program {
    spock_types::load("cover_writes.spock", src, None)
        .unwrap_or_else(|d| panic!("failed to lower spec: {d:?}\n{src}"))
}

#[test]
fn writes_and_cover_exercise_all_ten_mutation_ops_and_helpers() {
    let src = r#"
        type Node;

        fn pick_val(s: Set<0..=3>, a: 0..=3, b: 0..=3) -> 0..=3 {
            let filtered = { x for x in s if x > 0 && x <= 3 };
            let chosen = if a <= b && b >= 1 {
                if filtered.is_empty() { a } else { filtered.max() }
            } else {
                if filtered.is_empty() { b } else { filtered.min() }
            };
            chosen
        }

        struct State {
            bag: Set<0..=3>,
            best: 0..=3,
            slot: Map<Node, 0..=3>,
            flag: Bool,
            count: 0..=3,
        }

        impl State {
            action init() -> State {
                State {
                    bag: {},
                    best: 0,
                    slot: { n -> 0 for n: Node },
                    flag: false,
                    count: 0,
                }
            }

            action add_and_update(self, n: Node, v: 0..=3) -> State {
                require self.count < 3;
                let next_bag = self.bag | {v};
                let computed = pick_val(next_bag, self.best, v);
                let next_flag = self.flag || (v >= 2 && self.count < 2);
                Self {
                    bag: next_bag,
                    best: computed,
                    slot: self.slot.update(n, computed),
                    flag: next_flag,
                    count: self.count + 1,
                }
            }

            action remove_one(self, v: 0..=3) -> State {
                require v in self.bag;
                let trimmed = self.bag - {v};
                Self {
                    ..self,
                    bag: trimmed,
                }
            }

            action next(self) -> State {
                any {
                    any n: Node, v: 0..=3 { self.add_and_update(n, v) },
                    any v: 0..=3 { self.remove_one(v) },
                }
            }

            fn bounded(self) -> Bool {
                self.count <= 3
            }
        }

        model m {
            type Node = {n1, n2};
            init = State::init;
            next = State::next;
            invariants = [State::bounded];
            deadlock = false;
        }
    "#;

    let program = load(src);
    let families = [Family::Actions, Family::Guards, Family::Writes];

    // 1. Structural witness-free planning
    let planned = plan(&program, &families);
    let planned_writes = planned.writes.as_ref().expect("planned writes");
    assert!(!planned_writes.is_empty(), "expected planned write goals");
    assert!(planned.guards.is_some(), "expected planned guard goals");
    assert!(planned_writes.iter().all(|g| g.witness.is_none()), "plan must not attach witnesses");

    // 2. Full search via cover()
    let (report, covered) = cover(&program, &Options::default(), &families);
    assert_eq!(report.outcome, Outcome::Ok);
    let covered = covered.expect("expected Covered result");
    assert!(covered.failures.is_empty(), "unexpected failures: {:?}", covered.failures);
    assert!(covered.unsupported.is_empty());

    let guards = covered.guards.as_ref().expect("guard goals");
    assert!(!guards.is_empty());
    let writes = covered.writes.as_ref().expect("write goals");
    assert!(!writes.is_empty());

    let seen_ops: HashSet<Op> = writes.iter().map(|g| g.op).collect();
    let expected_ops = [
        Op::Boundary,
        Op::Flip,
        Op::Extremum,
        Op::DropCondition,
        Op::DropFilter,
        Op::Branch,
        Op::KeepOld,
        Op::DropSetOp,
        Op::KeepOldWhenSet,
        Op::ReadInit,
    ];
    for op in expected_ops {
        assert!(!op.name().is_empty());
        assert!(
            seen_ops.contains(&op),
            "expected Op::{op:?} ({}) in generated write goals; saw {:?}",
            op.name(),
            seen_ops
        );
    }

    let witnessed = writes.iter().filter(|g| g.witness.is_some()).count();
    assert!(
        witnessed >= 10,
        "expected many witnessed write goals, got {witnessed}/{}",
        writes.len()
    );
    for g in writes.iter().filter(|g| g.witness.is_some()) {
        assert!(g.complete);
        assert!(!g.constrained);
        assert!(!g.undefined);
        let (_, input) = g.witness.as_ref().unwrap();
        assert_eq!(input.action, Some(g.action));
    }
}

#[test]
fn writes_drops_undefined_mutant_via_blame_and_keeps_valid_goals() {
    // Dropping a conjunct or filter inside `choose` yields an empty domain -> undefined mutant.
    // `cover_writes` must blame and drop only the undefined mutant(s), still witnessing valid ones.
    let src = r#"
        struct State {
            x: 0..=2,
            y: 0..=2,
        }

        impl State {
            action init() -> State {
                State { x: 0, y: 0 }
            }

            action step(self) -> State {
                require self.x < 2;
                let s = { v for v in 0..=2 if v == self.x || v == self.x + 1 };
                let picked = choose v in s { v >= self.x && v <= 2 };
                let next_y = if self.x == 0 { 1 } else { 2 };
                Self { x: picked + 1, y: next_y }
            }

            action safe_inc(self) -> State {
                require self.x < 2;
                let s = { v for v in 0..=2 if v > self.x };
                let picked = choose v in s { v > self.x && v <= 2 };
                Self { x: picked, y: self.y }
            }

            action next(self) -> State {
                any { self.safe_inc() }
            }
        }

        model m {
            init = State::init;
            next = State::next;
            deadlock = false;
        }
    "#;

    let program = load(src);
    let (report, covered) = cover(&program, &Options::default(), &[Family::Writes]);
    assert_eq!(report.outcome, Outcome::Ok);
    let covered = covered.expect("expected Covered");
    let writes = covered.writes.expect("expected writes");
    assert!(!writes.is_empty());
    // At least one mutant should either be witnessed or cleanly marked undefined via blame().
    assert!(writes.iter().any(|g| g.witness.is_some() || g.undefined));
}

#[test]
fn writes_guards_partial_ops_div_index_head_without_crashing() {
    // Mutating `self.x <= 0` -> `self.x < 0` or dropping branches/filters can produce `6 / 0`,
    // out-of-bounds sequence index, missing map key, or `min()` on an empty set.
    // `cover_writes` must guard or drop undefined evaluations cleanly without failing the search.
    let src = r#"
        struct State {
            x: 0..=2,
            out: Int,
            seq: Seq<Int>,
            tbl: Map<Int, Int>,
        }

        impl State {
            action init() -> State {
                State { x: 0, out: 0, seq: [10, 20], tbl: { 1 -> 5, 2 -> 9 } }
            }

            action advance(self) -> State {
                require self.x < 2;
                let denom = if self.x <= 0 { 1 } else { self.x };
                let q = 6 / denom;
                let idx = if self.x <= 0 { 0 } else { 1 };
                let sv = self.seq[idx];
                let k = if self.x <= 0 { 1 } else { 2 };
                let mv = self.tbl[k];
                let nonempty = { v for v in 0..=2 if v <= self.x };
                let mx = nonempty.max();
                Self { ..self, x: self.x + 1, out: q + sv + mv + mx }
            }

            action next(self) -> State {
                self.advance()
            }
        }

        model m {
            init = State::init;
            next = State::next;
            deadlock = false;
        }
    "#;

    let program = load(src);
    let (report, covered) = cover(&program, &Options::default(), &[Family::Writes]);
    assert_eq!(report.outcome, Outcome::Ok);
    let covered = covered.expect("expected Covered");
    assert!(covered.failures.is_empty());
    let writes = covered.writes.expect("expected writes");
    assert!(
        writes.iter().any(|g| g.witness.is_some()),
        "valid mutants must still get witnesses: {writes:#?}"
    );
}

#[test]
fn cover_respects_step_constraints_state_constraints_hidden_and_violations() {
    // 1. step_constraints -> Guards and Writes reported as unsupported
    let with_step_c = load(
        r#"
        struct State { x: 0..=2 }
        impl State {
            action init() -> State { State { x: 0 } }
            action inc(self) -> State { require self.x < 2; Self { x: self.x + 1 } }
            action next(self) -> State { self.inc() }
            fn mono(self, next: State) -> Bool { next.x >= self.x }
        }
        model m {
            init = State::init;
            next = State::next;
            step_constraints = [State::mono];
            deadlock = false;
        }
        "#,
    );
    let (rep, cov) = cover(
        &with_step_c,
        &Options::default(),
        &[Family::Actions, Family::Guards, Family::Writes],
    );
    assert_eq!(rep.outcome, Outcome::Ok);
    let cov = cov.expect("covered");
    assert_eq!(cov.unsupported, vec![Family::Guards, Family::Writes]);
    assert!(cov.guards.is_none());
    assert!(cov.writes.is_none());

    // 2. state constraints + hidden actions -> goals marked constrained, hidden cleared for search
    let with_state_c = load(
        r#"
        struct State { x: 0..=3 }
        impl State {
            action init() -> State { State { x: 0 } }
            action inc(self) -> State { require self.x < 3; Self { x: self.x + 1 } }
            action next(self) -> State { self.inc() }
            fn cap(self) -> Bool { self.x <= 2 }
        }
        model m {
            init = State::init;
            next = State::next;
            constraints = [State::cap];
            hidden = [State::inc];
            deadlock = false;
        }
        "#,
    );
    let (rep, cov) = cover(&with_state_c, &Options::default(), &[Family::Writes]);
    assert_eq!(rep.outcome, Outcome::Ok);
    let writes = cov.expect("covered").writes.expect("writes");
    assert!(!writes.is_empty());
    assert!(writes.iter().all(|g| g.constrained));

    // 3. failing invariant -> cover returns None
    let failing = load(
        r#"
        struct State { x: 0..=2 }
        impl State {
            action init() -> State { State { x: 0 } }
            action inc(self) -> State { require self.x < 2; Self { x: self.x + 1 } }
            action next(self) -> State { self.inc() }
            fn bad(self) -> Bool { self.x < 2 }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::bad];
            deadlock = false;
        }
        "#,
    );
    let (rep, cov) = cover(&failing, &Options::default(), &[Family::Writes]);
    assert!(matches!(rep.outcome, Outcome::InvariantViolated { .. }));
    assert!(cov.is_none());
}

#[test]
fn writes_truncates_when_action_exceeds_max_per_action() {
    // Build one action with many independent if/comparison lets so candidate count > MAX_PER_ACTION.
    let mut lets =
        String::from("let t0 = if self.x <= 1 && self.y >= 0 { self.x } else { self.y };\n");
    for i in 1..40 {
        lets.push_str(&format!(
            "let t{i} = if t{prev} <= 1 && self.y >= 0 {{ t{prev} }} else {{ self.y }};\n",
            prev = i - 1
        ));
    }
    let src = format!(
        r#"
        struct State {{ x: 0..=1, y: 0..=1 }}
        impl State {{
            action init() -> State {{ State {{ x: 0, y: 0 }} }}
            action big(self) -> State {{
                require self.x < 1;
                {lets}
                Self {{ x: self.x + 1, y: t39 }}
            }}
            action next(self) -> State {{ self.big() }}
        }}
        model m {{
            init = State::init;
            next = State::next;
            deadlock = false;
        }}
        "#
    );

    let program = load(&src);
    let planned = plan(&program, &[Family::Writes]);
    let writes = planned.writes.expect("planned writes");
    assert_eq!(writes.len(), MAX_PER_ACTION);
    assert_eq!(planned.truncated.len(), 1);
    assert!(planned.truncated[0].omitted > 0);
}

#[test]
fn large_simple_specs_and_write_probes_fall_back_to_vm_without_jit_blowup_issues_23_69() {
    // 1. Wide set literal (issue #23): must finish quickly and cleanly under Backend::MachineCode
    //    without spending seconds/hundreds of MB in Cranelift register allocation.
    let elems: String = (0..2500).map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
    let wide_lit = format!(
        r#"
        struct State {{ n: Int }}
        impl State {{
            action init() -> State {{ State {{ n: {{{elems}}}.len() }} }}
            action next(self) -> State {{ self }}
            fn ok(self) -> Bool {{ self.n == 2500 }}
        }}
        model m {{ init = State::init; next = State::next; invariants = [State::ok]; deadlock = false; }}
        "#
    );
    let p_lit = load(&wide_lit);
    let r_lit =
        spock_engine::check_on(&p_lit, &Options::default(), spock_engine::Backend::MachineCode);
    assert_eq!(r_lit.outcome, Outcome::Ok);

    // 2. Recursive fn cycle of 200 functions (issue #23): exceeds MAX_NATIVE_FNS, falls back to VM.
    let mut fns = String::new();
    let n = 200usize;
    for i in 0..n {
        let next = (i + 1) % n;
        fns.push_str(&format!(
            "fn f{i}(k: Int) -> Int {{ if k <= 0 {{ 0 }} else {{ 1 + f{next}(k - 1) }} }}\n"
        ));
    }
    let rec_src = format!(
        r#"
        {fns}
        struct State {{ x: Int }}
        impl State {{
            action init() -> State {{ State {{ x: f0(10) }} }}
            action next(self) -> State {{ self }}
            fn ok(self) -> Bool {{ self.x == 10 }}
        }}
        model m {{ init = State::init; next = State::next; invariants = [State::ok]; deadlock = false; }}
        "#
    );
    let p_rec = load(&rec_src);
    let r_rec =
        spock_engine::check_on(&p_rec, &Options::default(), spock_engine::Backend::MachineCode);
    assert_eq!(r_rec.outcome, Outcome::Ok);

    // 3. Multi-action write-mutation probe search (issue #69): runs on VM without JIT OOM.
    let mut actions = String::new();
    let mut arms = String::new();
    for i in 0..20 {
        actions.push_str(&format!(
            "action a{i}(self) -> State {{ require self.x == {i}; let v = if self.y == 0 {{ {i} + 1 }} else {{ {i} }}; Self {{ x: if {i} < 19 {{ {i} + 1 }} else {{ 0 }}, y: v }} }}\n"
        ));
        arms.push_str(&format!("self.a{i}(),\n"));
    }
    let multi_src = format!(
        r#"
        struct State {{ x: 0..=19, y: Int }}
        impl State {{
            action init() -> State {{ State {{ x: 0, y: 0 }} }}
            {actions}
            action next(self) -> State {{ any {{ {arms} }} }}
        }}
        model m {{ init = State::init; next = State::next; deadlock = false; }}
        "#
    );
    let p_multi = load(&multi_src);
    let (rep, cov) = cover(&p_multi, &Options::default(), &[Family::Writes]);
    assert_eq!(rep.outcome, Outcome::Ok);
    assert!(cov.expect("covered").writes.expect("writes").len() >= 20);
}

#[test]
fn writes_explains_partial_masked_unchanged_skipped_and_inconclusive_issue_75() {
    use spock_engine::writes::WriteExplanation;

    // 1) Partial / undefined behaviour: dropping an empty-sequence guard causes `value[0]`
    //    on an empty sequence (the exact pattern reported in #75) and `6 / 0` when denom is 0.
    let partial_src = r#"
        struct State { out: Int, xs: Seq<Int> }
        impl State {
            action init() -> State { State { out: 0, xs: [] } }
            action run(self) -> State {
                let head = if self.xs.len() == 0 { 0 } else { self.xs[0] };
                Self { ..self, out: head }
            }
            action next(self) -> State { self.run() }
        }
        model m { init = State::init; next = State::next; deadlock = false; }
    "#;
    let p_partial = load(partial_src);
    let (rep, cov) = cover(&p_partial, &Options::default(), &[Family::Writes]);
    assert_eq!(rep.outcome, Outcome::Ok);
    let writes = cov.expect("covered").writes.expect("writes");
    let partials: Vec<_> = writes
        .iter()
        .filter(|g| matches!(g.explanation, Some(WriteExplanation::Partial { .. })))
        .collect();
    assert!(
        !partials.is_empty(),
        "expected empty-seq `else` branch mutation to be flagged Partial, got: {writes:#?}"
    );
    for g in &partials {
        assert!(g.undefined, "Partial mutations must also set undefined = true");
        assert_eq!(g.explanation.as_ref().unwrap().kind(), "partial");
        if let Some(WriteExplanation::Partial { witness, reason }) = &g.explanation {
            assert!(witness.is_some(), "Partial mutation should carry a replayable witness");
            assert!(!reason.is_empty());
        }
    }

    // 2) Masked (local value changes, complete successor stays equal) + Unchanged (expression
    //    reaches site, value never differs within bounds) + Skipped (dead branch).
    let eq_src = r#"
        struct State { x: 0..=2, y: 0..=2 }
        impl State {
            action init() -> State { State { x: 0, y: 0 } }
            action step(self) -> State {
                require self.x < 2;
                // Masked: mutating `<= 1` to `< 1` flips `tmp` from 1 to 2 at x=1, but
                // `if tmp > 0 { 1 } else { 0 }` always yields 1 either way.
                let tmp = if self.x <= 1 { 1 } else { 2 };
                let clamped = if tmp > 0 { 1 } else { 0 };
                // Unchanged within bounds: `self.x <= 2` and `self.x < 2` agree for every
                // enabled state (`require self.x < 2`).
                let always_true = if self.x <= 2 { 1 } else { 0 };
                // Skipped: dead branch (`self.x > 10`) is never entered on reachable states.
                if self.x > 10 {
                    let dead_v = if self.y == 0 { 1 } else { 2 };
                    Self { x: self.x + 1, y: dead_v }
                } else {
                    Self { x: self.x + 1, y: if clamped == always_true { 1 } else { 0 } }
                }
            }
            action next(self) -> State { self.step() }
        }
        model m { init = State::init; next = State::next; deadlock = false; }
    "#;
    let p_eq = load(eq_src);
    let (rep, cov) = cover(&p_eq, &Options::default(), &[Family::Writes]);
    assert_eq!(rep.outcome, Outcome::Ok);
    let writes = cov.expect("covered").writes.expect("writes");
    let has_masked =
        writes.iter().any(|g| matches!(g.explanation, Some(WriteExplanation::Masked { .. })));
    let has_unchanged =
        writes.iter().any(|g| matches!(g.explanation, Some(WriteExplanation::Unchanged)));
    let has_skipped =
        writes.iter().any(|g| matches!(g.explanation, Some(WriteExplanation::Skipped)));
    assert!(has_masked, "expected at least one Masked write explanation: {writes:#?}");
    assert!(has_unchanged, "expected at least one Unchanged write explanation: {writes:#?}");
    assert!(has_skipped, "expected at least one Skipped write explanation: {writes:#?}");

    // 3) Inconclusive when the search hits `max_distinct` before completing.
    let bounded_opts = Options { max_distinct: Some(1), ..Options::default() };
    let (_, cov_inc) = cover(&p_eq, &bounded_opts, &[Family::Writes]);
    let writes_inc = cov_inc.expect("covered").writes.expect("writes");
    assert!(
        writes_inc.iter().any(|g| matches!(g.explanation, Some(WriteExplanation::Inconclusive))),
        "expected Inconclusive under incomplete max_distinct search: {writes_inc:#?}"
    );
}
