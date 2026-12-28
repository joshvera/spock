//! Explicit ENABLED evaluates a relation with its own partial successor.
//! Compile its searches to nested existential tests. Each alternative must
//! satisfy the *rest* of the action with the same bindings before it wins.

use super::*;

impl Emitter<'_> {
    pub(super) fn explicit_enabled(&mut self, action: &Expr, scope: &Scope) -> String {
        let mut inner = scope.clone();
        inner.primed_locals.clear();
        inner.in_step_prop = false;
        let mut search = Search { emitter: self, remaining: 4096 };
        match search.visit(vec![action], &inner, 0) {
            Ok(test) => format!("({test})"),
            Err(reason) => search.emitter.unresolved_expr(format!("ENABLED: {reason}")),
        }
    }
}

struct Search<'e, 'a> {
    emitter: &'e mut Emitter<'a>,
    // Avoid exponential output from nested choices and recursive action calls.
    remaining: usize,
}

impl Search<'_, '_> {
    fn check_reads(&self, expr: &Expr, scope: &Scope) -> Result<(), String> {
        let mut reads = HashSet::new();
        primed_refs(expr, &mut reads);
        for name in reads {
            if self.emitter.var_set.contains(name.as_str())
                && !scope.primed_locals.contains_key(&name)
            {
                return Err(format!("read of {name}' before assignment"));
            }
        }
        Ok(())
    }

    fn predicate(&mut self, expr: &Expr, scope: &Scope) -> Result<String, String> {
        if !matches!(expr.kind, ExprKind::Prefix(PrefixOp::Enabled, _)) {
            self.check_reads(expr, scope)?;
        }
        Ok(self.emitter.emit_expr(expr, scope, Some(&Ty::Bool)))
    }

    fn visit(
        &mut self,
        mut todo: Vec<&Expr>,
        scope: &Scope,
        depth: usize,
    ) -> Result<String, String> {
        let Some(expr) = todo.pop() else { return Ok("true".into()) };
        if self.remaining == 0 || depth >= 96 {
            return Err("action too large or recursive to expand".into());
        }
        self.remaining -= 1;
        let depth = depth + 1;
        match &expr.kind {
            ExprKind::ConjList(_) | ExprKind::Infix(InfixOp::And, _, _) => {
                todo.extend(split_conjuncts(expr).into_iter().rev());
                return self.visit(todo, scope, depth);
            }
            ExprKind::DisjList(_) | ExprKind::Infix(InfixOp::Or, _, _) => {
                let mut branches = Vec::new();
                for alt in split_disjuncts(expr) {
                    let mut next = todo.clone();
                    next.push(alt);
                    branches.push(self.visit(next, scope, depth)?);
                }
                return Ok(format!("({})", branches.join(" || ")));
            }
            ExprKind::Quant { kind: QuantKind::Exists, bounds, body } => {
                for b in bounds {
                    self.check_reads(&b.domain, scope)?;
                }
                let mut inner = scope.clone();
                let bindings = self.emitter.emit_binders_into(bounds, scope, &mut inner);
                todo.push(body);
                let test = self.visit(todo, &inner, depth)?;
                return Ok(format!("(exists {bindings} {{ {test} }})"));
            }
            ExprKind::UnboundedQuant { .. } | ExprKind::TemporalQuant { .. } => {
                return Err("cannot enumerate an unbounded or temporal quantifier".into());
            }
            ExprKind::Let { defs, body } => {
                let mut bindings = HashMap::new();
                for d in defs {
                    if !d.params.is_empty() {
                        return Err(format!("cannot expand local operator {}", d.name));
                    }
                    let rhs = subst_expr(&d.body, &bindings);
                    bindings.insert(d.name.clone(), rhs);
                }
                let inner = subst_expr(body, &bindings);
                return self.visit_with(todo, &inner, scope, depth);
            }
            ExprKind::If { cond, then_br, else_br } => {
                let test = self.predicate(cond, scope)?;
                let yes = self.visit_with(todo.clone(), then_br, scope, depth)?;
                let no = self.visit_with(todo, else_br, scope, depth)?;
                return Ok(format!("(if {test} {{ {yes} }} else {{ {no} }})"));
            }
            ExprKind::Infix(InfixOp::Implies, cond, body) => {
                let test = self.predicate(cond, scope)?;
                let yes = self.visit_with(todo.clone(), body, scope, depth)?;
                let no = self.visit(todo, scope, depth)?;
                return Ok(format!("(if {test} {{ {yes} }} else {{ {no} }})"));
            }
            ExprKind::Case { arms, other } => {
                let mut branches = String::new();
                for (guard, body) in arms {
                    let test = self.predicate(guard, scope)?;
                    let found = self.visit_with(todo.clone(), body, scope, depth)?;
                    branches.push_str(&format!("if {test} {{ {found} }} else "));
                }
                let last = match other {
                    Some(o) => self.visit_with(todo, o, scope, depth)?,
                    None => "choose _case_none: Bool { false }".to_owned(),
                };
                return Ok(format!("({branches}{{ {last} }})"));
            }
            ExprKind::Prefix(PrefixOp::Unchanged, vars) => {
                let view = self.emitter.view_expr(vars, scope);
                let mut stack = vec![view];
                let mut bindings = Vec::new();
                while let Some(part) = stack.pop() {
                    if let ExprKind::TupleLit(items) = &part.kind {
                        stack.extend(items.iter().rev());
                    } else {
                        let prime = Expr::new(
                            ExprKind::Postfix(PostfixOp::Prime, Box::new(part.clone())),
                            part.span,
                        );
                        bindings.push(Expr::new(
                            ExprKind::Infix(InfixOp::Eq, Box::new(prime), Box::new(part.clone())),
                            part.span,
                        ));
                    }
                }
                let sequence = Expr::new(ExprKind::ConjList(bindings), expr.span);
                return self.visit_with(todo, &sequence, scope, depth);
            }
            ExprKind::Stutter { action, vars, no_stutter } => {
                let view = self.emitter.view_expr(vars, scope);
                let test = if *no_stutter {
                    let target = prime_state_vars(view, &self.emitter.var_set);
                    ExprKind::Infix(InfixOp::Neq, Box::new(target), Box::new(view.clone()))
                } else {
                    ExprKind::Prefix(PrefixOp::Unchanged, vars.clone())
                };
                let op = if *no_stutter { InfixOp::And } else { InfixOp::Or };
                let relation = Expr::new(
                    ExprKind::Infix(op, action.clone(), Box::new(Expr::new(test, expr.span))),
                    expr.span,
                );
                return self.visit_with(todo, &relation, scope, depth);
            }
            ExprKind::Infix(op @ (InfixOp::Eq | InfixOp::In), lhs, rhs)
                if let ExprKind::Postfix(PostfixOp::Prime, inner) = &lhs.kind
                    && let ExprKind::Ident(name) = &inner.kind
                    && self.emitter.var_set.contains(name.as_str())
                    && !scope.primed_locals.contains_key(name) =>
            {
                self.check_reads(rhs, scope)?;
                let mut inner = scope.clone();
                let local = fresh_local_name(&format!("_witness_{}", self.remaining), scope);
                inner.primed_locals.insert(name.clone(), local.clone());
                let rest = self.visit(todo, &inner, depth)?;
                if *op == InfixOp::In {
                    if matches!(&rhs.kind,ExprKind::SetLit(xs) if xs.is_empty()) {
                        return Ok("false".to_owned());
                    }
                    let set = self.emitter.emit_set_value(rhs, scope);
                    return Ok(format!("(exists {local} in {set} {{ {rest} }})"));
                }
                // Even when no later guard refers to the assignment, evaluating
                // its RHS may fail. Keep its strict let binding in this branch.
                let val = self.emitter.emit_expr(rhs, scope, None);
                return Ok(format!("{{ let {local} = {val}; {rest} }}"));
            }
            _ => {}
        }

        let call = match &expr.kind {
            ExprKind::Ident(n) => Some((n, &[][..])),
            ExprKind::Apply { callee, args } if let ExprKind::Ident(n) = &callee.kind => {
                Some((n, args.as_slice()))
            }
            _ => None,
        };
        if let Some((name, args)) = call
            && !scope.locals.contains_key(name)
            && let Some(&def) = self.emitter.defs.get(name.as_str())
            && def.params.len() == args.len()
            && self.emitter.is_step_pred_expr(expr)
        {
            let bindings =
                def.params.iter().zip(args).map(|(p, a)| (p.name.clone(), a.clone())).collect();
            let body = subst_expr(&def.body, &bindings);
            return self.visit_with(todo, &body, scope, depth);
        }

        let guard = self.predicate(expr, scope)?;
        let rest = self.visit(todo, scope, depth)?;
        Ok(format!("(({guard}) && ({rest}))"))
    }

    fn visit_with<'b>(
        &mut self,
        mut todo: Vec<&'b Expr>,
        expr: &'b Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<String, String> {
        todo.push(expr);
        self.visit(todo, scope, depth)
    }
}
