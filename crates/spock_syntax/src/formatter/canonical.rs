//! The one rewrite of the language that formatting makes (RFD0019): a choice that is the whole
//! body of a bound `any`, as in `any x: X { any { a(x), b(x) } }`, is redundant, and becomes
//! `any x: X { a(x), b(x) }`. Both spellings lower to the same step tree, every arm for every
//! binding from the same state, so the rewrite changes no answer.
//!
//! The rewrite removes exactly three tokens per choice, the inner `any`, `{` and `}`, and
//! nothing else: the outer body has no `let` or `require` to move, and the arms keep their
//! text. A choice with a comment beside one of those tokens stays as written, since the
//! comment would come to describe something else. The result must be the original tokens and
//! comments, but for those removed, and must parse, or formatting refuses the file.

use super::{layout::Layout, trivia::Stream};
use crate::{Diagnostic, Span, parse};

/// The source with its redundant choices flattened, or `None` if it has none to flatten.
pub(super) fn flatten_redundant_choices(
    stream: &Stream<'_>,
    layout: &Layout,
) -> Result<Option<String>, Diagnostic> {
    let mut removed: Vec<usize> = layout
        .redundant_choices
        .iter()
        .map(|choice| [choice.any, choice.open, choice.close])
        .filter(|tokens| !tokens.iter().any(|&token| stream.comment_beside(token)))
        .flatten()
        .collect();
    if removed.is_empty() {
        return Ok(None);
    }
    removed.sort_unstable();
    let flat = without_tokens(stream, &removed);
    let refused = || {
        Diagnostic::new(
            Span::default(),
            "flattening a redundant `any` would change other tokens or comments; source left \
             unchanged",
        )
    };
    let after = Stream::new(&flat).map_err(|_| refused())?;
    if !stream.same_source_without(&removed, &after) || parse(&flat).is_err() {
        return Err(refused());
    }
    Ok(Some(flat))
}

/// The source with each of the sorted tokens `removed` replaced by a space, which keeps the
/// tokens around it apart; layout then decides the spacing.
fn without_tokens(stream: &Stream<'_>, removed: &[usize]) -> String {
    let source = stream.source;
    let mut out = String::with_capacity(source.len());
    let mut at = 0;
    for &token in removed {
        let span = stream.tokens[token].span;
        out.push_str(&source[at..span.lo as usize]);
        out.push(' ');
        at = span.hi as usize;
    }
    out.push_str(&source[at..]);
    out
}
