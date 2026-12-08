use crate::{
    Diagnostic, Span,
    ast::{
        AnyBody, Arm, Binder, Block, Domain, Expr, ExprKind, File, FnItem, Given, Item, ModelEntry,
        Param, Pattern, PatternKind, Payload, Stmt, TypeDef, TypeExpr, TypeExprKind, UnaryOp,
    },
    lexer::{Keyword, Punct, Tok, Token},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    Block,
    Rows,
    Spaced,
    Tight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Break {
    #[default]
    None,
    Line,
    Blank,
}

#[derive(Clone, Copy)]
pub(super) struct Container {
    pub close: usize,
    pub style: Group,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ClosurePipe {
    Open,
    Close,
}

#[derive(Clone, Copy, Default)]
pub(super) struct TokenLayout {
    pub container: Option<Container>,
    pub unary: bool,
    pub closure: Option<ClosurePipe>,
    pub glue_left: bool,
    pub before: Break,
}

pub(super) struct Layout {
    pub tokens: Vec<TokenLayout>,
    /// Choices that only wrap the arms of a bound `any`, as `any x: X { any { a, b } }`.
    pub redundant_choices: Vec<RedundantChoice>,
}

/// The tokens of an inner `any { .. }` that is the whole body of a bound `any`, with two arms
/// or more: removing them gives `any x: X { a, b }`, the same step tree (RFD0019).
#[derive(Clone, Copy, Debug)]
pub(super) struct RedundantChoice {
    pub any: usize,
    pub open: usize,
    pub close: usize,
}

struct Open {
    punct: Punct,
    index: usize,
    style: Group,
}

struct IndexedToken<'a> {
    index: usize,
    token: &'a Token,
}

enum Visit<'a> {
    Item(&'a Item),
    Function(&'a FnItem),
    Expr(&'a Expr),
    Type(&'a TypeExpr),
    Pattern(&'a Pattern),
    Block(&'a Block),
}

struct Annotator<'a> {
    tokens: &'a [Token],
    layout: Layout,
    work: Vec<Visit<'a>>,
}

impl Layout {
    pub fn new(file: &File, tokens: &[Token]) -> Result<Self, Diagnostic> {
        let n = tokens.len();
        let mut a = Annotator {
            tokens,
            layout: Self { tokens: vec![TokenLayout::default(); n], redundant_choices: Vec::new() },
            work: file.items.iter().map(Visit::Item).collect(),
        };
        a.delimiters()?;
        for item in file.items.iter().skip(1) {
            a.boundary(item.span().lo, Break::Blank);
        }
        while let Some(node) = a.work.pop() {
            a.visit(node)?;
        }
        Ok(a.layout)
    }
}

impl<'a> Annotator<'a> {
    fn index(&self, byte: u32) -> Option<usize> {
        self.tokens.binary_search_by_key(&byte, |t| t.span.lo).ok()
    }

    fn boundary(&mut self, byte: u32, gap: Break) {
        if let Some(i) = self.index(byte) {
            self.layout.tokens[i].before = self.layout.tokens[i].before.max(gap);
        }
    }

    fn in_span(&self, span: Span) -> impl DoubleEndedIterator<Item = IndexedToken<'_>> {
        let first = self.tokens.partition_point(|t| t.span.lo < span.lo);
        let end = self.tokens.partition_point(|t| t.span.lo < span.hi);
        self.tokens[first..end]
            .iter()
            .enumerate()
            .map(move |(offset, token)| IndexedToken { index: first + offset, token })
    }

    fn find_punct(&self, span: Span, punct: Punct) -> Option<usize> {
        self.in_span(span).find_map(|t| (t.token.tok == Tok::Punct(punct)).then_some(t.index))
    }

    fn punct(&self, span: Span, punct: Punct) -> Result<usize, Diagnostic> {
        self.find_punct(span, punct)
            .ok_or_else(|| Diagnostic::new(span, "formatter could not locate a parsed delimiter"))
    }

    fn brace(&mut self, span: Span, group: Group) -> Result<(), Diagnostic> {
        let i = self.punct(span, Punct::LBrace)?;
        let Some(container) = self.layout.tokens[i].container.as_mut() else {
            return Err(Diagnostic::new(span, "formatter found an unpaired brace"));
        };
        container.style = group;
        Ok(())
    }

    fn delimiters(&mut self) -> Result<(), Diagnostic> {
        let mut opens: Vec<Open> = Vec::new();
        for (i, token) in self.tokens.iter().enumerate() {
            if let Tok::Punct(p) = token.tok {
                let kind = match p {
                    Punct::LBrace => Some(Group::Spaced),
                    Punct::LBracket | Punct::LParen => Some(Group::Tight),
                    Punct::RBrace | Punct::RBracket | Punct::RParen => {
                        let Some(open) = opens.pop() else {
                            return Err(Diagnostic::new(
                                token.span,
                                "formatter found an unmatched delimiter",
                            ));
                        };
                        if !matches!(
                            (open.punct, p),
                            (Punct::LBrace, Punct::RBrace)
                                | (Punct::LBracket, Punct::RBracket)
                                | (Punct::LParen, Punct::RParen)
                        ) {
                            return Err(Diagnostic::new(
                                token.span,
                                "formatter found mismatched delimiters",
                            ));
                        }
                        self.layout.tokens[open.index].container =
                            Some(Container { close: i, style: open.style });
                        None
                    }
                    Punct::Lt
                    | Punct::Gt
                    | Punct::Comma
                    | Punct::Semi
                    | Punct::Colon
                    | Punct::ColonColon
                    | Punct::Dot
                    | Punct::DotDot
                    | Punct::DotDotEq
                    | Punct::Arrow
                    | Punct::FatArrow
                    | Punct::Implies
                    | Punct::EqEq
                    | Punct::Ne
                    | Punct::Le
                    | Punct::Ge
                    | Punct::Eq
                    | Punct::Bang
                    | Punct::AndAnd
                    | Punct::OrOr
                    | Punct::Pipe
                    | Punct::Amp
                    | Punct::Caret
                    | Punct::Plus
                    | Punct::PlusPlus
                    | Punct::Minus
                    | Punct::Star
                    | Punct::Slash
                    | Punct::Percent
                    | Punct::Underscore => None,
                };
                if let Some(group) = kind {
                    opens.push(Open { punct: p, index: i, style: group });
                }
            }
        }
        Ok(())
    }

    fn block(&mut self, block: &'a Block) -> Result<(), Diagnostic> {
        self.brace(block.span, Group::Block)?;
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { pattern, ty, value, .. } => {
                    self.work.push(Visit::Pattern(pattern));
                    self.work.extend(ty.iter().map(Visit::Type));
                    self.work.push(Visit::Expr(value));
                }
                Stmt::Require { cond, .. } => self.work.push(Visit::Expr(cond)),
                Stmt::RequireLet { pattern, value, .. } => {
                    self.work.push(Visit::Pattern(pattern));
                    self.work.push(Visit::Expr(value));
                }
            }
        }
        self.work.push(Visit::Expr(&block.tail));
        Ok(())
    }

    fn model_entries(&mut self, entries: &'a [ModelEntry]) -> Result<(), Diagnostic> {
        for entry in entries {
            match entry {
                ModelEntry::Atoms { span, .. } => self.brace(*span, Group::Tight)?,
                ModelEntry::Const { value, .. } | ModelEntry::Set { value, .. } => {
                    self.work.push(Visit::Expr(value))
                }
                ModelEntry::Spec { .. } | ModelEntry::Refines { .. } => {}
            }
        }
        Ok(())
    }

    fn item(&mut self, item: &'a Item) -> Result<(), Diagnostic> {
        match item {
            Item::Use(u) => {
                // A module path is one name: `lib/a`, never `lib / a`.
                let glued: Vec<usize> =
                    self.in_span(u.module.span).skip(1).map(|t| t.index).collect();
                for i in glued {
                    self.layout.tokens[i].glue_left = true;
                }
                if self.find_punct(u.span, Punct::LBrace).is_some() {
                    self.brace(u.span, Group::Block)?;
                }
                for given in &u.givens {
                    match given {
                        Given::Type { ty, .. } => self.work.push(Visit::Type(ty)),
                        Given::Const { value, .. } => self.work.push(Visit::Expr(value)),
                    }
                }
            }
            Item::Const(c) => {
                self.work.push(Visit::Type(&c.ty));
                self.work.extend(c.value.iter().map(Visit::Expr));
            }
            Item::Type(t) => self.type_definition(&t.def)?,
            Item::Struct(s) => {
                self.brace(s.span, Group::Rows)?;
                // Stored and derived fields (F0012), in the order they are written.
                let mut parts: Vec<(u32, Visit)> =
                    s.fields.iter().map(|f| (f.span.lo, Visit::Type(&f.ty))).collect();
                for d in &s.derived {
                    parts.push((d.span.lo, Visit::Type(&d.ret)));
                    parts.push((d.body.span.lo, Visit::Expr(&d.body.tail)));
                }
                parts.sort_by_key(|(lo, _)| *lo);
                self.work.extend(parts.into_iter().map(|(_, v)| v));
            }
            Item::Impl(i) => {
                self.brace(i.span, Group::Block)?;
                for f in i.items.iter().skip(1) {
                    self.boundary(f.span.lo, Break::Blank);
                }
                self.work.extend(i.items.iter().map(Visit::Function));
            }
            Item::Fn(f) => self.work.push(Visit::Function(f)),
            Item::Spec(s) => {
                self.brace(s.span, Group::Block)?;
                self.model_entries(&s.entries)?;
            }
            Item::Model(m) => {
                self.brace(m.span, Group::Block)?;
                self.model_entries(&m.entries)?;
            }
        }
        Ok(())
    }

    fn type_definition(&mut self, def: &'a TypeDef) -> Result<(), Diagnostic> {
        match def {
            TypeDef::Atoms => {}
            TypeDef::Alias(ty) => self.work.push(Visit::Type(ty)),
            TypeDef::Variant(ctors) => {
                for ctor in ctors {
                    match &ctor.payload {
                        Payload::None => {}
                        Payload::Positional(types) => {
                            self.work.extend(types.iter().map(Visit::Type))
                        }
                        Payload::Named(fields) => {
                            self.brace(ctor.span, Group::Spaced)?;
                            self.work.extend(fields.iter().map(|f| Visit::Type(&f.ty)));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn ty(&mut self, ty: &'a TypeExpr) -> Result<(), Diagnostic> {
        match &ty.kind {
            TypeExprKind::Path(path, args) => {
                let range = Span { lo: path.span.hi, hi: ty.span.hi };
                if let Some(open) = self.find_punct(range, Punct::Lt) {
                    let close = self
                        .in_span(Span { lo: self.tokens[open].span.hi, hi: range.hi })
                        .rev()
                        .find_map(|t| (t.token.tok == Tok::Punct(Punct::Gt)).then_some(t.index))
                        .ok_or_else(|| {
                            Diagnostic::new(
                                range,
                                "formatter could not locate a generic type closer",
                            )
                        })?;
                    self.layout.tokens[open].container =
                        Some(Container { close, style: Group::Tight });
                    self.layout.tokens[open].glue_left = true;
                }
                self.work.extend(args.iter().map(Visit::Type));
            }
            TypeExprKind::Tuple(types) => self.work.extend(types.iter().map(Visit::Type)),
            TypeExprKind::Range { lo, hi, .. } => {
                self.work.push(Visit::Expr(lo));
                self.work.push(Visit::Expr(hi));
            }
        }
        Ok(())
    }

    fn unary(&mut self, span: Span, punct: Punct) -> Result<(), Diagnostic> {
        let i = self.punct(span, punct)?;
        self.layout.tokens[i].unary = true;
        Ok(())
    }

    fn pattern(&mut self, p: &'a Pattern) -> Result<(), Diagnostic> {
        match &p.kind {
            PatternKind::Int(n) if *n < 0 => self.unary(p.span, Punct::Minus)?,
            PatternKind::BitVec(raw) if raw.starts_with('-') => self.unary(p.span, Punct::Minus)?,
            PatternKind::Wild
            | PatternKind::Path(_)
            | PatternKind::Int(_)
            | PatternKind::BitVec(_)
            | PatternKind::Bool(_) => {}
            PatternKind::Positional(_, ps) | PatternKind::Tuple(ps) | PatternKind::Or(ps) => {
                self.work.extend(ps.iter().map(Visit::Pattern))
            }
            PatternKind::Named { fields, path, .. } => {
                self.brace(Span { lo: path.span.hi, hi: p.span.hi }, Group::Spaced)?;
                self.work.extend(fields.iter().filter_map(|(_, p)| p.as_ref()).map(Visit::Pattern));
            }
        }
        Ok(())
    }

    fn binders(&mut self, binders: &'a [Binder]) {
        for b in binders {
            self.work.push(Visit::Pattern(&b.pattern));
            match &b.domain {
                Domain::In(e) => self.work.push(Visit::Expr(e)),
                Domain::Type(t) => self.work.push(Visit::Type(t)),
            }
        }
    }

    fn expr(&mut self, e: &'a Expr) -> Result<(), Diagnostic> {
        match &e.kind {
            ExprKind::Bool(_) | ExprKind::Path(_) | ExprKind::SelfValue | ExprKind::Hole => {}
            ExprKind::Int(n) => {
                if *n < 0 {
                    self.unary(e.span, Punct::Minus)?;
                }
            }
            ExprKind::BitVec(raw) => {
                if raw.starts_with('-') {
                    self.unary(e.span, Punct::Minus)?;
                }
            }
            ExprKind::Tuple(es) | ExprKind::Seq(es) => self.work.extend(es.iter().map(Visit::Expr)),
            ExprKind::Set(es) => {
                self.brace(e.span, Group::Tight)?;
                self.work.extend(es.iter().map(Visit::Expr));
            }
            ExprKind::Any { binders, body } => self.any(e.span, binders, body)?,
            ExprKind::Map(entries) => {
                self.brace(e.span, Group::Tight)?;
                for (k, v) in entries {
                    self.work.push(Visit::Expr(k));
                    self.work.push(Visit::Expr(v));
                }
            }
            ExprKind::SetOf { value, binders, filter } => {
                self.set_comprehension(e.span, value, binders, filter.as_deref())?
            }
            ExprKind::SeqOf { value, binders, filter } => {
                self.work.push(Visit::Expr(value));
                self.binders(binders);
                self.work.extend(filter.as_deref().map(Visit::Expr));
            }
            ExprKind::MapOf { key, value, binders } => {
                self.brace(e.span, Group::Tight)?;
                self.work.push(Visit::Expr(key));
                self.work.push(Visit::Expr(value));
                self.binders(binders);
            }
            ExprKind::Struct { path, fields, base } => {
                self.brace(Span { lo: path.span.hi, hi: e.span.hi }, Group::Spaced)?;
                self.work.extend(fields.iter().filter_map(|(_, v)| v.as_ref()).map(Visit::Expr));
                self.work.extend(base.iter().map(|e| Visit::Expr(e)));
            }
            ExprKind::Call { callee: target, args }
            | ExprKind::Method { receiver: target, args, .. } => {
                self.work.push(Visit::Expr(target));
                self.work.extend(args.iter().map(|a| Visit::Expr(&a.value)));
            }
            ExprKind::Field { base, .. } | ExprKind::Component { base, .. } => {
                self.work.push(Visit::Expr(base))
            }
            ExprKind::Index { base, index } => self.index_expression(e.span, base, index)?,
            ExprKind::Unary { op, operand } => self.prefix_expression(e.span, *op, operand)?,
            ExprKind::Binary { lhs, rhs, .. } | ExprKind::Range { lo: lhs, hi: rhs, .. } => {
                self.work.push(Visit::Expr(lhs));
                self.work.push(Visit::Expr(rhs));
            }
            ExprKind::If { cond, then, otherwise } => {
                self.if_expression(cond, then, otherwise.as_deref())
            }
            ExprKind::Match { scrutinee, arms } => {
                self.match_expression(e.span, scrutinee, arms)?
            }
            ExprKind::Block(b) | ExprKind::Within { body: b, .. } => {
                self.work.push(Visit::Block(b))
            }
            ExprKind::Quant { binders, body, .. } => {
                self.binders(binders);
                self.work.push(Visit::Block(body));
            }
            ExprKind::Random { set, outcome, .. } => {
                self.work.push(Visit::Expr(set));
                self.work.push(Visit::Block(outcome));
            }
            ExprKind::Closure { params, body } => self.closure(e.span, params, body)?,
        }
        Ok(())
    }

    fn any(
        &mut self,
        span: Span,
        binders: &'a [Binder],
        body: &'a AnyBody,
    ) -> Result<(), Diagnostic> {
        self.binders(binders);
        match body {
            AnyBody::Arms(arms) => {
                let after_binders = binders.last().map_or(span.lo, |b| b.span.hi);
                self.brace(Span { lo: after_binders, hi: span.hi }, Group::Spaced)?;
                self.work.extend(arms.iter().map(Visit::Expr));
            }
            AnyBody::Block(block) => {
                if !binders.is_empty() && block.stmts.is_empty() {
                    self.redundant_choice(&block.tail);
                }
                self.work.push(Visit::Block(block));
            }
        }
        Ok(())
    }

    /// Records `tail` if it is an unparenthesized `any { a, b, .. }` without binders.
    fn redundant_choice(&mut self, tail: &Expr) {
        let ExprKind::Any { binders, body: AnyBody::Arms(arms) } = &tail.kind else { return };
        if !binders.is_empty() || arms.len() < 2 {
            return;
        }
        let Some(any) = self.index(tail.span.lo) else { return };
        if self.tokens[any].tok != Tok::Keyword(Keyword::Any) {
            return;
        }
        let open = any + 1;
        if self.tokens.get(open).map(|t| &t.tok) != Some(&Tok::Punct(Punct::LBrace)) {
            return;
        }
        let Some(Container { close, .. }) = self.layout.tokens[open].container else { return };
        self.layout.redundant_choices.push(RedundantChoice { any, open, close });
    }

    fn set_comprehension(
        &mut self,
        span: Span,
        value: &'a Expr,
        binders: &'a [Binder],
        filter: Option<&'a Expr>,
    ) -> Result<(), Diagnostic> {
        self.brace(span, Group::Tight)?;
        self.work.push(Visit::Expr(value));
        self.binders(binders);
        self.work.extend(filter.map(Visit::Expr));
        Ok(())
    }

    fn index_expression(
        &mut self,
        span: Span,
        base: &'a Expr,
        index: &'a Expr,
    ) -> Result<(), Diagnostic> {
        let i = self.punct(Span { lo: base.span.hi, hi: span.hi }, Punct::LBracket)?;
        self.layout.tokens[i].glue_left = true;
        self.work.push(Visit::Expr(base));
        self.work.push(Visit::Expr(index));
        Ok(())
    }

    fn prefix_expression(
        &mut self,
        span: Span,
        op: UnaryOp,
        operand: &'a Expr,
    ) -> Result<(), Diagnostic> {
        self.unary(
            Span { lo: span.lo, hi: operand.span.lo },
            if op == UnaryOp::Not { Punct::Bang } else { Punct::Minus },
        )?;
        self.work.push(Visit::Expr(operand));
        Ok(())
    }

    fn if_expression(&mut self, cond: &'a Expr, then: &'a Block, otherwise: Option<&'a Expr>) {
        self.work.push(Visit::Expr(cond));
        self.work.push(Visit::Block(then));
        self.work.extend(otherwise.map(Visit::Expr));
    }

    fn match_expression(
        &mut self,
        span: Span,
        scrutinee: &'a Expr,
        arms: &'a [Arm],
    ) -> Result<(), Diagnostic> {
        self.brace(Span { lo: scrutinee.span.hi, hi: span.hi }, Group::Rows)?;
        self.work.push(Visit::Expr(scrutinee));
        for arm in arms {
            self.boundary(arm.pattern.span.lo, Break::Line);
            self.work.push(Visit::Pattern(&arm.pattern));
            self.work.push(Visit::Expr(&arm.body));
        }
        Ok(())
    }

    fn closure(
        &mut self,
        span: Span,
        params: &'a [Param],
        body: &'a Expr,
    ) -> Result<(), Diagnostic> {
        let open = self.punct(Span { lo: span.lo, hi: body.span.lo }, Punct::Pipe)?;
        let close = self
            .in_span(Span { lo: self.tokens[open].span.hi, hi: body.span.lo })
            .rev()
            .find_map(|t| (t.token.tok == Tok::Punct(Punct::Pipe)).then_some(t.index))
            .ok_or_else(|| {
                Diagnostic::new(span, "formatter could not locate closure parameters")
            })?;
        self.layout.tokens[open].closure = Some(ClosurePipe::Open);
        self.layout.tokens[close].closure = Some(ClosurePipe::Close);
        self.work.extend(params.iter().map(|p| Visit::Type(&p.ty)));
        self.work.push(Visit::Expr(body));
        Ok(())
    }

    fn visit(&mut self, visit: Visit<'a>) -> Result<(), Diagnostic> {
        match visit {
            Visit::Item(i) => self.item(i),
            Visit::Expr(e) => self.expr(e),
            Visit::Type(t) => self.ty(t),
            Visit::Pattern(p) => self.pattern(p),
            Visit::Block(b) => self.block(b),
            Visit::Function(f) => {
                self.work.push(Visit::Block(&f.body));
                self.work.push(Visit::Type(&f.ret));
                self.work.extend(f.params.iter().map(|p| Visit::Type(&p.ty)));
                Ok(())
            }
        }
    }
}
