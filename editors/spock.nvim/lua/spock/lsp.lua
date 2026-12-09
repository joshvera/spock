-- Starts `spock lsp` (RFD0023) for Spock buffers with Neovim's built-in LSP client.
--
-- Neovim 0.11+ gets the server as the `spock` config in this plugin's lsp/spock.lua, which
-- has the lowest precedence: `vim.lsp.config('spock', { ... })` and after/lsp/spock.lua
-- override any field. Older Neovim gets a FileType autocmd that calls vim.lsp.start.
--
-- A buffer gets no client, and no error, when the command isn't executable,
-- when `vim.g.spock_lsp = false`, or when another client named `spock` (for
-- example the user's own vim.lsp.start or nvim-lspconfig setup) is already attached to it.
-- :checkhealth spock says which.
local M = {}

M.name = 'spock'

local uv = vim.uv or vim.loop

--- Whether the server may start: set `vim.g.spock_lsp = false` to opt out.
function M.enabled()
  return vim.g.spock_lsp ~= false
end

--- Whether this Neovim has vim.lsp.config and vim.lsp.enable (0.11+).
local function has_config_api()
  return type(vim.lsp.config) == 'table' and type(vim.lsp.enable) == 'function'
end

local function is_string_list(value)
  if type(value) ~= 'table' or #value == 0 then
    return false
  end
  for _, item in ipairs(value) do
    if type(item) ~= 'string' or item == '' then
      return false
    end
  end
  return true
end

--- The command this plugin starts: `vim.g.spock_lsp_cmd`, which is either a full command
--- list such as `{ "/opt/spock/bin/spock", "lsp" }` or the path of a `spock` executable
--- (which gets `lsp` appended), or `spock lsp` from PATH.
--- Returns nil and the reason when the option is malformed.
function M.command()
  local option = vim.g.spock_lsp_cmd
  if option == nil then
    return { 'spock', 'lsp' }
  end
  if type(option) == 'string' and option ~= '' then
    return { option, 'lsp' }
  end
  if is_string_list(option) then
    return vim.deepcopy(option)
  end
  return nil, 'vim.g.spock_lsp_cmd must be the path of spock or a list such as { "spock", "lsp" }'
end

local start_rpc

--- How a new client starts. The user's `cmd` from vim.lsp.config wins over this plugin's
--- command: a list is a program, which must be executable; a function of the user's own is
--- trusted as is. Returns `{ command = list }` or `{ custom = true }`, or nil and why.
function M.launch()
  if has_config_api() then
    local config = vim.lsp.config[M.name]
    local cmd = config and config.cmd
    if is_string_list(cmd) then
      return { command = cmd }
    end
    if type(cmd) == 'function' and cmd ~= start_rpc then
      return { custom = true }
    end
  end
  local command, malformed = M.command()
  if not command then
    return nil, malformed
  end
  return { command = command }
end

--- Whether `command` names a program Neovim can run.
local function executable(command)
  return vim.fn.executable(command[1]) == 1
end

-- A legacy nvim-lspconfig setup may start asynchronously, after our FileType callback.
-- Leave it entirely in charge rather than racing it to attach a second client.
local function managed_by_lspconfig()
  local configs = package.loaded['lspconfig.configs']
  local spock = configs and rawget(configs, M.name)
  return spock ~= nil and spock.manager ~= nil
end

--- Why `launch` cannot start a server, or nil when it can.
local function unusable(launch)
  local command = launch.command
  if not command then
    return nil
  end
  if not executable(command) then
    return command[1] .. ' is not executable'
  end
end

local function is_directory(path)
  local stat = uv.fs_stat(path)
  return stat ~= nil and stat.type == 'directory'
end

--- The workspace root for a file: the nearest directory, starting at the file's own, that
--- contains a `spec/` directory or `.git`; otherwise the file's directory. This only groups
--- buffers into one server: each file's import root is still the one `spock check` infers.
function M.root_dir(file)
  local dir = vim.fs.dirname(vim.fs.normalize(vim.fn.fnamemodify(file, ':p')))
  local candidate = dir
  while candidate do
    if is_directory(candidate .. '/spec') or uv.fs_stat(candidate .. '/.git') then
      return candidate
    end
    local parent = vim.fs.dirname(candidate)
    candidate = parent ~= candidate and parent or nil
  end
  return dir
end

local function get_clients(filter)
  if vim.lsp.get_clients then
    return vim.lsp.get_clients(filter)
  end
  return vim.lsp.get_active_clients(filter)
end

--- Clients named `spock` attached to `buf`, including ones still initializing.
function M.clients(buf)
  return get_clients({ bufnr = buf, name = M.name, _uninitialized = true })
end

--- The root to start a client for `buf` with, or nil and why not.
function M.startable_root(buf)
  if not M.enabled() then
    return nil, 'disabled by vim.g.spock_lsp = false'
  end
  if managed_by_lspconfig() then
    return nil, 'managed by your nvim-lspconfig setup'
  end
  if not vim.api.nvim_buf_is_valid(buf) or vim.bo[buf].filetype ~= 'spock' then
    return nil, 'not a Spock buffer'
  end
  local file = vim.api.nvim_buf_get_name(buf)
  if file == '' or vim.bo[buf].buftype ~= '' then
    return nil, 'the buffer is not a file'
  end
  local launch, malformed = M.launch()
  if not launch then
    return nil, malformed
  end
  local problem = unusable(launch)
  if problem then
    return nil, problem
  end
  if #M.clients(buf) > 0 then
    return nil, 'a spock client is already attached'
  end
  return M.root_dir(file)
end

--- vim.lsp's root_dir hook. Decides on the next tick, so a `spock` client that another
--- FileType handler starts for this buffer is seen and not duplicated.
local function decide_root(buf, on_dir)
  vim.schedule(function()
    local root = M.startable_root(buf)
    if root then
      on_dir(root)
    end
  end)
end

--- Starts this plugin's command. `config` is nil on Neovim versions that pass only the
--- dispatchers.
function start_rpc(dispatchers, config)
  local command = assert(M.command())
  config = config or {}
  return vim.lsp.rpc.start(command, dispatchers, {
    cwd = config.cmd_cwd,
    env = config.cmd_env,
    detached = config.detached,
  })
end

--- The default `spock` config, returned by lsp/spock.lua (Neovim 0.11+).
function M.config()
  return {
    cmd = start_rpc,
    filetypes = { 'spock' },
    root_dir = decide_root,
  }
end

--- Neovim before 0.11: starts or reuses a client for `buf`.
local function start_legacy(buf)
  vim.schedule(function()
    local root = M.startable_root(buf)
    if not root then
      return
    end
    vim.api.nvim_buf_call(buf, function()
      vim.lsp.start({ name = M.name, cmd = assert(M.command()), root_dir = root })
    end)
  end)
end

--- Called once when the plugin loads.
function M.setup()
  if not M.enabled() or not vim.lsp or managed_by_lspconfig() then
    return
  end
  if has_config_api() then
    vim.lsp.enable(M.name)
    return
  end
  if type(vim.lsp.start) ~= 'function' then
    return
  end
  vim.api.nvim_create_autocmd('FileType', {
    group = vim.api.nvim_create_augroup('spock_lsp', { clear = true }),
    pattern = 'spock',
    callback = function(event)
      start_legacy(event.buf)
    end,
  })
end

--- For :checkhealth spock.
function M.status()
  local launch, malformed = M.launch()
  local command = launch and launch.command
  local buffers = {}
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(buf) and vim.bo[buf].filetype == 'spock' then
      local attached = M.clients(buf)[1]
      local _, reason = M.startable_root(buf)
      buffers[#buffers + 1] = {
        buf = buf,
        name = vim.api.nvim_buf_get_name(buf),
        attached = attached ~= nil,
        root_dir = attached and attached.config.root_dir or nil,
        reason = not attached and reason or nil,
      }
    end
  end
  return {
    enabled = M.enabled(),
    managed = managed_by_lspconfig(),
    config_api = has_config_api(),
    command = command,
    custom = launch ~= nil and launch.custom == true,
    malformed = malformed,
    problem = launch and unusable(launch) or nil,
    path = command and vim.fn.exepath(command[1]) or nil,
    clients = #get_clients({ name = M.name }),
    buffers = buffers,
  }
end

return M
