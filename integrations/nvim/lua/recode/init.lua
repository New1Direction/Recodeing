local M = {}

local settings = { executable = "recode", provider = "anthropic", model = "", pair = "" }
local providers = {
  anthropic = true,
  ["claude-agent"] = true,
  chatgpt = true,
  openai = true,
  gemini = true,
  ["gemini-agent"] = true,
  openrouter = true,
  ["local"] = true,
}
local pairs_set = { [""] = true, ["opus+neon"] = true, ["neon+opus"] = true }

local function valid_string(value)
  return type(value) == "string" and not value:find("[%c]")
end

--- Configure the executable, provider, model, and optionally two models together (`pair`) for new local sessions.
function M.setup(options)
  options = options or {}
  for _, key in ipairs({ "executable", "provider", "model", "pair" }) do
    if options[key] ~= nil then settings[key] = options[key] end
  end
end

local function launch(mode)
  if not valid_string(settings.executable) or settings.executable:match("^%s*$")
    or (mode ~= "demo" and (not valid_string(settings.pair) or not pairs_set[settings.pair]
    or (settings.pair == "" and (not valid_string(settings.provider) or not providers[settings.provider]))
    or not valid_string(settings.model))) then
    vim.notify("Recodeing: check executable, provider, model, and pair settings.", vim.log.levels.ERROR)
    return nil
  end
  local argv = { settings.executable }
  if mode == "demo" then
    vim.list_extend(argv, { "dashboard", "--demo" })
  elseif mode == "dashboard" then
    table.insert(argv, "dashboard")
  else
    vim.list_extend(argv, { "--gate", "ask", "--booth", "required" })
  end
  if mode ~= "demo" then
    if settings.pair ~= "" then
      vim.list_extend(argv, { "--pair", settings.pair })
    else
      vim.list_extend(argv, { "--provider", settings.provider })
      if not settings.model:match("^%s*$") then
        vim.list_extend(argv, { "--model", settings.model })
      end
    end
  end
  local project = vim.fn.getcwd()
  vim.cmd("botright 15new")
  local ok, job = pcall(vim.fn.jobstart, argv, { cwd = project, term = true })
  if not ok or type(job) ~= "number" or job <= 0 then
    vim.notify("Recodeing: could not start the configured executable.", vim.log.levels.ERROR)
    return nil
  end
  vim.cmd("startinsert")
  if mode == "dashboard" or mode == "demo" then
    vim.notify("Open the private dashboard link printed in this terminal. Keep it open.")
  end
  return job
end

--- Start a local, single-use dashboard for the current working directory.
function M.open_dashboard() return launch("dashboard") end

--- Start the agent in a terminal with explicit approval and required command sandbox.
function M.open_terminal() return launch("terminal") end

--- Start the self-contained scripted demonstration.
function M.open_demo() return launch("demo") end

return M
