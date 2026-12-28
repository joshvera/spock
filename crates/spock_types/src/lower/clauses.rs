//! State refinements from RFD0009. A state predicate is a checked invariant, never a
//! constraint or assumption. In particular a bad initial state cannot disappear.

use super::{
    Ctx, Lowerer, R, err,
    make::{Frame, Make},
};
use spock_ir::{self as ir, ExprKind as K, FnId, Ty, Type, TypeDefKind, TypeId};
use spock_syntax::{Diagnostic, Span, ast};
use std::collections::HashSet;

impl Lowerer<'_> {
    /// Typecheck every clause in its declaring unit, even when checking a library without
    /// a model. These functions are internal, so a user method called `where` stays legal.
    pub(super) fn where_clauses(&mut self) -> R<Vec<(TypeId, FnId)>> {
        let mut clauses = self.alias_clauses()?;
        for unit in 0..self.units.len() {
            self.in_unit(unit, |this| {
                for item in &this.unit().file.items {
                    let ast::Item::Struct(s) = item else { continue };
                    let fields =
                        s.fields.iter().enumerate().filter_map(|(i, f)| {
                            Some((Some((i, &f.name)), f.where_clause.as_ref()?))
                        });
                    for (field, clause) in fields.chain(s.where_clause.iter().map(|e| (None, e))) {
                        if !s.type_params.is_empty() {
                            return err(clause.span, "`where` is not supported on generic structs");
                        }
                        let ty = this.named_type(&s.name)?;
                        let Type::Def(id) = *this.program.ty(ty) else {
                            return err(clause.span, "`where` needs a struct");
                        };
                        let name = format!("where {}", this.program.def(id).name);
                        let check = this.where_clause(
                            ty,
                            name,
                            field.map(|(i, name)| (id, i, name)),
                            clause,
                        )?;
                        clauses.push((id, check));
                    }
                }
                Ok(())
            })?;
        }
        Ok(clauses)
    }

    pub(super) fn refined_base(&mut self, key: &str, base: &ast::TypeExpr, unit: usize) -> R<Ty> {
        if let Some(&ty) = self.alias_tys.get(key) {
            return Ok(ty);
        }
        let ty = self.in_unit(unit, |this| this.ty(base))?;
        self.alias_tys.insert(key.to_owned(), ty);
        Ok(ty)
    }

    /// Typecheck each predicate once at its definition. A projection per use identifies
    /// which field failed, even when several fields share the same refined alias.
    fn alias_clauses(&mut self) -> R<Vec<(TypeId, FnId)>> {
        let mut clauses = Vec::new();
        for alias in std::mem::take(&mut self.refined_aliases) {
            let key = alias.key;
            let ty = self.alias_tys[&key];
            let check = self.in_unit(alias.unit, |this| {
                this.where_clause(ty, format!("where {key}"), None, alias.clause)
            })?;
            for (owner, index) in alias.fields {
                let projection = self.field_clause(owner, index, check, &key);
                clauses.push((owner, projection));
            }
        }
        Ok(clauses)
    }

    /// Lift a predicate on a field's value into a named predicate on its owner.
    /// Keep the original clause span even when the owner is in a different file.
    fn field_clause(&mut self, owner: TypeId, index: usize, check: FnId, label: &str) -> FnId {
        let make = Make { bool_ty: self.bool_ty(), at: self.program.fns[check.index()].span };
        let state_ty = self.intern(Type::Def(owner));
        let def = self.program.def(owner);
        let TypeDefKind::Struct(fields) = &def.kind else { unreachable!("struct field") };
        let field = &fields[index];
        let name = format!("where {}.{} ({label})", def.name, field.name);
        let mut frame = Frame::new(make);
        let state = frame.add("self", state_ty);
        let value = make.expr(K::Field(Box::new(frame.get(state)), index as u32), field.ty);
        let body = make.bool(K::Call(check, vec![value]));
        self.add_fn(make, name, 1, frame, body)
    }

    fn where_clause(
        &mut self,
        ty: Ty,
        mut name: String,
        field: Option<(TypeId, usize, &ast::Ident)>,
        clause: &ast::Expr,
    ) -> R<FnId> {
        let make = Make { bool_ty: self.bool_ty(), at: self.sp(clause.span) };
        let mut body = self.body(Ctx::Fn);
        body.owner = Some(ty);
        body.has_self = true;
        body.param_count = 1;
        let receiver = body.bind("self", ty, clause.span);
        let binding = if let Some((id, index, field)) = field {
            let TypeDefKind::Struct(fields) = &self.program.def(id).kind else {
                return err(clause.span, "`where` needs a struct field");
            };
            let field_ty = fields[index].ty;
            name.push('.');
            name.push_str(&field.text);
            let local = body.bind(&field.text, field_ty, field.span);
            let state = make.expr(K::Local(receiver), ty);
            let value = make.expr(K::Field(Box::new(state), index as u32), field_ty);
            Some((local, value))
        } else {
            None
        };
        let outer = self.self_ty.replace(ty);
        let value = self.expr(&mut body, clause, Some(make.bool_ty));
        self.self_ty = outer;
        let value = value?;
        let value = match binding {
            Some((local, field)) => make.let_in(local, field, value),
            None => value,
        };
        let check = FnId(self.program.fns.len() as u32);
        self.program.fns.push(ir::Function {
            name,
            params: 1,
            locals: body.locals,
            body: value,
            ret: make.bool_ty,
            recursive: false,
            span: make.at,
        });
        Ok(check)
    }

    /// Each refined struct must be the state or a direct field of it. Reject
    /// unsupported uses before lifting any predicates, even if the same type
    /// also appears at a supported position.
    pub(super) fn state_clauses(&mut self, clauses: &[(TypeId, FnId)]) -> R<Vec<FnId>> {
        if clauses.is_empty() {
            return Ok(Vec::new());
        }
        self.validate_clause_uses(clauses)?;
        let mut checks = Vec::new();
        let state = self.program.state;
        for &(owner, check) in clauses {
            if owner == state {
                checks.push(check);
                continue;
            }
            let label =
                self.program.fns[check.index()].name.trim_start_matches("where ").to_owned();
            for index in 0..self.program.state_fields().len() {
                let field = &self.program.state_fields()[index];
                if self.program.ty(field.ty) == &Type::Def(owner) {
                    checks.push(self.field_clause(state, index, check, &label));
                }
            }
        }
        Ok(checks)
    }

    fn validate_clause_uses(&self, clauses: &[(TypeId, FnId)]) -> R<()> {
        let p = &self.program;
        let diagnostic = |at: ir::Span, message: &str| {
            Diagnostic::new(Span { lo: at.lo, hi: at.hi }, message)
                .in_file(&p.files[at.file as usize])
        };
        let refined: HashSet<_> = clauses.iter().map(|&(id, _)| id).collect();
        let mut checked = HashSet::from([p.state]);
        let mut roots: Vec<_> = p.consts.iter().map(|c| (c.ty, c.span)).collect();
        for field in p.state_fields() {
            if let Type::Def(id) = *p.ty(field.ty)
                && id != p.state
                && refined.contains(&id)
                && let TypeDefKind::Struct(fields) = &p.def(id).kind
            {
                // Only this occurrence is covered by field_clause. Starting the
                // walk at its children keeps other occurrences visible.
                checked.insert(id);
                roots.extend(fields.iter().map(|f| (f.ty, f.span)));
            } else {
                roots.push((field.ty, field.span));
            }
        }
        let mut seen = HashSet::new();
        for (ty, span) in roots {
            let mut pending = vec![ty];
            while let Some(ty) = pending.pop() {
                if !seen.insert(ty) {
                    continue;
                }
                match p.ty(ty) {
                    Type::Def(id) if refined.contains(id) => {
                        return Err(diagnostic(
                            span,
                            "a struct with a `where` clause cannot occur in a constant, container or deeper nested field",
                        ));
                    }
                    Type::Def(id) => match &p.def(*id).kind {
                        TypeDefKind::Struct(fs) => pending.extend(fs.iter().map(|f| f.ty)),
                        TypeDefKind::Variant(cs) => {
                            pending.extend(cs.iter().flat_map(|c| &c.fields).map(|f| f.ty))
                        }
                        TypeDefKind::Atoms(_) | TypeDefKind::Abstract => {}
                    },
                    Type::Map(k, v) => pending.extend([*k, *v]),
                    Type::Seq(t) | Type::Set(t) => pending.push(*t),
                    Type::Tuple(ts) => pending.extend(ts),
                    _ => {}
                }
            }
        }
        for &(id, check) in clauses {
            if !checked.contains(&id) {
                return Err(diagnostic(
                    p.fns[check.index()].span,
                    "`where` requires the model's state struct or a struct used directly as a state field",
                ));
            }
        }
        Ok(())
    }
}
