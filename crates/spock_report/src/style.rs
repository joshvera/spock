//! Presentation only: the caller owns terminal/NO_COLOR detection. JSON and library
//! callers keep plain text unless they explicitly request styling.
use std::fmt::Display;

use anstyle::{AnsiColor, Color, Style};

pub(crate) const HEADING: Style = Style::new().bold();
pub(crate) const ACTION: Style = Style::new().bold().fg_color(Some(Color::Ansi(AnsiColor::Cyan)));
pub(crate) const VALUE: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Yellow)));
pub(crate) const MUTED: Style = Style::new().dimmed();
pub(crate) const COUNT: Style = Style::new().bold();
pub(crate) const SUCCESS: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Green)));
pub(crate) const WARNING: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Yellow)));
pub(crate) const ERROR: Style = Style::new().bold().fg_color(Some(Color::Ansi(AnsiColor::Red)));

pub(crate) struct Palette(pub bool);

impl Palette {
    pub fn paint(&self, style: Style, text: impl Display) -> String {
        if self.0 { format!("{style}{text}{style:#}") } else { text.to_string() }
    }

    /// Color semantic pieces, never split a formatted value: a map key or string can
    /// contain an equals sign too. A new value isn't necessarily a failure, so not red.
    pub fn assignment(&self, path: &str, value: impl Display) -> String {
        format!("{path} {} {}", self.paint(MUTED, "="), self.paint(VALUE, value))
    }
}
