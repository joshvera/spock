//! Authoring checks (RFD0023): the compiler's syntax, import and type diagnostics, without
//! selecting one model and without checking a state space.
//!
//! A library is a normal file. Several models are each lowered with abstract constants and
//! types left unbound, the way `spock prove` reads them. Nothing here model-checks or proves.

use std::collections::HashSet;

use spock_syntax::{Diagnostic, ast};

use crate::{Entry, lower};

/// One model that lowered, or the file's declarations when it has no model.
#[derive(Clone, Debug)]
pub struct View {
    /// The model's name, or none for a library.
    pub model: Option<String>,
    pub program: spock_ir::Program,
}

/// What the compiler can say about a file while it is being written.
#[derive(Clone, Debug)]
pub struct Authored {
    /// Syntax, import and type errors. A missing model, and having several, are not errors.
    pub diagnostics: Vec<Diagnostic>,
    /// Views that lowered. Empty when the file did not lower. Not a proof.
    pub views: Vec<View>,
}

/// Checks `file` at `entry` for authoring.
///
/// `file` is the parse of `entry.source`. A caller that passes a different tree gets
/// diagnostics for that tree, not for the source string. Import text comes from `entry.files`,
/// so an unsaved buffer can stand in for a file on disk.
pub fn author(file: &ast::File, entry: Entry<'_>) -> Authored {
    let names = crate::models(file);
    if names.is_empty() {
        return author_library(file, entry);
    }
    author_models(file, entry, names)
}

fn author_library(file: &ast::File, entry: Entry<'_>) -> Authored {
    let origin = lower::Origin { path: entry.path, root: entry.root, files: entry.files };
    match lower::lower_declarations(file, &origin) {
        Ok(program) => {
            Authored { diagnostics: Vec::new(), views: vec![View { model: None, program }] }
        }
        Err(diagnostics) => {
            Authored { diagnostics: entry_diagnostics(diagnostics, entry.path), views: Vec::new() }
        }
    }
}

fn author_models(file: &ast::File, entry: Entry<'_>, names: Vec<String>) -> Authored {
    let mut seen = HashSet::new();
    let mut diagnostics = Vec::new();
    let mut views = Vec::new();
    for name in names {
        if !seen.insert(name.clone()) {
            continue;
        }
        let origin = lower::Origin { path: entry.path, root: entry.root, files: entry.files };
        match lower::lower_graph(file, &origin, Some(&name), true) {
            Ok(loaded) => views.push(View { model: Some(name), program: loaded.program }),
            Err(errors) => diagnostics.extend(entry_diagnostics(errors, entry.path)),
        }
    }
    diagnostics.sort_by(|left, right| diagnostic_key(left).cmp(&diagnostic_key(right)));
    diagnostics.dedup_by(|left, right| diagnostic_key(left) == diagnostic_key(right));
    Authored { diagnostics, views }
}

/// A diagnostic in the entry is stored without a path, as the checker does, so a renderer
/// that has the entry source can print it. Callers that publish per file put the entry path
/// back.
fn entry_diagnostics(errors: Vec<Diagnostic>, entry: &str) -> Vec<Diagnostic> {
    errors
        .into_iter()
        .map(|mut diagnostic| {
            if diagnostic.file.as_deref() == Some(entry) {
                diagnostic.file = None;
            }
            diagnostic
        })
        .collect()
}

fn diagnostic_key(diagnostic: &Diagnostic) -> (Option<&str>, u32, u32, &str) {
    (
        diagnostic.file.as_deref(),
        diagnostic.span.lo,
        diagnostic.span.hi,
        diagnostic.message.as_str(),
    )
}
