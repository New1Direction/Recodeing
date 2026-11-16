if vim.g.loaded_recodeing then return end
vim.g.loaded_recodeing = true

vim.api.nvim_create_user_command("RecodeDashboard", function()
  require("recode").open_dashboard()
end, { desc = "Open the Recodeing live dashboard" })

vim.api.nvim_create_user_command("Recode", function()
  require("recode").open_terminal()
end, { desc = "Open a Recodeing agent terminal" })

vim.api.nvim_create_user_command("RecodeDemo", function()
  require("recode").open_demo()
end, { desc = "Try the Recodeing offline demo" })
