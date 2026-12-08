# spock.nvim

File detection, syntax highlighting and comment support for `*.spock`, using
Neovim's built-in syntax engine. No parser downloads or configuration call required.

## Load the local plugin

With lazy.nvim, point at this directory and load it at startup so file detection is available:

```lua
{
  dir = "/absolute/path/to/spock/editors/spock.nvim",
  lazy = false,
}
```

Or link it into Neovim's native startup packages, then restart Neovim:

```sh
mkdir -p ~/.local/share/nvim/site/pack/spock/start
ln -s /absolute/path/to/spock/editors/spock.nvim \
  ~/.local/share/nvim/site/pack/spock/start/spock.nvim
```

Open a `.spock` file. `:set filetype?` should report `spock`; syntax highlighting
must be enabled (`:syntax enable` if your configuration disables it).
Your existing indentation settings and theme are preserved.

Highlights declarations, control/quantifier keywords, built-in types and temporal
calls, model settings, numbers (including `u64`/`i32` suffixes), operators and nested
block comments. Sets the buffer's `commentstring` to `// %s` and restores local
comment settings when switching filetypes.

This is syntax support only, not an LSP or Tree-sitter plugin. See
[the shared editor tests](../README.md#maintain-the-syntax) to change the grammar.
