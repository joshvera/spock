//! What a type invariant says beyond `State`'s types.
//!
//! Spock checks `State`'s field types on every state, so a conjunct of `TypeOK` can be left out when
//! the field's type admits nothing outside the conjunct's set. Inference often picks a wider type
//! (`Int` for `Ballot`, one enum for two string sets), and then the difference has to be checked.
//! [`Emitter::member`] compares a type with a TLA+ set and returns that difference.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::{Emitter, Scope, collect_referenced_ops, flatten_cart_prod};
use crate::action::{free_idents, primed_refs, subst_expr};
use crate::ast::*;
use crate::cfg::{AssignKind, CfgVal};
use crate::infer::{Ty, is_type_invariant_name, split_conjuncts, to_snake};
use crate::parse::map_expr_children_mut;

/// Sets with more elements than this are compared by shape instead of element by element.
const MAX_ELEMENTS: i64 = 1 << 16;

/// Definitions unfolded before a set is given up on (recursive operators never bottom out).
const MAX_UNFOLD: usize = 32;

/// Whether every value of a type is in a set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Check {
    /// The type already guarantees it.
    Yes,
    /// No value of the type is in the set.
    No,
    /// It depends on the value: a Spock Boolean expression.
    If(String),
}

impl Check {
    pub(super) fn render(self) -> String {
        match self {
            Check::Yes => "true".into(),
            Check::No => "false".into(),
            Check::If(s) => s,
        }
    }

    fn and(self, other: Check) -> Check {
        match (self, other) {
            (Check::No, _) | (_, Check::No) => Check::No,
            (Check::Yes, c) | (c, Check::Yes) => c,
            (Check::If(a), Check::If(b)) => Check::If(format!("{a} && {b}")),
        }
    }

    fn or(self, other: Check) -> Check {
        match (self, other) {
            (Check::Yes, _) | (_, Check::Yes) => Check::Yes,
            (Check::No, c) | (c, Check::No) => c,
            (Check::If(a), Check::If(b)) => Check::If(format!("({a} || {b})")),
        }
    }

    pub(super) fn not(self) -> Check {
        match self {
            Check::Yes => Check::No,
            Check::No => Check::Yes,
            Check::If(s) => Check::If(format!("!({s})")),
        }
    }

    /// `all {binder} in {domain} { self }`.
    fn for_all(self, binder: &str, domain: &str) -> Check {
        match self {
            Check::Yes => Check::Yes,
            c => Check::If(format!("all {binder} in {domain} {{ {} }}", c.render())),
        }
    }
}

/// An element of a set whose elements are known from the module and the `.cfg`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Lit {
    Bool(bool),
    Int(i64),
    Str(String),
    /// A model value.
    Atom(String),
    /// A constant that became `None` (`NoNode`).
    Nil,
}

type Lits = BTreeSet<Lit>;

/// The fields of a record value: TLA+ name, Spock expression and type.
type RecordFields = Vec<(String, String, Ty)>;

impl<'a> Emitter<'a> {
    /// Find the type invariants (and `Init`) that `State`'s types imply entirely.
    pub(super) fn find_covered_type_invariants(&mut self) {
        self.total_vars = self.find_total_vars();
        let init = self.spec.init_op.clone();
        let defs: Vec<&'a OpDef> = self
            .module
            .defs
            .iter()
            .filter(|d| {
                d.params.is_empty()
                    && (is_type_invariant_name(&d.name) || init.as_ref() == Some(&d.name))
            })
            .collect();
        for def in defs {
            if self.is_covered(def, 0) {
                self.covered_type_invariants.insert(def.name.clone());
            } else if is_type_invariant_name(&def.name) {
                let refs = self.type_invariant_refs(def);
                self.type_invariant_refs.insert(def.name.clone(), refs);
            }
        }
    }

    /// The operators that `emit_type_invariant` leaves in `def`'s body.
    fn type_invariant_refs(&mut self, def: &OpDef) -> HashSet<String> {
        let defs = self.defs_owned();
        let mut refs = HashSet::new();
        for c in split_conjuncts(&def.body) {
            match self.typing_conjunct(c) {
                Some(check) => {
                    let code = check.render();
                    let words: HashSet<&str> =
                        code.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
                    refs.extend(
                        self.op_names
                            .iter()
                            .filter(|(_, name)| words.contains(name.as_str()))
                            .map(|(op, _)| op.clone()),
                    );
                }
                None => collect_referenced_ops(c, &defs, &mut refs),
            }
        }
        refs
    }

    fn is_covered(&mut self, def: &OpDef, depth: usize) -> bool {
        depth < MAX_UNFOLD
            && split_conjuncts(&def.body).into_iter().all(|c| {
                if let ExprKind::Ident(name) = &c.kind
                    && is_type_invariant_name(name)
                    && let Some(&sub) = self.defs.get(name.as_str())
                {
                    return self.is_covered(sub, depth + 1);
                }
                self.typing_conjunct(c) == Some(Check::Yes)
            })
    }

    /// The body of a type invariant, without what `State`'s types imply.
    pub(super) fn emit_type_invariant(&mut self, def: &OpDef, scope: &Scope) -> String {
        self.next_binder = 0;
        let mut parts = Vec::new();
        for c in split_conjuncts(&def.body) {
            let part = match self.typing_conjunct(c) {
                Some(check) => check.render(),
                None => self.emit_expr(c, scope, Some(&Ty::Bool)),
            };
            if part.contains("/* TODO") {
                self.unsupported_errors.push(format!(
                    "`{}` at line {} compares with a set that has no Spock translation",
                    def.name,
                    c.span.line + 1
                ));
            }
            if part != "true" {
                parts.push(part);
            }
        }
        if parts.is_empty() { "true".into() } else { parts.join(" && ") }
    }

    /// `v \in S` or `v \subseteq S` for a state variable `v`; `None` for any other conjunct, or when
    /// `S` can't be compared with `v`'s type.
    fn typing_conjunct(&mut self, conjunct: &Expr) -> Option<Check> {
        let ExprKind::Infix(op @ (InfixOp::In | InfixOp::SubsetEq), lhs, set) = &conjunct.kind
        else {
            return None;
        };
        let ExprKind::Ident(var) = &lhs.kind else {
            return None;
        };
        let ty = self.env.vars.get(var)?.clone();
        let scope = Scope::new(true);
        let elements = if matches!(op, InfixOp::SubsetEq) {
            Some((**set).clone())
        } else {
            match self.resolve_set(set).kind {
                ExprKind::Prefix(PrefixOp::Powerset, elements) => Some(*elements),
                _ => None,
            }
        };
        if let Some(split) = self.split_vars.get(var).cloned() {
            let elements = elements?;
            let mut all = Check::Yes;
            for (tag, bucket) in &split.tags {
                let field = format!("self.{}", bucket.field_name);
                let tag = Some((split.tag_field.as_str(), tag.as_str()));
                let check = if bucket.struct_name.is_some() {
                    let m = self.fresh_binder();
                    let fields = record_fields(&m, &bucket.fields);
                    self.record_member(&fields, tag, &elements, &scope)?.for_all(&m, &field)
                } else {
                    match self.record_member(&vec![], tag, &elements, &scope)? {
                        Check::No => Check::If(format!("!{field}")),
                        check => check,
                    }
                };
                all = all.and(check);
            }
            return Some(all);
        }
        let value = format!("self.{}", self.var_names[var]);
        if let Some(elements) = elements {
            return self.subset(&value, &ty, &elements, &scope);
        }
        let total = self.total_vars.contains(var);
        self.member_of(&value, &ty, set, &scope, total)
    }

    /// Whether `value`, of type `ty`, is in `set`. `None` when they can't be compared.
    pub(super) fn member(
        &mut self,
        value: &str,
        ty: &Ty,
        set: &Expr,
        scope: &Scope,
    ) -> Option<Check> {
        self.member_of(value, ty, set, scope, false)
    }

    /// `total` says that every map inside `value` has its whole key type as its domain.
    fn member_of(
        &mut self,
        value: &str,
        ty: &Ty,
        set: &Expr,
        scope: &Scope,
        total: bool,
    ) -> Option<Check> {
        let ty = &self.env.resolve_alias(ty);
        let written = set;
        let set = &self.resolve_set(set);

        if let Ty::Option(inner) = ty {
            let (nil, rest) = self.split_nil(set);
            let none = if nil { Check::Yes } else { Check::No };
            let x = self.fresh_binder();
            let some = match rest {
                Some(rest) => self.member_of(&x, inner, &rest, scope, total)?,
                None => Check::No,
            };
            return Some(match (none, some) {
                (Check::Yes, Check::Yes) => Check::Yes,
                (Check::No, Check::No) => Check::No,
                (Check::Yes, Check::No) => Check::If(format!("{value} == None")),
                (Check::No, Check::Yes) => Check::If(format!("{value} != None")),
                (none, some) => Check::If(format!(
                    "(match {value} {{ None => {}, Some({x}) => {} }})",
                    none.render(),
                    some.render()
                )),
            });
        }
        if let Ty::Sum(name) = ty {
            let sum = self.env.sums.get(name)?.clone();
            let mut arms = Vec::new();
            for (ctor, payload) in &sum.variants {
                let x = self.fresh_binder();
                let check = self.member_of(&x, payload, set, scope, total)?;
                arms.push((format!("{} {{ val: {x} }}", self.env.format_ctor(name, ctor)), check));
            }
            return Some(match_arms(value, arms));
        }

        if let Some(wanted) = self.set_lits(set, 0) {
            if let Some(possible) = self.ty_lits(ty) {
                if possible.is_subset(&wanted) {
                    return Some(Check::Yes);
                }
                if possible.is_disjoint(&wanted) {
                    return Some(Check::No);
                }
                if let Ty::Enum(name) = ty {
                    let variants = &self.env.enums.get(name)?.variants;
                    let allowed: Vec<String> = variants
                        .iter()
                        .filter(|(raw, _)| wanted.contains(&Lit::Str(raw.clone())))
                        .map(|(_, v)| format!("{value} == {}", self.env.format_ctor(name, v)))
                        .collect();
                    return Some(any_of(allowed));
                }
            }
            if ty.is_int_like() {
                return Some(int_member(value, &wanted));
            }
            if matches!(ty, Ty::Str) {
                let tests = wanted
                    .iter()
                    .filter_map(|l| match l {
                        Lit::Str(s) => Some(format!("{value} == {s:?}")),
                        _ => None,
                    })
                    .collect();
                return Some(any_of(tests));
            }
        }

        match &set.kind {
            ExprKind::IntSet if ty.is_int_like() => return Some(Check::Yes),
            ExprKind::NatSet if ty.is_int_like() => {
                let nonnegative =
                    matches!(ty, Ty::Nat) || self.ty_range(ty).is_some_and(|(lo, _)| lo >= 0);
                return Some(if nonnegative {
                    Check::Yes
                } else {
                    Check::If(format!("{value} >= 0"))
                });
            }
            ExprKind::StrSet => {
                return matches!(ty, Ty::Str | Ty::Enum(_)).then_some(Check::Yes);
            }
            ExprKind::Infix(InfixOp::Range, lo, hi) if ty.is_int_like() => {
                let lo = self.emit_expr(lo, scope, Some(&Ty::Int));
                let hi = self.emit_expr(hi, scope, Some(&Ty::Int));
                if let Ty::Range { lo: tlo, hi: thi, inclusive: true } = ty
                    && (tlo, thi) == (&lo, &hi)
                {
                    return Some(Check::Yes);
                }
                return Some(Check::If(format!("{lo} <= {value} && {value} <= {hi}")));
            }
            ExprKind::Infix(InfixOp::Cup, a, b) if !matches!(ty, Ty::TaggedEnum(_)) => {
                let a = self.member_of(value, ty, a, scope, total)?;
                let b = self.member_of(value, ty, b, scope, total)?;
                return Some(a.or(b));
            }
            ExprKind::Infix(InfixOp::Cap, a, b) => {
                let a = self.member_of(value, ty, a, scope, total)?;
                let b = self.member_of(value, ty, b, scope, total)?;
                return Some(a.and(b));
            }
            ExprKind::Infix(InfixOp::SetMinus, a, b) => {
                let a = self.member_of(value, ty, a, scope, total)?;
                let b = self.member_of(value, ty, b, scope, total)?;
                return Some(a.and(b.not()));
            }
            ExprKind::SetFilter { bound, filter } => {
                if let [BoundPat::Ident(x)] = bound.pats.as_slice() {
                    let base = self.member_of(value, ty, &bound.domain, scope, total)?;
                    let mut inner = scope.clone();
                    inner.locals.insert(x.clone(), value.to_string());
                    inner.local_tys.insert(x.clone(), ty.clone());
                    let filter = self.emit_expr(filter, &inner, Some(&Ty::Bool));
                    return Some(base.and(Check::If(format!("({filter})"))));
                }
            }
            ExprKind::Prefix(PrefixOp::Powerset, elements) => {
                let Ty::Set(elem) = ty else { return None };
                return self.subset(value, &Ty::Set(elem.clone()), elements, scope);
            }
            ExprKind::Apply { callee, args } if is_ident(callee, "Seq") && args.len() == 1 => {
                let Ty::Seq(elem) = ty else { return None };
                return self.elements_member(value, elem, &args[0], scope);
            }
            // `UNION {[1..n -> S] : n \in Lengths}`: sequences of bounded length.
            ExprKind::Prefix(PrefixOp::Union, family) => {
                if let Ty::Seq(elem) = ty
                    && let ExprKind::SetMap { expr, bounds } = &family.kind
                    && let ExprKind::FuncSet { domain, codomain } = &expr.kind
                    && let [QuantBound { pats, domain: lengths }] = bounds.as_slice()
                    && let [BoundPat::Ident(n)] = pats.as_slice()
                    && let ExprKind::Infix(InfixOp::Range, lo, hi) = &domain.kind
                    && matches!(lo.kind, ExprKind::Int(1))
                    && is_ident(hi, n)
                {
                    let len =
                        self.member_of(&format!("{value}.len()"), &Ty::Int, lengths, scope, false)?;
                    let elements = self.elements_member(value, elem, codomain, scope)?;
                    return Some(len.and(elements));
                }
            }
            ExprKind::FuncSet { domain, codomain } => match ty {
                Ty::Map(key, val) => {
                    let keys = if total && self.is_whole_type(domain, key) {
                        Check::Yes
                    } else {
                        let domain = self.emit_set_value(domain, scope);
                        if domain.contains("/* TODO") {
                            return None;
                        }
                        Check::If(format!("{value}.keys() == ({domain})"))
                    };
                    let k = self.fresh_binder();
                    let values =
                        self.member_of(&format!("{value}[{k}]"), val, codomain, scope, total)?;
                    return Some(keys.and(values.for_all(&k, &format!("{value}.keys()"))));
                }
                Ty::Seq(elem) => {
                    let ExprKind::Infix(InfixOp::Range, lo, hi) = &self.resolve_set(domain).kind
                    else {
                        return None;
                    };
                    if !matches!(lo.kind, ExprKind::Int(1)) {
                        return None;
                    }
                    let hi = self.emit_expr(hi, scope, Some(&Ty::Int));
                    let elements = self.elements_member(value, elem, codomain, scope)?;
                    return Some(Check::If(format!("{value}.len() == {hi}")).and(elements));
                }
                _ => return None,
            },
            ExprKind::Infix(InfixOp::CartProd, _, _) => {
                let mut factors = Vec::new();
                flatten_cart_prod(set, &mut factors);
                let Ty::Tuple(tys) = ty else { return None };
                if tys.len() != factors.len() {
                    return None;
                }
                let mut all = Check::Yes;
                for (i, (t, factor)) in tys.iter().zip(factors).enumerate() {
                    all = all.and(self.member_of(
                        &format!("{value}.{i}"),
                        t,
                        factor,
                        scope,
                        total,
                    )?);
                }
                return Some(all);
            }
            _ => {}
        }

        match ty {
            Ty::Struct(name) => {
                let fields = record_fields(value, &self.env.structs.get(name)?.fields);
                self.record_member(&fields, None, set, scope)
            }
            Ty::TaggedEnum(name) => {
                let te = self.env.tagged_enums.get(name)?.clone();
                let mut arms = Vec::new();
                for v in &te.variants {
                    let binders: Vec<(String, String, Ty)> = v
                        .fields
                        .iter()
                        .map(|(f, t)| (f.clone(), self.fresh_binder(), t.clone()))
                        .collect();
                    let tag = Some((te.tag_field.as_str(), v.tla_tag.as_str()));
                    let check = self.record_member(&binders, tag, set, scope)?;
                    let ctor = self.env.format_ctor(name, &v.ctor_name);
                    let pat = if binders.is_empty() {
                        ctor
                    } else {
                        let fs: Vec<String> = binders
                            .iter()
                            .map(|(f, b, _)| format!("{}: {b}", to_snake(f)))
                            .collect();
                        format!("{ctor} {{ {} }}", fs.join(", "))
                    };
                    arms.push((pat, check));
                }
                Some(match_arms(value, arms))
            }
            // Building a set of collections can be exponential; `emit_infix` knows shapes to avoid it.
            Ty::Map(..) | Ty::Set(_) | Ty::Seq(_) => None,
            _ => {
                // The set as written: its name may be a `const`, and its elements may have none.
                let set = self.emit_set_value(written, scope);
                (!set.contains("/* TODO")).then(|| Check::If(format!("{value} in ({set})")))
            }
        }
    }

    /// Whether `value`, of type `ty`, is a subset of `elements`.
    fn subset(&mut self, value: &str, ty: &Ty, elements: &Expr, scope: &Scope) -> Option<Check> {
        let Ty::Set(elem) = self.env.resolve_alias(ty) else {
            return None;
        };
        let x = self.fresh_binder();
        Some(self.member(&x, &elem, elements, scope)?.for_all(&x, value))
    }

    /// Whether every element of the sequence `value` is in `set`.
    fn elements_member(
        &mut self,
        value: &str,
        elem: &Ty,
        set: &Expr,
        scope: &Scope,
    ) -> Option<Check> {
        let x = self.fresh_binder();
        let check = self.member(&x, elem, set, scope)?;
        Some(check.for_all(&x, &format!("{value}.elements()")))
    }

    /// Whether the record with these fields, and this tag (field, value) if any, is in `set`.
    fn record_member(
        &mut self,
        fields: &RecordFields,
        tag: Option<(&str, &str)>,
        set: &Expr,
        scope: &Scope,
    ) -> Option<Check> {
        let set = self.resolve_set(set);
        match &set.kind {
            ExprKind::Infix(InfixOp::Cup, a, b) => {
                let a = self.record_member(fields, tag, a, scope)?;
                let b = self.record_member(fields, tag, b, scope)?;
                Some(a.or(b))
            }
            ExprKind::SetLit(items) => {
                let mut any = Check::No;
                for item in items {
                    let ExprKind::RecordLit(fs) = &self.resolve_set(item).kind else {
                        return None;
                    };
                    let singletons = fs
                        .iter()
                        .map(|(f, v)| {
                            let one = ExprKind::SetLit(vec![v.clone()]);
                            (f.clone(), Expr::new(one, v.span))
                        })
                        .collect();
                    let one = Expr::new(ExprKind::RecordSet(singletons), item.span);
                    any = any.or(self.record_member(fields, tag, &one, scope)?);
                }
                Some(any)
            }
            ExprKind::RecordSet(sets) => {
                if sets.len() != fields.len() + usize::from(tag.is_some()) {
                    return Some(Check::No);
                }
                let mut all = Check::Yes;
                for (name, field_set) in sets {
                    if let Some((tag_field, tag)) = tag
                        && name == tag_field
                    {
                        let tags = self.set_lits(field_set, 0)?;
                        if !tags.contains(&Lit::Str(tag.to_string())) {
                            return Some(Check::No);
                        }
                        continue;
                    }
                    let Some((_, value, ty)) = fields.iter().find(|(f, _, _)| f == name) else {
                        return Some(Check::No);
                    };
                    all = all.and(self.member(value, ty, field_set, scope)?);
                }
                Some(all)
            }
            ExprKind::SetMap { .. } => {
                let records = self.image_as_record_set(&set)?;
                self.record_member(fields, tag, &records, scope)
            }
            _ => None,
        }
    }

    /// `{[f |-> x, g |-> e] : x \in S}` as `[f : S, g : {e}]`, when each bound name is the whole value
    /// of one field and appears nowhere else.
    fn image_as_record_set(&self, set: &Expr) -> Option<Expr> {
        let ExprKind::SetMap { expr, bounds } = &set.kind else {
            return None;
        };
        let record = self.resolve_set(expr);
        let ExprKind::RecordLit(fields) = &record.kind else {
            return None;
        };
        let mut domains = HashMap::new();
        for b in bounds {
            for p in &b.pats {
                let BoundPat::Ident(x) = p else { return None };
                domains.insert(x.as_str(), &b.domain);
            }
        }
        let mut sets = Vec::new();
        for (field, value) in fields {
            let field_set = match &value.kind {
                ExprKind::Ident(x) if domains.contains_key(x.as_str()) => {
                    domains.remove(x.as_str())?.clone()
                }
                _ => {
                    let mut names = HashSet::new();
                    free_idents(value, &mut names);
                    if bounds
                        .iter()
                        .flat_map(|b| &b.pats)
                        .flat_map(BoundPat::names)
                        .any(|x| names.contains(x))
                    {
                        return None;
                    }
                    Expr::new(ExprKind::SetLit(vec![value.clone()]), value.span)
                }
            };
            sets.push((field.clone(), field_set));
        }
        // An unused bound name could range over an empty set.
        domains.is_empty().then(|| Expr::new(ExprKind::RecordSet(sets), set.span))
    }

    /// Split a set into whether it holds a `None` constant, and the rest of it.
    fn split_nil(&self, set: &Expr) -> (bool, Option<Expr>) {
        let written = set;
        let set = self.resolve_set(set);
        let is_nil =
            |e: &Expr| matches!(&e.kind, ExprKind::Ident(n) if self.env.sentinels.contains_key(n));
        match &set.kind {
            ExprKind::Infix(InfixOp::Cup, a, b) => {
                let (nil_a, a) = self.split_nil(a);
                let (nil_b, b) = self.split_nil(b);
                let rest = match (a, b) {
                    (Some(a), Some(b)) => Some(Expr::new(
                        ExprKind::Infix(InfixOp::Cup, Box::new(a), Box::new(b)),
                        set.span,
                    )),
                    (a, b) => a.or(b),
                };
                (nil_a || nil_b, rest)
            }
            ExprKind::SetLit(items) if items.iter().any(is_nil) => {
                let rest: Vec<Expr> = items.iter().filter(|e| !is_nil(e)).cloned().collect();
                let rest = (!rest.is_empty()).then(|| Expr::new(ExprKind::SetLit(rest), set.span));
                (true, rest)
            }
            _ => (false, Some(written.clone())),
        }
    }

    /// Unfold constants, `.cfg` overrides and operators until the set's own shape shows.
    fn resolve_set(&self, set: &Expr) -> Expr {
        let mut cur = set.clone();
        for _ in 0..MAX_UNFOLD {
            let next = match &cur.kind {
                ExprKind::Ident(n) if !self.var_set.contains(n.as_str()) => self.unfold(n, &[]),
                ExprKind::Apply { callee, args } => match &callee.kind {
                    ExprKind::Ident(n) => self.unfold(n, args),
                    _ => None,
                },
                ExprKind::NatSet => self.unfold("Nat", &[]),
                ExprKind::IntSet => self.unfold("Int", &[]),
                ExprKind::ConjList(xs) | ExprKind::DisjList(xs) if xs.len() == 1 => {
                    Some(xs[0].clone())
                }
                // `UNION {A, B}` is `A \cup B`.
                ExprKind::Prefix(PrefixOp::Union, sets) => match &sets.kind {
                    ExprKind::SetLit(xs) => xs.iter().cloned().reduce(|a, b| {
                        let span = a.span;
                        Expr::new(ExprKind::Infix(InfixOp::Cup, Box::new(a), Box::new(b)), span)
                    }),
                    _ => None,
                },
                ExprKind::Let { defs, body } if defs.iter().all(|d| d.params.is_empty()) => {
                    // Later definitions may use earlier ones, so substitute from the last.
                    Some(defs.iter().rev().fold((**body).clone(), |e, d| {
                        subst_expr(&e, &HashMap::from([(d.name.clone(), d.body.clone())]))
                    }))
                }
                _ => None,
            };
            match next {
                Some(next) => cur = next,
                None => break,
            }
        }
        cur
    }

    fn unfold(&self, name: &str, args: &[Expr]) -> Option<Expr> {
        if self.env.sentinels.contains_key(name) {
            return None;
        }
        let target = match self.cfg.constants.iter().find(|a| a.name == name).map(|a| &a.kind) {
            Some(AssignKind::Value(_)) => return None,
            Some(AssignKind::Override(target)) => target.as_str(),
            None => name,
        };
        let def = self.defs.get(target)?;
        if def.is_recursive || def.params.len() != args.len() {
            return None;
        }
        let bindings =
            def.params.iter().map(|p| p.name.clone()).zip(args.iter().cloned()).collect();
        Some(subst_expr(&def.body, &bindings))
    }

    /// The elements of a set, when the module and the `.cfg` fix them.
    fn set_lits(&self, set: &Expr, depth: usize) -> Option<Lits> {
        if depth > MAX_UNFOLD {
            return None;
        }
        let set = self.resolve_set(set);
        match &set.kind {
            ExprKind::Ident(n) => match self.cfg_value(n)? {
                CfgVal::Set(items) => items.iter().map(cfg_lit).collect(),
                _ => None,
            },
            ExprKind::BoolSet => Some([Lit::Bool(false), Lit::Bool(true)].into()),
            ExprKind::SetLit(items) => items.iter().map(|e| self.lit(e)).collect(),
            ExprKind::Infix(InfixOp::Range, lo, hi) => {
                int_lits(self.eval_int(lo, 0)?, self.eval_int(hi, 0)?)
            }
            ExprKind::Infix(op @ (InfixOp::Cup | InfixOp::Cap | InfixOp::SetMinus), a, b) => {
                let a = self.set_lits(a, depth + 1)?;
                let b = self.set_lits(b, depth + 1)?;
                Some(match op {
                    InfixOp::Cup => &a | &b,
                    InfixOp::Cap => &a & &b,
                    _ => &a - &b,
                })
            }
            _ => None,
        }
    }

    fn lit(&self, expr: &Expr) -> Option<Lit> {
        let expr = self.resolve_set(expr);
        match &expr.kind {
            ExprKind::Bool(b) => Some(Lit::Bool(*b)),
            ExprKind::Str(s) => Some(Lit::Str(s.clone())),
            ExprKind::Ident(n) if self.env.sentinels.contains_key(n) => Some(Lit::Nil),
            ExprKind::Ident(n) => cfg_lit(self.cfg_value(n)?),
            _ => self.eval_int(&expr, 0).map(Lit::Int),
        }
    }

    fn cfg_value(&self, name: &str) -> Option<&'a CfgVal> {
        self.cfg.constants.iter().find(|a| a.name == name).and_then(|a| match &a.kind {
            AssignKind::Value(v) => Some(v),
            AssignKind::Override(_) => None,
        })
    }

    fn eval_int(&self, expr: &Expr, depth: usize) -> Option<i64> {
        if depth > MAX_UNFOLD {
            return None;
        }
        let expr = self.resolve_set(expr);
        match &expr.kind {
            ExprKind::Int(n) => Some(*n),
            ExprKind::Ident(n) => match self.cfg_value(n)? {
                CfgVal::Int(k) => Some(*k),
                _ => None,
            },
            ExprKind::Prefix(PrefixOp::Neg, e) => self.eval_int(e, depth + 1)?.checked_neg(),
            ExprKind::Infix(op, a, b) => {
                let a = self.eval_int(a, depth + 1)?;
                let b = self.eval_int(b, depth + 1)?;
                match op {
                    InfixOp::Add => a.checked_add(b),
                    InfixOp::Sub => a.checked_sub(b),
                    InfixOp::Mul => a.checked_mul(b),
                    _ => None,
                }
            }
            ExprKind::Apply { callee, args }
                if is_ident(callee, "Cardinality") && args.len() == 1 =>
            {
                i64::try_from(self.set_lits(&args[0], depth + 1)?.len()).ok()
            }
            _ => None,
        }
    }

    /// The values of a finite type of literals.
    fn ty_lits(&self, ty: &Ty) -> Option<Lits> {
        match self.env.resolve_alias(ty) {
            Ty::Bool => Some([Lit::Bool(false), Lit::Bool(true)].into()),
            Ty::Enum(name) => {
                let def = self.env.enums.get(&name)?;
                Some(def.variants.iter().map(|(raw, _)| Lit::Str(raw.clone())).collect())
            }
            Ty::Atom(name) => {
                let info = self.env.atom_types.values().find(|i| i.spock_name == name)?;
                if info.model_atoms.is_empty() {
                    return None;
                }
                info.model_atoms.iter().map(|a| self.atom_lit(&name, a)).collect()
            }
            ty @ Ty::Range { .. } => {
                let (lo, hi) = self.ty_range(&ty)?;
                int_lits(lo, hi)
            }
            _ => None,
        }
    }

    /// The TLA+ value behind an atom of type `ty`: atoms that would clash with a `const` are renamed
    /// to `<name>_atom`, and so are strings that joined an atom type.
    fn atom_lit(&self, ty: &str, atom: &str) -> Option<Lit> {
        let Some(base) = atom.strip_suffix("_atom") else {
            return Some(Lit::Atom(atom.to_string()));
        };
        let mut found: Vec<Lit> = self
            .env
            .str_atom_members
            .iter()
            .filter(|(raw, (t, _))| t == ty && raw.to_ascii_lowercase() == base)
            .map(|(raw, _)| Lit::Str(raw.clone()))
            .collect();
        let mut values = HashSet::new();
        for a in &self.cfg.constants {
            if let AssignKind::Value(v) = &a.kind {
                model_values(v, &mut values);
            }
        }
        found.extend(
            values.into_iter().filter(|v| *v == atom || v.to_lowercase() == base).map(Lit::Atom),
        );
        if found.len() == 1 { found.pop() } else { None }
    }

    /// The bounds of a range type, both included.
    fn ty_range(&self, ty: &Ty) -> Option<(i64, i64)> {
        let Ty::Range { lo, hi, inclusive } = ty else {
            return None;
        };
        let lo = self.eval_bound(lo)?;
        let hi = self.eval_bound(hi)?;
        Some((lo, if *inclusive { hi } else { hi.checked_sub(1)? }))
    }

    /// Evaluate a rendered range bound such as `2 * N - 1`.
    fn eval_bound(&self, bound: &str) -> Option<i64> {
        let mut sum = 0i64;
        let mut sign = 1i64;
        let mut product: Option<i64> = None;
        let mut tokens = bound.split_whitespace().peekable();
        while let Some(token) = tokens.next() {
            let value = match token.parse::<i64>() {
                Ok(n) => n,
                Err(_) => {
                    let c = self.env.consts.values().find(|c| c.spock_name == token)?;
                    self.eval_int(
                        &Expr::new(ExprKind::Ident(c.tla_name.clone()), Span::default()),
                        0,
                    )?
                }
            };
            let term = product.unwrap_or(1).checked_mul(value)?;
            match tokens.next() {
                Some("*") => {
                    tokens.peek()?;
                    product = Some(term);
                    continue;
                }
                Some(op @ ("+" | "-")) => {
                    tokens.peek()?;
                    sum = sum.checked_add(sign.checked_mul(term)?)?;
                    sign = if op == "+" { 1 } else { -1 };
                    product = None;
                }
                Some(_) => return None,
                None => return sum.checked_add(sign.checked_mul(term)?),
            }
        }
        None
    }

    /// Whether `set` holds exactly the values of `ty`.
    fn is_whole_type(&self, set: &Expr, ty: &Ty) -> bool {
        let ty = self.env.resolve_alias(ty);
        let set = self.resolve_set(set);
        if let Ty::Tuple(tys) = &ty {
            let mut factors = Vec::new();
            match pairs_domains(&set) {
                Some(domains) => factors = domains,
                None => flatten_cart_prod(&set, &mut factors),
            }
            return tys.len() == factors.len()
                && tys.iter().zip(factors).all(|(t, f)| self.is_whole_type(f, t));
        }
        self.ty_lits(&ty).is_some_and(|all| self.set_lits(&set, 0) == Some(all))
    }

    /// State variables whose maps always have their whole key type as domain: `Init` sets them so,
    /// and every primed use in the module keeps them so.
    fn find_total_vars(&self) -> HashSet<String> {
        let Some(init) = self.spec.init_op.as_ref().and_then(|n| self.defs.get(n.as_str())) else {
            return HashSet::new();
        };
        let mut init_conjuncts = Vec::new();
        self.expand_init_conjuncts_owned(&init.body, &mut init_conjuncts);
        let mut updates = Vec::new();
        let mut untracked = HashSet::new();
        for def in &self.module.defs {
            self.collect_updates(&def.body, &mut updates, &mut untracked);
        }
        let mut total: HashSet<String> =
            self.module.variables.iter().filter(|v| !untracked.contains(*v)).cloned().collect();
        loop {
            let keep: HashSet<String> = total
                .iter()
                .filter(|v| {
                    let Some(ty) = self.env.vars.get(*v) else {
                        return false;
                    };
                    let preserves = |set: bool, rhs: &Expr| {
                        if set {
                            self.is_total_set(rhs, ty, &total, 0)
                        } else {
                            self.is_total(rhs, ty, &total, 0)
                        }
                    };
                    init_conjuncts.iter().any(|c| match &c.kind {
                        ExprKind::Infix(op @ (InfixOp::Eq | InfixOp::In), lhs, rhs) => {
                            is_ident(lhs, v) && preserves(matches!(op, InfixOp::In), rhs)
                        }
                        _ => false,
                    }) && updates.iter().all(|(u, set, rhs)| u != *v || preserves(*set, rhs))
                })
                .cloned()
                .collect();
            if keep.len() == total.len() {
                return total;
            }
            total = keep;
        }
    }

    /// Collect every `v' = e` and `v' \in S` in `expr`, and the variables primed in any other way
    /// that could give them a value.
    fn collect_updates(
        &self,
        expr: &Expr,
        updates: &mut Vec<(String, bool, Expr)>,
        untracked: &mut HashSet<String>,
    ) {
        if let ExprKind::Infix(op @ (InfixOp::Eq | InfixOp::In), lhs, rhs) = &expr.kind {
            if let ExprKind::Postfix(PostfixOp::Prime, v) = &lhs.kind
                && let ExprKind::Ident(v) = &v.kind
                && self.var_set.contains(v.as_str())
            {
                updates.push((v.clone(), matches!(op, InfixOp::In), (**rhs).clone()));
                self.collect_updates(rhs, updates, untracked);
                return;
            }
            // `<<a, b>>' = ...`, `<<a', b'>> = ...`
            if !matches!(lhs.kind, ExprKind::FuncApply { .. } | ExprKind::FieldAccess(..)) {
                primed_refs(lhs, untracked);
            }
        }
        if let ExprKind::Postfix(PostfixOp::Prime, e) = &expr.kind
            && !matches!(e.kind, ExprKind::Ident(_))
        {
            free_idents(e, untracked);
        }
        map_expr_children_mut(expr, &mut |c| {
            self.collect_updates(c, updates, untracked);
            c.clone()
        });
    }

    /// Whether every map inside the value of `expr`, of type `ty`, has its whole key type as domain,
    /// given that the variables in `total` do.
    fn is_total(&self, expr: &Expr, ty: &Ty, total: &HashSet<String>, depth: usize) -> bool {
        if depth > MAX_UNFOLD {
            return false;
        }
        if !self.has_map(ty, 0) {
            return true;
        }
        let depth = depth + 1;
        match &expr.kind {
            ExprKind::Ident(n) if self.var_set.contains(n.as_str()) => total.contains(n),
            ExprKind::Ident(n) => {
                self.unfold(n, &[]).is_some_and(|e| self.is_total(&e, ty, total, depth))
            }
            ExprKind::Apply { callee, args } => match &callee.kind {
                ExprKind::Ident(n) => {
                    self.unfold(n, args).is_some_and(|e| self.is_total(&e, ty, total, depth))
                }
                _ => false,
            },
            ExprKind::Postfix(PostfixOp::Prime, e) => self.is_total(e, ty, total, depth),
            ExprKind::If { then_br, else_br, .. } => {
                self.is_total(then_br, ty, total, depth) && self.is_total(else_br, ty, total, depth)
            }
            ExprKind::Case { arms, other } => {
                arms.iter().all(|(_, e)| self.is_total(e, ty, total, depth))
                    && other.as_ref().is_none_or(|e| self.is_total(e, ty, total, depth))
            }
            ExprKind::Let { body, .. } => self.is_total(body, ty, total, depth),
            ExprKind::FuncLit { bounds, body } => {
                let Ty::Map(key, val) = self.env.resolve_alias(ty) else {
                    return false;
                };
                let binders: usize = bounds.iter().map(|b| b.pats.len()).sum();
                let whole = match (bounds.as_slice(), &*key) {
                    ([b], key) if binders == 1 => self.is_whole_type(&b.domain, key),
                    (_, Ty::Tuple(tys)) if binders == tys.len() => bounds
                        .iter()
                        .flat_map(|b| b.pats.iter().map(|_| &b.domain))
                        .zip(tys)
                        .all(|(d, t)| self.is_whole_type(d, t)),
                    _ => false,
                };
                whole && self.is_total(body, &val, total, depth)
            }
            ExprKind::Except { base, updates } => {
                self.is_total(base, ty, total, depth)
                    && updates.iter().all(|u| {
                        self.type_at(ty, &u.path)
                            .is_some_and(|t| self.is_total(&u.value, &t, total, depth))
                    })
            }
            // `@` is part of a base that is already total.
            ExprKind::PrevFuncVal => true,
            ExprKind::RecordLit(fs) => match self.env.resolve_alias(ty) {
                Ty::Struct(name) => self.env.structs.get(&name).is_some_and(|sd| {
                    sd.fields.iter().all(|(f, t)| {
                        fs.iter()
                            .find(|(g, _)| g == f)
                            .is_some_and(|(_, e)| self.is_total(e, t, total, depth))
                    })
                }),
                _ => false,
            },
            _ => false,
        }
    }

    /// Whether every map inside the elements of `set`, of type `ty`, has its whole key type as domain.
    fn is_total_set(&self, set: &Expr, ty: &Ty, total: &HashSet<String>, depth: usize) -> bool {
        if depth > MAX_UNFOLD {
            return false;
        }
        if !self.has_map(ty, 0) {
            return true;
        }
        match (&self.resolve_set(set).kind, self.env.resolve_alias(ty)) {
            (ExprKind::FuncSet { domain, codomain }, Ty::Map(key, val)) => {
                self.is_whole_type(domain, &key)
                    && self.is_total_set(codomain, &val, total, depth + 1)
            }
            (ExprKind::SetLit(items), ty) => {
                items.iter().all(|e| self.is_total(e, &ty, total, depth + 1))
            }
            (ExprKind::SetFilter { bound, .. }, ty) => {
                self.is_total_set(&bound.domain, &ty, total, depth + 1)
            }
            _ => false,
        }
    }

    fn type_at(&self, ty: &Ty, path: &[ExceptStep]) -> Option<Ty> {
        let mut ty = self.env.resolve_alias(ty);
        for step in path {
            let next = match (step, &ty) {
                (ExceptStep::Index(_), Ty::Map(_, v)) => (**v).clone(),
                (ExceptStep::Index(_), Ty::Seq(v)) => (**v).clone(),
                (ExceptStep::Field(f), Ty::Struct(name)) => {
                    self.env.structs.get(name)?.fields.iter().find(|(g, _)| g == f)?.1.clone()
                }
                _ => return None,
            };
            ty = self.env.resolve_alias(&next);
        }
        Some(ty)
    }

    fn has_map(&self, ty: &Ty, depth: usize) -> bool {
        if depth > MAX_UNFOLD {
            return true;
        }
        let any = |tys: Vec<&Ty>| tys.into_iter().any(|t| self.has_map(t, depth + 1));
        match &self.env.resolve_alias(ty) {
            Ty::Map(..) => true,
            Ty::Set(t) | Ty::Seq(t) | Ty::Option(t) => self.has_map(t, depth + 1),
            Ty::Tuple(ts) => any(ts.iter().collect()),
            Ty::Struct(n) => self
                .env
                .structs
                .get(n)
                .is_none_or(|sd| any(sd.fields.iter().map(|(_, t)| t).collect())),
            Ty::TaggedEnum(n) => self.env.tagged_enums.get(n).is_none_or(|te| {
                any(te.variants.iter().flat_map(|v| v.fields.iter().map(|(_, t)| t)).collect())
            }),
            Ty::Sum(n) => self
                .env
                .sums
                .get(n)
                .is_none_or(|sd| any(sd.variants.iter().map(|(_, t)| t).collect())),
            _ => false,
        }
    }

    fn fresh_binder(&mut self) -> String {
        self.next_binder += 1;
        format!("_t{}", self.next_binder)
    }
}

fn is_ident(expr: &Expr, name: &str) -> bool {
    matches!(&expr.kind, ExprKind::Ident(n) if n == name)
}

/// The domains of `{<<x, y>> : x \in S, y \in T}`, which is `S \X T`.
fn pairs_domains(set: &Expr) -> Option<Vec<&Expr>> {
    let ExprKind::SetMap { expr, bounds } = &set.kind else {
        return None;
    };
    let ExprKind::TupleLit(items) = &expr.kind else {
        return None;
    };
    let binders: Vec<(&BoundPat, &Expr)> =
        bounds.iter().flat_map(|b| b.pats.iter().map(|p| (p, &b.domain))).collect();
    let same = items.len() == binders.len()
        && items
            .iter()
            .zip(&binders)
            .all(|(e, (p, _))| matches!(p, BoundPat::Ident(x) if is_ident(e, x)));
    same.then(|| binders.into_iter().map(|(_, d)| d).collect())
}

fn record_fields(value: &str, fields: &[(String, Ty)]) -> RecordFields {
    fields.iter().map(|(f, t)| (f.clone(), format!("{value}.{}", to_snake(f)), t.clone())).collect()
}

fn match_arms(value: &str, arms: Vec<(String, Check)>) -> Check {
    if arms.iter().all(|(_, c)| *c == Check::Yes) {
        return Check::Yes;
    }
    if arms.iter().all(|(_, c)| *c == Check::No) {
        return Check::No;
    }
    let arms: Vec<String> =
        arms.into_iter().map(|(pat, c)| format!("{pat} => {}", c.render())).collect();
    Check::If(format!("(match {value} {{ {} }})", arms.join(", ")))
}

fn any_of(mut tests: Vec<String>) -> Check {
    match tests.len() {
        0 => Check::No,
        1 => Check::If(tests.remove(0)),
        _ => Check::If(format!("({})", tests.join(" || "))),
    }
}

/// `value` is one of the integers in `wanted`, tested as ranges.
fn int_member(value: &str, wanted: &Lits) -> Check {
    let mut ranges: Vec<(i64, i64)> = Vec::new();
    for lit in wanted {
        let Lit::Int(n) = lit else { continue };
        match ranges.last_mut() {
            Some((_, hi)) if *hi + 1 == *n => *hi = *n,
            _ => ranges.push((*n, *n)),
        }
    }
    let tests: Vec<String> = ranges
        .into_iter()
        .map(|(lo, hi)| {
            if lo == hi {
                format!("{value} == {lo}")
            } else {
                format!("({lo} <= {value} && {value} <= {hi})")
            }
        })
        .collect();
    any_of(tests)
}

fn int_lits(lo: i64, hi: i64) -> Option<Lits> {
    (hi.checked_sub(lo)? < MAX_ELEMENTS).then(|| (lo..=hi).map(Lit::Int).collect())
}

fn cfg_lit(val: &CfgVal) -> Option<Lit> {
    match val {
        CfgVal::Int(n) => Some(Lit::Int(*n)),
        CfgVal::Bool(b) => Some(Lit::Bool(*b)),
        CfgVal::Str(s) => Some(Lit::Str(s.clone())),
        CfgVal::ModelValue(m) => Some(Lit::Atom(m.clone())),
        CfgVal::Set(_) => None,
    }
}

fn model_values(val: &CfgVal, out: &mut HashSet<String>) {
    match val {
        CfgVal::ModelValue(m) => {
            out.insert(m.clone());
        }
        CfgVal::Set(items) => items.iter().for_each(|v| model_values(v, out)),
        _ => {}
    }
}
