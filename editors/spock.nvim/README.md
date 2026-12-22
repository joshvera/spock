# spock.nvim

Spock for Neovim: `*.spock` file detection, Tree-sitter highlighting, comment support and
the language server. No `setup()` call. Highlighting needs no Spock CLI; diagnostics, hover
and formatting need `spock` on `PATH`. Tree-sitter needs Neovim 0.11+ (ABI 15);
nvim-treesitter's `main` branch needs Neovim 0.12+. Older Neovim can use the regex fallback.

## Install with LazyVim / lazy.nvim

lazy.nvim does not have a built-in subdirectory option for monorepos, so point its
`config` hook at `editors/spock.nvim`, for example in `~/.config/nvim/lua/plugins/spock.lua`:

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

Restart Neovim. lazy.nvim clones and updates the repository for you; `lazy = false`
registers `*.spock` file detection, Tree-sitter and LSP before you open a `.spock` file.

With [nvim-treesitter](https://github.com/nvim-treesitter/nvim-treesitter)'s `main`
branch installed, the first `.spock` file you open builds the Spock parser in the
background from the grammar in this repository, then switches the buffer to
Tree-sitter highlighting. After restarting Neovim following a plugin update that changes the grammar, the parser is
rebuilt the same way, so it always matches the highlighting queries. Building needs
what nvim-treesitter needs for any parser: the `tree-sitter` CLI and a C compiler.

Without nvim-treesitter, or until the parser is built, Spock buffers use the bundled
regex syntax. On nvim-treesitter's older `master` branch the parser is registered;
run `:TSInstall spock` once. Run `:checkhealth spock` to see which one you have and why.

To keep the regex syntax, set `vim.g.spock_treesitter = false` before opening a file.

## Language server

When `spock` is executable, the plugin starts [`spock lsp`](../../docs/rfds/RFD0023-language-server.md)
for Spock buffers with Neovim's built-in client: `vim.lsp.config` and `vim.lsp.enable` on
Neovim 0.11+, and a FileType autocmd calling `vim.lsp.start` on older versions. That gives
you the compiler's syntax and type diagnostics, hover, inlay types, formatting, document
symbols and go to definition. It does not model-check or prove, and it does not check on
each keystroke beyond those authoring answers.

The server's root is the nearest directory containing `spec/` or `.git`, or the file's own
directory when neither exists. Each file's imports still follow that file's own root, as
`spock check` would.

The server ships with Spock 0.14.0; 0.13.0 and earlier have no `spock lsp`. A missing binary
is not a startup error: the buffer opens as usual and `:checkhealth spock` warns, including
whether the server is attached to each open Spock buffer. To opt out, set
`vim.g.spock_lsp = false` before the plugin loads. To point at a particular build, set
`vim.g.spock_lsp_cmd` to its path, or to a full command such as
`{ "/opt/spock/bin/spock", "lsp" }`.

If you already configure a server named `spock` yourself, through `vim.lsp.config('spock', ...)`
or your own `vim.lsp.start`, the plugin does not start a second one. The plugin's own config
lives in `lsp/spock.lua`, which has the lowest precedence, so your `vim.lsp.config` overrides
any field of it.

## Folds and indentation

Tree-sitter folds and indentation queries ship with the plugin; Neovim leaves them off
until you opt in, as for any language:

```lua
vim.api.nvim_create_autocmd("FileType", {
  pattern = "spock",
  callback = function()
    vim.wo[0][0].foldexpr = "v:lua.vim.treesitter.foldexpr()"
    vim.wo[0][0].foldmethod = "expr"
    vim.bo.indentexpr = "v:lua.require'nvim-treesitter'.indentexpr()"
  end,
})
```

## Load a local checkout

Point lazy.nvim at the plugin directory in a checkout of the repository:

```lua
{ dir = "/absolute/path/to/spock/editors/spock.nvim", lazy = false }
```

Or link the plugin directory into Neovim's native startup packages:

```sh
mkdir -p ~/.local/share/nvim/site/pack/spock/start
ln -s /absolute/path/to/spock/editors/spock.nvim \
  ~/.local/share/nvim/site/pack/spock/start/spock.nvim
```

## What you get

- Highlighting of declarations, `any`/`exists`/`all`/`choose`, built-in types including
  `Nat`, temporal calls, model settings, `use` paths, fixed-width literals such as
  `0u8`, operators and nested block comments.
- `commentstring` set to `// %s`; local comment settings and Tree-sitter highlighting are
  restored when the buffer switches to another filetype.
- Your theme's colors; no colorscheme required.

The grammar lives in [`editors/tree-sitter-spock`](../tree-sitter-spock), a standard
Tree-sitter grammar other editors can use too. See
[the shared editor tests](../README.md#maintain-the-syntax) to change either syntax.
