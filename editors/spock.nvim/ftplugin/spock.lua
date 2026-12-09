-- Runs after ftplugin/spock.vim. Switches the buffer to Tree-sitter highlighting when a
-- matching Spock parser is available; otherwise the regex syntax stays in charge.
require('spock.treesitter').attach(vim.api.nvim_get_current_buf())
