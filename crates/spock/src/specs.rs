//! Recursive source discovery shared by the suite commands (`check`, `prove`) and `fmt`.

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

pub(crate) fn check_default_dir() -> Result<(), String> {
    let root = Path::new(DEFAULT_DIR);
    match fs::metadata(root) {
        Ok(meta) if !meta.is_dir() => Err(format!(
            "`./{DEFAULT_DIR}` exists, but is not a directory\n  \
             hint: pass it explicitly (e.g. `spock {DEFAULT_DIR}`) or place specs in a `./{DEFAULT_DIR}/` directory"
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Err(missing_default_dir_message())
        }
        Err(err) => Err(format!("{}: {err}", root.display())),
        Ok(_) => Ok(()),
    }
}

pub(crate) fn default_files() -> Result<Vec<SpecFile>, String> {
    check_default_dir()?;
    let root = Path::new(DEFAULT_DIR);
    let mut found = Found::default();
    found.directory(root)?;
    Ok(found.files)
}

fn missing_default_dir_message() -> String {
    let mut msg = format!("We looked for specs in ./{DEFAULT_DIR} but could not find any.");
    if Path::new("specs").is_dir() {
        msg.push_str(
            "\n  hint: found ./specs — run `spock check specs/`, or run `spock init` to initialize this project",
        );
    } else {
        msg.push_str(
            "\n  hint: run `spock init` to initialize this project, or pass a path with `spock check <path>`",
        );
    }
    msg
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

/// Walk `root` for `.spock` files while enforcing canonical containment inside `root`.
/// Never follows directory symlinks and rejects any `.spock` symlink (or broken symlink)
/// whose target escapes `root`, preventing exfiltration during cloud artifact collection.
pub(crate) fn walk_dir_contained(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let canonical_root = fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    walk_dir_contained_inner(root, &canonical_root, out)?;
    out.sort();
    Ok(())
}

fn walk_dir_contained_inner(
    dir: &Path,
    canonical_root: &Path,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| format!("{}: {e}", path.display()))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Do not follow directory symlinks: a suite can link outside root or back to a parent.
        if kind.is_dir() {
            if name.starts_with('.')
                || matches!(name.as_ref(), "target" | "node_modules" | "dist" | "venv")
            {
                continue;
            }
            walk_dir_contained_inner(&path, canonical_root, out)?;
        } else if kind.is_symlink() {
            let is_spock = path.extension().and_then(|e| e.to_str()) == Some("spock");
            if !is_spock {
                // Never follow directory or non-`.spock` symlinks.
                continue;
            }
            match fs::canonicalize(&path) {
                Ok(target) => {
                    if !target.starts_with(canonical_root) {
                        return Err(format!(
                            "refusing out-of-root symlink '{}' -> '{}' outside '{}'",
                            path.display(),
                            target.display(),
                            canonical_root.display(),
                        ));
                    }
                    if target.is_file() {
                        out.push(path);
                    }
                }
                Err(err) => {
                    return Err(format!(
                        "refusing broken or unreadable symlink '{}': {err}",
                        path.display()
                    ));
                }
            }
        } else if kind.is_file() && path.extension().and_then(|e| e.to_str()) == Some("spock") {
            let abs = fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if !abs.starts_with(canonical_root) {
                return Err(format!(
                    "refusing out-of-root path '{}' -> '{}' outside '{}'",
                    path.display(),
                    abs.display(),
                    canonical_root.display(),
                ));
            }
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
