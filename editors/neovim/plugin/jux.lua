vim.api.nvim_create_user_command('JuxSync', function() require('jux').sync() end, {})
vim.api.nvim_create_user_command('JuxInfo', function() require('jux').info() end, {})
vim.api.nvim_create_user_command('JuxVerifyDigests', function(opts) require('jux').verify_command(opts.args) end, { nargs = 1 })
