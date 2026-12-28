//! Derived fields (F0012): `name: T = value` in a struct is the method `fn name(self) -> T`,
//! never stored. `s.name` calls it. A trace or a driver observes it like a field: the program
//! gets `Derived::observe`, a function from a state to the derived fields at each place the
//! state holds them, and each type on the way gets an observed type of its own.

use std::collections::HashMap;

use super::{Callable, Item, Lowerer, R, TypeName, err};
use spock_ir::{self as ir, Domain, ExprKind as K, FnId, LocalId, Ty, Type, TypeDefKind, TypeId};

impl Lowerer<'_> {
    /// Records each struct's derived fields, once their methods are declared.
    pub(super) fn declare_derived(&mut self) -> R<()> {
        for unit in 0..self.units.len() {
            self.in_unit(unit, |this| this.declare_unit_derived())?;
        }
        Ok(())
    }

    fn declare_unit_derived(&mut self) -> R<()> {
        let file = self.unit().file;
        for item in &file.items {
            let Item::Struct(s) = item else { continue };
            if s.derived.is_empty() {
                continue;
            }
            let Some(TypeName::Def(owner)) = self.types.get(&self.q(&s.name.text)).copied() else {
                continue;
            };
            for d in &s.derived {
                if s.fields.iter().any(|f| f.name.text == d.name.text) {
                    return err(
                        d.name.span,
                        format!("{} has a stored and a derived field {}", s.name.text, d.name.text),
                    );
                }
                let key = self.callable_key(Some(&s.name), None, d);
                let Some(Callable::Fn { id, ret, .. }) = self.callables.get(&key) else {
                    return err(d.name.span, format!("{key} is not a function"));
                };
                let (name, ty, fun, span) = (d.name.text.clone(), *ret, *id, self.sp(d.span));
                self.derived.push(ir::DerivedField { owner, name, ty, fun, span });
            }
        }
        Ok(())
    }

    /// The derived field `name` of the struct `owner`, if it has one.
    pub(super) fn derived_field(&self, owner: TypeId, name: &str) -> Option<&ir::DerivedField> {
        self.derived.iter().find(|f| f.owner == owner && f.name == name)
    }

    /// Adds [`ir::Derived`] to the program, when a struct the state holds has a derived field.
    pub(super) fn observe_derived(&mut self) -> R<()> {
        if self.derived.is_empty() {
            return Ok(());
        }
        let state = self.intern(Type::Def(self.program.state));
        let mut observed = Observed::default();
        let Some(out) = self.observed_ty(state, &mut observed)? else {
            // No derived field is in the state: each is only a method.
            return Ok(());
        };
        let mut locals =
            vec![ir::Local { name: "self".to_owned(), ty: state, span: ir::Span::default() }];
        let this = mk(K::Local(LocalId(0)), state);
        let body = self.observe_expr(this, state, &observed, &mut locals);
        let observe = FnId(self.program.fns.len() as u32);
        self.program.fns.push(ir::Function {
            name: "State::(observed)".to_owned(),
            params: 1,
            locals,
            ret: out,
            body,
            recursive: false,
            span: ir::Span::default(),
        });
        self.program.derived = Some(ir::Derived {
            fields: std::mem::take(&mut self.derived),
            observe,
            observed: observed.order,
        });
        Ok(())
    }

    /// The observed type of `ty`: the derived fields it holds, where it holds them.
    fn observed_ty(&mut self, ty: Ty, observed: &mut Observed) -> R<Option<Ty>> {
        if let Some(o) = observed.memo.get(&ty) {
            return Ok(*o);
        }
        // A type that holds itself is observed as holding nothing the second time round.
        observed.memo.insert(ty, None);
        let out = match self.program.ty(ty).clone() {
            Type::Def(id) => match self.program.def(id).kind.clone() {
                TypeDefKind::Struct(fields) => self.observed_struct(id, &fields, observed)?,
                // A trace names a value inside a variant, a set or a tuple whole, so the derived
                // fields of what they hold are not observed there.
                TypeDefKind::Variant(_) | TypeDefKind::Atoms(_) | TypeDefKind::Abstract => None,
            },
            Type::Map(k, v) => self.observed_ty(v, observed)?.map(|o| self.intern(Type::Map(k, o))),
            Type::Seq(v) => self.observed_ty(v, observed)?.map(|o| self.intern(Type::Seq(o))),
            Type::Set(_) | Type::Tuple(_) => None,
            Type::Bool
            | Type::Int
            | Type::Nat
            | Type::Range { .. }
            | Type::BitVec(_)
            | Type::Float(_)
            | Type::Rational
            | Type::Char
            | Type::String => None,
        };
        observed.memo.insert(ty, out);
        if let Some(o) = out {
            observed.order.push((ty, o));
        }
        Ok(out)
    }

    fn observed_struct(
        &mut self,
        id: TypeId,
        fields: &[ir::Field],
        observed: &mut Observed,
    ) -> R<Option<Ty>> {
        let mut out = Vec::new();
        for f in fields {
            if let Some(o) = self.observed_ty(f.ty, observed)? {
                out.push(ir::Field { name: f.name.clone(), ty: o, span: f.span });
            }
        }
        let derived: Vec<ir::Field> = self
            .derived
            .iter()
            .filter(|d| d.owner == id)
            .map(|d| ir::Field { name: d.name.clone(), ty: d.ty, span: ir::Span::default() })
            .collect();
        if out.is_empty() && derived.is_empty() {
            return Ok(None);
        }
        out.extend(derived);
        let def = self.program.def(id);
        let (name, span) = (format!("{}'", def.name), def.span);
        let oid = TypeId(self.program.types.len() as u32);
        self.program.types.push(ir::TypeDef { name, kind: TypeDefKind::Struct(out), span });
        Ok(Some(self.intern(Type::Def(oid))))
    }

    /// `e`, of type `ty`, observed: the derived fields it holds.
    fn observe_expr(
        &mut self,
        e: ir::Expr,
        ty: Ty,
        observed: &Observed,
        locals: &mut Vec<ir::Local>,
    ) -> ir::Expr {
        let Some(Some(out)) = observed.memo.get(&ty).copied() else {
            return e;
        };
        let local = |name: &str, ty: Ty, locals: &mut Vec<ir::Local>| {
            locals.push(ir::Local { name: name.to_owned(), ty, span: ir::Span::default() });
            LocalId(locals.len() as u32 - 1)
        };
        match self.program.ty(ty).clone() {
            Type::Def(id) => {
                let TypeDefKind::Struct(fields) = self.program.def(id).kind.clone() else {
                    return e;
                };
                let Type::Def(oid) = *self.program.ty(out) else { return e };
                // `let x = e; S' { f: observe(x.f), .., d: S::d(x), .. }`.
                let x = local("(observed)", ty, locals);
                let read = || mk(K::Local(x), ty);
                let mut parts = Vec::new();
                for (i, f) in fields.iter().enumerate() {
                    if observed.memo.get(&f.ty).copied().flatten().is_some() {
                        let part = mk(K::Field(Box::new(read()), i as u32), f.ty);
                        parts.push(self.observe_expr(part, f.ty, observed, locals));
                    }
                }
                for d in self.derived.iter().filter(|d| d.owner == id) {
                    parts.push(mk(K::Call(d.fun, vec![read()]), d.ty));
                }
                let built = mk(K::Struct(oid, parts), out);
                mk(K::Let { local: x, value: Box::new(e), body: Box::new(built) }, out)
            }
            Type::Map(k, v) => {
                // `let m = e; { k -> observe(m[k]) for k in m.keys() }`.
                let m = local("(map)", ty, locals);
                let key = local("(key)", k, locals);
                let keys_ty = self.intern(Type::Set(k));
                let keys = mk(K::Builtin(ir::Builtin::Keys, vec![mk(K::Local(m), ty)]), keys_ty);
                let at =
                    mk(K::Index(Box::new(mk(K::Local(m), ty)), Box::new(mk(K::Local(key), k))), v);
                let value = self.observe_expr(at, v, observed, locals);
                let of = K::MapOf {
                    local: key,
                    domain: Box::new(Domain::Set(keys)),
                    value: Box::new(value),
                };
                mk(K::Let { local: m, value: Box::new(e), body: Box::new(mk(of, out)) }, out)
            }
            Type::Seq(v) => {
                // `[observe(x) for x in e]`.
                let x = local("(item)", v, locals);
                let value = self.observe_expr(mk(K::Local(x), v), v, observed, locals);
                mk(
                    K::SeqOf {
                        binders: vec![(x, Domain::Seq(e))],
                        filter: None,
                        value: Box::new(value),
                    },
                    out,
                )
            }
            _ => e,
        }
    }
}

/// The observed types worked out so far: each type's, or none, and those that have one in
/// the order they were made.
#[derive(Default)]
struct Observed {
    memo: HashMap<Ty, Option<Ty>>,
    order: Vec<(Ty, Ty)>,
}

fn mk(kind: K, ty: Ty) -> ir::Expr {
    ir::Expr { kind, ty, span: ir::Span::default() }
}
