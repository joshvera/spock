# Spock editor support

Editor support for `.spock` files:

- [Neovim](spock.nvim/README.md): file detection, Tree-sitter highlighting, regex fallback,
  buffer-local comments and the language server.
  [Install with LazyVim / lazy.nvim](spock.nvim/README.md#install-with-lazyvim--lazynvim)
  without manually cloning the repository.
- [Tree-sitter](tree-sitter-spock/README.md): a complete grammar with generated C parser
  and highlighting, folding, indentation, locals and comment-injection queries for editors
  including Neovim, Helix and Zed.
- [VS Code](vscode-spock/README.md): highlighting, comment toggling, bracket pairing and
  the language server.

These integrations live in this repository, not separately published editor packages.
Colors come from your editor theme; no theme is required.

With Spock 0.14.0 on `PATH` (or pointed at by `vim.g.spock_lsp_cmd` in Neovim and
`spock.server.path` in VS Code), both editors start [`spock lsp`](../docs/rfds/RFD0023-language-server.md)
for `.spock` files. That is the compiler's front end, not a check: it publishes syntax and
type diagnostics, hover, inlay types, formatting, document symbols and go to definition, and
it never model-checks or proves on a keystroke. A missing binary changes nothing else: Neovim
reports it in `:checkhealth spock`, VS Code shows a message naming the setting, and
highlighting, comments and the regex and Tree-sitter fallbacks
([RFD0022](../docs/rfds/RFD0022-tree-sitter-and-neovim.md)) keep working. Formatting comes from
the server, which is `spock fmt`'s formatter ([RFD0017](../docs/rfds/RFD0017-source-formatting.md)).

## Maintain the syntax

The generator reads keywords and punctuation from `spock_syntax/src/lexer.rs` and model
settings from `spock_types/src/lower.rs`. Both editors use the same classifications.
Edit [scripts/generate.ts](scripts/generate.ts), then regenerate the committed regex syntax
files and Neovim query copies (the canonical queries live in `tree-sitter-spock/queries`):

```sh
cd editors
bun install --frozen-lockfile --ignore-scripts
bun run generate
bun run typecheck
bun test
```

Tests use the actual TextMate/Oniguruma tokenizer and a clean, headless Neovim
(`nvim` 0.9+ on PATH). They check keywords, operators, fixed-width literals, nested
comments, false-positive boundaries, file detection and restoring local options.
Missing Neovim is an error, not a skipped test.

The Tree-sitter grammar follows the Rust parser. Its tests compare keywords and punctuation
with the lexer and exercise real parse trees and highlighting captures. After a grammar
change, regenerate `tree-sitter-spock/src` with Tree-sitter CLI 0.27.1, then run:

```sh
cd editors
bun run test:grammar
node tree-sitter-spock/scripts/acceptance.mjs --spock /path/to/matching/spock
bun run test:neovim -- --spock /path/to/matching/spock --lazy /path/to/lazy.nvim --treesitter /path/to/nvim-treesitter
```

The Neovim acceptance test needs the real lazy.nvim and nvim-treesitter `main` plugins,
Neovim 0.12+, the Tree-sitter CLI and a C compiler. It snapshots the candidate into a private
Git repository, lets lazy.nvim fetch it using the README's spec, and runs with isolated
XDG directories. It checks first-use installation, matching parser/query revisions,
rebuilding stale parsers, captures, folds, indentation, filetype cleanup, explicit opt-out,
and regex fallback without a manager, CLI or working compiler. It doesn't modify your
Neovim configuration. Its LSP cases use that same `spock`: a type error, the fix clearing
it, hover showing a type, inlay types, definition and `vim.lsp.buf.format`. They also check a
missing binary, opt-out, user-configured clients and the pre-0.11 startup path. Use
`--only lsp,lsp-missing,lsp-disabled,lsp-user-config,lsp-user-start,lsp-fallback,lsp-command,lsp-command-list`
to run just those cases, or `--only regex,treesitter,disabled,no-cli,compiler-failure` for
highlighting. If nvim-lspconfig is installed at the usual lazy.nvim path (or passed with
`--lspconfig PATH`), `lsp-lspconfig` also checks that the plugin leaves its legacy setup in
charge. The fallback case exercises the old startup path on the installed Neovim by hiding
`vim.lsp.enable` while the plugin loads.

The VS Code client has a separate private package and lockfile:

```sh
cd editors/vscode-spock
bun install --frozen-lockfile --ignore-scripts
bun run build
SPOCK=/path/to/matching/spock bun run test
```

Its Node-level tests resolve the launch config, start the real `spock lsp` over stdio and
exercise diagnostics, a fix, hover and formatting. They do not run VS Code or publish
anything; the shared TextMate tests above still exercise the extension's grammar.

Highlighting follows the current repository language; it is not a parser or proof that
an installed checker supports a feature. Read the installed `spock skill` for that.
