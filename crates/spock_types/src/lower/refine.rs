//! Refinement (RFD0005): `refines = [s via f]` lowered to what the IR has. Whether one of
//! `s`'s actions steps from `x` to `y` is `enabled` of an action that takes the action's
//! step and requires that it reach `y` (`make.rs`). The steps' check is then a step property,
//! and the initial states' and the fairness's are temporal properties. A fairness that a
//! model's property states is the same formula, read through no mapping.

use std::collections::HashSet;

use spock_ir::{self as ir, ActionId, BinOp, ExprKind as K, FnId, LocalId, Temporal, Ty, UnOp};
use spock_syntax::ast;

use super::make::{Frame, Make, Taken};
use super::{Callable, Ctx, Lowerer, R, err};

/// A refinement being lowered, or the model's own behavior, for a fairness its property
/// states.
struct Refined {
    /// `refines consensus::main via State::as_consensus`, or `fairness`.
    name: String,
    /// The function from the model's states to the spec's, or none: the model's states.
    map: Option<FnId>,
    /// The model's state type, and the spec's.
    low: Ty,
    high: Ty,
    /// At the span where `refines` names it: everything made for it.
    make: Make,
}

impl Refined {
    /// `f(state, extra..)`: the spec's state.
    fn mapped(&self, state: ir::Expr, extra: impl IntoIterator<Item = ir::Expr>) -> ir::Expr {
        match self.map {
            Some(map) => {
                let mut args = vec![state];
                args.extend(extra);
                self.make.expr(K::Call(map, args), self.high)
            }
            None => state,
        }
    }
}

struct HiddenVar {
    name: String,
    ty: Ty,
    pre: LocalId,
    post: LocalId,
    domain: ir::Domain,
}

impl<'a> Lowerer<'a> {
    /// Adds `refines = [s via f]`'s checks to the model: a step property for the steps, and
    /// temporal properties for the initial states and each of `s`'s fairness conditions.
    /// With `hiding ...`, lowers directly to a single `exists_var` temporal property (RFD0027).
    pub(super) fn refinement(
        &mut self,
        r: &'a ast::Refinement,
        state: Ty,
        m: &mut ir::Model,
    ) -> R<()> {
        let (spec, unit) = self.find_spec(&r.spec)?;
        let settings = self.spec_settings(spec, unit)?;
        let (init, next, high) =
            self.in_unit(unit, |this| this.behavior(&settings, "spec", &spec.name))?;
        let fairness = self.in_unit(unit, |this| this.behavior_fairness(&settings, high))?;
        if !r.hiding.is_empty() {
            return self.refinement_hiding(r, state, init, next, high, &fairness, m);
        }
        let map = match self.callables.get(&self.qualify(&r.map)).cloned() {
            Some(Callable::Fn { id, params, ret }) if params == [state] && ret == high => id,
            _ => {
                return err(
                    r.map.span,
                    format!(
                        "{} must be fn(self) -> {} to map the model's states to {}'s",
                        r.map.text(),
                        self.show(high),
                        r.spec.text()
                    ),
                );
            }
        };
        let refined = Refined {
            name: format!("refines {} via {}", r.spec.text(), r.map.text()),
            map: Some(map),
            low: state,
            high,
            make: Make { bool_ty: self.bool_ty(), at: self.sp(r.span) },
        };
        let steps = self.refined_steps(&refined, next);
        m.step_properties.push(steps);
        let init = self.refined_init(&refined, init);
        m.properties.push(init);
        for (k, f) in fairness.iter().enumerate() {
            let name = match fairness.len() {
                1 => format!("{}: fairness", refined.name),
                _ => format!("{}: fairness {}", refined.name, k + 1),
            };
            let formula = self.fairness_formula(&refined, f, &[], &[], &[]);
            m.properties.push(ir::Property {
                name,
                locals: f.locals.clone(),
                formula,
                span: refined.make.at,
            });
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn refinement_hiding(
        &mut self,
        r: &'a ast::Refinement,
        state: Ty,
        init: ActionId,
        next: ActionId,
        high: Ty,
        fairness: &[ir::Fairness],
        m: &mut ir::Model,
    ) -> R<()> {
        let mut body = self.body(Ctx::Formula);
        let mut seen_names: HashSet<String> = HashSet::new();
        let mut hidden: Vec<HiddenVar> = Vec::with_capacity(r.hiding.len());
        for binder in &r.hiding {
            let ast::PatternKind::Path(p) = &binder.pattern.kind else {
                return err(binder.pattern.span, "a `hiding` binder must be a name");
            };
            if p.segments.len() != 1 {
                return err(binder.pattern.span, "a `hiding` binder must be a name");
            }
            let name = p.segments[0].text.clone();
            if !seen_names.insert(name.clone()) {
                return err(
                    binder.pattern.span,
                    format!("duplicate hidden variable `{name}` in `hiding`"),
                );
            }
            let (domain, ty) = self.domain(&mut body, &binder.domain)?;
            let pre = body.fresh(&name, ty, p.span);
            let post = body.fresh(&format!("{name}'"), ty, p.span);
            hidden.push(HiddenVar { name, ty, pre, post, domain });
        }
        let mut expected_params = Vec::with_capacity(1 + hidden.len());
        expected_params.push(state);
        expected_params.extend(hidden.iter().map(|h| h.ty));
        let map = match self.callables.get(&self.qualify(&r.map)).cloned() {
            Some(Callable::Fn { id, params, ret }) if params == expected_params && ret == high => {
                id
            }
            _ => {
                let extra: Vec<String> =
                    hidden.iter().map(|h| format!("{}: {}", h.name, self.show(h.ty))).collect();
                return err(
                    r.map.span,
                    format!(
                        "{} must be fn(self, {}) -> {} to map the model's states and hidden variables to {}'s",
                        r.map.text(),
                        extra.join(", "),
                        self.show(high),
                        r.spec.text()
                    ),
                );
            }
        };
        let hidden_desc = match hidden.as_slice() {
            [one] => one.name.clone(),
            many => {
                format!("({})", many.iter().map(|h| h.name.as_str()).collect::<Vec<_>>().join(", "))
            }
        };
        let make = Make { bool_ty: self.bool_ty(), at: self.sp(r.span) };
        let refined = Refined {
            name: format!("refines {} via {} hiding {hidden_desc}", r.spec.text(), r.map.text()),
            map: Some(map),
            low: state,
            high,
            make,
        };

        let pre_args: Vec<ir::Expr> =
            hidden.iter().map(|h| make.expr(K::Local(h.pre), h.ty)).collect();
        let post_args: Vec<ir::Expr> =
            hidden.iter().map(|h| make.expr(K::Local(h.post), h.ty)).collect();
        let hidden_tys: Vec<(String, Ty)> = hidden.iter().map(|h| (h.name.clone(), h.ty)).collect();

        // Initial-state predicate: `fn(self, h1, .., hk) -> Bool`
        let init_pred = {
            let init_act = self.spec_action(&refined, init);
            let to = self.action_to(make, &init_act, None);
            let mut frame = Frame::new(make);
            let x = frame.add("self", state);
            let h_params: Vec<LocalId> = hidden.iter().map(|h| frame.add(&h.name, h.ty)).collect();
            let mapped = refined.mapped(frame.get(x), h_params.iter().map(|&id| frame.get(id)));
            let pred_body = make.bool(K::Enabled(to, vec![mapped]));
            self.add_fn(
                make,
                format!("{} (initial states)", refined.name),
                1 + hidden.len() as u32,
                frame,
                pred_body,
            )
        };
        let init_formula = Temporal::State(init_pred, pre_args.clone());

        // Step predicate: `fn(self, next, h1, .., hk, h1', .., hk') -> Bool`
        let step_pred = {
            let next_act = self.spec_action(&refined, next);
            let to = self.action_to(make, &next_act, None);
            let mut frame = Frame::new(make);
            let (x, y) = (frame.add("self", state), frame.add("next", state));
            let h_pre: Vec<LocalId> = hidden.iter().map(|h| frame.add(&h.name, h.ty)).collect();
            let h_post: Vec<LocalId> =
                hidden.iter().map(|h| frame.add(&format!("{}'", h.name), h.ty)).collect();
            let (fx, fy) = (frame.add("mapped", high), frame.add("mapped_next", high));
            let unchanged = make.binary(BinOp::Eq, frame.get(fx), frame.get(fy));
            let steps = make.bool(K::Enabled(to, vec![frame.get(fx), frame.get(fy)]));
            let pred_body = make.binary(BinOp::Or, unchanged, steps);
            let mapped_y = refined.mapped(frame.get(y), h_post.iter().map(|&id| frame.get(id)));
            let mapped_x = refined.mapped(frame.get(x), h_pre.iter().map(|&id| frame.get(id)));
            let pred_body = make.let_in(fy, mapped_y, pred_body);
            let pred_body = make.let_in(fx, mapped_x, pred_body);
            self.add_fn(
                make,
                format!("{} (steps)", refined.name),
                2 + 2 * hidden.len() as u32,
                frame,
                pred_body,
            )
        };
        let mut step_args = pre_args.clone();
        step_args.extend(post_args.iter().cloned());
        let step_formula = Temporal::Always(Box::new(Temporal::Step(step_pred, step_args)));

        let mut conjuncts = vec![init_formula, step_formula];
        for f in fairness {
            let base = body.locals.len() as u32;
            body.locals.extend(f.locals.iter().cloned());
            let shifted = shift_fairness_locals(f, base);
            let fair_formula =
                self.fairness_formula(&refined, &shifted, &hidden_tys, &pre_args, &post_args);
            conjuncts.push(fair_formula);
        }

        let inner = Temporal::And(conjuncts);
        let formula = hidden.into_iter().rev().fold(inner, |inner, h| Temporal::ExistsVar {
            pre: h.pre,
            post: h.post,
            domain: h.domain,
            body: Box::new(inner),
        });
        m.properties.push(ir::Property {
            name: refined.name,
            locals: body.locals,
            formula,
            span: make.at,
        });
        Ok(())
    }

    /// The spec's action, with its parameters: the spec's actions are defined by now.
    fn spec_action(&self, r: &Refined, action: ActionId) -> Taken {
        let a = &self.program.actions[action.index()];
        let params = a.locals[..a.params as usize].iter().map(|l| l.ty).collect();
        Taken { action, params, state: r.high }
    }

    /// `f(self) == f(next) || enabled(next_to(f(self), f(next)))`: each step leaves the
    /// mapped state unchanged or is a step of the spec's next-state relation.
    fn refined_steps(&mut self, r: &Refined, next: ActionId) -> FnId {
        let next = self.spec_action(r, next);
        let to = self.action_to(r.make, &next, None);
        let mut frame = Frame::new(r.make);
        let (x, y) = (frame.add("self", r.low), frame.add("next", r.low));
        let (fx, fy) = (frame.add("mapped", r.high), frame.add("mapped_next", r.high));
        let unchanged = r.make.binary(BinOp::Eq, frame.get(fx), frame.get(fy));
        let steps = r.make.bool(K::Enabled(to, vec![frame.get(fx), frame.get(fy)]));
        let body = r.make.binary(BinOp::Or, unchanged, steps);
        let body = r.make.let_in(fy, r.mapped(frame.get(y), []), body);
        let body = r.make.let_in(fx, r.mapped(frame.get(x), []), body);
        self.add_fn(r.make, r.name.clone(), 2, frame, body)
    }

    /// `enabled(init_to(f(self)))`, a state predicate, which holds of a behavior when it holds
    /// of its first state: each initial state maps to an initial state of the spec.
    fn refined_init(&mut self, r: &Refined, init: ActionId) -> ir::Property {
        let init = self.spec_action(r, init);
        let to = self.action_to(r.make, &init, None);
        let mut frame = Frame::new(r.make);
        let x = frame.add("self", r.low);
        let body = r.make.bool(K::Enabled(to, vec![r.mapped(frame.get(x), [])]));
        let check = self.add_fn(r.make, format!("{} (initial states)", r.name), 1, frame, body);
        ir::Property {
            name: format!("{}: initial states", r.name),
            locals: Vec::new(),
            formula: Temporal::State(check, Vec::new()),
            span: r.make.at,
        }
    }

    /// A fairness written in a model's property, as TLA+ allows `WF_vars(A)` there: each
    /// condition is what a refinement's is, of the model's own behavior.
    pub(super) fn fairness_property(
        &mut self,
        fairness: &[ir::Fairness],
        state: Ty,
        at: ir::Span,
    ) -> Temporal {
        let itself = Refined {
            name: "fairness".to_owned(),
            map: None,
            low: state,
            high: state,
            make: Make { bool_ty: self.bool_ty(), at },
        };
        let mut formulas: Vec<Temporal> =
            fairness.iter().map(|f| self.fairness_formula(&itself, f, &[], &[], &[])).collect();
        match formulas.len() {
            1 => formulas.remove(0),
            _ => Temporal::And(formulas),
        }
    }

    /// One of the spec's fairness conditions, of the mapped behavior. `weakly_fair(a)` is
    /// `always(eventually(!enabled <a>)) || always(eventually(<a>))` and `strongly_fair(a)` is
    /// `eventually(always(!enabled <a>)) || always(eventually(<a>))`, where `<a>` is a step of
    /// `a` that changes what the fairness says it must change, read through the mapping.
    fn fairness_formula(
        &mut self,
        r: &Refined,
        f: &ir::Fairness,
        hidden_tys: &[(String, Ty)],
        pre_args: &[ir::Expr],
        post_args: &[ir::Expr],
    ) -> Temporal {
        let taken = self.spec_action(r, f.action);
        let action_name = self.program.actions[f.action.index()].name.clone();
        // The action's parameters after `self`, which the fairness's arguments give.
        let params = taken.params[1..].to_vec();
        let moves = self.action_moves(r.make, &taken, f.changes);
        // Strong fairness has an independent recurring-action obligation whose projection is
        // evaluated on every edge before the action (TLC Liveness/LNAction); weak fairness runs
        // the action first so disabled edges short-circuit past a partial view.
        let to = self.action_to(r.make, &taken, (!f.strong).then_some(f.changes));
        let kind = if f.strong { "strongly_fair" } else { "weakly_fair" };
        // `!enabled <a>`, of a state, the arguments, and any hidden pre-state vars.
        let disabled = {
            let mut frame = Frame::new(r.make);
            let x = frame.add("self", r.low);
            let args: Vec<LocalId> = params.iter().map(|ty| frame.add("arg", *ty)).collect();
            let h_pre: Vec<LocalId> =
                hidden_tys.iter().map(|(name, ty)| frame.add(name, *ty)).collect();
            let fx = frame.add("mapped", r.high);
            let mut call = vec![frame.get(fx)];
            call.extend(args.iter().map(|a| frame.get(*a)));
            let enabled = r.make.bool(K::Enabled(moves, call));
            let body = r.make.let_in(
                fx,
                r.mapped(frame.get(x), h_pre.iter().map(|&id| frame.get(id))),
                r.make.bool(K::Unary(UnOp::Not, Box::new(enabled))),
            );
            let name = format!("{} ({kind} {action_name}, disabled)", r.name);
            self.add_fn(r.make, name, 1 + (params.len() + hidden_tys.len()) as u32, frame, body)
        };
        // `<a>`, of a step, the arguments, and any hidden pre/post vars.
        let taken = {
            let mut frame = Frame::new(r.make);
            let (x, y) = (frame.add("self", r.low), frame.add("next", r.low));
            let args: Vec<LocalId> = params.iter().map(|ty| frame.add("arg", *ty)).collect();
            let h_pre: Vec<LocalId> =
                hidden_tys.iter().map(|(name, ty)| frame.add(name, *ty)).collect();
            let h_post: Vec<LocalId> =
                hidden_tys.iter().map(|(name, ty)| frame.add(&format!("{name}'"), *ty)).collect();
            let (fx, fy) = (frame.add("mapped", r.high), frame.add("mapped_next", r.high));
            let mut call = vec![frame.get(fx)];
            call.extend(args.iter().map(|a| frame.get(*a)));
            call.push(frame.get(fy));
            let enabled = r.make.bool(K::Enabled(to, call));
            let body = if f.strong {
                let changed = self.changed(r.make, &frame, fx, fy, f.changes);
                r.make.binary(BinOp::And, changed, enabled)
            } else {
                enabled
            };
            let body = r.make.let_in(
                fy,
                r.mapped(frame.get(y), h_post.iter().map(|&id| frame.get(id))),
                body,
            );
            let body = r.make.let_in(
                fx,
                r.mapped(frame.get(x), h_pre.iter().map(|&id| frame.get(id))),
                body,
            );
            let name = format!("{} ({kind} {action_name}, taken)", r.name);
            self.add_fn(r.make, name, 2 + (params.len() + 2 * hidden_tys.len()) as u32, frame, body)
        };
        let always = |t: Temporal| Temporal::Always(Box::new(t));
        let eventually = |t: Temporal| Temporal::Eventually(Box::new(t));
        let mut disabled_args = f.args.clone();
        disabled_args.extend(pre_args.iter().cloned());
        let mut taken_args = f.args.clone();
        taken_args.extend(pre_args.iter().cloned());
        taken_args.extend(post_args.iter().cloned());
        let disabled = Temporal::State(disabled, disabled_args);
        let taken = always(eventually(Temporal::Step(taken, taken_args)));
        let disabled =
            if f.strong { eventually(always(disabled)) } else { always(eventually(disabled)) };
        f.binders
            .iter()
            .rev()
            .fold(Temporal::Or(vec![disabled, taken]), |inner, (local, domain)| {
                Temporal::All(*local, domain.clone(), Box::new(inner))
            })
    }
}

fn shift_fairness_locals(f: &ir::Fairness, base: u32) -> ir::Fairness {
    if base == 0 {
        return f.clone();
    }
    let binders = f
        .binders
        .iter()
        .map(|(lid, dom)| {
            let mut d = dom.clone();
            shift_domain_locals(&mut d, base);
            (LocalId(lid.0 + base), d)
        })
        .collect();
    let args = f
        .args
        .iter()
        .map(|e| {
            let mut e = e.clone();
            shift_expr_locals(&mut e, base);
            e
        })
        .collect();
    ir::Fairness {
        strong: f.strong,
        locals: f.locals.clone(),
        binders,
        action: f.action,
        args,
        changes: f.changes,
        span: f.span,
    }
}

fn shift_domain_locals(d: &mut ir::Domain, base: u32) {
    if let ir::Domain::Set(e) | ir::Domain::Seq(e) = d {
        shift_expr_locals(e, base);
    }
}

fn shift_pattern_locals(p: &mut ir::Pattern, base: u32) {
    match p {
        ir::Pattern::Bind(id) => id.0 += base,
        ir::Pattern::Ctor(_, _, ps)
        | ir::Pattern::Struct(_, ps)
        | ir::Pattern::Tuple(ps)
        | ir::Pattern::Or(ps) => ps.iter_mut().for_each(|p| shift_pattern_locals(p, base)),
        ir::Pattern::Wild
        | ir::Pattern::Bool(_)
        | ir::Pattern::Int(_)
        | ir::Pattern::BitVec(_)
        | ir::Pattern::Float(_)
        | ir::Pattern::Rational(_)
        | ir::Pattern::Char(_)
        | ir::Pattern::Str(_)
        | ir::Pattern::Atom(..) => {}
    }
}

fn shift_expr_locals(e: &mut ir::Expr, base: u32) {
    match &mut e.kind {
        K::Local(id) => id.0 += base,
        K::Bool(_)
        | K::Int(_)
        | K::BitVec(_)
        | K::Float(_)
        | K::Rational(_)
        | K::Char(_)
        | K::Str(_)
        | K::Const(_)
        | K::Atom(..) => {}
        K::Tuple(xs) | K::Set(xs) | K::Seq(xs) | K::Struct(_, xs) | K::Ctor(_, _, xs) => {
            xs.iter_mut().for_each(|x| shift_expr_locals(x, base));
        }
        K::Map(pairs) => pairs.iter_mut().for_each(|(k, v)| {
            shift_expr_locals(k, base);
            shift_expr_locals(v, base);
        }),
        K::Field(x, _) | K::Component(x, _) | K::Unary(_, x) => shift_expr_locals(x, base),
        K::Index(a, b) | K::Binary(_, a, b) => {
            shift_expr_locals(a, base);
            shift_expr_locals(b, base);
        }
        K::Update { base: b, updates } => {
            shift_expr_locals(b, base);
            for (path, value) in updates {
                for step in path {
                    if let ir::PathStep::Index(idx) = step {
                        shift_expr_locals(idx, base);
                    }
                }
                shift_expr_locals(value, base);
            }
        }
        K::If { cond, then, otherwise } => {
            shift_expr_locals(cond, base);
            shift_expr_locals(then, base);
            shift_expr_locals(otherwise, base);
        }
        K::Match { scrutinee, arms } => {
            shift_expr_locals(scrutinee, base);
            for (pat, body) in arms {
                shift_pattern_locals(pat, base);
                shift_expr_locals(body, base);
            }
        }
        K::Let { local, value, body } => {
            local.0 += base;
            shift_expr_locals(value, base);
            shift_expr_locals(body, base);
        }
        K::Call(_, xs) | K::Builtin(_, xs) | K::Enabled(_, xs) => {
            xs.iter_mut().for_each(|x| shift_expr_locals(x, base));
        }
        K::Quant { binders, body, .. } => {
            for (lid, dom) in binders {
                lid.0 += base;
                shift_domain_locals(dom, base);
            }
            shift_expr_locals(body, base);
        }
        K::Choose { local, domain, body } | K::MapOf { local, domain, value: body } => {
            local.0 += base;
            shift_domain_locals(domain, base);
            shift_expr_locals(body, base);
        }
        K::SetOf { binders, filter, value } | K::SeqOf { binders, filter, value } => {
            for (lid, dom) in binders {
                lid.0 += base;
                shift_domain_locals(dom, base);
            }
            if let Some(f) = filter {
                shift_expr_locals(f, base);
            }
            shift_expr_locals(value, base);
        }
        K::SumOf { binders, value } => {
            for (lid, dom) in binders {
                lid.0 += base;
                shift_domain_locals(dom, base);
            }
            shift_expr_locals(value, base);
        }
    }
}
