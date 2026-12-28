# RFD0022 - Tree-sitter and Neovim packaging

- Feature Name: `tree-sitter-and-neovim`
- Status: Draft
- Author: Leo Ostera
- Start Date: 2026-12-08

## Summary

Ship an incremental Tree-sitter grammar for Spock and package the Neovim plugin cleanly
under `editors/spock.nvim` without polluting the repository root with a top-level
`plugin/` directory. Tree-sitter supplies structural highlighting, folds and indentation;
the existing regex syntax remains a fallback. This describes the repository editor
integration for Spock v0.14.0. It does not change Spock's language or the authoritative
Rust parser.

## Motivation

Regex syntax alone left Spock outside the common editor parser ecosystem, and a top-level
`plugin/spock.lua` bootstrap polluted the monorepo root. Both are packaging problems, not
reasons to change the compiler's parser or require a language server.

## Guide-level explanation

In LazyVim's `lua/plugins/spock.lua`:

```lua
return {
  {
    "leostera/spock",
    lazy = false,
    config = function(plugin)
      local dir = plugin.dir .. "/editors/spock.nvim"
      vim.opt.rtp:append(dir)
      dofile(dir .. "/plugin/spock.lua")
    end,
  },
}
```

lazy.nvim has no native subdirectory option, so the `config` hook adds `editors/spock.nvim`
to `runtimepath` and runs its `plugin/spock.lua`, which detects `.spock` files, sets
buffer-local comments and registers the parser. With nvim-treesitter's `main` branch
available, the first Spock buffer builds the parser in the background through that manager.
No Spock CLI, custom setup function or manual repository clone is needed. Building needs
the manager's usual Tree-sitter CLI and C compiler prerequisites.

Until a parser is available, buffers retain regex highlighting. `:checkhealth spock`
explains missing prerequisites and failures; `vim.g.spock_treesitter = false` opts out.
Folds and indentation remain opt-in and use the standard Neovim/nvim-treesitter settings,
rather than replacing the user's editor preferences.

Other editors consume `editors/tree-sitter-spock` as a grammar subdirectory. Its README
shows Neovim, Helix and Zed configuration; it is not an upstream parser-registry listing or
a published editor-marketplace package.

## Reference-level explanation

### Grammar and authority

`grammar.js` follows `crates/spock_syntax/src/{lexer,parser}.rs`, including operator
precedence, declarations, types, imports, models, patterns, comprehensions and choice.
RFD0019's `exists`/step-`any` distinction and RFD0020's slash-separated module paths
are part of the syntax. Generated C sources, node types and grammar JSON are committed.
ABI 15 needs Neovim 0.11+; the current nvim-treesitter manager needs Neovim 0.12+.

The sole external scanner is C and counts nested block comments. It has no persistent
state to serialize: a complete comment is a single token. Unterminated comments fail
lexing and participate in ordinary Tree-sitter recovery.

An editor parser accepts incomplete code and some forms the Rust parser rejects.
Its README states these differences. Parse success is never evidence that a file
typechecks, a model is safe, or a proof passed. No compiler, IR or checking implementation
uses this parser.

### Queries and drift

Canonical highlights, folds, indents, locals and comment-injection queries live beside
the grammar. Neovim's query files are generated copies, not symlinks that depend on
Windows Git settings. `editors/scripts/generate.ts` updates them, and tests compare their
bytes. Tests also compare grammar keywords and punctuation with the compiler's lexer,
and builtin types/functions with the existing editor classifications.

Highlight names follow nvim-treesitter conventions. Expression names use Spock's casing
conventions to distinguish constants, constructors and variables; this is not name
resolution. Helix can reuse highlights, locals and injections but has different folding
and indentation captures. Comment injections are useful only if a comment parser exists.

### Installation and lifecycle

Because lazy.nvim has no native subdirectory option (and we avoid a top-level `plugin/`
loader at the monorepo root), the lazy.nvim spec appends `editors/spock.nvim` to
`runtimepath` and loads its `plugin/spock.lua`. Native Neovim packages and local lazy.nvim
installs load `editors/spock.nvim` directly without any `config` hook.

The current nvim-treesitter manager compiles the local generated parser and scanner,
rather than downloading a second, potentially mismatched grammar revision. Its revision
key hashes both C sources. A new session after updating the plugin rebuilds a stale
parser before starting highlighting. Source files remain unchanged except for the
manager's ignored `parser.so` output. Queries are available on the plugin runtimepath.

Only one automatic installation runs at a time. Completion attaches valid, loaded Spock
buffers; closed buffers or buffers switched to another filetype are ignored. Failure
retains regex syntax, warns and remains inspectable through health checks. Automatic
failure latches for the session to avoid retrying a broken toolchain on every buffer.
Explicit `:TSInstall spock` can retry after fixing prerequisites. A filetype change stops the
plugin's Tree-sitter highlighter and restores buffer-local comment options.

Neovim can cache runtime globs before the first install creates the parser directory.
After installation, load the known installed library path explicitly, so users do not
need a second restart merely to highlight their first file. Loaded parser libraries
are not hot-replaced during plugin updates: restart Neovim after updating, as usual.

## Drawbacks and alternatives

- A separate editor grammar can drift from the Rust parser. Lexer parity, corpus,
  mutation and acceptance tests limit that risk; the Rust parser remains authoritative.
- Regex-only support avoids a compiled parser dependency, but cannot provide structural
  editor features. Keep it as a fallback, not the only integration.
- A standalone plugin repository would avoid the subdirectory `config` hook in lazy.nvim,
  at the cost of maintaining another repository and synchronizing releases. A root
  `plugin/spock.lua` loader was removed to keep the monorepo root clean.
- Vendoring the grammar into every editor plugin duplicates it. Use one canonical grammar
  and generated query copies instead.
- Reimplementing a parser installer would duplicate compiler/platform handling.
  Delegate builds and parser updates to nvim-treesitter; other editors retain their
  own managers.

## Testing

Use the real Tree-sitter CLI for corpus parse trees and highlight assertions. Check
generation freshness, negative ERROR/MISSING controls, every repository source the
Rust parser accepts, and deep nesting beyond the compiler's limit without crashes.
The acceptance script lists rejected or undecided Rust inputs rather than counting them
as successes.

The Neovim acceptance test snapshots the candidate into a private Git repository and
loads the README's spec through real lazy.nvim, with isolated XDG directories. It checks
cold builds, highlighter attachment in that same session, captures, folds, indentation,
stale revision rebuilding, filetype cleanup, opt-out and fallback when the manager, CLI
or compiler is unavailable. The existing regex/TextMate tests remain mandatory.

`spock lsp` ([RFD0023](RFD0023-language-server.md)) is separate from this grammar. The
plugin starts it with Neovim's built-in LSP client when `spock` is executable; Tree-sitter
highlighting and the regex fallback do not depend on it, and a missing binary is a health
warning, not a startup error.
