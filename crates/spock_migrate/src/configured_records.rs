//! Specialize a record constructor whose layout is selected by the model.
//! Both arms have already gone through parsing and root validation. Only
//! discard an arm consisting of well-scoped, first-order data values.

use crate::action::free_idents;
use crate::ast::{AssumeDecl, Expr, ExprKind, InfixOp, PrefixOp, QuantBound, TlaModule};
use crate::cfg::{AssignKind, CfgVal, TlcConfig};
use crate::parse::map_expr_children_mut;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(super) fn specialize<'a>(module: &'a TlaModule, cfg: &TlcConfig) -> Cow<'a, TlaModule> {
    let mut result = Cow::Borrowed(module);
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
        return result;
    }

    let mut pinned = BTreeSet::new();
    let globals: BTreeSet<_> =
        module.constants.iter().filter(|c| c.arity == 0).map(|c| &c.name).collect();
    for (index, def) in module.defs.iter().enumerate() {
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
            result.to_mut().assumes.push(AssumeDecl { name: None, expr, span });
        }
        result.to_mut().defs[index].body = (**live).clone();
    }
    result
}

// A shared carrier includes fixed atoms, so this fallback cannot apply
// type-wide symmetry reduction. Only recognize permutations of configured
// model-value sets, possibly filtered, or unions of those groups.
fn permutations(expr: &Expr, cfg: &TlcConfig) -> bool {
    use ExprKind::*;
    match &expr.kind {
        Apply { callee, args } if matches!(&callee.kind, Ident(n) if n == "Permutations") => {
            let [Expr { kind: Ident(set), .. }] = args.as_slice() else { return false };
            cfg.constants.iter().any(|c| {
                let AssignKind::Value(CfgVal::Set(xs)) = &c.kind else { return false };
                &c.name == set && xs.iter().all(|x| matches!(x, CfgVal::ModelValue(_)))
            })
        }
        Infix(InfixOp::Cup, a, b) => permutations(a, cfg) && permutations(b, cfg),
        SetFilter { bound, .. } => permutations(&bound.domain, cfg),
        _ => false,
    }
}

fn alternate_records(expr: &Expr) -> bool {
    let ExprKind::If { then_br, else_br, .. } = &expr.kind else { return false };
    matches!((&then_br.kind, &else_br.kind), (ExprKind::RecordLit(l), ExprKind::RecordLit(r)) if l.len() != r.len())
}

fn alternate_collections(expr: &Expr) -> bool {
    use ExprKind::*;
    let If { then_br, else_br, .. } = &expr.kind else { return false };
    matches!(
        (&then_br.kind, &else_br.kind),
        (SetLit(l), TupleLit(r)) | (TupleLit(l), SetLit(r)) if l.is_empty() && r.is_empty()
    )
}

pub(super) struct ConfiguredSlice {
    pub module: TlaModule,
    pub collection_layout: bool,
}

/// Retry inference for a single configured specification whose alternative
/// layouts pull in mutually incompatible helper operators.
pub(super) fn slice(module: &TlaModule, cfg: &TlcConfig) -> Option<ConfiguredSlice> {
    let spec = cfg.specification.as_ref()?;
    let collection = module.defs.iter().any(|d| alternate_collections(&d.body));
    if let Some(sym) = &cfg.symmetry {
        let def = module.defs.iter().find(|d| d.name == *sym)?;
        if !permutations(&def.body, cfg) {
            return None;
        }
    }
    if cfg.view.is_some()
        || cfg.alias.is_some()
        || !module.instances.is_empty()
        || (!collection && !module.defs.iter().any(|d| alternate_records(&d.body)))
    {
        return None;
    }
    let mut flags = HashMap::new();
    let mut seen = HashSet::new();
    let mut modified = module.clone();
    for a in &cfg.constants {
        let AssignKind::Value(v) = &a.kind else { return None };
        if a.module.is_some() || !seen.insert(&a.name) {
            return None;
        }
        let c = module.constants.iter().find(|c| c.name == a.name && c.arity == 0)?;
        let value = match v {
            CfgVal::Bool(b) => ExprKind::Bool(*b),
            CfgVal::Str(s) => ExprKind::Str(s.clone()),
            _ => continue,
        };
        flags.insert(a.name.clone(), v.clone());
        let span = c.span;
        let expr = Expr::new(
            ExprKind::Infix(
                InfixOp::Eq,
                Box::new(Expr::new(ExprKind::Ident(a.name.clone()), span)),
                Box::new(Expr::new(value, span)),
            ),
            span,
        );
        modified.assumes.push(AssumeDecl { name: None, expr, span });
    }
    if flags.is_empty() {
        return None;
    }
    let mut globals = HashMap::new();
    for name in module.variables.iter().chain(module.constants.iter().map(|c| &c.name)) {
        if globals.insert(name.clone(), 0).is_some() {
            return None;
        }
    }
    for d in &module.defs {
        if globals.insert(d.name.clone(), d.params.len()).is_some() {
            return None;
        }
    }
    if module.extends.iter().any(|m| m == "TLC") {
        globals.insert("Permutations".into(), 1);
        globals.entry("Assert".into()).or_insert(2);
    }
    if module.extends.iter().any(|m| m == "Sequences") {
        for (op, n) in [("Append", 2), ("Head", 1), ("Tail", 1), ("Len", 1)] {
            globals.entry(op.into()).or_insert(n);
        }
    }
    if module.extends.iter().any(|m| m == "FiniteSets") {
        globals.insert("Cardinality".into(), 1);
        globals.insert("IsFiniteSet".into(), 1);
    }
    let mut selected_layout = false;
    let mut collection_layout = false;
    for d in &mut modified.defs {
        let mut names = HashSet::new();
        free_idents(&d.body, &mut names);
        for p in &d.params {
            if globals.contains_key(&p.name) || p.arity != 0 {
                return None;
            }
            names.remove(&p.name);
        }
        if names.iter().any(|name| !globals.contains_key(name)) {
            return None;
        }
        let folded = fold(&d.body, &flags, &globals)?;
        collection_layout |= alternate_collections(&d.body)
            && matches!(&folded.kind, ExprKind::SetLit(_) | ExprKind::TupleLit(_));
        selected_layout |=
            alternate_records(&d.body) && matches!(&folded.kind, ExprKind::RecordLit(_));
        d.body = folded;
        if d.params.is_empty()
            && let ExprKind::Bool(v) = &d.body.kind
        {
            flags.insert(d.name.clone(), CfgVal::Bool(*v));
        }
    }
    if !selected_layout && !collection_layout {
        return None;
    }
    // Only unreferenced helpers may be discarded. ASSUME and every active
    // cfg root survive; compute transitive references before filtering.
    let mut live = HashSet::from([spec.clone()]);
    if collection_layout {
        live.extend(cfg.symmetry.iter().cloned());
    }
    live.extend(
        cfg.init
            .iter()
            .chain(&cfg.next)
            .chain(&cfg.invariants)
            .chain(&cfg.properties)
            .chain(&cfg.action_constraints)
            .chain(&cfg.constraints)
            .cloned(),
    );
    for a in &modified.assumes {
        free_idents(&a.expr, &mut live);
    }
    loop {
        let old = live.len();
        for def in &modified.defs {
            if live.contains(&def.name) {
                free_idents(&def.body, &mut live);
            }
        }
        if old == live.len() {
            break;
        }
    }
    modified.defs.retain(|d| live.contains(&d.name));
    Some(ConfiguredSlice { module: modified, collection_layout })
}

fn fold(
    e: &Expr,
    flags: &HashMap<String, CfgVal>,
    globals: &HashMap<String, usize>,
) -> Option<Expr> {
    use ExprKind::*;
    // Refuse shadowing, unknown calls and unsupported syntax before folding,
    // even in a branch the selected configuration cannot evaluate.
    let bound =
        |b: &QuantBound| b.pats.iter().flat_map(|p| p.names()).any(|n| globals.contains_key(n));
    if let Apply { callee, args } = &e.kind {
        let Ident(n) = &callee.kind else { return None };
        if globals.get(n) != Some(&args.len()) {
            return None;
        }
        let args = args.iter().map(|a| fold(a, flags, globals)).collect::<Option<_>>()?;
        return Some(Expr::new(Apply { callee: callee.clone(), args }, e.span));
    }
    if match &e.kind {
        Ident(n) => globals.get(n).is_some_and(|arity| *arity != 0),
        RecordLit(fields) | RecordSet(fields) => {
            let mut names = HashSet::new();
            fields.iter().any(|(name, _)| !names.insert(name))
        }
        Let { defs, .. } => {
            defs.iter().any(|d| globals.contains_key(&d.name) || !d.params.is_empty())
        }
        Quant { bounds, .. } | FuncLit { bounds, .. } | SetMap { bounds, .. } => {
            bounds.iter().any(bound)
        }
        SetFilter { bound: b, .. } => bound(b),
        Choose { pat, .. } => pat.names().iter().any(|n| globals.contains_key(*n)),
        Unsupported(_)
        | ModuleRef { .. }
        | Lambda { .. }
        | UnboundedQuant { .. }
        | TemporalQuant { .. }
        | Infix(InfixOp::Other(_), ..) => true,
        _ => false,
    } {
        return None;
    }
    let mut valid = true;
    let e = map_expr_children_mut(e, &mut |x| {
        fold(x, flags, globals).unwrap_or_else(|| {
            valid = false;
            x.clone()
        })
    });
    if !valid {
        return None;
    }
    let constant = |x: &Expr| match &x.kind {
        Ident(n) => flags.get(n).cloned(),
        Str(s) => Some(CfgVal::Str(s.clone())),
        Bool(b) => Some(CfgVal::Bool(*b)),
        _ => None,
    };
    let b = |x: &Expr| match constant(x) {
        Some(CfgVal::Bool(v)) => Some(v),
        _ => None,
    };
    let boolean = |v| Expr::new(Bool(v), e.span);
    Some(match &e.kind {
        Prefix(PrefixOp::Not, x) if b(x).is_some() => boolean(b(x) == Some(false)),
        Infix(op @ (InfixOp::Eq | InfixOp::Neq), a, c)
            if matches!(
                (constant(a), constant(c)),
                (Some(CfgVal::Str(_)), Some(CfgVal::Str(_)))
                    | (Some(CfgVal::Bool(_)), Some(CfgVal::Bool(_)))
            ) =>
        {
            boolean((constant(a) == constant(c)) == matches!(op, InfixOp::Eq))
        }
        Infix(InfixOp::And, a, c) if b(a).is_some() => {
            if b(a) == Some(true) {
                *c.clone()
            } else {
                boolean(false)
            }
        }
        // An action disjunction enumerates alternatives. TRUE does not
        // suppress the assignments or errors of another alternative.
        Infix(InfixOp::Or, a, c) if b(a) == Some(false) => *c.clone(),
        Infix(InfixOp::Implies, a, c) if b(a).is_some() => {
            if b(a) == Some(true) {
                *c.clone()
            } else {
                boolean(true)
            }
        }
        // IF demands a single Boolean condition. Here, unlike a positive
        // action guard, a true left operand makes the rest unreachable.
        If { cond, then_br, .. } if matches!(&cond.kind, Infix(InfixOp::Or, lhs, _) if b(lhs) == Some(true)) => {
            *then_br.clone()
        }
        If { cond, then_br, else_br } if b(cond).is_some() => {
            if b(cond) == Some(true) {
                *then_br.clone()
            } else {
                *else_br.clone()
            }
        }
        Case { arms, other } => {
            let keep =
                arms.iter().filter(|(g, _)| b(g) != Some(false)).cloned().collect::<Vec<_>>();
            if keep.is_empty() {
                if let Some(other) = other { *other.clone() } else { e }
            } else {
                Expr::new(Case { arms: keep, other: other.clone() }, e.span)
            }
        }
        ConjList(xs) | DisjList(xs) => {
            let all = matches!(e.kind, ConjList(_));
            let mut keep = Vec::new();
            for x in xs {
                if b(x) == Some(all) {
                    continue;
                }
                keep.push(x.clone());
                if all && b(x) == Some(false) {
                    break;
                }
            }
            match keep.len() {
                0 => boolean(all),
                1 => keep.pop().unwrap(),
                _ => Expr::new(if all { ConjList(keep) } else { DisjList(keep) }, e.span),
            }
        }
        _ => e,
    })
}

/// A CASE dispatching among comparisons can legally compare model values
/// for equality while its numeric ordering branches are unreachable. Avoid
/// constraining the parameters to Int from those branches. Require a single
/// configured selector and first-order comparisons with no local binders.
pub(super) fn comparisons(module: &TlaModule, cfg: &TlcConfig) -> Option<TlaModule> {
    use ExprKind::*;
    use InfixOp::*;
    let mut out = None;
    let mut pinned = HashSet::new();
    for c in module.constants.iter().filter(|c| c.arity == 0) {
        let mut bindings = cfg.constants.iter().filter(|b| b.name == c.name);
        let Some(binding) = bindings.next() else { continue };
        let AssignKind::Value(CfgVal::Str(value)) = &binding.kind else { continue };
        if binding.module.is_some() || bindings.next().is_some() {
            continue;
        }
        for (index, def) in module.defs.iter().enumerate() {
            if def.params.iter().any(|p| p.name == c.name) {
                continue;
            }
            let operand = |x: &Expr| {
                let Ident(n) = &x.kind else { return false };
                def.params.iter().any(|p| p.arity == 0 && &p.name == n)
            };
            let compare = |e: &Expr| {
                matches!(&e.kind, Bool(_))
                    || matches!(&e.kind, Infix(Eq | Neq | Lt | Gt | Le | Ge, x, y) if operand(x) && operand(y))
            };
            let select = |e: &Expr| -> Option<Expr> {
                let Case { arms, other } = &e.kind else { return None };
                if !other.as_deref().is_none_or(compare) {
                    return None;
                }
                let mut chosen = None;
                for (guard, body) in arms {
                    let Infix(Eq, x, y) = &guard.kind else { return None };
                    let (Ident(name), Str(label)) = (&x.kind, &y.kind) else { return None };
                    if *name != c.name || !compare(body) {
                        return None;
                    }
                    if label == value && chosen.replace(body).is_some() {
                        return None;
                    }
                }
                chosen.or(other.as_deref()).cloned()
            };
            let current = out.as_ref().unwrap_or(module);
            let body = &current.defs[index].body;
            let mut changed = false;
            let replacement = match &body.kind {
                Case { .. } => {
                    let Some(v) = select(body) else {
                        continue;
                    };
                    v
                }
                DisjList(_) | ConjList(_) | Infix(Or | And, _, _) => {
                    let result = map_expr_children_mut(body, &mut |e| {
                        if let Some(v) = select(e) {
                            changed = true;
                            v
                        } else {
                            e.clone()
                        }
                    });
                    if !changed {
                        continue;
                    }
                    result
                }
                _ => continue,
            };
            let modified = out.get_or_insert_with(|| module.clone());
            modified.defs[index].body = replacement;
            if pinned.insert(c.name.clone()) {
                let span = def.span;
                let expr = Expr::new(
                    Infix(
                        Eq,
                        Box::new(Expr::new(Ident(c.name.clone()), span)),
                        Box::new(Expr::new(Str(value.clone()), span)),
                    ),
                    span,
                );
                modified.assumes.push(AssumeDecl { name: None, expr, span });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_alternatives_after_a_true_flag_are_still_live() {
        for next in [r"On \/ Step", " \n    \\/ On\n    \\/ Off\n    \\/ Step"] {
            let source = format!(
                r#"---- MODULE Branches ----
CONSTANT On, Off
VARIABLE item
Make(i) == [value |-> i]
Idle == IF On THEN [n |-> 0] ELSE [n |-> 0, detail |-> Make(1)]
Init == item = Idle
Step == item' = [item EXCEPT !.n = 1]
Guard == IF On \/ Off THEN TRUE ELSE FALSE
Next == {next}
Spec == Init /\ [][Next]_item
===="#
            );
            let module = crate::parse::parse_tla(&source).unwrap();
            let cfg =
                crate::cfg::parse_cfg("CONSTANTS On = TRUE Off = FALSE\nSPECIFICATION Spec\n")
                    .unwrap();
            let selected = slice(&module, &cfg).unwrap();
            let condition = module.defs.iter().find(|d| d.name == "Guard").unwrap();
            let flags = HashMap::from([("On".to_string(), CfgVal::Bool(true))]);
            assert!(matches!(
                fold(&condition.body, &flags, &HashMap::new()).unwrap().kind,
                ExprKind::Bool(true)
            ));
            let action = selected.module.defs.iter().find(|d| d.name == "Next").unwrap();
            let mut refs = HashSet::new();
            free_idents(&action.body, &mut refs);
            assert!(refs.contains("Step"), "{:?}", action.body);
            assert!(refs.contains("On"));
            assert!(!refs.contains("Off"));
            assert!(selected.module.defs.iter().any(|d| d.name == "Step"));
        }
    }
}
