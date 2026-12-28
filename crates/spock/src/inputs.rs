//! Every input of a model's step actions over their finite domains, for a test to probe from
//! each state it reaches (RFD0016's `Action::all()`): an action's arguments after `self`, each
//! listed from its type, as the trace's JSON writes them. An argument whose type has no finite
//! list, as `Int`, takes the values `next` binds it to instead, when `next` fixes them
//! (`any c in 0..=MAX { self.read(c) }`, a literal), and not from the state.

use std::collections::HashMap;

use spock_ir::{
    ActionId, BinOp, Builtin, ConstId, Domain, Expr, ExprKind, LocalId, Program, Step, Ty, Type,
    TypeDefKind, UnOp, Value,
};

/// The most values one argument's type, or one action's inputs, may list.
pub const MAX_INPUTS: usize = 10_000;

/// The values of each argument of an action, or why they can't be listed.
pub type Domains = Result<Vec<Vec<serde_json::Value>>, String>;

/// The model's constants, as the engine evaluates them, for range bounds such as
/// `const N: Int = { w for w: Write }.len();`. `None` when the engine stops before it has
/// them (an assumption or an initial state fails); bounds are then read as literals.
pub fn constants(program: &Program) -> Option<Vec<Value>> {
    let options = spock_engine::Options { workers: 1, ..Default::default() };
    match spock_engine::seed(program, &options) {
        spock_engine::Seed::Ready { consts, .. } if consts.len() == program.consts.len() => {
            Some(consts)
        }
        _ => None,
    }
}

/// The values of each of `params`, in the trace's JSON, or why the action has no finite list
/// of inputs: an `Int` or sequence argument that `next` doesn't bind to a fixed list
/// (`bound`, from [`bound`]), a range bound the engine didn't evaluate and that isn't a
/// literal, or more than [`MAX_INPUTS`] inputs.
pub fn domains(
    program: &Program,
    consts: Option<&[Value]>,
    params: &[Ty],
    bound: Option<&Args>,
) -> Domains {
    let mut total: usize = 1;
    let mut out = Vec::new();
    for (i, ty) in params.iter().enumerate() {
        let values = match values(program, consts, *ty, &mut Vec::new()) {
            Ok(values) => values,
            Err(why) => match bound.and_then(|b| b.get(i)).and_then(Option::as_ref) {
                Some(values) => values.clone(),
                None => return Err(why),
            },
        };
        total = total.saturating_mul(values.len());
        if total > MAX_INPUTS {
            return Err(format!("more than {MAX_INPUTS} inputs"));
        }
        out.push(values.iter().map(|v| spock_report::json::value_json(program, v)).collect());
    }
    Ok(out)
}

fn values(
    program: &Program,
    consts: Option<&[Value]>,
    ty: Ty,
    open: &mut Vec<spock_ir::TypeId>,
) -> Result<Vec<Value>, String> {
    let capped = |n: usize| {
        if n > MAX_INPUTS {
            Err(format!("{} has more than {MAX_INPUTS} values", program.show(ty)))
        } else {
            Ok(())
        }
    };
    Ok(match program.ty(ty) {
        Type::Bool => vec![Value::Bool(false), Value::Bool(true)],
        Type::Range { lo, hi } => {
            let (lo, hi) = (const_int(program, consts, *lo)?, const_int(program, consts, *hi)?);
            if hi >= lo {
                capped(usize::try_from(hi - lo).unwrap_or(usize::MAX).saturating_add(1))?;
            }
            (lo..=hi).map(Value::Int).collect()
        }
        Type::Int => return Err("an Int argument has no finite list of values".into()),
        Type::Nat => return Err("a Nat argument has no finite list of values".into()),
        Type::Float(_) => return Err("a Float argument has no finite list of values".into()),
        Type::Rational => return Err("a Rational argument has no finite list of values".into()),
        Type::Char => return Err("a Char argument has no finite list of values".into()),
        Type::String => return Err("a String argument has no finite list of values".into()),
        Type::Seq(_) => return Err("a sequence argument has no finite list of values".into()),
        Type::BitVec(_) => {
            return Err("a fixed-width argument's values aren't listed; use a range".into());
        }
        Type::Tuple(items) => {
            let lists = items
                .iter()
                .map(|t| values(program, consts, *t, open))
                .collect::<Result<Vec<_>, _>>()?;
            product(&lists, ty, program)?.into_iter().map(Value::Tuple).collect()
        }
        Type::Set(item) => {
            let items = values(program, consts, *item, open)?;
            if items.len() >= usize::BITS as usize || 1usize << items.len() > MAX_INPUTS {
                return Err(format!("{} has more than {MAX_INPUTS} values", program.show(ty)));
            }
            (0..1usize << items.len())
                .map(|mask| {
                    Value::Set(
                        items
                            .iter()
                            .enumerate()
                            .filter(|(i, _)| mask >> i & 1 == 1)
                            .map(|(_, v)| v.clone())
                            .collect(),
                    )
                })
                .collect()
        }
        Type::Map(key, value) => {
            // Each key is absent or maps to one of the values.
            let keys = values(program, consts, *key, open)?;
            let vals = values(program, consts, *value, open)?;
            let mut maps: Vec<Vec<(Value, Value)>> = vec![Vec::new()];
            for k in &keys {
                capped(maps.len().saturating_mul(vals.len() + 1))?;
                let mut next = Vec::new();
                for m in &maps {
                    next.push(m.clone());
                    for v in &vals {
                        let mut m = m.clone();
                        m.push((k.clone(), v.clone()));
                        next.push(m);
                    }
                }
                maps = next;
            }
            maps.into_iter().map(Value::Map).collect()
        }
        Type::Def(id) => {
            if open.contains(id) {
                return Err(format!("{} contains itself", program.def(*id).name));
            }
            open.push(*id);
            let def = program.def(*id);
            let out = match &def.kind {
                TypeDefKind::Atoms(atoms) => {
                    (0..atoms.len() as u32).map(|i| Value::Atom(*id, i)).collect()
                }
                TypeDefKind::Abstract => {
                    return Err(format!("type {} has no atoms in this model", def.name));
                }
                TypeDefKind::Struct(fields) => {
                    let lists = fields
                        .iter()
                        .map(|f| values(program, consts, f.ty, open))
                        .collect::<Result<Vec<_>, _>>()?;
                    product(&lists, ty, program)?
                        .into_iter()
                        .map(|vs| Value::Struct(*id, vs))
                        .collect()
                }
                TypeDefKind::Variant(ctors) => {
                    let mut out = Vec::new();
                    for (i, ctor) in ctors.iter().enumerate() {
                        let lists = ctor
                            .fields
                            .iter()
                            .map(|f| values(program, consts, f.ty, open))
                            .collect::<Result<Vec<_>, _>>()?;
                        for vs in product(&lists, ty, program)? {
                            out.push(Value::Ctor(*id, i as u32, vs));
                        }
                        capped(out.len())?;
                    }
                    out
                }
            };
            open.pop();
            out
        }
    })
}

/// Every choice of one value from each list, the first list varying slowest.
fn product(lists: &[Vec<Value>], ty: Ty, program: &Program) -> Result<Vec<Vec<Value>>, String> {
    let mut out: Vec<Vec<Value>> = vec![Vec::new()];
    for list in lists {
        if out.len().saturating_mul(list.len()) > MAX_INPUTS {
            return Err(format!("{} has more than {MAX_INPUTS} values", program.show(ty)));
        }
        out = out
            .iter()
            .flat_map(|prefix| {
                list.iter().map(move |v| {
                    let mut p = prefix.clone();
                    p.push(v.clone());
                    p
                })
            })
            .collect();
    }
    Ok(out)
}

/// A range bound's value: the engine's, or else a literal, possibly negated, or an integer
/// expression of other such constants.
fn const_int(program: &Program, consts: Option<&[Value]>, id: ConstId) -> Result<i64, String> {
    if let Some(Value::Int(n)) = consts.and_then(|c| c.get(id.index())) {
        return Ok(*n);
    }
    fn eval(program: &Program, e: &spock_ir::Expr, depth: u32) -> Option<i64> {
        if depth > 64 {
            return None;
        }
        match &e.kind {
            ExprKind::Int(n) => Some(*n),
            ExprKind::Const(c) => {
                eval(program, program.consts[c.index()].value.as_ref()?, depth + 1)
            }
            ExprKind::Unary(UnOp::Neg, a) => eval(program, a, depth + 1)?.checked_neg(),
            ExprKind::Binary(op, a, b) => {
                let (a, b) = (eval(program, a, depth + 1)?, eval(program, b, depth + 1)?);
                match op {
                    BinOp::Add => a.checked_add(b),
                    BinOp::Sub => a.checked_sub(b),
                    BinOp::Mul => a.checked_mul(b),
                    _ => None,
                }
            }
            _ => None,
        }
    }
    let c = &program.consts[id.index()];
    c.value
        .as_ref()
        .and_then(|e| eval(program, e, 0))
        .ok_or_else(|| format!("the range bound {} has no value", c.name))
}

/// Per argument after `self`, the values `next`'s call sites pass it, or `None` where a call
/// site passes one it doesn't fix (read from the state, computed from one).
pub type Args = Vec<Option<Vec<Value>>>;

/// Each action's [`Args`], by name, over every call `next` makes in tail position, through the
/// actions it calls: `any c in 0..=MAX_CTX { self.read(n, c) }` binds `read`'s `c` to
/// `0..=MAX_CTX`, `self.assign(n, 1)` its argument to 1. An argument is fixed when every call
/// site fixes it; its values are their union.
pub fn bound(program: &Program, consts: Option<&[Value]>) -> HashMap<String, Args> {
    let mut walk = Bound { program, consts, out: HashMap::new(), open: Vec::new() };
    let next = program.model.next;
    let mut env = Env::new();
    walk.action(next, &mut env);
    walk.out
}

/// What each local of the action being walked is fixed to; a local not in it isn't fixed.
type Env = HashMap<LocalId, Vec<Value>>;

struct Bound<'a> {
    program: &'a Program,
    consts: Option<&'a [Value]>,
    out: HashMap<String, Args>,
    /// The actions being walked, so a call back into one stops.
    open: Vec<ActionId>,
}

impl Bound<'_> {
    fn action(&mut self, id: ActionId, env: &mut Env) {
        if self.open.contains(&id) {
            return;
        }
        self.open.push(id);
        let body = &self.program.actions[id.index()].body;
        self.step(body, env);
        self.open.pop();
    }

    fn step(&mut self, step: &Step, env: &mut Env) {
        match step {
            Step::Yield(_) | Step::Stop | Step::Random { .. } => {}
            Step::Let { local, value, then } => {
                let fixed = self.eval(value, env);
                self.with(*local, fixed, then, env);
            }
            Step::OneOf { local, domain, then } => {
                let fixed = self.domain(domain, env);
                self.with(*local, fixed, then, env);
            }
            Step::Any(branches) => branches.iter().for_each(|b| self.step(b, env)),
            Step::If { then, otherwise, .. } => {
                self.step(then, env);
                self.step(otherwise, env);
            }
            // A pattern's locals aren't fixed: they are new, so they aren't in `env`.
            Step::Match { arms, .. } => arms.iter().for_each(|(_, body)| self.step(body, env)),
            Step::Bind { local, action, args, then } => {
                let tail = matches!(
                    then.as_ref(),
                    Step::Yield(Expr { kind: ExprKind::Local(l), .. }) if l == local
                );
                if tail {
                    self.call(*action, args, env);
                }
                self.step(then, env);
            }
        }
    }

    /// Walks `then` with `local` fixed to `fixed` (or not fixed), as it was after.
    fn with(&mut self, local: LocalId, fixed: Option<Vec<Value>>, then: &Step, env: &mut Env) {
        let before = match fixed {
            Some(values) => env.insert(local, values),
            None => env.remove(&local),
        };
        self.step(then, env);
        match before {
            Some(values) => env.insert(local, values),
            None => env.remove(&local),
        };
    }

    /// Records a call's arguments after `self`, then walks the callee with its parameters fixed
    /// as they are here.
    fn call(&mut self, id: ActionId, args: &[Expr], env: &Env) {
        let callee = &self.program.actions[id.index()];
        let skip = usize::from(callee.locals.first().is_some_and(|l| l.name == "self"));
        let fixed: Vec<Option<Vec<Value>>> = args.iter().map(|a| self.eval(a, env)).collect();
        let args: Args = fixed.iter().skip(skip).cloned().collect();
        match self.out.get_mut(&callee.name) {
            None => {
                self.out.insert(callee.name.clone(), args);
            }
            Some(seen) => {
                for (s, a) in seen.iter_mut().zip(args) {
                    *s = match (s.take(), a) {
                        (Some(mut s), Some(a)) => {
                            for v in a {
                                if !s.contains(&v) {
                                    s.push(v);
                                }
                            }
                            (s.len() <= MAX_INPUTS).then_some(s)
                        }
                        _ => None,
                    };
                }
            }
        }
        let mut inner = Env::new();
        for (i, values) in fixed.into_iter().enumerate() {
            if let Some(values) = values {
                inner.insert(LocalId(i as u32), values);
            }
        }
        self.action(id, &mut inner);
    }

    fn domain(&self, domain: &Domain, env: &Env) -> Option<Vec<Value>> {
        match domain {
            Domain::Type(ty) => values(self.program, self.consts, *ty, &mut Vec::new()).ok(),
            Domain::Set(e) => match &e.kind {
                ExprKind::Set(items) => {
                    let mut out: Vec<Value> = Vec::new();
                    for item in items {
                        for v in self.eval(item, env)? {
                            if !out.contains(&v) {
                                out.push(v);
                            }
                        }
                    }
                    Some(out)
                }
                ExprKind::Builtin(b @ (Builtin::RangeSet | Builtin::RangeSetExcl), ab) => {
                    let [lo, hi] = ab.as_slice() else { return None };
                    let (lo, hi) = (self.int(lo, env)?, self.int(hi, env)?);
                    let hi = if *b == Builtin::RangeSet { hi } else { hi.checked_sub(1)? };
                    if hi >= lo && hi.checked_sub(lo)? >= MAX_INPUTS as i64 {
                        return None;
                    }
                    Some((lo..=hi).map(Value::Int).collect())
                }
                _ => None,
            },
            // Only `sum` and sequence comprehensions range over one, never a step's binder.
            Domain::Seq(_) => None,
        }
    }

    /// An expression's one fixed integer value.
    fn int(&self, e: &Expr, env: &Env) -> Option<i64> {
        match self.eval(e, env)?.as_slice() {
            [Value::Int(n)] => Some(*n),
            _ => None,
        }
    }

    /// The values an expression may have where `env` holds, or `None` if it depends on
    /// anything else.
    fn eval(&self, e: &Expr, env: &Env) -> Option<Vec<Value>> {
        let all = |items: &[Expr]| -> Option<Vec<Vec<Value>>> {
            let lists = items.iter().map(|i| self.eval(i, env)).collect::<Option<Vec<_>>>()?;
            let mut out: Vec<Vec<Value>> = vec![Vec::new()];
            for list in lists {
                if out.len().saturating_mul(list.len()) > MAX_INPUTS {
                    return None;
                }
                out = out
                    .iter()
                    .flat_map(|p| {
                        list.iter().map(move |v| {
                            let mut p = p.clone();
                            p.push(v.clone());
                            p
                        })
                    })
                    .collect();
            }
            Some(out)
        };
        Some(match &e.kind {
            ExprKind::Bool(b) => vec![Value::Bool(*b)],
            ExprKind::Int(n) => vec![Value::Int(*n)],
            ExprKind::Atom(t, i) => vec![Value::Atom(*t, *i)],
            ExprKind::Const(c) => match self.consts.and_then(|c2| c2.get(c.index())) {
                Some(v) => vec![v.clone()],
                None => vec![Value::Int(const_int(self.program, None, *c).ok()?)],
            },
            ExprKind::Local(l) => env.get(l)?.clone(),
            ExprKind::Unary(op, a) => self
                .eval(a, env)?
                .into_iter()
                .map(|v| match (op, v) {
                    (UnOp::Neg, Value::Int(n)) => n.checked_neg().map(Value::Int),
                    (UnOp::Not, Value::Bool(b)) => Some(Value::Bool(!b)),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?,
            ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul), a, b) => {
                let mut out = Vec::new();
                for pair in all(&[a.as_ref().clone(), b.as_ref().clone()])? {
                    let [Value::Int(x), Value::Int(y)] = pair.as_slice() else { return None };
                    let v = Value::Int(match op {
                        BinOp::Add => x.checked_add(*y)?,
                        BinOp::Sub => x.checked_sub(*y)?,
                        _ => x.checked_mul(*y)?,
                    });
                    if !out.contains(&v) {
                        out.push(v);
                    }
                }
                out
            }
            ExprKind::Tuple(items) => all(items)?.into_iter().map(Value::Tuple).collect(),
            ExprKind::Struct(t, items) => {
                all(items)?.into_iter().map(|vs| Value::Struct(*t, vs)).collect()
            }
            ExprKind::Ctor(t, i, items) => {
                all(items)?.into_iter().map(|vs| Value::Ctor(*t, *i, vs)).collect()
            }
            _ => return None,
        })
    }
}
