//! Values as the footprint analysis computes them: spock's order, and what the operators and
//! built-in functions do to known arguments.
//!
//! These must agree with the engine (`order.rs`, `rt.rs`) or give up with [`Res::Unknown`]: the
//! analysis drops a read or a write on the strength of them.

use std::cmp::Ordering;

use spock_ir::{
    BinOp, Builtin, Expr, ExprKind, LocalId, Pattern, Program, Span, Ty, Type, TypeDefKind, UnOp,
    Value,
};

/// The most elements a collection the analysis builds may have.
const MAX_COLLECTION: usize = 1024;

/// A value in spock's order, which [`Value`] alone doesn't have. Its sets and maps are sorted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Val(pub Value);

impl Ord for Val {
    fn cmp(&self, other: &Self) -> Ordering {
        compare(&self.0, &other.0)
    }
}

impl PartialOrd for Val {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Spock's order (RFD0001), as `order::cmp` has it on words.
pub(crate) fn compare(a: &Value, b: &Value) -> Ordering {
    fn all(a: &[Value], b: &[Value]) -> Ordering {
        a.iter()
            .zip(b)
            .map(|(x, y)| compare(x, y))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| a.len().cmp(&b.len()))
    }
    match (a, b) {
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Int(a), Value::Int(b)) => a.cmp(b),
        (Value::Atom(s, a), Value::Atom(t, b)) => (s, a).cmp(&(t, b)),
        (Value::Ctor(s, a, xs), Value::Ctor(t, b, ys)) => {
            (s, a).cmp(&(t, b)).then_with(|| all(xs, ys))
        }
        (Value::Struct(_, xs), Value::Struct(_, ys)) | (Value::Tuple(xs), Value::Tuple(ys)) => {
            all(xs, ys)
        }
        (Value::Set(xs), Value::Set(ys)) | (Value::Seq(xs), Value::Seq(ys)) => {
            xs.len().cmp(&ys.len()).then_with(|| all(xs, ys))
        }
        (Value::Map(xs), Value::Map(ys)) => xs.len().cmp(&ys.len()).then_with(|| {
            xs.iter()
                .zip(ys)
                .map(|((k, v), (l, w))| compare(k, l).then_with(|| compare(v, w)))
                .find(|o| o.is_ne())
                .unwrap_or(Ordering::Equal)
        }),
        // The analysis makes no value of any other type, and never compares two types. This only
        // keeps the order total.
        _ if a == b => Ordering::Equal,
        _ => format!("{a:?}").cmp(&format!("{b:?}")),
    }
}

/// How many values `v` is made of, itself included. Two parts that the engine shares are counted
/// twice: here each has a tree of its own.
pub(crate) fn size(v: &Value) -> u64 {
    1 + match v {
        Value::Struct(_, xs)
        | Value::Ctor(_, _, xs)
        | Value::Tuple(xs)
        | Value::Set(xs)
        | Value::Seq(xs) => total(xs),
        Value::Map(ps) => ps.iter().map(|(k, v)| size(k) + size(v)).sum(),
        _ => 0,
    }
}

/// The [`size`] of all of `vs`.
pub(crate) fn total<'a>(vs: impl IntoIterator<Item = &'a Value>) -> u64 {
    vs.into_iter().map(size).sum()
}

/// At least as many values as [`binary`] copies or compares.
pub(crate) fn binary_cost(op: BinOp, a: &Value, b: &Value) -> u64 {
    match op {
        // It is looked up in a sorted set.
        BinOp::In => size(a),
        _ => size(a) + size(b),
    }
}

/// At least as many values as [`builtin`] copies.
pub(crate) fn builtin_cost(b: Builtin, args: &[&Value]) -> u64 {
    match (b, args) {
        (Builtin::Len, _) => 1,
        (Builtin::Head, [Value::Seq(xs)]) | (Builtin::Min, [Value::Set(xs)]) => {
            1 + total(xs.first())
        }
        (Builtin::Max, [Value::Set(xs)]) => 1 + total(xs.last()),
        (Builtin::Subsets, [set @ Value::Set(items)]) if items.len() <= 6 => {
            size(set) << items.len()
        }
        (Builtin::Maps, [keys @ Value::Set(ks), Value::Set(vs)]) if ks.len() <= 8 => {
            // Too many are never made.
            let n = (vs.len() as u64).saturating_pow(ks.len() as u32).min(256);
            let each = size(keys) + ks.len() as u64 * vs.iter().map(size).max().unwrap_or(0);
            // They are built up a key at a time, each time at least twice as many if there are two
            // values.
            let times = if vs.len() < 2 { 1 + ks.len() as u64 } else { 2 };
            n.saturating_mul(each).saturating_mul(times)
        }
        _ => 1 + total(args.iter().copied()),
    }
}

/// At least as many values as [`part`] copies.
pub(crate) fn part_cost(v: &Value, i: u32) -> u64 {
    match v {
        Value::Struct(_, xs) | Value::Tuple(xs) => 1 + total(xs.get(i as usize)),
        _ => 1,
    }
}

/// At least as many values as [`element`] copies.
pub(crate) fn element_cost(seq: &Value, i: &Value, new: Option<&Value>) -> u64 {
    match (seq, i, new) {
        (_, _, Some(new)) => size(seq) + size(new),
        (Value::Seq(xs), Value::Int(i), None) => {
            1 + total(usize::try_from(*i).ok().and_then(|i| xs.get(i)))
        }
        _ => 1,
    }
}

/// What an operation on known values gives.
pub(crate) enum Res {
    Ok(Value),
    /// The engine reports an error.
    Fails,
    /// Not computed here: any value, or an error.
    Unknown,
}

impl Res {
    fn or_fails(v: Option<Value>) -> Res {
        v.map_or(Res::Fails, Res::Ok)
    }
}

/// The set of `items`.
pub(crate) fn set(mut items: Vec<Value>) -> Value {
    items.sort_by(compare);
    items.dedup();
    Value::Set(items)
}

fn contains(set: &[Value], x: &Value) -> bool {
    set.binary_search_by(|y| compare(y, x)).is_ok()
}

fn collection(v: Value) -> Res {
    match &v {
        Value::Set(items) | Value::Seq(items) if items.len() > MAX_COLLECTION => Res::Unknown,
        _ => Res::Ok(v),
    }
}

pub(crate) fn unary(op: UnOp, a: &Value) -> Res {
    match (op, a) {
        (UnOp::Not, Value::Bool(b)) => Res::Ok(Value::Bool(!b)),
        (UnOp::Neg, Value::Int(n)) => Res::or_fails(n.checked_neg().map(Value::Int)),
        _ => Res::Unknown,
    }
}

/// Every operator but the three that may not evaluate their right side.
pub(crate) fn binary(op: BinOp, a: &Value, b: &Value) -> Res {
    match (op, a, b) {
        (BinOp::Eq, ..) => Res::Ok(Value::Bool(a == b)),
        (BinOp::Ne, ..) => Res::Ok(Value::Bool(a != b)),
        (_, Value::Int(x), Value::Int(y)) => {
            let n = match op {
                BinOp::Lt => return Res::Ok(Value::Bool(x < y)),
                BinOp::Le => return Res::Ok(Value::Bool(x <= y)),
                BinOp::Gt => return Res::Ok(Value::Bool(x > y)),
                BinOp::Ge => return Res::Ok(Value::Bool(x >= y)),
                BinOp::Add => x.checked_add(*y),
                BinOp::Sub => x.checked_sub(*y),
                BinOp::Mul => x.checked_mul(*y),
                BinOp::Div | BinOp::Rem if *y == 0 => None,
                // `i64::MIN / -1`, whose remainder needn't be an error.
                BinOp::Div | BinOp::Rem if *y == -1 && *x == i64::MIN => return Res::Unknown,
                BinOp::Div => x.checked_div(*y),
                BinOp::Rem => x.checked_rem(*y),
                _ => return Res::Unknown,
            };
            Res::or_fails(n.map(Value::Int))
        }
        (BinOp::In, x, Value::Set(s)) => Res::Ok(Value::Bool(contains(s, x))),
        (_, Value::Set(x), Value::Set(y)) => match op {
            BinOp::Union => collection(set(x.iter().chain(y).cloned().collect())),
            BinOp::Intersect => {
                Res::Ok(Value::Set(x.iter().filter(|v| contains(y, v)).cloned().collect()))
            }
            BinOp::Diff => {
                Res::Ok(Value::Set(x.iter().filter(|v| !contains(y, v)).cloned().collect()))
            }
            BinOp::Subset => Res::Ok(Value::Bool(x.iter().all(|v| contains(y, v)))),
            _ => Res::Unknown,
        },
        (BinOp::Concat, Value::Seq(x), Value::Seq(y)) => {
            collection(Value::Seq(x.iter().chain(y).cloned().collect()))
        }
        _ => Res::Unknown,
    }
}

fn range(lo: i64, hi: i64) -> Res {
    if lo > hi {
        return Res::Ok(Value::Set(Vec::new()));
    }
    if hi.abs_diff(lo) >= MAX_COLLECTION as u64 {
        return Res::Unknown;
    }
    Res::Ok(Value::Set((lo..=hi).map(Value::Int).collect()))
}

pub(crate) fn builtin(b: Builtin, args: &[&Value]) -> Res {
    match (b, args) {
        (Builtin::Len, [Value::Set(xs) | Value::Seq(xs)]) => Res::Ok(Value::Int(xs.len() as i64)),
        (Builtin::Len, [Value::Map(ps)]) => Res::Ok(Value::Int(ps.len() as i64)),
        (Builtin::Keys, [Value::Map(ps)]) => {
            Res::Ok(Value::Set(ps.iter().map(|(k, _)| k.clone()).collect()))
        }
        (Builtin::HasKey, [Value::Map(ps), k]) => {
            Res::Ok(Value::Bool(ps.iter().any(|(l, _)| l == *k)))
        }
        (Builtin::Remove, [Value::Map(ps), k]) => {
            Res::Ok(Value::Map(ps.iter().filter(|(l, _)| l != *k).cloned().collect()))
        }
        (Builtin::RangeSet, [Value::Int(lo), Value::Int(hi)]) => range(*lo, *hi),
        (Builtin::RangeSetExcl, [Value::Int(lo), Value::Int(hi)]) => match hi.checked_sub(1) {
            Some(last) if lo < hi => range(*lo, last),
            _ => Res::Ok(Value::Set(Vec::new())),
        },
        (Builtin::UnionAll, [Value::Set(sets)]) => {
            let mut all = Vec::new();
            for s in sets {
                let Value::Set(items) = s else { return Res::Unknown };
                all.extend(items.iter().cloned());
            }
            collection(set(all))
        }
        (Builtin::Subsets, [Value::Set(items)]) if items.len() <= 6 => {
            let subset = |mask: u32| {
                let kept = items.iter().enumerate().filter(|(i, _)| mask >> i & 1 == 1);
                Value::Set(kept.map(|(_, v)| v.clone()).collect())
            };
            Res::Ok(set((0..1u32 << items.len()).map(subset).collect()))
        }
        (Builtin::Maps, [Value::Set(keys), Value::Set(values)]) => {
            let count =
                (keys.len() as u32 <= 8).then(|| values.len().checked_pow(keys.len() as u32));
            if !matches!(count, Some(Some(n)) if n <= 256) {
                return Res::Unknown;
            }
            let mut maps = vec![Vec::new()];
            for k in keys {
                maps = maps
                    .iter()
                    .flat_map(|m: &Vec<(Value, Value)>| {
                        values.iter().map(move |v| {
                            let mut m = m.clone();
                            m.push((k.clone(), v.clone()));
                            m
                        })
                    })
                    .collect();
            }
            Res::Ok(set(maps.into_iter().map(Value::Map).collect()))
        }
        (Builtin::Push, [Value::Seq(xs), x]) => {
            collection(Value::Seq(xs.iter().chain([*x]).cloned().collect()))
        }
        (Builtin::Head, [Value::Seq(xs)]) => Res::or_fails(xs.first().cloned()),
        (Builtin::Tail, [Value::Seq(xs)]) => {
            Res::or_fails(xs.split_first().map(|(_, rest)| Value::Seq(rest.to_vec())))
        }
        (Builtin::Slice, [Value::Seq(xs), Value::Int(from), Value::Int(to)]) => {
            let ends = usize::try_from(*from).ok().zip(usize::try_from(*to).ok());
            Res::or_fails(ends.and_then(|(a, b)| xs.get(a..b)).map(|s| Value::Seq(s.to_vec())))
        }
        (Builtin::Elements, [Value::Seq(xs)]) => Res::Ok(set(xs.clone())),
        (Builtin::Min, [Value::Set(xs)]) => Res::or_fails(xs.first().cloned()),
        (Builtin::Max, [Value::Set(xs)]) => Res::or_fails(xs.last().cloned()),
        (Builtin::ToNat, [Value::Int(n)]) => Res::or_fails((*n >= 0).then_some(Value::Int(*n))),
        _ => Res::Unknown,
    }
}

/// Component `i` of a struct or a tuple.
pub(crate) fn part(v: &Value, i: u32) -> Res {
    match v {
        Value::Struct(_, xs) | Value::Tuple(xs) => {
            xs.get(i as usize).cloned().map_or(Res::Unknown, Res::Ok)
        }
        _ => Res::Unknown,
    }
}

/// `v` with its component `i` replaced.
pub(crate) fn with_part(v: &Value, i: u32, new: &Value) -> Res {
    let mut v = v.clone();
    if let Value::Struct(_, xs) | Value::Tuple(xs) = &mut v
        && let Some(x) = xs.get_mut(i as usize)
    {
        *x = new.clone();
        return Res::Ok(v);
    }
    Res::Unknown
}

/// `seq[i]`, or `seq` with its element `i` replaced by `new`.
pub(crate) fn element(seq: &Value, i: &Value, new: Option<&Value>) -> Res {
    let (Value::Seq(xs), Value::Int(i)) = (seq, i) else { return Res::Unknown };
    let Some(at) = usize::try_from(*i).ok().filter(|i| *i < xs.len()) else { return Res::Fails };
    match new {
        None => Res::Ok(xs[at].clone()),
        Some(new) => {
            let mut xs = xs.clone();
            xs[at] = new.clone();
            Res::Ok(Value::Seq(xs))
        }
    }
}

/// Whether `v` matches `pattern`, with what it binds added to `binds`.
pub(crate) fn matches(pattern: &Pattern, v: &Value, binds: &mut Vec<(LocalId, Value)>) -> bool {
    let all = |ps: &[Pattern], xs: &[Value], binds: &mut Vec<_>| {
        ps.len() == xs.len() && ps.iter().zip(xs).all(|(p, x)| matches(p, x, binds))
    };
    match (pattern, v) {
        (Pattern::Wild, _) => true,
        (Pattern::Bind(l), _) => {
            binds.push((*l, v.clone()));
            true
        }
        (Pattern::Bool(a), Value::Bool(b)) => a == b,
        (Pattern::Int(a), Value::Int(b)) => a == b,
        (Pattern::Atom(s, a), Value::Atom(t, b)) => s == t && a == b,
        (Pattern::Ctor(s, a, ps), Value::Ctor(t, b, xs)) => s == t && a == b && all(ps, xs, binds),
        (Pattern::Struct(_, ps), Value::Struct(_, xs)) | (Pattern::Tuple(ps), Value::Tuple(xs)) => {
            all(ps, xs, binds)
        }
        (Pattern::Or(ps), _) => ps.iter().any(|p| {
            let at = binds.len();
            let ok = matches(p, v, binds);
            if !ok {
                binds.truncate(at);
            }
            ok
        }),
        _ => false,
    }
}

/// `v` as an expression of type `ty`, or none if `ty` isn't its type.
pub(crate) fn literal(p: &Program, v: &Value, ty: Ty, span: Span) -> Option<Expr> {
    let list = |xs: &[Value], ty: Ty| -> Option<Vec<Expr>> {
        xs.iter().map(|x| literal(p, x, ty, span)).collect()
    };
    let fields = |xs: &[Value], tys: Vec<Ty>| -> Option<Vec<Expr>> {
        xs.iter().zip(tys).map(|(x, ty)| literal(p, x, ty, span)).collect()
    };
    let kind = match (v, p.ty(ty)) {
        (Value::Bool(b), Type::Bool) => ExprKind::Bool(*b),
        (Value::Int(n), Type::Int | Type::Nat | Type::Range { .. }) => ExprKind::Int(*n),
        (Value::Atom(t, i), Type::Def(_)) => ExprKind::Atom(*t, *i),
        (Value::Set(xs), Type::Set(t)) => ExprKind::Set(list(xs, *t)?),
        (Value::Seq(xs), Type::Seq(t)) => ExprKind::Seq(list(xs, *t)?),
        (Value::Tuple(xs), Type::Tuple(tys)) => ExprKind::Tuple(fields(xs, tys.clone())?),
        (Value::Map(pairs), Type::Map(k, w)) => ExprKind::Map(
            pairs
                .iter()
                .map(|(a, b)| Some((literal(p, a, *k, span)?, literal(p, b, *w, span)?)))
                .collect::<Option<_>>()?,
        ),
        (Value::Struct(id, xs), Type::Def(_)) => match &p.def(*id).kind {
            TypeDefKind::Struct(fs) => {
                ExprKind::Struct(*id, fields(xs, fs.iter().map(|f| f.ty).collect())?)
            }
            _ => return None,
        },
        (Value::Ctor(id, i, xs), Type::Def(_)) => match &p.def(*id).kind {
            TypeDefKind::Variant(ctors) => {
                let tys = ctors.get(*i as usize)?.fields.iter().map(|f| f.ty).collect();
                ExprKind::Ctor(*id, *i, fields(xs, tys)?)
            }
            _ => return None,
        },
        _ => return None,
    };
    Some(Expr { kind, ty, span })
}
