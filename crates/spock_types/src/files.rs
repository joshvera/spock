//! The files a check reads (RFD0005, RFD0020): the entry, and every module it uses, directly or
//! through other modules, each found under the graph's one source root and read and parsed
//! once.

use std::collections::HashMap;

use spock_syntax::{Diagnostic, FileIdentity, Files, SourceRoot, ast};

/// A used file, parsed.
pub(crate) struct Source {
    /// Where the reader reads it, and spans name it: the root joined with the first module path
    /// that reached it.
    pub path: String,
    pub file: ast::File,
}

/// Every module of a source graph, read once each, and which one each module path names.
pub(crate) struct Graph<'a> {
    root: &'a SourceRoot,
    sources: Vec<Source>,
    /// The file each module path reached names ([`SourceRoot::module_file`]), to its source.
    /// Two paths name one source when they reach one identity, as through a link.
    by_path: HashMap<String, usize>,
}

impl Graph<'_> {
    /// The module `u` names. [`read_graph`] resolved every `use` of every file it read, so
    /// `None` means `u` isn't in the graph.
    pub fn used(&self, u: &ast::UseItem) -> Option<&Source> {
        let index = *self.by_path.get(&self.root.module_file(&u.module))?;
        self.sources.get(index)
    }
}

/// The `use` items of a file, in order.
pub(crate) fn uses(file: &ast::File) -> impl Iterator<Item = &ast::UseItem> {
    file.items.iter().filter_map(|item| match item {
        ast::Item::Use(u) => Some(u),
        _ => None,
    })
}

/// Reads and parses every module `file`, at `path`, uses, directly or through the modules it
/// uses, each from under `root`. A module that uses itself, directly or through others, is an
/// error, as is one that names a file that can't be read or that a link puts outside the root.
pub(crate) fn read_graph<'a>(
    file: &ast::File,
    path: &str,
    root: &'a SourceRoot,
    files: &dyn Files,
) -> Result<Graph<'a>, Diagnostic> {
    let mut reader = Reader {
        root,
        files,
        root_identity: None,
        chain: vec![Link {
            module: root.module_of(path).unwrap_or_else(|| path.to_owned()),
            // An entry that isn't a file the reader has, as a buffer the wasm build checks,
            // can't be used, so it can't be in a cycle.
            identity: files.identity(path).ok(),
        }],
        read: HashMap::new(),
        graph: Graph { root, sources: Vec::new(), by_path: HashMap::new() },
    };
    reader.read_uses(file, path)?;
    Ok(reader.graph)
}

/// A module being read, with the modules that led to it.
struct Link {
    /// The module path, as diagnostics name it in a cycle.
    module: String,
    identity: Option<FileIdentity>,
}

struct Reader<'r, 'a> {
    root: &'a SourceRoot,
    files: &'r dyn Files,
    /// The root's own identity, read at the first `use`.
    root_identity: Option<FileIdentity>,
    /// The entry, and the modules being read, outermost first.
    chain: Vec<Link>,
    /// The sources read, by identity.
    read: HashMap<FileIdentity, usize>,
    graph: Graph<'a>,
}

impl Reader<'_, '_> {
    fn read_uses(&mut self, file: &ast::File, path: &str) -> Result<(), Diagnostic> {
        for u in uses(file) {
            self.read_use(u).map_err(|d| d.in_file(path))?;
        }
        Ok(())
    }

    /// Reads the module `u` names, and what it uses, unless the graph has it already. An
    /// error is at `u`, in the file that has it, unless it is in the module itself.
    fn read_use(&mut self, u: &ast::UseItem) -> Result<(), Diagnostic> {
        let module = u.module.text();
        let path = self.root.module_file(&u.module);
        let at_use = |message: String| Diagnostic::new(u.module.span, message);
        let identity = self.files.identity(&path).map_err(|e| {
            at_use(format!("`use {module}` names {path}, which can't be read: {e}"))
        })?;
        self.check_within_root(&identity, &module, &path).map_err(at_use)?;
        if let Some(cycle) = self.cycle_to(&identity, &module) {
            return Err(at_use(format!("`use {module}` closes a cycle: {cycle}")));
        }
        if let Some(&index) = self.read.get(&identity) {
            self.graph.by_path.insert(path, index);
            return Ok(());
        }
        let text = self.files.read(&path).map_err(|e| {
            at_use(format!("`use {module}` names {path}, which can't be read: {e}"))
        })?;
        let parsed = spock_syntax::parse(&text).map_err(|d| d.in_file(&path))?;
        self.chain.push(Link { module, identity: Some(identity.clone()) });
        let read = crate::grow_stack(|| self.read_uses(&parsed, &path));
        self.chain.pop();
        read?;
        let index = self.graph.sources.len();
        self.graph.sources.push(Source { path: path.clone(), file: parsed });
        self.read.insert(identity, index);
        self.graph.by_path.insert(path, index);
        Ok(())
    }

    /// A module path can't leave the root lexically, but a link under the root can point
    /// outside it, to a file another invocation, or the wasm build, wouldn't see.
    fn check_within_root(
        &mut self,
        identity: &FileIdentity,
        module: &str,
        path: &str,
    ) -> Result<(), String> {
        let root_identity = match &self.root_identity {
            Some(known) => known,
            None => {
                let dir = self.root.dir_path();
                let read = self
                    .files
                    .identity(&dir)
                    .map_err(|e| format!("the root {dir} of `use {module}` can't be read: {e}"))?;
                self.root_identity.insert(read)
            }
        };
        if identity.is_within(root_identity) {
            Ok(())
        } else {
            Err(format!(
                "`use {module}` names {path}, which links outside the root {}",
                self.root.dir_path()
            ))
        }
    }

    /// `b -> lib/a -> b` when the module `module` at `identity` is being read already.
    fn cycle_to(&self, identity: &FileIdentity, module: &str) -> Option<String> {
        let at = self.chain.iter().position(|link| link.identity.as_ref() == Some(identity))?;
        let names: Vec<&str> = self.chain[at..].iter().map(|link| link.module.as_str()).collect();
        Some(format!("{} -> {module}", names.join(" -> ")))
    }
}
