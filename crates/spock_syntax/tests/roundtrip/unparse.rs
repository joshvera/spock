//! A syntax tree printed back to `.spock` source, for the parser round trip: `parse(print(t))`
//! is `t` up to spans. Unlike the formatter, which lays out the original lexemes, this printer
//! sees only the tree, so it writes every parenthesis, space and separator itself from its own
//! copy of RFD0001's grammar and precedence table. Where the tree has no source form (a shape
//! the parser never builds), printing fails with [`Unprintable`].

use spock_syntax::ast::*;

/// A tree the printer can't write as source that parses back to it.
#[derive(Debug)]
pub struct Unprintable(pub String);

type R = Result<String, Unprintable>;

fn no(what: impl Into<String>) -> R {
    Err(Unprintable(what.into()))
}

// RFD0001's levels, loosest first, with the parser's `^` and shifts in place.
const IMPLIES: u8 = 1;
const OR: u8 = 2;
const AND: u8 = 3;
const CMP: u8 = 4;
const UNION: u8 = 5;
const XOR: u8 = 6;
const INTERSECT: u8 = 7;
const RANGE: u8 = 8;
const SHIFT: u8 = 9;
const SUM: u8 = 10;
const PRODUCT: u8 = 11;
const PREFIX: u8 = 12;
const POSTFIX: u8 = 13;
/// An open-ended primary (a closure) that takes everything after it: always parenthesized as
/// an operand.
const OPEN: u8 = 0;

#[derive(Clone, Copy, PartialEq)]
enum Assoc {
    Left,
    Right,
    None,
}

fn op_level(op: BinaryOp) -> (u8, Assoc) {
    use BinaryOp::*;
    match op {
        Implies => (IMPLIES, Assoc::Right),
        Or => (OR, Assoc::Left),
        And => (AND, Assoc::Left),
        Eq | Ne | Lt | Le | Gt | Ge | In => (CMP, Assoc::None),
        Union => (UNION, Assoc::Left),
        Xor => (XOR, Assoc::Left),
        Intersect => (INTERSECT, Assoc::Left),
        Shl | Shr => (SHIFT, Assoc::Left),
        Add | Sub | Concat => (SUM, Assoc::Left),
        Mul | Div | Rem => (PRODUCT, Assoc::Left),
    }
}

fn level(e: &Expr) -> u8 {
    match &e.kind {
        ExprKind::Binary { op, .. } => op_level(*op).0,
        ExprKind::Range { .. } => RANGE,
        ExprKind::Unary { .. } => PREFIX,
        ExprKind::Int(n) if *n < 0 => PREFIX,
        ExprKind::Closure { .. } => OPEN,
        _ => POSTFIX,
    }
}

/// Where an expression is printed.
#[derive(Clone, Copy)]
struct Ctx {
    /// The loosest level that needs no parentheses here.
    min: u8,
    /// A `{` after a name here would start a block: an `if` or `match` scrutinee, a binder's
    /// domain, a type's range bound.
    no_struct: bool,
}

const FREE: Ctx = Ctx { min: 0, no_struct: false };

fn join<T>(xs: &[T], sep: &str, f: impl Fn(&T) -> R) -> R {
    Ok(xs.iter().map(f).collect::<Result<Vec<_>, _>>()?.join(sep))
}

pub fn file(f: &File) -> R {
    join(&f.items, "\n\n", item).map(|s| s + "\n")
}

fn path(p: &Path) -> String {
    p.text()
}

fn item(i: &Item) -> R {
    Ok(match i {
        Item::Use(u) => {
            let mut s = format!("use {}", u.module.text());
            if let Some(a) = &u.alias {
                s += &format!(" as {}", a.text);
            }
            if u.givens.is_empty() {
                s + ";"
            } else {
                let givens = join(&u.givens, " ", |g| {
                    Ok(match g {
                        Given::Type { name, ty, .. } => {
                            format!("type {} = {};", name.text, type_expr(ty)?)
                        }
                        Given::Const { name, value, .. } => {
                            format!("const {} = {};", name.text, expr(value, FREE)?)
                        }
                    })
                })?;
                format!("{s} {{ {givens} }}")
            }
        }
        Item::Const(c) => {
            let value = match &c.value {
                Some(v) => format!(" = {}", expr(v, FREE)?),
                None => String::new(),
            };
            format!("const {}: {}{};", c.name.text, type_expr(&c.ty)?, value)
        }
        Item::Type(t) => {
            if !t.type_params.is_empty() || t.where_clause.is_some() {
                return no("generic or refined type declaration");
            }
            match &t.def {
                TypeDef::Atoms => format!("type {};", t.name.text),
                TypeDef::Variant(ctors) => {
                    if ctors.is_empty() {
                        return no("a variant type without constructors");
                    }
                    // The leading `|` makes even one constructor without a payload a variant.
                    let ctors = join(ctors, " ", |c| Ok(format!("| {}", ctor(c)?)))?;
                    format!("type {} = {};", t.name.text, ctors)
                }
                TypeDef::Alias(ty) => format!("type {} = {};", t.name.text, type_expr(ty)?),
            }
        }
        Item::Struct(s) => {
            if !s.type_params.is_empty() || s.where_clause.is_some() {
                return no("generic or refined struct");
            }
            let mut fields = s.fields.iter().map(field_decl).collect::<Result<Vec<_>, _>>()?;
            for d in &s.derived {
                if d.kind != FnKind::Fn
                    || d.self_param.is_none()
                    || !d.params.is_empty()
                    || !d.body.stmts.is_empty()
                {
                    return no("a derived field that isn't `name: T = value`");
                }
                fields.push(format!(
                    "{}: {} = {}",
                    d.name.text,
                    type_expr(&d.ret)?,
                    expr(&d.body.tail, FREE)?
                ));
            }
            format!("struct {} {{ {} }}", s.name.text, fields.join(", "))
        }
        Item::Impl(i) => {
            if !i.type_params.is_empty() || i.trait_path.is_some() || !i.ty_args.is_empty() {
                return no("generic or trait impl");
            }
            format!("impl {} {{\n{}\n}}", i.ty.text, join(&i.items, "\n", fn_item)?)
        }
        Item::Trait(_) | Item::Actor(_) | Item::Test(_) => {
            return no("trait, actor, or test item");
        }
        Item::Fn(f) => fn_item(f)?,
        Item::Spec(s) => {
            format!("spec {} {{ {} }}", s.name.text, join(&s.entries, " ", spec_entry)?)
        }
        Item::Model(m) => {
            let base = m.base.as_ref().map_or(String::new(), |b| format!("..{}; ", b.text));
            format!("model {} {{ {}{} }}", m.name.text, base, join(&m.entries, " ", model_entry)?)
        }
    })
}

fn spec_entry(e: &ModelEntry) -> R {
    match e {
        ModelEntry::Set { key, value, .. } => Ok(format!("{} = {};", key.text, expr(value, FREE)?)),
        _ => no("a spec entry other than `key = value;`"),
    }
}

fn model_entry(e: &ModelEntry) -> R {
    Ok(match e {
        ModelEntry::Atoms { ty, atoms, .. } => format!(
            "type {} = {{{}}};",
            ty.text,
            atoms.iter().map(|a| a.text.as_str()).collect::<Vec<_>>().join(", ")
        ),
        ModelEntry::Const { name, value, .. } => {
            format!("const {} = {};", name.text, expr(value, FREE)?)
        }
        ModelEntry::Set { key, value, .. } => {
            if key.text == "refines" {
                return no("a `refines` setting that isn't a refinement list");
            }
            format!("{} = {};", key.text, expr(value, FREE)?)
        }
        ModelEntry::Spec { spec, .. } => format!("spec = {};", path(spec)),
        ModelEntry::Refines { refinements, .. } => format!(
            "refines = [{}];",
            refinements
                .iter()
                .map(|r| format!("{} via {}", path(&r.spec), path(&r.map)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ModelEntry::Type { .. } => return no("model type binding"),
    })
}

fn ctor(c: &CtorDecl) -> R {
    Ok(match &c.payload {
        Payload::None => c.name.text.clone(),
        Payload::Positional(ts) => format!("{}({})", c.name.text, join(ts, ", ", type_expr)?),
        Payload::Named(fs) => format!("{} {{ {} }}", c.name.text, join(fs, ", ", field_decl)?),
    })
}

fn field_decl(f: &FieldDecl) -> R {
    if f.where_clause.is_some() {
        return no("field where clause");
    }
    Ok(format!("{}: {}", f.name.text, type_expr(&f.ty)?))
}

fn params(has_self: bool, ps: &[Param]) -> R {
    let mut all = Vec::new();
    if has_self {
        all.push("self".to_string());
    }
    for p in ps {
        all.push(param(p)?);
    }
    Ok(all.join(", "))
}

fn param(p: &Param) -> R {
    Ok(format!("{}: {}", p.name.text, type_expr(&p.ty)?))
}

fn fn_item(f: &FnItem) -> R {
    if f.is_spec
        || !f.type_params.is_empty()
        || matches!(f.self_param, Some(SelfParam { mode: SelfMode::Borrow, .. }))
    {
        return no("spec, generic, or &self fn");
    }
    let kind = match f.kind {
        FnKind::Fn => "fn",
        FnKind::Action => "action",
    };
    Ok(format!(
        "{} {}({}) -> {} {}",
        kind,
        f.name.text,
        params(f.self_param.is_some(), &f.params)?,
        type_expr(&f.ret)?,
        block(&f.body)?
    ))
}

fn closure_param(p: &ClosureParam) -> R {
    let pat = pattern_one(&p.pattern)?;
    Ok(match &p.ty {
        Some(ty) => format!("{pat}: {}", type_expr(ty)?),
        None => pat,
    })
}

fn type_expr(t: &TypeExpr) -> R {
    Ok(match &t.kind {
        TypeExprKind::Path(p, args) if args.is_empty() => path(p),
        TypeExprKind::Path(p, args) => format!("{}<{}>", path(p), join(args, ", ", type_expr)?),
        TypeExprKind::Tuple(ts) if ts.len() < 2 => return no("a tuple type of fewer than two"),
        TypeExprKind::Tuple(ts) => format!("({})", join(ts, ", ", type_expr)?),
        TypeExprKind::Range { lo, hi, inclusive } => {
            let bound = Ctx { min: SUM, no_struct: true };
            let mut lo = expr(lo, bound)?;
            // The parser tries a range type only at a number, a name or `-`, or at a `(`
            // whose match a range operator or an arithmetic one follows.
            if !starts_range(&lo) {
                lo = format!("({lo})");
            }
            let op = if *inclusive { "..=" } else { ".." };
            format!("{}{}{}", lo, op, expr(hi, bound)?)
        }
        TypeExprKind::AnyTrait(..) | TypeExprKind::Fn { .. } => {
            return no("trait object or function type");
        }
    })
}

const KEYWORDS: &[&str] = &[
    "action", "all", "any", "as", "choose", "const", "else", "exists", "false", "fn", "for", "if",
    "impl", "in", "let", "match", "model", "require", "self", "spec", "struct", "true", "type",
    "use",
];

/// Whether printed source starts with what the parser tries a range type at: an integer (not
/// a fixed-width literal), a name, or `-`.
fn starts_range(s: &str) -> bool {
    if s.starts_with('-') {
        return true;
    }
    let word: String = s.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    match word.chars().next() {
        Some(c) if c.is_ascii_digit() => !word.contains(['i', 'u']),
        Some(c) if c.is_ascii_alphabetic() || (c == '_' && word.len() > 1) => {
            !KEYWORDS.contains(&word.as_str())
        }
        _ => false,
    }
}

fn block(b: &Block) -> R {
    let mut parts = Vec::new();
    for s in &b.stmts {
        parts.push(stmt(s)?);
    }
    parts.push(expr(&b.tail, FREE)?);
    Ok(format!("{{ {} }}", parts.join(" ")))
}

fn stmt(s: &Stmt) -> R {
    Ok(match s {
        Stmt::Let { pattern: p, ty, value, .. } => {
            let ty = match ty {
                Some(t) => format!(": {}", type_expr(t)?),
                None => String::new(),
            };
            format!("let {}{} = {};", pattern(p)?, ty, expr(value, FREE)?)
        }
        Stmt::Require { cond, .. } => format!("require {};", expr(cond, FREE)?),
        Stmt::RequireLet { pattern: p, value, .. } => {
            format!("require let {} = {};", pattern(p)?, expr(value, FREE)?)
        }
        Stmt::Send { .. } | Stmt::SendAll { .. } => return no("actor send statement"),
    })
}

/// A match arm's, an `any` arm's or an `else`'s body: braces there start a block.
fn branch(e: &Expr) -> R {
    if let ExprKind::Block(b) = &e.kind {
        return block(b);
    }
    let s = expr(e, FREE)?;
    Ok(if s.starts_with('{') { format!("({s})") } else { s })
}

fn args(xs: &[Arg]) -> R {
    join(xs, ", ", |a| {
        let v = expr(&a.value, FREE)?;
        Ok(match &a.name {
            Some(n) => format!("{}: {}", n.text, v),
            None => v,
        })
    })
}

fn binders(bs: &[Binder]) -> R {
    join(bs, ", ", |b| {
        let p = pattern_one(&b.pattern)?;
        Ok(match &b.domain {
            Domain::In(e) => format!("{} in {}", p, expr(e, Ctx { min: UNION, no_struct: true })?),
            Domain::Type(t) => format!("{}: {}", p, type_expr(t)?),
        })
    })
}

/// An expression at `ctx`, parenthesized where the context would read it otherwise.
fn expr(e: &Expr, ctx: Ctx) -> R {
    let needs_parens = level(e) < ctx.min
        || (ctx.no_struct && matches!(e.kind, ExprKind::Struct { .. } | ExprKind::Within { .. }));
    if needs_parens {
        return Ok(format!("({})", raw(e, FREE.no_struct)?));
    }
    raw(e, ctx.no_struct)
}

/// An expression whose own operator is printed bare; `no_struct` passes on to the operands
/// it leaves exposed.
fn raw(e: &Expr, no_struct: bool) -> R {
    let at = |min| Ctx { min, no_struct };
    let postfix_base = |b: &Expr| expr(b, at(POSTFIX));
    Ok(match &e.kind {
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Int(n) => n.to_string(),
        ExprKind::BitVec(raw) => raw.clone(),
        ExprKind::Float(raw) => raw.clone(),
        ExprKind::Char(c) => format!("'{}'", c.escape_default()),
        ExprKind::Str(s) => format!("\"{}\"", s.escape_default()),
        ExprKind::Path(p) => path(p),
        ExprKind::GenericPath { .. }
        | ExprKind::SelfPid
        | ExprKind::Receive { .. }
        | ExprKind::Try(_) => return no("generic path, actor, or try expr"),
        ExprKind::SelfValue => "self".into(),
        ExprKind::Hole => "_".into(),
        ExprKind::Tuple(xs) => match xs.len() {
            0 => return no("an empty tuple"),
            1 => return no("a one-element tuple"),
            _ => format!("({})", join(xs, ", ", |x| expr(x, FREE))?),
        },
        ExprKind::Set(xs) => format!("{{{}}}", join(xs, ", ", |x| expr(x, FREE))?),
        ExprKind::Seq(xs) => format!("[{}]", join(xs, ", ", |x| expr(x, FREE))?),
        ExprKind::Map(kvs) => {
            if kvs.is_empty() {
                return no("an empty map literal");
            }
            let kvs =
                join(kvs, ", ", |(k, v)| Ok(format!("{} -> {}", expr(k, FREE)?, expr(v, FREE)?)))?;
            format!("{{{kvs}}}")
        }
        ExprKind::SetOf { value, binders: bs, filter } => {
            format!("{{{} for {}{}}}", expr(value, FREE)?, binders(bs)?, filter_text(filter)?)
        }
        ExprKind::SeqOf { value, binders: bs, filter } => {
            format!("[{} for {}{}]", expr(value, FREE)?, binders(bs)?, filter_text(filter)?)
        }
        ExprKind::MapOf { key, value, binders: bs } => {
            format!("{{{} -> {} for {}}}", expr(key, FREE)?, expr(value, FREE)?, binders(bs)?)
        }
        ExprKind::Struct { path: p, type_args, fields, base } => {
            if !type_args.is_empty() {
                return no("generic struct literal");
            }
            let mut parts = Vec::new();
            if let Some(b) = base {
                parts.push(format!("..{}", expr(b, FREE)?));
            }
            for (name, value) in fields {
                parts.push(match value {
                    Some(v) => format!("{}: {}", name.text, expr(v, FREE)?),
                    None => name.text.clone(),
                });
            }
            format!("{} {{ {} }}", path(p), parts.join(", "))
        }
        ExprKind::Call { callee, args: xs } => {
            // `a.f(x)` is a method call; a call of the field `a.f` needs parentheses.
            let callee = match &callee.kind {
                ExprKind::Field { .. } => format!("({})", expr(callee, FREE)?),
                _ => postfix_base(callee)?,
            };
            format!("{}({})", callee, args(xs)?)
        }
        ExprKind::Method { receiver, method, args: xs } => {
            format!("{}.{}({})", postfix_base(receiver)?, method.text, args(xs)?)
        }
        ExprKind::Field { base, field } => format!("{}.{}", postfix_base(base)?, field.text),
        ExprKind::Component { base, index, .. } => {
            // `42.0` lexes as a float literal, not tuple component 0 of `42`.
            let b = match &base.kind {
                ExprKind::Int(_) => format!("({})", expr(base, FREE)?),
                _ => postfix_base(base)?,
            };
            format!("{b}.{index}")
        }
        ExprKind::Index { base, index } => {
            format!("{}[{}]", postfix_base(base)?, expr(index, FREE)?)
        }
        ExprKind::Unary { op, operand } => {
            let inner = expr(operand, at(PREFIX))?;
            match op {
                UnaryOp::Not => format!("!{inner}"),
                // `-5u8` is a literal, not the negation of `5u8`.
                UnaryOp::Neg if inner.starts_with(|c: char| c.is_ascii_digit()) => {
                    format!("-({inner})")
                }
                UnaryOp::Neg => format!("-{inner}"),
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            let (l, assoc) = op_level(*op);
            let (lmin, rmin) = match assoc {
                Assoc::Left => (l, l + 1),
                Assoc::Right => (l + 1, l),
                Assoc::None => (l + 1, l + 1),
            };
            format!("{} {} {}", expr(lhs, at(lmin))?, op.text(), expr(rhs, at(rmin))?)
        }
        ExprKind::Range { lo, hi, inclusive } => {
            let op = if *inclusive { "..=" } else { ".." };
            format!("{}{}{}", expr(lo, at(RANGE + 1))?, op, expr(hi, at(RANGE + 1))?)
        }
        ExprKind::If { cond, then, otherwise } => {
            let mut s =
                format!("if {} {}", expr(cond, Ctx { min: 0, no_struct: true })?, block(then)?);
            match otherwise.as_deref() {
                None => {}
                Some(o @ Expr { kind: ExprKind::If { .. }, .. }) => {
                    s += &format!(" else {}", raw(o, false)?)
                }
                Some(Expr { kind: ExprKind::Block(b), .. }) => s += &format!(" else {}", block(b)?),
                Some(_) => return no("an `else` that is neither a block nor an `if`"),
            }
            s
        }
        ExprKind::Match { scrutinee, arms } => {
            let arms = join(arms, " ", |a| {
                if a.guard.is_some() {
                    return no("match arm guard");
                }
                Ok(format!("{} => {},", pattern(&a.pattern)?, branch(&a.body)?))
            })?;
            format!("match {} {{ {} }}", expr(scrutinee, Ctx { min: 0, no_struct: true })?, arms)
        }
        ExprKind::Block(b) => {
            if b.stmts.is_empty() {
                // `{ e }` here is a set.
                return no("a block without statements outside a branch");
            }
            block(b)?
        }
        ExprKind::Within { changes, body } => format!("within({}) {}", changes, block(body)?),
        ExprKind::Quant { quant, binders: bs, body } => {
            let word = match quant {
                Quant::All => "all",
                Quant::Exists => "exists",
                Quant::Choose => "choose",
                Quant::Sum => {
                    // `sum` is a keyword only before a name and `in` or `:`.
                    if !matches!(bs.first().map(|b| &b.pattern.kind), Some(PatternKind::Path(p)) if p.segments.len() == 1)
                    {
                        return no("`sum` whose first binder isn't a name");
                    }
                    "sum"
                }
                Quant::ExistsVar | Quant::ForallVar => return no("temporal var quantifier"),
            };
            format!("{} {} {}", word, binders(bs)?, block(body)?)
        }
        ExprKind::Any { binders: bs, body } => match (bs.is_empty(), body) {
            (true, AnyBody::Arms(arms)) if !arms.is_empty() => {
                format!("any {{ {} }}", join(arms, ", ", branch)?)
            }
            (false, AnyBody::Arms(arms)) if !arms.is_empty() => {
                // One arm takes a trailing comma, or it is the block's value.
                let sep = if arms.len() == 1 { "," } else { "" };
                format!("any {} {{ {}{} }}", binders(bs)?, join(arms, ", ", branch)?, sep)
            }
            (false, AnyBody::Block(b)) if b.stmts.is_empty() => {
                format!("any {} {{ {} }}", binders(bs)?, branch(&b.tail)?)
            }
            (false, AnyBody::Block(b)) => format!("any {} {}", binders(bs)?, block(b)?),
            _ => return no("an `any` without arms, or a block without binders"),
        },
        ExprKind::Random { name, set, outcome } => format!(
            "random {} in {} {}",
            name.text,
            expr(set, Ctx { min: UNION, no_struct: true })?,
            block(outcome)?
        ),
        ExprKind::Closure { style, params: ps, ret, body } => {
            if ret.is_some() {
                return no("return-typed closure");
            }
            match style {
                ClosureStyle::Fn => {
                    let ExprKind::Block(b) = &body.kind else {
                        return no("fn-style closure without block body");
                    };
                    format!("fn({}) {}", join(ps, ", ", closure_param)?, block(b)?)
                }
                ClosureStyle::Pipe => {
                    // `||` is the or operator.
                    let ps = if ps.is_empty() {
                        " ".to_string()
                    } else {
                        join(ps, ", ", closure_param)?
                    };
                    // The body ends where the closure's context does, restriction included.
                    format!("|{}| {}", ps, expr(body, Ctx { min: 0, no_struct })?)
                }
            }
        }
    })
}

fn filter_text(f: &Option<Box<Expr>>) -> R {
    Ok(match f {
        Some(e) => format!(" if {}", expr(e, FREE)?),
        None => String::new(),
    })
}

/// A pattern where alternatives are allowed: `A | B`.
fn pattern(p: &Pattern) -> R {
    match &p.kind {
        PatternKind::Or(ps) if ps.len() >= 2 => join(ps, " | ", pattern_one),
        PatternKind::Or(_) => no("an or-pattern of fewer than two"),
        _ => pattern_one(p),
    }
}

/// A pattern where alternatives need parentheses: a binder's, or one alternative.
fn pattern_one(p: &Pattern) -> R {
    Ok(match &p.kind {
        PatternKind::Wild => "_".into(),
        PatternKind::Path(q) => path(q),
        PatternKind::Int(n) => n.to_string(),
        PatternKind::BitVec(raw) => raw.clone(),
        PatternKind::Float(raw) => raw.clone(),
        PatternKind::Char(c) => format!("'{}'", c.escape_default()),
        PatternKind::Str(s) => format!("\"{}\"", s.escape_default()),
        PatternKind::Bool(b) => b.to_string(),
        PatternKind::Positional(q, ps) => format!("{}({})", path(q), join(ps, ", ", pattern)?),
        PatternKind::Named { path: q, fields, rest } => {
            let mut parts = Vec::new();
            for (name, sub) in fields {
                parts.push(match sub {
                    Some(s) => format!("{}: {}", name.text, pattern(s)?),
                    None => name.text.clone(),
                });
            }
            if *rest {
                parts.push("..".into());
            }
            format!("{} {{ {} }}", path(q), parts.join(", "))
        }
        PatternKind::Tuple(ps) if ps.len() == 1 => return no("a one-element tuple pattern"),
        PatternKind::Tuple(ps) => format!("({})", join(ps, ", ", pattern)?),
        PatternKind::Or(_) => format!("({})", pattern(p)?),
    })
}
