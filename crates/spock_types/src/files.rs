//! The files a check reads (RFD0005, RFD0020): the entry, and every module it uses, directly or
//! through other modules, each found under the graph's one source root and read and parsed
//! once.

use std::collections::{HashMap, HashSet};

use spock_syntax::{Diagnostic, FileIdentity, FileIdentityError, Files, SourceRoot, ast};

/// Source modules compiled into every frontend, including the browser.
/// Use the same parser, type checker and evaluator as for a user module.
fn bundled(module: &str) -> Option<&'static str> {
    Some(match module {
        "spock::graph" => include_str!("../stdlib/graph.spock"),
        "spock::quorum" => include_str!("../stdlib/quorum.spock"),
        "spock::clock" => include_str!("../stdlib/clock.spock"),
        "spock::math" => include_str!("../stdlib/math.spock"),
        "spock::bag" => include_str!("../stdlib/bag.spock"),
        "spock::random" => include_str!("../stdlib/random.spock"),
        _ => return None,
    })
}

/// A used file, parsed.
pub(crate) struct Source {
    /// Where the reader reads it, and spans name it: the root joined with the first module path
    /// that reached it.
    pub path: String,
    pub file: ast::File,
}

/// How a `use` item resolved against the source root.
#[derive(Clone, Debug)]
pub(crate) enum ResolvedUse {
    /// Whole-module target (`use base::net;`, `use base::net::*;`, `use base::net::{..};`, or with givens).
    Module { source: usize, module_name: String },
    /// Single-item import (`use base::net::Rpc;` resolved to `base/net.spock` + item `Rpc`).
    Item { source: usize, module_name: String, item: String },
}

impl ResolvedUse {
    pub fn source(&self) -> usize {
        match self {
            ResolvedUse::Module { source, .. } | ResolvedUse::Item { source, .. } => *source,
        }
    }

    pub fn module_name(&self) -> &str {
        match self {
            ResolvedUse::Module { module_name, .. } | ResolvedUse::Item { module_name, .. } => {
                module_name
            }
        }
    }
}

/// Every module of a source graph, read once each, and how each `use` resolved.
pub(crate) struct Graph<'a> {
    sources: Vec<Source>,
    /// `(containing_file_path, use_item.span)` -> resolved target.
    by_use: HashMap<(String, spock_syntax::Span), ResolvedUse>,
    _root: std::marker::PhantomData<&'a SourceRoot>,
}

impl Graph<'_> {
    /// How `u` in `parent_path` resolved.
    pub fn resolve(&self, parent_path: &str, u: &ast::UseItem) -> Option<(&Source, &ResolvedUse)> {
        let resolved = self.by_use.get(&(parent_path.to_owned(), u.span))?;
        Some((self.sources.get(resolved.source())?, resolved))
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
    let entry_id = files.identity(path).ok();
    let mut in_chain = HashSet::new();
    if let Some(id) = &entry_id {
        in_chain.insert(id.clone());
    }
    let mut reader = Reader {
        root,
        files,
        root_identity: None,
        chain: vec![Link {
            module: root.module_of(path).unwrap_or_else(|| path.to_owned()),
            // An entry that isn't a file the reader has, as a buffer the wasm build checks,
            // can't be used, so it can't be in a cycle.
            identity: entry_id,
        }],
        in_chain,
        read: HashMap::new(),
        graph: Graph {
            sources: Vec::new(),
            by_use: HashMap::new(),
            _root: std::marker::PhantomData,
        },
    };
    reader.read_all(file, path)?;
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
    /// O(1) membership mirror of `chain`'s identities for fast cycle detection.
    in_chain: HashSet<FileIdentity>,
    /// The sources read, by identity.
    read: HashMap<FileIdentity, usize>,
    graph: Graph<'a>,
}

/// Pending module frame for iterative DFS in [`Reader::read_all`].
struct Frame {
    path: String,
    /// Index in `graph.sources` (None for the entry file).
    source_idx: Option<usize>,
    /// Pre-collected `use` items to process in order (`next_use` is the cursor).
    uses: Vec<ast::UseItem>,
    next_use: usize,
    /// Identity to remove from `in_chain` when this frame finishes.
    identity: Option<FileIdentity>,
}

impl Reader<'_, '_> {
    /// Iteratively traverses the transitive `use` graph without call-stack recursion (issue #8).
    fn read_all(&mut self, entry_file: &ast::File, entry_path: &str) -> Result<(), Diagnostic> {
        let mut stack = vec![Frame {
            path: entry_path.to_owned(),
            source_idx: None,
            uses: uses(entry_file).cloned().collect(),
            next_use: 0,
            identity: None,
        }];

        while let Some(top) = stack.last_mut() {
            if top.next_use >= top.uses.len() {
                let done = stack.pop().expect("frame");
                if done.source_idx.is_some() {
                    self.chain.pop();
                    if let Some(id) = done.identity {
                        self.in_chain.remove(&id);
                    }
                }
                continue;
            }
            let u = top.uses[top.next_use].clone();
            let parent_path = top.path.clone();
            top.next_use += 1;

            if let Some(child_frame) =
                self.read_use(&parent_path, &u).map_err(|d| d.in_file(&parent_path))?
            {
                stack.push(child_frame);
            }
        }
        Ok(())
    }

    /// Reads the module `u` names (or its parent module for `use base::net::Item;`), returning a
    /// new DFS [`Frame`] if the module was freshly parsed and its own `use` items must be visited.
    fn read_use(
        &mut self,
        parent_file_path: &str,
        u: &ast::UseItem,
    ) -> Result<Option<Frame>, Diagnostic> {
        let can_be_item = u.imports == ast::UseImports::Path && u.givens.is_empty();
        if can_be_item && let Some(parent_mod) = u.module.parent() {
            match self.try_load_module(&u.module, u.module.span)? {
                Some((source, frame)) => {
                    self.graph.by_use.insert(
                        (parent_file_path.to_owned(), u.span),
                        ResolvedUse::Module { source, module_name: u.module.text() },
                    );
                    return Ok(frame);
                }
                None => {
                    if let Some((source, frame)) =
                        self.try_load_module(&parent_mod, u.module.span)?
                    {
                        self.graph.by_use.insert(
                            (parent_file_path.to_owned(), u.span),
                            ResolvedUse::Item {
                                source,
                                module_name: parent_mod.text(),
                                item: u.module.file.text.clone(),
                            },
                        );
                        return Ok(frame);
                    }
                }
            }
        }
        // Glob, selected and parameterized imports skip the item probe above.
        let (source, frame) = if !can_be_item && bundled(&u.module.text()).is_some() {
            self.try_load_module(&u.module, u.module.span)?.expect("known bundled module")
        } else {
            self.load_module(&u.module, u.module.span)?
        };
        self.graph.by_use.insert(
            (parent_file_path.to_owned(), u.span),
            ResolvedUse::Module { source, module_name: u.module.text() },
        );
        Ok(frame)
    }

    /// A project module takes precedence, including parse errors and root checks.
    /// Keep the embedded source independent of the working directory and of
    /// whether the caller supplies an in-memory reader or a filesystem.
    fn try_load_module(
        &mut self,
        mod_path: &ast::ModulePath,
        span: spock_syntax::Span,
    ) -> Result<Option<(usize, Option<Frame>)>, Diagnostic> {
        let module = mod_path.text();
        let fallback = bundled(&module);
        if let Some(local) = self.try_load_local(mod_path, span, fallback.is_some())? {
            return Ok(Some(local));
        }
        let Some(source) = fallback else {
            return Ok(None);
        };
        let path = format!("<bundled>/{}.spock", mod_path.file_stem());
        let identity = FileIdentity::lexical(&path);
        if let Some(&index) = self.read.get(&identity) {
            return Ok(Some((index, None)));
        }
        self.parse_and_register(module, path, identity, source.to_owned()).map(Some)
    }

    /// Tries to load `mod_path`, returning `Ok(None)` if the file does not exist / cannot be read,
    /// while still propagating real errors (cycles, link escapes, parse errors).
    fn try_load_local(
        &mut self,
        mod_path: &ast::ModulePath,
        span: spock_syntax::Span,
        has_fallback: bool,
    ) -> Result<Option<(usize, Option<Frame>)>, Diagnostic> {
        let module = mod_path.text();
        let path = self.root.module_file(mod_path);
        let at_use = |message: String| Diagnostic::new(span, message);
        let unreadable =
            |e: String| at_use(format!("`use {module}` names {path}, which can't be read: {e}"));
        let identity = match self.files.identity(&path) {
            Ok(id) => id,
            Err(FileIdentityError::Canonicalize { source, .. })
                if has_fallback && source.kind() != std::io::ErrorKind::NotFound =>
            {
                return Err(unreadable(source.to_string()));
            }
            Err(_) => return Ok(None),
        };
        if let Some(&index) = self.read.get(&identity) {
            self.check_within_root(&identity, &module, &path).map_err(at_use)?;
            if let Some(cycle) = self.cycle_to(&identity, &module) {
                return Err(at_use(format!("`use {module}` closes a cycle: {cycle}")));
            }
            return Ok(Some((index, None)));
        }
        let text = if has_fallback {
            self.files.read_optional(&path).map_err(unreadable)?
        } else {
            self.files.read(&path).ok()
        };
        let Some(text) = text else { return Ok(None) };
        self.check_within_root(&identity, &module, &path).map_err(at_use)?;
        if let Some(cycle) = self.cycle_to(&identity, &module) {
            return Err(at_use(format!("`use {module}` closes a cycle: {cycle}")));
        }
        self.parse_and_register(module, path, identity, text).map(Some)
    }

    fn load_module(
        &mut self,
        mod_path: &ast::ModulePath,
        span: spock_syntax::Span,
    ) -> Result<(usize, Option<Frame>), Diagnostic> {
        let module = mod_path.text();
        let path = self.root.module_file(mod_path);
        let at_use = |message: String| Diagnostic::new(span, message);
        let identity = self.files.identity(&path).map_err(|e| {
            at_use(format!("`use {module}` names {path}, which can't be read: {e}"))
        })?;
        self.check_within_root(&identity, &module, &path).map_err(at_use)?;
        if let Some(cycle) = self.cycle_to(&identity, &module) {
            return Err(at_use(format!("`use {module}` closes a cycle: {cycle}")));
        }
        if let Some(&index) = self.read.get(&identity) {
            return Ok((index, None));
        }
        let text = self.files.read(&path).map_err(|e| {
            at_use(format!("`use {module}` names {path}, which can't be read: {e}"))
        })?;
        self.parse_and_register(module, path, identity, text)
    }

    fn parse_and_register(
        &mut self,
        module: String,
        path: String,
        identity: FileIdentity,
        text: String,
    ) -> Result<(usize, Option<Frame>), Diagnostic> {
        let parsed = spock_syntax::parse(&text).map_err(|d| d.in_file(&path))?;
        let child_uses: Vec<ast::UseItem> = uses(&parsed).cloned().collect();
        let index = self.graph.sources.len();
        self.graph.sources.push(Source { path: path.clone(), file: parsed });
        self.read.insert(identity.clone(), index);
        if child_uses.is_empty() {
            return Ok((index, None));
        }
        self.in_chain.insert(identity.clone());
        self.chain.push(Link { module, identity: Some(identity.clone()) });
        Ok((
            index,
            Some(Frame {
                path,
                source_idx: Some(index),
                uses: child_uses,
                next_use: 0,
                identity: Some(identity),
            }),
        ))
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
        if !self.in_chain.contains(identity) {
            return None;
        }
        let at = self.chain.iter().position(|link| link.identity.as_ref() == Some(identity))?;
        let names: Vec<&str> = self.chain[at..].iter().map(|link| link.module.as_str()).collect();
        Some(format!("{} -> {module}", names.join(" -> ")))
    }
}
