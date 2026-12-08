//! Every input of a model's step actions over their finite domains, for a test to probe from
//! each state it reaches (RFD0016's `Action::all()`): an action's arguments after `self`, each
//! listed from its type, as the trace's JSON writes them.

use spock_ir::{BinOp, ConstId, ExprKind, Program, Ty, Type, TypeDefKind, UnOp, Value};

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
/// of inputs: an `Int` or sequence argument, a range bound the engine didn't evaluate and
/// that isn't a literal, or more than [`MAX_INPUTS`] inputs.
pub fn domains(program: &Program, consts: Option<&[Value]>, params: &[Ty]) -> Domains {
    let mut total: usize = 1;
    let mut out = Vec::new();
    for ty in params {
        let values = values(program, consts, *ty, &mut Vec::new())?;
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
