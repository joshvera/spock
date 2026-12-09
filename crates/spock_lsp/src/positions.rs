//! UTF-16 positions over a document, including CRLF.
//!
//! The Language Server Protocol counts columns in UTF-16 code units and does not count a
//! line ending as a character on the line. Spock spans are byte offsets into the UTF-8 text
//! the editor sent, line endings included.

/// A zero-based line and UTF-16 column. The column does not count the line ending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Utf16Pos {
    pub line: u32,
    pub character: u32,
}

#[derive(Clone, Debug)]
struct Line {
    start: u32,
    content: u32,
    utf16: u32,
}

/// The lines of one document, built once per version.
#[derive(Clone, Debug)]
pub struct LineIndex {
    lines: Vec<Line>,
}

impl LineIndex {
    pub fn new(source: &str) -> LineIndex {
        let bytes = source.as_bytes();
        let mut lines = Vec::new();
        let mut at = 0usize;
        loop {
            let start = at;
            let mut end = at;
            let mut ending = 0u8;
            while end < bytes.len() {
                match bytes[end] {
                    b'\n' => {
                        ending = 1;
                        break;
                    }
                    b'\r' => {
                        ending =
                            if end + 1 < bytes.len() && bytes[end + 1] == b'\n' { 2 } else { 1 };
                        break;
                    }
                    _ => end += 1,
                }
            }
            let content = &source[start..end];
            lines.push(Line {
                start: start as u32,
                content: (end - start) as u32,
                utf16: utf16_units(content),
            });
            if end >= bytes.len() {
                break;
            }
            at = end + ending as usize;
            if at == bytes.len() {
                // A trailing line ending opens an empty last line, as an editor does.
                lines.push(Line { start: at as u32, content: 0, utf16: 0 });
                break;
            }
        }
        if lines.is_empty() {
            lines.push(Line { start: 0, content: 0, utf16: 0 });
        }
        LineIndex { lines }
    }

    /// The position of byte `offset`. An offset in a line ending is the end of that line.
    /// An offset past the text is the end of the last line.
    pub fn position(&self, source: &str, offset: u32) -> Utf16Pos {
        let offset = floor_char(source, offset.min(source.len() as u32));
        let index = self.line_at(offset);
        let line = &self.lines[index];
        let content_end = line.start + line.content;
        if offset >= content_end {
            return Utf16Pos { line: index as u32, character: line.utf16 };
        }
        let within = &source[line.start as usize..offset as usize];
        Utf16Pos { line: index as u32, character: utf16_units(within) }
    }

    /// The byte offset of `position`, clamped to the line. Always a character boundary.
    pub fn offset(&self, source: &str, position: Utf16Pos) -> u32 {
        let index = (position.line as usize).min(self.lines.len() - 1);
        let line = &self.lines[index];
        let content = &source[line.start as usize..(line.start + line.content) as usize];
        line.start + bytes_for_units(content, position.character)
    }

    fn line_at(&self, offset: u32) -> usize {
        let found = self.lines.partition_point(|line| line.start <= offset);
        found.saturating_sub(1)
    }
}

fn utf16_units(text: &str) -> u32 {
    text.chars().map(|ch| ch.len_utf16() as u32).sum()
}

fn bytes_for_units(text: &str, units: u32) -> u32 {
    let mut seen = 0u32;
    let mut bytes = 0u32;
    for ch in text.chars() {
        let next = seen + ch.len_utf16() as u32;
        if next > units {
            break;
        }
        seen = next;
        bytes += ch.len_utf8() as u32;
        if seen == units {
            break;
        }
    }
    bytes
}

fn floor_char(source: &str, mut offset: u32) -> u32 {
    let mut at = offset as usize;
    if at > source.len() {
        at = source.len();
    }
    while at > 0 && !source.is_char_boundary(at) {
        at -= 1;
    }
    offset = at as u32;
    offset
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(source: &str, offset: u32) -> (u32, u32) {
        let index = LineIndex::new(source);
        let at = index.position(source, offset);
        (at.line, at.character)
    }

    #[test]
    fn columns_are_utf16_and_crlf_is_not_a_character() {
        let source = "café 🙂\r\nx\r\n";
        let emoji = source.find('🙂').unwrap() as u32;
        // 'c''a''f' are one unit each; 'é' is one unit, not two bytes.
        assert_eq!(pos(source, emoji), (0, 5));
        // 🙂 is a surrogate pair: two UTF-16 units, four bytes.
        let after = emoji + '🙂'.len_utf8() as u32;
        assert_eq!(pos(source, after), (0, 7));
        let x = source.find('x').unwrap() as u32;
        assert_eq!(pos(source, x), (1, 0));
        // The CR of the first line ending is the end of line 0, not a column of its own.
        let cr = source.find('\r').unwrap() as u32;
        assert_eq!(pos(source, cr), (0, 7));
        assert_eq!(pos(source, cr + 1), (0, 7));

        let index = LineIndex::new(source);
        assert_eq!(index.offset(source, Utf16Pos { line: 0, character: 5 }), emoji);
        assert_eq!(index.offset(source, Utf16Pos { line: 1, character: 0 }), x);
        // A column past the line clamps to the line's end, before the line ending.
        assert_eq!(index.offset(source, Utf16Pos { line: 0, character: 99 }), cr);
        // A line past the end is the last empty line the trailing ending opened.
        assert_eq!(index.offset(source, Utf16Pos { line: 9, character: 0 }), source.len() as u32);
    }

    #[test]
    fn a_bare_cr_and_an_empty_file_have_positions() {
        assert_eq!(pos("a\rb", 2), (1, 0));
        assert_eq!(pos("", 0), (0, 0));
        let index = LineIndex::new("");
        assert_eq!(index.offset("", Utf16Pos { line: 0, character: 3 }), 0);
    }
}
