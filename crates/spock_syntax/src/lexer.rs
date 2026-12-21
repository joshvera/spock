//! Tokens of a `.spock` file (RFD0001, Lexical structure), lexed by Logos.

use logos::{FilterResult, Lexer, Logos};

use crate::{Diagnostic, Span};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tok {
    Ident(String),
    /// Non-negative magnitude of an integer literal (up to `1u64 << 63` so `-9223372036854775808`
    /// can be folded into `i64::MIN` by the parser).
    Int(u64),
    /// An unchecked fixed-width literal, retaining the digits and exact suffix.
    BitVec(String),
    /// A floating-point literal (`1.5`, `1.5f32`, `1e-3f64`, `0f8`).
    Float(String),
    /// A Unicode scalar character literal (`'a'`, `'🖖'`, `'\u{1F596}'`).
    Char(char),
    /// A UTF-8 string literal (`"hello 🖖"`).
    Str(String),
    Keyword(Keyword),
    Punct(Punct),
    Eof,
}

macro_rules! keywords {
    ($($variant:ident = $text:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Keyword { $($variant),* }

        impl Keyword {
            pub fn text(self) -> &'static str {
                match self { $(Keyword::$variant => $text),* }
            }

            fn from_text(text: &str) -> Option<Keyword> {
                match text { $($text => Some(Keyword::$variant),)* _ => None }
            }
        }
    };
}

keywords! {
    Action = "action",
    All = "all",
    Any = "any",
    As = "as",
    Choose = "choose",
    Const = "const",
    Else = "else",
    Exists = "exists",
    False = "false",
    Fn = "fn",
    For = "for",
    If = "if",
    Impl = "impl",
    In = "in",
    Let = "let",
    Match = "match",
    Model = "model",
    Require = "require",
    SelfValue = "self",
    Spec = "spec",
    Struct = "struct",
    Trait = "trait",
    True = "true",
    Type = "type",
    Use = "use",
}

/// The punctuation, and what Logos matches: a word (a name or a keyword), a number, a
/// punctuation or a block comment, the longest that fits. Whitespace and line comments
/// are skipped.
macro_rules! puncts {
    ($($variant:ident = $text:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Punct { $($variant),* }

        impl Punct {
            pub fn text(self) -> &'static str {
                match self { $(Punct::$variant => $text),* }
            }
        }

        #[derive(Logos, Debug, PartialEq)]
        #[logos(error = Problem)]
        #[logos(skip r"[ \t\n\x0C\r]+")]
        // A line comment runs to the end of its line, which is what "greedy" warns of.
        #[logos(skip(r"//[^\n]*", allow_greedy = true))]
        enum Lexeme {
            /// `_` alone is a punctuation.
            #[regex("[A-Za-z][A-Za-z0-9_]*|_[A-Za-z0-9_]+")]
            Word,
            #[regex("[0-9][0-9_]*", number)]
            Int(u64),
            #[regex("[0-9][0-9_]*[iu](8|16|32|64)", bitvec)]
            BitVec(String),
            #[regex(r"[0-9][0-9_]*\.[0-9][0-9_]*([eE][+-]?[0-9][0-9_]*)?(f8|f16|f32|f64)?|[0-9][0-9_]*[eE][+-]?[0-9][0-9_]*(f8|f16|f32|f64)?|[0-9][0-9_]*(f8|f16|f32|f64)", float_lit)]
            Float(String),
            #[token("'", char_lit)]
            Char(char),
            #[token("\"", string_lit)]
            Str(String),
            #[token("/*", block_comment)]
            BlockComment,
            $(#[token($text, |_| Punct::$variant)])*
            Punct(Punct),
        }
    };
}

puncts! {
    LBrace = "{",
    RBrace = "}",
    LParen = "(",
    RParen = ")",
    LBracket = "[",
    RBracket = "]",
    Lt = "<",
    Gt = ">",
    Comma = ",",
    Semi = ";",
    Colon = ":",
    ColonColon = "::",
    Dot = ".",
    DotDot = "..",
    DotDotEq = "..=",
    Arrow = "->",
    FatArrow = "=>",
    Implies = "==>",
    EqEq = "==",
    Ne = "!=",
    Le = "<=",
    Ge = ">=",
    Eq = "=",
    Bang = "!",
    AndAnd = "&&",
    OrOr = "||",
    Pipe = "|",
    Amp = "&",
    Caret = "^",
    Plus = "+",
    PlusPlus = "++",
    Minus = "-",
    Star = "*",
    Slash = "/",
    Percent = "%",
    Question = "?",
    Hash = "#",
    Underscore = "_",
}

/// Why a file doesn't lex.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Problem {
    /// A character no token starts with.
    #[default]
    Unknown,
    CommentNeverEnds,
    IntTooBig,
    NumberRunsIntoName,
    UnterminatedChar,
    EmptyChar,
    MultiChar,
    UnterminatedString,
    InvalidEscape,
    InvalidUnicodeEscape,
}

/// An integer, with `_` between digits for legibility. A letter right after it is an error
/// that takes it in, so the message points at both. Accepts up to `1u64 << 63` so the parser
/// can fold `-9223372036854775808` into `i64::MIN` and reject positive `9223372036854775808`.
fn number(lexer: &mut Lexer<Lexeme>) -> Result<u64, Problem> {
    let digits: String = lexer.slice().chars().filter(|c| *c != '_').collect();
    let value = digits.parse::<u64>().map_err(|_| Problem::IntTooBig)?;
    if value > (i64::MAX as u64) + 1 {
        return Err(Problem::IntTooBig);
    }
    if lexer.remainder().starts_with(|c: char| c.is_ascii_alphabetic()) {
        lexer.bump(1);
        return Err(Problem::NumberRunsIntoName);
    }
    Ok(value)
}

fn bitvec(lexer: &mut Lexer<Lexeme>) -> Result<String, Problem> {
    if lexer.remainder().starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        lexer.bump(1);
        return Err(Problem::NumberRunsIntoName);
    }
    Ok(lexer.slice().to_owned())
}

fn float_lit(lexer: &mut Lexer<Lexeme>) -> Result<String, Problem> {
    if lexer.remainder().starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        lexer.bump(1);
        return Err(Problem::NumberRunsIntoName);
    }
    Ok(lexer.slice().to_owned())
}

/// Decodes one escape sequence starting right after `\`, returning `(decoded_char, bytes_consumed)`.
fn decode_escape(rest: &str) -> Result<(char, usize), Problem> {
    let mut chars = rest.chars();
    let Some(esc) = chars.next() else {
        return Err(Problem::InvalidEscape);
    };
    match esc {
        'n' => Ok(('\n', 1)),
        'r' => Ok(('\r', 1)),
        't' => Ok(('\t', 1)),
        '\\' => Ok(('\\', 1)),
        '"' => Ok(('"', 1)),
        '\'' => Ok(('\'', 1)),
        '0' => Ok(('\0', 1)),
        'x' => {
            let hex = rest.get(1..3).ok_or(Problem::InvalidEscape)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Problem::InvalidEscape);
            }
            let v = u8::from_str_radix(hex, 16).map_err(|_| Problem::InvalidEscape)?;
            if v > 0x7F {
                return Err(Problem::InvalidUnicodeEscape);
            }
            Ok((v as char, 3))
        }
        'u' => {
            let after_u = rest.get(1..).ok_or(Problem::InvalidUnicodeEscape)?;
            if !after_u.starts_with('{') {
                return Err(Problem::InvalidUnicodeEscape);
            }
            let close = after_u.find('}').ok_or(Problem::InvalidUnicodeEscape)?;
            let digits = &after_u[1..close];
            if digits.is_empty()
                || digits.len() > 6
                || !digits.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(Problem::InvalidUnicodeEscape);
            }
            let code =
                u32::from_str_radix(digits, 16).map_err(|_| Problem::InvalidUnicodeEscape)?;
            let ch = char::from_u32(code).ok_or(Problem::InvalidUnicodeEscape)?;
            Ok((ch, 1 + close + 1))
        }
        _ => Err(Problem::InvalidEscape),
    }
}

fn char_lit(lexer: &mut Lexer<Lexeme>) -> Result<char, Problem> {
    let rest = lexer.remainder();
    if rest.is_empty() {
        return Err(Problem::UnterminatedChar);
    }
    if rest.starts_with('\'') {
        lexer.bump(1);
        return Err(Problem::EmptyChar);
    }
    let (ch, consumed) = if let Some(after) = rest.strip_prefix('\\') {
        let (c, esc_len) = decode_escape(after)?;
        (c, 1 + esc_len)
    } else {
        let Some(c) = rest.chars().next() else {
            return Err(Problem::UnterminatedChar);
        };
        if c == '\n' || c == '\r' {
            return Err(Problem::UnterminatedChar);
        }
        (c, c.len_utf8())
    };
    let tail = &rest[consumed..];
    if tail.starts_with('\'') {
        lexer.bump(consumed + 1);
        Ok(ch)
    } else if let Some(close) = tail.find('\'') {
        let between = &tail[..close];
        if between.contains('\n') || between.contains('\r') {
            Err(Problem::UnterminatedChar)
        } else {
            lexer.bump(consumed + close + 1);
            Err(Problem::MultiChar)
        }
    } else {
        Err(Problem::UnterminatedChar)
    }
}

fn string_lit(lexer: &mut Lexer<Lexeme>) -> Result<String, Problem> {
    let rest = lexer.remainder();
    let mut out = String::new();
    let mut i = 0;
    while i < rest.len() {
        let sub = &rest[i..];
        if sub.starts_with('"') {
            lexer.bump(i + 1);
            return Ok(out);
        }
        if let Some(after) = sub.strip_prefix('\\') {
            let (c, esc_len) = decode_escape(after)?;
            out.push(c);
            i += 1 + esc_len;
        } else {
            let c = sub.chars().next().ok_or(Problem::UnterminatedString)?;
            if c == '\n' || c == '\r' {
                return Err(Problem::UnterminatedString);
            }
            out.push(c);
            i += c.len_utf8();
        }
    }
    Err(Problem::UnterminatedString)
}

/// Skips a `/* */` comment, which may hold others. One that never ends is an error at its
/// `/*`.
fn block_comment(lexer: &mut Lexer<Lexeme>) -> FilterResult<(), Problem> {
    let rest = lexer.remainder();
    let mut depth = 1;
    let mut i = 0;
    while depth > 0 {
        if i >= rest.len() {
            return FilterResult::Error(Problem::CommentNeverEnds);
        }
        if rest[i..].starts_with("/*") {
            depth += 1;
            i += 2;
        } else if rest[i..].starts_with("*/") {
            depth -= 1;
            i += 2;
        } else {
            i += rest[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    lexer.bump(i);
    FilterResult::Skip
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

/// The tokens of `source`, ending with [`Tok::Eof`].
pub fn lex(source: &str) -> Result<Vec<Token>, Diagnostic> {
    let mut lexer = Lexeme::lexer(source);
    let mut tokens = Vec::new();
    while let Some(lexeme) = lexer.next() {
        let range = lexer.span();
        let tok = match lexeme {
            Ok(Lexeme::Word) => match Keyword::from_text(lexer.slice()) {
                Some(keyword) => Tok::Keyword(keyword),
                None => Tok::Ident(lexer.slice().to_owned()),
            },
            Ok(Lexeme::Int(value)) => Tok::Int(value),
            Ok(Lexeme::BitVec(raw)) => Tok::BitVec(raw),
            Ok(Lexeme::Float(raw)) => Tok::Float(raw),
            Ok(Lexeme::Char(ch)) => Tok::Char(ch),
            Ok(Lexeme::Str(s)) => Tok::Str(s),
            Ok(Lexeme::Punct(punct)) => Tok::Punct(punct),
            // A block comment is skipped, or is an error.
            Ok(Lexeme::BlockComment) => continue,
            Err(problem) => return Err(diagnostic(source, range, problem)),
        };
        tokens.push(Token { tok, span: Span::new(range.start, range.end) });
    }
    tokens.push(Token { tok: Tok::Eof, span: Span::new(source.len(), source.len()) });
    Ok(tokens)
}

fn diagnostic(source: &str, range: std::ops::Range<usize>, problem: Problem) -> Diagnostic {
    let span = Span::new(range.start, range.end);
    match problem {
        Problem::Unknown => {
            let ch = source[range.start..].chars().next().unwrap_or('?');
            let span = Span::new(range.start, range.start + ch.len_utf8());
            Diagnostic::new(span, format!("spock has no `{ch}`"))
        }
        Problem::CommentNeverEnds => Diagnostic::new(span, "this comment never ends"),
        Problem::IntTooBig => Diagnostic::new(span, "this integer doesn't fit in 64 bits"),
        Problem::NumberRunsIntoName => Diagnostic::new(span, "a number can't run into a name"),
        Problem::UnterminatedChar => Diagnostic::new(span, "unterminated character literal"),
        Problem::EmptyChar => Diagnostic::new(span, "empty character literal"),
        Problem::MultiChar => {
            Diagnostic::new(span, "character literal may only contain one Unicode scalar")
        }
        Problem::UnterminatedString => Diagnostic::new(span, "unterminated string literal"),
        Problem::InvalidEscape => Diagnostic::new(span, "invalid escape sequence"),
        Problem::InvalidUnicodeEscape => {
            Diagnostic::new(span, "invalid Unicode scalar escape (expected `\\u{...}`)")
        }
    }
}

impl Tok {
    /// How the token reads in a message: `` `{` ``, `` `all` ``, `the name x`.
    pub fn describe(&self) -> String {
        match self {
            Tok::Ident(name) => format!("`{name}`"),
            Tok::Int(n) => format!("`{n}`"),
            Tok::BitVec(raw) => format!("`{raw}`"),
            Tok::Float(raw) => format!("`{raw}`"),
            Tok::Char(c) => format!("`{c:?}`"),
            Tok::Str(s) => format!("`{s:?}`"),
            Tok::Keyword(k) => format!("`{}`", k.text()),
            Tok::Punct(p) => format!("`{}`", p.text()),
            Tok::Eof => "the end of the file".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(source: &str) -> Vec<Tok> {
        lex(source).unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn longest_punctuation_wins() {
        use Punct::*;
        let got = toks("..= .. ==> == = :: : -> - ++ + <= <");
        let want: Vec<Tok> = [
            DotDotEq, DotDot, Implies, EqEq, Eq, ColonColon, Colon, Arrow, Minus, PlusPlus, Plus,
            Le, Lt,
        ]
        .into_iter()
        .map(Tok::Punct)
        .chain([Tok::Eof])
        .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn comments_nest_and_numbers_have_separators() {
        assert_eq!(
            toks("/* a /* b */ c */ 1_000 // x\nself"),
            vec![Tok::Int(1000), Tok::Keyword(Keyword::SelfValue), Tok::Eof]
        );
    }

    #[test]
    fn words_are_names_keywords_or_an_underscore() {
        assert_eq!(
            toks("_ _x x_1 actions action"),
            vec![
                Tok::Punct(Punct::Underscore),
                Tok::Ident("_x".into()),
                Tok::Ident("x_1".into()),
                Tok::Ident("actions".into()),
                Tok::Keyword(Keyword::Action),
                Tok::Eof
            ]
        );
    }

    #[test]
    fn errors_point_at_the_problem() {
        assert_eq!(lex("x $ y").unwrap_err().span, Span::new(2, 3));
        assert_eq!(lex("x é").unwrap_err().message, "spock has no `é`");
        assert_eq!(lex("x é").unwrap_err().span, Span::new(2, 4));
        let open = lex("x /* open /* */").unwrap_err();
        assert_eq!(
            (open.message.as_str(), open.span),
            ("this comment never ends", Span::new(2, 4))
        );
        assert_eq!(
            lex("99999999999999999999").unwrap_err().message,
            "this integer doesn't fit in 64 bits"
        );
        let into = lex("x 12ab").unwrap_err();
        assert_eq!(
            (into.message.as_str(), into.span),
            ("a number can't run into a name", Span::new(2, 5))
        );
    }
}
