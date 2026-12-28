//! Open buffers stand in for the files a `use` would read (RFD0020, RFD0023).
//!
//! The path is the one the checker asks for. A buffer wins over the disk, including a buffer
//! of a file that has not been written yet. Identity still follows the disk when the file
//! exists, so a link is the same file a command-line check would see.

use std::{collections::HashMap, path::Path};

use spock_syntax::{Disk, FileIdentity, FileIdentityError, Files};

/// The unsaved text of open files, keyed by the lexical path the checker reads.
pub struct Overlay<'a> {
    buffers: &'a HashMap<String, String>,
}

impl<'a> Overlay<'a> {
    pub fn new(buffers: &'a HashMap<String, String>) -> Overlay<'a> {
        Overlay { buffers }
    }

    pub fn key(path: &str) -> String {
        FileIdentity::lexical(path).path().to_string_lossy().into_owned()
    }
}

impl Files for Overlay<'_> {
    fn read_optional(&self, path: &str) -> Result<Option<String>, String> {
        self.read(path).map(Some)
    }

    fn read(&self, path: &str) -> Result<String, String> {
        let key = Overlay::key(path);
        if let Some(text) = self.buffers.get(&key).or_else(|| self.buffers.get(path)) {
            return Ok(text.clone());
        }
        Disk.read(path)
    }

    fn identity(&self, path: &str) -> Result<FileIdentity, FileIdentityError> {
        let key = Overlay::key(path);
        if self.buffers.contains_key(&key) || self.buffers.contains_key(path) {
            return FileIdentity::of_possibly_missing(Path::new(path));
        }
        Disk.identity(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spock_syntax::SourceRoot;
    use spock_types::{Entry, author};
    use std::fs;

    #[test]
    fn an_unsaved_buffer_is_what_an_import_reads() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let spec = dir.path().join("spec");
        fs::create_dir_all(spec.join("lib")).unwrap_or_else(|e| panic!("{e}"));
        let lib = spec.join("lib/num.spock");
        let main = spec.join("main.spock");
        fs::write(&lib, "const N: Int = 1;\n").unwrap_or_else(|e| panic!("{e}"));
        let main_text = "\
use lib::num;

struct State { x: Int }
impl State {
    action init() -> State { State { x: num::N } }
    action next(self) -> State { self }
}
model m { init = State::init; next = State::next; }
";
        fs::write(&main, main_text).unwrap_or_else(|e| panic!("{e}"));

        let lib_key = Overlay::key(&lib.to_string_lossy());
        let mut buffers = HashMap::new();
        buffers.insert(lib_key, "const N: Bool = true;\n".to_owned());
        let overlay = Overlay::new(&buffers);
        let path = main.to_string_lossy().into_owned();
        let root = SourceRoot::infer(&path);
        let file = spock_syntax::parse(main_text).unwrap_or_else(|e| panic!("{e}"));
        let authored =
            author(&file, Entry { path: &path, source: main_text, root: &root, files: &overlay });
        let messages: Vec<&str> = authored.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(
            messages.iter().any(|m| m.contains("Bool")),
            "the unsaved import should typecheck, got {messages:?}"
        );
        assert!(authored.views.is_empty(), "a type error does not lower");
    }
}
