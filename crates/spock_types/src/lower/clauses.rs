//! State refinements from RFD0009. A state predicate is a checked invariant, never a
//! constraint or assumption. In particular a bad initial state cannot disappear.

use super::{
    Ctx, Lowerer, R, err,
    make::{Frame, Make},
    projections::{Containment, Site},
};
use spock_ir::{self as ir, ExprKind as K, FnId, Ty, Type, TypeDefKind, TypeId};
use spock_syntax::{Diagnostic, Span, ast};
pub(super) struct Clauses {
    fields: Vec<(TypeId, FnId)>,
    constants: Vec<Vec<FnId>>,
}

impl Lowerer<'_> {
    /// Typecheck every clause in its declaring unit, even when checking a library without
    /// a model. These functions are internal, so a user method called `where` stays legal.
    pub(super) fn where_clauses(&mut self) -> R<Clauses> {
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
                        clauses.fields.push((id, check));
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
    fn alias_clauses(&mut self) -> R<Clauses> {
        let mut clauses =
            Clauses { fields: Vec::new(), constants: vec![Vec::new(); self.program.consts.len()] };
        for alias in std::mem::take(&mut self.refined_aliases) {
            let key = alias.key;
            let ty = self.alias_tys[&key];
            let check = self.in_unit(alias.unit, |this| {
                this.where_clause(ty, format!("where {key}"), None, alias.clause)
            })?;
            for slot in alias.sites {
                let mut label = key.clone();
                match slot.site {
                    Site::Field(owner, index) => {
                        let TypeDefKind::Struct(fields) = &self.program.def(owner).kind else {
                            unreachable!()
                        };
                        let field_check =
                            self.alias_projection(fields[index].ty, slot.path, check, &mut label);
                        let projection = self.field_clause(owner, index, field_check, &label);
                        clauses.fields.push((owner, projection));
                    }
                    Site::Const(id) => {
                        let ty = self.program.consts[id.index()].ty;
                        let predicate = self.alias_projection(ty, slot.path, check, &mut label);
                        clauses.constants[id.index()].push(predicate);
                    }
                }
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

    /// Add a check for each storage root where the predicate can apply.
    pub(super) fn state_clauses(
        &mut self,
        clauses: Clauses,
        assumptions: &mut Vec<FnId>,
    ) -> R<Vec<FnId>> {
        let Clauses { fields, mut constants } = clauses;
        let mut checks = Vec::new();
        if !fields.is_empty() {
            let containment = Containment::new(&self.program);
            let state = self.program.state;
            for (owner, check) in fields {
                let ty = self.intern(Type::Def(owner));
                let nested = containment.lift(self, ty, check);
                let mut used = false;
                if owner == state {
                    checks.push(check);
                    used = true;
                }
                let label =
                    self.program.fns[check.index()].name.trim_start_matches("where ").to_owned();
                for index in 0..self.program.state_fields().len() {
                    let field = &self.program.state_fields()[index];
                    if let Some(&projection) = nested.get(&field.ty) {
                        checks.push(self.field_clause(state, index, projection, &label));
                        used = true;
                    }
                }
                for (c, predicates) in self.program.consts.iter().zip(&mut constants) {
                    if let Some(&projection) = nested.get(&c.ty) {
                        predicates.push(projection);
                        used = true;
                    }
                }
                if !used {
                    let at = self.program.fns[check.index()].span;
                    return Err(Diagnostic::new(Span { lo:at.lo, hi:at.hi },
                      "`where` requires the model's state struct or a type stored in a state field or constant"
                    ).in_file(&self.program.files[at.file as usize]));
                }
            }
        }
        for (i, predicates) in constants.into_iter().enumerate() {
            if !predicates.is_empty() {
                self.constant_clauses(ir::ConstId(i as u32), predicates, assumptions);
            }
        }
        Ok(checks)
    }
}
