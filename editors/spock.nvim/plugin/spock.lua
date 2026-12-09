if vim.g.loaded_spock then
  return
end
vim.g.loaded_spock = true

vim.filetype.add({ extension = { spock = 'spock' } })
require('spock.treesitter').register()
require('spock.lsp').setup()
