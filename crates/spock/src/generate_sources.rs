//! Invocation-local source capture: IR, snippets and identity share the exact bytes.
use spock_ir::Program;
use spock_syntax::{Disk, FileIdentity, FileIdentityError, Files, SourceRoot};
use std::{cell::RefCell, collections::BTreeMap};

#[derive(Default)]
struct Snapshot(RefCell<BTreeMap<String, String>>);

impl Files for Snapshot {
    fn read(&self, path: &str) -> Result<String, String> {
        if let Some(source) = self.0.borrow().get(path) {
            return Ok(source.clone());
        }
        let source = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        self.0.borrow_mut().insert(path.to_owned(), source.clone());
        Ok(source)
    }

    fn identity(&self, path: &str) -> Result<FileIdentity, FileIdentityError> {
        Disk.identity(path)
    }
}

pub(super) fn load_snapshot(
    path: &str,
    root: &SourceRoot,
    model: Option<&str>,
) -> Result<(Program, BTreeMap<String, String>), String> {
    let snapshot = Snapshot::default();
    let source = snapshot.read(path)?;
    let entry = spock_types::Entry { path, source: &source, root, files: &snapshot };
    let loaded = spock_types::load_entry(entry, model, spock_types::Constants::Bound)
        .map_err(|errors| spock_report::diagnostics(&errors, path, &source, false))?;
    Ok((loaded.program, snapshot.0.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_capture_never_rereads_a_changed_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.spock");
        let path = path.to_str().unwrap();
        std::fs::write(path, "before").unwrap();
        let snapshot = Snapshot::default();
        assert_eq!(snapshot.read(path).unwrap(), "before");
        std::fs::write(path, "after").unwrap();
        assert_eq!(snapshot.read(path).unwrap(), "before");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "after");
    }
}
