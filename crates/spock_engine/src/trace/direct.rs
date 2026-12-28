//! A trace line can bind the choices in `any a: A, b: B { self.f(a, b) }` directly.
//! This is safe only when the skipped calls cannot raise an evaluation error. Type and
//! property checks already apply only to matching (or hidden) successors in Check::step.

use spock_ir::{
    ActionId, BinOp, Domain, Expr, ExprKind as K, FnId, LocalId, PathStep, Program, Step, Ty, Type,
    TypeDefKind, UnOp,
};

use super::{Line, Pat};
use crate::{
    Backend,
    code::{Compiled, Entry, Param},
    compile,
    layout::Layout,
    rt::{Error, Heap},
    store::Store,
    word::Word,
};

pub(super) struct Call {
    action: ActionId,
    entry: Param,
    /// Direct map accesses require every key to be present in this particular state.
    /// Each pair is a state field index and the cardinality of its key type.
    maps: Vec<(usize, usize)>,
}

pub(super) fn compile(
    program: &Program,
    initial: &[FnId],
    live: &[(FnId, usize, usize)],
    heap: &mut Heap,
    backend: Backend,
    gates: Option<usize>,
) -> Result<(Compiled, Option<Call>), Error> {
    // An extra entry can push a model over a code size limit. In that case retain
    // the ordinary compiler's behavior, including its diagnostic if it fails too.
    if let Some((action, maps)) = direct_action(program)
        && let Ok((compiled, entry)) =
            compile::compile_trace_action(program, initial, live, action, heap, backend, gates)
    {
        return Ok((compiled, Some(Call { action, entry, maps })));
    }
    compile::compile(program, initial, live, heap, backend, false, gates)
        .map(|compiled| (compiled, None))
}

impl Call {
    pub(super) fn bind(
        &self,
        line: &Line,
        layout: &Layout,
        store: &Store,
        cur: &[Word],
        regs: &mut [Word],
    ) -> Option<&Entry> {
        let (action, args) = line.action.as_ref()?;
        if *action != self.action.0 || args.len() != self.entry.params.len() {
            return None;
        }
        for &(i, count) in &self.maps {
            let slots = layout.slots(i, cur);
            let full = if layout.fields[i].keys.is_some() {
                !slots.contains(&Word::ABSENT)
            } else {
                // Maps have distinct typed keys. A Bool or atom key has no out-of-range
                // representations in a valid state, so cardinality suffices.
                store.words(slots[0]).len() / 2 == count
            };
            if !full {
                return None;
            }
        }
        // Reader::word checked that each atom belongs to this exact domain. An unknown
        // argument still needs enumeration. These registers belong only to this entry.
        for (arg, &reg) in args.iter().zip(&self.entry.params) {
            let Pat::Is(word) = arg.value else { return None };
            regs[reg as usize] = word;
        }
        Some(&self.entry.entry)
    }
}

/// Unlike ranges, these binder types cannot accept an out-of-domain argument via
/// Reader::word. Set expressions, dependent domains and compound keys stay on next.
fn cardinality(program: &Program, ty: Ty) -> Option<usize> {
    match program.ty(ty) {
        Type::Bool => Some(2),
        Type::Def(id) => match &program.def(*id).kind {
            TypeDefKind::Atoms(names) if !names.is_empty() => Some(names.len()),
            _ => None,
        },
        _ => None,
    }
}

fn direct_action(program: &Program) -> Option<(ActionId, Vec<(usize, usize)>)> {
    if !program.model.hidden.is_empty() {
        return None;
    }
    let next = &program.actions[program.model.next.index()];
    let mut step = &next.body;
    let mut binders = Vec::new();
    while let Step::OneOf { local, domain: Domain::Type(ty), then } = step {
        cardinality(program, *ty)?;
        binders.push((*local, *ty));
        step = then;
    }
    let Step::Bind { local, action, args, then } = step else { return None };
    let Step::Yield(result) = &**then else { return None };
    let callee = &program.actions[action.index()];
    if binders.is_empty()
        || args.len() != binders.len() + 1
        || callee.params as usize != args.len()
        || callee.locals.first()?.name != "self"
        || !matches!(args[0].kind, K::Local(LocalId(0)))
        || !matches!(result.kind, K::Local(id) if id == *local)
    {
        return None;
    }
    for (i, (id, ty)) in binders.into_iter().enumerate() {
        if callee.locals[i + 1].ty != ty || !matches!(args[i + 1].kind, K::Local(x) if x == id) {
            return None;
        }
    }

    // Be conservative. In particular arithmetic can overflow, calls can fail transitively,
    // and a sequence index can go out of bounds even if the selected call succeeds.
    if !callee
        .body
        .nodes()
        .all(|s| matches!(s, Step::Yield(_) | Step::Stop | Step::If { .. } | Step::Let { .. }))
    {
        return None;
    }
    let mut maps = Vec::new();
    let mut total = true;
    callee.body.visit(&mut |e| total &= total_expr(program, e, &mut maps), &mut |_| {});
    total.then_some((*action, maps))
}

/// Called for every subexpression, including update keys and values.
fn total_expr(program: &Program, e: &Expr, maps: &mut Vec<(usize, usize)>) -> bool {
    let mut require_map = |field: u32| {
        let i = field as usize;
        let Type::Map(key, _) = program.ty(program.state_fields()[i].ty) else { return false };
        let Some(n) = cardinality(program, *key) else { return false };
        if !maps.contains(&(i, n)) {
            maps.push((i, n));
        }
        true
    };
    let on_self = |e: &Expr| matches!(e.kind, K::Local(LocalId(0)));
    let direct_map = |e: &Expr| match &e.kind {
        K::Field(state, i) if on_self(state) => Some(*i),
        _ => None,
    };
    match &e.kind {
        K::Local(_)
        | K::Const(_)
        | K::Bool(_)
        | K::Atom(..)
        | K::Int(_)
        | K::Field(..)
        | K::Component(..)
        | K::Tuple(_)
        | K::Struct(..)
        | K::Ctor(..)
        | K::Unary(UnOp::Not, _)
        | K::If { .. }
        | K::Let { .. }
        | K::Binary(BinOp::And | BinOp::Or | BinOp::Implies | BinOp::Eq | BinOp::Ne, ..) => true,
        K::Index(map, _) => direct_map(map).is_some_and(require_map),
        K::Update { base, updates } => updates.iter().all(|(path, _)| match path.as_slice() {
            [PathStep::Field(_)] => true,
            [PathStep::Index(_)] => direct_map(base).is_some_and(&mut require_map),
            [PathStep::Field(i), PathStep::Index(_)] if on_self(base) => require_map(*i),
            _ => false,
        }),
        _ => false,
    }
}
