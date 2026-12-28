//! Zero-dependency human-friendly colored terminal formatting helpers (matching `cloudbuild`'s CLI style).
//!
//! Automatically disables ANSI styling when stdout is not a TTY, `NO_COLOR` is set, or `TERM=dumb`.

use std::io::IsTerminal;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Term {
    color: bool,
}

#[allow(dead_code)]
impl Term {
    pub(crate) fn stdout() -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some();
        let dumb = std::env::var("TERM").ok().as_deref() == Some("dumb");
        Self { color: std::io::stdout().is_terminal() && !no_color && !dumb }
    }

    pub(crate) fn bold(&self, s: &str) -> String {
        if self.color { format!("\x1b[1m{s}\x1b[0m") } else { s.to_owned() }
    }

    pub(crate) fn dim(&self, s: &str) -> String {
        if self.color { format!("\x1b[2m{s}\x1b[0m") } else { s.to_owned() }
    }

    pub(crate) fn green(&self, s: &str) -> String {
        if self.color { format!("\x1b[32m{s}\x1b[0m") } else { s.to_owned() }
    }

    pub(crate) fn yellow(&self, s: &str) -> String {
        if self.color { format!("\x1b[33m{s}\x1b[0m") } else { s.to_owned() }
    }

    pub(crate) fn red(&self, s: &str) -> String {
        if self.color { format!("\x1b[31m{s}\x1b[0m") } else { s.to_owned() }
    }

    pub(crate) fn cyan(&self, s: &str) -> String {
        if self.color { format!("\x1b[36m{s}\x1b[0m") } else { s.to_owned() }
    }

    pub(crate) fn ok_badge(&self, label: &str) -> String {
        if self.color { format!("\x1b[32m●\x1b[0m {label}") } else { format!("● {label}") }
    }

    pub(crate) fn off_badge(&self, label: &str) -> String {
        if self.color { format!("\x1b[2m○ {label}\x1b[0m") } else { format!("○ {label}") }
    }

    pub(crate) fn warn_badge(&self, label: &str) -> String {
        if self.color { format!("\x1b[33m▲\x1b[0m {label}") } else { format!("▲ {label}") }
    }

    pub(crate) fn err_badge(&self, label: &str) -> String {
        if self.color { format!("\x1b[31m✕\x1b[0m {label}") } else { format!("✕ {label}") }
    }

    pub(crate) fn check_line(&self, msg: &str) {
        if self.color {
            println!("\x1b[32m✓\x1b[0m {msg}");
        } else {
            println!("✓ {msg}");
        }
    }

    pub(crate) fn section(&self, title: &str) {
        println!("{}", self.bold(title));
    }

    pub(crate) fn kv(&self, label: &str, value: &str) {
        let padded = format!("{label:<14}");
        println!("  {}  {value}", self.dim(&padded));
    }

    /// Print an ANSI-aware auto-aligned table.
    pub(crate) fn table(&self, headers: &[&str], rows: &[Vec<String>]) {
        let cols = headers.len();
        let mut widths: Vec<usize> = headers.iter().map(|h| visible_width(h)).collect();
        for row in rows {
            for (i, cell) in row.iter().enumerate().take(cols) {
                widths[i] = widths[i].max(visible_width(cell));
            }
        }

        let mut hdr_line = String::new();
        for (i, h) in headers.iter().enumerate() {
            if i > 0 {
                hdr_line.push_str("  ");
            }
            hdr_line.push_str(&self.dim(h));
            if i + 1 < cols {
                let pad = widths[i].saturating_sub(visible_width(h));
                for _ in 0..pad {
                    hdr_line.push(' ');
                }
            }
        }
        println!("{hdr_line}");

        for row in rows {
            let mut line = String::new();
            for (i, cell) in row.iter().enumerate().take(cols) {
                if i > 0 {
                    line.push_str("  ");
                }
                line.push_str(cell);
                if i + 1 < cols {
                    let pad = widths[i].saturating_sub(visible_width(cell));
                    for _ in 0..pad {
                        line.push(' ');
                    }
                }
            }
            println!("{line}");
        }
    }
}

/// Visible character width ignoring ANSI SGR escape sequences.
pub(crate) fn visible_width(s: &str) -> usize {
    let mut count = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            count += 1;
        }
    }
    count
}
