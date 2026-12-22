-- The `spock lsp` config for Neovim 0.11+'s vim.lsp.enable. Files in lsp/ have the lowest
-- precedence: vim.lsp.config('spock', { ... }) or after/lsp/spock.lua override any field.
return require('spock.lsp').config()
