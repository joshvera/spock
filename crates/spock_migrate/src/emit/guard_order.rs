//! TLC evaluates the first context of a bounded universal immediately. It
//! pushes the remaining contexts onto the action stack in enumeration order,
//! so the tail runs backwards. Expression evaluation uses forward order.

use super::*;

impl Emitter<'_> {
    pub(super) fn emit_init_guard(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        as_action: bool,
    ) -> String {
        if !as_action {
            return format!("require {};", self.emit_expr(expr, scope, Some(&Ty::Bool)));
        }
        if matches!(expr.kind, ExprKind::Quant { kind: QuantKind::Forall, .. }) {
            return self.emit_guard_term(expr, scope);
        }
        format!("require {};", self.emit_guard_value(expr, scope))
    }

    // A model fairness clause reuses a single action for both ENABLED
    // and edge evaluation. The latter needs forward order. Preserve that
    // check until the two evaluations have separate predicates.
    fn shared_fairness_order(&self) -> bool {
        !self.spec.fairness.is_empty() && !self.cfg.properties.is_empty()
    }

    pub(super) fn ordered_all(
        &self,
        bounds: &[QuantBound],
        inner: &Scope,
        predicate: &str,
    ) -> Option<String> {
        if self.shared_fairness_order() {
            return None;
        }
        let (name, lo, hi) = interval(bounds)?;
        let item = inner.locals.get(name)?;
        let mut slot = fresh_local_name("guard_slot", inner);
        while predicate.contains(&slot) {
            slot.push('_');
        }
        // lo >= 0, hi >= lo + 2. Subtract offsets instead of adding the
        // endpoints, which can overflow at the top of the range.
        Some(format!(
            "all {slot} in {lo}..={hi} {{ let {item} = if {slot} == {lo} {{ {lo} }} else {{ {hi} - ({slot} - {}) }}; {predicate} }}",
            lo + 1,
        ))
    }

    pub(super) fn emit_guard_value(&mut self, expr: &Expr, scope: &Scope) -> String {
        self.ordered_guard(expr, scope)
            .unwrap_or_else(|| self.emit_expr(expr, scope, Some(&Ty::Bool)))
    }

    fn ordered_guard(&mut self, expr: &Expr, scope: &Scope) -> Option<String> {
        if self.shared_fairness_order() {
            return None;
        }
        match &expr.kind {
            ExprKind::Quant { kind: QuantKind::Forall, bounds, body } => {
                let (name, ..) = interval(bounds)?;
                let mut inner = scope.clone();
                let item = fresh_local_name(name, &inner);
                inner.locals.insert(name.to_owned(), item);
                inner.local_tys.insert(name.to_owned(), Ty::Int);
                let predicate = self.emit_guard_value(body, &inner);
                self.ordered_all(bounds, &inner, &predicate)
            }
            ExprKind::If { cond, then_br, else_br } if has_interval(expr) => {
                let test = group_condition(self.emit_expr(cond, scope, Some(&Ty::Bool)));
                let yes = self.emit_guard_value(then_br, scope);
                let no = self.emit_guard_value(else_br, scope);
                Some(format!("if {test} {{ {yes} }} else {{ {no} }}"))
            }
            ExprKind::Infix(op @ (InfixOp::And | InfixOp::Or | InfixOp::Implies), a, b)
                if has_interval(expr) =>
            {
                let left = if *op == InfixOp::Implies {
                    self.emit_expr(a, scope, Some(&Ty::Bool))
                } else {
                    self.emit_guard_value(a, scope)
                };
                let right = self.emit_guard_value(b, scope);
                let op = match op {
                    InfixOp::And => "&&",
                    InfixOp::Or => "||",
                    _ => "==>",
                };
                Some(format!("({left}) {op} ({right})"))
            }
            ExprKind::ConjList(xs) | ExprKind::DisjList(xs) if has_interval(expr) => {
                let op = if matches!(expr.kind, ExprKind::ConjList(_)) { " && " } else { " || " };
                Some(
                    xs.iter()
                        .map(|x| format!("({})", self.emit_guard_value(x, scope)))
                        .collect::<Vec<_>>()
                        .join(op),
                )
            }
            ExprKind::Apply { callee, args } => {
                let ExprKind::Ident(name) = &callee.kind else { return None };
                self.ordered_method(name, args, scope)
            }
            ExprKind::Ident(name) => self.ordered_method(name, &[], scope),
            _ => None,
        }
    }

    // A predicate can be used both as an action and as a value, even
    // recursively. Emit a separate state method only when a guard needs it.
    fn ordered_method(&mut self, name: &str, args: &[Expr], scope: &Scope) -> Option<String> {
        let sig = self.env.ops.get(name)?;
        if !scope.in_state_method
            || scope.locals.contains_key(name)
            || self.env.cfg_overrides.contains_key(name)
            || self.env.polymorphic_ops.contains(name)
            || !sig.uses_state
            || sig.is_action
            || sig.is_temporal
            || sig.is_step_prop
            || sig.ret != Ty::Bool
            || sig.params.len() != args.len()
            || !has_interval(&self.defs.get(name)?.body)
        {
            return None;
        }
        let base = self.op_names.get(name)?;
        let mut variant = format!("{base}_guard");
        while self.op_names.values().any(|n| n == &variant) {
            variant.push('_');
        }
        // Reserve the method before emitting its body so recursive calls
        // resolve to the same specialization.
        if !self.guard_methods.contains_key(&variant) {
            self.guard_methods.insert(variant.clone(), String::new());
            let mut method = String::new();
            self.emit_fn(self.defs[name], sig, true, Some(&variant), &mut method);
            self.guard_methods.insert(variant.clone(), method);
        }
        let args = args
            .iter()
            .zip(&sig.params)
            .map(|(arg, (_, ty))| self.emit_expr(arg, scope, Some(ty)))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!("self.{variant}({args})"))
    }
}

fn interval(bounds: &[QuantBound]) -> Option<(&str, i64, i64)> {
    let [bound] = bounds else { return None };
    let [BoundPat::Ident(name)] = bound.pats.as_slice() else { return None };
    let ExprKind::Infix(InfixOp::Range, lo, hi) = &bound.domain.kind else { return None };
    let (ExprKind::Int(lo), ExprKind::Int(hi)) = (&lo.kind, &hi.kind) else { return None };
    (*lo >= 0 && hi.checked_sub(*lo)? >= 2).then_some((name.as_str(), *lo, *hi))
}

pub(super) fn has_interval(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Quant { kind: QuantKind::Forall, bounds, .. } => interval(bounds).is_some(),
        ExprKind::If { then_br: a, else_br: b, .. }
        | ExprKind::Infix(InfixOp::And | InfixOp::Or, a, b) => has_interval(a) || has_interval(b),
        ExprKind::Infix(InfixOp::Implies, _, b) => has_interval(b),
        ExprKind::ConjList(xs) | ExprKind::DisjList(xs) => xs.iter().any(has_interval),
        _ => false,
    }
}

// Each side of an IF may contain two overlapping paths. Pad the shorter
// arm with FALSE so it contributes only its actual successes.
pub(super) fn branches(expr: &Expr) -> Option<[Expr; 2]> {
    if let ExprKind::If { cond, then_br, else_br } = &expr.kind {
        let yes = split_disjuncts(then_br);
        let no = split_disjuncts(else_br);
        if yes.len().max(no.len()) != 2 {
            return None;
        }
        let arm = |branches: &[&Expr], i: usize| {
            Box::new(
                branches
                    .get(i)
                    .copied()
                    .cloned()
                    .unwrap_or_else(|| Expr::new(ExprKind::Bool(false), expr.span)),
            )
        };
        return Some(std::array::from_fn(|i| {
            Expr::new(
                ExprKind::If { cond: cond.clone(), then_br: arm(&yes, i), else_br: arm(&no, i) },
                expr.span,
            )
        }));
    }
    let branches = split_disjuncts(expr);
    let [a, b] = branches.as_slice() else { return None };
    Some([(*a).clone(), (*b).clone()])
}
