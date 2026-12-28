//! Rooted module paths (RFD0020): every `use` of a source graph names its module from one
//! root, fixed once, whichever file the `use` is in.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
};

use spock_syntax::{Diagnostic, line_col};
use spock_types::{
    Constants, Disk, Entry, FileIdentity, FileIdentityError, Files, SourceRoot, load_entry,
};

/// A model that uses nothing, so a module can be an entry too.
const MODEL: &str = "struct State { x: Int }
impl State { action init() -> State { State { x: 0 } } action next(self) -> State { self } }
model m { init = State::init; next = State::next; }
";

/// Modules in memory: a reader that never touches the disk, and counts its reads.
struct Memory {
    files: HashMap<String, String>,
    reads: RefCell<HashMap<String, usize>>,
}

impl Memory {
    fn new(files: &[(&str, &str)]) -> Memory {
        let files = files.iter().map(|(p, s)| ((*p).to_owned(), (*s).to_owned())).collect();
        Memory { files, reads: RefCell::new(HashMap::new()) }
    }

    fn reads(&self, path: &str) -> usize {
        self.reads.borrow().get(path).copied().unwrap_or(0)
    }
}

impl Files for Memory {
    fn read(&self, path: &str) -> Result<String, String> {
        *self.reads.borrow_mut().entry(path.to_owned()).or_default() += 1;
        self.files.get(path).cloned().ok_or_else(|| "not in memory".to_owned())
    }

    fn identity(&self, path: &str) -> Result<FileIdentity, FileIdentityError> {
        Ok(FileIdentity::lexical(path))
    }
}

fn load(
    path: &str,
    root: &SourceRoot,
    files: &dyn Files,
) -> Result<spock_ir::Program, Vec<Diagnostic>> {
    let source = files.read(path).map_err(|e| vec![Diagnostic::new(Default::default(), e)])?;
    let entry = Entry { path, source: &source, root, files };
    load_entry(entry, None, Constants::Bound).map(|loaded| loaded.program)
}

fn first_error(result: Result<spock_ir::Program, Vec<Diagnostic>>) -> Diagnostic {
    match result {
        Ok(_) => panic!("the graph loads"),
        Err(mut errors) => errors.remove(0),
    }
}

/// The program's constants, sorted: lowering orders them by what they use.
fn const_names(program: &spock_ir::Program) -> Vec<&str> {
    let mut names: Vec<&str> = program.consts.iter().map(|c| c.name.as_str()).collect();
    names.sort_unstable();
    names
}

#[test]
fn published_loaders_accept_read_only_files_and_use_the_rooted_pipeline() {
    // This is the Files implementation published callers could write before identity was
    // added. Its logical paths need neither host filesystem access nor an override.
    struct ReadOnly;
    impl Files for ReadOnly {
        fn read(&self, path: &str) -> Result<String, String> {
            match path {
                "mem/spec/lib/a.spock" => Ok("use b;\n".into()),
                "mem/spec/b.spock" => Ok("const B: Int = 1;\n".into()),
                _ => Err(format!("not supplied: {path}")),
            }
        }
    }
    let source = format!("use lib::a;\n{MODEL}");
    let path = "mem/spec/main.spock";
    let program = spock_types::load_all_with(path, &source, None, &ReadOnly)
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(const_names(&program), ["b::B"]);
    let file = spock_syntax::parse(&source).unwrap_or_else(|e| panic!("{e:?}"));
    let lowered = spock_types::lower_with_expect_files(&file, path, None, &ReadOnly)
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(lowered.program.files, program.files);
    assert_eq!(const_names(&lowered.program), const_names(&program));

    assert_eq!(
        ReadOnly.identity("mem/spec/./lib/../b.spock").unwrap_or_else(|e| panic!("{e}")),
        FileIdentity::lexical("mem/spec/b.spock")
    );
    let missing = format!("use lib::missing;\n{MODEL}");
    let error = first_error(spock_types::load_all_with(path, &missing, None, &ReadOnly));
    assert_eq!(
        error.message,
        "`use lib::missing` names mem/spec/lib/missing.spock, which can't be read: not supplied: mem/spec/lib/missing.spock"
    );
}

#[test]
fn nested_modules_resolve_from_the_root_not_from_the_file_using_them() {
    let memory = Memory::new(&[
        ("p/spec/main.spock", &format!("use lib::net::queue;\n{MODEL}")),
        ("p/spec/lib/net/queue.spock", "use b;\nuse lib::b as lb;\nconst Q: Int = b::B + lb::B;\n"),
        ("p/spec/b.spock", "const B: Int = 1;\n"),
        ("p/spec/lib/b.spock", "const B: Int = 2;\n"),
        // What a relative `use b` in lib/net/ would read: never read.
        ("p/spec/lib/net/b.spock", "const WRONG: Int = 3;\n"),
    ]);
    let root = SourceRoot::infer("p/spec/main.spock");
    let program = load("p/spec/main.spock", &root, &memory).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(const_names(&program), ["b::B", "lib::b::B", "lib::net::queue::Q"]);
    assert_eq!(
        program.files,
        ["p/spec/main.spock", "p/spec/lib/net/queue.spock", "p/spec/b.spock", "p/spec/lib/b.spock"]
    );
    assert_eq!(memory.reads("p/spec/lib/net/b.spock"), 0);
}

#[test]
fn a_cycle_names_its_modules_from_the_root() {
    let memory = Memory::new(&[
        ("p/spec/lib/a.spock", &format!("use b;\n{MODEL}")),
        ("p/spec/b.spock", &format!("use lib::a;\n{MODEL}")),
    ]);
    // Either file as the entry finds the same root, and the same cycle.
    let b = first_error(load("p/spec/b.spock", &SourceRoot::infer("p/spec/b.spock"), &memory));
    assert_eq!(b.message, "`use b` closes a cycle: b -> lib::a -> b");
    assert_eq!(b.file.as_deref(), Some("p/spec/lib/a.spock"));
    let a =
        first_error(load("p/spec/lib/a.spock", &SourceRoot::infer("p/spec/lib/a.spock"), &memory));
    assert_eq!(a.message, "`use lib::a` closes a cycle: lib::a -> b -> lib::a");
    assert_eq!(a.file.as_deref(), Some("p/spec/b.spock"));
}

#[test]
fn a_diamond_reads_its_shared_module_once_and_instantiates_it_per_use() {
    let memory = Memory::new(&[
        ("spec/main.spock", &format!("use lib::left;\nuse lib::right;\n{MODEL}")),
        ("spec/lib/left.spock", "use lib::base { const N = 1; }\n"),
        ("spec/lib/right.spock", "use lib::base { const N = 2; }\n"),
        ("spec/lib/base.spock", "const N: Int;\nconst TWICE: Int = N + N;\n"),
    ]);
    let program = load("spec/main.spock", &SourceRoot::infer("spec/main.spock"), &memory)
        .unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(memory.reads("spec/lib/base.spock"), 1);
    assert_eq!(program.files.iter().filter(|f| *f == "spec/lib/base.spock").count(), 1);
    let names = const_names(&program);
    assert!(
        names.contains(&"lib::left::base::TWICE") && names.contains(&"lib::right::base::TWICE"),
        "{names:?}"
    );
}

#[test]
fn modules_with_one_file_name_need_aliases_and_take_their_own_givens() {
    let base = "const N: Int;\nconst M: Int = N;\n";
    let memory = Memory::new(&[
        (
            "spec/aliased.spock",
            &format!(
                "use lib::a as la {{ const N = 1; }}\nuse other::a as oa {{ const N = 2; }}\n{MODEL}"
            ),
        ),
        (
            "spec/clash.spock",
            &format!("use lib::a {{ const N = 1; }}\nuse other::a {{ const N = 2; }}\n{MODEL}"),
        ),
        ("spec/lib/a.spock", base),
        ("spec/other/a.spock", base),
    ]);
    let root = SourceRoot::new("spec");
    let program = load("spec/aliased.spock", &root, &memory).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(const_names(&program), ["la::M", "la::N", "oa::M", "oa::N"]);
    let clash = first_error(load("spec/clash.spock", &root, &memory));
    assert_eq!(clash.message, "this file uses a file as a twice; name one `as` another");
    // A given the used module lacks names the module by its path.
    let lacking = Memory::new(&[
        ("spec/main.spock", &format!("use lib::a {{ const N = 1; const X = 1; }}\n{MODEL}")),
        ("spec/lib/a.spock", base),
    ]);
    let error = first_error(load("spec/main.spock", &root, &lacking));
    assert_eq!(error.message, "lib/a.spock has no constant X without a value to give");
}

#[test]
fn an_explicit_root_serves_an_entry_outside_it() {
    let memory = Memory::new(&[
        ("examples/demo.spock", &format!("use lib::a;\n{MODEL}")),
        ("spec/lib/a.spock", "const A: Int = 1;\n"),
        ("examples/lib/a.spock", "const NOT_THIS: Int = 1;\n"),
    ]);
    let program = load("examples/demo.spock", &SourceRoot::new("./spec/"), &memory)
        .unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(const_names(&program), ["lib::a::A"]);
    // Without it, the entry's own directory is the root.
    let program = load("examples/demo.spock", &SourceRoot::infer("examples/demo.spock"), &memory)
        .unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(const_names(&program), ["lib::a::NOT_THIS"]);
}

#[test]
fn a_missing_module_is_reported_at_the_use_in_the_file_using_it() {
    let a = "// lib/a uses a module that isn't there.\nuse lib::missing;\n";
    let memory = Memory::new(&[
        ("spec/main.spock", &format!("use lib::a;\n{MODEL}")),
        ("spec/lib/a.spock", a),
    ]);
    let error =
        first_error(load("spec/main.spock", &SourceRoot::infer("spec/main.spock"), &memory));
    assert_eq!(
        error.message,
        "`use lib::missing` names spec/lib/missing.spock, which can't be read: not in memory"
    );
    assert_eq!(error.file.as_deref(), Some("spec/lib/a.spock"));
    assert_eq!(&a[error.span.lo as usize..error.span.hi as usize], "lib::missing");
    assert_eq!(line_col(a, error.span.lo), (2, 5));
}

#[test]
fn module_paths_are_names_under_the_root() {
    let error = |source: &str| match spock_syntax::parse(source) {
        Ok(_) => panic!("{source} parses"),
        Err(d) => d.message,
    };
    let leaves = "a module path names a file under the root, without `::` or `/` first, `.` or `..`: write `use lib::a;`";
    assert_eq!(error("use ../a;"), leaves);
    assert_eq!(error("use /a;"), leaves);
    assert_eq!(error("use ::a;"), leaves);
    assert_eq!(error("use lib::../a;"), leaves);
    assert_eq!(
        error("use lib/a;"),
        "a module path separates its names with `::`, not `/`: write `use lib::a;`"
    );
    assert_eq!(
        error("use lib::a.spock;"),
        "a module path separates its names with `::` and leaves out `.spock`: write `use lib::a;`"
    );
    assert_eq!(error("use lib::model;"), "expected a name after `::`, found the keyword `model`");
    let Ok(file) = spock_syntax::parse("use lib::net::a as x;") else { panic!("parses") };
    let Some(spock_syntax::ast::Item::Use(u)) = file.items.first() else { panic!("a use") };
    assert_eq!(u.module.text(), "lib::net::a");
    assert_eq!(u.name().text, "x");
    assert_eq!(
        spock_syntax::format("use lib :: net:: a as x;\n").as_deref(),
        Ok("use lib::net::a as x;\n")
    );
}

/// A directory of its own under the temporary directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("spock-imports-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        Scratch(dir)
    }

    fn write(&self, path: &str, text: &str) -> String {
        let path = self.0.join(path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        }
        std::fs::write(&path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        path.to_string_lossy().into_owned()
    }

    fn path(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn load_disk(path: &str, root: &SourceRoot) -> Result<spock_ir::Program, Vec<Diagnostic>> {
    load(path, root, &Disk)
}

#[test]
fn an_entry_outside_the_current_directory_finds_its_spec_root_on_disk() {
    let scratch = Scratch::new("outside");
    let entry = scratch.write("project/spec/lib/a.spock", &format!("use b;\n{MODEL}"));
    scratch.write("project/spec/b.spock", "const B: Int = 1;\n");
    assert!(!Path::new(&entry).starts_with(std::env::current_dir().unwrap_or_default()));
    let root = SourceRoot::infer_on_disk(&entry).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(root.dir(), scratch.path("project/spec"));
    let program = load_disk(&entry, &root).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(const_names(&program), ["b::B"]);
    // The pure inference agrees on an absolute entry.
    assert_eq!(SourceRoot::infer(&entry), root);
}

#[test]
fn a_missing_disk_identity_keeps_the_requested_path_and_io_cause() {
    let scratch = Scratch::new("missing-identity");
    let path = scratch.path("missing.spock");
    let identity = Disk.identity(&path.to_string_lossy());
    let Err(FileIdentityError::Canonicalize { path: requested, source }) = identity else {
        panic!("a missing disk identity must have a canonicalization error")
    };
    assert_eq!(requested, path);
    assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn a_cycle_on_disk_closes_at_the_entry() {
    let scratch = Scratch::new("cycle");
    scratch.write("spec/lib/a.spock", &format!("use b;\n{MODEL}"));
    let b = scratch.write("spec/b.spock", &format!("use lib::a;\n{MODEL}"));
    let error = first_error(load_disk(&b, &SourceRoot::infer(&b)));
    assert_eq!(error.message, "`use b` closes a cycle: b -> lib::a -> b");
}

#[cfg(unix)]
#[test]
fn links_are_one_file_inside_the_root_and_an_error_outside_it() {
    use std::os::unix::fs::symlink;
    let scratch = Scratch::new("links");
    scratch.write("spec/lib/a.spock", "const A: Int = 1;\n");
    scratch.write("outside/x.spock", "const X: Int = 1;\n");
    let link = |target: &str, name: &str| {
        symlink(scratch.path(target), scratch.path(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    link("spec/lib", "spec/alias");
    link("outside", "spec/ext");
    let root = SourceRoot::new(scratch.path("spec"));

    // Two paths to one file: read once, one file of the program, shared unit.
    let both =
        scratch.write("spec/both.spock", &format!("use lib::a;\nuse alias::a as again;\n{MODEL}"));
    let program = load_disk(&both, &root).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(const_names(&program), ["lib::a::A"]);
    assert_eq!(program.files.len(), 2, "{:?}", program.files);

    let escape = scratch.write("spec/escape.spock", &format!("use ext::x;\n{MODEL}"));
    let error = first_error(load_disk(&escape, &root));
    let ext = scratch.path("spec/ext/x.spock");
    assert_eq!(
        error.message,
        format!(
            "`use ext::x` names {}, which links outside the root {}",
            ext.display(),
            scratch.path("spec").display()
        )
    );

    // A link back to the entry is a cycle.
    let main = scratch.write("spec/main.spock", &format!("use again;\n{MODEL}"));
    link("spec/main.spock", "spec/again.spock");
    let error = first_error(load_disk(&main, &root));
    assert_eq!(error.message, "`use again` closes a cycle: main -> again");
}

#[test]
fn selective_imports_and_diamond_use_control_active_trait_impls() {
    let net_src = r#"
trait Rpc<N, M> {
    action init() -> Self;
    action send(self, to: N, m: M) -> Self;
}

struct GoodRpc<N, M> { msgs: Set<(N, M)> }

impl<N, M> Rpc<N, M> for GoodRpc<N, M> {
    action init() -> Self { GoodRpc { msgs: {} } }
    action send(self, to: N, m: M) -> Self { GoodRpc { msgs: self.msgs | {(to, m)} } }
}

struct ShittyRpc<N, M> { msgs: Set<(N, M)> }

impl<N, M> Rpc<N, M> for ShittyRpc<N, M> {
    action init() -> Self { ShittyRpc { msgs: {} } }
    action send(self, to: N, m: M) -> Self {
        any { ShittyRpc { msgs: self.msgs | {(to, m)} }, self }
    }
}
"#;
    // `base/net/flaky.spock` imports `base::net` in a diamond and adds `FlakyRpc`.
    let flaky_src = r#"
use base::net;

struct FlakyRpc<N, M> { msgs: Set<(N, M)> }

impl<N, M> net::Rpc<N, M> for FlakyRpc<N, M> {
    action init() -> Self { FlakyRpc { msgs: {} } }
    action send(self, to: N, m: M) -> Self {
        any { FlakyRpc { msgs: self.msgs | {(to, m)} }, self }
    }
}
"#;
    let body = r#"
type Node;
type Msg = | Ping

struct App {
    rpc: any Rpc<Node, Msg>,
}

impl App {
    action init() -> App {
        let rpc = Rpc::<Node, Msg>::init();
        App { rpc }
    }
    action next(self) -> App {
        any n: Node {
            let rpc = self.rpc.send(n, Ping);
            App { rpc }
        }
    }
}

model m {
    type Node = {a};
    init = App::init;
    next = App::next;
}
"#;
    let root = SourceRoot::new("spec");

    // 1. `use base::net::Rpc;` + `use base::net::flaky::FlakyRpc;` -> ONLY FlakyRpc is active!
    let only_flaky = format!("use base::net::Rpc;\nuse base::net::flaky::FlakyRpc;\n{body}");
    let mem = Memory::new(&[
        ("spec/app.spock", &only_flaky),
        ("spec/base/net.spock", net_src),
        ("spec/base/net/flaky.spock", flaky_src),
    ]);
    let parsed = spock_syntax::parse(&only_flaky).expect("parses");
    let entry = Entry { path: "spec/app.spock", source: &only_flaky, root: &root, files: &mem };
    let ms = spock_types::models_in_entry(&parsed, entry);
    assert_eq!(ms, vec!["m[base::net::Rpc<Node, Msg>=base::net::flaky::FlakyRpc]"]);
    spock_types::load_entry(entry, Some(&ms[0]), Constants::Bound).expect("lowers FlakyRpc");
    // Unqualified single active impl also lowers directly without `[..]`!
    spock_types::load_entry(entry, None, Constants::Bound).expect("lowers sole active impl");

    // 2. `use base::net::{Rpc, GoodRpc};` + `use base::net::flaky::FlakyRpc;` -> GoodRpc + FlakyRpc (NOT ShittyRpc)!
    let good_and_flaky =
        format!("use base::net::{{Rpc, GoodRpc}};\nuse base::net::flaky::FlakyRpc;\n{body}");
    let mem2 = Memory::new(&[
        ("spec/app.spock", &good_and_flaky),
        ("spec/base/net.spock", net_src),
        ("spec/base/net/flaky.spock", flaky_src),
    ]);
    let parsed2 = spock_syntax::parse(&good_and_flaky).expect("parses");
    let entry2 =
        Entry { path: "spec/app.spock", source: &good_and_flaky, root: &root, files: &mem2 };
    let ms2 = spock_types::models_in_entry(&parsed2, entry2);
    assert_eq!(
        ms2,
        vec![
            "m[base::net::Rpc<Node, Msg>=base::net::GoodRpc]",
            "m[base::net::Rpc<Node, Msg>=base::net::flaky::FlakyRpc]",
        ]
    );
    for m in &ms2 {
        spock_types::load_entry(entry2, Some(m), Constants::Bound)
            .unwrap_or_else(|es| panic!("failed {m}: {es:?}"));
    }

    // 3. `use base::net::*;` -> brings all impls from base/net (GoodRpc + ShittyRpc), NOT flaky!
    let glob_net = format!("use base::net::*;\n{body}");
    let mem3 = Memory::new(&[
        ("spec/app.spock", &glob_net),
        ("spec/base/net.spock", net_src),
        ("spec/base/net/flaky.spock", flaky_src),
    ]);
    let parsed3 = spock_syntax::parse(&glob_net).expect("parses");
    let entry3 = Entry { path: "spec/app.spock", source: &glob_net, root: &root, files: &mem3 };
    let ms3 = spock_types::models_in_entry(&parsed3, entry3);
    assert_eq!(
        ms3,
        vec![
            "m[base::net::Rpc<Node, Msg>=base::net::GoodRpc]",
            "m[base::net::Rpc<Node, Msg>=base::net::ShittyRpc]",
        ]
    );
    assert_eq!(mem3.reads("spec/base/net/flaky.spock"), 0);

    // 4. `use base::net::Rpc;` alone -> no active impls!
    let no_impl = format!("use base::net::Rpc;\n{body}");
    let mem4 = Memory::new(&[("spec/app.spock", &no_impl), ("spec/base/net.spock", net_src)]);
    let err = first_error(load("spec/app.spock", &root, &mem4));
    assert!(err.message.contains("no implementations in scope"), "{}", err.message);

    // 5. Importing a missing item reports a clean diagnostic.
    let bad_item = format!("use base::net::Nope;\n{MODEL}");
    let mem5 = Memory::new(&[("spec/app.spock", &bad_item), ("spec/base/net.spock", net_src)]);
    let err = first_error(load("spec/app.spock", &root, &mem5));
    assert_eq!(err.message, "module base::net has no item `Nope`");
}

#[test]
fn a_present_but_unreadable_module_does_not_fall_back_to_the_library() {
    let scratch = Scratch::new("invalid-override");
    let entry = scratch.write("spec/demo.spock", &format!("use spock::math;\n{MODEL}"));
    let module = scratch.write("spec/spock/math.spock", "");
    std::fs::write(module, [0xff]).unwrap();
    let error = first_error(load_disk(&entry, &SourceRoot::infer(&entry)));
    assert!(error.message.contains("can't be read"), "{error:?}");
}
