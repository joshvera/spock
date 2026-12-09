-- Language-server checks for test/lazy.lua: what a Spock buffer gets from `spock lsp`
-- through spock.nvim, Neovim's own client and the real server. Returns a function of the
-- test config and the fixture buffer that reports what it saw.

local function spock_clients(buf)
  return vim.lsp.get_clients({ bufnr = buf, name = 'spock' })
end

local function messages()
  return vim.fn.execute('messages')
end

local function wait(ms, predicate)
  return vim.wait(ms, predicate, 50)
end

local function find(buf, text)
  for row, line in ipairs(vim.api.nvim_buf_get_lines(buf, 0, -1, false)) do
    local column = line:find(text, 1, true)
    if column then
      return row - 1, column - 1
    end
  end
  error('fixture has no ' .. text)
end

local function replace(buf, from, to)
  local row = find(buf, from)
  local line = vim.api.nvim_buf_get_lines(buf, row, row + 1, false)[1]
  vim.api.nvim_buf_set_lines(buf, row, row + 1, false, { (line:gsub(vim.pesc(from), to)) })
end

local function diagnostics(buf)
  local found = {}
  for _, d in ipairs(vim.diagnostic.get(buf)) do
    found[#found + 1] = { message = d.message, line = d.lnum, source = d.source }
  end
  return found
end

--- The text of the float vim.lsp.buf.hover() opens over `text`, or nil.
local function hover(buf, text)
  local row, column = find(buf, text)
  vim.api.nvim_win_set_cursor(0, { row + 1, column })
  vim.lsp.buf.hover()
  local float
  wait(10000, function()
    for _, win in ipairs(vim.api.nvim_list_wins()) do
      if vim.api.nvim_win_get_config(win).relative ~= '' then
        float = win
        return true
      end
    end
  end)
  if not float then
    return nil
  end
  local lines = vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(float), 0, -1, false)
  vim.api.nvim_win_close(float, true)
  return table.concat(lines, '\n')
end

local function inlay_hints(buf)
  vim.lsp.inlay_hint.enable(true, { bufnr = buf })
  local labels = {}
  wait(10000, function()
    labels = {}
    for _, item in ipairs(vim.lsp.inlay_hint.get({ bufnr = buf })) do
      local label = item.inlay_hint.label
      if type(label) == 'table' then
        label = table.concat(vim.tbl_map(function(part) return part.value end, label))
      end
      labels[#labels + 1] = label
    end
    return #labels > 0
  end)
  return labels
end

local function definition_line(buf, client, text)
  local row, column = find(buf, text)
  local response = client:request_sync('textDocument/definition', {
    textDocument = { uri = vim.uri_from_bufnr(buf) },
    position = { line = row, character = column },
  }, 10000, buf)
  local result = response and response.result
  local location = result and (result[1] or result)
  return location and location.range and location.range.start.line
end

local function format(buf)
  replace(buf, 'const LIMIT: Int = 3;', 'const   LIMIT : Int=3;')
  vim.lsp.buf.format({ bufnr = buf, async = false, timeout_ms = 10000 })
  return table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), '\n') .. '\n'
end

--- The full session: a type error, its fix, hover, inlay hints, definition and formatting.
local function serve(config, buf, result)
  result.attached = wait(15000, function() return #spock_clients(buf) > 0 end)
  assert(result.attached, 'spock lsp must attach to the Spock buffer')
  local client = spock_clients(buf)[1]
  result.clients = #vim.lsp.get_clients({ name = 'spock' })
  result.root_dir = client.config.root_dir
  result.cmd = type(client.config.cmd) == 'table' and client.config.cmd or 'function'

  wait(15000, function() return #vim.diagnostic.get(buf) > 0 end)
  result.diagnostics = diagnostics(buf)
  if config.lsp ~= 'server' then
    return
  end

  replace(buf, 'count: true', 'count: bumped')
  result.cleared = wait(15000, function() return #vim.diagnostic.get(buf) == 0 end)
  result.hover = hover(buf, 'bumped <=')
  result.inlay_hints = inlay_hints(buf)
  result.definition_line = definition_line(buf, client, 'LIMIT;')
  result.formatted = format(buf)
end

--- Waits long enough for a client that would start to have started.
local function settle(buf, result)
  wait(1500, function() return #spock_clients(buf) > 0 end)
  result.attached = #spock_clients(buf) > 0
  result.clients = #vim.lsp.get_clients({ name = 'spock' })
end

return function(config, buf, checkhealth)
  local result = {}
  for _, probe in ipairs(config.root_probes or {}) do
    assert(require('spock.lsp').root_dir(probe[1]) == probe[2], 'wrong root for ' .. probe[1])
  end
  if config.lsp_expect_client then
    serve(config, buf, result)
  else
    settle(buf, result)
  end
  result.status = require('spock.lsp').status()
  result.health = checkhealth()
  result.errmsg = vim.v.errmsg
  result.messages = messages()
  return result
end
