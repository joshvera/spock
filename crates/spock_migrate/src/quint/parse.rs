//! Recursive-descent + Pratt parser for Quint (`.qnt`) matching `Quint.g4`.

use crate::quint::ast::*;
use crate::quint::lexer::{Tok, Token, lex, line_col};

pub fn parse_quint(src: &str) -> Result<QFile, String> {
    let tokens = lex(src)?;
    let mut parser = Parser { src, tokens, pos: 0 };
    parser.parse_file()
}

struct Parser<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Tok {
        &self.tokens[self.pos].kind
    }

    fn peek_at(&self, offset: usize) -> &Tok {
        self.tokens.get(self.pos + offset).map_or(&Tok::Eof, |t| &t.kind)
    }

    fn bump(&mut self) -> Token {
        let tok = self.tokens[self.pos].clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn at(&self, tok: &Tok) -> bool {
        self.peek() == tok
    }

    fn at_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s == kw)
    }

    fn at_kw_offset(&self, offset: usize, kw: &str) -> bool {
        matches!(self.peek_at(offset), Tok::Ident(s) if s == kw)
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        if self.at(tok) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.at_kw(kw) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, tok: &Tok) -> Result<(), String> {
        if self.eat(tok) {
            Ok(())
        } else {
            Err(self.err(format!("expected `{tok:?}`, found `{:?}`", self.peek())))
        }
    }

    fn expect_kw(&mut self, kw: &str) -> Result<(), String> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            Err(self.err(format!("expected `{kw}`, found `{:?}`", self.peek())))
        }
    }

    fn err(&self, msg: String) -> String {
        let span = &self.tokens[self.pos].span;
        let (line, col) = line_col(self.src, span.lo);
        format!("quint parse error at {line}:{col}: {msg}")
    }

    fn parse_simple_id(&mut self) -> Result<String, String> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.bump();
                Ok(s)
            }
            other => Err(self.err(format!("expected identifier, found `{other:?}`"))),
        }
    }

    fn parse_ident_or_hole(&mut self) -> Result<String, String> {
        if self.eat(&Tok::Underscore) { Ok("_".to_string()) } else { self.parse_qual_id() }
    }

    fn parse_qual_id(&mut self) -> Result<String, String> {
        let mut out = self.parse_simple_id()?;
        while self.eat(&Tok::ColonColon) {
            let seg = self.parse_simple_id()?;
            out.push_str("::");
            out.push_str(&seg);
        }
        Ok(out)
    }

    fn parse_file(&mut self) -> Result<QFile, String> {
        let mut modules = Vec::new();
        while !self.at(&Tok::Eof) {
            modules.push(self.parse_module()?);
        }
        Ok(QFile { modules })
    }

    fn parse_module(&mut self) -> Result<QModule, String> {
        self.expect_kw("module")?;
        let name = self.parse_qual_id()?;
        self.expect(&Tok::LBrace)?;
        let mut decls = Vec::new();
        while !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
            decls.push(self.parse_decl()?);
        }
        self.expect(&Tok::RBrace)?;
        Ok(QModule { name, decls })
    }

    fn parse_decl(&mut self) -> Result<QDecl, String> {
        if self.at_kw("const") {
            self.bump();
            let name = self.parse_qual_id()?;
            self.expect(&Tok::Colon)?;
            let ty = self.parse_type()?;
            let _ = self.eat(&Tok::Semi);
            return Ok(QDecl::Const { name, ty });
        }
        if self.at_kw("var") {
            self.bump();
            let name = self.parse_qual_id()?;
            self.expect(&Tok::Colon)?;
            let ty = self.parse_type()?;
            let _ = self.eat(&Tok::Semi);
            return Ok(QDecl::Var { name, ty });
        }
        if self.at_kw("assume") {
            self.bump();
            let name = self.parse_ident_or_hole()?;
            self.expect(&Tok::Eq)?;
            let expr = self.parse_expr()?;
            let _ = self.eat(&Tok::Semi);
            return Ok(QDecl::Assume { name, expr });
        }
        if self.at_kw("type") {
            return self.parse_type_def();
        }
        if self.at_kw("import") {
            return self.parse_import_or_instance();
        }
        if self.at_kw("export") {
            return self.parse_export();
        }
        self.parse_oper_or_val_destruct()
    }

    fn parse_type_def(&mut self) -> Result<QDecl, String> {
        self.expect_kw("type")?;
        let name = self.parse_qual_id()?;
        let mut type_vars = Vec::new();
        if self.eat(&Tok::LBracket) {
            while !self.at(&Tok::RBracket) && !self.at(&Tok::Eof) {
                type_vars.push(self.parse_simple_id()?);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(&Tok::RBracket)?;
        }
        if !self.eat(&Tok::Eq) {
            let _ = self.eat(&Tok::Semi);
            return Ok(QDecl::TypeAbstract { name });
        }
        if self.is_sum_type_start() {
            let _ = self.eat(&Tok::Pipe);
            let mut variants = Vec::new();
            loop {
                let label = self.parse_simple_id()?;
                let payload = if self.eat(&Tok::LParen) {
                    let ty = self.parse_type()?;
                    self.expect(&Tok::RParen)?;
                    Some(ty)
                } else {
                    None
                };
                variants.push(QVariant { label, payload });
                if !self.eat(&Tok::Pipe) {
                    break;
                }
            }
            let _ = self.eat(&Tok::Semi);
            Ok(QDecl::TypeSum { name, type_vars, variants })
        } else {
            let ty = self.parse_type()?;
            let _ = self.eat(&Tok::Semi);
            Ok(QDecl::TypeAlias { name, type_vars, ty })
        }
    }

    fn is_sum_type_start(&self) -> bool {
        if self.at(&Tok::Pipe) {
            return true;
        }
        // `Label | ...` or `Label(T)` (possibly followed by `| ...`).
        matches!(self.peek(), Tok::Ident(_)) && matches!(self.peek_at(1), Tok::Pipe | Tok::LParen)
    }

    fn parse_import_or_instance(&mut self) -> Result<QDecl, String> {
        self.expect_kw("import")?;
        let module = self.parse_qual_id()?;
        if self.eat(&Tok::LParen) {
            // Instance: `import M(a = e1, b = e2).*` or `import M(...) as Alias`
            let mut overrides = Vec::new();
            while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
                if self.eat(&Tok::Star) {
                    // Identity wildcard `*`
                    let _ = self.eat(&Tok::Comma);
                    continue;
                }
                let param = self.parse_qual_id()?;
                self.expect(&Tok::Eq)?;
                let val = self.parse_expr()?;
                overrides.push((param, val));
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(&Tok::RParen)?;
            let alias = if self.eat(&Tok::Dot) {
                self.expect(&Tok::Star)?;
                None
            } else {
                self.expect_kw("as")?;
                Some(self.parse_qual_id()?)
            };
            let from = self.parse_optional_from()?;
            let _ = self.eat(&Tok::Semi);
            return Ok(QDecl::Instance(QInstance { module, overrides, alias, from }));
        }
        let kind = if self.eat(&Tok::Dot) {
            if self.eat(&Tok::Star) {
                QImportKind::Star
            } else {
                QImportKind::Item(self.parse_qual_id()?)
            }
        } else if self.eat_kw("as") {
            let alias = self.parse_qual_id()?;
            QImportKind::Qualified { alias: Some(alias) }
        } else {
            QImportKind::Qualified { alias: None }
        };
        let from = self.parse_optional_from()?;
        let _ = self.eat(&Tok::Semi);
        Ok(QDecl::Import(QImport { module, kind, from }))
    }

    fn parse_export(&mut self) -> Result<QDecl, String> {
        self.expect_kw("export")?;
        let module = self.parse_qual_id()?;
        let kind = if self.eat(&Tok::Dot) {
            if self.eat(&Tok::Star) {
                QImportKind::Star
            } else {
                QImportKind::Item(self.parse_qual_id()?)
            }
        } else if self.eat_kw("as") {
            QImportKind::Qualified { alias: Some(self.parse_qual_id()?) }
        } else {
            QImportKind::Qualified { alias: None }
        };
        let _ = self.eat(&Tok::Semi);
        Ok(QDecl::Export(QExport { module, kind }))
    }

    fn parse_optional_from(&mut self) -> Result<Option<String>, String> {
        if self.eat_kw("from") {
            match self.peek().clone() {
                Tok::Str(s) => {
                    self.bump();
                    Ok(Some(s))
                }
                other => Err(self.err(format!("expected string after `from`, found `{other:?}`"))),
            }
        } else {
            Ok(None)
        }
    }

    fn try_peek_qualifier(&self) -> Option<(QQualifier, usize)> {
        if self.at_kw("pure") {
            if self.at_kw_offset(1, "val") {
                return Some((QQualifier::PureVal, 2));
            }
            if self.at_kw_offset(1, "def") {
                return Some((QQualifier::PureDef, 2));
            }
            return None;
        }
        let Tok::Ident(s) = self.peek() else { return None };
        let q = match s.as_str() {
            "val" => QQualifier::Val,
            "def" => QQualifier::Def,
            "action" => QQualifier::Action,
            "run" => QQualifier::Run,
            "temporal" => QQualifier::Temporal,
            "nondet" => QQualifier::Nondet,
            "invariant" => QQualifier::Invariant,
            "observation" => QQualifier::Observation,
            _ => return None,
        };
        Some((q, 1))
    }

    fn starts_local_oper_def(&self) -> bool {
        let Some((q, len)) = self.try_peek_qualifier() else { return false };
        // Destructuring `val (a, b) = ...` or `val { a, b } = ...`
        if matches!(q, QQualifier::Val | QQualifier::PureVal)
            && matches!(self.peek_at(len), Tok::LParen | Tok::LBrace)
        {
            return true;
        }
        // `qual ident ...` where ident is NOT immediately followed by `.` or infix op like `==`
        let next = self.peek_at(len);
        if matches!(next, Tok::Ident(_) | Tok::Underscore) {
            // Check token after qualId
            let mut idx = len + 1;
            while matches!(self.peek_at(idx), Tok::ColonColon) {
                idx += 2;
            }
            matches!(self.peek_at(idx), Tok::Eq | Tok::Colon | Tok::LParen)
        } else {
            false
        }
    }

    fn parse_oper_or_val_destruct(&mut self) -> Result<QDecl, String> {
        let Some((qualifier, len)) = self.try_peek_qualifier() else {
            return Err(self.err(format!(
                "expected declaration qualifier (val, def, action, ...), found `{:?}`",
                self.peek()
            )));
        };
        for _ in 0..len {
            self.bump();
        }

        // Destructuring `val (a, b) = e` or `val { f1, f2 } = e`
        if matches!(qualifier, QQualifier::Val | QQualifier::PureVal)
            && matches!(self.peek(), Tok::LParen | Tok::LBrace)
        {
            let is_pure = qualifier == QQualifier::PureVal;
            let pattern = if self.eat(&Tok::LParen) {
                let mut names = Vec::new();
                while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
                    names.push(self.parse_ident_or_hole()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RParen)?;
                QDestructPat::Tuple(names)
            } else {
                self.expect(&Tok::LBrace)?;
                let mut names = Vec::new();
                while !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
                    names.push(self.parse_simple_id()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RBrace)?;
                QDestructPat::Record(names)
            };
            self.expect(&Tok::Eq)?;
            let expr = self.parse_expr()?;
            let _ = self.eat(&Tok::Semi);
            return Ok(QDecl::ValDestruct { is_pure, pattern, expr });
        }

        let name = self.parse_ident_or_hole()?;
        let mut params = Vec::new();
        if self.eat(&Tok::LParen) {
            while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
                let p_name = self.parse_ident_or_hole()?;
                let p_ty = if self.eat(&Tok::Colon) { Some(self.parse_type()?) } else { None };
                params.push((p_name, p_ty));
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(&Tok::RParen)?;
        }
        let ret_ty = if self.eat(&Tok::Colon) { Some(self.parse_type()?) } else { None };
        let body = if self.eat(&Tok::Eq) { Some(self.parse_expr()?) } else { None };
        let _ = self.eat(&Tok::Semi);
        Ok(QDecl::Oper(QOperDef { qualifier, name, params, ret_ty, body }))
    }

    // -------------------------------------------------------------------------
    // Types
    // -------------------------------------------------------------------------

    fn parse_type(&mut self) -> Result<QType, String> {
        let lhs = self.parse_type_atom()?;
        if self.eat(&Tok::Arrow) {
            let rhs = self.parse_type()?;
            Ok(QType::Map(Box::new(lhs), Box::new(rhs)))
        } else if self.eat(&Tok::FatArrow) {
            let rhs = self.parse_type()?;
            let params = match lhs {
                QType::Unit => vec![],
                QType::Tuple(ts) => ts,
                other => vec![other],
            };
            Ok(QType::Oper(params, Box::new(rhs)))
        } else {
            Ok(lhs)
        }
    }

    fn parse_type_atom(&mut self) -> Result<QType, String> {
        if self.eat(&Tok::LParen) {
            if self.eat(&Tok::RParen) {
                return Ok(QType::Unit);
            }
            let first = self.parse_type()?;
            if self.eat(&Tok::Comma) {
                let mut items = vec![first];
                while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
                    items.push(self.parse_type()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RParen)?;
                return Ok(QType::Tuple(items));
            }
            self.expect(&Tok::RParen)?;
            return Ok(first);
        }
        if self.eat(&Tok::LBrace) {
            let mut fields = Vec::new();
            let mut row_var = None;
            while !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
                if self.eat(&Tok::Pipe) {
                    row_var = Some(self.parse_simple_id()?);
                    break;
                }
                let fname = self.parse_simple_id()?;
                self.expect(&Tok::Colon)?;
                let fty = self.parse_type()?;
                fields.push((fname, fty));
                if self.eat(&Tok::Pipe) {
                    row_var = Some(self.parse_simple_id()?);
                    break;
                }
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(&Tok::RBrace)?;
            return Ok(QType::Record { fields, row_var });
        }
        let name = self.parse_qual_id()?;
        if self.eat(&Tok::LBracket) {
            let mut args = Vec::new();
            while !self.at(&Tok::RBracket) && !self.at(&Tok::Eof) {
                args.push(self.parse_type()?);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(&Tok::RBracket)?;
            match name.as_str() {
                "Set" if args.len() == 1 => {
                    Ok(QType::Set(Box::new(args.into_iter().next().unwrap())))
                }
                "List" if args.len() == 1 => {
                    Ok(QType::List(Box::new(args.into_iter().next().unwrap())))
                }
                _ => Ok(QType::App(name, args)),
            }
        } else {
            match name.as_str() {
                "int" => Ok(QType::Int),
                "str" => Ok(QType::Str),
                "bool" => Ok(QType::Bool),
                _ => Ok(QType::Named(name)),
            }
        }
    }

    // -------------------------------------------------------------------------
    // Expressions (precedence climbing)
    // -------------------------------------------------------------------------

    fn parse_expr(&mut self) -> Result<QExpr, String> {
        self.parse_pair()
    }

    fn parse_pair(&mut self) -> Result<QExpr, String> {
        let lhs = self.parse_implies()?;
        if self.eat(&Tok::Arrow) {
            let rhs = self.parse_implies()?;
            Ok(QExpr::Pair(Box::new(lhs), Box::new(rhs)))
        } else {
            Ok(lhs)
        }
    }

    fn parse_implies(&mut self) -> Result<QExpr, String> {
        let mut lhs = self.parse_leads_to()?;
        while self.eat_kw("implies") {
            let rhs = self.parse_implies()?;
            lhs = QExpr::Binary(QBinOp::Implies, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_leads_to(&mut self) -> Result<QExpr, String> {
        let mut lhs = self.parse_iff()?;
        while self.eat_kw("leadsTo") {
            let rhs = self.parse_iff()?;
            lhs = QExpr::Binary(QBinOp::LeadsTo, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_iff(&mut self) -> Result<QExpr, String> {
        let mut lhs = self.parse_or()?;
        while self.eat_kw("iff") {
            let rhs = self.parse_or()?;
            lhs = QExpr::Binary(QBinOp::Iff, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_or(&mut self) -> Result<QExpr, String> {
        let mut lhs = self.parse_and()?;
        while self.at_kw("or") && !matches!(self.peek_at(1), Tok::LBrace) {
            self.bump();
            let rhs = self.parse_and()?;
            lhs = QExpr::Binary(QBinOp::Or, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<QExpr, String> {
        let mut lhs = self.parse_assign_or_rel()?;
        while self.at_kw("and") && !matches!(self.peek_at(1), Tok::LBrace) {
            self.bump();
            let rhs = self.parse_assign_or_rel()?;
            lhs = QExpr::Binary(QBinOp::And, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_assign_or_rel(&mut self) -> Result<QExpr, String> {
        // Check for `qualId ' = expr`
        let saved = self.pos;
        if matches!(self.peek(), Tok::Ident(_)) {
            if let Ok(var) = self.parse_qual_id()
                && self.eat(&Tok::Prime)
                && self.eat(&Tok::Eq)
            {
                let value = self.parse_assign_or_rel()?;
                return Ok(QExpr::Assign { var, value: Box::new(value) });
            }
            self.pos = saved;
        }
        let mut lhs = self.parse_add()?;
        loop {
            let op = match self.peek() {
                Tok::EqEq => QBinOp::Eq,
                Tok::Ne => QBinOp::Ne,
                Tok::Lt => QBinOp::Lt,
                Tok::Le => QBinOp::Le,
                Tok::Gt => QBinOp::Gt,
                Tok::Ge => QBinOp::Ge,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_add()?;
            lhs = QExpr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_add(&mut self) -> Result<QExpr, String> {
        let mut lhs = self.parse_mul()?;
        loop {
            let op = match self.peek() {
                Tok::Plus => QBinOp::Add,
                Tok::Minus => {
                    // A `-x` glued to its operand at the start of a new line starts a new unary
                    // expression (e.g. body of a `val` binding without `;`) rather than subtraction.
                    let cur = &self.tokens[self.pos];
                    let next = self.tokens.get(self.pos + 1);
                    if cur.had_newline
                        && next.is_some_and(|n| {
                            n.span.lo == cur.span.hi && !matches!(n.kind, Tok::Eof)
                        })
                    {
                        break;
                    }
                    QBinOp::Sub
                }
                _ => break,
            };
            self.bump();
            let rhs = self.parse_mul()?;
            lhs = QExpr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> Result<QExpr, String> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Tok::Star => QBinOp::Mul,
                Tok::Slash => QBinOp::Div,
                Tok::Percent => QBinOp::Mod,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_unary()?;
            lhs = QExpr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<QExpr, String> {
        if self.eat(&Tok::Minus) {
            let inner = self.parse_unary()?;
            return Ok(QExpr::Unary(QUnaryOp::Neg, Box::new(inner)));
        }
        self.parse_pow()
    }

    fn parse_pow(&mut self) -> Result<QExpr, String> {
        let lhs = self.parse_postfix()?;
        if self.eat(&Tok::Caret) {
            // Right-associative; allow unary minus on exponent (e.g. `2^-1`).
            let rhs = self.parse_unary()?;
            Ok(QExpr::Binary(QBinOp::Pow, Box::new(lhs), Box::new(rhs)))
        } else {
            Ok(lhs)
        }
    }

    fn parse_postfix(&mut self) -> Result<QExpr, String> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.eat(&Tok::Dot) {
                let method = self.parse_qual_id()?;
                let args = if self.eat(&Tok::LParen) {
                    let mut list = Vec::new();
                    while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
                        list.push(self.parse_expr()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(&Tok::RParen)?;
                    Some(list)
                } else {
                    None
                };
                expr = QExpr::DotCall { recv: Box::new(expr), method, args };
            } else if self.eat(&Tok::LBracket) {
                let idx = self.parse_expr()?;
                self.expect(&Tok::RBracket)?;
                expr = QExpr::Index { target: Box::new(expr), index: Box::new(idx) };
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<QExpr, String> {
        // Local `val` / `def` / `nondet` / `pure val` / etc.
        if self.starts_local_oper_def() {
            let binding = self.parse_oper_or_val_destruct()?;
            let body = self.parse_expr()?;
            return Ok(QExpr::LetIn { binding: Box::new(binding), body: Box::new(body) });
        }

        // Single-parameter lambda: `x => e` or `_ => e`
        if matches!(self.peek(), Tok::Ident(_) | Tok::Underscore)
            && matches!(self.peek_at(1), Tok::FatArrow)
        {
            let name = self.parse_ident_or_hole()?;
            self.expect(&Tok::FatArrow)?;
            let body = self.parse_expr()?;
            return Ok(QExpr::Lambda {
                params: vec![QLambdaParam::Ident(name)],
                body: Box::new(body),
            });
        }

        // Parenthesized lambda `(x, y) => e`, `((x, y)) => e`, `() => e`, tuple `(a, b)`, unit `()`, or `(e)`
        if self.at(&Tok::LParen) {
            if let Some(lam) = self.try_parse_paren_lambda()? {
                return Ok(lam);
            }
            self.bump(); // `(`
            if self.eat(&Tok::RParen) {
                return Ok(QExpr::Unit);
            }
            let first = self.parse_expr()?;
            if self.eat(&Tok::Comma) {
                let mut items = vec![first];
                while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
                    items.push(self.parse_expr()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RParen)?;
                return Ok(QExpr::Tuple(items));
            }
            self.expect(&Tok::RParen)?;
            return Ok(first);
        }

        // Block forms: `and { ... }`, `or { ... }`, `all { ... }`, `any { ... }`
        if self.at_kw("and") && matches!(self.peek_at(1), Tok::LBrace) {
            self.bump();
            return Ok(QExpr::AndBlock(self.parse_braced_expr_list()?));
        }
        if self.at_kw("or") && matches!(self.peek_at(1), Tok::LBrace) {
            self.bump();
            return Ok(QExpr::OrBlock(self.parse_braced_expr_list()?));
        }
        if self.at_kw("all") && matches!(self.peek_at(1), Tok::LBrace) {
            self.bump();
            return Ok(QExpr::AllBlock(self.parse_braced_expr_list()?));
        }
        if self.at_kw("any") && matches!(self.peek_at(1), Tok::LBrace) {
            self.bump();
            return Ok(QExpr::AnyBlock(self.parse_braced_expr_list()?));
        }

        // `if (cond) then_br else else_br`
        if self.eat_kw("if") {
            self.expect(&Tok::LParen)?;
            let cond = self.parse_expr()?;
            self.expect(&Tok::RParen)?;
            let then_br = self.parse_expr()?;
            self.expect_kw("else")?;
            let else_br = self.parse_expr()?;
            return Ok(QExpr::IfElse {
                cond: Box::new(cond),
                then_br: Box::new(then_br),
                else_br: Box::new(else_br),
            });
        }

        // `match expr { | Pat => body ... }`
        if self.eat_kw("match") {
            let scrutinee = self.parse_expr()?;
            self.expect(&Tok::LBrace)?;
            let _ = self.eat(&Tok::Pipe);
            let mut arms = Vec::new();
            while !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
                let pattern = if self.eat(&Tok::Underscore) {
                    QMatchPat::Wild
                } else {
                    let label = self.parse_simple_id()?;
                    let binding = if self.eat(&Tok::LParen) {
                        let b = if self.eat(&Tok::Underscore) {
                            "_".to_string()
                        } else {
                            self.parse_simple_id()?
                        };
                        self.expect(&Tok::RParen)?;
                        Some(b)
                    } else {
                        None
                    };
                    QMatchPat::Variant { label, binding }
                };
                self.expect(&Tok::FatArrow)?;
                let body = self.parse_expr()?;
                arms.push(QMatchArm { pattern, body });
                if !self.eat(&Tok::Pipe) {
                    break;
                }
            }
            self.expect(&Tok::RBrace)?;
            return Ok(QExpr::Match { scrutinee: Box::new(scrutinee), arms });
        }

        // List literal `[e1, e2]`
        if self.eat(&Tok::LBracket) {
            let mut items = Vec::new();
            while !self.at(&Tok::RBracket) && !self.at(&Tok::Eof) {
                items.push(self.parse_expr()?);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(&Tok::RBracket)?;
            return Ok(QExpr::List(items));
        }

        // Braces `{ ... }`: record literal or block `{ expr }`
        if self.at(&Tok::LBrace) {
            return self.parse_braces_or_record();
        }

        // Literals
        match self.peek().clone() {
            Tok::Int(n) => {
                self.bump();
                Ok(QExpr::Int(n))
            }
            Tok::Bool(b) => {
                self.bump();
                Ok(QExpr::Bool(b))
            }
            Tok::Str(s) => {
                self.bump();
                Ok(QExpr::Str(s))
            }
            Tok::Ident(_) => {
                let name = self.parse_qual_id()?;
                if self.eat(&Tok::LParen) {
                    let mut args = Vec::new();
                    while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
                        args.push(self.parse_expr()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(&Tok::RParen)?;
                    Ok(QExpr::Call { callee: name, args })
                } else {
                    Ok(QExpr::Ident(name))
                }
            }
            other => Err(self.err(format!("unexpected token `{other:?}` in expression"))),
        }
    }

    fn try_parse_paren_lambda(&mut self) -> Result<Option<QExpr>, String> {
        let saved = self.pos;
        self.bump(); // `(`

        // Tuple-sugar lambda: `((a, b, ...)) => body`
        if self.at(&Tok::LParen) {
            self.bump(); // inner `(`
            let mut tuple_names = Vec::new();
            let mut ok = true;
            while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
                if let Ok(n) = self.parse_ident_or_hole() {
                    tuple_names.push(n);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                } else {
                    ok = false;
                    break;
                }
            }
            if ok
                && tuple_names.len() >= 2
                && self.eat(&Tok::RParen)
                && self.eat(&Tok::RParen)
                && self.eat(&Tok::FatArrow)
            {
                let body = self.parse_expr()?;
                return Ok(Some(QExpr::Lambda {
                    params: vec![QLambdaParam::Tuple(tuple_names)],
                    body: Box::new(body),
                }));
            }
            self.pos = saved;
            self.bump(); // `(` again to try normal param list
        }

        // Normal lambda: `() => body` or `(a, b, ...) => body`
        let mut params = Vec::new();
        let mut ok = true;
        while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
            if let Ok(n) = self.parse_ident_or_hole() {
                params.push(QLambdaParam::Ident(n));
                if !self.eat(&Tok::Comma) {
                    break;
                }
            } else {
                ok = false;
                break;
            }
        }
        if ok && self.eat(&Tok::RParen) && self.eat(&Tok::FatArrow) {
            let body = self.parse_expr()?;
            return Ok(Some(QExpr::Lambda { params, body: Box::new(body) }));
        }

        self.pos = saved;
        Ok(None)
    }

    fn parse_braced_expr_list(&mut self) -> Result<Vec<QExpr>, String> {
        self.expect(&Tok::LBrace)?;
        let mut items = Vec::new();
        while !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
            items.push(self.parse_expr()?);
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RBrace)?;
        Ok(items)
    }

    fn parse_braces_or_record(&mut self) -> Result<QExpr, String> {
        self.expect(&Tok::LBrace)?;
        let is_record = self.at(&Tok::DotDotDot)
            || (matches!(self.peek(), Tok::Ident(_)) && matches!(self.peek_at(1), Tok::Colon));
        if is_record {
            let mut elems = Vec::new();
            while !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
                if self.eat(&Tok::DotDotDot) {
                    elems.push(QRecElem::Spread(self.parse_expr()?));
                } else {
                    let field = self.parse_simple_id()?;
                    self.expect(&Tok::Colon)?;
                    let val = self.parse_expr()?;
                    elems.push(QRecElem::Field(field, val));
                }
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(&Tok::RBrace)?;
            Ok(QExpr::Record(elems))
        } else {
            let expr = self.parse_expr()?;
            let _ = self.eat(&Tok::Semi);
            self.expect(&Tok::RBrace)?;
            Ok(expr)
        }
    }
}
