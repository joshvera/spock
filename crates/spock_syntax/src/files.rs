//! Reading `.spock` files referenced by `use` and when rendering diagnostics, and finding them
//! under one source root (RFD0020).

use std::{
    error::Error,
    ffi::OsStr,
    fmt, io,
    path::{Component, Path, PathBuf},
};

use crate::ast::ModulePath;

/// Reads `.spock` files by path: used by `spock_types` for `use` items and by `spock_report`
/// when rendering diagnostics or runtime spans in used files.
pub trait Files {
    fn read(&self, path: &str) -> Result<String, String>;

    /// Probe a module with an embedded fallback after resolving its identity.
    /// In-memory readers can identify every path, even when the source is absent.
    /// Readers whose identity already establishes existence propagate read errors.
    fn read_optional(&self, path: &str) -> Result<Option<String>, String> {
        Ok(self.read(path).ok())
    }

    /// What makes the file at `path` one file among others: two paths with one identity are
    /// read once, and a `use` that reaches the identity of a file it is already in closes a
    /// cycle. The default is lexical, for logical in-memory readers without aliases, and
    /// never touches the disk. Readers with aliases or links must override it so aliases
    /// share an identity and root containment is checked against resolved targets. [`Disk`]
    /// answers the canonical path, with every link resolved.
    fn identity(&self, path: &str) -> Result<FileIdentity, FileIdentityError> {
        Ok(FileIdentity::lexical(path))
    }
}

/// Reads `.spock` files from the local filesystem on native targets; on `wasm32`, reports
/// that the wasm build checks only the file it is given.
#[derive(Clone, Copy, Debug, Default)]
pub struct Disk;

#[cfg(target_arch = "wasm32")]
const NO_DISK: &str = "the wasm build checks only the file it is given";

impl Files for Disk {
    fn read_optional(&self, path: &str) -> Result<Option<String>, String> {
        self.read(path).map(Some)
    }

    fn read(&self, path: &str) -> Result<String, String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::fs::read_to_string(path).map_err(|e| e.to_string())
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = path;
            Err(NO_DISK.into())
        }
    }

    fn identity(&self, path: &str) -> Result<FileIdentity, FileIdentityError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::fs::canonicalize(path).map(FileIdentity).map_err(|source| {
                FileIdentityError::Canonicalize { path: PathBuf::from(path), source }
            })
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = path;
            Err(FileIdentityError::DiskUnavailable)
        }
    }
}

/// Why a reader couldn't resolve a file's identity. The importer supplies the path in a
/// diagnostic; the error preserves the underlying cause for callers that need to inspect it.
#[derive(Debug)]
pub enum FileIdentityError {
    /// Resolving filesystem links failed, for example because the file doesn't exist.
    Canonicalize { path: PathBuf, source: io::Error },
    /// The target has no filesystem reader.
    DiskUnavailable,
}

impl fmt::Display for FileIdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Canonicalize { source, .. } => source.fmt(f),
            Self::DiskUnavailable => f.write_str("the wasm build checks only the file it is given"),
        }
    }
}

impl Error for FileIdentityError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Canonicalize { source, .. } => Some(source),
            Self::DiskUnavailable => None,
        }
    }
}

/// Why a source root couldn't be inferred at the invocation boundary.
#[derive(Debug)]
pub enum SourceRootError {
    /// A relative entry needs the invocation's current directory, which couldn't be read.
    CurrentDirectory { source: io::Error },
}

impl fmt::Display for SourceRootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CurrentDirectory { source } => {
                write!(f, "can't read the current directory: {source}")
            }
        }
    }
}

impl Error for SourceRootError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::CurrentDirectory { source } => Some(source),
        }
    }
}

/// A file's identity, as [`Files::identity`] answers it: a canonical path on disk, or a
/// lexically normal path for a reader without links.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileIdentity(PathBuf);

impl FileIdentity {
    /// The identity of `path` for a reader without links: `path` with `.` dropped and each `..`
    /// taking away the name before it.
    pub fn lexical(path: &str) -> FileIdentity {
        FileIdentity(lexically_normal(Path::new(path)))
    }

    /// Whether the file is `dir` or lies under it.
    pub fn is_within(&self, dir: &FileIdentity) -> bool {
        self.0.starts_with(&dir.0)
    }

    /// The path this identity names.
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The identity of `path` when the file may not exist yet.
    ///
    /// An existing file is its canonical path, as [`Disk`] answers. A missing file takes the
    /// canonical path of the longest existing ancestor, with the missing suffix joined
    /// lexically, so an unsaved buffer still lies under the root a check would use once the
    /// file is written. No ancestor existing is the same error canonicalizing the path is.
    pub fn of_possibly_missing(path: &Path) -> Result<FileIdentity, FileIdentityError> {
        let text = path.to_string_lossy();
        if let Ok(identity) = Disk.identity(&text) {
            return Ok(identity);
        }
        let mut suffix = Vec::new();
        let mut cursor = path;
        while let Some(parent) = cursor.parent() {
            if parent.as_os_str().is_empty() || parent == cursor {
                break;
            }
            if let Some(name) = cursor.file_name() {
                suffix.push(name.to_owned());
            }
            if parent.exists() {
                let canon = std::fs::canonicalize(parent).map_err(|source| {
                    FileIdentityError::Canonicalize { path: parent.to_path_buf(), source }
                })?;
                let mut full = canon;
                for name in suffix.iter().rev() {
                    full.push(name);
                }
                return Ok(FileIdentity(full));
            }
            cursor = parent;
        }
        Err(FileIdentityError::Canonicalize {
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::NotFound,
                "no existing ancestor to anchor a missing file",
            ),
        })
    }
}

/// The directory a root is inferred to be when an entry lies in it, or under it.
const SPEC_DIR: &str = "spec";

/// The directory every `use` of one source graph names its module from (RFD0020): `use lib::a;`
/// reads `lib/a.spock` under it, whichever file the `use` is in. A check fixes it once, from its
/// entry file or an explicit `--root`, and never recomputes it for a used file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRoot {
    /// Lexically normal; empty for the directory the reader reads relative paths from.
    dir: PathBuf,
}

impl SourceRoot {
    /// The root `dir` names, as an explicit `--root DIR` gives it. A relative `dir` is read as
    /// the reader reads relative paths: on disk, from the directory the command runs in.
    pub fn new(dir: impl AsRef<Path>) -> SourceRoot {
        SourceRoot { dir: lexically_normal(dir.as_ref()) }
    }

    /// The default root of a source graph whose entry is `entry`, read from its path alone:
    /// the entry's nearest ancestor directory named `spec`, its own directory included, or
    /// else the entry's directory. `spec/lib/a.spock`'s root is `spec`; `specs/b.spock`'s is
    /// `specs`. A relative path lacks the ancestors above it: [`SourceRoot::infer_on_disk`]
    /// sees them.
    pub fn infer(entry: impl AsRef<Path>) -> SourceRoot {
        let entry = lexically_normal(entry.as_ref());
        let dir = entry.parent().unwrap_or(Path::new(""));
        let root = dir.ancestors().find(|a| a.file_name() == Some(OsStr::new(SPEC_DIR)));
        SourceRoot { dir: root.unwrap_or(dir).to_path_buf() }
    }

    /// As [`SourceRoot::infer`], for an entry on disk named as the command line names it. A
    /// relative `entry` is read from the current directory, once, so that `spec/lib/a.spock`
    /// and, from `spec/`, `lib/a.spock` find the same root; the root is then written relative
    /// to the current directory when it is that directory or under it, and absolute otherwise.
    /// `..` in `entry` is read lexically, as a shell's `cd` reads it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn infer_on_disk(entry: impl AsRef<Path>) -> Result<SourceRoot, SourceRootError> {
        let entry = entry.as_ref();
        if entry.is_absolute() {
            return Ok(SourceRoot::infer(entry));
        }
        let cwd = std::env::current_dir()
            .map_err(|source| SourceRootError::CurrentDirectory { source })?;
        let cwd = lexically_normal(&cwd);
        let root = SourceRoot::infer(cwd.join(entry)).dir;
        let dir = match root.strip_prefix(&cwd) {
            Ok(relative) => relative.to_path_buf(),
            Err(_) => root,
        };
        Ok(SourceRoot { dir })
    }

    /// The root's directory, empty for the reader's current directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The path a reader reads the root's own identity from.
    pub fn dir_path(&self) -> String {
        if self.dir.as_os_str().is_empty() {
            ".".to_owned()
        } else {
            self.dir.to_string_lossy().into_owned()
        }
    }

    /// The file `module` names: `<root>/lib/a.spock` for `lib/a`.
    pub fn module_file(&self, module: &ModulePath) -> String {
        let mut path = self.dir.clone();
        path.extend(module.dirs.iter().map(|d| d.text.as_str()));
        path.push(format!("{}.spock", module.file.text));
        path.to_string_lossy().into_owned()
    }

    /// The module path `file` has under this root, as `use` would write it (`lib::a`), if it
    /// lies under the root lexically. Diagnostics name the entry so in a cycle.
    pub fn module_of(&self, file: &str) -> Option<String> {
        let file = lexically_normal(Path::new(file));
        let under = file.strip_prefix(&self.dir).ok()?;
        let stem = under.with_extension("");
        let names: Option<Vec<&str>> = stem.components().map(normal_name).collect();
        names.filter(|names| !names.is_empty()).map(|names| names.join("::"))
    }
}

fn normal_name(component: Component<'_>) -> Option<&str> {
    match component {
        Component::Normal(name) => name.to_str(),
        _ => None,
    }
}

/// `path` with `.` dropped and each `..` taking away the name before it. A `..` with no name
/// before it stays, and a `..` right after the filesystem root is dropped, as the root's parent
/// is itself.
fn lexically_normal(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match normal.components().next_back() {
                Some(Component::Normal(_)) => {
                    normal.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::ParentDir | Component::CurDir) | None => normal.push(".."),
            },
            other => normal.push(other.as_os_str()),
        }
    }
    normal
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(entry: &str) -> String {
        SourceRoot::infer(entry).dir().to_string_lossy().into_owned()
    }

    #[test]
    fn identity_and_root_errors_preserve_their_io_causes_and_messages() {
        let cause = io::Error::new(io::ErrorKind::NotFound, "missing source");
        let identity = FileIdentityError::Canonicalize {
            path: PathBuf::from("spec/missing.spock"),
            source: cause,
        };
        assert_eq!(identity.to_string(), "missing source");
        assert_eq!(identity.source().map(ToString::to_string).as_deref(), Some("missing source"));
        let FileIdentityError::Canonicalize { path, source } = identity else {
            panic!("a filesystem error")
        };
        assert_eq!(path, Path::new("spec/missing.spock"));
        assert_eq!(source.kind(), io::ErrorKind::NotFound);

        let unavailable = FileIdentityError::DiskUnavailable;
        assert_eq!(unavailable.to_string(), "the wasm build checks only the file it is given");
        assert!(unavailable.source().is_none());

        let root = SourceRootError::CurrentDirectory {
            source: io::Error::new(io::ErrorKind::NotFound, "directory removed"),
        };
        assert_eq!(root.to_string(), "can't read the current directory: directory removed");
        assert_eq!(root.source().map(ToString::to_string).as_deref(), Some("directory removed"));
        let SourceRootError::CurrentDirectory { source } = root;
        assert_eq!(source.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn the_root_is_the_nearest_spec_ancestor_or_the_entry_s_directory() {
        assert_eq!(root("project/spec/lib/a.spock"), "project/spec");
        assert_eq!(root("project/spec/b.spock"), "project/spec");
        assert_eq!(root("/abs/spec/x/spec/lib/a.spock"), "/abs/spec/x/spec");
        assert_eq!(root("specs/voting.spock"), "specs");
        assert_eq!(root("examples/bank/main.spock"), "examples/bank");
        assert_eq!(root("a.spock"), "");
        assert_eq!(root("./spec/./lib/../a.spock"), "spec");
        assert_eq!(root("../spec/a.spock"), "../spec");
        // A directory named `spec` that `..` leaves is no ancestor.
        assert_eq!(root("spec/../lib/a.spock"), "lib");
    }

    #[test]
    fn a_module_file_is_under_the_root_whichever_file_uses_it() {
        let module =
            crate::parse("use lib::a;").ok().and_then(|file| match file.items.into_iter().next() {
                Some(crate::ast::Item::Use(u)) => Some(u.module),
                _ => None,
            });
        let Some(module) = module else { panic!("`use lib::a;` parses") };
        assert_eq!(SourceRoot::new("spec/").module_file(&module), "spec/lib/a.spock");
        assert_eq!(SourceRoot::new("./").module_file(&module), "lib/a.spock");
        assert_eq!(
            SourceRoot::new("spec").module_of("spec/lib/a.spock").as_deref(),
            Some("lib::a")
        );
        assert_eq!(SourceRoot::new("spec").module_of("other/a.spock"), None);
    }

    #[test]
    fn a_lexical_identity_resolves_dots() {
        assert_eq!(
            FileIdentity::lexical("mem/./x/../a.spock"),
            FileIdentity::lexical("mem/a.spock")
        );
        assert!(
            FileIdentity::lexical("spec/lib/a.spock").is_within(&FileIdentity::lexical("spec"))
        );
        assert!(FileIdentity::lexical("lib/a.spock").is_within(&FileIdentity::lexical(".")));
        assert!(!FileIdentity::lexical("other/a.spock").is_within(&FileIdentity::lexical("spec")));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_missing_file_stays_under_its_parent_s_canonical_directory() {
        let parent = std::env::temp_dir();
        let missing = parent.join("spock-missing-buffer.spock");
        let identity =
            FileIdentity::of_possibly_missing(&missing).unwrap_or_else(|e| panic!("{e}"));
        let parent_id = Disk.identity(&parent.to_string_lossy()).unwrap_or_else(|e| panic!("{e}"));
        assert!(identity.is_within(&parent_id), "{identity:?} not under {parent_id:?}");
        assert!(identity.path().ends_with("spock-missing-buffer.spock"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_absolute_entry_needs_no_current_directory() {
        let root = SourceRoot::infer_on_disk("/x/project/spec/lib/a.spock")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(root.dir(), Path::new("/x/project/spec"));
    }
}
