//! The language server for editing `.spock` files (RFD0023).
//!
//! [`serve_stdio`] speaks the Language Server Protocol on standard input and output. It
//! asks `spock_syntax` and `spock_types` what a buffer means. It does not model-check, prove,
//! or keep a second typechecker. Standard output is the protocol and nothing else.

mod analysis;
mod edits;
mod error;
mod explain;
mod facts;
mod file_uri;
mod overlay;
mod positions;
mod server;

pub use error::Error;
pub use file_uri::file_uri;

/// Serve one client on standard input and output.
///
/// Returns the process exit code: 0 after a `shutdown` request followed by `exit`, and 1
/// when `exit` arrives without `shutdown`. A client that closes the connection without
/// `exit` is not a crash.
pub fn serve_stdio() -> std::process::ExitCode {
    match server::run() {
        Ok(code) => code,
        Err(error) => {
            // Fixed text: a protocol failure's body can contain the client's source.
            let _ = writeln_stderr(&error.to_string());
            std::process::ExitCode::from(1)
        }
    }
}

fn writeln_stderr(text: &str) -> Result<(), std::io::Error> {
    use std::io::Write;
    let mut err = std::io::stderr().lock();
    writeln!(err, "spock lsp: {text}")
}

/// Exercise all single-buffer LSP analysis entry points (`diagnostics`, `symbols`, `inlays`,
/// `format`, `hover_at`, `definitions_at`) without starting stdio transport. Used by `spock x fuzz`.
pub fn smoke_check(path: &str, source: &str) {
    let buffers = std::collections::HashMap::new();
    let checked = analysis::Checked::new(path, source, &buffers);
    let _ = checked.diagnostics();
    let _ = checked.symbols();
    let _ = checked.inlays();
    let _ = checked.format();
    let len = source.len() as u32;
    let step = (len / 12).max(1);
    let mut off = 0u32;
    while off < len {
        let _ = checked.hover_at(off);
        let _ = checked.definitions_at(off);
        off = off.saturating_add(step);
    }
}
