//! TLC evaluates the first context of a bounded universal immediately. It
//! pushes the remaining contexts onto the action stack in enumeration order,
//! so the tail runs backwards. Expression evaluation uses forward order.

use super::*;

impl Emitter<'_> {
    // Counting an alternative eagerly must not expose errors in a later
    // witness before the current action finishes. A literal test on a
    // total map at a key in its finite domain cannot fail.
    fn total_guard_lookup(&self, bounds: &[QuantBound], test: &Expr, scope: &Scope) -> bool {
        let [bound] = bounds else { return false };
        let [BoundPat::Ident(name)] = bound.pats.as_slice() else { return false };
        let ExprKind::Ident(set) = &bound.domain.kind else { return false };
        let literal =
            |e: &Expr| matches!(e.kind, ExprKind::Int(_) | ExprKind::Str(_) | ExprKind::Bool(_));
        let literal_set =
            |e: &Expr| matches!(&e.kind, ExprKind::SetLit(xs) if xs.iter().all(literal));
        let lookup = match &test.kind {
            ExprKind::Infix(InfixOp::Eq | InfixOp::Neq, a, b) if literal(b) => a,
            ExprKind::Infix(InfixOp::In, a, b) if literal_set(b) => a,
            _ => return false,
        };
        let ExprKind::FuncApply { base, args } = &lookup.kind else { return false };
        let ExprKind::Ident(map) = &base.kind else { return false };
        let [arg] = args.as_slice() else { return false };
        let Some(Ty::Map(key, _)) = self.env.vars.get(map) else { return false };
        !scope.locals.contains_key(map)
            && !scope.locals.contains_key(set)
            && map != name
            && self.env.atom_types.contains_key(set)
            && self.env.total_maps.contains(map)
            && self.env.set_def_types.get(set) == Some(key.as_ref())
            && matches!(&arg.kind, ExprKind::Ident(n) if n == name)
    }

    // In an action, every choice of one witness per universal binding
    // generates a successor. Count satisfying witnesses per key, keeping
    // equal counts distinct, and stream the product as a range.
    pub(super) fn universal_witnesses(&mut self, guard: &Expr, scope: &Scope) -> Option<String> {
        let (enabled, guard) = match &guard.kind {
            ExprKind::Infix(InfixOp::Implies, p, g) => (Some(p), g.as_ref()),
            _ => (None, guard),
        };
        // Expand only a named universal at the head of this action guard.
        let named = if let ExprKind::Ident(id) = &guard.kind
            && matches!(
                self.defs.get(id.as_str())?.body.kind,
                ExprKind::Quant { kind: QuantKind::Forall, .. }
            ) {
            self.guard_body(guard, scope)
        } else {
            None
        };
        let ExprKind::Quant { kind: QuantKind::Forall, bounds, body } =
            &named.as_ref().unwrap_or(guard).kind
        else {
            return None;
        };
        let [bound] = bounds.as_slice() else { return None };
        let [BoundPat::Ident(name)] = bound.pats.as_slice() else { return None };
        if self.empty_binder(bounds)
            || matches!(&bound.domain.kind, ExprKind::Ident(n) if self.split_vars.contains_key(n))
        {
            return None;
        }
        let (premise, goal) = match &body.kind {
            ExprKind::Infix(InfixOp::Implies, p, g) => (Some(p), g.as_ref()),
            _ => (None, body.as_ref()),
        };
        let mut outer = scope.clone();
        let mut local = scope.clone();
        local.locals.insert(name.clone(), to_snake(name));
        // The independent choice at each key is either the left action
        // or one of the successful witnesses on the right.
        let alternatives = split_disjuncts(goal);
        let (extra, goal) = if let [left, right] = alternatives.as_slice()
            && premise.is_none()
            && self.total_guard_lookup(bounds, left, scope)
            && let ExprKind::Quant { kind: QuantKind::Exists, bounds, body } = &right.kind
            && self.total_guard_lookup(bounds, body, &local)
        {
            (Some(*left), *right)
        } else if named.is_some() {
            return None;
        } else {
            (None, goal)
        };
        let expanded = self.guard_body(goal, &local);
        let ExprKind::Quant { kind: QuantKind::Exists, bounds: domains, body: test } =
            &expanded.as_ref().unwrap_or(goal).kind
        else {
            return None;
        };
        let binder = self.emit_binders_into(bounds, scope, &mut outer);
        let key = outer.locals.get(name)?.clone();
        let ty = outer.local_tys.get(name)?.render();
        // A second existential binds an independent witness. Include all
        // binders in the key so the set cannot merge distinct assignments.
        let (first, domain, mut inner) = self.guard_witness(domains, &outer)?;
        let mut bindings = vec![format!("{first} in {domain}")];
        let mut witnesses = vec![first];
        let mut leaf = (**test).clone();
        loop {
            match &leaf.kind {
                ExprKind::Let { defs, body }
                    if defs.iter().all(|d| d.params.is_empty() && !d.is_recursive) =>
                {
                    let mut expanded = (**body).clone();
                    for d in defs.iter().rev() {
                        expanded = subst_expr(
                            &expanded,
                            &HashMap::from([(d.name.clone(), d.body.clone())]),
                        );
                    }
                    leaf = expanded;
                }
                ExprKind::Quant { kind: QuantKind::Exists, bounds, body } => {
                    let (next, values, nested) = self.guard_witness(bounds, &inner)?;
                    bindings.push(format!("{next} in {values}"));
                    witnesses.push(next);
                    inner = nested;
                    inner.reserved_locals.extend(witnesses.iter().cloned());
                    leaf = (**body).clone();
                }
                _ => break,
            }
        }
        let entries = if witnesses.len() == 1 {
            witnesses.pop()?
        } else {
            format!("({})", witnesses.join(", "))
        };
        let binders = bindings.join(", ");
        let arms = self.guard_paths(&leaf, &inner, 8).unwrap_or_else(|| vec![leaf]);
        let count = arms
            .iter()
            .map(|arm| {
                let predicate = self.emit_guard_value(arm, &inner);
                format!("{{{entries} for {binders} if {predicate}}}.len()")
            })
            .collect::<Vec<_>>()
            .join(" + ");
        let count = if let Some(left) = extra {
            let test = group_condition(self.emit_guard_value(left, &outer));
            format!("(if {test} {{ 1 }} else {{ 0 }}) + ({count})")
        } else {
            count
        };
        let count = if let Some(p) = premise {
            let cond = group_condition(self.emit_expr(p, &outer, Some(&Ty::Bool)));
            format!("if {cond} {{ {count} }} else {{ 1 }}")
        } else {
            count
        };
        let positive = format!("({count}) > 0");
        let valid = self
            .ordered_all(bounds, &outer, &positive)
            .unwrap_or_else(|| format!("all {binder} {{ {positive} }}"));
        let mut helper = format!("_guard_product_{}", self.extra_helpers.len());
        while self.op_names.values().any(|n| n == &helper) {
            helper.push('_');
        }
        let code = format!(
            "fn {helper}(xs: Set<({ty}, Int)>) -> Int {{\n    if xs.is_empty() {{ 1 }} else {{\n        let x = choose i in xs {{ true }};\n        x.1 * {helper}(xs - {{x}})\n    }}\n}}"
        );
        self.extra_helpers.push((helper.clone(), code));
        // Do not recurse over deterministic bindings. With every factor
        // at least two, recursion is bounded by the width of the count.
        let entry = fresh_local_name("guard_entry", &outer);
        let product = format!(
            "{helper}({{{entry} for {entry} in {{({key}, {count}) for {binder}}} if {entry}.1 > 1}})"
        );
        let (valid, product) = if let Some(p) = enabled {
            let cond = group_condition(self.emit_expr(p, scope, Some(&Ty::Bool)));
            (format!("({cond}) ==> ({valid})"), format!("if {cond} {{ {product} }} else {{ 1 }}"))
        } else {
            (valid, product)
        };
        let path = fresh_local_name("guard_path", scope);
        Some(format!("require {valid}; let {path} = one_of(1..=({product}));"))
    }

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
    let (lo, hi) = match &bound.domain.kind {
        ExprKind::Infix(InfixOp::Range, lo, hi) => {
            let (ExprKind::Int(lo), ExprKind::Int(hi)) = (&lo.kind, &hi.kind) else { return None };
            (*lo, *hi)
        }
        // Ascending consecutive literal integers have the same enumeration
        // as an interval. Checking every element avoids filling holes or
        // dropping a demanded expression between the endpoints.
        ExprKind::SetLit(items) => {
            let (first, rest) = items.split_first()?;
            let ExprKind::Int(lo) = first.kind else { return None };
            let mut hi = lo;
            for item in rest {
                let ExprKind::Int(n) = item.kind else { return None };
                if n != hi.checked_add(1)? {
                    return None;
                }
                hi = n;
            }
            (lo, hi)
        }
        _ => return None,
    };
    (lo >= 0 && hi.checked_sub(lo)? >= 2).then_some((name.as_str(), lo, hi))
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
