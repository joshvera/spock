//! Generated source text, built with `write!` and `writeln!`.
//!
//! A `String` sink has no I/O failures. The numbers, names and generated text written
//! here have infallible `Display` implementations, so callers need no error path.
//! An unexpected `Display` error is a programmer bug: fail at this boundary rather
//! than emit incomplete source.

use std::fmt;
use std::ops::{Deref, DerefMut};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Source(String);

impl Source {
    /// What `write!(source, ..)` and `writeln!(source, ..)` call.
    pub(crate) fn write_fmt(&mut self, args: fmt::Arguments<'_>) {
        fmt::Write::write_fmt(&mut self.0, args)
            .expect("a Display impl failed while generating source");
    }

    pub(crate) fn into_string(self) -> String {
        self.0
    }
}

impl Deref for Source {
    type Target = String;
    fn deref(&self) -> &String {
        &self.0
    }
}

impl DerefMut for Source {
    fn deref_mut(&mut self) -> &mut String {
        &mut self.0
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<Source> for String {
    fn from(source: Source) -> String {
        source.0
    }
}

impl From<String> for Source {
    fn from(text: String) -> Source {
        Source(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_and_appending_preserve_exact_bytes() {
        let mut source = Source::from(String::from("header\n"));
        let label = String::from("λ");
        write!(source, "{:04x} {label} {{}}", 255u32);
        writeln!(source, " {}", u64::MAX);
        source.push_str("tail");
        assert_eq!(source.into_string(), "header\n00ff λ {} 18446744073709551615\ntail");
    }

    #[test]
    #[should_panic(expected = "a Display impl failed while generating source")]
    fn a_broken_display_is_not_silently_ignored() {
        struct Broken;
        impl fmt::Display for Broken {
            fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
                Err(fmt::Error)
            }
        }
        write!(Source::default(), "{Broken}");
    }
}
