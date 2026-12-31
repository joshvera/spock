//! Checked folding for closed scalar expressions in Rational constants and
//! linear SMT coefficients. Unknown is distinct from a demanded overflow.
use spock_ir::{
    BinOp as B, Builtin, Expr, ExprKind as E, LocalId, Pattern, Program, Rational, RationalOp as R,
    Span, UnOp,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scalar {
    Bool(bool),
    Int(i64),
    Rat(Rational),
    // Index into this evaluation's storage for tuple, record and sequence literals.
    Fields(usize),
}
use Scalar::*;

pub(super) enum Failure {
    Unknown,
    Overflow(Span),
}
use Failure::*;

type Fold<T = Scalar> = Result<T, Failure>;

impl Scalar {
    pub(super) fn int(self) -> Fold<i64> {
        if let Int(n) = self { Ok(n) } else { Err(Unknown) }
    }

    pub(super) fn rat(self) -> Fold<Rational> {
        if let Rat(r) = self { Ok(r) } else { Err(Unknown) }
    }
}

// A scalar pattern binds at most one local. Keep the first matching alternative.
fn pattern(pat: &Pattern, value: Scalar) -> Option<Option<LocalId>> {
    match pat {
        Pattern::Wild => Some(None),
        Pattern::Bind(id) => Some(Some(*id)),
        Pattern::Bool(b) if value == Bool(*b) => Some(None),
        Pattern::Int(n) if value == Int(*n) => Some(None),
        Pattern::Rational(r) if value == Rat(*r) => Some(None),
        Pattern::Or(alts) => alts.iter().find_map(|p| pattern(p, value)),
        _ => None,
    }
}

pub(super) fn eval(p: &Program, e: &Expr) -> Fold {
    // Bound expansion of shared helper/constant DAGs as well as call depth.
    Evaluator::new(p).expr(e, &mut Vec::new(), 0)
}

/// Leave unrelated Bool and Int definitions on their ordinary SMT path.
pub(super) fn definition(p: &Program, e: &Expr) -> Fold<String> {
    let mut evaluator = Evaluator::new(p);
    let value = evaluator.expr(e, &mut Vec::new(), 0)?;
    if !evaluator.saw_rational {
        return Err(Unknown);
    }
    match value {
        Rat(q) => Ok(super::smt_rational(q)),
        Int(n) => Ok(super::smt_int(n)),
        Bool(b) => Ok(b.to_string()),
        Fields(_) => Err(Unknown),
    }
}

struct Evaluator<'a> {
    p: &'a Program,
    fuel: usize,
    fields: Vec<Vec<Scalar>>,
    saw_rational: bool,
}

impl<'p> Evaluator<'p> {
    fn new(p: &'p Program) -> Self {
        Self { p, fuel: 8192, fields: Vec::new(), saw_rational: false }
    }

    fn expr(&mut self, e: &Expr, locals: &mut Vec<(LocalId, Scalar)>, depth: usize) -> Fold {
        if depth >= 128 || self.fuel == 0 {
            return Err(Unknown);
        }
        self.fuel -= 1;
        self.saw_rational |= matches!(e.kind, E::Rational(_) | E::Builtin(Builtin::Rational(_), _));
        let next = depth + 1;
        let mut eval = |expr: &Expr| self.expr(expr, locals, next);
        match &e.kind {
            E::Bool(b) => Ok(Bool(*b)),
            E::Int(n) => Ok(Int(*n)),
            E::Rational(r) => Ok(Rat(*r)),
            E::Local(id) => {
                locals.iter().rev().find(|(v, _)| v == id).map(|(_, v)| *v).ok_or(Unknown)
            }
            E::Const(id) => {
                let value = self.p.consts[id.index()].value.as_ref().ok_or(Unknown)?;
                self.expr(value, &mut Vec::new(), next)
            }
            E::Seq(xs) | E::Tuple(xs) | E::Struct(_, xs) => {
                let values = xs.iter().map(eval).collect::<Result<Vec<_>, _>>()?;
                self.fields.push(values);
                Ok(Fields(self.fields.len() - 1))
            }
            E::Field(base, n) | E::Component(base, n) => {
                let Fields(i) = eval(base)? else {
                    return Err(Unknown);
                };
                self.fields[i].get(*n as usize).copied().ok_or(Unknown)
            }
            E::Index(base, index) => {
                let Fields(i) = eval(base)? else {
                    return Err(Unknown);
                };
                let n = eval(index)?.int()?;
                self.fields[i].get(usize::try_from(n).map_err(|_| Unknown)?).copied().ok_or(Unknown)
            }
            E::Unary(UnOp::Not, x) => match eval(x)? {
                Bool(b) => Ok(Bool(!b)),
                _ => Err(Unknown),
            },
            E::Unary(UnOp::Neg, x) => eval(x)?.int()?.checked_neg().map(Int).ok_or(Unknown),
            E::Binary(op, a, b) => {
                let a = eval(a)?;
                match (op, a) {
                    (B::And, Bool(false)) => return Ok(Bool(false)),
                    (B::Or, Bool(true)) | (B::Implies, Bool(false)) => return Ok(Bool(true)),
                    (B::And | B::Or | B::Implies, Bool(_)) => return eval(b),
                    _ => {}
                }
                let b = eval(b)?;
                match (op, a, b) {
                    // Storage indices are not value equality.
                    (_, Fields(_), _) | (_, _, Fields(_)) => Err(Unknown),
                    (B::Eq, a, b) => Ok(Bool(a == b)),
                    (B::Ne, a, b) => Ok(Bool(a != b)),
                    (B::Lt, Int(x), Int(y)) => Ok(Bool(x < y)),
                    (B::Le, Int(x), Int(y)) => Ok(Bool(x <= y)),
                    (B::Gt, Int(x), Int(y)) => Ok(Bool(x > y)),
                    (B::Ge, Int(x), Int(y)) => Ok(Bool(x >= y)),
                    (B::Add, Int(x), Int(y)) => x.checked_add(y).map(Int).ok_or(Unknown),
                    (B::Sub, Int(x), Int(y)) => x.checked_sub(y).map(Int).ok_or(Unknown),
                    (B::Mul, Int(x), Int(y)) => x.checked_mul(y).map(Int).ok_or(Unknown),
                    (B::Div, Int(x), Int(y)) => x.checked_div(y).map(Int).ok_or(Unknown),
                    (B::Rem, Int(x), Int(y)) => x.checked_rem(y).map(Int).ok_or(Unknown),
                    _ => Err(Unknown),
                }
            }
            E::If { cond, then, otherwise } => match eval(cond)? {
                Bool(b) => eval(if b { then } else { otherwise }),
                _ => Err(Unknown),
            },
            E::Match { scrutinee, arms } => {
                let value = eval(scrutinee)?;
                if matches!(value, Fields(_)) {
                    return Err(Unknown);
                }
                for (pat, body) in arms {
                    if let Some(binding) = pattern(pat, value) {
                        let mark = locals.len();
                        if let Some(id) = binding {
                            locals.push((id, value));
                        }
                        let result = self.expr(body, locals, next);
                        locals.truncate(mark);
                        return result;
                    }
                }
                Err(Unknown)
            }
            E::Let { local, value, body } => {
                let value = eval(value)?;
                locals.push((*local, value));
                let result = self.expr(body, locals, next);
                locals.pop();
                result
            }
            // Contracts and refinements are strict Builtin::Contract lets.
            // Decline the entire fold, including when its result is ignored.
            E::Builtin(Builtin::Contract { .. }, _) => Err(Unknown),
            E::Call(id, args) => {
                let f = &self.p.fns[id.index()];
                if f.recursive {
                    return Err(Unknown);
                }
                let mut frame = Vec::with_capacity(args.len());
                for (i, arg) in args.iter().enumerate() {
                    frame.push((LocalId(i as u32), self.expr(arg, locals, next)?));
                }
                self.expr(&f.body, &mut frame, next)
            }
            E::Builtin(Builtin::Rational(op), args) => {
                let rat = |q: Option<Rational>| q.map(Rat).ok_or(Overflow(e.span));
                let a = eval(&args[0])?;
                match op {
                    R::New => {
                        let d = eval(&args[1])?.int()?;
                        if d == 0 {
                            return Err(Unknown);
                        }
                        rat(Rational::new(i128::from(a.int()?), i128::from(d)))
                    }
                    R::FromInt => Ok(Rat(Rational::from_i64(a.int()?))),
                    R::Neg => rat(a.rat()?.checked_neg()),
                    R::Abs => rat(a.rat()?.abs()),
                    R::Floor => Ok(Int(a.rat()?.floor())),
                    R::Ceil => a.rat()?.ceil().map(Int).ok_or(Unknown),
                    R::Trunc => Ok(Int(a.rat()?.trunc())),
                    R::Round => a.rat()?.round().map(Int).ok_or(Unknown),
                    R::IsInt => Ok(Bool(a.rat()?.is_int())),
                    R::Num | R::Den => Err(Unknown),
                    _ => {
                        let a = a.rat()?;
                        let b = eval(&args[1])?.rat()?;
                        match op {
                            R::Add => rat(a.checked_add(b)),
                            R::Sub => rat(a.checked_sub(b)),
                            R::Mul => rat(a.checked_mul(b)),
                            R::Div if b.num() != 0 => rat(a.checked_div(b)),
                            R::Lt => Ok(Bool(a < b)),
                            R::Le => Ok(Bool(a <= b)),
                            R::Gt => Ok(Bool(a > b)),
                            R::Ge => Ok(Bool(a >= b)),
                            _ => Err(Unknown),
                        }
                    }
                }
            }
            _ => Err(Unknown),
        }
    }
}
