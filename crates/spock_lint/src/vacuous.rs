//! Static checks for vacuously constant invariants (`false ==> ...`, `... && false`) and
//! constant `if` conditions (`if false { ... } else { ... }`).

use std::collections::HashSet;

use spock_ir::{
    ActionId, BinOp, Domain, Expr, ExprKind, FnId, PathStep, Program, Span, Step, UnOp,
};
use spock_report::json::Location;

use crate::Lint;

/// Emit static `vacuous-invariant` and `constant-branch` findings for `program`.
pub(crate) fn lints(spec: &str, source: &str, program: &Program) -> Vec<Lint> {
    let mut out = Vec::new();

    // 1. Check declared invariants and inductive invariants for constant truth/falsity.
    let mut checked_invs = HashSet::new();
    for &fid in program.model.invariants.iter().chain(&program.model.inductive) {
        if !checked_invs.insert(fid) {
            continue;
        }
        let f = &program.fns[fid.index()];
        if let Some(constant) = eval_const_bool(program, &f.body, 0) {
            let location = location_of(spec, source, program, f.span);
            let message = if constant {
                format!(
                    "invariant {} is statically true (vacuous — e.g. `false ==> ...` — and can never fail)",
                    f.name
                )
            } else {
                format!(
                    "invariant {} is statically false (e.g. `... && false`) and fails every state",
                    f.name
                )
            };
            let fix = if constant {
                format!(
                    "Fix the antecedent or condition in `{}` so it is not trivially true.",
                    f.name
                )
            } else {
                format!(
                    "Fix the conjunct or condition in `{}` so it is not trivially false.",
                    f.name
                )
            };
            out.push(Lint {
                code: "vacuous-invariant",
                severity: "warning",
                class: "soundness",
                message,
                location,
                span: Some(f.span),
                fix,
                verify: format!("spock check {spec} --model {}", program.model.name),
                breaks: vec![],
                measured: None,
            });
        }
    }

    // 2. Walk functions and actions reachable from the model for constant `if` conditions.
    let mut visited_fns = HashSet::new();
    let mut visited_actions = HashSet::new();
    let mut reported_spans = HashSet::new();

    let mut fn_queue: Vec<FnId> = Vec::new();
    let mut action_queue: Vec<ActionId> = vec![program.model.init, program.model.next];
    fn_queue.extend(program.model.invariants.iter().copied());
    fn_queue.extend(program.model.inductive.iter().copied());
    fn_queue.extend(program.model.assumptions.iter().copied());
    fn_queue.extend(program.model.step_properties.iter().copied());
    fn_queue.extend(program.model.constraints.iter().copied());
    fn_queue.extend(program.model.step_constraints.iter().copied());
    if let Some(t) = program.model.terminal {
        fn_queue.push(t);
    }
    if let Some(v) = program.model.view {
        fn_queue.push(v);
    }

    while !fn_queue.is_empty() || !action_queue.is_empty() {
        while let Some(aid) = action_queue.pop() {
            if !visited_actions.insert(aid) {
                continue;
            }
            let a = &program.actions[aid.index()];
            walk_step(
                spec,
                source,
                program,
                &a.name,
                &a.body,
                &mut fn_queue,
                &mut action_queue,
                &mut reported_spans,
                &mut out,
            );
        }
        while let Some(fid) = fn_queue.pop() {
            if !visited_fns.insert(fid) {
                continue;
            }
            let f = &program.fns[fid.index()];
            walk_expr(
                spec,
                source,
                program,
                &f.name,
                &f.body,
                &mut fn_queue,
                &mut action_queue,
                &mut reported_spans,
                &mut out,
            );
        }
    }

    out
}

fn eval_const_bool(program: &Program, expr: &Expr, depth: u8) -> Option<bool> {
    if depth > 8 {
        return None;
    }
    match &expr.kind {
        ExprKind::Bool(b) => Some(*b),
        ExprKind::Unary(UnOp::Not, inner) => eval_const_bool(program, inner, depth + 1).map(|b| !b),
        ExprKind::Binary(BinOp::And, a, b) => {
            match (eval_const_bool(program, a, depth + 1), eval_const_bool(program, b, depth + 1)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), rhs) => rhs,
                (lhs, Some(true)) => lhs,
                _ => None,
            }
        }
        ExprKind::Binary(BinOp::Or, a, b) => {
            match (eval_const_bool(program, a, depth + 1), eval_const_bool(program, b, depth + 1)) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), rhs) => rhs,
                (lhs, Some(false)) => lhs,
                _ => None,
            }
        }
        ExprKind::Binary(BinOp::Implies, a, b) => {
            match (eval_const_bool(program, a, depth + 1), eval_const_bool(program, b, depth + 1)) {
                (Some(false), _) | (_, Some(true)) => Some(true),
                (Some(true), rhs) => rhs,
                _ => None,
            }
        }
        ExprKind::If { cond, then, otherwise } => match eval_const_bool(program, cond, depth + 1) {
            Some(true) => eval_const_bool(program, then, depth + 1),
            Some(false) => eval_const_bool(program, otherwise, depth + 1),
            None => {
                let t = eval_const_bool(program, then, depth + 1);
                let o = eval_const_bool(program, otherwise, depth + 1);
                if t.is_some() && t == o { t } else { None }
            }
        },
        ExprKind::Let { body, .. } => eval_const_bool(program, body, depth + 1),
        ExprKind::Quant { exists: false, body, .. } => {
            if eval_const_bool(program, body, depth + 1) == Some(true) { Some(true) } else { None }
        }
        ExprKind::Call(fid, _) => {
            let f = &program.fns[fid.index()];
            if f.recursive {
                return None;
            }
            eval_const_bool(program, &f.body, depth + 1)
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_step(
    spec: &str,
    source: &str,
    program: &Program,
    owner: &str,
    step: &Step,
    fn_queue: &mut Vec<FnId>,
    action_queue: &mut Vec<ActionId>,
    reported_spans: &mut HashSet<(u32, u32, u32)>,
    out: &mut Vec<Lint>,
) {
    match step {
        Step::Stop => {}
        Step::Yield(e) => {
            walk_expr(spec, source, program, owner, e, fn_queue, action_queue, reported_spans, out);
        }
        Step::Let { value, then, .. } => {
            walk_expr(
                spec,
                source,
                program,
                owner,
                value,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            walk_step(
                spec,
                source,
                program,
                owner,
                then,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        Step::OneOf { domain, then, .. } => {
            walk_domain(
                spec,
                source,
                program,
                owner,
                domain,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            walk_step(
                spec,
                source,
                program,
                owner,
                then,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        Step::Any(arms) => {
            for arm in arms {
                walk_step(
                    spec,
                    source,
                    program,
                    owner,
                    arm,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
        }
        Step::If { cond, then, otherwise } => {
            walk_expr(
                spec,
                source,
                program,
                owner,
                cond,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            walk_step(
                spec,
                source,
                program,
                owner,
                then,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            walk_step(
                spec,
                source,
                program,
                owner,
                otherwise,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        Step::Match { scrutinee, arms } => {
            walk_expr(
                spec,
                source,
                program,
                owner,
                scrutinee,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            for (_, body) in arms {
                walk_step(
                    spec,
                    source,
                    program,
                    owner,
                    body,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
        }
        Step::Bind { action, args, then, .. } => {
            action_queue.push(*action);
            for a in args {
                walk_expr(
                    spec,
                    source,
                    program,
                    owner,
                    a,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
            walk_step(
                spec,
                source,
                program,
                owner,
                then,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        Step::Random { domain, outcome, .. } => {
            walk_domain(
                spec,
                source,
                program,
                owner,
                domain,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            walk_expr(
                spec,
                source,
                program,
                owner,
                outcome,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_domain(
    spec: &str,
    source: &str,
    program: &Program,
    owner: &str,
    domain: &Domain,
    fn_queue: &mut Vec<FnId>,
    action_queue: &mut Vec<ActionId>,
    reported_spans: &mut HashSet<(u32, u32, u32)>,
    out: &mut Vec<Lint>,
) {
    if let Domain::Set(e) | Domain::Seq(e) = domain {
        walk_expr(spec, source, program, owner, e, fn_queue, action_queue, reported_spans, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_expr(
    spec: &str,
    source: &str,
    program: &Program,
    owner: &str,
    expr: &Expr,
    fn_queue: &mut Vec<FnId>,
    action_queue: &mut Vec<ActionId>,
    reported_spans: &mut HashSet<(u32, u32, u32)>,
    out: &mut Vec<Lint>,
) {
    match &expr.kind {
        ExprKind::If { cond, then, otherwise } => {
            if cond.span.hi > cond.span.lo
                && let Some(b) = eval_const_bool(program, cond, 0)
                && reported_spans.insert((cond.span.file, cond.span.lo, cond.span.hi))
            {
                let dead = if b { "else" } else { "then" };
                out.push(Lint {
                    code: "constant-branch",
                    severity: "warning",
                    class: "spec-bug",
                    message: format!(
                        "`if` condition in {owner} is always `{b}`; the `{dead}` branch is dead"
                    ),
                    location: location_of(spec, source, program, cond.span),
                    span: Some(cond.span),
                    fix: format!(
                        "Fix the condition in `{owner}` if it should depend on state/arguments, or simplify the dead `{dead}` branch."
                    ),
                    verify: format!("spock check {spec} --model {}", program.model.name),
                    breaks: vec![],
                    measured: None,
                });
            }
            walk_expr(
                spec,
                source,
                program,
                owner,
                cond,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            walk_expr(
                spec,
                source,
                program,
                owner,
                then,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            walk_expr(
                spec,
                source,
                program,
                owner,
                otherwise,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        ExprKind::Call(fid, args) => {
            fn_queue.push(*fid);
            for a in args {
                walk_expr(
                    spec,
                    source,
                    program,
                    owner,
                    a,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
        }
        ExprKind::Field(e, _) | ExprKind::Component(e, _) | ExprKind::Unary(_, e) => {
            walk_expr(spec, source, program, owner, e, fn_queue, action_queue, reported_spans, out);
        }
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
            walk_expr(spec, source, program, owner, a, fn_queue, action_queue, reported_spans, out);
            walk_expr(spec, source, program, owner, b, fn_queue, action_queue, reported_spans, out);
        }
        ExprKind::Builtin(_, args)
        | ExprKind::Struct(_, args)
        | ExprKind::Ctor(_, _, args)
        | ExprKind::Tuple(args)
        | ExprKind::Set(args)
        | ExprKind::Seq(args) => {
            for a in args {
                walk_expr(
                    spec,
                    source,
                    program,
                    owner,
                    a,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
        }
        ExprKind::Map(entries) => {
            for (k, v) in entries {
                walk_expr(
                    spec,
                    source,
                    program,
                    owner,
                    k,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
                walk_expr(
                    spec,
                    source,
                    program,
                    owner,
                    v,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            walk_expr(
                spec,
                source,
                program,
                owner,
                scrutinee,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            for (_, body) in arms {
                walk_expr(
                    spec,
                    source,
                    program,
                    owner,
                    body,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
        }
        ExprKind::Let { value, body, .. } => {
            walk_expr(
                spec,
                source,
                program,
                owner,
                value,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            walk_expr(
                spec,
                source,
                program,
                owner,
                body,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        ExprKind::Quant { binders, body, .. } => {
            for (_, dom) in binders {
                walk_domain(
                    spec,
                    source,
                    program,
                    owner,
                    dom,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
            walk_expr(
                spec,
                source,
                program,
                owner,
                body,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        ExprKind::Choose { domain, body, .. } => {
            walk_domain(
                spec,
                source,
                program,
                owner,
                domain,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            walk_expr(
                spec,
                source,
                program,
                owner,
                body,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        ExprKind::SetOf { binders, filter, value } => {
            for (_, dom) in binders {
                walk_domain(
                    spec,
                    source,
                    program,
                    owner,
                    dom,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
            if let Some(f) = filter {
                walk_expr(
                    spec,
                    source,
                    program,
                    owner,
                    f,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
            walk_expr(
                spec,
                source,
                program,
                owner,
                value,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        ExprKind::MapOf { domain, value, .. } => {
            walk_domain(
                spec,
                source,
                program,
                owner,
                domain,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            walk_expr(
                spec,
                source,
                program,
                owner,
                value,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        ExprKind::Update { base, updates } => {
            walk_expr(
                spec,
                source,
                program,
                owner,
                base,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
            for (path, val) in updates {
                for step in path {
                    if let PathStep::Index(idx) = step {
                        walk_expr(
                            spec,
                            source,
                            program,
                            owner,
                            idx,
                            fn_queue,
                            action_queue,
                            reported_spans,
                            out,
                        );
                    }
                }
                walk_expr(
                    spec,
                    source,
                    program,
                    owner,
                    val,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
        }
        ExprKind::Enabled(action, args) => {
            action_queue.push(*action);
            for a in args {
                walk_expr(
                    spec,
                    source,
                    program,
                    owner,
                    a,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
        }
        ExprKind::SeqOf { binders, filter, value } => {
            for (_, d) in binders {
                walk_domain(
                    spec,
                    source,
                    program,
                    owner,
                    d,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
            if let Some(f) = filter {
                walk_expr(
                    spec,
                    source,
                    program,
                    owner,
                    f,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
            walk_expr(
                spec,
                source,
                program,
                owner,
                value,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        ExprKind::SumOf { binders, value } => {
            for (_, d) in binders {
                walk_domain(
                    spec,
                    source,
                    program,
                    owner,
                    d,
                    fn_queue,
                    action_queue,
                    reported_spans,
                    out,
                );
            }
            walk_expr(
                spec,
                source,
                program,
                owner,
                value,
                fn_queue,
                action_queue,
                reported_spans,
                out,
            );
        }
        ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Atom(_, _)
        | ExprKind::Const(_)
        | ExprKind::Local(_)
        | ExprKind::Str(_)
        | ExprKind::Char(_)
        | ExprKind::Float(_)
        | ExprKind::Rational(_)
        | ExprKind::BitVec(_) => {}
    }
}

fn location_of(spec: &str, source: &str, program: &Program, span: Span) -> Option<Location> {
    let file = program.files.get(span.file as usize)?;
    if file == spec {
        Some(Location::at(spec, source, span.lo))
    } else {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let text = std::fs::read_to_string(file).ok()?;
            Some(Location::at(file, &text, span.lo))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = file;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{LintOptions, lint};

    #[test]
    fn flags_vacuous_invariants_and_constant_branches() {
        let src = r#"
struct State {
    i: 0..=7,
    b: 0..=1,
}

fn k_bit31(i: Int) -> Int {
    if false { 0 } else { 1 }
}

impl State {
    action init() -> State {
        State { i: 0, b: k_bit31(0) }
    }

    action next(self) -> State {
        let ni = if self.i < 7 { self.i + 1 } else { 0 };
        State { i: ni, b: k_bit31(ni) }
    }

    fn low_four_clear(self) -> Bool {
        false ==> self.b == 0
    }

    fn broken_type_ok(self) -> Bool {
        self.i in 0..=7 && false
    }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::low_four_clear, State::broken_type_ok];
}
"#;
        let program = spock_types::load_all("test.spock", src, Some("m")).expect("spec loads");
        let report = lint(
            "test.spock",
            src,
            &program,
            &LintOptions { no_search: true, ..Default::default() },
        );
        let codes: Vec<&str> = report.lints.iter().map(|l| l.code).collect();
        assert_eq!(
            codes.iter().filter(|&&c| c == "vacuous-invariant").count(),
            2,
            "expected both vacuous true and statically false invariants flagged: {codes:?}"
        );
        assert!(
            codes.contains(&"constant-branch"),
            "expected `if false` flagged as constant-branch: {codes:?}"
        );
    }
}
