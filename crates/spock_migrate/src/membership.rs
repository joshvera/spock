//! Membership of a record built in place in a set of records.
//!
//! The importer types a record set by what flows into its records, and takes a value of that type
//! for a member wherever the set says no more than the type does. That holds for a value a variable
//! keeps. A record written out inside the test goes nowhere else, so nothing checks what its fields
//! hold: `[o |-> owner] \in [o : Workers]` was `true` for any string. Such a test is rewritten field
//! by field, as TLA+ defines it, before types are inferred.

use std::collections::{BTreeSet, HashMap};

use crate::action::subst_expr;
use crate::ast::*;
use crate::cfg::{AssignKind, TlcConfig};
use crate::parse::map_expr_children_mut;

/// How many definitions a set or a value may be followed through.
const MAX_DEPTH: usize = 16;

/// Rewrites each membership of a constructed record in a set of records.
pub fn expand_record_membership(module: &mut TlaModule, cfg: &TlcConfig) {
    let overrides = cfg
        .constants
        .iter()
        .filter_map(|c| match &c.kind {
            AssignKind::Override(target) if c.module.is_none() => {
                Some((c.name.clone(), target.clone()))
            }
            _ => None,
        })
        .collect();
    let defs = module.defs.iter().map(|d| (d.name.clone(), d.clone())).collect();
    let mut expander = Expander { defs, overrides, bound: Vec::new() };
    for def in &mut module.defs {
        expander.bound = def.params.iter().map(|p| p.name.clone()).collect();
        def.body = expander.walk(&def.body);
    }
    for assume in &mut module.assumes {
        expander.bound.clear();
        assume.expr = expander.walk(&assume.expr);
    }
}

struct Expander {
    defs: HashMap<String, OpDef>,
    overrides: HashMap<String, String>,
    /// Names bound around the expression at hand, which hide a definition of the same name.
    bound: Vec<String>,
}

impl Expander {
    fn walk(&mut self, expr: &Expr) -> Expr {
        let outer = self.bound.len();
        self.bound.extend(bound_names(expr));
        let expr = map_expr_children_mut(expr, &mut |child| self.walk(child));
        let result = match &expr.kind {
            ExprKind::Infix(op @ (InfixOp::In | InfixOp::NotIn), value, set)
                if self.holds_records(set, 0) =>
            {
                self.member(value, set, 0).map(|test| match op {
                    InfixOp::NotIn => {
                        Expr::new(ExprKind::Prefix(PrefixOp::Not, Box::new(test)), expr.span)
                    }
                    _ => test,
                })
            }
            _ => None,
        };
        // A definition brought in by the rewrite may test a record of its own.
        let result = result.map(|test| self.walk(&test));
        self.bound.truncate(outer);
        result.unwrap_or(expr)
    }

    /// The definition `name` stands for, with the `.cfg`'s override of it.
    fn def(&self, name: &str) -> Option<&OpDef> {
        if self.bound.iter().any(|b| b == name) {
            return None;
        }
        self.defs.get(self.overrides.get(name).map_or(name, String::as_str))
    }

    /// Whether `set` is a record set, or has one among the sets it is made of.
    fn holds_records(&self, set: &Expr, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        match &set.kind {
            ExprKind::RecordSet(_) => true,
            ExprKind::Ident(name) => self
                .def(name)
                .is_some_and(|d| d.params.is_empty() && self.holds_records(&d.body, depth + 1)),
            ExprKind::Infix(InfixOp::Cup, a, b) => {
                self.holds_records(a, depth + 1) || self.holds_records(b, depth + 1)
            }
            ExprKind::Prefix(PrefixOp::Union, sets) => match &sets.kind {
                ExprKind::SetLit(sets) => sets.iter().any(|s| self.holds_records(s, depth + 1)),
                _ => false,
            },
            ExprKind::SetFilter { bound, .. } => self.holds_records(&bound.domain, depth + 1),
            _ => false,
        }
    }

    /// `value \in set` without a record built in place, or `None` if `value` is one that something
    /// else keeps, such as a variable, so that its type already says what it holds.
    fn member(&self, value: &Expr, set: &Expr, depth: usize) -> Option<Expr> {
        let span = value.span;
        let test =
            |v: &Expr| self.member(v, set, depth + 1).unwrap_or_else(|| infix(InfixOp::In, v, set));
        let refuse = || {
            let what = "membership of a constructed value in a record set";
            Some(Expr::new(ExprKind::Unsupported(what.into()), span))
        };
        if depth > MAX_DEPTH {
            return refuse();
        }
        match &value.kind {
            ExprKind::RecordLit(fields) => {
                if self.has_scalar_record_mismatch(fields, set, 0) {
                    return None;
                }
                Some(self.record_member(value, fields, set, depth))
            }
            ExprKind::If { cond, then_br, else_br } => {
                let kept = self.member(then_br, set, depth + 1).is_none()
                    && self.member(else_br, set, depth + 1).is_none();
                (!kept).then(|| {
                    let kind = ExprKind::If {
                        cond: cond.clone(),
                        then_br: Box::new(test(then_br)),
                        else_br: Box::new(test(else_br)),
                    };
                    Expr::new(kind, span)
                })
            }
            ExprKind::Case { arms, other } => {
                let values = arms.iter().map(|(_, v)| v).chain(other.as_deref());
                let kept = values.into_iter().all(|v| self.member(v, set, depth + 1).is_none());
                (!kept).then(|| {
                    let kind = ExprKind::Case {
                        arms: arms.iter().map(|(c, v)| (c.clone(), test(v))).collect(),
                        other: other.as_ref().map(|v| Box::new(test(v))),
                    };
                    Expr::new(kind, span)
                })
            }
            ExprKind::Except { base, updates } => match self.except(base, updates, depth) {
                Some(record) => self.member(&record, set, depth + 1),
                None => refuse(),
            },
            ExprKind::Apply { callee, args } => {
                let ExprKind::Ident(name) = &callee.kind else { return None };
                let def = self.def(name)?;
                if def.is_recursive || def.params.len() != args.len() {
                    return refuse();
                }
                let args = def.params.iter().zip(args).map(|(p, a)| (p.name.clone(), a.clone()));
                self.member(&subst_expr(&def.body, &args.collect()), set, depth + 1)
            }
            ExprKind::Ident(name) => {
                let def = self.def(name).filter(|d| d.params.is_empty())?;
                self.member(&def.body, set, depth + 1)
            }
            ExprKind::Let { defs, body } => {
                // In order: a definition may use the ones before it.
                let mut values = HashMap::new();
                for def in defs.iter().filter(|d| d.params.is_empty() && !d.is_recursive) {
                    let value = subst_expr(&def.body, &values);
                    values.insert(def.name.clone(), value);
                }
                self.member(&subst_expr(body, &values), set, depth + 1)
            }
            _ => None,
        }
    }

    /// The record `[base EXCEPT ..]` is, when `base` is written out and each update is of a field.
    fn except(&self, base: &Expr, updates: &[ExceptUpdate], depth: usize) -> Option<Expr> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut fields = match &base.kind {
            ExprKind::RecordLit(fields) => fields.clone(),
            ExprKind::Ident(name) => {
                let def = self.def(name).filter(|d| d.params.is_empty())?;
                return self.except(&def.body, updates, depth + 1);
            }
            _ => return None,
        };
        for update in updates {
            let field = match update.path.as_slice() {
                [ExceptStep::Field(field)] => field,
                [ExceptStep::Index(index)] => match index.as_slice() {
                    [Expr { kind: ExprKind::Str(field), .. }] => field,
                    _ => return None,
                },
                _ => return None,
            };
            let (_, value) = fields.iter_mut().find(|(k, _)| k == field)?;
            *value = replace_at(&update.value, value);
        }
        Some(Expr::new(ExprKind::RecordLit(fields), base.span))
    }

    /// True when `fields \in set` resolves to a single `RecordSet` whose matching fields have a
    /// direct scalar type mismatch (e.g. `[a |-> "q"] \in [a: Nat]`). Leaving these unexpanded
    /// lets the emitter's `literal_record_membership` emit on-demand runtime checks.
    fn has_scalar_record_mismatch(
        &self,
        fields: &[(String, Expr)],
        set: &Expr,
        depth: usize,
    ) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        match &set.kind {
            ExprKind::Ident(name) => self
                .def(name)
                .filter(|d| d.params.is_empty())
                .is_some_and(|d| self.has_scalar_record_mismatch(fields, &d.body, depth + 1)),
            ExprKind::RecordSet(sets) => {
                let scalar_lit = |e: &Expr| match &e.kind {
                    ExprKind::Int(_)
                    | ExprKind::Prefix(PrefixOp::Neg, _)
                    | ExprKind::Infix(
                        InfixOp::Add
                        | InfixOp::Sub
                        | InfixOp::Mul
                        | InfixOp::Div
                        | InfixOp::Mod
                        | InfixOp::Pow,
                        _,
                        _,
                    ) => Some(0u8),
                    ExprKind::Bool(_) => Some(1u8),
                    ExprKind::Str(_) => Some(2u8),
                    _ => None,
                };
                let scalar_set = |s: &Expr| match &s.kind {
                    ExprKind::NatSet | ExprKind::IntSet | ExprKind::Infix(InfixOp::Range, _, _) => {
                        Some(0u8)
                    }
                    ExprKind::BoolSet => Some(1u8),
                    ExprKind::StrSet => Some(2u8),
                    ExprKind::SetLit(xs) => {
                        let first = scalar_lit(xs.first()?)?;
                        xs.iter().all(|x| scalar_lit(x) == Some(first)).then_some(first)
                    }
                    _ => None,
                };
                sets.iter().any(|(field, fset)| {
                    fields.iter().find(|(k, _)| k == field).is_some_and(|(_, value)| {
                        matches!((scalar_lit(value), scalar_set(fset)), (Some(a), Some(b)) if a != b)
                    })
                })
            }
            _ => false,
        }
    }

    /// `[fields] \in set`, where `record` is that value.
    fn record_member(
        &self,
        record: &Expr,
        fields: &[(String, Expr)],
        set: &Expr,
        depth: usize,
    ) -> Expr {
        let span = record.span;
        let again = |s: &Expr| self.record_member(record, fields, s, depth + 1);
        let unchanged = || infix(InfixOp::In, record, set);
        if depth > MAX_DEPTH {
            let what = "membership of a record in a set defined too deeply";
            return Expr::new(ExprKind::Unsupported(what.into()), span);
        }
        if !self.holds_records(set, 0) {
            return unchanged();
        }
        match &set.kind {
            ExprKind::RecordSet(sets) => {
                let names = |fs: &[(String, Expr)]| {
                    fs.iter().map(|(k, _)| k.clone()).collect::<BTreeSet<_>>()
                };
                if names(fields) != names(sets) {
                    return Expr::new(ExprKind::Bool(false), span);
                }
                let tests = sets.iter().filter_map(|(field, set)| {
                    let (_, value) = fields.iter().find(|(k, _)| k == field)?;
                    let nested =
                        self.holds_records(set, 0).then(|| self.member(value, set, depth + 1));
                    Some(nested.flatten().unwrap_or_else(|| infix(InfixOp::In, value, set)))
                });
                Expr::new(ExprKind::ConjList(tests.collect()), span)
            }
            ExprKind::Ident(name) => match self.def(name) {
                Some(def) if def.params.is_empty() => again(&def.body),
                _ => unchanged(),
            },
            ExprKind::Infix(InfixOp::Cup, a, b) => {
                Expr::new(ExprKind::DisjList(vec![again(a), again(b)]), span)
            }
            ExprKind::Prefix(PrefixOp::Union, sets) => match &sets.kind {
                ExprKind::SetLit(sets) => {
                    Expr::new(ExprKind::DisjList(sets.iter().map(again).collect()), span)
                }
                _ => unchanged(),
            },
            ExprKind::SetFilter { bound, filter } => match bound.pats.as_slice() {
                [BoundPat::Ident(name)] => {
                    let binding = HashMap::from([(name.clone(), record.clone())]);
                    let filter = project_fields(&subst_expr(filter, &binding));
                    let tests = vec![again(&bound.domain), filter];
                    Expr::new(ExprKind::ConjList(tests), span)
                }
                _ => unchanged(),
            },
            _ => unchanged(),
        }
    }
}

fn infix(op: InfixOp, a: &Expr, b: &Expr) -> Expr {
    Expr::new(ExprKind::Infix(op, Box::new(a.clone()), Box::new(b.clone())), a.span)
}

/// `[f |-> e, ..].f` is `e`.
fn project_fields(expr: &Expr) -> Expr {
    let expr = map_expr_children_mut(expr, &mut project_fields);
    if let ExprKind::FieldAccess(base, field) = &expr.kind
        && let ExprKind::RecordLit(fields) = &base.kind
        && let Some((_, value)) = fields.iter().find(|(k, _)| k == field)
    {
        return value.clone();
    }
    expr
}

/// Replaces `@` with the value an `EXCEPT` updates.
fn replace_at(expr: &Expr, old: &Expr) -> Expr {
    match &expr.kind {
        ExprKind::PrevFuncVal => old.clone(),
        // An inner `EXCEPT` has an `@` of its own.
        ExprKind::Except { .. } => expr.clone(),
        _ => map_expr_children_mut(expr, &mut |child| replace_at(child, old)),
    }
}

/// The names `expr` binds in its parts.
fn bound_names(expr: &Expr) -> Vec<String> {
    let of = |bounds: &[QuantBound]| {
        bounds.iter().flat_map(|b| &b.pats).flat_map(BoundPat::names).map(String::from).collect()
    };
    match &expr.kind {
        ExprKind::Quant { bounds, .. }
        | ExprKind::SetMap { bounds, .. }
        | ExprKind::FuncLit { bounds, .. } => of(bounds),
        ExprKind::SetFilter { bound, .. } => of(std::slice::from_ref(&**bound)),
        ExprKind::UnboundedQuant { vars, .. } | ExprKind::TemporalQuant { vars, .. } => {
            vars.clone()
        }
        ExprKind::Lambda { params, .. } => params.clone(),
        ExprKind::Choose { pat, .. } => pat.names().into_iter().map(String::from).collect(),
        ExprKind::Let { defs, .. } => defs.iter().map(|d| d.name.clone()).collect(),
        _ => Vec::new(),
    }
}
