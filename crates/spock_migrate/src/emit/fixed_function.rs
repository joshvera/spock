//! TLA+ records and tuples are functions. A literal domain can give a
//! function the exact same representation as the field it replaces.

use super::{BoundPat, Emitter, Expr, ExprKind, InfixOp, QuantBound, Ty, subst_expr};
use std::collections::{BTreeMap, HashMap};

impl Emitter<'_> {
    pub(super) fn fixed_function(
        &self,
        bounds: &[QuantBound],
        body: &Expr,
        expected: &Ty,
    ) -> Option<Expr> {
        let [bound] = bounds else { return None };
        let [BoundPat::Ident(param)] = bound.pats.as_slice() else { return None };
        let ExprKind::SetLit(keys) = &bound.domain.kind else { return None };
        if keys.is_empty() || keys.len() > 32 {
            return None;
        }
        let instantiate = |key: &Expr| {
            let expr = subst_expr(body, &HashMap::from([(param.clone(), key.clone())]));
            // Values of different fields need not have a common type.
            if let ExprKind::If { cond, then_br, else_br } = &expr.kind
                && let ExprKind::Infix(op @ (InfixOp::Eq | InfixOp::Neq), lhs, rhs) = &cond.kind
            {
                let eq = match (&lhs.kind, &rhs.kind) {
                    (ExprKind::Str(a), ExprKind::Str(b)) => a == b,
                    (ExprKind::Int(a), ExprKind::Int(b)) => a == b,
                    _ => return expr,
                };
                return if eq == matches!(op, InfixOp::Eq) {
                    (**then_br).clone()
                } else {
                    (**else_br).clone()
                };
            }
            expr
        };
        let kind = match expected {
            Ty::Struct(name) => {
                let fields = &self.env.structs.get(name)?.fields;
                let names = keys
                    .iter()
                    .map(|key| match &key.kind {
                        ExprKind::Str(n) => Some((n, key)),
                        _ => None,
                    })
                    .collect::<Option<BTreeMap<_, _>>>()?;
                if fields.len() != names.len() {
                    return None;
                }
                let values = fields
                    .iter()
                    .map(|(field, _)| Some((field.clone(), instantiate(names.get(field)?))))
                    .collect::<Option<Vec<_>>>()?;
                ExprKind::RecordLit(values)
            }
            Ty::Seq(_) | Ty::Tuple(_) => {
                let indices = keys
                    .iter()
                    .map(|key| match key.kind {
                        ExprKind::Int(n) => Some((n, key)),
                        _ => None,
                    })
                    .collect::<Option<BTreeMap<_, _>>>()?;
                if matches!(expected, Ty::Tuple(ts) if ts.len() != indices.len())
                    || !indices.keys().copied().eq(1..=indices.len() as i64)
                {
                    return None;
                }
                ExprKind::TupleLit(indices.values().map(|key| instantiate(key)).collect())
            }
            _ => return None,
        };
        Some(Expr::new(kind, body.span))
    }
}
