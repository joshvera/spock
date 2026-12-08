local config = vim.json.decode(table.concat(vim.fn.readfile(vim.env.SPOCK_EDITOR_TEST), "\n"))
vim.opt.runtimepath:prepend(config.plugin)
vim.cmd("filetype plugin on")
vim.cmd("syntax enable")
-- Syntax boundaries follow Spock even when word-motion preferences differ.
vim.opt.iskeyword:remove("_")
vim.opt.iskeyword:append("-")
vim.cmd("edit " .. vim.fn.fnameescape(config.fixture))

assert(vim.bo.filetype == "spock", "existing .spock files must be detected")
assert(vim.bo.commentstring == "// %s", "Spock line-comment support must be buffer-local")
local groups = {}
for _, probe in ipairs(config.probes) do
  groups[#groups + 1] = vim.fn.synIDattr(vim.fn.synID(probe.line, probe.byteColumn + 1, 1), "name")
end
vim.cmd("edit " .. vim.fn.fnameescape(config.new_file))
assert(vim.bo.filetype == "spock", "new .spock files must be detected")
assert(vim.bo.commentstring == "// %s")
vim.bo.filetype = "text"
assert(vim.bo.commentstring ~= "// %s", "switching filetypes must undo the Spock settings")
vim.fn.writefile({ vim.json.encode(groups) }, config.result)
vim.cmd("qa!")
