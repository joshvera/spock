//! Random syntax trees, for the printer round trip on shapes the corpus doesn't have:
//! closures and `if`s as operands, struct literals in scrutinees, nested comparisons, negative
//! literals, contextual keywords (`sum`, `random`, `within`) as plain names, and so on. Spans
//! are all default; the round trip compares trees without them.

use super::Rng;
use spock_syntax::{Span, ast::*};

const NAMES: &[&str] =
    &["x", "y", "s", "State", "Some", "within", "random", "sum", "via", "_a", "N"];

pub struct Gen<'a> {
    pub rng: &'a mut Rng,
}

fn sp() -> Span {
    Span::default()
}

fn ident(text: &str) -> Ident {
    Ident { text: text.into(), span: sp() }
}

fn bx(e: Expr) -> Box<Expr> {
    Box::new(e)
}

fn ex(kind: ExprKind) -> Expr {
    Expr { kind, span: sp() }
}

impl Gen<'_> {
    fn pick<'b, T>(&mut self, xs: &'b [T]) -> &'b T {
        &xs[self.rng.below(xs.len())]
    }

    fn name(&mut self) -> Ident {
        ident(self.pick(NAMES))
    }

    fn path(&mut self) -> Path {
        let n = if self.rng.chance(0.2) { 2 } else { 1 };
        Path { segments: (0..n).map(|_| self.name()).collect(), span: sp() }
    }

    fn many<T>(&mut self, lo: usize, hi: usize, mut f: impl FnMut(&mut Self) -> T) -> Vec<T> {
        let n = lo + self.rng.below(hi - lo + 1);
        (0..n).map(|_| f(self)).collect()
    }

    pub fn file(&mut self) -> File {
        let body = self.block(4);
        let f = FnItem {
            kind: FnKind::Fn,
            is_spec: false,
            name: ident("f"),
            type_params: vec![],
            self_param: Some(SelfParam { mode: SelfMode::Move, span: sp() }),
            params: vec![],
            ret: self.ty(1),
            contracts: vec![],
            body,
            span: sp(),
        };
        let range_alias = TypeItem {
            name: ident("R"),
            type_params: vec![],
            def: TypeDef::Alias(self.ty(2)),
            where_clause: None,
            span: sp(),
        };
        File { items: vec![Item::Type(range_alias), Item::Fn(f)] }
    }

    pub fn block(&mut self, d: u32) -> Block {
        let stmts = self.many(0, 2, |g| g.stmt(d));
        Block { stmts, tail: bx(self.expr(d)), span: sp() }
    }

    fn stmt(&mut self, d: u32) -> Stmt {
        match self.rng.below(3) {
            0 => {
                let ty = if self.rng.chance(0.3) { Some(self.ty(1)) } else { None };
                Stmt::Let {
                    pattern: self.pattern(2),
                    ty,
                    value: self.expr(d.saturating_sub(1)),
                    span: sp(),
                }
            }
            1 => Stmt::Require { cond: self.expr(d.saturating_sub(1)), span: sp() },
            _ => Stmt::RequireLet {
                pattern: self.pattern(2),
                value: self.expr(d.saturating_sub(1)),
                span: sp(),
            },
        }
    }

    fn ty(&mut self, d: u32) -> TypeExpr {
        let kind = match self.rng.below(if d == 0 { 1 } else { 3 }) {
            0 => {
                let args = if d > 0 && self.rng.chance(0.3) {
                    self.many(1, 2, |g| g.ty(d.saturating_sub(1)))
                } else {
                    vec![]
                };
                TypeExprKind::Path(self.path(), args)
            }
            1 => TypeExprKind::Tuple(self.many(2, 3, |g| g.ty(d.saturating_sub(1)))),
            _ => TypeExprKind::Range {
                lo: bx(self.expr(d.min(2).saturating_sub(1))),
                hi: bx(self.expr(d.min(2).saturating_sub(1))),
                inclusive: self.rng.chance(0.5),
            },
        };
        TypeExpr { kind, span: sp() }
    }

    fn pattern(&mut self, d: u32) -> Pattern {
        let kind = match self.rng.below(if d == 0 { 5 } else { 9 }) {
            0 => PatternKind::Wild,
            1 => PatternKind::Path(self.path()),
            2 => PatternKind::Int(*self.pick(&[0, 7, -3, i64::MIN, i64::MAX])),
            3 => PatternKind::BitVec(self.pick(&["5u8", "-3i8", "1_0u16"]).to_string()),
            4 => PatternKind::Bool(self.rng.chance(0.5)),
            5 => PatternKind::Positional(
                self.path(),
                self.many(0, 2, |g| g.pattern(d.saturating_sub(1))),
            ),
            6 => PatternKind::Named {
                path: self.path(),
                fields: self.many(0, 2, |g| {
                    let sub =
                        if g.rng.chance(0.5) { Some(g.pattern(d.saturating_sub(1))) } else { None };
                    (g.name(), sub)
                }),
                rest: self.rng.chance(0.3),
            },
            7 => {
                let n = *self.pick(&[0, 2, 3]);
                PatternKind::Tuple((0..n).map(|_| self.pattern(d.saturating_sub(1))).collect())
            }
            _ => PatternKind::Or(self.many(2, 3, |g| g.pattern(d.saturating_sub(1)))),
        };
        Pattern { kind, span: sp() }
    }

    fn binder(&mut self, d: u32) -> Binder {
        let domain =
            if self.rng.chance(0.6) { Domain::In(self.expr(d)) } else { Domain::Type(self.ty(1)) };
        Binder { pattern: self.pattern(1), domain, span: sp() }
    }

    fn binders(&mut self, d: u32) -> Vec<Binder> {
        self.many(1, 2, |g| g.binder(d))
    }

    fn args(&mut self, d: u32) -> Vec<Arg> {
        self.many(0, 2, |g| {
            let name = if g.rng.chance(0.2) { Some(g.name()) } else { None };
            Arg { name, value: g.expr(d) }
        })
    }

    /// A branch body: a block (none of whose statements may be missing), or an expression.
    fn branch(&mut self, d: u32) -> Expr {
        if self.rng.chance(0.4) { ex(ExprKind::Block(self.block(d))) } else { self.expr(d) }
    }

    fn binop(&mut self) -> BinaryOp {
        use BinaryOp::*;
        *self.pick(&[
            Implies, Or, And, Eq, Ne, Lt, Le, Gt, Ge, In, Union, Intersect, Xor, Shl, Shr, Add,
            Sub, Concat, Mul, Div, Rem,
        ])
    }

    pub fn expr(&mut self, d: u32) -> Expr {
        if d == 0 {
            return ex(match self.rng.below(7) {
                0 => ExprKind::Bool(self.rng.chance(0.5)),
                1 => ExprKind::Int(*self.pick(&[0, 1, 42, i64::MAX, i64::MIN])),
                2 => ExprKind::BitVec(self.pick(&["5u8", "-3i8", "1_0u16", "0i64"]).to_string()),
                3 => ExprKind::SelfValue,
                4 => ExprKind::Hole,
                _ => ExprKind::Path(self.path()),
            });
        }
        let e = d.saturating_sub(1);
        let kind = match self.rng.below(30) {
            0 => ExprKind::Tuple(self.many(2, 3, |g| g.expr(e))),
            1 => ExprKind::Set(self.many(0, 2, |g| g.expr(e))),
            2 => ExprKind::SetOf {
                value: bx(self.expr(e)),
                binders: self.binders(e),
                filter: if self.rng.chance(0.4) { Some(bx(self.expr(e))) } else { None },
            },
            3 => ExprKind::Map(self.many(1, 2, |g| (g.expr(e), g.expr(e)))),
            4 => ExprKind::MapOf {
                key: bx(self.expr(e)),
                value: bx(self.expr(e)),
                binders: self.binders(e),
            },
            5 => ExprKind::Seq(self.many(0, 2, |g| g.expr(e))),
            6 => ExprKind::SeqOf {
                value: bx(self.expr(e)),
                binders: self.binders(e),
                filter: if self.rng.chance(0.4) { Some(bx(self.expr(e))) } else { None },
            },
            7 => ExprKind::Struct {
                path: self.path(),
                type_args: vec![],
                fields: self.many(0, 2, |g| {
                    let v = if g.rng.chance(0.6) { Some(g.expr(e)) } else { None };
                    (g.name(), v)
                }),
                base: if self.rng.chance(0.3) { Some(bx(self.expr(e))) } else { None },
            },
            8 => ExprKind::Call { callee: bx(self.expr(e)), args: self.args(e) },
            9 => ExprKind::Method {
                receiver: bx(self.expr(e)),
                method: self.name(),
                args: self.args(e),
            },
            10 => ExprKind::Field { base: bx(self.expr(e)), field: self.name() },
            11 => ExprKind::Component {
                base: bx(self.expr(e)),
                index: *self.pick(&[0, 1, 12]),
                index_span: sp(),
            },
            12 => ExprKind::Index { base: bx(self.expr(e)), index: bx(self.expr(e)) },
            13 => ExprKind::Unary {
                op: if self.rng.chance(0.5) { UnaryOp::Not } else { UnaryOp::Neg },
                operand: bx(self.expr(e)),
            },
            14..=19 => {
                ExprKind::Binary { op: self.binop(), lhs: bx(self.expr(e)), rhs: bx(self.expr(e)) }
            }
            20 => ExprKind::Range {
                lo: bx(self.expr(e)),
                hi: bx(self.expr(e)),
                inclusive: self.rng.chance(0.5),
            },
            21 => {
                let otherwise = match self.rng.below(3) {
                    0 => None,
                    1 => Some(bx(ex(ExprKind::Block(self.block(e))))),
                    _ => Some(bx(ex(ExprKind::If {
                        cond: bx(self.expr(e)),
                        then: self.block(e),
                        otherwise: None,
                    }))),
                };
                ExprKind::If { cond: bx(self.expr(e)), then: self.block(e), otherwise }
            }
            22 => ExprKind::Match {
                scrutinee: bx(self.expr(e)),
                arms: self.many(0, 2, |g| Arm {
                    pattern: g.pattern(2),
                    guard: None,
                    body: g.branch(e),
                    span: sp(),
                }),
            },
            23 => {
                // A block in expression position starts with a statement.
                let mut b = self.block(e);
                if b.stmts.is_empty() {
                    b.stmts.push(Stmt::Require { cond: self.expr(0), span: sp() });
                }
                ExprKind::Block(b)
            }
            24 => ExprKind::Within { changes: *self.pick(&[0, 3, u32::MAX]), body: self.block(e) },
            25 => {
                let quant = *self.pick(&[Quant::All, Quant::Exists, Quant::Choose, Quant::Sum]);
                let mut binders = self.binders(e);
                if quant == Quant::Choose {
                    binders.truncate(1);
                }
                if quant == Quant::Sum {
                    binders[0].pattern = Pattern {
                        kind: PatternKind::Path(Path { segments: vec![self.name()], span: sp() }),
                        span: sp(),
                    };
                }
                ExprKind::Quant { quant, binders, body: self.block(e) }
            }
            26 => {
                if self.rng.chance(0.4) {
                    ExprKind::Any {
                        binders: vec![],
                        body: AnyBody::Arms(self.many(1, 3, |g| g.branch(e))),
                    }
                } else if self.rng.chance(0.5) {
                    ExprKind::Any {
                        binders: self.binders(e),
                        body: AnyBody::Arms(self.many(1, 3, |g| g.branch(e))),
                    }
                } else {
                    let mut b = self.block(e);
                    if b.stmts.is_empty() {
                        *b.tail = self.branch(e);
                    }
                    ExprKind::Any { binders: self.binders(e), body: AnyBody::Block(b) }
                }
            }
            27 => ExprKind::Random {
                name: self.name(),
                set: bx(self.expr(e)),
                outcome: self.block(e),
            },
            28 => ExprKind::Closure {
                style: ClosureStyle::Fn,
                params: self.many(0, 2, |g| ClosureParam {
                    pattern: Pattern {
                        kind: PatternKind::Path(Path { segments: vec![g.name()], span: sp() }),
                        span: sp(),
                    },
                    ty: Some(g.ty(1)),
                    span: sp(),
                }),
                ret: None,
                body: bx(ex(ExprKind::Block(self.block(e)))),
            },
            _ => return self.expr(0),
        };
        ex(kind)
    }
}
