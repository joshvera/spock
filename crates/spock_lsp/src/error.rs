//! Failures of the language server process. Messages name the failure, never a source
//! file's text, a trace or a credential.

use std::fmt;

#[derive(Debug)]
pub enum Error {
    /// The client closed the connection, or a frame could not be read or written.
    Connection,
    /// A response could not be encoded. The protocol loop stops rather than writing a
    /// partial frame.
    Encode,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Connection => f.write_str("the language server connection failed"),
            Error::Encode => f.write_str("a protocol message could not be encoded"),
        }
    }
}

impl std::error::Error for Error {}
