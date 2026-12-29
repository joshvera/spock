//! Specialize a record constructor whose layout is selected by the model.
//! Both arms have already gone through parsing and root validation. Only
//! discard an arm consisting of well-scoped, first-order data values.

use crate::ast::{AssumeDecl, Expr, ExprKind, InfixOp, TlaModule};
use crate::cfg::{AssignKind, CfgVal, TlcConfig};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn specialize(module: &mut TlaModule, cfg: &TlcConfig) {
    let mut flags = BTreeMap::new();
    for c in &module.constants {
        if c.arity != 0 {
            continue;
        }
        let mut bindings = cfg.constants.iter().filter(|b| b.name == c.name);
        let Some(binding) = bindings.next() else { continue };
        if binding.module.is_some() || bindings.next().is_some() {
            continue;
        }
        if let AssignKind::Value(CfgVal::Bool(value)) = binding.kind {
            flags.insert(c.name.clone(), value);
        }
        let AssignKind::Value(CfgVal::Str(value)) = &binding.kind else { continue };
        for def in &module.defs {
            if !def.params.is_empty() || cfg.constants.iter().any(|b| b.name == def.name) {
                continue;
            }
            if let ExprKind::Infix(op @ (InfixOp::Eq | InfixOp::Neq), lhs, rhs) = &def.body.kind
                && let (ExprKind::Ident(name), ExprKind::Str(literal)) = (&lhs.kind, &rhs.kind)
                && name == &c.name
            {
                flags.insert(def.name.clone(), (literal == value) == matches!(op, InfixOp::Eq));
            }
        }
    }
    if flags.is_empty() {
        return;
    }

    let mut pinned = BTreeSet::new();
    let globals: BTreeSet<_> =
        module.constants.iter().filter(|c| c.arity == 0).map(|c| &c.name).collect();
    for def in &mut module.defs {
        let ExprKind::If { cond, then_br, else_br } = &def.body.kind else { continue };
        let ExprKind::Ident(name) = &cond.kind else { continue };
        let Some(&enabled) = flags.get(name) else { continue };
        if def.params.iter().any(|p| &p.name == name) {
            continue;
        }
        let (live, dead) = if enabled { (then_br, else_br) } else { (else_br, then_br) };
        let (ExprKind::RecordLit(lhs), ExprKind::RecordLit(rhs)) = (&live.kind, &dead.kind) else {
            continue;
        };
        if lhs.len() == rhs.len() && lhs.iter().all(|(key, _)| rhs.iter().any(|(k, _)| k == key)) {
            continue;
        }
        let mut fields = BTreeSet::new();
        if !rhs.iter().all(|(key, expr)| {
            fields.insert(key)
                && match &expr.kind {
                    ExprKind::Int(_) | ExprKind::Str(_) | ExprKind::Bool(_) => true,
                    ExprKind::SetLit(xs) | ExprKind::TupleLit(xs) => xs.is_empty(),
                    ExprKind::Ident(n) => def
                        .params
                        .iter()
                        .find(|p| &p.name == n)
                        .map_or_else(|| globals.contains(n), |p| p.arity == 0),
                    _ => false,
                }
        }) {
            continue;
        }

        // A later edit of the generated model's constants must not select
        // a layout different from the one chosen at migration time.
        if pinned.insert(name.clone()) {
            let span = cond.span;
            let expr = Expr::new(
                ExprKind::Infix(
                    InfixOp::Eq,
                    cond.clone(),
                    Box::new(Expr::new(ExprKind::Bool(enabled), span)),
                ),
                span,
            );
            module.assumes.push(AssumeDecl { name: None, expr, span });
        }
        def.body = (**live).clone();
    }
}
