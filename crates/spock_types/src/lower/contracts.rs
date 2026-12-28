//! Contracts are strict evaluations, never step guards. A precondition runs once
//! when a callable is entered. A postcondition sees the original arguments and
//! exactly one evaluated result, including on each successful action branch.

use super::{Body, Callable, Lowerer, R, with_lets};
use spock_ir::{Builtin, ContractOwner, Expr, ExprKind as K, LocalId, Step, Ty};
use spock_syntax::ast::{ContractClause, ContractKind};

/// The leading lets and the lets immediately inside the result binding also
/// identify the preconditions and postconditions to the symbolic checker.
#[derive(Default)]
pub(super) struct Checks {
    before: Vec<(LocalId, Expr)>,
    result: Option<(LocalId, Ty)>,
    after: Vec<(LocalId, Expr)>,
}

impl Lowerer<'_> {
    /// A call to a contracted helper does not give its caller that contract.
    pub(super) fn declares_contract(&self, name: &str) -> bool {
        let mut found = false;
        let mut check = |e: &Expr| {
            found |= matches!(e.kind, K::Builtin(Builtin::Contract { .. }, _));
        };
        match self.callables.get(name) {
            Some(Callable::Fn { id, .. }) => self.program.fns[id.index()].body.visit(&mut check),
            Some(Callable::Action { id, .. }) => {
                self.program.actions[id.index()].body.visit(&mut check, &mut |_| {});
            }
            _ => (),
        }
        found
    }

    pub(super) fn contracts(
        &mut self,
        body: &mut Body,
        clauses: &[ContractClause],
        owner: ContractOwner,
        ret: Ty,
    ) -> R<Checks> {
        let mut checks = Checks::default();
        if clauses.is_empty() {
            return Ok(checks);
        }
        let bool_ty = self.bool_ty();
        for clause in clauses {
            let post = clause.kind == ContractKind::Ensures;
            body.enter();
            let result = post.then(|| {
                // One result local across all clauses. Only postconditions can
                // see it, even if a parameter or a function is named "result".
                let (id, _) = *checks
                    .result
                    .get_or_insert_with(|| (body.fresh("result", ret, clause.span), ret));
                body.scopes.last_mut().unwrap().push(("result".to_owned(), id));
                id
            });
            let predicate = self.expr(body, &clause.predicate, Some(bool_ty));
            body.leave();
            let mut args = vec![predicate?];
            for id in (0..body.param_count as u32).map(LocalId).chain(result) {
                args.push(self.mk(K::Local(id), body.ty(id), clause.span));
            }
            let test =
                self.mk(K::Builtin(Builtin::Contract { owner, post }, args), bool_ty, clause.span);
            let local = body.fresh("(contract)", bool_ty, clause.span);
            let list = if post { &mut checks.after } else { &mut checks.before };
            list.push((local, test));
        }
        Ok(checks)
    }
}

impl Checks {
    pub(super) fn function(self, value: Expr) -> Expr {
        let value = match self.result {
            Some(result) => postconditions(result, value, self.after),
            None => value,
        };
        with_lets(self.before, value)
    }

    pub(super) fn action(self, mut step: Step) -> Step {
        if let Some(binding @ (local, ty)) = self.result {
            // Avoid recursion on long chains of statements. These bindings
            // are local to each leaf, never shared by two branches at run time.
            let mut todo = vec![&mut step];
            while let Some(node) = todo.pop() {
                match node {
                    Step::Yield(value) | Step::Random { outcome: value, .. } => {
                        let result = Expr { kind: K::Local(local), ty, span: value.span };
                        let original = std::mem::replace(value, result);
                        *value = postconditions(binding, original, self.after.clone());
                    }
                    Step::Let { then, .. } | Step::OneOf { then, .. } | Step::Bind { then, .. } => {
                        todo.push(then)
                    }
                    Step::If { then, otherwise, .. } => {
                        todo.push(then);
                        todo.push(otherwise);
                    }
                    Step::Any(arms) => todo.extend(arms),
                    Step::Match { arms, .. } => todo.extend(arms.iter_mut().map(|(_, arm)| arm)),
                    Step::Stop => {}
                }
            }
        }
        for (local, value) in self.before.into_iter().rev() {
            step = Step::Let { local, value, then: Box::new(step) };
        }
        step
    }
}

fn postconditions((local, ty): (LocalId, Ty), value: Expr, checks: Vec<(LocalId, Expr)>) -> Expr {
    let result = Expr { kind: K::Local(local), ty, span: value.span };
    with_lets(vec![(local, value)], with_lets(checks, result))
}

impl Lowerer<'_> {
    /// Abstract constants range over values satisfying their declared type.
    /// A concrete initializer, however, must establish each predicate itself:
    /// assuming it would let a bad constant exclude every execution.
    pub(super) fn constant_clauses(
        &mut self,
        id: spock_ir::ConstId,
        predicates: Vec<spock_ir::FnId>,
        assumptions: &mut Vec<spock_ir::FnId>,
    ) {
        use super::make::{Frame, Make};
        use spock_ir as ir;
        let bool_ty = self.bool_ty();
        let constant = &mut self.program.consts[id.index()];
        let ty = constant.ty;
        let name = format!("where const {}", constant.name);
        let Some(initializer) = constant.value.take() else {
            for f in predicates {
                let make = Make { bool_ty, at: self.program.fns[f.index()].span };
                let value = make.expr(K::Const(id), ty);
                let body = make.bool(K::Call(f, vec![value]));
                let label = format!("{name} ({})", self.program.fns[f.index()].name);
                assumptions.push(self.add_fn(make, label, 0, Frame::new(make), body));
            }
            return;
        };
        let mut locals = std::mem::take(&mut constant.locals);
        let push = |locals: &mut Vec<_>, name: &str, ty, span| {
            let local = LocalId(locals.len() as u32);
            locals.push(ir::Local { name: name.into(), ty, span });
            local
        };
        let result = push(&mut locals, "result", ty, constant.span);
        let mut checks = Checks { result: Some((result, ty)), ..Checks::default() };
        let f = ir::FnId(self.program.fns.len() as u32);
        let owner = ContractOwner::Function(f);
        for check in predicates {
            let make = Make { bool_ty, at: self.program.fns[check.index()].span };
            let arg = make.expr(K::Local(result), ty);
            let predicate = make.bool(K::Call(check, vec![arg.clone()]));
            let test = make
                .bool(K::Builtin(Builtin::Contract { owner, post: true }, vec![predicate, arg]));
            let local = push(&mut locals, "(contract)", bool_ty, make.at);
            checks.after.push((local, test));
        }
        let span = initializer.span;
        self.program.fns.push(ir::Function {
            name,
            params: 0,
            locals,
            ret: ty,
            body: checks.function(initializer),
            recursive: false,
            span,
        });
        constant.value = Some(Expr { kind: K::Call(f, vec![]), ty, span });
    }
}
