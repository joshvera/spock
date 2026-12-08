use super::{
    layout::{Break, ClosurePipe, Container, Group, Layout},
    trivia::{Kind, Piece, Stream, sensitive},
};
use crate::lexer::{
    Keyword,
    Punct::{
        AndAnd, Colon, ColonColon, Comma, Dot, DotDot, DotDotEq, Gt, Implies, LParen, OrOr, RBrace,
        RBracket, RParen, Semi,
    },
    Tok,
};
use pretty::{Arena, DocAllocator, DocBuilder};

type Doc<'a> = DocBuilder<'a, Arena<'a>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gap {
    Tight,
    Space,
    Soft,
    Line,
    Blank,
}

pub(super) struct Printer<'a> {
    arena: &'a Arena<'a>,
    stream: &'a Stream<'a>,
    layout: &'a Layout,
    before: Vec<Break>,
}

impl<'a> Printer<'a> {
    pub fn new(arena: &'a Arena<'a>, stream: &'a Stream<'a>, layout: &'a Layout) -> Self {
        let mut before = vec![Break::None; stream.pieces.len()];
        for (token, info) in layout.tokens.iter().enumerate() {
            let gap = info.before;
            if gap == Break::None {
                continue;
            }
            let mut piece = stream.token_pieces[token];
            // Keep leading documentation with its declaration. Same-line comments
            // after an earlier token remain trailing comments of that earlier token.
            while piece > 0 {
                let previous = stream.pieces[piece - 1];
                if matches!(previous.kind, Kind::Token(_)) {
                    break;
                }
                if previous.before_newlines == 0
                    && piece > 1
                    && matches!(stream.pieces[piece - 2].kind, Kind::Token(_))
                {
                    break;
                }
                piece -= 1;
            }
            if let Some(current) = before.get_mut(piece) {
                *current = (*current).max(gap);
            }
        }
        Self { arena, stream, layout, before }
    }

    pub fn document(&self) -> Doc<'a> {
        self.sequence(0, self.stream.pieces.len(), 0, Group::Block)
    }

    fn text(&self, piece: Piece, depth: usize) -> Doc<'a> {
        if matches!(piece.kind, Kind::Token(_)) {
            return self.arena.text(self.stream.text(piece));
        }
        let text = self.stream.comment(piece);
        let mut lines = text.split('\n');
        let mut doc = self.arena.text(lines.next().unwrap_or("").to_owned());
        // Verbatim comment continuation lines carry their own indentation. Cancel
        // structural nesting for these lines rather than accumulating indentation
        // each time the file is formatted.
        let rest = self
            .arena
            .intersperse(lines.map(|line| self.arena.text(line.to_owned())), self.arena.hardline());
        if text.contains('\n') {
            doc = doc.append(self.arena.hardline().append(rest).nest(-(depth as isize * 4)));
        }
        doc
    }

    fn sequence(&self, start: usize, end: usize, depth: usize, group: Group) -> Doc<'a> {
        let mut document = self.arena.nil();
        let mut segment = self.arena.nil();
        let mut previous: Option<usize> = None;
        let mut i = start;
        while i < end {
            if let Some(left) = previous {
                let gap = self.gap(left, i, group);
                if gap == Gap::Line || gap == Gap::Blank {
                    let newline = self.arena.hardline();
                    let separator = if gap == Gap::Blank {
                        // An empty line has no structural indentation of its own.
                        newline.clone().append(newline).nest(-(depth as isize * 4))
                    } else {
                        newline
                    };
                    document = document.append(segment.group()).append(separator);
                    segment = self.arena.nil();
                } else {
                    segment = segment.append(match gap {
                        Gap::Tight => self.arena.nil(),
                        Gap::Space => self.arena.space(),
                        Gap::Soft => self.arena.line(),
                        Gap::Line | Gap::Blank => self.arena.nil(),
                    });
                }
            }
            let piece = self.stream.pieces[i];
            if let Kind::Token(token) = piece.kind
                && let Some(Container { close, style }) = self.layout.tokens[token].container
                && self.stream.token_pieces[close] < end
            {
                let close = self.stream.token_pieces[close];
                segment = segment.append(self.group(i, close, depth, style));
                previous = Some(close);
                i = close + 1;
            } else {
                segment = segment.append(self.text(piece, depth));
                previous = Some(i);
                i += 1;
            }
        }
        document.append(segment.group())
    }

    fn group(&self, open: usize, close: usize, depth: usize, kind: Group) -> Doc<'a> {
        let first = self.stream.pieces[open];
        let last = self.stream.pieces[close];
        if close == open + 1 {
            return self.text(first, depth).append(self.text(last, depth));
        }
        let body = self.sequence(open + 1, close, depth + 1, kind);
        let rows = matches!(kind, Group::Block | Group::Rows);
        let left = if rows {
            self.arena.hardline()
        } else if kind == Group::Spaced {
            self.arena.line()
        } else {
            self.arena.line_()
        };
        let previous = self.stream.pieces[close - 1];
        let edge = match (self.stream.token(previous), self.stream.token(last)) {
            (Some(a), Some(b))
                if sensitive(&self.stream.tokens[a].tok, &self.stream.tokens[b].tok) =>
            {
                Some(self.stream.tokens[a].span.hi == self.stream.tokens[b].span.lo)
            }
            _ => None,
        };
        let right = if rows || previous.kind == Kind::LineComment {
            self.arena.hardline()
        } else if edge == Some(true) {
            self.arena.nil()
        } else if edge == Some(false) {
            self.arena.space()
        } else if kind == Group::Spaced {
            self.arena.line()
        } else {
            self.arena.line_()
        };
        self.text(first, depth)
            .append(left.append(body).nest(4))
            .append(right)
            .append(self.text(last, depth))
            .group()
    }

    fn line(&self, right: usize, minimum: Break) -> Gap {
        if self.before[right] == Break::Blank
            || (minimum != Break::None && self.stream.pieces[right].before_newlines >= 2)
        {
            Gap::Blank
        } else {
            Gap::Line
        }
    }

    fn gap(&self, left: usize, right: usize, group: Group) -> Gap {
        let a = self.stream.pieces[left];
        let b = self.stream.pieces[right];
        if self.before[right] != Break::None {
            return self.line(right, self.before[right]);
        }
        if !matches!(b.kind, Kind::Token(_)) {
            return if b.before_newlines > 0 { self.line(right, Break::Line) } else { Gap::Space };
        }
        if !matches!(a.kind, Kind::Token(_)) {
            return if a.kind == Kind::LineComment
                || self.stream.comment(a).contains('\n')
                || b.before_newlines > 0
            {
                self.line(right, Break::Line)
            } else {
                Gap::Space
            };
        }
        let (Some(ai), Some(bi)) = (self.stream.token(a), self.stream.token(b)) else {
            return Gap::Space;
        };
        let x = &self.stream.tokens[ai].tok;
        let y = &self.stream.tokens[bi].tok;
        let raw = if sensitive(x, y) {
            if a.span.hi == b.span.lo { Gap::Tight } else { Gap::Space }
        } else {
            self.token_gap(ai, bi, group)
        };
        if raw == Gap::Tight && !self.stream.can_touch(a, b) { Gap::Space } else { raw }
    }

    fn token_gap(&self, left: usize, right: usize, group: Group) -> Gap {
        let a = &self.stream.tokens[left].tok;
        let b = &self.stream.tokens[right].tok;
        if matches!(b, Tok::Punct(Comma | Semi | Colon | ColonColon | Dot | DotDot | DotDotEq)) {
            return Gap::Tight;
        }
        if matches!(a, Tok::Punct(ColonColon | Dot | DotDot | DotDotEq)) {
            return Gap::Tight;
        }
        if matches!(a, Tok::Punct(Semi)) {
            return Gap::Line;
        }
        if matches!(a, Tok::Punct(Comma)) {
            return if matches!(group, Group::Rows) { Gap::Line } else { Gap::Soft };
        }
        let a_layout = &self.layout.tokens[left];
        let b_layout = &self.layout.tokens[right];
        if b_layout.glue_left
            || a_layout.unary
            || a_layout.closure == Some(ClosurePipe::Open)
            || b_layout.closure == Some(ClosurePipe::Close)
        {
            return Gap::Tight;
        }
        if a_layout.closure == Some(ClosurePipe::Close)
            || b_layout.closure == Some(ClosurePipe::Open)
        {
            return Gap::Space;
        }
        if matches!(b, Tok::Punct(LParen)) {
            return if matches!(
                a,
                Tok::Ident(_)
                    | Tok::Keyword(Keyword::SelfValue)
                    | Tok::Punct(RParen | RBracket | RBrace | Gt)
            ) {
                Gap::Tight
            } else {
                Gap::Space
            };
        }
        if matches!(b, Tok::Punct(AndAnd | OrOr | Implies)) {
            return Gap::Soft;
        }
        Gap::Space
    }
}
