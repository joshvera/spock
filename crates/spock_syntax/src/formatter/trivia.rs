use crate::{
    Diagnostic, Span,
    lexer::{self, Punct, Tok, Token},
};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Token(usize),
    LineComment,
    BlockComment,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Piece {
    pub kind: Kind,
    pub span: Span,
    pub before_newlines: u8,
}

pub(super) struct Stream<'a> {
    pub source: &'a str,
    pub tokens: Vec<Token>,
    pub pieces: Vec<Piece>,
    pub token_pieces: Vec<usize>,
}

#[derive(PartialEq, Eq)]
enum Signature<'a> {
    Token { kind: &'a Tok, text: &'a str },
    Line(Cow<'a, str>),
    Block(Cow<'a, str>),
}

#[derive(PartialEq, Eq)]
struct Edge {
    token: usize,
    adjacent: bool,
}

impl<'a> Stream<'a> {
    pub fn new(source: &'a str) -> Result<Self, Diagnostic> {
        if u32::try_from(source.len()).is_err() {
            return Err(Diagnostic::new(
                Span::default(),
                "source is too large for syntax byte spans",
            ));
        }
        let tokens = lexer::lex(source)?;
        let mut stream =
            Self { source, token_pieces: vec![0; tokens.len()], tokens, pieces: Vec::new() };
        let mut cursor = 0;
        for i in 0..stream.tokens.len() {
            let token = &stream.tokens[i];
            let span = token.span;
            let eof = token.tok == Tok::Eof;
            stream.gap(cursor, span.lo as usize)?;
            stream.token_pieces[i] = stream.pieces.len();
            if !eof {
                stream.push(Kind::Token(i), span.lo as usize, span.hi as usize);
            }
            cursor = span.hi as usize;
        }
        Ok(stream)
    }

    fn push(&mut self, kind: Kind, start: usize, end: usize) {
        let previous = self.pieces.last().map_or(0, |p| p.span.hi as usize);
        let before_newlines =
            self.source[previous..start].bytes().filter(|&b| b == b'\n').take(2).count() as u8;
        self.pieces.push(Piece { kind, span: Span::new(start, end), before_newlines });
    }

    fn gap(&mut self, mut at: usize, end: usize) -> Result<(), Diagnostic> {
        while at < end {
            let rest = &self.source[at..end];
            if rest.starts_with("//") {
                let finish = at + rest.find('\n').unwrap_or(rest.len());
                self.push(Kind::LineComment, at, finish);
                at = finish;
            } else if rest.starts_with("/*") {
                let start = at;
                at += 2;
                let mut depth = 1;
                while at < end && depth > 0 {
                    let rest = &self.source[at..end];
                    if rest.starts_with("/*") {
                        depth += 1;
                        at += 2;
                    } else if rest.starts_with("*/") {
                        depth -= 1;
                        at += 2;
                    } else if let Some(ch) = rest.chars().next() {
                        at += ch.len_utf8();
                    }
                }
                if depth != 0 {
                    return Err(Diagnostic::new(
                        Span::new(start, end),
                        "formatter found incomplete comment trivia",
                    ));
                }
                self.push(Kind::BlockComment, start, at);
            } else if matches!(rest.as_bytes()[0], b' ' | b'\t' | b'\r' | b'\n' | 0x0c) {
                at += 1;
            } else {
                return Err(Diagnostic::new(
                    Span::new(at, end),
                    "formatter found non-trivia between lexer tokens",
                ));
            }
        }
        Ok(())
    }

    pub fn text(&self, piece: Piece) -> &'a str {
        &self.source[piece.span.lo as usize..piece.span.hi as usize]
    }

    pub fn comment(&self, piece: Piece) -> Cow<'a, str> {
        let raw = self.text(piece);
        if raw.contains("\r\n") {
            return Cow::Owned(raw.replace("\r\n", "\n"));
        }
        if piece.kind == Kind::LineComment {
            // EOF line comments also acquire a final LF. Normalize terminal CRs
            // consistently before and after that LF is added.
            return Cow::Borrowed(raw.trim_end_matches('\r'));
        }
        Cow::Borrowed(raw)
    }

    /// The pieces, but for the tokens `removed`, which are sorted.
    fn signature(&self, removed: &[usize]) -> Vec<Signature<'_>> {
        self.pieces
            .iter()
            .filter(
                |piece| !matches!(piece.kind, Kind::Token(i) if removed.binary_search(&i).is_ok()),
            )
            .map(|&piece| match piece.kind {
                Kind::Token(i) => {
                    Signature::Token { kind: &self.tokens[i].tok, text: self.text(piece) }
                }
                Kind::LineComment => Signature::Line(self.comment(piece)),
                Kind::BlockComment => Signature::Block(self.comment(piece)),
            })
            .collect()
    }

    /// The parser-sensitive pairs of tokens, but for the tokens `removed`, numbered as what
    /// remains.
    fn edges(&self, removed: &[usize]) -> Vec<Edge> {
        let kept: Vec<&Token> = self
            .tokens
            .iter()
            .enumerate()
            .filter(|(i, _)| removed.binary_search(i).is_err())
            .map(|(_, token)| token)
            .collect();
        kept.windows(2)
            .enumerate()
            .filter_map(|(i, pair)| {
                sensitive(&pair[0].tok, &pair[1].tok)
                    .then_some(Edge { token: i, adjacent: pair[0].span.hi == pair[1].span.lo })
            })
            .collect()
    }

    pub fn same_source(&self, other: &Stream<'_>) -> bool {
        self.same_source_without(&[], other)
    }

    /// Whether `other` is this source without the sorted tokens `removed`: the same comments and
    /// the same other tokens, in the same order and with the same sensitive adjacency.
    pub fn same_source_without(&self, removed: &[usize], other: &Stream<'_>) -> bool {
        self.signature(removed) == other.signature(&[]) && self.edges(removed) == other.edges(&[])
    }

    /// Whether a comment is right before or right after `token`, with no token between.
    pub fn comment_beside(&self, token: usize) -> bool {
        let piece = self.token_pieces[token];
        let is_comment =
            |i: usize| self.pieces.get(i).is_some_and(|p| !matches!(p.kind, Kind::Token(_)));
        (piece > 0 && is_comment(piece - 1)) || is_comment(piece + 1)
    }

    pub fn token(&self, piece: Piece) -> Option<usize> {
        match piece.kind {
            Kind::Token(i) => Some(i),
            Kind::LineComment | Kind::BlockComment => None,
        }
    }

    /// Whether removing the gap retains the same two lexical tokens. In particular,
    /// empty closure pipes must not become the logical-or token, and / * must not
    /// accidentally become a comment delimiter.
    pub fn can_touch(&self, left: Piece, right: Piece) -> bool {
        let (Some(a), Some(b)) = (self.token(left), self.token(right)) else {
            return false;
        };
        let joined = format!("{}{}", self.text(left), self.text(right));
        let Ok(tokens) = lexer::lex(&joined) else {
            return false;
        };
        tokens.len() == 3
            && tokens[0].tok == self.tokens[a].tok
            && tokens[1].tok == self.tokens[b].tok
            && tokens[0].span.hi as usize == self.text(left).len()
    }
}

pub(super) fn sensitive(left: &Tok, right: &Tok) -> bool {
    matches!(
        (left, right),
        (Tok::Punct(Punct::Lt), Tok::Punct(Punct::Lt))
            | (Tok::Punct(Punct::Gt), Tok::Punct(Punct::Gt))
            | (Tok::Punct(Punct::Minus), Tok::BitVec(_) | Tok::Float(_))
    )
}
