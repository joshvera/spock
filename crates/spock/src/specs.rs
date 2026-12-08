//! Recursive source discovery shared by the suite commands (`check`, `prove`, `test`) and `fmt`.

use std::{
    fs,
    path::{Path, PathBuf},
};

/// The project-local model suite; explicit paths never use this default.
pub(crate) const DEFAULT_DIR: &str = "spec";

/// A `.spock` file a command selected, once, however many selected paths reach it.
pub(crate) struct SpecFile {
    path: PathBuf,
    /// Named on the command line rather than found by walking a directory: a library-only
    /// explicit file is an error, a discovered one is skipped.
    explicit: bool,
}

impl SpecFile {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn explicit(&self) -> bool {
        self.explicit
    }
}

pub(crate) fn default_files() -> Result<Vec<SpecFile>, String> {
    let mut found = Found::default();
    found.directory(Path::new(DEFAULT_DIR))?;
    Ok(found.files)
}

/// The files under `roots`, in the order given, each directory's files sorted by path. A file
/// reached twice (a file inside a selected directory, or the same file under two spellings)
/// keeps its first place and is explicit if any selection named it.
pub(crate) fn discover_files(roots: &[PathBuf]) -> Result<Vec<SpecFile>, String> {
    let mut found = Found::default();
    for root in roots {
        if !root.exists() {
            if root.extension().and_then(|extension| extension.to_str()) == Some("spock") {
                // A missing named source is a file case, not a reason to abandon other
                // selected models. The suite reports its read error; fmt reports it too.
                found.add(root.clone(), true);
                continue;
            }
            return Err(format!("{}: no such file or directory", root.display()));
        }
        if root.is_file() {
            found.add(root.clone(), true);
        } else if root.is_dir() {
            found.directory(root)?;
        }
    }
    Ok(found.files)
}

/// Files found so far, without duplicates.
#[derive(Default)]
struct Found {
    files: Vec<SpecFile>,
    /// The identity of each file in `files`, at the same index.
    identities: Vec<PathBuf>,
}

impl Found {
    fn directory(&mut self, root: &Path) -> Result<(), String> {
        let mut paths = Vec::new();
        walk_dir(root, &mut paths)?;
        paths.sort();
        for path in paths {
            self.add(path, false);
        }
        Ok(())
    }

    fn add(&mut self, path: PathBuf, explicit: bool) {
        // A broken symlink has no canonical path; it is still one file, named as given.
        let identity = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        match self.identities.iter().position(|seen| *seen == identity) {
            Some(index) => self.files[index].explicit |= explicit,
            None => {
                self.identities.push(identity);
                self.files.push(SpecFile { path, explicit });
            }
        }
    }
}

fn walk_dir(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| format!("{}: {e}", path.display()))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Do not follow directory symlinks: a suite can link back to one of its parents.
        if kind.is_dir() {
            if name.starts_with('.') || matches!(name.as_ref(), "target" | "node_modules" | "dist")
            {
                continue;
            }
            walk_dir(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("spock")
            && (kind.is_file() || (kind.is_symlink() && !path.is_dir()))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// A path as the reports write it: as given, without a leading `./`.
pub(crate) fn display_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    s.strip_prefix("./").unwrap_or(&s).to_owned()
}
