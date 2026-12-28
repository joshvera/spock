//! Prefix-pruned sequence filter rewrite (IR-to-IR).
//!
//! Recognizes filters of the form:
//!
//! ```text
//! { ss for ss in G if all i in 1..=ss.len(), j in 1..=ss.len() { i < j ==> P(ss[i - 1], ss[j - 1]) } }
//! ```
//!
//! (also accepting 0-based `0..ss.len()` with `ss[i], ss[j]`, and resolving non-recursive helper
//! calls in `G` and the filter), where `G` is `_seqs_upto(S, K)` or
//! `{ s for s in _seqs_upto(S, K) if s.len() >= L }`, and `P` is one of `<=, <, >=, >, ==, !=`
//! on integers.
//!
//! Rewrites the expression to call a generated recursive `$prefix_upto` function that prunes
//! invalid extensions at each length step using `all y in s.elements() { P(y, x) }` (assuming no
//! transitivity, so `!=` is exact), applying `len() >= L` only at the end.
//!
//! Exactness invariants:
//! - Only rewrites when `S`, `K`, and `L` (if present) are closed, infallible constants known
//!   before the search, and `sum_{m=0..=K} |S|^m <= MAX_ELEMENTS` (computed with saturation),
//!   preserving runtime limit errors above `MAX_ELEMENTS`.
//! - Declines anything not prefix-closed or potentially fallible (non-integer comparisons,
//!   `exists`, predicates on `len()`, other index forms, state reads, outer locals).
//! - Existing `FnId`s and spans are preserved; helper functions are only appended to `Program::fns`.

use std::collections::{BTreeSet, HashMap};

use spock_ir::{
    BinOp, Builtin, Domain, Expr, ExprKind, FnId, Function, Local, LocalId, PathStep, Program,
    Span, Step, Temporal, Ty, Type, UnOp,
};

use crate::rt::MAX_ELEMENTS;

/// Rewrites eligible prefix-closed sequence filters in `program`.
///
/// Returns `Some(rewritten)` if at least one filter was rewritten, or `None` if `program` is
/// unchanged.
pub fn rewrite(program: &Program) -> Option<Program> {
    let mut pass = Pass {
        orig: program,
        helpers: HashMap::new(),
        new_fns: Vec::new(),
        extra_tys: Vec::new(),
        changed: false,
    };

    let mut out = program.clone();

    for c in &mut out.consts {
        if let Some(val) = &mut c.value {
            pass.rewrite_expr(val);
        }
    }
    for f in &mut out.fns {
        pass.rewrite_expr(&mut f.body);
    }
    for a in &mut out.actions {
        pass.rewrite_step(&mut a.body);
    }
    for prop in &mut out.model.properties {
        pass.rewrite_temporal(&mut prop.formula);
    }
    for fair in &mut out.model.fairness {
        for (_, dom) in &mut fair.binders {
            if let Domain::Set(s) = dom {
                pass.rewrite_expr(s);
            }
        }
        for arg in &mut fair.args {
            pass.rewrite_expr(arg);
        }
    }

    if !pass.changed {
        return None;
    }

    out.tys.extend(pass.extra_tys);
    out.fns.extend(pass.new_fns);
    Some(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IndexBase {
    OneBased,
    ZeroBased,
}

struct MatchedGen {
    s_expr: Expr,
    k_expr: Expr,
    min_len: Option<i64>,
}

struct Pass<'p> {
    orig: &'p Program,
    helpers: HashMap<(Ty, BinOp), FnId>,
    new_fns: Vec<Function>,
    extra_tys: Vec<Type>,
    changed: bool,
}

impl<'p> Pass<'p> {
    fn intern_ty(&mut self, ty: Type) -> Ty {
        if let Some(i) = self.orig.tys.iter().position(|t| *t == ty) {
            return Ty(i as u32);
        }
        if let Some(i) = self.extra_tys.iter().position(|t| *t == ty) {
            return Ty((self.orig.tys.len() + i) as u32);
        }
        let id = Ty((self.orig.tys.len() + self.extra_tys.len()) as u32);
        self.extra_tys.push(ty);
        id
    }

    fn helper_fn(
        &mut self,
        elem_ty: Ty,
        seq_ty: Ty,
        set_elem_ty: Ty,
        set_seq_ty: Ty,
        op: BinOp,
    ) -> FnId {
        if let Some(&id) = self.helpers.get(&(elem_ty, op)) {
            return id;
        }
        let int_ty = self.intern_ty(Type::Int);
        let bool_ty = self.intern_ty(Type::Bool);
        let id = FnId((self.orig.fns.len() + self.new_fns.len()) as u32);
        let span = Span::default();

        // fn $prefix_upto_N(elems: Set<T>, k: Int) -> Set<Seq<T>> {
        //     if k <= 0 {
        //         {[]}
        //     } else {
        //         let prev = $prefix_upto_N(elems, k - 1);
        //         prev | {s.push(x) for s in prev, x in elems if all y in s.elements() { P(y, x) }}
        //     }
        // }
        let l_elems = LocalId(0);
        let l_k = LocalId(1);
        let l_prev = LocalId(2);
        let l_s = LocalId(3);
        let l_x = LocalId(4);
        let l_y = LocalId(5);

        let locals = vec![
            Local { name: "elems".into(), ty: set_elem_ty, span },
            Local { name: "k".into(), ty: int_ty, span },
            Local { name: "prev".into(), ty: set_seq_ty, span },
            Local { name: "s".into(), ty: seq_ty, span },
            Local { name: "x".into(), ty: elem_ty, span },
            Local { name: "y".into(), ty: elem_ty, span },
        ];

        let mk = |kind: ExprKind, ty: Ty| Expr { kind, ty, span };

        let cond = mk(
            ExprKind::Binary(
                BinOp::Le,
                Box::new(mk(ExprKind::Local(l_k), int_ty)),
                Box::new(mk(ExprKind::Int(0), int_ty)),
            ),
            bool_ty,
        );
        let then_branch = mk(ExprKind::Set(vec![mk(ExprKind::Seq(vec![]), seq_ty)]), set_seq_ty);

        let k_minus_1 = mk(
            ExprKind::Binary(
                BinOp::Sub,
                Box::new(mk(ExprKind::Local(l_k), int_ty)),
                Box::new(mk(ExprKind::Int(1), int_ty)),
            ),
            int_ty,
        );
        let rec_call = mk(
            ExprKind::Call(id, vec![mk(ExprKind::Local(l_elems), set_elem_ty), k_minus_1]),
            set_seq_ty,
        );

        let s_elements = mk(
            ExprKind::Builtin(Builtin::Elements, vec![mk(ExprKind::Local(l_s), seq_ty)]),
            set_elem_ty,
        );
        let cmp_yx = mk(
            ExprKind::Binary(
                op,
                Box::new(mk(ExprKind::Local(l_y), elem_ty)),
                Box::new(mk(ExprKind::Local(l_x), elem_ty)),
            ),
            bool_ty,
        );
        let guard = mk(
            ExprKind::Quant {
                exists: false,
                binders: vec![(l_y, Domain::Set(s_elements))],
                body: Box::new(cmp_yx),
            },
            bool_ty,
        );
        let pushed = mk(
            ExprKind::Builtin(
                Builtin::Push,
                vec![mk(ExprKind::Local(l_s), seq_ty), mk(ExprKind::Local(l_x), elem_ty)],
            ),
            seq_ty,
        );
        let ext = mk(
            ExprKind::SetOf {
                binders: vec![
                    (l_s, Domain::Set(mk(ExprKind::Local(l_prev), set_seq_ty))),
                    (l_x, Domain::Set(mk(ExprKind::Local(l_elems), set_elem_ty))),
                ],
                filter: Some(Box::new(guard)),
                value: Box::new(pushed),
            },
            set_seq_ty,
        );
        let union = mk(
            ExprKind::Binary(
                BinOp::Union,
                Box::new(mk(ExprKind::Local(l_prev), set_seq_ty)),
                Box::new(ext),
            ),
            set_seq_ty,
        );
        let otherwise_branch = mk(
            ExprKind::Let { local: l_prev, value: Box::new(rec_call), body: Box::new(union) },
            set_seq_ty,
        );
        let body = mk(
            ExprKind::If {
                cond: Box::new(cond),
                then: Box::new(then_branch),
                otherwise: Box::new(otherwise_branch),
            },
            set_seq_ty,
        );

        let func = Function {
            name: format!("$prefix_upto_{}", self.new_fns.len()),
            params: 2,
            locals,
            ret: set_seq_ty,
            body,
            recursive: true,
            span,
        };
        self.new_fns.push(func);
        self.helpers.insert((elem_ty, op), id);
        id
    }

    fn try_rewrite_setof(&mut self, expr: &mut Expr) -> bool {
        let ExprKind::SetOf { binders, filter: Some(filter), value } = &expr.kind else {
            return false;
        };
        if binders.len() != 1 {
            return false;
        }
        let (ss, Domain::Set(gen_expr)) = &binders[0] else {
            return false;
        };
        if !matches!(value.kind, ExprKind::Local(v) if v == *ss) {
            return false;
        }

        let seq_ty = value.ty;
        let Type::Seq(elem_ty) = self.orig.ty(seq_ty) else {
            return false;
        };
        let elem_ty = *elem_ty;
        if !is_int_ty(self.orig, elem_ty) {
            return false;
        }
        if !matches!(self.orig.ty(expr.ty), Type::Set(t) if *t == seq_ty) {
            return false;
        }

        let Some(prefix_op) = match_pairwise_filter(self.orig, filter, *ss, 0) else {
            return false;
        };
        let mut subst_budget = MAX_SUBST_NODES;
        let Some(matched_gen) = match_seq_generator(self.orig, gen_expr, 0, &mut subst_budget)
        else {
            return false;
        };

        let set_elem_ty = matched_gen.s_expr.ty;
        if !matches!(self.orig.ty(set_elem_ty), Type::Set(t) if *t == elem_ty) {
            return false;
        }

        // Reject any remaining locals so `s_expr` and `k_expr` are safe to splice into the
        // outer scope and have no dependency on outer locals or state.
        if contains_any_local(&matched_gen.s_expr) || contains_any_local(&matched_gen.k_expr) {
            return false;
        }

        // Require `S` and `K` known and infallible before the search, and within MAX_ELEMENTS.
        let Some(s_len) = eval_int_set_len(self.orig, &matched_gen.s_expr) else {
            return false;
        };
        let Some(k_val) = eval_const_int(self.orig, &matched_gen.k_expr) else {
            return false;
        };
        if !within_max_elements(s_len, k_val) {
            return false;
        }

        let set_seq_ty = expr.ty;
        let span = expr.span;
        let ss = *ss;
        let helper = self.helper_fn(elem_ty, seq_ty, set_elem_ty, set_seq_ty, prefix_op);
        let call = Expr {
            kind: ExprKind::Call(helper, vec![matched_gen.s_expr, matched_gen.k_expr]),
            ty: set_seq_ty,
            span,
        };

        *expr = match matched_gen.min_len {
            None => call,
            Some(min_l) => {
                let int_ty = self.intern_ty(Type::Int);
                let bool_ty = self.intern_ty(Type::Bool);
                let len_expr = Expr {
                    kind: ExprKind::Builtin(
                        Builtin::Len,
                        vec![Expr { kind: ExprKind::Local(ss), ty: seq_ty, span }],
                    ),
                    ty: int_ty,
                    span,
                };
                let cond = Expr {
                    kind: ExprKind::Binary(
                        BinOp::Ge,
                        Box::new(len_expr),
                        Box::new(Expr { kind: ExprKind::Int(min_l), ty: int_ty, span }),
                    ),
                    ty: bool_ty,
                    span,
                };
                Expr {
                    kind: ExprKind::SetOf {
                        binders: vec![(ss, Domain::Set(call))],
                        filter: Some(Box::new(cond)),
                        value: Box::new(Expr { kind: ExprKind::Local(ss), ty: seq_ty, span }),
                    },
                    ty: set_seq_ty,
                    span,
                }
            }
        };

        self.changed = true;
        true
    }

    fn rewrite_expr(&mut self, expr: &mut Expr) {
        if self.try_rewrite_setof(expr) {
            return;
        }
        match &mut expr.kind {
            ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::Atom(..)
            | ExprKind::Const(_)
            | ExprKind::Local(_)
            | ExprKind::BitVec(_)
            | ExprKind::Float(_)
            | ExprKind::Rational(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_) => {}
            ExprKind::Field(e, _) | ExprKind::Component(e, _) | ExprKind::Unary(_, e) => {
                self.rewrite_expr(e);
            }
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                self.rewrite_expr(a);
                self.rewrite_expr(b);
            }
            ExprKind::Builtin(_, args)
            | ExprKind::Call(_, args)
            | ExprKind::Struct(_, args)
            | ExprKind::Ctor(_, _, args)
            | ExprKind::Tuple(args)
            | ExprKind::Set(args)
            | ExprKind::Seq(args)
            | ExprKind::Enabled(_, args) => {
                for a in args {
                    self.rewrite_expr(a);
                }
            }
            ExprKind::Map(pairs) => {
                for (k, v) in pairs {
                    self.rewrite_expr(k);
                    self.rewrite_expr(v);
                }
            }
            ExprKind::If { cond, then, otherwise } => {
                self.rewrite_expr(cond);
                self.rewrite_expr(then);
                self.rewrite_expr(otherwise);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.rewrite_expr(scrutinee);
                for (_, body) in arms {
                    self.rewrite_expr(body);
                }
            }
            ExprKind::Let { value, body, .. } => {
                self.rewrite_expr(value);
                self.rewrite_expr(body);
            }
            ExprKind::Update { base, updates } => {
                self.rewrite_expr(base);
                for (path, val) in updates {
                    for step in path {
                        if let PathStep::Index(idx) = step {
                            self.rewrite_expr(idx);
                        }
                    }
                    self.rewrite_expr(val);
                }
            }
            ExprKind::Quant { binders, body, .. } => {
                for (_, dom) in binders {
                    if let Domain::Set(s) | Domain::Seq(s) = dom {
                        self.rewrite_expr(s);
                    }
                }
                self.rewrite_expr(body);
            }
            ExprKind::Choose { domain, body, .. } | ExprKind::MapOf { domain, value: body, .. } => {
                if let Domain::Set(s) | Domain::Seq(s) = domain.as_mut() {
                    self.rewrite_expr(s);
                }
                self.rewrite_expr(body);
            }
            ExprKind::SetOf { binders, filter, value }
            | ExprKind::SeqOf { binders, filter, value } => {
                for (_, dom) in binders {
                    if let Domain::Set(s) | Domain::Seq(s) = dom {
                        self.rewrite_expr(s);
                    }
                }
                if let Some(f) = filter {
                    self.rewrite_expr(f);
                }
                self.rewrite_expr(value);
            }
            ExprKind::SumOf { binders, value } => {
                for (_, dom) in binders {
                    if let Domain::Set(s) | Domain::Seq(s) = dom {
                        self.rewrite_expr(s);
                    }
                }
                self.rewrite_expr(value);
            }
        }
    }

    fn rewrite_step(&mut self, step: &mut Step) {
        match step {
            Step::Yield(e) => self.rewrite_expr(e),
            Step::Stop => {}
            Step::Let { value, then, .. } => {
                self.rewrite_expr(value);
                self.rewrite_step(then);
            }
            Step::OneOf { domain, then, .. } => {
                if let Domain::Set(s) = domain {
                    self.rewrite_expr(s);
                }
                self.rewrite_step(then);
            }
            Step::Any(arms) => {
                for arm in arms {
                    self.rewrite_step(arm);
                }
            }
            Step::If { cond, then, otherwise } => {
                self.rewrite_expr(cond);
                self.rewrite_step(then);
                self.rewrite_step(otherwise);
            }
            Step::Match { scrutinee, arms } => {
                self.rewrite_expr(scrutinee);
                for (_, arm) in arms {
                    self.rewrite_step(arm);
                }
            }
            Step::Bind { args, then, .. } => {
                for a in args {
                    self.rewrite_expr(a);
                }
                self.rewrite_step(then);
            }
            Step::Random { domain, outcome, .. } => {
                if let Domain::Set(s) = domain {
                    self.rewrite_expr(s);
                }
                self.rewrite_expr(outcome);
            }
        }
    }

    fn rewrite_temporal(&mut self, t: &mut Temporal) {
        match t {
            Temporal::State(_, args) | Temporal::Step(_, args) => {
                for a in args {
                    self.rewrite_expr(a);
                }
            }
            Temporal::Not(a) | Temporal::Always(a) | Temporal::Eventually(a) => {
                self.rewrite_temporal(a);
            }
            Temporal::And(xs) | Temporal::Or(xs) => {
                for x in xs {
                    self.rewrite_temporal(x);
                }
            }
            Temporal::Implies(a, b) | Temporal::LeadsTo(a, b) | Temporal::Guarantees(a, b) => {
                self.rewrite_temporal(a);
                self.rewrite_temporal(b);
            }
            Temporal::All(_, dom, body)
            | Temporal::Any(_, dom, body)
            | Temporal::ExistsVar { domain: dom, body, .. }
            | Temporal::ForallVar { domain: dom, body, .. } => {
                if let Domain::Set(s) = dom {
                    self.rewrite_expr(s);
                }
                self.rewrite_temporal(body);
            }
            Temporal::Branch(_) | Temporal::Past(_) | Temporal::Probability(..) => {}
        }
    }
}

fn is_int_ty(program: &Program, ty: Ty) -> bool {
    matches!(program.ty(ty), Type::Int | Type::Nat | Type::Range { .. })
}

fn flip_cmp(op: BinOp) -> BinOp {
    match op {
        BinOp::Lt => BinOp::Gt,
        BinOp::Le => BinOp::Ge,
        BinOp::Gt => BinOp::Lt,
        BinOp::Ge => BinOp::Le,
        BinOp::Eq => BinOp::Eq,
        BinOp::Ne => BinOp::Ne,
        other => other,
    }
}

/// Matches `all i in 1..=ss.len(), j in 1..=ss.len() { i < j ==> P(ss[i - 1], ss[j - 1]) }`
/// (or 0-based `0..ss.len()` with `ss[i], ss[j]`, or a non-recursive call forwarding `ss`).
/// Returns the binary comparison operator `P(earlier, later)` for `$prefix_upto`.
fn match_pairwise_filter(
    program: &Program,
    expr: &Expr,
    ss: LocalId,
    depth: usize,
) -> Option<BinOp> {
    if depth > 8 {
        return None;
    }

    // Unfold non-recursive single-argument helper calls like `is_sorted(ss)`.
    if let ExprKind::Call(fn_id, args) = &expr.kind {
        let func = &program.fns[fn_id.index()];
        if !func.recursive
            && args.len() == 1
            && matches!(args[0].kind, ExprKind::Local(l) if l == ss)
        {
            return match_pairwise_filter(program, &func.body, LocalId(0), depth + 1);
        }
        return None;
    }

    let ExprKind::Quant { exists: false, binders, body } = &expr.kind else {
        return None;
    };

    let (i, dom_i, j, dom_j, inner_body) = match binders.as_slice() {
        [(i, dom_i), (j, dom_j)] => (*i, dom_i, *j, dom_j, body.as_ref()),
        [(i, dom_i)] => {
            let ExprKind::Quant { exists: false, binders: inner_binders, body: inner_body } =
                &body.kind
            else {
                return None;
            };
            if inner_binders.len() != 1 {
                return None;
            }
            let (j, dom_j) = &inner_binders[0];
            (*i, dom_i, *j, dom_j, inner_body.as_ref())
        }
        _ => return None,
    };

    if i == j || i == ss || j == ss {
        return None;
    }

    let base_i = match_index_domain(dom_i, ss)?;
    let base_j = match_index_domain(dom_j, ss)?;
    if base_i != base_j {
        return None;
    }

    let ExprKind::Binary(BinOp::Implies, cond, pred) = &inner_body.kind else {
        return None;
    };

    let (earlier, later) = match_strict_order(cond, i, j)?;

    let ExprKind::Binary(op, lhs, rhs) = &pred.kind else {
        return None;
    };
    if !matches!(op, BinOp::Le | BinOp::Lt | BinOp::Ge | BinOp::Gt | BinOp::Eq | BinOp::Ne) {
        return None;
    }
    if !is_int_ty(program, lhs.ty) || !is_int_ty(program, rhs.ty) {
        return None;
    }

    let lhs_idx = match_seq_index(lhs, ss, base_i)?;
    let rhs_idx = match_seq_index(rhs, ss, base_i)?;

    if lhs_idx == earlier && rhs_idx == later {
        Some(*op)
    } else if lhs_idx == later && rhs_idx == earlier {
        Some(flip_cmp(*op))
    } else {
        None
    }
}

fn match_index_domain(dom: &Domain, ss: LocalId) -> Option<IndexBase> {
    let Domain::Set(e) = dom else {
        return None;
    };
    match &e.kind {
        ExprKind::Builtin(Builtin::RangeSet, args) if args.len() == 2 => {
            if matches!(args[0].kind, ExprKind::Int(1)) && is_len_of(&args[1], ss) {
                Some(IndexBase::OneBased)
            } else {
                None
            }
        }
        ExprKind::Builtin(Builtin::RangeSetExcl, args) if args.len() == 2 => {
            if matches!(args[0].kind, ExprKind::Int(0)) && is_len_of(&args[1], ss) {
                Some(IndexBase::ZeroBased)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn is_len_of(e: &Expr, local: LocalId) -> bool {
    matches!(
        &e.kind,
        ExprKind::Builtin(Builtin::Len, args)
            if args.len() == 1 && matches!(args[0].kind, ExprKind::Local(l) if l == local)
    )
}

fn match_strict_order(cond: &Expr, i: LocalId, j: LocalId) -> Option<(LocalId, LocalId)> {
    let ExprKind::Binary(op, lhs, rhs) = &cond.kind else {
        return None;
    };
    let (ExprKind::Local(a), ExprKind::Local(b)) = (&lhs.kind, &rhs.kind) else {
        return None;
    };
    match op {
        BinOp::Lt if *a == i && *b == j => Some((i, j)),
        BinOp::Gt if *a == j && *b == i => Some((i, j)),
        BinOp::Lt if *a == j && *b == i => Some((j, i)),
        BinOp::Gt if *a == i && *b == j => Some((j, i)),
        _ => None,
    }
}

fn match_seq_index(e: &Expr, ss: LocalId, base: IndexBase) -> Option<LocalId> {
    let ExprKind::Index(seq, idx) = &e.kind else {
        return None;
    };
    if !matches!(seq.kind, ExprKind::Local(l) if l == ss) {
        return None;
    }
    match base {
        IndexBase::OneBased => match &idx.kind {
            ExprKind::Binary(BinOp::Sub, a, b) if matches!(b.kind, ExprKind::Int(1)) => {
                match a.kind {
                    ExprKind::Local(l) => Some(l),
                    _ => None,
                }
            }
            _ => None,
        },
        IndexBase::ZeroBased => match idx.kind {
            ExprKind::Local(l) => Some(l),
            _ => None,
        },
    }
}

/// Maximum AST nodes allocated while unfolding wrapper calls in `match_seq_generator`.
const MAX_SUBST_NODES: usize = 1024;

/// Matches `_seqs_upto(S, K)` or `{ s for s in _seqs_upto(S, K) if s.len() >= L }`,
/// resolving non-recursive helper calls.
fn match_seq_generator(
    program: &Program,
    expr: &Expr,
    depth: usize,
    subst_budget: &mut usize,
) -> Option<MatchedGen> {
    if depth > 8 {
        return None;
    }

    match &expr.kind {
        ExprKind::Call(fn_id, args) => {
            if is_seqs_upto_fn(program, *fn_id) && args.len() == 2 {
                return Some(MatchedGen {
                    s_expr: args[0].clone(),
                    k_expr: args[1].clone(),
                    min_len: None,
                });
            }
            let func = &program.fns[fn_id.index()];
            if func.recursive || args.len() != func.params as usize {
                return None;
            }
            let unfolded = subst_params(&func.body, args, subst_budget)?;
            match_seq_generator(program, &unfolded, depth + 1, subst_budget)
        }
        ExprKind::SetOf { binders, filter, value } => {
            if binders.len() != 1 {
                return None;
            }
            let (s_bind, Domain::Set(inner)) = &binders[0] else {
                return None;
            };
            if !matches!(value.kind, ExprKind::Local(v) if v == *s_bind) {
                return None;
            }
            let mut inner_gen = match_seq_generator(program, inner, depth + 1, subst_budget)?;
            if inner_gen.min_len.is_some() {
                // Nested length filters are unusual; decline rather than combine.
                return None;
            }
            if let Some(f) = filter {
                let min_l = match_min_len_filter(program, f, *s_bind)?;
                inner_gen.min_len = Some(min_l);
            }
            Some(inner_gen)
        }
        _ => None,
    }
}

/// Matches `s.len() >= L` or `L <= s.len()` where `L` is a closed, infallible constant integer.
fn match_min_len_filter(program: &Program, filter: &Expr, s: LocalId) -> Option<i64> {
    let ExprKind::Binary(op, lhs, rhs) = &filter.kind else {
        return None;
    };
    let l_expr = match op {
        BinOp::Ge if is_len_of(lhs, s) => rhs,
        BinOp::Le if is_len_of(rhs, s) => lhs,
        _ => return None,
    };
    if contains_any_local(l_expr) {
        return None;
    }
    eval_const_int(program, l_expr)
}

/// Structural check for the migrator's `_seqs_upto(elems, k)`:
/// ```text
/// fn _seqs_upto(elems: Set<T>, k: Int) -> Set<Seq<T>> {
///     if k <= 0 {
///         {[]}
///     } else {
///         let prev = _seqs_upto(elems, k - 1);
///         prev | {s.push(x) for s in prev, x in elems}
///     }
/// }
/// ```
fn is_seqs_upto_fn(program: &Program, fn_id: FnId) -> bool {
    let func = &program.fns[fn_id.index()];
    if !func.recursive || func.params != 2 {
        return false;
    }
    let elems = LocalId(0);
    let k = LocalId(1);

    let ExprKind::If { cond, then, otherwise } = &func.body.kind else {
        return false;
    };

    // cond: `k <= 0` or `0 >= k`
    let cond_ok = match &cond.kind {
        ExprKind::Binary(BinOp::Le, a, b) => {
            matches!(a.kind, ExprKind::Local(l) if l == k) && matches!(b.kind, ExprKind::Int(0))
        }
        ExprKind::Binary(BinOp::Ge, a, b) => {
            matches!(a.kind, ExprKind::Int(0)) && matches!(b.kind, ExprKind::Local(l) if l == k)
        }
        _ => false,
    };
    if !cond_ok {
        return false;
    }

    // then: `{[]}`
    let then_ok = matches!(
        &then.kind,
        ExprKind::Set(items) if items.len() == 1 && matches!(&items[0].kind, ExprKind::Seq(seq) if seq.is_empty())
    );
    if !then_ok {
        return false;
    }

    // otherwise: `let prev = f(elems, k - 1); prev | {s.push(x) for s in prev, x in elems}`
    let ExprKind::Let { local: prev, value, body } = &otherwise.kind else {
        return false;
    };
    let prev = *prev;
    let rec_ok = match &value.kind {
        ExprKind::Call(callee, args) if *callee == fn_id && args.len() == 2 => {
            matches!(args[0].kind, ExprKind::Local(l) if l == elems)
                && matches!(
                    &args[1].kind,
                    ExprKind::Binary(BinOp::Sub, a, b)
                        if matches!(a.kind, ExprKind::Local(l) if l == k)
                            && matches!(b.kind, ExprKind::Int(1))
                )
        }
        _ => false,
    };
    if !rec_ok {
        return false;
    }

    let ExprKind::Binary(BinOp::Union, lhs, rhs) = &body.kind else {
        return false;
    };
    let ext = if matches!(lhs.kind, ExprKind::Local(l) if l == prev) {
        rhs.as_ref()
    } else if matches!(rhs.kind, ExprKind::Local(l) if l == prev) {
        lhs.as_ref()
    } else {
        return false;
    };

    let ExprKind::SetOf { binders, filter: None, value: push_val } = &ext.kind else {
        return false;
    };
    if binders.len() != 2 {
        return false;
    }
    let ((b0, Domain::Set(d0)), (b1, Domain::Set(d1))) = (&binders[0], &binders[1]) else {
        return false;
    };
    let (s_bind, x_bind) = if matches!(d0.kind, ExprKind::Local(l) if l == prev)
        && matches!(d1.kind, ExprKind::Local(l) if l == elems)
    {
        (*b0, *b1)
    } else if matches!(d0.kind, ExprKind::Local(l) if l == elems)
        && matches!(d1.kind, ExprKind::Local(l) if l == prev)
    {
        (*b1, *b0)
    } else {
        return false;
    };

    matches!(
        &push_val.kind,
        ExprKind::Builtin(Builtin::Push, args)
            if args.len() == 2
                && matches!(args[0].kind, ExprKind::Local(l) if l == s_bind)
                && matches!(args[1].kind, ExprKind::Local(l) if l == x_bind)
    )
}

/// Substitutes parameter locals `LocalId(0..args.len())` with `args` in `expr`.
///
/// Enforces three safety invariants:
/// 1. Requires every actual argument to be provably infallible up front so eager call-site
///    errors (e.g., `gen(1 / 0)` where the parameter is unused or only in an untaken branch)
///    are never erased by substitution.
/// 2. Bounds total cloned AST nodes by `budget` before cloning repeated parameter occurrences,
///    preventing exponential AST blowup in chained wrappers.
/// 3. Declines if `expr` shadows any parameter local.
fn subst_params(expr: &Expr, args: &[Expr], budget: &mut usize) -> Option<Expr> {
    for arg in args {
        let mut check_budget = MAX_SUBST_NODES;
        if !is_infallible_arg(arg, &mut check_budget) {
            return None;
        }
    }
    let arg_sizes: Vec<Option<usize>> = args.iter().map(|a| count_nodes(a, *budget)).collect();
    subst_clone(expr, args, &arg_sizes, budget)
}

/// Counts AST nodes in `expr`, returning `None` immediately if the count exceeds `limit`.
fn count_nodes(expr: &Expr, limit: usize) -> Option<usize> {
    let mut count = 0usize;
    let mut exceeded = false;
    expr.visit(&mut |_| {
        if !exceeded {
            count += 1;
            if count > limit {
                exceeded = true;
            }
        }
    });
    if exceeded { None } else { Some(count) }
}

/// Returns `true` only if evaluating `e` is guaranteed not to raise a runtime error.
fn is_infallible_arg(e: &Expr, budget: &mut usize) -> bool {
    if *budget == 0 {
        return false;
    }
    *budget -= 1;
    match &e.kind {
        ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Atom(..)
        | ExprKind::Const(_)
        | ExprKind::Local(_)
        | ExprKind::BitVec(_)
        | ExprKind::Float(_)
        | ExprKind::Rational(_)
        | ExprKind::Char(_)
        | ExprKind::Str(_) => true,
        ExprKind::Field(inner, _)
        | ExprKind::Component(inner, _)
        | ExprKind::Unary(UnOp::Not, inner) => is_infallible_arg(inner, budget),
        ExprKind::Struct(_, xs)
        | ExprKind::Ctor(_, _, xs)
        | ExprKind::Tuple(xs)
        | ExprKind::Set(xs)
        | ExprKind::Seq(xs) => xs.iter().all(|x| is_infallible_arg(x, budget)),
        _ => false,
    }
}

fn subst_clone(
    expr: &Expr,
    args: &[Expr],
    arg_sizes: &[Option<usize>],
    budget: &mut usize,
) -> Option<Expr> {
    let n = args.len() as u32;
    let is_param = |l: LocalId| l.0 < n;

    if let ExprKind::Local(l) = expr.kind
        && is_param(l)
    {
        let idx = l.index();
        let size = arg_sizes[idx]?;
        if size > *budget {
            return None;
        }
        *budget -= size;
        return Some(args[idx].clone());
    }

    if *budget == 0 {
        return None;
    }
    *budget -= 1;

    let kind = match &expr.kind {
        ExprKind::Local(l) => ExprKind::Local(*l),
        ExprKind::Bool(b) => ExprKind::Bool(*b),
        ExprKind::Int(i) => ExprKind::Int(*i),
        ExprKind::Atom(t, a) => ExprKind::Atom(*t, *a),
        ExprKind::Const(c) => ExprKind::Const(*c),
        ExprKind::BitVec(v) => ExprKind::BitVec(*v),
        ExprKind::Float(f) => ExprKind::Float(*f),
        ExprKind::Rational(r) => ExprKind::Rational(*r),
        ExprKind::Char(c) => ExprKind::Char(*c),
        ExprKind::Str(s) => ExprKind::Str(s.clone()),
        ExprKind::Field(e, f) => {
            ExprKind::Field(Box::new(subst_clone(e, args, arg_sizes, budget)?), *f)
        }
        ExprKind::Component(e, c) => {
            ExprKind::Component(Box::new(subst_clone(e, args, arg_sizes, budget)?), *c)
        }
        ExprKind::Unary(op, e) => {
            ExprKind::Unary(*op, Box::new(subst_clone(e, args, arg_sizes, budget)?))
        }
        ExprKind::Index(a, b) => ExprKind::Index(
            Box::new(subst_clone(a, args, arg_sizes, budget)?),
            Box::new(subst_clone(b, args, arg_sizes, budget)?),
        ),
        ExprKind::Binary(op, a, b) => ExprKind::Binary(
            *op,
            Box::new(subst_clone(a, args, arg_sizes, budget)?),
            Box::new(subst_clone(b, args, arg_sizes, budget)?),
        ),
        ExprKind::Builtin(b, xs) => {
            ExprKind::Builtin(*b, subst_slice(xs, args, arg_sizes, budget)?)
        }
        ExprKind::Call(f, xs) => ExprKind::Call(*f, subst_slice(xs, args, arg_sizes, budget)?),
        ExprKind::Struct(s, xs) => ExprKind::Struct(*s, subst_slice(xs, args, arg_sizes, budget)?),
        ExprKind::Ctor(e, v, xs) => {
            ExprKind::Ctor(*e, *v, subst_slice(xs, args, arg_sizes, budget)?)
        }
        ExprKind::Tuple(xs) => ExprKind::Tuple(subst_slice(xs, args, arg_sizes, budget)?),
        ExprKind::Set(xs) => ExprKind::Set(subst_slice(xs, args, arg_sizes, budget)?),
        ExprKind::Seq(xs) => ExprKind::Seq(subst_slice(xs, args, arg_sizes, budget)?),
        ExprKind::Enabled(a, xs) => {
            ExprKind::Enabled(*a, subst_slice(xs, args, arg_sizes, budget)?)
        }
        ExprKind::Map(pairs) => {
            let mut out = Vec::with_capacity(pairs.len());
            for (k, v) in pairs {
                out.push((
                    subst_clone(k, args, arg_sizes, budget)?,
                    subst_clone(v, args, arg_sizes, budget)?,
                ));
            }
            ExprKind::Map(out)
        }
        ExprKind::If { cond, then, otherwise } => ExprKind::If {
            cond: Box::new(subst_clone(cond, args, arg_sizes, budget)?),
            then: Box::new(subst_clone(then, args, arg_sizes, budget)?),
            otherwise: Box::new(subst_clone(otherwise, args, arg_sizes, budget)?),
        },
        ExprKind::Match { .. } | ExprKind::Update { .. } => return None,
        ExprKind::Let { local, value, body } => {
            if is_param(*local) {
                return None;
            }
            ExprKind::Let {
                local: *local,
                value: Box::new(subst_clone(value, args, arg_sizes, budget)?),
                body: Box::new(subst_clone(body, args, arg_sizes, budget)?),
            }
        }
        ExprKind::Quant { exists, binders, body } => {
            let mut out_binders = Vec::with_capacity(binders.len());
            for (l, dom) in binders {
                if is_param(*l) {
                    return None;
                }
                let new_dom = match dom {
                    Domain::Set(s) => Domain::Set(subst_clone(s, args, arg_sizes, budget)?),
                    Domain::Seq(s) => Domain::Seq(subst_clone(s, args, arg_sizes, budget)?),
                    Domain::Type(t) => Domain::Type(*t),
                };
                out_binders.push((*l, new_dom));
            }
            ExprKind::Quant {
                exists: *exists,
                binders: out_binders,
                body: Box::new(subst_clone(body, args, arg_sizes, budget)?),
            }
        }
        ExprKind::Choose { local, domain, body } => {
            if is_param(*local) {
                return None;
            }
            let new_dom = match domain.as_ref() {
                Domain::Set(s) => Domain::Set(subst_clone(s, args, arg_sizes, budget)?),
                Domain::Seq(s) => Domain::Seq(subst_clone(s, args, arg_sizes, budget)?),
                Domain::Type(t) => Domain::Type(*t),
            };
            ExprKind::Choose {
                local: *local,
                domain: Box::new(new_dom),
                body: Box::new(subst_clone(body, args, arg_sizes, budget)?),
            }
        }
        ExprKind::MapOf { local, domain, value } => {
            if is_param(*local) {
                return None;
            }
            let new_dom = match domain.as_ref() {
                Domain::Set(s) => Domain::Set(subst_clone(s, args, arg_sizes, budget)?),
                Domain::Seq(s) => Domain::Seq(subst_clone(s, args, arg_sizes, budget)?),
                Domain::Type(t) => Domain::Type(*t),
            };
            ExprKind::MapOf {
                local: *local,
                domain: Box::new(new_dom),
                value: Box::new(subst_clone(value, args, arg_sizes, budget)?),
            }
        }
        ExprKind::SetOf { binders, filter, value } => {
            let mut out_binders = Vec::with_capacity(binders.len());
            for (l, dom) in binders {
                if is_param(*l) {
                    return None;
                }
                let new_dom = match dom {
                    Domain::Set(s) => Domain::Set(subst_clone(s, args, arg_sizes, budget)?),
                    Domain::Seq(s) => Domain::Seq(subst_clone(s, args, arg_sizes, budget)?),
                    Domain::Type(t) => Domain::Type(*t),
                };
                out_binders.push((*l, new_dom));
            }
            let new_filter = match filter {
                Some(f) => Some(Box::new(subst_clone(f, args, arg_sizes, budget)?)),
                None => None,
            };
            ExprKind::SetOf {
                binders: out_binders,
                filter: new_filter,
                value: Box::new(subst_clone(value, args, arg_sizes, budget)?),
            }
        }
        ExprKind::SeqOf { binders, filter, value } => {
            let mut out_binders = Vec::with_capacity(binders.len());
            for (l, dom) in binders {
                if is_param(*l) {
                    return None;
                }
                let new_dom = match dom {
                    Domain::Set(s) => Domain::Set(subst_clone(s, args, arg_sizes, budget)?),
                    Domain::Seq(s) => Domain::Seq(subst_clone(s, args, arg_sizes, budget)?),
                    Domain::Type(t) => Domain::Type(*t),
                };
                out_binders.push((*l, new_dom));
            }
            let new_filter = match filter {
                Some(f) => Some(Box::new(subst_clone(f, args, arg_sizes, budget)?)),
                None => None,
            };
            ExprKind::SeqOf {
                binders: out_binders,
                filter: new_filter,
                value: Box::new(subst_clone(value, args, arg_sizes, budget)?),
            }
        }
        ExprKind::SumOf { binders, value } => {
            let mut out_binders = Vec::with_capacity(binders.len());
            for (l, dom) in binders {
                if is_param(*l) {
                    return None;
                }
                let new_dom = match dom {
                    Domain::Set(s) => Domain::Set(subst_clone(s, args, arg_sizes, budget)?),
                    Domain::Seq(s) => Domain::Seq(subst_clone(s, args, arg_sizes, budget)?),
                    Domain::Type(t) => Domain::Type(*t),
                };
                out_binders.push((*l, new_dom));
            }
            ExprKind::SumOf {
                binders: out_binders,
                value: Box::new(subst_clone(value, args, arg_sizes, budget)?),
            }
        }
    };

    Some(Expr { kind, ty: expr.ty, span: expr.span })
}

fn subst_slice(
    xs: &[Expr],
    args: &[Expr],
    arg_sizes: &[Option<usize>],
    budget: &mut usize,
) -> Option<Vec<Expr>> {
    let mut out = Vec::with_capacity(xs.len());
    for x in xs {
        out.push(subst_clone(x, args, arg_sizes, budget)?);
    }
    Some(out)
}

fn contains_any_local(e: &Expr) -> bool {
    let mut found = false;
    e.visit(&mut |sub| {
        if matches!(sub.kind, ExprKind::Local(_)) {
            found = true;
        }
    });
    found
}

/// Checks whether `sum_{m=0..=k} s_len^m <= MAX_ELEMENTS`, using saturating arithmetic.
fn within_max_elements(s_len: usize, k: i64) -> bool {
    if k <= 0 || s_len == 0 {
        return true;
    }
    let limit = MAX_ELEMENTS as u128;
    let s = s_len as u128;
    let k = k as u128;
    if s == 1 {
        return k.saturating_add(1) <= limit;
    }
    let mut total: u128 = 1;
    let mut pow: u128 = 1;
    for _ in 0..k {
        pow = pow.saturating_mul(s);
        total = total.saturating_add(pow);
        if total > limit {
            return false;
        }
    }
    true
}

/// Maximum set cardinality we materialize when evaluating set algebra (`|`, `&`, `-`) on `S`.
const SET_EVAL_CAP: usize = 4096;

fn eval_const_int(program: &Program, e: &Expr) -> Option<i64> {
    eval_int(program, e, 0)
}

fn eval_int(program: &Program, e: &Expr, depth: usize) -> Option<i64> {
    if depth > 32 {
        return None;
    }
    match &e.kind {
        ExprKind::Int(n) => Some(*n),
        ExprKind::Const(cid) => {
            let val = program.consts[cid.index()].value.as_ref()?;
            eval_int(program, val, depth + 1)
        }
        ExprKind::Unary(UnOp::Neg, x) => eval_int(program, x, depth + 1)?.checked_neg(),
        ExprKind::Binary(op, a, b) => {
            let av = eval_int(program, a, depth + 1)?;
            let bv = eval_int(program, b, depth + 1)?;
            match op {
                BinOp::Add => av.checked_add(bv),
                BinOp::Sub => av.checked_sub(bv),
                BinOp::Mul => av.checked_mul(bv),
                BinOp::Div => {
                    if bv == 0 || (av == i64::MIN && bv == -1) {
                        None
                    } else {
                        Some(av / bv)
                    }
                }
                BinOp::Rem => {
                    if bv == 0 || (av == i64::MIN && bv == -1) {
                        None
                    } else {
                        Some(av % bv)
                    }
                }
                _ => None,
            }
        }
        ExprKind::Builtin(Builtin::Len, args) if args.len() == 1 => {
            let n = eval_int_set_len_depth(program, &args[0], depth + 1)?;
            i64::try_from(n).ok()
        }
        ExprKind::If { cond, then, otherwise } => {
            if eval_bool(program, cond, depth + 1)? {
                eval_int(program, then, depth + 1)
            } else {
                eval_int(program, otherwise, depth + 1)
            }
        }
        ExprKind::Call(fid, args) if args.is_empty() => {
            let func = &program.fns[fid.index()];
            if func.recursive {
                return None;
            }
            eval_int(program, &func.body, depth + 1)
        }
        _ => None,
    }
}

fn eval_bool(program: &Program, e: &Expr, depth: usize) -> Option<bool> {
    if depth > 32 {
        return None;
    }
    match &e.kind {
        ExprKind::Bool(b) => Some(*b),
        ExprKind::Const(cid) => {
            let val = program.consts[cid.index()].value.as_ref()?;
            eval_bool(program, val, depth + 1)
        }
        ExprKind::Unary(UnOp::Not, x) => Some(!eval_bool(program, x, depth + 1)?),
        ExprKind::Binary(BinOp::And, a, b) => {
            if !eval_bool(program, a, depth + 1)? {
                Some(false)
            } else {
                eval_bool(program, b, depth + 1)
            }
        }
        ExprKind::Binary(BinOp::Or, a, b) => {
            if eval_bool(program, a, depth + 1)? {
                Some(true)
            } else {
                eval_bool(program, b, depth + 1)
            }
        }
        ExprKind::Binary(BinOp::Implies, a, b) => {
            if !eval_bool(program, a, depth + 1)? {
                Some(true)
            } else {
                eval_bool(program, b, depth + 1)
            }
        }
        ExprKind::Binary(
            op @ (BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge),
            a,
            b,
        ) => {
            let av = eval_int(program, a, depth + 1)?;
            let bv = eval_int(program, b, depth + 1)?;
            Some(match op {
                BinOp::Eq => av == bv,
                BinOp::Ne => av != bv,
                BinOp::Lt => av < bv,
                BinOp::Le => av <= bv,
                BinOp::Gt => av > bv,
                BinOp::Ge => av >= bv,
                _ => unreachable!(),
            })
        }
        _ => None,
    }
}

fn eval_int_set_len(program: &Program, e: &Expr) -> Option<usize> {
    eval_int_set_len_depth(program, e, 0)
}

fn eval_int_set_len_depth(program: &Program, e: &Expr, depth: usize) -> Option<usize> {
    if depth > 32 {
        return None;
    }
    match &e.kind {
        ExprKind::Const(cid) => {
            let val = program.consts[cid.index()].value.as_ref()?;
            eval_int_set_len_depth(program, val, depth + 1)
        }
        ExprKind::Set(items) => {
            if items.len() > SET_EVAL_CAP {
                return None;
            }
            let mut set = BTreeSet::new();
            for item in items {
                set.insert(eval_int(program, item, depth + 1)?);
            }
            Some(set.len())
        }
        ExprKind::Builtin(Builtin::RangeSet, args) if args.len() == 2 => {
            let lo = eval_int(program, &args[0], depth + 1)?;
            let hi = eval_int(program, &args[1], depth + 1)?;
            if hi < lo {
                return Some(0);
            }
            let len = hi as i128 - lo as i128 + 1;
            if len > MAX_ELEMENTS as i128 {
                return None;
            }
            Some(len as usize)
        }
        ExprKind::Builtin(Builtin::RangeSetExcl, args) if args.len() == 2 => {
            let lo = eval_int(program, &args[0], depth + 1)?;
            let hi = eval_int(program, &args[1], depth + 1)?;
            if hi <= lo {
                return Some(0);
            }
            let len = hi as i128 - lo as i128;
            if len > MAX_ELEMENTS as i128 {
                return None;
            }
            Some(len as usize)
        }
        ExprKind::Binary(BinOp::Union | BinOp::Intersect | BinOp::Diff, _, _) => {
            let set = eval_int_set(program, e, depth + 1)?;
            Some(set.len())
        }
        ExprKind::If { cond, then, otherwise } => {
            if eval_bool(program, cond, depth + 1)? {
                eval_int_set_len_depth(program, then, depth + 1)
            } else {
                eval_int_set_len_depth(program, otherwise, depth + 1)
            }
        }
        ExprKind::Call(fid, args) if args.is_empty() => {
            let func = &program.fns[fid.index()];
            if func.recursive {
                return None;
            }
            eval_int_set_len_depth(program, &func.body, depth + 1)
        }
        _ => None,
    }
}

fn eval_int_set(program: &Program, e: &Expr, depth: usize) -> Option<BTreeSet<i64>> {
    if depth > 32 {
        return None;
    }
    match &e.kind {
        ExprKind::Const(cid) => {
            let val = program.consts[cid.index()].value.as_ref()?;
            eval_int_set(program, val, depth + 1)
        }
        ExprKind::Set(items) => {
            if items.len() > SET_EVAL_CAP {
                return None;
            }
            let mut set = BTreeSet::new();
            for item in items {
                set.insert(eval_int(program, item, depth + 1)?);
            }
            Some(set)
        }
        ExprKind::Builtin(Builtin::RangeSet, args) if args.len() == 2 => {
            let lo = eval_int(program, &args[0], depth + 1)?;
            let hi = eval_int(program, &args[1], depth + 1)?;
            if hi < lo {
                return Some(BTreeSet::new());
            }
            let len = hi as i128 - lo as i128 + 1;
            if len > SET_EVAL_CAP as i128 {
                return None;
            }
            Some((lo..=hi).collect())
        }
        ExprKind::Builtin(Builtin::RangeSetExcl, args) if args.len() == 2 => {
            let lo = eval_int(program, &args[0], depth + 1)?;
            let hi = eval_int(program, &args[1], depth + 1)?;
            if hi <= lo {
                return Some(BTreeSet::new());
            }
            let len = hi as i128 - lo as i128;
            if len > SET_EVAL_CAP as i128 {
                return None;
            }
            Some((lo..hi).collect())
        }
        ExprKind::Binary(op @ (BinOp::Union | BinOp::Intersect | BinOp::Diff), a, b) => {
            let sa = eval_int_set(program, a, depth + 1)?;
            let sb = eval_int_set(program, b, depth + 1)?;
            let out: BTreeSet<i64> = match op {
                BinOp::Union => sa.union(&sb).copied().collect(),
                BinOp::Intersect => sa.intersection(&sb).copied().collect(),
                BinOp::Diff => sa.difference(&sb).copied().collect(),
                _ => unreachable!(),
            };
            if out.len() > SET_EVAL_CAP {
                return None;
            }
            Some(out)
        }
        ExprKind::If { cond, then, otherwise } => {
            if eval_bool(program, cond, depth + 1)? {
                eval_int_set(program, then, depth + 1)
            } else {
                eval_int_set(program, otherwise, depth + 1)
            }
        }
        ExprKind::Call(fid, args) if args.is_empty() => {
            let func = &program.fns[fid.index()];
            if func.recursive {
                return None;
            }
            eval_int_set(program, &func.body, depth + 1)
        }
        _ => None,
    }
}
