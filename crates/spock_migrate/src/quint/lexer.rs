//! Logos-based lexer for Quint (`.qnt`) source files.

use logos::{Lexer, Logos};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub lo: usize,
    pub hi: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Tok,
    pub span: Span,
    pub had_newline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tok {
    Ident(String),
    Int(String),
    Str(String),
    Bool(bool),
    // Punctuation & operators
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Semi,
    Colon,
    ColonColon,
    Dot,
    DotDotDot,
    Pipe,
    Prime,
    Underscore,
    Arrow,    // ->
    FatArrow, // =>
    EqEq,     // ==
    Ne,       // !=
    Le,       // <=
    Ge,       // >=
    Lt,       // <
    Gt,       // >
    Eq,       // =
    Plus,     // +
    Minus,    // -
    Star,     // *
    Slash,    // /
    Percent,  // %
    Caret,    // ^
    Eof,
}

#[derive(Logos, Debug, PartialEq)]
#[logos(skip r"[ \t\r\n\x0C]+")]
#[logos(skip(r"(?://|#!)[^\n]*", allow_greedy = true))]
enum RawTok {
    #[token("/*", skip_block_comment)]
    BlockComment,

    #[regex(r#""[^"]*""#, |lex| {
        let s = lex.slice();
        s[1..s.len() - 1].to_string()
    })]
    Str(String),

    #[regex(r"0x[0-9a-fA-F][0-9a-fA-F_]*|[0-9][0-9_]*", |lex| {
        lex.slice().replace('_', "")
    })]
    Int(String),

    #[regex(r"[A-Za-z][A-Za-z0-9_]*|_[A-Za-z0-9_]+", |lex| lex.slice().to_string())]
    Word(String),

    #[token("...")]
    DotDotDot,
    #[token("::")]
    ColonColon,
    #[token("->")]
    Arrow,
    #[token("=>")]
    FatArrow,
    #[token("==")]
    EqEq,
    #[token("!=")]
    Ne,
    #[token("<=")]
    Le,
    #[token(">=")]
    Ge,
    #[token("{")]
    LBrace,
    #[token("}")]
    RBrace,
    #[token("(")]
    LParen,
    #[token(")")]
    RParen,
    #[token("[")]
    LBracket,
    #[token("]")]
    RBracket,
    #[token(",")]
    Comma,
    #[token(";")]
    Semi,
    #[token(":")]
    Colon,
    #[token(".")]
    Dot,
    #[token("|")]
    Pipe,
    #[token("'")]
    Prime,
    #[token("_")]
    Underscore,
    #[token("<")]
    Lt,
    #[token(">")]
    Gt,
    #[token("=")]
    Eq,
    #[token("+")]
    Plus,
    #[token("-")]
    Minus,
    #[token("*")]
    Star,
    #[token("/")]
    Slash,
    #[token("%")]
    Percent,
    #[token("^")]
    Caret,
}

fn skip_block_comment(lex: &mut Lexer<'_, RawTok>) -> logos::Skip {
    let rem = lex.remainder();
    if let Some(end) = rem.find("*/") {
        lex.bump(end + 2);
    } else {
        lex.bump(rem.len());
    }
    logos::Skip
}

/// Lex a Quint source string into a stream of tokens terminated by `Tok::Eof`.
pub fn lex(src: &str) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let mut lexer = RawTok::lexer(src);
    let mut prev_hi = 0usize;
    while let Some(res) = lexer.next() {
        let range = lexer.span();
        let span = Span { lo: range.start, hi: range.end };
        let had_newline = src[prev_hi..span.lo].contains('\n');
        let raw = res.map_err(|_| {
            let (line, col) = line_col(src, span.lo);
            format!("quint lex error at {line}:{col}: unexpected `{}`", &src[span.lo..span.hi])
        })?;
        let kind = match raw {
            RawTok::BlockComment => continue,
            RawTok::Str(s) => Tok::Str(s),
            RawTok::Int(n) => Tok::Int(n),
            RawTok::Word(w) => match w.as_str() {
                "true" => Tok::Bool(true),
                "false" => Tok::Bool(false),
                _ => Tok::Ident(w),
            },
            RawTok::DotDotDot => Tok::DotDotDot,
            RawTok::ColonColon => Tok::ColonColon,
            RawTok::Arrow => Tok::Arrow,
            RawTok::FatArrow => Tok::FatArrow,
            RawTok::EqEq => Tok::EqEq,
            RawTok::Ne => Tok::Ne,
            RawTok::Le => Tok::Le,
            RawTok::Ge => Tok::Ge,
            RawTok::LBrace => Tok::LBrace,
            RawTok::RBrace => Tok::RBrace,
            RawTok::LParen => Tok::LParen,
            RawTok::RParen => Tok::RParen,
            RawTok::LBracket => Tok::LBracket,
            RawTok::RBracket => Tok::RBracket,
            RawTok::Comma => Tok::Comma,
            RawTok::Semi => Tok::Semi,
            RawTok::Colon => Tok::Colon,
            RawTok::Dot => Tok::Dot,
            RawTok::Pipe => Tok::Pipe,
            RawTok::Prime => Tok::Prime,
            RawTok::Underscore => Tok::Underscore,
            RawTok::Lt => Tok::Lt,
            RawTok::Gt => Tok::Gt,
            RawTok::Eq => Tok::Eq,
            RawTok::Plus => Tok::Plus,
            RawTok::Minus => Tok::Minus,
            RawTok::Star => Tok::Star,
            RawTok::Slash => Tok::Slash,
            RawTok::Percent => Tok::Percent,
            RawTok::Caret => Tok::Caret,
        };
        prev_hi = span.hi;
        out.push(Token { kind, span, had_newline });
    }
    out.push(Token {
        kind: Tok::Eof,
        span: Span { lo: src.len(), hi: src.len() },
        had_newline: false,
    });
    Ok(out)
}

pub fn line_col(src: &str, offset: usize) -> (usize, usize) {
    let prefix = &src[..offset.min(src.len())];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix.rfind('\n').map_or(prefix.len() + 1, |i| prefix.len() - i);
    (line, col)
}
