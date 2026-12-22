//! Prepare the whole batch before writing, then replace individual regular files atomically.

use crate::{SPEC_ERROR, in_color, specs};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Files or directories to format recursively [default: ./spec]; - reads stdin.
    paths: Vec<PathBuf>,
    /// Do not write; exit 1 if any source needs formatting.
    #[arg(long)]
    check: bool,
}

struct Prepared {
    path: PathBuf,
    original: String,
    formatted: String,
}

#[derive(Debug)]
struct Failure {
    path: PathBuf,
    kind: FailureKind,
}

#[derive(Debug)]
enum FailureKind {
    Io(io::Error),
    Discovery(String),
    Syntax { source: String, diagnostic: Box<spock_syntax::Diagnostic> },
    Unsafe(&'static str),
    Changed,
}

impl Failure {
    fn io(path: &Path, error: io::Error) -> Self {
        Self { path: path.to_path_buf(), kind: FailureKind::Io(error) }
    }

    fn print(self) {
        match self.kind {
            FailureKind::Syntax { source, diagnostic } => {
                eprint!(
                    "{}",
                    spock_report::diagnostics(
                        std::slice::from_ref(diagnostic.as_ref()),
                        &self.path.to_string_lossy(),
                        &source,
                        in_color(&io::stderr())
                    )
                );
            }
            FailureKind::Io(error) => eprintln!("error: {}: {error}", self.path.display()),
            FailureKind::Discovery(message) => {
                eprintln!("error: {}: {message}", self.path.display())
            }
            FailureKind::Unsafe(reason) => eprintln!("error: {}: {reason}", self.path.display()),
            FailureKind::Changed => eprintln!(
                "error: {} changed while formatting; not overwritten",
                self.path.display()
            ),
        }
    }
}

fn formatted(path: &Path, original: String) -> Result<Prepared, Failure> {
    match spock_syntax::format(&original) {
        Ok(formatted) => Ok(Prepared { path: path.to_path_buf(), original, formatted }),
        Err(diagnostic) => Err(Failure {
            path: path.to_path_buf(),
            kind: FailureKind::Syntax { source: original, diagnostic: Box::new(diagnostic) },
        }),
    }
}

fn prepare(paths: &[PathBuf]) -> Result<Vec<Prepared>, Failure> {
    let files =
        if paths.is_empty() { specs::default_files() } else { specs::discover_files(paths) }
            .map_err(|message| Failure {
                path: PathBuf::from("fmt"),
                kind: FailureKind::Discovery(message),
            })?;
    if files.is_empty() {
        return Err(Failure {
            path: PathBuf::from("fmt"),
            kind: FailureKind::Unsafe("no .spock files found"),
        });
    }
    let mut seen = HashSet::new();
    let mut prepared = Vec::new();
    for file in files {
        let path = file.path();
        let identity = fs::canonicalize(path).map_err(|e| Failure::io(path, e))?;
        if !seen.insert(identity) {
            continue;
        }
        let original = fs::read_to_string(path).map_err(|e| Failure::io(path, e))?;
        prepared.push(formatted(path, original)?);
    }
    Ok(prepared)
}

fn writable(file: &Prepared) -> Result<fs::Metadata, Failure> {
    let metadata = fs::symlink_metadata(&file.path).map_err(|e| Failure::io(&file.path, e))?;
    let reason = if metadata.file_type().is_symlink() {
        Some("refusing to write through a file symlink; format the real path explicitly")
    } else if !metadata.is_file() {
        Some("not a regular file")
    } else if metadata.permissions().readonly() {
        Some("file is read-only")
    } else {
        None
    };
    if let Some(reason) = reason {
        return Err(Failure { path: file.path.clone(), kind: FailureKind::Unsafe(reason) });
    }
    Ok(metadata)
}

fn replace(file: &Prepared) -> Result<(), Failure> {
    let metadata = writable(file)?;
    let parent = file.path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut temporary = tempfile::Builder::new()
        .prefix(".spock-fmt-")
        .tempfile_in(parent)
        .map_err(|e| Failure::io(&file.path, e))?;
    temporary
        .as_file()
        .set_permissions(metadata.permissions())
        .map_err(|e| Failure::io(&file.path, e))?;
    temporary.write_all(file.formatted.as_bytes()).map_err(|e| Failure::io(&file.path, e))?;
    temporary.as_file().sync_all().map_err(|e| Failure::io(&file.path, e))?;
    // Detect already-visible edits; this is not an atomic filesystem compare-and-swap.
    // A concurrent writer can still race the following byte check and rename.
    writable(file)?;
    if fs::read(&file.path).map_err(|e| Failure::io(&file.path, e))? != file.original.as_bytes() {
        return Err(Failure { path: file.path.clone(), kind: FailureKind::Changed });
    }
    temporary.persist(&file.path).map_err(|e| Failure::io(&file.path, e.error))?;
    Ok(())
}

fn files(args: &Args) -> Result<ExitCode, Failure> {
    let prepared = prepare(&args.paths)?;
    let changed: Vec<&Prepared> = prepared.iter().filter(|f| f.original != f.formatted).collect();
    if args.check {
        for file in &changed {
            println!("would format {}", file.path.display());
        }
        return Ok(if changed.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE });
    }
    // Parse, render and check write eligibility for every changed file before any effect.
    for file in &changed {
        writable(file)?;
    }
    for file in changed {
        replace(file)?;
        println!("formatted {}", file.path.display());
    }
    Ok(ExitCode::SUCCESS)
}

fn stdin(check: bool) -> Result<ExitCode, Failure> {
    let path = Path::new("stdin");
    let mut source = String::new();
    io::stdin().read_to_string(&mut source).map_err(|e| Failure::io(path, e))?;
    let file = formatted(path, source)?;
    if check {
        if file.original == file.formatted {
            return Ok(ExitCode::SUCCESS);
        }
        eprintln!("stdin needs formatting");
        return Ok(ExitCode::FAILURE);
    }
    io::stdout().write_all(file.formatted.as_bytes()).map_err(|e| Failure::io(path, e))?;
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn run(args: Args) -> ExitCode {
    let dash = args.paths.iter().any(|p| p == Path::new("-"));
    let result = if dash && args.paths.len() != 1 {
        Err(Failure {
            path: PathBuf::from("fmt"),
            kind: FailureKind::Unsafe("stdin (-) cannot be combined with file paths"),
        })
    } else if dash {
        stdin(args.check)
    } else {
        files(&args)
    };
    match result {
        Ok(exit) => exit,
        Err(failure) => {
            failure.print();
            ExitCode::from(SPEC_ERROR)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_visible_after_preparation_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.spock");
        fs::write(&path, "const N:Int=1;").unwrap();
        let mut files = prepare(std::slice::from_ref(&path)).unwrap();
        fs::write(&path, "const N: Int = 2;\n").unwrap();
        let file = files.pop().unwrap();
        assert!(matches!(replace(&file), Err(Failure { kind: FailureKind::Changed, .. })));
        assert_eq!(fs::read_to_string(&path).unwrap(), "const N: Int = 2;\n");
    }
}
