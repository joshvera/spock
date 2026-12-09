local M = {}

local health = vim.health

local function check_filetype()
  if vim.filetype.match({ filename = 'model.spock' }) == 'spock' then
    health.ok('*.spock files are detected')
  else
    health.error('*.spock files are not detected', 'Check that spock.nvim is on runtimepath')
  end
end

local function check_treesitter()
  local status = require('spock.treesitter').status()
  if not status.enabled then
    health.info('Tree-sitter disabled by vim.g.spock_treesitter = false; using regex syntax')
    return
  end
  if status.usable and (not status.nvim_treesitter or status.installed_revision == status.revision) then
    health.ok('Tree-sitter parser loaded and matches the highlighting queries')
    return
  end
  if status.usable then
    health.warn('Tree-sitter parser is older than the grammar', 'Open a .spock file or run :TSUpdate spock to rebuild it')
  else
    health.warn('No usable Tree-sitter parser; Spock buffers use regex syntax')
  end
  if not status.grammar then
    health.error('editors/tree-sitter-spock is missing next to the plugin', 'Install the whole leostera/spock repository')
  end
  if not status.nvim_treesitter then
    health.info('Install nvim-treesitter (main branch) to build the parser automatically')
  end
  if status.failed then
    health.warn('Automatic parser build did not complete',
      'Check the C compiler and tree-sitter CLI, then retry with :TSInstall spock')
  end
  if not status.tree_sitter_cli then
    health.warn('tree-sitter CLI not on PATH', 'Install tree-sitter-cli 0.26.1 or later and a C compiler')
  end
end

local function check_server(status)
  if status.managed then
    health.info('Language server managed by your nvim-lspconfig setup')
  elseif status.custom then
    health.ok('The spock config has your own cmd function')
  elseif status.malformed then
    health.error(status.malformed)
  elseif status.problem then
    health.warn(
      status.problem .. '; Spock buffers get no diagnostics, hover or formatting',
      'Install a spock with `spock lsp` on PATH, or set vim.g.spock_lsp_cmd to its path'
    )
  else
    health.ok(('Language server: %s (%s)'):format(table.concat(status.command, ' '), status.path))
  end
end

local function check_buffers(status)
  if #status.buffers == 0 then
    health.info('No Spock buffer is open')
  end
  for _, buffer in ipairs(status.buffers) do
    local name = buffer.name ~= '' and buffer.name or ('buffer ' .. buffer.buf)
    if buffer.attached then
      health.ok(('LSP attached to %s (root %s)'):format(name, buffer.root_dir or '?'))
    else
      health.warn(('LSP not attached to %s%s'):format(name, buffer.reason and (': ' .. buffer.reason) or ''))
    end
  end
end

local function check_lsp()
  local status = require('spock.lsp').status()
  if not status.enabled then
    health.info('Language server disabled by vim.g.spock_lsp = false')
  else
    check_server(status)
  end
  check_buffers(status)
end

function M.check()
  health.start('spock.nvim')
  check_filetype()
  check_treesitter()
  health.start('spock lsp')
  check_lsp()
end

return M
