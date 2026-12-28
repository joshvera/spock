//! Lift a value predicate through exactly the positions containing that value.
//! Explicit alias occurrences carry their path because aliases with the same
//! underlying type must still guard disjoint positions. Struct identities, by
//! contrast, survive type lowering and can be followed through the IR.

use super::{
    Lowerer,
    make::{Frame, Make},
};
use spock_ir::{
    self as ir, Builtin, ConstId, Domain, ExprKind as K, FnId, Pattern, Ty, Type, TypeDefKind,
    TypeId,
};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy)]
pub(super) enum FieldOwner {
    Struct(TypeId),
    Variant(TypeId, usize),
}

#[derive(Clone)]
pub(super) enum Site {
    Signature(String, Option<ir::LocalId>, spock_syntax::Span),
    Alias(usize),
    Payload(TypeId, usize, usize),
    Field(TypeId, usize),
    Const(ConstId),
}

#[derive(Clone)]
pub(super) struct Slot {
    pub site: Site,
    pub path: Vec<Pick>,
}

#[derive(Clone, Copy)]
pub(super) enum Pick {
    Field(usize),
    Tuple(usize),
    Variant(usize, usize),
    Element,
    Index,
    Key,
    Value,
}

/// The immediate children of a stored type, in declaration order.
fn children(p: &ir::Program, ty: Ty) -> Vec<(Pick, Ty)> {
    match p.ty(ty) {
        Type::Def(id) => match &p.def(*id).kind {
            TypeDefKind::Struct(fields) => {
                fields.iter().enumerate().map(|(i, f)| (Pick::Field(i), f.ty)).collect()
            }
            TypeDefKind::Variant(ctors) => ctors
                .iter()
                .enumerate()
                .flat_map(|(c, ctor)| {
                    ctor.fields.iter().enumerate().map(move |(i, f)| (Pick::Variant(c, i), f.ty))
                })
                .collect(),
            _ => Vec::new(),
        },
        Type::Tuple(types) => types.iter().enumerate().map(|(i, t)| (Pick::Tuple(i), *t)).collect(),
        Type::Set(t) => vec![(Pick::Element, *t)],
        Type::Seq(t) => vec![(Pick::Index, *t)],
        Type::Map(k, v) => vec![(Pick::Key, *k), (Pick::Value, *v)],
        _ => Vec::new(),
    }
}

impl Pick {
    /// Descend through an alias occurrence. Include the particular component
    /// in the label, e.g. Map<Pos, Pos> has separate key and value checks.
    fn descend(self, p: &ir::Program, ty: Ty, label: &mut String) -> Ty {
        match (self, p.ty(ty)) {
            (Pick::Tuple(i), Type::Tuple(items)) => {
                label.push_str(&format!(".{i}"));
                items[i]
            }
            (Pick::Variant(c, i), Type::Def(id)) => {
                let TypeDefKind::Variant(ctors) = &p.def(*id).kind else { unreachable!() };
                let ctor = &ctors[c];
                label.push_str(&format!(".{}", ctor.name));
                ctor.fields[i].ty
            }
            (Pick::Element, Type::Set(t)) | (Pick::Index, Type::Seq(t)) => {
                label.push_str("[]");
                *t
            }
            (Pick::Key, Type::Map(k, _)) => {
                label.push_str(".key");
                *k
            }
            (Pick::Value, Type::Map(_, v)) => {
                label.push_str(".value");
                *v
            }
            _ => unreachable!("alias path follows its declared type"),
        }
    }
}

/// A shared check per distinct containing type keeps repeated fields and
/// recursive variants finite. Only types reachable from storage are roots.
pub(super) struct Containment {
    parents: HashMap<Ty, Vec<(Ty, Pick)>>,
}

impl Containment {
    pub(super) fn new(p: &ir::Program) -> Self {
        let mut pending: Vec<_> =
            p.state_fields().iter().map(|f| f.ty).chain(p.consts.iter().map(|c| c.ty)).collect();
        let mut visited = HashSet::new();
        let mut parents: HashMap<Ty, Vec<_>> = HashMap::new();
        while let Some(ty) = pending.pop() {
            if !visited.insert(ty) {
                continue;
            }
            for (pick, child) in children(p, ty) {
                parents.entry(child).or_default().push((ty, pick));
                pending.push(child);
            }
        }
        Self { parents }
    }

    pub(super) fn lift(&self, lower: &mut Lowerer<'_>, ty: Ty, check: FnId) -> HashMap<Ty, FnId> {
        let mut uses: HashMap<Ty, Vec<_>> = HashMap::new();
        let mut order = Vec::new();
        let mut pending = vec![ty];
        while let Some(child) = pending.pop() {
            let Some(parents) = self.parents.get(&child) else { continue };
            for &(parent, pick) in parents {
                let parts = uses.entry(parent).or_default();
                if parts.is_empty() {
                    order.push(parent);
                    if parent != ty {
                        pending.push(parent)
                    }
                }
                parts.push((pick, child));
            }
        }
        // Reserve IDs before making the bodies, so e.g. a recursive list
        // checks its tail with the same predicate as its head's parent.
        let mut predicates = HashMap::from([(ty, check)]);
        for (i, &parent) in order.iter().enumerate() {
            predicates.insert(parent, FnId((lower.program.fns.len() + i) as u32));
        }
        for parent in order {
            let nested = uses[&parent].iter().map(|&(pick, child)| (pick, predicates[&child]));
            let f = lower.project(parent, check, (parent == ty).then_some(check), nested);
            debug_assert_eq!(predicates[&parent], f);
        }
        predicates
    }
}

impl Lowerer<'_> {
    pub(super) fn alias_projection(
        &mut self,
        mut ty: Ty,
        path: Vec<Pick>,
        mut check: FnId,
        label: &mut String,
    ) -> FnId {
        let mut steps = Vec::new();
        for pick in path {
            steps.push((ty, pick));
            ty = pick.descend(&self.program, ty, label);
        }
        for (ty, pick) in steps.into_iter().rev() {
            check = self.project(ty, check, None, [(pick, check)]);
        }
        check
    }

    pub(super) fn project(
        &mut self,
        ty: Ty,
        origin: FnId,
        own: impl IntoIterator<Item = FnId>,
        nested: impl IntoIterator<Item = (Pick, FnId)>,
    ) -> FnId {
        let make = Make { bool_ty: self.bool_ty(), at: self.program.fns[origin.index()].span };
        let mut frame = Frame::new(make);
        let state = frame.add("self", ty);
        let value = frame.get(state);
        let mut terms = Vec::new();
        for check in own {
            terms.push(make.bool(K::Call(check, vec![value.clone()])));
        }
        for (pick, check) in nested {
            terms.push(self.project_part(make, &mut frame, value.clone(), pick, check));
        }
        // Avoid a linear-depth expression for a struct with many like fields.
        while terms.len() > 1 {
            let mut level = Vec::new();
            let mut iter = terms.into_iter();
            while let Some(a) = iter.next() {
                level.push(match iter.next() {
                    Some(b) => make.binary(ir::BinOp::And, a, b),
                    None => a,
                });
            }
            terms = level;
        }
        // Printing a structural type here would expand shared aliases. A
        // chain of pairs of the preceding alias can double in text per link.
        let container = match self.program.ty(ty) {
            Type::Def(id) => self.program.def(*id).name.as_str(),
            Type::Set(_) => "Set",
            Type::Seq(_) => "Seq",
            Type::Map(..) => "Map",
            Type::Tuple(_) => "tuple",
            _ => unreachable!("a projection has a containing type"),
        };
        let name = format!("where {container} ({})", self.program.fns.len());
        self.add_fn(make, name, 1, frame, terms.pop().expect("one or more checks"))
    }

    fn project_part(
        &mut self,
        make: Make,
        frame: &mut Frame,
        value: ir::Expr,
        pick: Pick,
        check: FnId,
    ) -> ir::Expr {
        let call = |arg| make.bool(K::Call(check, vec![arg]));
        let quant = |local, set, arg| {
            make.bool(K::Quant {
                exists: false,
                binders: vec![(local, Domain::Set(set))],
                body: Box::new(call(arg)),
            })
        };
        match (pick, self.program.ty(value.ty)) {
            (Pick::Field(i), Type::Def(id)) => {
                let TypeDefKind::Struct(fields) = &self.program.def(*id).kind else {
                    unreachable!()
                };
                call(make.expr(K::Field(Box::new(value), i as u32), fields[i].ty))
            }
            (Pick::Tuple(i), Type::Tuple(types)) => {
                call(make.expr(K::Component(Box::new(value), i as u32), types[i]))
            }
            (Pick::Variant(c, i), Type::Def(id)) => {
                let TypeDefKind::Variant(ctors) = &self.program.def(*id).kind else {
                    unreachable!()
                };
                let fields = &ctors[c].fields;
                let local = frame.add("payload", fields[i].ty);
                let mut pats = vec![Pattern::Wild; fields.len()];
                pats[i] = Pattern::Bind(local);
                let arm = Pattern::Ctor(*id, c as u32, pats);
                make.bool(K::Match {
                    scrutinee: Box::new(value),
                    arms: vec![
                        (arm, call(frame.get(local))),
                        (Pattern::Wild, make.bool(K::Bool(true))),
                    ],
                })
            }
            (Pick::Element, Type::Set(t)) => {
                let local = frame.add("element", *t);
                quant(local, value, frame.get(local))
            }
            (Pick::Index, Type::Seq(t)) => {
                let t = *t;
                let int = self.int_ty();
                let local = frame.add("index", int);
                let len = make.expr(K::Builtin(Builtin::Len, vec![value.clone()]), int);
                let set = make.expr(
                    K::Builtin(Builtin::RangeSetExcl, vec![make.expr(K::Int(0), int), len]),
                    self.intern(Type::Set(int)),
                );
                let element = make.expr(K::Index(Box::new(value), Box::new(frame.get(local))), t);
                quant(local, set, element)
            }
            (Pick::Key | Pick::Value, Type::Map(k, v)) => {
                let (k, v) = (*k, *v);
                let local = frame.add("key", k);
                let keys = make.expr(
                    K::Builtin(Builtin::Keys, vec![value.clone()]),
                    self.intern(Type::Set(k)),
                );
                let arg = if matches!(pick, Pick::Key) {
                    frame.get(local)
                } else {
                    make.expr(K::Index(Box::new(value), Box::new(frame.get(local))), v)
                };
                quant(local, keys, arg)
            }
            _ => unreachable!("projection follows its declared type"),
        }
    }
}
