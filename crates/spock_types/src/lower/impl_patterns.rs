//! Bind impl parameters in the same order during model discovery and lowering.
//! Discovery has resolved labels, while lowering has IR types. Only the operations
//! on those two representations differ.
use std::collections::{HashMap, HashSet};

use spock_syntax::ast::{self, TypeExpr, TypeExprKind};

#[derive(PartialEq, Eq)]
pub(super) enum Constructor {
    Tuple,
    Named(String),
}

pub(super) fn match_args<C, T: Copy + Eq, E>(
    cx: &mut C,
    params: &[ast::Ident],
    patterns: &[TypeExpr],
    actuals: &[T],
    qualify: impl Fn(&C, &ast::Path) -> String,
    resolve: impl Fn(&mut C, &TypeExpr, &HashMap<String, T>) -> Result<T, E>,
    decompose: impl Fn(&C, T) -> Option<(Constructor, Vec<T>)>,
) -> Result<Option<HashMap<String, T>>, E> {
    if patterns.len() != actuals.len() {
        return Ok(None);
    }
    let mut unbound: HashSet<_> = params.iter().map(|p| p.text.as_str()).collect();
    let mut bound = HashMap::new();
    let mut pending: Vec<_> = patterns.iter().zip(actuals.iter().copied()).rev().collect();
    while let Some((pat, actual)) = pending.pop() {
        // A repeated parameter tests the first binding directly in both representations.
        if let TypeExprKind::Path(path, args) = &pat.kind
            && args.is_empty()
            && let [param] = path.segments.as_slice()
        {
            if unbound.remove(param.text.as_str()) {
                bound.insert(param.text.clone(), actual);
                continue;
            }
            if let Some(&previous) = bound.get(&param.text) {
                if previous != actual {
                    return Ok(None);
                }
                continue;
            }
        }
        // Even a pattern mentioning an impl parameter can now be concrete.
        // Resolve it in its declaration so transparent aliases can expand.
        if unbound.is_empty() || !mentions(pat, &unbound) {
            if resolve(cx, pat, &bound)? != actual {
                return Ok(None);
            }
            continue;
        }
        let (constructor, args) = match &pat.kind {
            TypeExprKind::Tuple(items) => (Constructor::Tuple, items),
            TypeExprKind::Path(path, args) => {
                let name = path.last().text.as_str();
                let base = if path.segments.len() == 1
                    && matches!(name, "Seq" | "Set" | "Map" | "Option")
                {
                    name.to_owned()
                } else {
                    qualify(cx, path)
                };
                (Constructor::Named(base), args)
            }
            // Never resolve an unbound parameter as a module alias.
            _ => return Ok(None),
        };
        let Some((found, parts)) = decompose(cx, actual) else { return Ok(None) };
        if found != constructor || parts.len() != args.len() {
            return Ok(None);
        }
        pending.extend(args.iter().zip(parts).rev());
    }
    Ok((bound.len() == params.len()).then_some(bound))
}

/// Whether `t` names one of `params`.
fn mentions(t: &TypeExpr, params: &HashSet<&str>) -> bool {
    match &t.kind {
        TypeExprKind::Path(p, args) => {
            (args.is_empty() && p.segments.len() == 1 && params.contains(p.last().text.as_str()))
                || args.iter().any(|a| mentions(a, params))
        }
        TypeExprKind::AnyTrait(_, args) | TypeExprKind::Tuple(args) => {
            args.iter().any(|a| mentions(a, params))
        }
        TypeExprKind::Fn { params: args, ret } => {
            args.iter().chain([ret.as_ref()]).any(|a| mentions(a, params))
        }
        TypeExprKind::Range { .. } => false,
    }
}
