//! Qualitative reachability on actions with explicit, finite random supports.
use serde::{Deserialize, Serialize};

use crate::{Action, ActionId, Domain, FnId, Program, Step, Temporal, Type};

/// Each question is about eventually reaching the target, including at the initial state.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbabilityOp {
    /// Every scheduler reaches the target with probability one.
    AlmostSurely,
    /// Every scheduler reaches the target with positive probability.
    PositivelyAll,
    /// Some scheduler reaches the target with positive probability.
    PositivelyExists,
}

impl Temporal {
    /// The outer temporal tree, treating each closed branching, past or probability
    /// question as one node. Does not recurse on malformed deep input.
    pub fn subformulas(&self) -> impl Iterator<Item = &Self> {
        let mut todo = vec![self];
        std::iter::from_fn(move || {
            let node = todo.pop()?;
            match node {
                Self::Always(p)
                | Self::Eventually(p)
                | Self::Not(p)
                | Self::Any(_, _, p)
                | Self::All(_, _, p)
                | Self::ExistsVar { body: p, .. }
                | Self::ForallVar { body: p, .. } => todo.push(p),
                Self::Implies(p, q) | Self::LeadsTo(p, q) | Self::Guarantees(p, q) => {
                    todo.push(q);
                    todo.push(p);
                }
                Self::And(ps) | Self::Or(ps) => todo.extend(ps.iter().rev()),
                Self::State(..)
                | Self::Step(..)
                | Self::Branch(_)
                | Self::Past(_)
                | Self::Probability(..) => {}
            }
            Some(node)
        })
    }

    /// Whether this formula contains `guarantees`, `exists_var`, or `forall_var`.
    pub fn contains_temporal_ext(&self) -> bool {
        self.subformulas().any(|p| {
            matches!(p, Self::Guarantees(..) | Self::ExistsVar { .. } | Self::ForallVar { .. })
        })
    }

    /// Bounds the nesting depth of temporal operators without recursing on malformed input.
    pub fn check_depth(&self) -> Result<(), &'static str> {
        let limit = if cfg!(target_arch = "wasm32") { 32 } else { 128 };
        let mut todo = vec![(self, 1usize)];
        while let Some((node, depth)) = todo.pop() {
            if depth > limit {
                return Err("temporal formula is nested too deeply");
            }
            match node {
                Self::Always(p)
                | Self::Eventually(p)
                | Self::Not(p)
                | Self::Any(_, _, p)
                | Self::All(_, _, p)
                | Self::ExistsVar { body: p, .. }
                | Self::ForallVar { body: p, .. } => todo.push((p, depth + 1)),
                Self::Implies(p, q) | Self::LeadsTo(p, q) | Self::Guarantees(p, q) => {
                    todo.push((q, depth + 1));
                    todo.push((p, depth + 1));
                }
                Self::And(ps) | Self::Or(ps) => {
                    todo.extend(ps.iter().rev().map(|p| (p, depth + 1)));
                }
                Self::State(..)
                | Self::Step(..)
                | Self::Branch(_)
                | Self::Past(_)
                | Self::Probability(..) => {}
            }
        }
        Ok(())
    }
}

impl Program {
    /// Does the selected model have an MDP in the supported fragment? An ordinary Next
    /// is not a distribution. Reject malformed probabilistic programs before cloning IR,
    /// generating code, or running a safety-only checker on their support.
    pub fn probability_model(&self) -> Result<bool, String> {
        // Preserve ordinary models' existing validation/eligibility diagnostics, even
        // for deliberately partial IR passed directly to a backend. Unrelated actions
        // can contain draws; the second pass checks just the selected model.
        let mentions_draw = self
            .actions
            .iter()
            .any(|a| a.body.nodes().any(|step| matches!(step, Step::Random { .. })));
        let model = &self.model;
        let mut asks = false;
        for prop in &model.properties {
            if let Temporal::Probability(_, target) = prop.formula {
                asks = true;
                if !self.probability_target(target) {
                    return Err(format!(
                        "{} needs a probability target of type fn(State) -> Bool",
                        prop.name
                    ));
                }
            } else if prop.formula.subformulas().any(|p| matches!(p, Temporal::Probability(..))) {
                return Err("a probability question must be a whole property".into());
            }
        }
        if !mentions_draw && !asks {
            return Ok(false);
        }
        if self.runs_draw(model.init)? {
            return Err("a random draw belongs in next, not init".into());
        }
        if !self.runs_draw(model.next)? {
            return if asks {
                Err("a probability property needs an explicit random draw in next; any alone is not random".into())
            } else {
                Ok(false)
            };
        }
        if !model.fairness.is_empty()
            || !model.symmetry.is_empty()
            || model.view.is_some()
            || !model.constraints.is_empty()
            || !model.step_constraints.is_empty()
        {
            return Err("random models do not support fairness, symmetry, views, or state or step constraints".into());
        }
        if model.properties.iter().any(|p| !matches!(p.formula, Temporal::Probability(..))) {
            return Err(
                "a random model supports only whole qualitative probability properties".into()
            );
        }
        let next = &self.actions[model.next.index()]; // runs_draw checked this ID
        let arms = match &next.body {
            Step::Any(arms) => arms.as_slice(),
            one => std::slice::from_ref(one),
        };
        for arm in arms {
            self.check_choice(next, arm)?;
        }
        Ok(true)
    }

    fn probability_target(&self, id: FnId) -> bool {
        self.fns.get(id.index()).is_some_and(|f| {
            f.params == 1
                && f.locals.first().is_some_and(|l| self.is_user_state(l.ty))
                && self.tys.get(f.ret.index()) == Some(&Type::Bool)
        })
    }

    fn is_user_state(&self, ty: crate::Ty) -> bool {
        self.tys.get(ty.index()) == Some(&Type::Def(self.state))
    }

    /// Follow action calls, not pure expression dependencies: asking whether a draw is
    /// enabled doesn't take that probabilistic transition. Ignore unrelated model actions.
    fn runs_draw(&self, start: ActionId) -> Result<bool, String> {
        let mut seen = vec![false; self.actions.len()];
        let mut pending = vec![start];
        while let Some(id) = pending.pop() {
            let action = self.actions.get(id.index()).ok_or("a model uses an unknown action")?;
            if std::mem::replace(&mut seen[id.index()], true) {
                continue;
            }
            for step in action.body.nodes() {
                match step {
                    Step::Random { .. } => return Ok(true),
                    Step::Bind { action, .. } => pending.push(*action),
                    _ => {}
                }
            }
        }
        Ok(false)
    }

    /// An arm must have exactly one site that can emit a state. All emissions of a
    /// draw belong to that one arm. In particular a draw cannot be post-filtered.
    fn check_choice(&self, next: &Action, mut arm: &Step) -> Result<(), String> {
        loop {
            match arm {
                Step::Let { then, .. } => arm = then,
                Step::If { then, otherwise, .. } if matches!(**otherwise, Step::Stop) => arm = then,
                Step::If { .. } => return Err(
                    "a random next arm cannot branch with action-level if/else; choose a state with a pure if in a let or draw outcome".into()
                ),
                Step::Yield(outcome) if self.is_user_state(outcome.ty) => return Ok(()),
                Step::Random { local, domain: Domain::Set(domain), outcome } => {
                    let Some(Type::Set(elem)) = self.tys.get(domain.ty.index()) else {
                        return Err("random needs a finite set".into());
                    };
                    if local.0 < next.params || next.locals.get(local.index()).map(|l| l.ty) != Some(*elem) {
                        return Err("a random binder must be a fresh local of the set's element type".into());
                    }
                    if !self.is_user_state(outcome.ty) {
                        return Err("a random outcome must be a state".into());
                    }
                    return Ok(());
                }
                Step::Random { domain: Domain::Type(_), .. } => {
                    return Err("random draws from a finite set, not a type".into());
                }
                _ => return Err(
                    "each arm of a random next must have only let or require prefixes, then one state or one direct random draw".into()
                ),
            }
        }
    }
}
