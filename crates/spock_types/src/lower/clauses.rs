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
            let make = Make { bool_ty: self.bool_ty(), at: self.program.fns[check.index()].span };
            for (owner, index) in alias.fields {
                let state_ty = self.intern(Type::Def(owner));
                let def = self.program.def(owner);
                let TypeDefKind::Struct(fields) = &def.kind else { unreachable!("struct field") };
                let field = &fields[index];
                let name = format!("where {}.{} ({key})", def.name, field.name);
                let mut frame = Frame::new(make);
                let state = frame.add("self", state_ty);
                let value = make.expr(K::Field(Box::new(frame.get(state)), index as u32), ty);
                let body = make.bool(K::Call(check, vec![value]));
                let projection = self.add_fn(make, name, 1, frame, body);
                clauses.push((owner, projection));
            }
        }
        Ok(clauses)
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

    /// Reject other positions until they have their own type checks. An invariant on the
    /// outer state alone would silently miss a refined constant or a nested copy of it.
    pub(super) fn state_clauses(&self, clauses: &[(TypeId, FnId)]) -> R<Vec<FnId>> {
        if clauses.is_empty() {
            return Ok(Vec::new());
        }
        let p = &self.program;
        let diagnostic = |at: ir::Span, message: &str| {
            Diagnostic::new(Span { lo: at.lo, hi: at.hi }, message)
                .in_file(&p.files[at.file as usize])
        };
        for &(id, check) in clauses {
            if id != p.state {
                return Err(diagnostic(
                    p.fns[check.index()].span,
                    "`where` is currently supported only on the model's state struct and its fields",
                ));
            }
        }
        let mut seen = HashSet::new();
        for (ty, span) in p
            .consts
            .iter()
            .map(|c| (c.ty, c.span))
            .chain(p.state_fields().iter().map(|f| (f.ty, f.span)))
        {
            let mut pending = vec![ty];
            while let Some(ty) = pending.pop() {
                if !seen.insert(ty) {
                    continue;
                }
                match p.ty(ty) {
                    Type::Def(id) if *id == p.state => {
                        return Err(diagnostic(
                            span,
                            "a state with a `where` clause cannot also occur in a constant or nested state field",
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
        Ok(clauses.iter().map(|&(_, check)| check).collect())
    }
}
