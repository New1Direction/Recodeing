local plugin_root = assert(vim.env.RECODE_TEST_PLUGIN)
if vim.fn.has("nvim-0.11") == 0 then
  print("Neovim launcher test skipped: Neovim 0.11 or newer is required")
  return
end
vim.opt.runtimepath:append(plugin_root)
vim.cmd("runtime plugin/recode.lua")
assert(vim.fn.exists(":Recode") == 2)
assert(vim.fn.exists(":RecodeDashboard") == 2)
assert(vim.fn.exists(":RecodeDemo") == 2)

local directory = vim.fn.tempname() .. " recode test"
vim.fn.mkdir(directory, "p")
local executable = directory .. "/fake recode"
local output = directory .. "/arguments"
vim.fn.writefile({ "#!/bin/sh", 'printf "%s\\n" "$PWD" "$@" > "$RECODE_TEST_OUTPUT"' }, executable)
vim.fn.setfperm(executable, "rwx------")
vim.env.RECODE_TEST_OUTPUT = output
vim.cmd.cd(vim.fn.fnameescape(directory))
local recode = require("recode")
recode.setup({ executable = executable, provider = "local", model = "example model" })
local dashboard = assert(recode.open_dashboard())
assert(vim.fn.jobwait({ dashboard }, 5000)[1] == 0)
local args = vim.fn.readfile(output)
assert(vim.deep_equal(args, { directory, "dashboard", "--provider", "local", "--model", "example model" }), vim.inspect(args))
local terminal = assert(recode.open_terminal())
assert(vim.fn.jobwait({ terminal }, 5000)[1] == 0)
args = vim.fn.readfile(output)
assert(vim.deep_equal(args, { directory, "--gate", "ask", "--booth", "required", "--provider", "local", "--model", "example model" }), vim.inspect(args))
local demo = assert(recode.open_demo())
assert(vim.fn.jobwait({ demo }, 5000)[1] == 0)
args = vim.fn.readfile(output)
assert(vim.deep_equal(args, { directory, "dashboard", "--demo" }), vim.inspect(args))
recode.setup({ provider = "unsupported" })
assert(recode.open_dashboard() == nil)
vim.fn.delete(directory, "rf")
print("Neovim launcher checks passed")
