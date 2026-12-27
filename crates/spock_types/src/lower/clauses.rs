//! State refinements from RFD0009. A state predicate is a checked invariant, never a
//! constraint or assumption. In particular a bad initial state cannot disappear.

use super::{Ctx, Lowerer, R, err, make::Make};
use spock_ir::{self as ir, ExprKind as K, FnId, Ty, Type, TypeDefKind, TypeId};
use spock_syntax::{Diagnostic, Span, ast};
use std::collections::HashSet;

impl Lowerer<'_> {
    /// Typecheck every clause in its declaring unit, even when checking a library without
    /// a model. These functions are internal, so a user method called `where` stays legal.
    pub(super) fn where_clauses(&mut self) -> R<Vec<(TypeId, FnId)>> {
        let mut clauses = Vec::new();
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
                        let check = this.where_clause(ty, id, field, clause)?;
                        clauses.push((id, check));
                    }
                }
                Ok(())
            })?;
        }
        Ok(clauses)
    }

    fn where_clause(
        &mut self,
        ty: Ty,
        id: TypeId,
        field: Option<(usize, &ast::Ident)>,
        clause: &ast::Expr,
    ) -> R<FnId> {
        let make = Make { bool_ty: self.bool_ty(), at: self.sp(clause.span) };
        let mut body = self.body(Ctx::Fn);
        body.owner = Some(ty);
        body.has_self = true;
        body.param_count = 1;
        let receiver = body.bind("self", ty, clause.span);
        let def = self.program.def(id);
        let mut name = format!("where {}", def.name);
        let binding = if let Some((index, field)) = field {
            let TypeDefKind::Struct(fields) = &def.kind else {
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
