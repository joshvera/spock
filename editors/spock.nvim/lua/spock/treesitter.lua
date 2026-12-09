-- Tree-sitter support for Spock buffers.
--
-- The grammar ships next to this plugin, in editors/tree-sitter-spock, and the
-- highlighting queries in this plugin's queries/spock. With nvim-treesitter (main
-- branch), the parser is built from that local grammar on first use and rebuilt when the
-- grammar changes, so the parser always matches the queries. Without a matching parser
-- the buffer keeps the regex syntax in syntax/spock.vim.
local M = {}

local uv = vim.uv or vim.loop

--- editors/spock.nvim, following symlinks so a linked install still finds the grammar.
local function plugin_dir()
  local file = debug.getinfo(1, 'S').source:sub(2)
  return vim.fn.fnamemodify(uv.fs_realpath(file) or file, ':p:h:h:h')
end

--- Whether Tree-sitter is enabled: set `vim.g.spock_treesitter = false` to keep regex syntax.
local function enabled()
  return vim.g.spock_treesitter ~= false
end

--- The grammar directory shipped with this plugin, or nil if the plugin was copied alone.
function M.grammar()
  local dir = vim.fn.fnamemodify(plugin_dir(), ':h') .. '/tree-sitter-spock'
  if vim.fn.filereadable(dir .. '/src/parser.c') == 1 then
    return dir
  end
end

local revisions = {}

--- Identifies the grammar's generated parser, so a parser built from an older grammar is
--- rebuilt rather than paired with newer queries.
function M.revision(grammar)
  if not revisions[grammar] then
    local sources = {}
    for _, name in ipairs({ 'parser.c', 'scanner.c' }) do
      local file = assert(io.open(grammar .. '/src/' .. name, 'rb'))
      sources[#sources + 1] = file:read('*a')
      file:close()
    end
    revisions[grammar] = vim.fn.sha256(table.concat(sources))
  end
  return revisions[grammar]
end

--- nvim-treesitter's main branch: the rewrite with `require('nvim-treesitter').install`.
local function nvim_treesitter_main()
  local ok, ts = pcall(require, 'nvim-treesitter')
  if ok and type(ts) == 'table' and type(ts.install) == 'function' then
    return ts
  end
end

--- Adds Spock to nvim-treesitter's parser table: `:TSInstall spock` and `:TSUpdate` then
--- build the local grammar. Works with nvim-treesitter's main and master branches.
function M.register_parser()
  local grammar = M.grammar()
  local ok, parsers = pcall(require, 'nvim-treesitter.parsers')
  if not grammar or not ok or type(parsers) ~= 'table' then
    return
  end
  if type(parsers.get_parser_configs) == 'function' then
    parsers.get_parser_configs().spock = {
      install_info = { url = grammar, files = { 'src/parser.c', 'src/scanner.c' } },
      filetype = 'spock',
    }
  else
    parsers.spock = { install_info = { path = grammar, revision = M.revision(grammar) } }
  end
end

--- Registers on nvim-treesitter's `User TSUpdate`, which its main branch fires whenever it
--- reloads the parser table. Also registers immediately for managers without that event.
function M.register()
  vim.api.nvim_create_autocmd('User', {
    group = vim.api.nvim_create_augroup('spock_treesitter', { clear = true }),
    pattern = 'TSUpdate',
    callback = M.register_parser,
  })
  M.register_parser()
end

--- The revision nvim-treesitter's main branch recorded when it built the installed parser.
local function installed_revision()
  local ok, config = pcall(require, 'nvim-treesitter.config')
  if not ok or type(config.get_install_dir) ~= 'function' then
    return nil
  end
  local file = io.open(config.get_install_dir('parser-info') .. '/spock.revision', 'r')
  if not file then
    return nil
  end
  local revision = file:read('*a')
  file:close()
  return revision
end

--- Whether a parser loads and the plugin's highlights query compiles against it. A parser
--- from elsewhere that doesn't match the queries is not used.
function M.usable()
  -- Neovim may cache the runtime glob before a first install creates parser/. Load the
  -- installed file explicitly so a cold install works in the same session.
  local opts = {}
  local configured, config = pcall(require, 'nvim-treesitter.config')
  if configured and type(config.get_install_dir) == 'function' then
    local path = config.get_install_dir('parser') .. '/spock.so'
    if vim.fn.filereadable(path) == 1 then
      opts.path = path
    end
  end
  local ok, added = pcall(vim.treesitter.language.add, 'spock', opts)
  if not ok or not added then
    return false
  end
  local queried, query = pcall(vim.treesitter.query.get, 'spock', 'highlights')
  return queried and query ~= nil
end

local function start(buf)
  if enabled() and vim.api.nvim_buf_is_valid(buf) and vim.bo[buf].filetype == 'spock' and M.usable() then
    if pcall(vim.treesitter.start, buf, 'spock') then
      vim.b[buf].spock_treesitter = true
    end
  end
end

local function start_all()
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(buf) and vim.bo[buf].filetype == 'spock' then
      start(buf)
    end
  end
end

local install = { running = false, failed = false }

--- Builds the parser in the background, then switches every open Spock buffer over.
local function install_parser(ts)
  if install.running or install.failed then
    return
  end
  if vim.fn.executable('tree-sitter') ~= 1 then
    install.failed = true
    return
  end
  install.running = true
  ts.install({ 'spock' }, { force = true }):await(function(err, ok)
    vim.schedule(function()
      install.running = false
      if err or not ok then
        install.failed = true
        vim.notify(
          'spock.nvim: building the Tree-sitter parser failed; using regex highlighting. See :checkhealth spock',
          vim.log.levels.WARN
        )
        return
      end
      start_all()
    end)
  end)
end

--- Called for each Spock buffer. Starts Tree-sitter highlighting with an up-to-date parser,
--- building it first through nvim-treesitter when needed.
function M.attach(buf)
  if not enabled() then
    return
  end
  vim.b[buf].undo_ftplugin = (vim.b[buf].undo_ftplugin or '')
    .. " | lua require('spock.treesitter').detach(vim.api.nvim_get_current_buf())"
  local grammar = M.grammar()
  M.register_parser()
  local ts = grammar and nvim_treesitter_main()
  if ts then
    if installed_revision() ~= M.revision(grammar) then
      install_parser(ts)
      return
    end
  end
  start(buf)
end

--- Stops Spock highlighting when the buffer changes filetype.
function M.detach(buf)
  if vim.b[buf].spock_treesitter then
    vim.b[buf].spock_treesitter = nil
    pcall(vim.treesitter.stop, buf)
  end
end

--- For :checkhealth spock.
function M.status()
  local grammar = M.grammar()
  return {
    enabled = enabled(),
    grammar = grammar,
    revision = grammar and M.revision(grammar),
    installed_revision = installed_revision(),
    nvim_treesitter = nvim_treesitter_main() ~= nil,
    tree_sitter_cli = vim.fn.executable('tree-sitter') == 1,
    usable = M.usable(),
    installing = install.running,
    failed = install.failed,
  }
end

return M
