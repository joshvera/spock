//! Admit only a small first-order fragment invariant under simultaneous
//! renaming of a single nullary variant. A set can enumerate an entire
//! type, but no operation may select a distinguished constructor.
use spock_ir::{
    BinOp, Builtin, Domain, Expr, ExprKind as E, PathStep, Program, Step, Ty, Type, TypeDefKind,
    TypeId,
};

pub(super) struct Carrier {
    pub(super) id: TypeId,
    pub(super) count: usize,
    pub(super) sequence: usize,
}

struct Proof<'p> {
    p: &'p Program,
    id: TypeId,
    n: usize,
    checks: Vec<bool>,
}

impl Proof<'_> {
    fn number(&self, ty: Ty) -> bool {
        matches!(self.p.ty(ty), Type::Int | Type::Range { .. } | Type::Nat)
    }
    fn moved(&self, ty: Ty) -> bool {
        matches!(self.p.ty(ty),Type::Def(id) if *id==self.id)
    }
    fn domain(&self, d: &Domain, depth: usize, moved: bool) -> bool {
        let ty = match d {
            Domain::Type(t) => *t,
            Domain::Set(e) => {
                if !self.expr(e, depth, false) {
                    return false;
                }
                let Type::Set(t) = self.p.ty(e.ty) else { return false };
                *t
            }
            Domain::Seq(_) => return false,
        };
        (moved && self.moved(ty))
            || self.number(ty)
            || matches!(self.p.ty(ty), Type::Bool | Type::String)
    }
    fn full(&self, xs: &[Expr]) -> bool {
        if self.n != xs.len() {
            return false;
        }
        let mut mask = 0u32;
        for e in xs {
            let E::Ctor(t, i, fields) = &e.kind else { return false };
            if !fields.is_empty() || *t != self.id || *i as usize >= self.n {
                return false;
            }
            mask |= 1 << i;
        }
        mask.count_ones() as usize == self.n
    }

    // A universal invariant over the carrier can short-circuit in a
    // different order. We only need success to transfer: a successful
    // positive conjunction checked every element, without error. Do
    // not propagate this permission under negation, disjunction, into
    // another function, or into a premise or an action.
    fn expr(&self, e: &Expr, depth: usize, positive: bool) -> bool {
        if depth > 96 {
            return false;
        }
        let d = depth + 1;
        let pure = |v: &Expr| self.expr(v, d, false);
        match &e.kind {
            E::Local(_) | E::Int(_) | E::Bool(_) | E::Str(_) | E::Const(_) => true,
            E::Unary(_, a) | E::Field(a, _) | E::Component(a, _) => pure(a),
            E::Index(a, b) => pure(a) && pure(b),
            E::Binary(op, a, b) => {
                use BinOp::*;
                match op {
                    And => self.expr(a, d, positive) && self.expr(b, d, positive),
                    Implies => pure(a) && self.expr(b, d, positive),
                    Eq | Ne | In | Subset | Union | Intersect | Diff | Or | Concat => {
                        pure(a) && pure(b)
                    }
                    Lt | Le | Gt | Ge | Add | Sub | Mul | Div | Rem => {
                        self.number(a.ty) && self.number(b.ty) && pure(a) && pure(b)
                    }
                }
            }
            E::Builtin(b, args) => {
                matches!(
                    b,
                    Builtin::Len
                        | Builtin::Keys
                        | Builtin::HasKey
                        | Builtin::Remove
                        | Builtin::RangeSet
                        | Builtin::RangeSetExcl
                        | Builtin::Push
                        | Builtin::Head
                        | Builtin::Tail
                        | Builtin::Slice
                        | Builtin::Elements
                        | Builtin::ToNat
                ) && args.iter().all(pure)
            }
            E::Call(f, args) => !self.checks[f.index()] && args.iter().all(pure),
            E::If { cond, then, otherwise } => pure(cond) && pure(then) && pure(otherwise),
            E::Let { value, body, .. } => pure(value) && pure(body),
            E::Struct(_, fields) | E::Tuple(fields) | E::Seq(fields) => fields.iter().all(pure),
            E::Set(xs) => self.full(xs) || xs.iter().all(pure),
            E::Map(xs) => xs.iter().all(|(k, v)| pure(k) && pure(v)),
            E::Update { base, updates } => {
                pure(base)
                    && updates.iter().all(|(path, value)| {
                        path.iter().all(|step| match step {
                            PathStep::Index(k) => pure(k),
                            PathStep::Field(_) | PathStep::Component(_) => true,
                        }) && pure(value)
                    })
            }
            E::Quant { exists, binders, body } => {
                let all = positive && !*exists;
                binders.iter().all(|(_, dom)| self.domain(dom, d, all)) && self.expr(body, d, all)
            }
            E::Choose { domain, body, .. } => self.domain(domain, d, false) && pure(body),
            E::SetOf { binders, filter, value } => {
                binders.iter().all(|(_, dom)| self.domain(dom, d, true))
                    && filter.as_deref().is_none_or(pure)
                    && pure(value)
            }
            E::MapOf { domain, value, .. } => self.domain(domain, d, true) && pure(value),
            _ => false,
        }
    }
    fn step(&self, s: &Step, depth: usize) -> bool {
        if depth > 96 {
            return false;
        }
        let d = depth + 1;
        let ok = |v: &Expr| self.expr(v, d, false);
        match s {
            Step::Yield(e) => ok(e),
            Step::Stop => true,
            Step::Let { value, then, .. } => ok(value) && self.step(then, d),
            Step::OneOf { domain, then, .. } => self.domain(domain, d, true) && self.step(then, d),
            Step::Any(arms) => arms.iter().all(|a| self.step(a, d)),
            Step::If { cond, then, otherwise } => {
                ok(cond) && self.step(then, d) && self.step(otherwise, d)
            }
            Step::Bind { args, then, .. } => args.iter().all(ok) && self.step(then, d),
            _ => false,
        }
    }
}

pub(super) fn prove(p: &Program) -> Option<Carrier> {
    let mut carrier = None;
    for (i, t) in p.types.iter().enumerate() {
        match &t.kind {
            TypeDefKind::Struct(_) => {}
            TypeDefKind::Variant(cs)
                if carrier.is_none()
                    && (2..=4).contains(&cs.len())
                    && cs.iter().all(|v| v.fields.is_empty()) =>
            {
                carrier = Some((TypeId(i as u32), cs.len()));
            }
            _ => return None,
        }
    }
    let (id, n) = carrier?;
    let mut checks = vec![false; p.fns.len()];
    for f in p.model.invariants.iter().chain(&p.model.inductive) {
        checks[f.index()] = true;
    }
    let proof = Proof { p, id, n, checks };
    let sequence = p
        .state_fields()
        .iter()
        .position(|f| matches!(p.ty(f.ty),Type::Seq(t) if proof.moved(*t)))?;
    if !p
        .consts
        .iter()
        .all(|c| proof.number(c.ty) || matches!(p.ty(c.ty), Type::Bool | Type::String))
        || !p
            .fns
            .iter()
            .enumerate()
            .all(|(i, f)| !f.recursive && proof.expr(&f.body, 0, proof.checks[i]))
        || !p.actions.iter().all(|a| proof.step(&a.body, 0))
    {
        return None;
    }
    Some(Carrier { id, count: n, sequence })
}
