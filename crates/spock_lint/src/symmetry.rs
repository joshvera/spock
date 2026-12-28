//! Symmetry lints for Spock models (RFD0007).
//!
//! Adapted from Josh Vera's `spock_types::symmetry` analysis in `joshvera/vrai` (MIT).
//!
//! A symmetry tells the engine that renaming a permuted type's atoms changes no answer. The
//! engine checks the constants, which are values, so that check is exact; and a spec can't
//! name an atom. What's left is `choose` over values whose type mentions a permuted type: it
//! takes the least match in spock's value order, which compares atoms, so when several
//! values match, renaming the atoms can change which one it picks.

use std::collections::HashSet;

use spock_ir::{
    self as ir, ActionId, BinOp, Expr, ExprKind, FnId, LocalId, Program, Temporal, Ty, TypeId,
};

/// A `choose` the search runs over values whose type mentions a permuted type, and whose
/// condition doesn't pin the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breaker {
    /// The permuted types its values mention, at least one.
    pub types: Vec<TypeId>,
    pub span: ir::Span,
}

/// The `choose`s the search runs that may break the symmetry over any of `types`, in source
/// order.
pub fn breakers(program: &Program, types: &[TypeId]) -> Vec<Breaker> {
    if types.is_empty() {
        return Vec::new();
    }
    let mentions = Mentions::new(program, types);
    let (fns, actions) = reachable(program);
    let mut found = Vec::new();
    for id in fns {
        let f = &program.fns[id.index()];
        f.body.visit(&mut |e| scan_one(&mentions, &f.locals, e, &mut found));
    }
    for id in actions {
        let a = &program.actions[id.index()];
        a.body.visit(&mut |e| scan_one(&mentions, &a.locals, e, &mut found), &mut |_| {});
    }
    found.sort_by_key(|b| (b.span.file, b.span.lo, b.span.hi));
    found.dedup();
    found
}

/// Which types mention a permuted type, and which one.
struct Mentions<'a> {
    program: &'a Program,
    types: &'a [TypeId],
}

impl<'a> Mentions<'a> {
    fn new(program: &'a Program, types: &'a [TypeId]) -> Self {
        Mentions { program, types }
    }

    /// The permuted types `ty` mentions, through sets, maps, sequences, tuples, struct fields
    /// and variant payloads.
    fn of(&self, ty: Ty) -> Vec<TypeId> {
        let mut found = Vec::new();
        let mut seen: HashSet<Ty> = HashSet::new();
        let mut defs: HashSet<TypeId> = HashSet::new();
        let mut todo = vec![ty];
        while let Some(ty) = todo.pop() {
            if !seen.insert(ty) {
                continue;
            }
            match &self.program.tys[ty.index()] {
                ir::Type::Bool
                | ir::Type::Int
                | ir::Type::Nat
                | ir::Type::Range { .. }
                | ir::Type::BitVec(_)
                | ir::Type::Float(_)
                | ir::Type::Rational
                | ir::Type::Char
                | ir::Type::String => {}
                ir::Type::Set(t) | ir::Type::Seq(t) => todo.push(*t),
                ir::Type::Map(k, v) => {
                    todo.push(*k);
                    todo.push(*v);
                }
                ir::Type::Tuple(ts) => todo.extend(ts.iter().copied()),
                ir::Type::Def(id) => {
                    if self.types.contains(id) {
                        found.push(*id);
                        continue;
                    }
                    if !defs.insert(*id) {
                        continue;
                    }
                    match &self.program.types[id.index()].kind {
                        ir::TypeDefKind::Struct(fields) => {
                            todo.extend(fields.iter().map(|f| f.ty));
                        }
                        ir::TypeDefKind::Variant(ctors) => {
                            for ctor in ctors {
                                todo.extend(ctor.fields.iter().map(|f| f.ty));
                            }
                        }
                        ir::TypeDefKind::Atoms(_) | ir::TypeDefKind::Abstract => {}
                    }
                }
            }
        }
        found
    }
}

fn scan_one(mentions: &Mentions<'_>, locals: &[ir::Local], e: &Expr, found: &mut Vec<Breaker>) {
    let ExprKind::Choose { local, body, .. } = &e.kind else { return };
    let Some(l) = locals.get(local.index()) else { return };
    if pins(*local, body) {
        return;
    }
    let types = mentions.of(l.ty);
    if !types.is_empty() {
        found.push(Breaker { types, span: e.span });
    }
}

/// Whether `condition` holds of at most one value of `local`: it is, or has as a conjunct,
/// an equation between a value built injectively from `local` and one that doesn't mention it.
fn pins(local: LocalId, condition: &Expr) -> bool {
    match &condition.kind {
        ExprKind::Binary(BinOp::And, a, b) => pins(local, a) || pins(local, b),
        ExprKind::Binary(BinOp::Eq, a, b) => {
            (injective(local, a) && !mentions_local(local, b))
                || (injective(local, b) && !mentions_local(local, a))
        }
        _ => false,
    }
}

/// Whether `e` determines `local`: it is `local`, or a constructor, tuple or struct with a
/// part that determines it.
fn injective(local: LocalId, e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Local(l) => *l == local,
        ExprKind::Ctor(_, _, parts) | ExprKind::Tuple(parts) | ExprKind::Struct(_, parts) => {
            parts.iter().any(|p| injective(local, p))
        }
        _ => false,
    }
}

fn mentions_local(local: LocalId, e: &Expr) -> bool {
    let mut found = false;
    e.visit(&mut |e| found |= matches!(e.kind, ExprKind::Local(l) if l == local));
    found
}

/// The functions and actions the search runs, each once, in id order.
fn reachable(program: &Program) -> (Vec<FnId>, Vec<ActionId>) {
    let m = &program.model;
    let mut fns: Vec<FnId> = Vec::new();
    let mut actions: Vec<ActionId> = vec![m.init, m.next];
    actions.extend(m.hidden.iter().copied());
    fns.extend(m.invariants.iter().copied());
    fns.extend(m.step_properties.iter().copied());
    fns.extend(m.constraints.iter().copied());
    fns.extend(m.step_constraints.iter().copied());
    fns.extend(m.view);
    fns.extend(m.terminal);
    let mut exprs: Vec<&Expr> = Vec::new();
    for fairness in &m.fairness {
        actions.push(fairness.action);
        fns.extend(fairness.changes);
        exprs.extend(fairness.args.iter());
        for (_, domain) in &fairness.binders {
            if let ir::Domain::Set(set) | ir::Domain::Seq(set) = domain {
                exprs.push(set);
            }
        }
    }
    for property in &m.properties {
        temporal_roots(&property.formula, &mut fns, &mut exprs);
    }
    let mut seen_fns: HashSet<FnId> = HashSet::new();
    let mut seen_actions: HashSet<ActionId> = HashSet::new();
    let calls = |e: &Expr, fns: &mut Vec<FnId>, actions: &mut Vec<ActionId>| {
        e.visit(&mut |e| match &e.kind {
            ExprKind::Call(f, _) => fns.push(*f),
            ExprKind::Enabled(a, _) => actions.push(*a),
            _ => {}
        });
    };
    for e in exprs {
        calls(e, &mut fns, &mut actions);
    }
    loop {
        if let Some(f) = fns.pop() {
            if seen_fns.insert(f) {
                calls(&program.fns[f.index()].body, &mut fns, &mut actions);
            }
        } else if let Some(a) = actions.pop() {
            if seen_actions.insert(a) {
                let mut binds = Vec::new();
                let mut called = Vec::new();
                let mut enabled = Vec::new();
                program.actions[a.index()]
                    .body
                    .visit(&mut |e| calls(e, &mut called, &mut enabled), &mut |b| binds.push(b));
                fns.extend(called);
                actions.extend(binds);
                actions.extend(enabled);
            }
        } else {
            break;
        }
    }
    let mut fns: Vec<FnId> = seen_fns.into_iter().collect();
    let mut actions: Vec<ActionId> = seen_actions.into_iter().collect();
    fns.sort();
    actions.sort();
    (fns, actions)
}

fn temporal_roots<'a>(formula: &'a Temporal, fns: &mut Vec<FnId>, exprs: &mut Vec<&'a Expr>) {
    let mut todo = vec![formula];
    while let Some(t) = todo.pop() {
        match t {
            Temporal::State(f, args) | Temporal::Step(f, args) => {
                fns.push(*f);
                exprs.extend(args.iter());
            }
            Temporal::Not(p) | Temporal::Always(p) | Temporal::Eventually(p) => todo.push(p),
            Temporal::Implies(p, q) | Temporal::LeadsTo(p, q) | Temporal::Guarantees(p, q) => {
                todo.push(p);
                todo.push(q);
            }
            Temporal::And(ps) | Temporal::Or(ps) => todo.extend(ps.iter()),
            Temporal::All(_, d, p)
            | Temporal::Any(_, d, p)
            | Temporal::ExistsVar { domain: d, body: p, .. }
            | Temporal::ForallVar { domain: d, body: p, .. } => {
                if let ir::Domain::Set(set) | ir::Domain::Seq(set) = d {
                    exprs.push(set);
                }
                todo.push(p);
            }
            Temporal::Branch(tree) => {
                let mut nodes = vec![tree.as_ref()];
                while let Some(node) = nodes.pop() {
                    match node {
                        ir::BranchFormula::State(f) => fns.push(*f),
                        ir::BranchFormula::Not(p) | ir::BranchFormula::Paths(_, p) => nodes.push(p),
                        ir::BranchFormula::And(p, q)
                        | ir::BranchFormula::Or(p, q)
                        | ir::BranchFormula::Implies(p, q) => {
                            nodes.push(p);
                            nodes.push(q);
                        }
                    }
                }
            }
            Temporal::Past(tree) => {
                for (node, _) in tree.nodes() {
                    if let ir::PastFormula::State(f) = node {
                        fns.push(*f);
                    }
                }
            }
            Temporal::Probability(_, f) => fns.push(*f),
        }
    }
}

/// An atom type the model could declare in `symmetry`: it has two atoms or more, isn't
/// permuted already, and no `choose` or sequence comprehension the search runs may break a
/// symmetry over it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub ty: TypeId,
    pub atoms: usize,
}

/// Prove from the IR that these constants are fixed by all permutations of
/// one atom type. The engine tests the evaluated values. Static lint also
/// runs in editors, so it must not execute arbitrary constant expressions.
fn constants_fixed(program: &Program, ty: TypeId, atoms: usize) -> bool {
    let types = [ty];
    let mentions = Mentions::new(program, &types);
    for constant in &program.consts {
        if mentions.of(constant.ty).is_empty() {
            continue;
        }
        let Some(value) = &constant.value else { return false };
        let mut todo = vec![value];
        while let Some(expr) = todo.pop() {
            if mentions.of(expr.ty).is_empty() {
                continue;
            }
            match &expr.kind {
                // Every referenced constant is checked separately.
                ExprKind::Const(_) => {}
                // A nonempty set of atoms is fixed exactly when it includes
                // every atom. Duplicate entries must not stand in for a missing one.
                ExprKind::Set(items)
                    if !items.is_empty() && program.ty(items[0].ty) == &ir::Type::Def(ty) =>
                {
                    let mut seen = HashSet::new();
                    for item in items {
                        let ExprKind::Atom(id, index) = item.kind else { return false };
                        if id != ty {
                            return false;
                        }
                        seen.insert(index);
                    }
                    if seen.len() != atoms {
                        return false;
                    }
                }
                // The full domain written as { n for n: Node }.
                ExprKind::SetOf { binders, filter: None, value }
                    if matches!(binders.as_slice(), [(id, ir::Domain::Type(_))]
                        if value.kind == ExprKind::Local(*id)) => {}
                ExprKind::Struct(_, items)
                | ExprKind::Ctor(_, _, items)
                | ExprKind::Tuple(items)
                | ExprKind::Set(items)
                | ExprKind::Seq(items) => {
                    todo.extend(items);
                }
                ExprKind::Map(entries) => {
                    for (key, value) in entries {
                        todo.extend([key, value]);
                    }
                }
                ExprKind::If { then, otherwise, .. } => {
                    todo.extend([then.as_ref(), otherwise.as_ref()]);
                }
                // An individual atom is distinguished. For computations
                // we cannot establish as invariant, withhold the suggestion.
                _ => return false,
            }
        }
    }
    true
}

/// Match the engine's 9! limit (RFD0007) for the whole proposed group,
/// including types the model already permutes.
fn extend_group(size: usize, atoms: usize) -> Option<usize> {
    (2..=atoms).try_fold(size, |n, k| n.checked_mul(k).filter(|n| *n <= 362_880))
}

/// The atom types a symmetry could permute, in declaration order.
pub fn candidates(program: &Program) -> Vec<Candidate> {
    let model = &program.model;
    if model.view.is_some() {
        return Vec::new();
    }
    let atom_types: Vec<(TypeId, usize)> = program
        .types
        .iter()
        .enumerate()
        .filter_map(|(i, def)| match &def.kind {
            ir::TypeDefKind::Atoms(atoms) if atoms.len() >= 2 => {
                Some((TypeId(i as u32), atoms.len()))
            }
            _ => None,
        })
        .filter(|(id, _)| !model.symmetry.contains(id))
        .collect();
    if atom_types.is_empty() {
        return Vec::new();
    }
    let mut current = 1;
    for &id in &model.symmetry {
        let ir::TypeDefKind::Atoms(atoms) = &program.def(id).kind else { return Vec::new() };
        let Some(size) = extend_group(current, atoms.len()) else { return Vec::new() };
        if atoms.len() >= 2 && !constants_fixed(program, id, atoms.len()) {
            return Vec::new();
        }
        current = size;
    }
    let types: Vec<TypeId> = atom_types.iter().map(|(id, _)| *id).collect();
    let broken: HashSet<TypeId> =
        breakers(program, &types).into_iter().flat_map(|b| b.types).collect();
    atom_types
        .into_iter()
        .filter(|(id, atoms)| {
            !broken.contains(id)
                && extend_group(current, *atoms).is_some()
                && constants_fixed(program, *id, *atoms)
        })
        .map(|(ty, atoms)| Candidate { ty, atoms })
        .collect()
}

/// The types the model's `symmetry` names that have fewer than two atoms in this model: a
/// renaming of one atom is the identity, so the declaration merges no states. In
/// declaration order of the `symmetry` list.
pub fn inert(program: &Program) -> Vec<Candidate> {
    program
        .model
        .symmetry
        .iter()
        .filter_map(|&ty| match &program.def(ty).kind {
            ir::TypeDefKind::Atoms(atoms) if atoms.len() < 2 => {
                Some(Candidate { ty, atoms: atoms.len() })
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
        type Node;
        type Color;
        const MEMBERS: Set<Node>;
        struct State { up: Map<Node, Bool> }
        impl State {
            action init() -> State { State { up: {n -> false for n: Node} } }
            action step(self) -> State {
                any n: Node {
                    require n in MEMBERS;
                    Self { up: self.up.update(n, !self.up[n]) }
                }
            }
            fn only_members(self) -> Bool { all n: Node { self.up[n] ==> n in MEMBERS } }
        }
        model small {
            type Node = {a, b, outsider};
            type Color = {red, blue};
            const MEMBERS = {a, b};
            init = State::init; next = State::step;
            invariants = [State::only_members]; deadlock = false;
        }
    "#;

    fn load(src: &str) -> Program {
        spock_types::load("test.spock", src, Some("small"))
            .unwrap_or_else(|e| panic!("{}", e.render("test.spock", src)))
    }

    fn suggestions(program: &Program) -> Vec<&str> {
        candidates(program).into_iter().map(|c| program.def(c.ty).name.as_str()).collect()
    }

    #[test]
    fn symmetry_requires_constants_to_be_fixed_under_renaming() {
        for (set, fixed) in [
            ("{a, b}", false),
            ("{a, b, a}", false),
            ("{outsider}", false),
            ("{}", true),
            ("{b, outsider, a}", true),
            ("{n for n: Node}", true),
        ] {
            let source = SOURCE.replace("{a, b}", set);
            let mut program = load(&source);
            let names = suggestions(&program);
            assert!(names.contains(&"Color"));
            assert_eq!(names.contains(&"Node"), fixed, "{set}");
            // Cross-check with the engine's actual renaming test.
            let id = program.types.iter().position(|d| d.name == "Node").unwrap();
            program.model.symmetry.push(TypeId(id as u32));
            let report = spock_engine::check(&program, &spock_engine::Options::exact());
            assert_eq!(
                matches!(report.outcome, spock_engine::Outcome::Ok),
                fixed,
                "{set}: {:?}",
                report.outcome
            );
            if !fixed {
                assert!(matches!(report.outcome, spock_engine::Outcome::Error { ref message, .. }
                    if message.contains("MEMBERS")));
                assert!(candidates(&program).is_empty());
            }
        }
    }

    #[test]
    fn nested_constants_and_large_groups_withhold_the_suggestion() {
        let nested = SOURCE
            .replace("type Color;", "type Color; const EXTRA: Seq<Set<Node>>;")
            .replace("const MEMBERS = {a, b};", "const MEMBERS = {}; const EXTRA = [{a}];");
        assert_eq!(suggestions(&load(&nested)), ["Color"]);
        let large = SOURCE
            .replace(
                "{a, b, outsider}",
                "{a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p, q, r, s, t, u}",
            )
            .replace("const MEMBERS = {a, b};", "const MEMBERS = {};");
        assert_eq!(suggestions(&load(&large)), ["Color"]);

        let nine = SOURCE
            .replace("{a, b, outsider}", "{a, b, c, d, e, f, g, h, i}")
            .replace("const MEMBERS = {a, b};", "const MEMBERS = {}; symmetry = [Color];");
        assert!(suggestions(&load(&nine)).is_empty());
    }
}
