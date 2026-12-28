# RFD0020 - Rooted module paths

- Feature Name: `rooted-modules`
- Status: Draft
- Author: Leo Ostera
- Start Date: 2026-12-08
- Updated: 2026-12-08

## Summary

`use` names a module by its path from one source root: `use lib/queue;` reads
`lib/queue.spock` under the root, whichever file the `use` is in. A check fixes the root
once for its whole source graph: `--root DIR` if given, else the entry file's nearest
ancestor directory named `spec`, else the entry file's own directory. Every module is read
once, by its file's identity, and a module that uses itself, directly or through others, is
an error that names the cycle: `b -> lib/a -> b`. This ships in v0.14.0;
v0.13.0 reads `use m;` next to the importing file (RFD0005).

## Motivation

RFD0005 let a file use another of the same directory: `use consensus;` read
`consensus.spock` next to the file using it. That covers `specs/`, a flat directory of
ports, but not a project that keeps its specs in folders:

```text
project/spec/
  bank.spock          use lib/ledger;
  lib/ledger.spock    use money;
  money.spock
```

`lib/ledger.spock` can't name `money.spock` without `..`, and a path relative to each
importer means one module has a different name in every file that uses it, and moving a
file changes what its `use`s read. A path from one root names each module the same way
everywhere, and a graph whose root is fixed once can't resolve one `use` two ways.

## Guide-level explanation

```rust
// project/spec/bank.spock
use lib/ledger;
use lib/money as cash { const MAX = 10; }
```

- A module path is names separated by `/`, without `.spock`: `lib/ledger` is
  `lib/ledger.spock` under the root.
- The items of `use lib/ledger;` are named by its last name, `ledger::Account`, or by its
  alias. Two modules with one last name need an alias: `use lib/a as la; use other/a as oa;`.
  Givens are as RFD0005 has them, per `use`.
- The root is the same for every file of the check. In `lib/ledger.spock`, `use money;`
  reads `project/spec/money.spock`, not `project/spec/lib/money.spock`.

The root is found from the entry, the file the command checks:

| Entry | Root |
|---|---|
| `project/spec/bank.spock` | `project/spec` |
| `project/spec/lib/ledger.spock` | `project/spec` |
| `specs/voting.spock` | `specs` (no `spec` ancestor: the entry's directory) |
| `examples/bank/main.spock` | `examples/bank` |
| any entry, with `--root spec` | `spec` |

So `spock check spec/lib/ledger.spock` and, from `spec/`, `spock check lib/ledger.spock`
check the same graph: a relative entry is read from the current directory once, and the
root found from where the file is, not from where the command runs.

A cycle is an error at the `use` that closes it, in the file that has it:

```console
$ spock check project/spec/b.spock
error: `use b` closes a cycle: b -> lib/a -> b
 --> project/spec/lib/a.spock:1:5
```

## Reference-level explanation

### Grammar

```text
Use        = "use" ModulePath ["as" Ident] ("{" { Given } "}" | ";")
ModulePath = Ident { "/" Ident }
```

A module path's names are identifiers, so keywords can't be names, and there is no way to
write `..`, `.` or a leading `/`: the parser says so (`a module path names a file under the
root, without `/` first, `.` or `..``), and says to leave out `.spock` when it sees a `.`
after a name. `spock fmt` writes a module path without spaces: `use lib/a;`.

### The root

`SourceRoot` (`spock_syntax`, re-exported by `spock_types`) is one directory, lexically
normal. A command makes it once, at the invocation boundary, and every `use` of the graph
resolves under it; nothing recomputes it for a used file, and nothing searches other
directories when a module isn't found.

- `SourceRoot::new(dir)` is an explicit `--root DIR`, kept as given: a relative `dir` is
  read as the reader reads relative paths.
- `SourceRoot::infer(entry)` reads the entry's path alone, after dropping `.` and resolving
  `..` lexically: its nearest ancestor named `spec`, its own directory included, else its
  directory. It touches no disk and no current directory, for in-memory readers and wasm.
- `SourceRoot::infer_on_disk(entry)` is the command line's default. An absolute entry is
  `infer`'s. A relative one is joined to the current directory once, so that the ancestors
  above it count, and the root is then written relative to the current directory when it
  is that directory or under it, and absolute otherwise. `..` in the entry is read
  lexically, as a shell's `cd` reads it.

### Reading the graph

For each `use` of each file read, in the order written, depth first:

1. The module's file is `<root>/<names>.spock`.
2. Its identity is `Files::identity` of that path: the canonical path on disk, with every
   link resolved, or the lexical path for a reader without links.
3. The identity must lie within the root's identity. A module path can't leave the root
   lexically, but a link under the root can point outside it, to a file that another
   machine, or the wasm build, wouldn't have: that is an error
   (`.. which links outside the root spec`).
4. If the identity is the entry's or a module's being read, the `use` closes a cycle. The
   error names the chain by module paths, from the module used: `b -> lib/a -> b`. The
   entry is named by its module path when it lies under the root, and by its path when it
   doesn't. An entry the reader has no identity for, as a buffer the wasm build checks,
   can't be used, so it can't be in a cycle.
5. If the identity was read already, as in a diamond or through two links to one file, the
   `use` names that source: it is not read again.
6. Otherwise the file is read, parsed, and its own `use`s read the same way.

A file that can't be read is an error at the `use`'s module path, in the file that has the
`use`: `` `use lib/a` names spec/lib/a.spock, which can't be read: .. ``. An error in a used
file's text is reported in that file.

Reading once is not lowering once: as in RFD0005, each `use` is its own instance with its
own givens and names (`left::base::N`, `right::base::N`).

### Program files and the cache

`Program::files` lists the entry and each source once, by the path that first reached it,
so spans name a file a reader can read again. The cache (RFD0002) keys on the lowered
program, spans and files included, so a check depends on exactly the files it read; the
root itself needs no key of its own, since a different root that reads the same files lowers
the same program.

### API

```rust
pub trait Files {
    fn read(&self, path: &str) -> Result<String, String>;
    fn identity(&self, path: &str) -> Result<FileIdentity, FileIdentityError>;
}

pub struct Entry<'a> {
    pub path: &'a str,
    pub source: &'a str,
    pub root: &'a SourceRoot,
    pub files: &'a dyn Files,
}

pub enum Constants { Bound, Abstract }

pub fn load_entry(entry: Entry<'_>, model: Option<&str>, constants: Constants)
    -> Result<Loaded, Vec<Diagnostic>>;
```

`load`, `load_all`, `load_with_expect`, `load_abstract` and `load_with_expect_abstract`
read from `Disk` under `SourceRoot::infer(path)`. The published `load_all_with` and
`lower_with_expect_files` signatures remain boundary adapters to the same rooted pipeline,
using their supplied `Files` reader and `SourceRoot::infer(path)`; they do not retain the
old importer-relative resolver. The commands make their root with
`SourceRoot::new` or `SourceRoot::infer_on_disk` and call `load_entry`, so that one root
reaches `check`, `prove`, `trace`, `types` and `generate` alike. An in-memory
reader inherits `Files::identity`'s lexical default and never falls back to the disk.
That default preserves existing read-only implementations for logical paths without aliases.
Readers with links or aliases must override `identity` to unify aliases and check containment
against resolved targets; a lexical identity alone cannot enforce symlink containment.
`Disk` overrides it with filesystem canonicalization, as does generation's disk-backed snapshot.

The new identity/root APIs preserve typed errors: `FileIdentityError::Canonicalize` keeps
both the requested path and the underlying `std::io::Error`, and
`FileIdentityError::DiskUnavailable` reports the wasm reader restriction.
`SourceRoot::infer_on_disk` returns `SourceRootError::CurrentDirectory` with its underlying
I/O error when a relative entry cannot be anchored. Both errors implement `Display` and
`std::error::Error`, exposing the I/O cause via `source()`. Callers stringify only at their
diagnostic boundary. The existing published `Files::read` signature stays unchanged.

### Compatibility

Every `use` in `specs/`, `redteam/` and the tests names a file of the entry's directory,
which is the root these entries infer, so they read what they read before. A spec under a
directory named `spec` that used a sibling of a nested file relative to that file now
names it from the root.

## Drawbacks

- The `spec` rule is a convention: an entry under any directory named `spec`, however far
  up, takes that directory as its root. `--root` overrides it.
- An entry outside the root (`examples/x.spock --root spec`) can use the root's modules,
  but they can't use it back, and its own neighbors aren't modules.
- A link that leaves the root is refused even when the file exists, so a project can't
  share modules through links to a directory outside it. Canonical identity checks assume
  the source filesystem is stable during loading; they are not an atomic filesystem
  sandbox against an adversary concurrently replacing links or directories.

## Rationale and alternatives

- **Paths relative to the importer** (RFD0005's rule, with directories): each module has
  a name per importer, and `..` would be needed to reach up. A root gives one name.
- **A search path, or falling back to the importer's directory:** two files could answer
  one `use`, and which one depends on where the importer is. One root, no fallback.
- **A manifest (`spock.toml`) that names the root:** explicit, and editors could find it,
  but it is a new file format and a dependency, and the root it would name is the one the
  `spec` rule infers for a project laid out as `spock check` expects. A manifest would
  change only how the boundary makes a `SourceRoot`.
- **Recomputing the root per importer** (each file's nearest `spec`): a module used from
  two entries could resolve its own `use`s two ways.

## Prior art

- **Rust** names modules from the crate root (`crate::a::b`), fixed by the crate, not by
  the file using it.
- **Go** imports by path from the module root in `go.mod`, and refuses import cycles,
  naming them.
- **TLA+** finds `EXTENDS` and `INSTANCE` modules by name in the spec's directory and a
  library path, the search this RFD avoids.

## Bundled modules

The checker includes six source modules. They use the same Spock parser, type checker
and evaluators as project code. The CLI, trace tools and in-memory wasm reader resolve
the same imports without installing or fetching files.

```rust
use spock::quorum;
use spock::math::clamp;

fn elected(members: Set<Int>, votes: Set<Int>) -> Bool {
    quorum::quorum(members, votes)
}
```

A project file such as `spock/quorum.spock` under the source root takes precedence.
A syntax error in that file is reported to the caller. The embedded fallback applies
only to known module names. Ordinary project files still use the root and cycle checks
above. Selective and glob imports work as for any source module.

| Module | Operations |
| --- | --- |
| `spock::quorum` | `majority(members)` gives the threshold. `count(members, votes)` and `quorum(members, votes)` ignore outsiders. `at_least(votes, k)` counts distinct votes. |
| `spock::graph` | Use a set of directed edges. `reachable(edges, x)` includes x. `shortest_path(edges, x, y)` gives the hop count or `None`. `acyclic(edges)`, `connected(nodes, edges)` and `component(nodes, edges, x)` use positive-length paths for cycle detection and mutual reachability for strong connectivity. |
| `spock::clock` | `tick` and `receive` advance a Lamport clock. `before` compares vector clocks strictly on the same domain. |
| `spock::bag` | `count` treats absent keys as zero. `add` returns the map with one more occurrence. |
| `spock::math` | Integer `min`, `max` and `clamp(x, lo, hi)` for ordered bounds. |
| `spock::random` | `coin()`, `peers(nodes, me)` and `backoff(ceiling)` build finite domains. Backoff includes both zero and the ceiling. |

A random choice stays visible in the action. For example, after `use spock::random;`,
write `random bit in random::coin() { State { bit } }`. The standard random-model
restrictions and checks apply.

## Unresolved questions

1. Should an entry outside an explicit root be an error, so that every file of a graph is
   under its root?
2. A manifest naming the root (Rationale): adopt it if projects outgrow the `spec` rule.
