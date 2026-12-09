# tree-sitter-spock

A [Tree-sitter](https://tree-sitter.github.io) grammar for Spock's `.spock` files, with queries for
highlighting, folding, indentation, locals and comment injections. Spock's Rust parser
(`crates/spock_syntax/src/{lexer,parser}.rs`) is the reference; this grammar follows it, and
[RFD0001](../../docs/rfds/RFD0001-spock-language.md)'s Grammar section.

The directory is a complete grammar repository. The parser in `src/` is generated and committed,
so editors compile it without Node or the Tree-sitter CLI. It is a C parser for ABI 15
(Tree-sitter 0.25 and later: Neovim 0.11+, current Helix and Zed), plus `src/scanner.c`, which
reads `/* .. */` comments, since they nest.

```
grammar.js            the grammar
tree-sitter.json      name, scope, file type and query paths
src/                  generated: parser.c, grammar.json, node-types.json, tree_sitter/*.h; scanner.c
queries/              highlights, folds, indents, locals and injections
test/corpus/          parse trees for every syntax form
test/highlight/       highlight assertions
scripts/acceptance.mjs  the acceptance gate
```

The repository is `https://github.com/leostera/spock`; the grammar is in its
`editors/tree-sitter-spock` directory. In the snippets below, pin `<commit>` to a commit of it.

## Neovim

With [spock.nvim](../spock.nvim) you don't register anything: it detects `.spock` files,
builds this grammar through nvim-treesitter's `main` branch the first time you open one,
and highlights with the queries it ships. It also starts `spock lsp` for diagnostics and
hover when `spock` is installed; this grammar is not that server. See its README for the
one-line install.

To use the grammar on its own, with nvim-treesitter's `main` branch:

```lua
vim.filetype.add({ extension = { spock = 'spock' } })
vim.api.nvim_create_autocmd('User', {
  pattern = 'TSUpdate',
  callback = function()
    require('nvim-treesitter.parsers').spock = {
      install_info = {
        url = 'https://github.com/leostera/spock',
        revision = '<commit>',
        location = 'editors/tree-sitter-spock',
        queries = 'editors/tree-sitter-spock/queries',
      },
    }
  end,
})
vim.api.nvim_create_autocmd('FileType', {
  pattern = 'spock',
  callback = function()
    vim.treesitter.start()
  end,
})
```

Then run `:TSInstall spock`. From a local checkout, use `path = '/path/to/spock'` in place
of `url` and `revision`.

## Helix

In `~/.config/helix/languages.toml`:

```toml
[[language]]
name = "spock"
scope = "source.spock"
file-types = ["spock"]
comment-tokens = ["//"]
block-comment-tokens = { start = "/*", end = "*/" }
indent = { tab-width = 4, unit = "    " }

[[grammar]]
name = "spock"
source = { git = "https://github.com/leostera/spock", rev = "<commit>", subpath = "editors/tree-sitter-spock" }
```

Then run `hx --grammar fetch && hx --grammar build`, and copy `highlights.scm`, `injections.scm`
and `locals.scm` to `~/.config/helix/runtime/queries/spock/`. Leave out `indents.scm` and
`folds.scm`: Helix names those captures differently.

## Zed

In a Zed extension, `extension.toml` names the grammar:

```toml
[grammars.spock]
repository = "https://github.com/leostera/spock"
rev = "<commit>"
path = "editors/tree-sitter-spock"
```

and `languages/spock/config.toml` the language, with `highlights.scm` and `injections.scm`
copied beside it:

```toml
name = "Spock"
grammar = "spock"
path_suffixes = ["spock"]
line_comments = ["// "]
block_comment = ["/* ", " */"]
```

## Tree-sitter CLI

From this directory, `tree-sitter parse file.spock`, `tree-sitter highlight file.spock` and
`tree-sitter query queries/highlights.scm file.spock` use this grammar.

## Highlights

Captures use nvim-treesitter's names (`@keyword.function`, `@type.builtin`, `@variable.member`,
`@function.builtin`, `@property` for a model's settings, and so on). No two patterns capture one
node differently, so editors that let the first matching pattern win (Helix, the CLI) and those
that let the last win (Neovim) agree. Like the other editors' syntax, names in expressions are
told apart by Spock's conventions: `CONSTANTS`, `Constructors`, `variables`.

## Maintain the grammar

Use Tree-sitter CLI 0.27.1 (`tree-sitter-cli` in `package.json`; nothing is published to npm).
After changing `grammar.js`, regenerate and commit `src/`, then run the tests and the gate:

```sh
cd editors/tree-sitter-spock
tree-sitter generate
tree-sitter test
node scripts/acceptance.mjs --spock "$(command -v spock)"
cd .. && bun test test/tree-sitter.test.ts
```

`tree-sitter test` checks the parse trees in `test/corpus` and the highlights in
`test/highlight`. The gate fails unless `src/` is current, every corpus input is Spock that the
Rust parser accepts, every `.spock` file in the repository that the Rust parser accepts (by
`spock fmt -`) parses without an `ERROR` or `MISSING` node, the deep-nesting shapes of
`redteam/frontend/deep_nesting.py` parse, and no highlight range is captured two ways.
`editors/test/tree-sitter.test.ts` checks that the grammar's keywords and punctuation are the
lexer's, and its builtin types and functions those of `editors/scripts/generate.ts`.

## Where the grammar differs from Spock's parser

An editor grammar has to read code as it is typed, and some rules of Spock's parser are not
syntax a Tree-sitter grammar can state. This grammar parses every `.spock` file in the
repository, and also some files that Spock rejects:

- Comparisons and ranges chain here (`a == b == c`, left to right); Spock asks for parentheses.
- A binder's domain is any expression; Spock takes `|` and tighter (`x in a | b`, not
  `x in a == b`). A struct literal in an `if` or `match` scrutinee or a binder's domain parses
  when a block follows it; Spock asks for parentheses.
- `within(k) { .. }` is any call followed by a block, where Spock reads one only for `within`
  and an integer literal. `random x in S { .. }` is any name in place of `random`.
- After `=>` and in `any`, Spock reads braces as a block; here braces that a block can't
  account for (`{}`, `{ a, b }`, `{ x }()`) parse as a set expression.
- The lexer here reads a token only where the parser can use it: `0for` is `0` and `for`,
  `Set<Int>= s` closes the type with `>` before `=`, and `||` at the start of an expression
  is a closure without parameters. Spock's lexer reads `0for` as an error, `>=` and `||`.
- `type T = A` with no `;` before the next item parses as a variant; Spock reads an alias and
  asks for the `;`.
- There's no nesting limit (Spock's is 12,000 levels) and no check that integers fit in 64 bits.
- `type T = f(x)..N;` parses as a range type; Spock reads a variant after `name(`.

The tree differs from Spock's syntax tree in two places: `-5u8` is a unary minus on `5u8`, not
one literal, and `(T)` is a `tuple_type` with one member, not `T`.
