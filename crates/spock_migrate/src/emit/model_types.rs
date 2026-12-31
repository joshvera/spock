//! TLC's model-value type is a property of the configured atom (A_1),
//! independent of the constant that names it or the variable holding it.

use super::{Emitter, Expr, ExprKind, HashSet, InfixOp, Scope, Ty, fresh_local_name};
use crate::cfg::{AssignKind, CfgVal};
use std::collections::{BTreeMap, HashMap};

// An empty list means that the entire carrier has this one tag.
type Tags = BTreeMap<char, Vec<String>>;

#[derive(Default)]
pub(super) struct ModelTypes(HashMap<String, Tags>);

fn atom_tag(atom: &str) -> char {
    match atom.as_bytes() {
        [tag, b'_', _, ..] => *tag as char,
        _ => '\0',
    }
}

impl ModelTypes {
    pub(super) fn collect(em: &Emitter<'_>, used: &HashSet<String>) -> Self {
        let mut groups = Self::default();
        let mut renamed = HashMap::new();
        for item in &em.cfg.constants {
            if let AssignKind::Value(CfgVal::ModelValue(atom)) = &item.kind
                && item.module.is_none()
                && let Some(info) = em.env.consts.get(&item.name)
                && let Ty::Atom(carrier) = &info.ty
            {
                // Aliases can rename a member even when the constant itself
                // is unused. Keep the correspondence local to its carrier.
                if let Some(name) = &info.model_value
                    && name != atom
                {
                    renamed.insert((carrier, atom), name);
                }
                let tag = atom_tag(atom);
                if tag == '\0' || em.is_unused_bare_mv_const(info, used) {
                    continue;
                }
                groups
                    .0
                    .entry(carrier.clone())
                    .or_default()
                    .entry(tag)
                    .or_default()
                    .push(info.spock_name.clone());
            }
        }
        // A set in the configuration can introduce atoms without
        // declaring individual constants. Use a static tag only for a
        // carrier that still consists of exactly this configured set.
        for item in &em.cfg.constants {
            if let AssignKind::Value(CfgVal::Set(values)) = &item.kind
                && item.module.is_none()
                && let Some(info) = em.env.atom_types.get(&item.name)
                && let Some(CfgVal::ModelValue(first)) = values.first()
                && values.len() == info.model_atoms.len()
                && values.iter().zip(&info.model_atoms).all(|(value, name)| {
                    matches!(value, CfgVal::ModelValue(raw)
                        if atom_tag(raw) == atom_tag(first)
                            && renamed.get(&(&info.spock_name, raw)).copied().unwrap_or(raw) == name)
                })
            {
                groups.0.insert(info.spock_name.clone(), BTreeMap::from([(atom_tag(first), vec![])]));
            }
        }
        // Ordinary models have no extra work at comparison sites.
        let mut tags = groups.0.values().flat_map(|m| m.keys()).filter(|&&k| k != '\0');
        if tags.next().is_none_or(|first| tags.all(|t| t == first)) {
            return Self::default();
        }
        groups
    }
}

fn tag(value: &str, groups: &Tags) -> String {
    let mut code = String::new();
    for (kind, ids) in groups {
        if ids.is_empty() {
            return (*kind as u32).to_string();
        }
        let test = ids.iter().map(|id| format!("{value} == {id}")).collect::<Vec<_>>().join(" || ");
        code.push_str(&format!("if {test} {{ {} }} else ", *kind as u32));
    }
    code + "{ 0 }"
}

impl Emitter<'_> {
    pub(super) fn model_comparison(
        &mut self,
        op: &InfixOp,
        lhs: &Expr,
        rhs: &Expr,
        scope: &Scope,
    ) -> Option<String> {
        // TLC compares an untyped model value unequal to every set. A
        // typed one instead raises a comparison error. Use the configured
        // spelling, since a renamed atom may acquire or lose an underscore.
        if matches!(op, InfixOp::Eq | InfixOp::Neq) {
            for (value, set) in [(lhs, rhs), (rhs, lhs)] {
                if let ExprKind::SetLit(items) = &set.kind
                    && let ExprKind::Ident(name) = &value.kind
                    && !scope.locals.contains_key(name)
                    && matches!(self.guess_expr_ty(value, scope), Some(Ty::Atom(_)))
                    && let Some(atom) = self.cfg.constants.iter().find_map(|c| match &c.kind {
                        AssignKind::Value(CfgVal::ModelValue(atom))
                            if c.module.is_none() && c.name == *name =>
                        {
                            Some(atom)
                        }
                        _ => None,
                    })
                {
                    let answer = if atom_tag(atom) == '\0' {
                        matches!(op, InfixOp::Neq).to_string()
                    } else {
                        "choose _incompatible_model_values in {true} { false }".into()
                    };
                    if items.is_empty() {
                        return Some(answer);
                    }
                    // Construct the set even if the comparison is known.
                    let set = self.emit_set_value(set, scope);
                    return Some(format!("(({set}, {answer}).1)"));
                }
            }
        }
        if self.model_types.0.is_empty() {
            return None;
        }
        let operands = match (op, &rhs.kind) {
            (InfixOp::Eq | InfixOp::Neq, _) => std::slice::from_ref(rhs),
            // A literal set is constructed eagerly. Before normalization,
            // membership compares in source order up to the first hit.
            (InfixOp::In | InfixOp::NotIn, ExprKind::SetLit(items)) if !items.is_empty() => items,
            _ => return None,
        };
        let ty = self.guess_expr_ty(lhs, scope)?;
        let Ty::Atom(ref carrier) = ty else { return None };
        if !self.model_types.0.contains_key(carrier) {
            return None;
        }
        let types = operands
            .iter()
            .map(|e| match self.guess_expr_ty(e, scope) {
                Some(Ty::Atom(name)) if self.model_types.0.contains_key(&name) => Some(name),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        let left_tags = &self.model_types.0[carrier];
        if !types.iter().any(|name| {
            left_tags.keys().any(|&a| {
                a != '\0' && self.model_types.0[name].keys().any(|&b| b != '\0' && a != b)
            })
        }) {
            return None;
        }
        let left = fresh_local_name("_model_lhs", scope);
        let left_tag = fresh_local_name("_lhs_tag", scope);
        let right_tag = fresh_local_name("_rhs_tag", scope);
        let mut body = format!("{{ let {left} = {}; ", self.emit_expr(lhs, scope, Some(&ty)));
        let mut names = vec![];
        for (i, e) in operands.iter().enumerate() {
            let name = fresh_local_name(&format!("_model_rhs_{i}"), scope);
            body.push_str(&format!(
                "let {name} = {}; ",
                self.emit_expr(e, scope, Some(&Ty::Atom(types[i].clone())))
            ));
            names.push(name);
        }
        let groups = &self.model_types.0[carrier];
        body.push_str(&format!("let {left_tag} = {}; ", tag(&left, groups)));
        let mut tests = Vec::new();
        for (right, other) in names.iter().zip(types) {
            let kind = tag(right, &self.model_types.0[&other]);
            let same =
                if carrier == &other { format!("{left} == {right}") } else { "false".into() };
            tests.push(format!(
                "{{ let {right_tag} = {kind}; \
                 if {left_tag} == 0 || {right_tag} == 0 || {left_tag} == {right_tag} \
                 {{ {same} }} else {{ choose _incompatible_model_values in {{true}} {{ false }} }} }}"
            ));
        }
        let tests = tests.join(" || ");
        let negate = if matches!(op, InfixOp::Neq | InfixOp::NotIn) { "!" } else { "" };
        Some(format!("{body}{negate}({tests}) }}"))
    }
}
