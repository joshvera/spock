//! TLC's model-value type is a property of the configured atom (A_1),
//! independent of the constant that names it or the variable holding it.

use super::{Emitter, Expr, ExprKind, HashSet, InfixOp, Scope, Ty, fresh_local_name};
use crate::cfg::{AssignKind, CfgVal};
use std::collections::{BTreeMap, HashMap};

type Tags = BTreeMap<char, Vec<String>>;

#[derive(Default)]
pub(super) struct ModelTypes(HashMap<String, Tags>);

impl ModelTypes {
    pub(super) fn collect(em: &Emitter<'_>, used: &HashSet<String>) -> Self {
        let mut groups = Self::default();
        for item in &em.cfg.constants {
            if let AssignKind::Value(CfgVal::ModelValue(atom)) = &item.kind
                && item.module.is_none()
                && let [tag, b'_', _, ..] = atom.as_bytes()
                && let Some(info) = em.env.consts.get(&item.name)
                && !em.is_unused_bare_mv_const(info, used)
                && let Ty::Atom(carrier) = &info.ty
            {
                groups
                    .0
                    .entry(carrier.clone())
                    .or_default()
                    .entry(*tag as char)
                    .or_default()
                    .push(info.spock_name.clone());
            }
        }
        // Ordinary models have no extra work at comparison sites.
        let mut tags = groups.0.values().flat_map(|m| m.keys());
        if let Some(first) = tags.next()
            && tags.all(|t| t == first)
        {
            return Self::default();
        }
        groups
    }
}

fn tag(value: &str, groups: &Tags) -> String {
    let mut code = String::new();
    for (kind, ids) in groups {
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
        if self.model_types.0[carrier].len() == 1 && types.iter().all(|name| name == carrier) {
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
