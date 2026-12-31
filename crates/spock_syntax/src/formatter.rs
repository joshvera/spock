//! AST-directed layout over the original lexemes, not an AST-to-source rewrite.
//! Canonicalization covers redundant choices (RFD0019), record receivers and trailing commas.

mod canonical;
mod layout;
mod printer;
mod trivia;

use crate::{
    Diagnostic, Span,
    lexer::{Punct, Tok},
    parser::parse_tokens,
};
use pretty::Arena;
use trivia::Stream;

/// Format one complete source file without resolving imports or checking models.
///
/// Preserves lexemes, comments and parser-sensitive adjacency, apart from redundant choice
/// wrappers, redundant record receiver parentheses and optional trailing collection commas.
/// Invalid syntax is rejected before formatting. Uses LF and a final newline for nonempty sources.
pub fn format(source: &str) -> Result<String, Diagnostic> {
    let stream = Stream::new(source)?;
    let file = parse_tokens(&stream.tokens)?;
    if stream.pieces.is_empty() {
        return Ok(String::new());
    }
    let layout = layout::Layout::new(&file, &stream.tokens)?;
    // Simplification only removes wrappers, so it converges before layout.
    if let Some(flat) = canonical::simplify(&stream, &layout)? {
        return format(&flat);
    }
    let arena = Arena::new();
    let printer = printer::Printer::new(&arena, &stream, &layout);
    let mut result = String::with_capacity(source.len() + 1);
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
    // Identical bytes already passed both lexing and parsing above. Still
    // inspect multiline collections, which can require a trailing comma.
    let changed;
    let rendered = if result == source {
        &stream
    } else {
        changed = Stream::new(&result).map_err(|_| refused())?;
        if !stream.same_source(&changed) || parse_tokens(&changed.tokens).is_err() {
            return Err(refused());
        }
        &changed
    };
    let Some(punctuated) = trailing_commas(rendered, &layout) else {
        return Ok(result);
    };
    let after = Stream::new(&punctuated).map_err(|_| refused())?;
    if !same_with_trailing_commas(rendered, &after) || parse_tokens(&after.tokens).is_err() {
        return Err(refused());
    }
    // Measure the commas too. They can push a nested collection past the width limit.
    // Each round only adds a missing trailing comma to an existing collection.
    format(&punctuated)
}

fn trailing_commas(stream: &Stream<'_>, layout: &layout::Layout) -> Option<String> {
    let mut inserts = Vec::new();
    for info in &layout.tokens {
        let Some(container) = info.container else { continue };
        if !container.trailing_comma || container.close == 0 {
            continue;
        }
        let last = &stream.tokens[container.close - 1];
        let close = &stream.tokens[container.close];
        if last.tok == Tok::Punct(Punct::Comma) {
            continue;
        }
        if stream.source[last.span.hi as usize..close.span.lo as usize].contains('\n') {
            inserts.push(last.span.hi as usize);
        }
    }
    if inserts.is_empty() {
        return None;
    }
    inserts.sort_unstable();
    inserts.dedup();
    let mut out = String::with_capacity(stream.source.len() + inserts.len());
    let mut at = 0;
    for end in inserts {
        out.push_str(&stream.source[at..end]);
        out.push(',');
        at = end;
    }
    out.push_str(&stream.source[at..]);
    Some(out)
}

/// Compare every original lexeme, comment and sensitive edge, ignoring only added trailing
/// commas. The caller also reparses, so a comma cannot turn a block or comprehension into a list.
fn same_with_trailing_commas(before: &Stream<'_>, after: &Stream<'_>) -> bool {
    let mut added = Vec::new();
    let mut original = 0;
    for (i, token) in after.tokens.iter().enumerate() {
        if before.tokens.get(original).is_some_and(|old| old.tok == token.tok) {
            original += 1;
            continue;
        }
        if token.tok != Tok::Punct(Punct::Comma)
            || !after.tokens.get(i + 1).is_some_and(|next| {
                matches!(next.tok, Tok::Punct(Punct::RBrace | Punct::RBracket | Punct::RParen))
            })
        {
            return false;
        }
        added.push(i);
    }
    original == before.tokens.len() && after.same_source_without(&added, before)
}
