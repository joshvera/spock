use super::{
    layout::{Break, ClosurePipe, Container, Group, Layout},
    trivia::{Kind, Piece, Stream, sensitive},
};
use crate::lexer::{
    Keyword,
    Punct::{
        AndAnd, Colon, ColonColon, Comma, Dot, DotDot, DotDotEq, Gt, Hash, Implies, LParen, OrOr,
        Question, RBrace, RBracket, RParen, Semi,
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
        self.sequence(0, self.stream.pieces.len(), 0, Group::Block, None)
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

    fn sequence(
        &self,
        start: usize,
        end: usize,
        depth: usize,
        group: Group,
        opened: Option<usize>,
    ) -> Doc<'a> {
        let mut document = self.arena.nil();
        let mut segment = self.arena.nil();
        let mut previous = None;
        let mut i = start;
        // A row is independently flattenable. Soft collections and if arms must instead
        // share the enclosing group's decision, so they do not pack several items per line.
        let regroup = matches!(group, Group::Block | Group::Rows);
        while i < end {
            if let Some(left) = previous
                && !self.opens_broken_group(i, end, opened)
            {
                let gap = self.gap(left, i, group);
                let piece = self.stream.pieces[i];
                if gap == Gap::Space && piece.kind == Kind::LineComment {
                    // A trailing // ends the line. Emit the separator and comment
                    // verbatim without charging either to the preceding code.
                    let suffix = format!(" {}", self.stream.comment(piece));
                    let text = self.arena.alloc(pretty::Doc::OwnedText(suffix.into_boxed_str()));
                    segment = segment.append(pretty::Doc::RenderLen(0, text));
                    previous = Some(i);
                    i += 1;
                    continue;
                }
                if self.nest_after(i) && gap == Gap::Soft {
                    let rest = self.sequence(i, end, depth + 1, group, None);
                    segment = segment.append(self.arena.line().append(rest).nest(4));
                    return document.append(if regroup { segment.group() } else { segment });
                }
                if gap == Gap::Line || gap == Gap::Blank {
                    document = document
                        .append(if regroup { segment.group() } else { segment })
                        .append(self.separator(gap, depth));
                    segment = self.arena.nil();
                } else {
                    segment = segment.append(match gap {
                        Gap::Tight => self.arena.nil(),
                        Gap::Space => self.arena.space(),
                        Gap::Soft => self.arena.line(),
                        Gap::Line | Gap::Blank => unreachable!("handled forced breaks"),
                    });
                }
            }
            let (doc, last) = self.element(i, end, depth, opened);
            segment = segment.append(doc);
            previous = Some(last);
            i = last + 1;
        }
        document.append(if regroup { segment.group() } else { segment })
    }

    fn separator(&self, gap: Gap, depth: usize) -> Doc<'a> {
        let line = self.arena.hardline();
        if gap == Gap::Blank {
            // An empty line has no structural indentation of its own.
            line.clone().append(line).nest(-(depth as isize * 4))
        } else {
            line
        }
    }

    fn element(
        &self,
        piece: usize,
        end: usize,
        depth: usize,
        opened: Option<usize>,
    ) -> (Doc<'a>, usize) {
        let Kind::Token(token) = self.stream.pieces[piece].kind else {
            return (self.text(self.stream.pieces[piece], depth), piece);
        };
        let info = self.layout.tokens[token];
        if opened != Some(token)
            && let Some(group_end) = info.group_end
            && self.stream.token_pieces[group_end] < end
        {
            let last = self.stream.token_pieces[group_end];
            let inner_depth = depth + usize::from(info.group_break);
            let inner = self.sequence(piece, last + 1, inner_depth, Group::Clause, Some(token));
            let body =
                if info.group_break { self.arena.hardline().append(inner).nest(4) } else { inner };
            return (body.group(), last);
        }
        if let Some(Container { close, style, .. }) = info.container
            && self.stream.token_pieces[close] < end
        {
            let close = self.stream.token_pieces[close];
            return (self.group(piece, close, depth, style), close);
        }
        (self.text(self.stream.pieces[piece], depth), piece)
    }

    fn nest_after(&self, piece: usize) -> bool {
        let Kind::Token(token) = self.stream.pieces[piece].kind else { return false };
        self.layout.tokens[token].nest_after
    }

    fn opens_broken_group(&self, piece: usize, end: usize, opened: Option<usize>) -> bool {
        let Kind::Token(token) = self.stream.pieces[piece].kind else { return false };
        if opened == Some(token) || !self.layout.tokens[token].group_break {
            return false;
        }
        self.layout.tokens[token].group_end.is_some_and(|group_end| {
            self.stream.token_pieces.get(group_end).is_some_and(|p| *p < end)
        })
    }

    fn group(&self, open: usize, close: usize, depth: usize, kind: Group) -> Doc<'a> {
        let first = self.stream.pieces[open];
        let last = self.stream.pieces[close];
        if close == open + 1 {
            return self.text(first, depth).append(self.text(last, depth));
        }
        let body = self.sequence(open + 1, close, depth + 1, kind, None);
        let rows = matches!(kind, Group::Block | Group::Rows);
        let clause = kind == Group::Clause;
        let hug = kind == Group::Tight && self.hugs_struct(open, close);
        let left = if hug {
            self.arena.nil()
        } else if rows {
            self.arena.hardline()
        } else if kind == Group::Spaced || clause {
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
        let right = if hug {
            self.arena.nil()
        } else if rows || previous.kind == Kind::LineComment {
            self.arena.hardline()
        } else if edge == Some(true) {
            self.arena.nil()
        } else if edge == Some(false) {
            self.arena.space()
        } else if kind == Group::Spaced || clause {
            self.arena.line()
        } else {
            self.arena.line_()
        };
        let doc = self
            .text(first, depth)
            .append(if hug { body } else { left.append(body).nest(4) })
            .append(right)
            .append(self.text(last, depth));
        // Clause breaks belong to the enclosing `if`, not to a group of their own.
        if clause { doc } else { doc.group() }
    }

    /// Parentheses around a breaking record stay on the braces: `(Self {\n ... \n}).probe()`.
    fn hugs_struct(&self, open: usize, close: usize) -> bool {
        let Some(token) = self.stream.token(self.stream.pieces[open]) else { return false };
        if self.stream.tokens[token].tok != Tok::Punct(LParen) {
            return false;
        }
        let mut i = open + 1;
        let mut saw_name = false;
        while i < close {
            let piece = self.stream.pieces[i];
            let Kind::Token(token) = piece.kind else {
                i += 1;
                continue;
            };
            if let Some(Container { style, .. }) = self.layout.tokens[token].container
                && matches!(style, Group::Rows | Group::Spaced)
                && saw_name
            {
                return true;
            }
            let tok = &self.stream.tokens[token].tok;
            if matches!(tok, Tok::Ident(_) | Tok::Keyword(Keyword::SelfValue)) {
                saw_name = true;
                i += 1;
                continue;
            }
            return false;
        }
        false
    }

    fn line(&self, right: usize, minimum: Break) -> Gap {
        if self.before[right] == Break::Blank
            || (minimum > Break::Adjacent && self.stream.pieces[right].before_newlines >= 2)
        {
            Gap::Blank
        } else {
            Gap::Line
        }
    }

    fn gap(&self, left: usize, right: usize, group: Group) -> Gap {
        let a = self.stream.pieces[left];
        let b = self.stream.pieces[right];
        if self.before[right] > Break::Soft {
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
        if self.before[right] == Break::Soft {
            return Gap::Soft;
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
        if matches!(b, Tok::Punct(Question)) || matches!(a, Tok::Punct(Hash)) {
            return Gap::Tight;
        }
        if a_layout.space_right {
            return Gap::Space;
        }
        if matches!(b, Tok::Punct(LParen)) {
            return if matches!(
                a,
                Tok::Ident(_)
                    | Tok::Keyword(Keyword::SelfValue | Keyword::Fn)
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
