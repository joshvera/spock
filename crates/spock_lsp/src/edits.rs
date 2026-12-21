//! Incremental document edits. Each change is applied to the text the previous change
//! produced, which is how one `didChange` notification describes a sequence of edits.

use crate::positions::{LineIndex, Utf16Pos};

/// Why an edit was not applied. The document is left as it was before that edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditError {
    /// The range ends before it starts, or does not land on a character boundary.
    Range,
}

/// Apply every edit, or none of them.
///
/// A later edit is read against the text the earlier edits in this batch produced.
/// On [`EditError`] the caller still holds its original string: this function does not
/// write through a mutable buffer.
pub fn apply_all<'a>(
    source: &str,
    edits: impl IntoIterator<Item = (Option<Utf16Pos>, Option<Utf16Pos>, &'a str)>,
) -> Result<String, EditError> {
    let mut next = source.to_owned();
    for (start, end, text) in edits {
        next = apply(&next, start, end, text)?;
    }
    Ok(next)
}

/// Replace `start..end` with `text`. `None` replaces the whole document.
pub fn apply(
    source: &str,
    start: Option<Utf16Pos>,
    end: Option<Utf16Pos>,
    text: &str,
) -> Result<String, EditError> {
    let (Some(start), Some(end)) = (start, end) else {
        return Ok(text.to_owned());
    };
    let index = LineIndex::new(source);
    let lo = index.offset(source, start) as usize;
    let hi = index.offset(source, end) as usize;
    if hi < lo || !source.is_char_boundary(lo) || !source.is_char_boundary(hi) {
        return Err(EditError::Range);
    }
    let mut out = String::with_capacity(source.len() - (hi - lo) + text.len());
    out.push_str(&source[..lo]);
    out.push_str(text);
    out.push_str(&source[hi..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_insert_and_a_replacement_honor_utf16_and_crlf() {
        let source = "let n = 1;\r\n";
        let inserted = apply(
            source,
            Some(Utf16Pos { line: 0, character: 4 }),
            Some(Utf16Pos { line: 0, character: 4 }),
            "/* 🙂 */ ",
        )
        .unwrap_or_else(|_| panic!("insert"));
        assert_eq!(inserted, "let /* 🙂 */ n = 1;\r\n");

        let replaced = apply(
            &inserted,
            Some(Utf16Pos { line: 0, character: 13 }),
            Some(Utf16Pos { line: 0, character: 14 }),
            "2",
        )
        .unwrap_or_else(|_| panic!("replace"));
        // "let /* 🙂 */ " is 13 UTF-16 units: 🙂 counts as two.
        assert_eq!(replaced, "let /* 🙂 */ 2 = 1;\r\n");
    }

    #[test]
    fn a_full_replacement_drops_the_previous_text() {
        let next = apply("old", None, None, "new").unwrap_or_else(|_| panic!("full"));
        assert_eq!(next, "new");
    }

    #[test]
    fn a_failed_later_edit_does_not_keep_the_earlier_ones() {
        let source = "const N: Int = 1;\n";
        let err = apply_all(
            source,
            [
                (
                    Some(Utf16Pos { line: 0, character: 15 }),
                    Some(Utf16Pos { line: 0, character: 16 }),
                    "2",
                ),
                (
                    Some(Utf16Pos { line: 0, character: 5 }),
                    Some(Utf16Pos { line: 0, character: 0 }),
                    "nope",
                ),
            ],
        );
        assert_eq!(err, Err(EditError::Range));
        // The caller still has `source`. Applying the first edit alone would have written `2`.
        assert_eq!(&source[15..16], "1");
    }

    #[test]
    fn a_reversed_range_is_rejected() {
        let err = apply(
            "ab",
            Some(Utf16Pos { line: 0, character: 2 }),
            Some(Utf16Pos { line: 0, character: 0 }),
            "z",
        );
        assert_eq!(err, Err(EditError::Range));
    }
}
