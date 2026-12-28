//! Unrolls `next` into action instances (RFD0028): one body for each path through its choices,
//! with the binders fixed, in the order `next` takes them.

use std::collections::BTreeMap;

use spock_ir::{ActionId, Domain, Expr, ExprKind, Local, LocalId, Pattern, Program, Step, Value};

use crate::{
    footprint::{
        Decline, MAX_INSTANCES,
        eval::{Av, Env, Interp, Taken},
        value::{literal, size, total},
    },
    properties::{shift, shift_domain, shift_pattern},
};

/// The most nodes an expression may have to be moved into an instance: moving one recurses.
const MAX_NODES: usize = 1024;
/// The deepest nesting of steps the unroller follows.
const MAX_DEPTH: usize = 64;
/// The most steps the inlined body of an action may have.
const MAX_STEPS: usize = 4096;

/// An action's body with the actions it binds put in their place.
pub(crate) struct Inlined {
    pub locals: Vec<Local>,
    pub body: Step,
    /// The action each inlined call's first parameter belongs to, to name instances by.
    calls: BTreeMap<LocalId, ActionId>,
    steps: usize,
}

/// One path through the choices of `next`.
#[derive(Clone)]
pub(crate) struct Path {
    pub step: Step,
    /// The calls and choices taken, outermost first.
    pub names: Vec<String>,
}

fn moved(p: &Program, e: &Expr, by: u32) -> Result<Expr, Decline> {
    let mut nodes = 0;
    e.visit(&mut |_| nodes += 1);
    if nodes > MAX_NODES {
        return Err(Decline::TooComplex);
    }
    debug_assert!(e.ty.index() < p.tys.len());
    let mut e = e.clone();
    shift(&mut e, by);
    Ok(e)
}

pub(crate) fn inline(p: &Program, action: ActionId) -> Result<Inlined, Decline> {
    let a = &p.actions[action.index()];
    let mut out =
        Inlined { locals: a.locals.clone(), body: Step::Stop, calls: BTreeMap::new(), steps: 0 };
    out.body = out.step(p, &a.body, 0, 0)?;
    Ok(out)
}

impl Inlined {
    fn count(&mut self, depth: usize) -> Result<(), Decline> {
        self.steps += 1;
        if self.steps > MAX_STEPS || depth > MAX_DEPTH {
            return Err(Decline::TooComplex);
        }
        Ok(())
    }

    /// `s` with its locals moved `by` places, and no binds.
    fn step(&mut self, p: &Program, s: &Step, by: u32, depth: usize) -> Result<Step, Decline> {
        self.count(depth)?;
        let depth = depth + 1;
        let local = |l: &LocalId| LocalId(l.0 + by);
        let domain = |d: &Domain| -> Result<Domain, Decline> {
            Ok(match d {
                Domain::Set(set) => Domain::Set(moved(p, set, by)?),
                Domain::Seq(seq) => Domain::Seq(moved(p, seq, by)?),
                Domain::Type(_) => {
                    let mut d = d.clone();
                    shift_domain(&mut d, by);
                    d
                }
            })
        };
        Ok(match s {
            Step::Stop => Step::Stop,
            Step::Yield(e) => Step::Yield(moved(p, e, by)?),
            Step::Let { local: l, value, then } => Step::Let {
                local: local(l),
                value: moved(p, value, by)?,
                then: Box::new(self.step(p, then, by, depth)?),
            },
            Step::OneOf { local: l, domain: d, then } => Step::OneOf {
                local: local(l),
                domain: domain(d)?,
                then: Box::new(self.step(p, then, by, depth)?),
            },
            Step::Any(arms) => Step::Any(
                arms.iter().map(|a| self.step(p, a, by, depth)).collect::<Result<_, _>>()?,
            ),
            Step::If { cond, then, otherwise } => Step::If {
                cond: moved(p, cond, by)?,
                then: Box::new(self.step(p, then, by, depth)?),
                otherwise: Box::new(self.step(p, otherwise, by, depth)?),
            },
            Step::Match { scrutinee, arms } => {
                let arm = |(pattern, arm): &(Pattern, Step)| {
                    let mut pattern = pattern.clone();
                    shift_pattern(&mut pattern, by);
                    Ok((pattern, self.step(p, arm, by, depth)?))
                };
                Step::Match {
                    scrutinee: moved(p, scrutinee, by)?,
                    arms: arms.iter().map(arm).collect::<Result<_, Decline>>()?,
                }
            }
            Step::Random { local: l, domain: d, outcome } => Step::Random {
                local: local(l),
                domain: domain(d)?,
                outcome: moved(p, outcome, by)?,
            },
            Step::Bind { local: l, action, args, then } => {
                let tail = matches!(
                    then.as_ref(),
                    Step::Yield(Expr { kind: ExprKind::Local(m), .. }) if m == l
                );
                let then = if tail { None } else { Some(self.step(p, then, by, depth)?) };
                let callee = &p.actions[action.index()];
                let at = self.locals.len() as u32;
                self.locals.extend(callee.locals.iter().cloned());
                if !args.is_empty() {
                    self.calls.insert(LocalId(at), *action);
                }
                let mut body = self.step(p, &callee.body, at, depth)?;
                if let Some(then) = &then {
                    body = self.then(body, local(l), then, depth)?;
                }
                for (i, arg) in args.iter().enumerate().rev() {
                    let value = moved(p, arg, by)?;
                    body = Step::Let { local: LocalId(at + i as u32), value, then: Box::new(body) };
                }
                body
            }
        })
    }

    /// `body` with `then` run on each state it yields, bound to `local`.
    fn then(
        &mut self,
        body: Step,
        local: LocalId,
        then: &Step,
        depth: usize,
    ) -> Result<Step, Decline> {
        self.count(depth)?;
        let depth = depth + 1;
        let mut go = |s: Step| self.then(s, local, then, depth);
        Ok(match body {
            Step::Stop => Step::Stop,
            Step::Yield(value) => {
                // Each yield gets a copy.
                self.steps += then.nodes().count();
                self.count(depth)?;
                Step::Let { local, value, then: Box::new(then.clone()) }
            }
            Step::Let { local, value, then } => {
                Step::Let { local, value, then: Box::new(go(*then)?) }
            }
            Step::OneOf { local, domain, then } => {
                Step::OneOf { local, domain, then: Box::new(go(*then)?) }
            }
            Step::Any(arms) => Step::Any(arms.into_iter().map(go).collect::<Result<_, _>>()?),
            Step::If { cond, then, otherwise } => {
                Step::If { cond, then: Box::new(go(*then)?), otherwise: Box::new(go(*otherwise)?) }
            }
            Step::Match { scrutinee, arms } => Step::Match {
                scrutinee,
                arms: arms
                    .into_iter()
                    .map(|(p, s)| Ok((p, go(s)?)))
                    .collect::<Result<_, Decline>>()?,
            },
            // Its outcomes are successors, and not states to go on from.
            Step::Random { .. } | Step::Bind { .. } => return Err(Decline::Probability),
        })
    }
}

/// The most raw emissions one run of `step` can make, or none if there is no bound here: a
/// yield is one, a branch the most of its arms, and a choice the sum of its arms.
pub(crate) fn emissions(step: &Step) -> Option<usize> {
    match step {
        Step::Stop => Some(0),
        Step::Yield(_) => Some(1),
        Step::Let { then, .. } => emissions(then),
        Step::If { then, otherwise, .. } => Some(emissions(then)?.max(emissions(otherwise)?)),
        Step::Match { arms, .. } => {
            arms.iter().try_fold(0, |n, (_, arm)| Some(n.max(emissions(arm)?)))
        }
        Step::Any(arms) => arms.iter().try_fold(0, |n, arm| Some(n + emissions(arm)?)),
        Step::OneOf { .. } | Step::Random { .. } | Step::Bind { .. } => None,
    }
}

/// Unrolls an inlined `next`. `interp` must know nothing of the state, so what it finds
/// constant is constant in every state.
pub(crate) fn unroll(inlined: &Inlined, interp: &mut Interp<'_>) -> Result<Vec<Path>, Decline> {
    let mut env: Env = vec![None; inlined.locals.len()];
    if let Some(this) = env.first_mut() {
        *this = Some(interp.parent());
    }
    let paths = Unroller { inlined, interp }.paths(&inlined.body, &mut env)?;
    if interp.spent() {
        return Err(Decline::TooComplex);
    }
    Ok(paths)
}

struct Unroller<'a, 'p> {
    inlined: &'a Inlined,
    interp: &'a mut Interp<'p>,
}

impl Unroller<'_, '_> {
    /// Evaluates with `f`, and says whether that may have failed.
    fn eval<T>(&mut self, f: impl FnOnce(&mut Interp<'_>) -> T) -> (T, bool) {
        self.interp.fx = Default::default();
        let out = f(self.interp);
        (out, self.interp.fx.faults > 0)
    }

    fn paths(&mut self, s: &Step, env: &mut Env) -> Result<Vec<Path>, Decline> {
        if self.interp.spent() {
            return Err(Decline::TooComplex);
        }
        let paths = match s {
            Step::Stop | Step::Yield(_) => vec![Path { step: s.clone(), names: Vec::new() }],
            Step::Let { local, value, then } => {
                let (v, _) = self.eval(|i| i.expr(value, env));
                env[local.index()] = Some(v);
                let mut paths = self.paths(then, env)?;
                let name = match self.inlined.calls.get(local) {
                    Some(action) => Some(self.call(*action, *local, env, paths.len())?),
                    None => None,
                };
                for path in &mut paths {
                    path.wrap(|then| Step::Let { local: *local, value: value.clone(), then });
                    path.names.splice(0..0, name.clone());
                }
                paths
            }
            Step::If { cond, then, otherwise } => {
                let (c, fails) = self.eval(|i| i.expr(cond, env));
                match c.single() {
                    // The test is the same in every state: `next` always goes one way.
                    Some(Value::Bool(b)) if !fails => {
                        return self.paths(if *b { then } else { otherwise }, env);
                    }
                    _ => {}
                }
                let (mut a, mut b) = (self.paths(then, env)?, self.paths(otherwise, env)?);
                if let ([x], [y]) = (a.as_mut_slice(), b.as_mut_slice()) {
                    let mut names = std::mem::take(&mut x.names);
                    names.append(&mut y.names);
                    let step = Step::If {
                        cond: cond.clone(),
                        then: Box::new(x.take()),
                        otherwise: Box::new(y.take()),
                    };
                    return Ok(vec![Path { step, names }]);
                }
                // A branch that only stops is in the other's paths already. One with work before
                // it stops isn't: that work may fail.
                a.retain(|p| p.step != Step::Stop);
                b.retain(|p| p.step != Step::Stop);
                for path in &mut a {
                    path.wrap(|then| Step::If {
                        cond: cond.clone(),
                        then,
                        otherwise: Box::new(Step::Stop),
                    });
                }
                for path in &mut b {
                    path.wrap(|otherwise| Step::If {
                        cond: cond.clone(),
                        then: Box::new(Step::Stop),
                        otherwise,
                    });
                }
                if a.is_empty() && b.is_empty() {
                    a.push(Path {
                        step: Step::If {
                            cond: cond.clone(),
                            then: Box::new(Step::Stop),
                            otherwise: Box::new(Step::Stop),
                        },
                        names: Vec::new(),
                    });
                }
                a.append(&mut b);
                a
            }
            Step::Match { scrutinee, arms } => {
                let (taken, _) = self.eval(|i| {
                    let v = i.expr(scrutinee, env);
                    i.taken(&v, arms.iter().map(|(p, _)| p))
                });
                let mut all: Vec<Vec<Path>> = arms
                    .iter()
                    .map(|_| vec![Path { step: Step::Stop, names: Vec::new() }])
                    .collect();
                for Taken { arm, binds } in taken {
                    binds.into_iter().for_each(|(l, av)| env[l.index()] = Some(av));
                    all[arm] = self.paths(&arms[arm].1, env)?;
                }
                // The arms, but for `arm`, whose body is `step`.
                let with = |arm: usize, step: Step| {
                    let mut step = Some(step);
                    let body = |i| if i == arm { step.take() } else { None };
                    let bodies: Vec<_> = (0..arms.len()).map(body).collect();
                    Step::Match {
                        scrutinee: scrutinee.clone(),
                        arms: arms
                            .iter()
                            .zip(bodies)
                            .map(|((p, _), s)| (p.clone(), s.unwrap_or(Step::Stop)))
                            .collect(),
                    }
                };
                if all.iter().all(|paths| paths.len() == 1) {
                    let mut names = Vec::new();
                    let mut bodies = Vec::new();
                    for (path, (pattern, _)) in all.into_iter().flatten().zip(arms) {
                        names.extend(path.names);
                        bodies.push((pattern.clone(), path.step));
                    }
                    let step = Step::Match { scrutinee: scrutinee.clone(), arms: bodies };
                    return Ok(vec![Path { step, names }]);
                }
                let mut out = Vec::new();
                for (arm, paths) in all.into_iter().enumerate() {
                    for Path { step, names } in paths {
                        if step != Step::Stop {
                            out.push(Path { step: with(arm, step), names });
                        }
                    }
                }
                if out.is_empty() {
                    out.push(Path { step: with(0, Step::Stop), names: Vec::new() });
                }
                out
            }
            Step::Any(arms) => {
                let mut out = Vec::new();
                for arm in arms {
                    out.extend(self.paths(arm, env)?);
                    self.check(&out)?;
                }
                choice(out)
            }
            Step::OneOf { local, domain, then } => {
                let ty = self.inlined.locals[local.index()].ty;
                let mut out = Vec::new();
                for v in self.constant_domain(domain, env)? {
                    // Itself, as an expression, and in a name.
                    let size = size(&v);
                    if !self.interp.copy(3 * size) {
                        return Err(Decline::TooComplex);
                    }
                    env[local.index()] = Some(Av::known(v.clone()));
                    let span = match domain {
                        Domain::Set(set) | Domain::Seq(set) => set.span,
                        Domain::Type(_) => self.inlined.locals[local.index()].span,
                    };
                    let value = literal(self.interp.p, &v, ty, span).ok_or(Decline::TooComplex)?;
                    let name = format!(
                        "{} = {}",
                        self.inlined.locals[local.index()].name,
                        v.show(self.interp.p)
                    );
                    let paths = self.paths(then, env)?;
                    if !self.interp.copy(2 * size * paths.len() as u64) {
                        return Err(Decline::TooComplex);
                    }
                    for mut path in paths {
                        if path.step != Step::Stop {
                            path.wrap(|then| Step::Let {
                                local: *local,
                                value: value.clone(),
                                then,
                            });
                        }
                        path.names.insert(0, name.clone());
                        out.push(path);
                    }
                    self.check(&out)?;
                }
                choice(out)
            }
            Step::Random { .. } | Step::Bind { .. } => return Err(Decline::Probability),
        };
        self.check(&paths)?;
        Ok(paths)
    }

    /// Stops before the paths multiply: a few that yield nothing are allowed on top.
    fn check(&self, paths: &[Path]) -> Result<(), Decline> {
        let gates = paths.iter().filter(|p| emissions(&p.step) != Some(0)).count();
        if gates > MAX_INSTANCES || paths.len() > 8 * MAX_INSTANCES {
            return Err(Decline::TooManyInstances);
        }
        Ok(())
    }

    /// The elements of a domain that is the same in every state, in order.
    fn constant_domain(&mut self, domain: &Domain, env: &mut Env) -> Result<Vec<Value>, Decline> {
        match domain {
            Domain::Type(ty) => self.interp.values(*ty).ok_or(Decline::TooManyInstances),
            Domain::Set(set) | Domain::Seq(set) => {
                let (av, fails) = self.eval(|i| i.expr(set, env));
                match av.single() {
                    Some(Value::Set(items) | Value::Seq(items)) if !fails => {
                        if !self.interp.copy(total(items)) {
                            return Err(Decline::TooComplex);
                        }
                        Ok(items.clone())
                    }
                    // The set is known, but finding it may fail.
                    Some(_) => Err(Decline::FalliblePrefix),
                    None => Err(Decline::MultipleEmissions),
                }
            }
        }
    }

    /// The name of a call of `action` whose first parameter is `first`, for `paths` paths. The
    /// arguments after it are bound by now.
    fn call(
        &mut self,
        action: ActionId,
        first: LocalId,
        env: &Env,
        paths: usize,
    ) -> Result<String, Decline> {
        let p = self.interp.p;
        let a = &p.actions[action.index()];
        let args = (0..a.params).filter_map(|i| env[(first.0 + i) as usize].as_ref()?.single());
        if !self.interp.copy(total(args) * (1 + paths as u64)) {
            return Err(Decline::TooComplex);
        }
        let arg = |i: u32| {
            let local = &a.locals[i as usize];
            let value = env[(first.0 + i) as usize].as_ref()?.single()?;
            Some(format!("{} = {}", local.name, value.show(p)))
        };
        let args: Vec<String> = (0..a.params).filter_map(arg).collect();
        Ok(format!("{}({})", a.name, args.join(", ")))
    }
}

/// The paths of a choice. One that only stops, without anything before it, does nothing; if all
/// do, one is kept, to carry the work before the choice.
fn choice(mut paths: Vec<Path>) -> Vec<Path> {
    paths.retain(|p| p.step != Step::Stop);
    if paths.is_empty() {
        paths.push(Path { step: Step::Stop, names: Vec::new() });
    }
    paths
}

impl Path {
    fn take(&mut self) -> Step {
        std::mem::replace(&mut self.step, Step::Stop)
    }

    fn wrap(&mut self, f: impl FnOnce(Box<Step>) -> Step) {
        let step = self.take();
        self.step = f(Box::new(step));
    }
}
