//! TLA+ can use the same recursive fold over maps with unrelated domains.
//! Inlining that fold would recurse forever. Give each direct caller its own
//! recursive definition and let inference solve the new signature instead.

use super::{Expr, ExprKind, HashMap, HashSet, TlaModule, Ty, TypeEnv, subst_expr};

pub(super) fn specialize(module: &TlaModule, env: &TypeEnv) -> Option<TlaModule> {
    let candidates: HashMap<_, _> = module
        .defs
        .iter()
        .filter_map(|d| {
            let sig = env.ops.get(&d.name)?;
            if !d.is_recursive
                || sig.is_action
                || sig.is_step_prop
                || sig.is_temporal
                || sig.uses_state
                || env.cfg_overrides.contains_key(&d.name)
                || !sig.params.iter().any(|(_, ty)| matches!(ty, Ty::Map(_, _)))
            {
                return None;
            }
            Some((&d.name, d))
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }

    let mut used: HashSet<_> = module
        .defs
        .iter()
        .map(|d| d.name.clone())
        .chain(module.defs.iter().flat_map(|d| d.params.iter().map(|p| p.name.clone())))
        .chain(module.variables.iter().cloned())
        .chain(module.constants.iter().map(|c| c.name.clone()))
        .collect();
    let mut result = None;
    let mut seen = HashSet::new();
    for (i, caller) in module.defs.iter().enumerate() {
        // Only a direct call can be inspected without a local binding scope.
        if !caller.params.is_empty() || caller.is_recursive {
            continue;
        }
        let ExprKind::Apply { callee, args } = &caller.body.kind else {
            continue;
        };
        let ExprKind::Ident(name) = &callee.kind else {
            continue;
        };
        let Some(&def) = candidates.get(name) else {
            continue;
        };
        // Keep one caller on the original definition so its argument
        // types still have a source, regardless of declaration order.
        if seen.insert(name) {
            continue;
        }

        let mut fresh = format!("{name}For{}", caller.name);
        while !used.insert(fresh.clone()) {
            fresh.push('_');
        }
        let replacement = Expr::new(ExprKind::Ident(fresh.clone()), callee.span);
        let bindings = HashMap::from([(name.clone(), replacement.clone())]);
        let mut copy = def.clone();
        copy.name = fresh;
        copy.body = subst_expr(&def.body, &bindings);
        let out = result.get_or_insert_with(|| module.clone());
        out.defs[i].body.kind =
            ExprKind::Apply { callee: Box::new(replacement), args: args.clone() };
        out.defs.push(copy);
    }
    result
}
