//! Warnings for a model's `symmetry` that the code may break (RFD0007, Unresolved
//! questions).
//!
//! A symmetry tells the engine that renaming a permuted type's atoms changes no answer. The
//! engine checks the constants, which are values, so that check is exact; and a spec can't
//! name an atom. What's left is `choose` over values whose type mentions a permuted type: it
//! takes the least match in spock's value order, which compares atoms, so when several
//! values match, renaming the atoms can change which one it picks. A symmetric check stops
//! with an error at a state where several match (RFD0007, "The symmetric evaluator"); whether
//! one can is a property of the reachable states, so loading the model warns, except where
//! the condition pins the value (`x == e`, `Some(x) == e`), which is never reported.
//!
//! The arithmetic and order operators take integers only, and `min` and `max` take
//! `Set<Int>`, so no other operator sees an atom's identity. Loops over a domain of such
//! values run in spock's order too, but under a symmetry the engine runs `all`, `any`,
//! `choose` and `enabled` to the end of the loop rather than stopping at the first element
//! that decides them, so whether a state errors doesn't depend on its atoms' names
//! (RFD0007, "The symmetric evaluator"). A sequence comprehension over such values and a sum
//! that can overflow in some order are refused by the engine. Only the code the
//! search runs is read: the actions reachable from `init`, `next`, `hidden` and `log`, and the
//! functions the model's predicates, view, fairness and properties call, with everything they
//! call.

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

fn scan_one(mentions: &Mentions, locals: &[ir::Local], e: &Expr, found: &mut Vec<Breaker>) {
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
    actions.extend(m.log);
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
            if let Some(set) = domain.expr() {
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
            Temporal::Implies(p, q) | Temporal::LeadsTo(p, q) => {
                todo.push(p);
                todo.push(q);
            }
            Temporal::And(ps) | Temporal::Or(ps) => todo.extend(ps.iter()),
            Temporal::All(_, d, p) | Temporal::Any(_, d, p) => {
                if let Some(set) = d.expr() {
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
            Temporal::Guarantees(p, q) => {
                todo.push(p);
                todo.push(q);
            }
            Temporal::ExistsVar { domain, body, .. } | Temporal::ForallVar { domain, body, .. } => {
                if let Some(set) = domain.expr() {
                    exprs.push(set);
                }
                todo.push(body);
            }
        }
    }
}

/// An atom type the model could declare in `symmetry`: it has two atoms or more, isn't
/// permuted already, and no `choose` the search runs may break a symmetry over it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub ty: TypeId,
    pub atoms: usize,
}

/// The atom types a symmetry could permute, in declaration order. Nothing here checks the
/// constants, as `spock check` does: a candidate whose constants name its atoms unevenly is
/// still listed, and the check rejects it.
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
    let types: Vec<TypeId> = atom_types.iter().map(|(id, _)| *id).collect();
    let broken: HashSet<TypeId> =
        breakers(program, &types).into_iter().flat_map(|b| b.types).collect();
    atom_types
        .into_iter()
        .filter(|(id, _)| !broken.contains(id))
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
