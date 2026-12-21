-- Installs spock.nvim the way the README says, through lazy.nvim from a git repository,
-- optionally with nvim-treesitter, and reports what a Spock buffer ends up using,
-- including what `spock lsp` answers when config.lsp names a language-server case.
local config = vim.json.decode(table.concat(vim.fn.readfile(vim.env.SPOCK_EDITOR_TEST), '\n'))
local result = {}

local function finish(err)
  if err then
    result.error = err
  end
  vim.fn.writefile({ vim.json.encode(result) }, config.result)
  vim.cmd(err and 'cquit 1' or 'qa!')
end

local function captures(buf)
  local found = {}
  for _, probe in ipairs(config.probes or {}) do
    local names = {}
    for _, capture in ipairs(vim.treesitter.get_captures_at_pos(buf, probe.line - 1, probe.byteColumn)) do
      names[#names + 1] = capture.capture
    end
    found[#found + 1] = names
  end
  return found
end

local function errors(buf)
  local tree = vim.treesitter.get_parser(buf, 'spock'):parse()[1]
  return tree:root():has_error()
end

local function wait_for_treesitter(buf)
  return vim.wait(30000, function()
    return vim.b[buf].spock_treesitter == true
  end, 100)
end

local function checkhealth()
  vim.cmd('checkhealth spock')
  local text = table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\n')
  vim.cmd('bwipeout!')
  return text
end

--- What a user may have set up before spock.nvim loads.
local function user_lsp_setup()
  if config.lsp == 'disabled' then
    vim.g.spock_lsp = false
  elseif config.lsp == 'command' then
    vim.g.spock_lsp_cmd = config.spock
  elseif config.lsp == 'command-list' then
    vim.g.spock_lsp_cmd = { config.spock, 'lsp' }
  elseif config.lsp == 'lspconfig' then
    vim.opt.runtimepath:prepend(config.lspconfig)
    local configs = require('lspconfig.configs')
    configs.spock = {
      default_config = { cmd = { config.spock, 'lsp' }, filetypes = { 'spock' },
        root_dir = function() return config.user_root end },
    }
    configs.spock.setup({})
  elseif config.lsp == 'user-config' then
    vim.lsp.config('spock', { cmd = { config.spock, 'lsp' } })
  elseif config.lsp == 'user-start' then
    vim.api.nvim_create_autocmd('FileType', {
      pattern = 'spock',
      callback = function()
        vim.lsp.start({ name = 'spock', cmd = { config.spock, 'lsp' }, root_dir = config.user_root })
      end,
    })
  end
end

local ok, err = xpcall(function()
  vim.opt.runtimepath:prepend(config.lazy)
  user_lsp_setup()
  -- Neovim before 0.11 has no vim.lsp.enable: hide it while the plugin loads.
  local enable = vim.lsp.enable
  if config.lsp == 'fallback' then vim.lsp.enable = nil end
  local spec = assert(loadfile(config.spec))()
  spec[1][1] = nil
  spec[1].url = 'file://' .. config.repo
  spec[1].name = 'spock'
  vim.g.spock_treesitter = config.enabled
  if config.treesitter then
    spec[#spec + 1] = {
      dir = config.treesitter,
      name = 'nvim-treesitter',
      lazy = false,
      config = function()
        require('nvim-treesitter').setup({ install_dir = config.root .. '/site' })
      end,
    }
  end
  require('lazy').setup(spec, {
    root = config.root .. '/lazy',
    lockfile = config.root .. '/lazy-lock.json',
    install = { missing = true },
    checker = { enabled = false },
    change_detection = { enabled = false },
    readme = { enabled = false },
  })
  vim.lsp.enable = enable
  vim.cmd('filetype plugin on')
  vim.cmd('syntax enable')
  local plugin = require('lazy.core.config').plugins.spock
  result.cloned = plugin ~= nil and vim.fn.isdirectory(plugin.dir .. '/.git') == 1
  assert(result.cloned, 'lazy.nvim must fetch the plugin from the documented spec')
  if config.path then vim.env.PATH = config.path end

  vim.cmd('edit ' .. vim.fn.fnameescape(config.fixture))
  local buf = vim.api.nvim_get_current_buf()
  result.filetype = vim.bo.filetype
  result.commentstring = vim.bo.commentstring
  assert(result.filetype == 'spock', '*.spock must be detected')
  assert(result.commentstring == '// %s', 'buffer-local comments must load')

  if config.expect_treesitter then
    result.treesitter = wait_for_treesitter(buf)
    assert(result.treesitter, 'cold install must attach in this session')
    result.highlighter = vim.treesitter.highlighter.active[buf] ~= nil
    result.status = require('spock.treesitter').status()
    local query_ok, query = pcall(vim.treesitter.query.get, 'spock', 'highlights')
    result.query_ok = query_ok
    result.query_error = not query_ok and tostring(query) or nil
    result.query_files = vim.api.nvim_get_runtime_file('queries/spock/highlights.scm', true)
    result.has_error = errors(buf)
    result.original_indentexpr = vim.bo[buf].indentexpr
    result.original_foldmethod = vim.wo.foldmethod
    local folds = vim.treesitter.query.get('spock', 'folds')
    local tree = vim.treesitter.get_parser(buf, 'spock'):parse()[1]
    result.folds = 0
    for _ in folds:iter_captures(tree:root(), buf) do result.folds = result.folds + 1 end
    vim.bo[buf].expandtab = true
    vim.bo[buf].shiftwidth = 4
    vim.bo[buf].indentexpr = "v:lua.require'nvim-treesitter'.indentexpr()"
    vim.cmd('normal! gg=G')
    result.indentation = vim.fn.indent(config.indent_line)
    result.captures = captures(buf)
    local spock = require('spock.treesitter')
    local status = spock.status()
    result.revision_matches = status.installed_revision == status.revision
    result.health = checkhealth()

    -- A parser built from an older grammar is rebuilt on the next Spock buffer.
    vim.fn.writefile({ 'stale' }, config.root .. '/site/parser-info/spock.revision', 'b')
    vim.cmd('edit ' .. vim.fn.fnameescape(config.second))
    local second = vim.api.nvim_get_current_buf()
    result.rebuilt = wait_for_treesitter(second)
      and spock.status().installed_revision == status.revision

    vim.bo[second].filetype = 'text'
    result.stops_on_filetype_change = vim.treesitter.highlighter.active[second] == nil
      and vim.b[second].spock_treesitter == nil
  else
    if config.treesitter and config.enabled ~= false and config.compiler_failure then
      assert(vim.wait(30000, function()
        return require('spock.treesitter').status().failed
      end, 50), 'compiler failure must settle without hanging the buffer')
    end
    result.status = require('spock.treesitter').status()
    result.treesitter = vim.b[buf].spock_treesitter == true
    result.syntax = vim.b[buf].current_syntax
    result.health = checkhealth()
    if config.recover then
      vim.env.PATH = config.original_path
      vim.env.CC = config.original_cc
      assert(require('nvim-treesitter').install({ 'spock' }, { force = true }):wait(30000), 'manual retry must build after prerequisites are fixed')
      vim.cmd('edit ' .. vim.fn.fnameescape(config.second))
      result.recovered = wait_for_treesitter(vim.api.nvim_get_current_buf())
    end
  end
  if config.lsp then
    vim.api.nvim_set_current_buf(buf)
    result.lsp = dofile(config.lsp_checks)(config, buf, checkhealth)
  end
  result.plugin_clean = vim.fn.system({ 'git', '-C', plugin.dir, 'status', '--porcelain' }) == ''
end, debug.traceback)
finish(not ok and err or nil)
