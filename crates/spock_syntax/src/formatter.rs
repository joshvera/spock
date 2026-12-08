//! AST-directed layout over the original lexemes, never an AST-to-source rewrite, after one
//! verified canonicalization: flattening a redundant choice in a bound `any` (RFD0019).

mod canonical;
mod layout;
mod printer;
mod trivia;

use crate::{Diagnostic, Span, parse};
use pretty::Arena;
use trivia::Stream;

/// Format one complete source file without resolving imports or checking models.
///
/// Preserves token spelling, comments and parser-sensitive adjacency, but for the tokens of
/// a redundant choice, `any x: X { any { a, b } }` written `any x: X { a, b }`. Invalid syntax
/// is rejected before formatting. The result has LF endings and a final newline when
/// nonempty; formatting an empty or whitespace-only file returns an empty string.
pub fn format(source: &str) -> Result<String, Diagnostic> {
    let stream = Stream::new(source)?;
    let file = parse(source)?;
    if stream.pieces.is_empty() {
        return Ok(String::new());
    }
    let layout = layout::Layout::new(&file, &stream.tokens)?;
    // Each round removes tokens and adds no choice to flatten, so the second round lays out.
    if let Some(flat) = canonical::flatten_redundant_choices(&stream, &layout)? {
        return format(&flat);
    }
    let arena = Arena::new();
    let printer = printer::Printer::new(&arena, &stream, &layout);
    let mut result = String::new();
    printer
        .document()
        .render_fmt(100, &mut result)
        .map_err(|_| Diagnostic::new(Span::default(), "formatter could not render source"))?;
    result.push('\n');
    let refused = || {
        Diagnostic::new(
            Span::default(),
            "formatting would change tokens, comments or parser-sensitive adjacency; source left unchanged",
        )
    };
    let after = Stream::new(&result).map_err(|_| refused())?;
    if !stream.same_source(&after) || parse(&result).is_err() {
        return Err(refused());
    }
    Ok(result)
}
