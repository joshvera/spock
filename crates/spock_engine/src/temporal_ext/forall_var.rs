//! Exact `S x T` product-graph checker for `Temporal::ForallVar` (`\AA x: T . F`, RFD0027).
//!
//! Directly implements `forallVar_iff_product` from `TypedTLA/TemporalOps.lean`:
//! - Product states: `(s, x) ∈ S x T`
//! - Product initial states: `{ (s0, x) | s0 ∈ initial, x ∈ T }`
//! - Product transitions: `(s, x) -> (s, x')` (`x' != x`, hidden change during visible stutter)
//!   and `(s, x) -> (t, x')` (`(s, t) ∈ E`, `x' ∈ T`), plus implicit full stutter `(s, x) -> (s, x)`.
//! - Model fairness lifts with `taken = false` whenever the visible state `s` stutters.

use std::collections::VecDeque;

use rustc_hash::FxHashMap;

use crate::{
    live::{self, Automaton, FairInstance, Graph, GraphBuilder, Literal, Planner, Pred, STUTTER},
    properties::Formula,
    rt::Error,
    word::Word,
};

use super::{
    DomainProduct, EvalCtx, ExtEnding, ExtFailure, ForallBody, MAX_BELIEF_DOMAIN, SafetySpecFns,
    StateView, TemporalBinder,
    automata::{self, FairSystem},
    exists_var, guarantees,
};

pub(crate) fn check(
    base_graph: &Graph,
    base_initial: &[u32],
    name: &str,
    binders: &[TemporalBinder],
    body: &ForallBody,
    args: &mut Vec<Word>,
    ctx: &mut EvalCtx<'_, '_, '_>,
) -> Result<Option<ExtFailure>, Error> {
    let dom = {
        let any = (ctx.words)(0);
        let mut env = ctx.env(any);
        DomainProduct::build(binders, args, &mut env, MAX_BELIEF_DOMAIN)?
    };
    let k = dom.len;
    if k == 0 {
        // Universal quantification over an empty domain holds vacuously.
        return Ok(None);
    }

    let n_vis = base_graph.states();
    product_size(n_vis as u64, base_graph.step_count() as u64, k as u64, ctx.product_limit())?;

    // Build exact `S x T` product graph (including hidden changes during visible stutters), a
    // visible state's steps at a time.
    let mut g_prod = GraphBuilder::new();
    let mut prod_steps = Vec::new();
    for s in 0..n_vis as u32 {
        prod_steps.clear();
        let s_base = s * k as u32;
        let vis_succs = base_graph.successors(s);
        for x in 0..k as u32 {
            let u = s_base + x;
            // Visible stutter with hidden variable change `(s, x) -> (s, x')`.
            for x2 in 0..k as u32 {
                if x2 != x {
                    prod_steps.push((u, s_base + x2));
                }
            }
            // Visible step `(s, x) -> (t, x')` for every `x' ∈ T`.
            for &t in vis_succs {
                let t_base = t * k as u32;
                for x2 in 0..k as u32 {
                    prod_steps.push((u, t_base + x2));
                }
            }
        }
        g_prod.add(k, &prod_steps);
    }
    drop(prod_steps);
    let g_prod = g_prod
        .finish()
        .ok_or_else(|| Error::new("`forall_var` product graph has 2^32 - 1 steps or more"))?;

    let mut prod_initial = Vec::with_capacity(base_initial.len() * k);
    for &s0 in base_initial {
        let base = s0 * k as u32;
        for x in 0..k as u32 {
            prod_initial.push(base + x);
        }
    }

    let view = StateView { graph: &g_prod, initial: &prod_initial, base_graph, prod: Some(&dom) };

    match body {
        ForallBody::Safety(spec) => check_safety(&view, spec, args, ctx),
        ForallBody::Ltl(formula) => check_ltl(&view, name, formula, args, ctx),
        ForallBody::GuaranteesSafety { lhs, rhs } => {
            guarantees::check_safety(&view, lhs, rhs, args, ctx)
        }
        ForallBody::GuaranteesLtl { lhs, rhs, state_reads } => {
            guarantees::check_ltl(&view, name, lhs, rhs, state_reads, args, ctx)
        }
        ForallBody::ExistsVarSafety { binders: inner, spec } => {
            exists_var::check_safety(&view, inner, spec, args, ctx)
        }
        ForallBody::ExistsVarLtl { binders: inner, body: inner_body } => {
            exists_var::check_ltl(&view, name, inner, inner_body, args, ctx)
        }
    }
}

/// Rejects a product of `states` visible states, with `steps` steps between them that aren't
/// stutters, and `hidden` values, if it has more states than `limit` or than `u32` can number, or
/// more steps than [`GraphBuilder`] can index. Both are known before any of it is built.
fn product_size(states: u64, steps: u64, hidden: u64, limit: u64) -> Result<(), Error> {
    const MAX: u128 = u32::MAX as u128;
    let (states, steps, hidden) = (u128::from(states), u128::from(steps), u128::from(hidden));
    let n = states * hidden;
    let limit = u128::from(limit).min(MAX);
    if n > limit {
        return Err(Error::new(format!(
            "`forall_var` product graph has {n} states, exceeding limit of {limit}"
        )));
    }
    // Each visible step pairs any two hidden values, and each hidden value changes to any other.
    let visible = steps.checked_mul(hidden * hidden);
    let count = visible.and_then(|v| v.checked_add(n * (hidden - 1)));
    match count {
        Some(count) if count < MAX => Ok(()),
        _ => Err(Error::new(format!(
            "`forall_var` product graph of {states} states and {hidden} hidden values has 2^32 - 1 \
             steps or more"
        ))),
    }
}

/// Fast path for pure safety inside `forall_var` when model fairness is absent.
fn check_safety(
    view: &StateView<'_>,
    spec: &SafetySpecFns,
    args: &mut [Word],
    ctx: &mut EvalCtx<'_, '_, '_>,
) -> Result<Option<ExtFailure>, Error> {
    let n = view.graph.states();
    let mut visited = vec![false; n];
    let mut parent = vec![u32::MAX; n];
    let mut queue = VecDeque::new();

    // Check Init && Inv on every `(s0, x)`.
    for &u0 in view.initial {
        if !ctx.eval_spec_init(view, spec, u0, args)? {
            return Ok(Some(ExtFailure {
                states: vec![view.visible_state(u0)],
                ending: ExtEnding::Prefix,
            }));
        }
        if !visited[u0 as usize] {
            visited[u0 as usize] = true;
            queue.push_back(u0);
        }
    }

    // BFS over `G_prod` checking `Step(u, v) && Inv(v)` on every non-stuttering edge
    // (including hidden changes `(s, x) -> (s, x')` during visible stutters!).
    while let Some(u) = queue.pop_front() {
        for &v in view.graph.successors(u) {
            if !ctx.eval_spec_step(view, spec, u, v, args)? {
                let states = reconstruct_prefix(u, v, &parent, view);
                return Ok(Some(ExtFailure { states, ending: ExtEnding::Prefix }));
            }
            if !visited[v as usize] {
                visited[v as usize] = true;
                parent[v as usize] = u;
                queue.push_back(v);
            }
        }
    }
    Ok(None)
}

fn reconstruct_prefix(u: u32, v: u32, parent: &[u32], view: &StateView<'_>) -> Vec<u32> {
    let mut rev = vec![view.visible_state(v), view.visible_state(u)];
    let mut cur = parent[u as usize];
    while cur != u32::MAX {
        rev.push(view.visible_state(cur));
        cur = parent[cur as usize];
    }
    rev.reverse();
    rev
}

/// General LTL checker on `G_prod` with GPVW Büchi automaton + Tarjan + Emerson–Lei fairness.
fn check_ltl(
    view: &StateView<'_>,
    name: &str,
    formula: &Formula,
    args: &mut Vec<Word>,
    ctx: &mut EvalCtx<'_, '_, '_>,
) -> Result<Option<ExtFailure>, Error> {
    let mut planner = Planner::for_formula(name.to_owned());
    let negated = {
        let any = (ctx.words)(0);
        let mut env = ctx.env(any);
        live::negate(formula, args, true, &mut env, &mut planner)?
    };
    let (ltl_body, extracted_fair) = live::extract_fairness(negated);
    let aut = Automaton::new(&ltl_body)?;
    let limit = ctx.product_limit();

    let mut sys = ForallLtlSys {
        view,
        aut: &aut,
        state_preds: &planner.states,
        step_preds: &planner.steps,
        extracted_fair: &extracted_fair,
        ctx,
        limit,
        state_cache: FxHashMap::default(),
        step_cache: FxHashMap::default(),
        nodes: Vec::new(),
        node_of: FxHashMap::default(),
        succs: Vec::new(),
        expanded: Vec::new(),
        ext_enabled: Vec::new(),
        ext_taken: FxHashMap::default(),
    };

    let lasso = automata::find_fair_lasso(&mut sys)?;
    Ok(lasso.map(|(states, back_to)| ExtFailure { states, ending: ExtEnding::Lasso { back_to } }))
}

struct ForallLtlSys<'p, 'v, 'a, 'c, 's> {
    view: &'p StateView<'v>,
    aut: &'p Automaton,
    state_preds: &'p [(Pred, String)],
    step_preds: &'p [(Pred, String)],
    extracted_fair: &'p [FairInstance],
    ctx: &'p mut EvalCtx<'a, 'c, 's>,
    limit: u64,
    state_cache: FxHashMap<(u32, u32), bool>,
    step_cache: FxHashMap<(u32, u32, u32), bool>,
    nodes: Vec<(u32, u32)>,
    node_of: FxHashMap<(u32, u32), u32>,
    succs: Vec<Vec<(u32, u32)>>,
    expanded: Vec<bool>,
    /// Pre-evaluated `extracted_fair` enabled bits per expanded product node.
    ext_enabled: Vec<Vec<bool>>,
    /// Pre-evaluated `extracted_fair` taken bits per non-stutter `(node, prod_edge)`.
    ext_taken: FxHashMap<(u32, u32), Vec<bool>>,
}

impl ForallLtlSys<'_, '_, '_, '_, '_> {
    fn eval_state(&mut self, pred_id: u32, u: u32) -> Result<bool, Error> {
        if let Some(&v) = self.state_cache.get(&(pred_id, u)) {
            return Ok(v);
        }
        let pred = &self.state_preds[pred_id as usize].0;
        let mut args = pred.args.clone();
        self.view.fill_pre(u, &mut args);
        let val = self.ctx.eval_state_bool(pred.f, self.view.visible_state(u), &args)?;
        self.state_cache.insert((pred_id, u), val);
        Ok(val)
    }

    fn eval_step(&mut self, pred_id: u32, u: u32, v: u32) -> Result<bool, Error> {
        if let Some(&res) = self.step_cache.get(&(pred_id, u, v)) {
            return Ok(res);
        }
        let pred = &self.step_preds[pred_id as usize].0;
        let mut args = pred.args.clone();
        self.view.fill_pre(u, &mut args);
        self.view.fill_post(v, &mut args);
        let val = self.ctx.eval_step_bool(
            pred.f,
            self.view.visible_state(u),
            self.view.visible_state(v),
            &args,
        )?;
        self.step_cache.insert((pred_id, u, v), val);
        Ok(val)
    }

    fn state_lits_hold(&mut self, lits: &[Literal], u: u32) -> Result<bool, Error> {
        for l in lits {
            if !l.atom.step && self.eval_state(l.atom.pred, u)? != l.positive {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn step_lits_hold(&mut self, lits: &[Literal], u: u32, v: u32, e: u32) -> Result<bool, Error> {
        for l in lits {
            if !l.atom.step {
                continue;
            }
            let holds = if e == STUTTER {
                l.stutter.expect("step literal under temporal operator")
            } else {
                self.eval_step(l.atom.pred, u, v)? == l.positive
            };
            if !holds {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn intern(&mut self, u: u32, q: u32) -> Result<u32, Error> {
        if let Some(&id) = self.node_of.get(&(u, q)) {
            return Ok(id);
        }
        if self.nodes.len() as u64 >= self.limit {
            return Err(Error::new(format!(
                "`forall_var` Büchi product exceeded {} states",
                self.limit
            )));
        }
        let id = self.nodes.len() as u32;
        self.nodes.push((u, q));
        self.node_of.insert((u, q), id);
        self.succs.push(Vec::new());
        self.expanded.push(false);
        self.ext_enabled.push(Vec::new());
        Ok(id)
    }
}

impl FairSystem for ForallLtlSys<'_, '_, '_, '_, '_> {
    fn roots(&mut self) -> Result<Vec<u32>, Error> {
        let mut roots = Vec::new();
        for &u0 in self.view.initial {
            for &q0 in &self.aut.initial {
                if self.state_lits_hold(&self.aut.labels[q0 as usize], u0)? {
                    roots.push(self.intern(u0, q0)?);
                }
            }
        }
        Ok(roots)
    }

    fn expand(&mut self, node: u32) -> Result<&[(u32, u32)], Error> {
        if !self.expanded[node as usize] {
            let (u, q) = self.nodes[node as usize];
            if !self.extracted_fair.is_empty() {
                let mut en = Vec::with_capacity(self.extracted_fair.len());
                for f in self.extracted_fair {
                    let v = self.eval_state(f.enabled, u)? == f.enabled_positive;
                    en.push(v);
                }
                self.ext_enabled[node as usize] = en;
            }

            let steps: Vec<(u32, u32)> = self.view.graph.steps(u).collect();
            let mut edges = Vec::new();
            for (v, e) in steps {
                if !self.step_lits_hold(&self.aut.labels[q as usize], u, v, e)? {
                    continue;
                }
                if e != STUTTER
                    && !self.extracted_fair.is_empty()
                    && !self.ext_taken.contains_key(&(node, e))
                {
                    let mut tk = Vec::with_capacity(self.extracted_fair.len());
                    for f in self.extracted_fair {
                        let val = self.eval_step(f.taken, u, v)? == f.taken_positive;
                        tk.push(val);
                    }
                    self.ext_taken.insert((node, e), tk);
                }
                for &q2 in &self.aut.next[q as usize] {
                    if self.state_lits_hold(&self.aut.labels[q2 as usize], v)? {
                        let m = self.intern(v, q2)?;
                        edges.push((m, e));
                    }
                }
            }
            self.succs[node as usize] = edges;
            self.expanded[node as usize] = true;
        }
        Ok(&self.succs[node as usize])
    }

    fn successors(&self, n: u32) -> &[(u32, u32)] {
        &self.succs[n as usize]
    }

    fn num_accepting_sets(&self) -> usize {
        self.aut.accepting.len()
    }

    fn is_accepting(&self, set: usize, n: u32) -> bool {
        let q = self.nodes[n as usize].1 as usize;
        self.aut.accepting[set][q]
    }

    fn num_fair(&self) -> usize {
        self.ctx.fair.len() + self.extracted_fair.len()
    }

    fn fair_is_strong(&self, idx: usize) -> bool {
        let m = self.ctx.fair.len();
        if idx < m { self.ctx.fair.is_strong(idx) } else { self.extracted_fair[idx - m].strong }
    }

    fn fair_enabled(&self, idx: usize, n: u32) -> bool {
        let m = self.ctx.fair.len();
        if idx < m {
            let vis_s = self.view.visible_state(self.nodes[n as usize].0);
            self.ctx.fair.enabled(idx, vis_s)
        } else {
            self.ext_enabled[n as usize][idx - m]
        }
    }

    fn fair_taken(&self, idx: usize, from: u32, edge_tag: u32) -> bool {
        let m = self.ctx.fair.len();
        if idx < m {
            let u = self.nodes[from as usize].0;
            let v = if edge_tag == STUTTER { u } else { self.view.graph.succ_at(edge_tag) };
            let vis_s = self.view.visible_state(u);
            let vis_t = self.view.visible_state(v);
            self.ctx.fair.taken(idx, self.view.base_graph, vis_s, vis_t)
        } else if edge_tag == STUTTER {
            false
        } else {
            self.ext_taken[&(from, edge_tag)][idx - m]
        }
    }

    fn visible_state(&self, n: u32) -> u32 {
        self.view.visible_state(self.nodes[n as usize].0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: u64 = u32::MAX as u64;

    fn error(states: u64, steps: u64, hidden: u64, limit: u64) -> String {
        match product_size(states, steps, hidden, limit) {
            Ok(()) => panic!("{states} states, {steps} steps, {hidden} hidden values are accepted"),
            Err(err) => err.message,
        }
    }

    #[test]
    fn a_product_with_too_many_steps_is_rejected_by_its_count() {
        // A complete graph of 17 states with 4096 hidden values: only 69,632 product states, and
        // 4,848,545,792 steps.
        assert!(error(17, 17 * 16, 4096, 1_000_000).contains("steps"));
        // The last count that `u32` step indices can hold, with `u32::MAX` itself the stutter.
        assert!(product_size(2, MAX - 1, 1, u64::MAX).is_ok());
        assert!(error(2, MAX, 1, u64::MAX).contains("steps"));
        // Hidden changes alone: 65,536 * 65,535 steps fit, and one visible step more doesn't.
        assert!(product_size(1, 0, 1 << 16, u64::MAX).is_ok());
        assert!(error(1, 1, 1 << 16, u64::MAX).contains("steps"));
        // The count itself overflows `u64`.
        assert!(error(1, u64::MAX, 2, u64::MAX).contains("steps"));
    }

    #[test]
    fn a_product_with_too_many_states_is_rejected_before_they_are_numbered() {
        assert!(error(11, 0, 10, 100).contains("limit of 100"));
        // A limit the user raised doesn't raise what a `u32` can number.
        assert!(product_size(MAX, 0, 1, u64::MAX).is_ok());
        assert!(error(MAX + 1, 0, 1, u64::MAX).contains("states"));
        assert!(error(u64::MAX, 0, 2, u64::MAX).contains("states"));
    }
}
