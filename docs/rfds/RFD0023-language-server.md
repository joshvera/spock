# RFD0023 - Authoring language server

- Feature Name: `authoring-language-server`
- Status: Draft
- Author: Leo Ostera
- Start Date: 2026-12-08
- Updated: 2026-12-08

## Summary

`spock lsp` speaks the Language Server Protocol on standard input and output so an
editor can show the compiler's syntax and type diagnostics while a file is being
written. It does not model-check or prove. A library, a file with several models, and
an unbound abstract type or constant are normal. Open buffers override the disk for
`use`. This records the command shipped in v0.14.0; v0.13.0 has
no language server. Editor plugins are not part of this command.

## Motivation

Tree-sitter (RFD0022) highlights structure. It cannot say that `x` is an `Int`, that a
`use` names a missing file, or that a type error went away when the author fixed it.
Running `spock check` on each keystroke is the wrong tool: it selects one model, treats
a library as an error, and explores a state space. An author needs the front end, on
the buffer they have not saved, with the same answers the compiler would give.

## Goals

- One stdio language server, `spock lsp`, using `lsp-server` and `lsp-types` for
  framing, initialize, shutdown and cancellation.
- Diagnostics, hover, inlay hints, formatting, document symbols and go to definition
  from `spock_syntax` and `spock_types`, not from a second typechecker.
- Precise UTF-16 positions, including CRLF and characters outside the basic multilingual
  plane.
- Unsaved buffers win over disk for rooted imports (RFD0020).

## Non-goals

- Model checking, proving, symbolic checking, or a progress report that pretends either
  is running.
- A second parser or typechecker, or a type invented from a name.
- Completion, rename, code actions, semantic tokens, or pull diagnostics.
- Editor client implementations in `spock_lsp`. Those live in `editors/` and consume
  this protocol (see [Editor clients](#editor-clients)).
- A `--root` flag. Each file's root is the one an absolute `spock check` of that path
  would use.

## Guide-level explanation

```sh
spock lsp
```

The process reads and writes Language Server Protocol messages. Standard output is
only those messages. An editor opens `.spock` buffers, including ones that have not
been saved. The server publishes diagnostics for the buffer's version. Saving is not
required: a `use` reads another open buffer when there is one, and the disk otherwise.

A file with no model is a library. It is checked as declarations. `this file has no
model` is not a diagnostic. A file with several models is checked once per model, with
abstract types and constants left unbound, as `spock prove` reads them. `several
models` is not a diagnostic. A type error the compiler would report still is.

Hover explains a builtin, a declaration, or a name the compiler resolved, and shows
the type the compiler computed when it has one. An inlay hint appears where a binding
has no written type and the compiler computed one, as `let doubled: Int`. If the
models that lowered disagree, there is no hint. Formatting is `spock fmt`'s
formatter: one whole-document edit, LF endings, and a refusal when the source does
not parse. Go to definition and the outline use the compiler's spans when a view
lowered, and declarations in the file otherwise.

Closing a buffer clears its diagnostics. A newer edit is not published as an older
version.

## Reference-level explanation

### Command and crate

`spock lsp` is a subcommand of `spock-cli`. The server is the crate `spock_lsp`. The
CLI calls `spock_lsp::serve_stdio` and does not link the protocol into the other
commands. `spock_lsp` depends on `spock_syntax`, `spock_types` and `spock_ir`, and on
`lsp-server` 0.10 and `lsp-types` 0.97. It does not depend on the engine, the prover
or the cache.

Publishing: `spock_lsp` is a workspace crate at the workspace version, not
`publish = false`. `cargo publish --workspace` publishes it before `spock-cli`,
because the CLI depends on it. This RFD does not publish a release.

### What a keystroke checks

For each open buffer the server parses with `spock_syntax::parse` and, when that
succeeds, calls `spock_types::author`.

- No model: `lower_declarations`, with abstract types and constants left unbound.
  There is no state space and `Program::validate` is not run. A missing `init` is
  not an error, because there is no model to give one.
- One or more models: each distinct model is lowered with abstract constants allowed,
  the same flag as `Constants::Abstract`. Duplicate model names are still an error.
  A model that does not lower contributes its diagnostics and no view.
- Import errors, cycles and files outside the root are the existing graph reader's
  errors. The server does not search another directory.

`author` does not select a model for the author and does not report the selection
errors `this file has no model` or `several models`. Every other diagnostic is the
compiler's, unchanged.

A syntax error stops at the parser's first diagnostic, as `parse` does. Symbols and
formatting then have nothing to use. Hover of a builtin still requires a parse, so a
file that does not parse has no hover.

### Positions and edits

Spans in the compiler are UTF-8 byte offsets. The protocol's columns are UTF-16 code
units, and a line ending (`\n`, `\r\n` or `\r`) is not a character on the line. The
server converts both ways and clamps a column past the end of a line to that end.
An edit whose range ends before it starts is not applied. Changes in one notification
are applied in order, each against the text the previous change in that notification
produced, and the buffer is replaced only when every change applied. One bad range
leaves the previous text and its version untouched. A `didChange` whose version is not
greater than the buffer's is ignored, so a late notification cannot roll a newer buffer
back. A change with no range replaces the whole buffer.

### Imports and buffers

The source root of an open file is `SourceRoot::infer` of its path. File URIs are
absolute, so this is the same root as `SourceRoot::infer_on_disk` for that path. The
workspace folder does not override it.

A document is a `file` URI of an absolute path, converted by the `url` crate. A
Windows drive is `file:///C:/spec/a.spock` and reads back as `C:\spec\a.spock`, not
`/C:/spec/a.spock`. `localhost` is local; any other host is refused. `?` and `#` in a
path are percent-encoded, and a query or a fragment is not part of the path.

`use` is read through a `Files` overlay. `read` returns the open buffer when the
lexical path matches, otherwise the disk. `identity` of a buffered path is
`FileIdentity::of_possibly_missing`: the canonical path when the file exists, or the
canonical ancestor plus the missing suffix when it does not, so an unsaved buffer
still lies under the root. A link that leaves the root is still refused.

### Editor features

| Request | Answer |
|---|---|
| `textDocument/hover` | Markdown. A builtin type, call or method is explained only in that syntactic role. A resolved name shows the compiler's type. A binding reads `name: Type`, then `a value of the type Type`. A declaration shows what was written. No type is guessed from the spelling. |
| `textDocument/inlayHint` | `: T` after a binding whose source omitted the type and whose locals in the lowered views agree on `Program::show`. `self`, `_` and synthetic tuple locals are not hinted. |
| `textDocument/formatting` | `spock_syntax::format`. One edit replacing the document, or an empty list when the text is already formatted. A parse failure is a request error whose message is the diagnostic, not the source. |
| `textDocument/documentSymbol` | The parsed items: use, const, type, struct, impl, fn, action, model, spec. |
| `textDocument/definition` | The compiler's definition span when a view lowered. Otherwise a declaration of that name in the file. A `use` path goes to the module file. A builtin has no location. |

Diagnostics are `textDocument/publishDiagnostics`, severity error, source `spock`,
with the document version when the file is open. A file with no errors is published
as an empty list, so a fix clears the previous error. `didClose` publishes an empty
list and drops the buffer. Notes become related information in the same file.

### Editor clients

The clients that start this command live with the editor integrations
([RFD0022](RFD0022-tree-sitter-and-neovim.md)), not in this crate. They start the
compiler's front end, not a check: nothing runs on a keystroke but the authoring
analysis above.

Neovim's `editors/spock.nvim` starts `spock lsp` with Neovim's built-in client for the
`spock` filetype: `vim.lsp.config` and `vim.lsp.enable` on Neovim 0.11+, and a FileType
autocmd calling `vim.lsp.start` before that. The client's root is the nearest directory
containing `spec/` or `.git`, else the file's directory; each file's import root is still
`SourceRoot::infer` of its own path. It starts only when the command is executable.
`vim.g.spock_lsp_cmd` overrides the command, as the path of a spock or a full command list;
`vim.g.spock_lsp = false` opts out. A missing binary is a `:checkhealth spock` warning and
never an error at startup. It needs Spock v0.14.0 or later for `spock lsp`, not v0.13.0.
A `spock` client the user already configured, through `vim.lsp.config('spock', ...)`,
nvim-lspconfig or their own `vim.lsp.start`, is not joined by a second one.

The VS Code extension in `editors/vscode-spock` starts the same command with
vscode-languageclient, for file documents whose language is Spock. `spock.server.path`
names the executable and defaults to `spock`; **Spock: Restart Language Server** restarts
it, and so does changing the setting. A binary that is missing or has no `lsp` command
gets an error message naming the setting, and the extension keeps its highlighting.

### Lifecycle

`lsp-server` reads the initialize request and writes the response, then waits for the
`initialized` notification. Capabilities are incremental sync, hover, definition,
document symbols, formatting and inlay hints, position encoding UTF-16. `shutdown` is
answered by this server, not by `lsp-server`'s helper: that helper requires the next
message to be `exit`, and the protocol allows a rejected request in between. After
`shutdown`, further requests get InvalidRequest. `exit` then ends the process: code 0
if `shutdown` was received, code 1 if not. A
client that closes the pipe without `exit` is not reported as a crash. `$/cancelRequest`
is ignored. The loop finishes a request before it reads the next message, so a cancel is
never pending, and remembering its id would reject a later request that reuses the id.
An unknown method is MethodNotFound. Parameters that do not parse are InvalidParams. The server
does not log source, traces or credentials. It installs no logger; `lsp-server`'s
`log` calls are silent.

### Invariants

- A diagnostic's message and span are the compiler's, except that a missing model and
  several models are not reported.
- An inlay or a hover type is absent unless a lowered view computed it. Disagreeing
  views produce neither a merged type nor a guessed one.
- The version on a published diagnostic is the version of the buffer that was checked.
  A result for an older version is not published.
- Standard output contains only protocol frames.

## Drawbacks

- A library's functions are typechecked without a model's atoms and constant values.
  A name that only a model introduces is unresolved until a model file that gives it
  is the one being checked. That is the compiler's rule, not a second guess.
- When any declaration in a file fails to lower, that view is absent, so inlays and
  resolved hover disappear until the file lowers again. The diagnostics remain.
- Rechecking every open buffer on each edit is simple and repeats import reads. It is
  the wrong shape for a huge project; specs are small.
- `ServerCapabilities` in `lsp-types` 0.97 has no `Default`. The capability list is
  written out so a new protocol field fails the build instead of being silently omitted.

## Rationale and alternatives

- **`lsp-server` plus `lsp-types`, not a private framer.** Framing, initialize and
  cancellation are a solved protocol. A private reader would be a second
  implementation of the same bytes.
- **`tower-lsp-server`.** It hides the loop behind a trait, which is convenient and
  also hides cancellation, shutdown and what reaches stdout. The explicit loop keeps
  those visible.
- **Run `spock check` and scrape its text.** That selects one model, errors on a
  library, and can explore a state space. The authoring entry reuses the lowerer
  without that selection.
- **A second typechecker that always produces a type.** It would invent types the
  compiler did not compute, including from names. Hover and inlays stay empty when
  the compiler did not lower the view.
- **Do nothing.** Editors keep highlighting and cannot show a type error until the
  author runs a command.

## Prior art

- rust-analyzer's `lsp-server` is the framing this command uses. The lesson is to
  keep the protocol crate at the edge and the compiler behind it.
- RFD0017's stdin formatter is the formatting implementation, called as a library
  rather than a subprocess.
- RFD0020's `Files` and `SourceRoot` are the import policy. The overlay is a reader,
  not a new resolver.
- RFD0022's grammar is not consulted. Parse success in an editor grammar is not a
  typecheck, and this server does not treat it as one.

## Unresolved questions

### During implementation

None for this command. The protocol above is what `spock lsp` speaks.

### Out of scope

- Completion, rename, code actions and semantic tokens.
- An explicit root in an initialization option, if a project outgrows `spec`.
