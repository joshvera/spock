//! Spans, and errors that point into the source.

use annotate_snippets::{AnnotationKind, Level, Renderer, Snippet};

/// A byte range of the source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span {
    pub lo: u32,
    pub hi: u32,
}

impl Span {
    pub fn new(lo: usize, hi: usize) -> Span {
        Span { lo: lo as u32, hi: hi as u32 }
    }

    /// From the start of `self` to the end of `other`.
    pub fn to(self, other: Span) -> Span {
        Span { lo: self.lo.min(other.lo), hi: self.hi.max(other.hi) }
    }
}

/// An error, or a warning, at a place in the source, with notes at other places.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub message: String,
    pub span: Span,
    pub notes: Vec<(Span, String)>,
    /// A warning doesn't stop the check; it renders as `warning:` rather than `error:`.
    pub warning: bool,
    /// The path of the file the spans point into, if the error says: a file can use another,
    /// and the error may be in either. Without one, the spans point into the file checked.
    pub file: Option<String>,
}

impl Diagnostic {
    pub fn new(span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic { message: message.into(), span, notes: Vec::new(), warning: false, file: None }
    }

    /// The error, in the file at `path` unless it says another already.
    pub fn in_file(mut self, path: &str) -> Diagnostic {
        if self.file.is_none() {
            self.file = Some(path.to_owned());
        }
        self
    }

    /// The same diagnostic as a warning.
    pub fn warning(mut self) -> Diagnostic {
        self.warning = true;
        self
    }

    pub fn note(mut self, span: Span, note: impl Into<String>) -> Diagnostic {
        self.notes.push((span, note.into()));
        self
    }

    /// The error as rustc prints it, by rustc's renderer, annotate-snippets:
    ///
    /// ```text
    /// error: expected `;`, found `let`
    ///  --> spec.spock:3:5
    ///   |
    /// 3 |     let x = 1
    ///   |     ^^^
    /// ```
    pub fn render(&self, path: &str, source: &str) -> String {
        self.render_by(&Renderer::plain(), path, source)
    }

    /// The error as [`Diagnostic::render`] prints it, in a terminal's colors.
    pub fn render_in_color(&self, path: &str, source: &str) -> String {
        self.render_by(&Renderer::styled(), path, source)
    }

    fn render_by(&self, renderer: &Renderer, path: &str, source: &str) -> String {
        let mut snippet = Snippet::source(source)
            .path(path)
            .annotation(AnnotationKind::Primary.span(range(source, self.span)));
        for (span, note) in &self.notes {
            snippet =
                snippet.annotation(AnnotationKind::Context.span(range(source, *span)).label(note));
        }
        let level = if self.warning { Level::WARNING } else { Level::ERROR };
        let report = [level.primary_title(&self.message).element(snippet)];
        renderer.render(&report) + "\n"
    }
}

/// The bytes of `source` that `span` covers, within it and on character boundaries.
fn range(source: &str, span: Span) -> std::ops::Range<usize> {
    let floor = |mut at: usize| {
        at = at.min(source.len());
        while !source.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let lo = floor(span.lo as usize);
    lo..floor(span.hi as usize).max(lo)
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Diagnostic {}

/// The 1-based line and column of byte `offset`.
pub fn line_col(source: &str, offset: u32) -> (usize, usize) {
    let offset = (offset as usize).min(source.len());
    let before = &source[..offset];
    let line = before.matches('\n').count() + 1;
    let col = before.rfind('\n').map_or(offset, |nl| offset - nl - 1) + 1;
    (line, col)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_like_a_compiler() {
        let source = "struct S {\n    x: Int\n    y: Int\n}\n";
        let lo = source.find("y:").unwrap();
        let d = Diagnostic::new(Span::new(lo, lo + 1), "expected `,` or `}`, found `y`");
        assert_eq!(
            d.render("s.spock", source),
            "error: expected `,` or `}`, found `y`\n --> s.spock:3:5\n  |\n3 |     y: Int\n  |     ^\n"
        );
    }
}
