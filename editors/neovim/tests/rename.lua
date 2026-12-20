-- Run from the repository root: nvim --headless -u NONE -l editors/neovim/tests/rename.lua
vim.opt.runtimepath:prepend('editors/neovim')
local jux = require('jux')
local path = vim.fn.tempname()
local uri = vim.uri_from_fname(path)
local function write(value)
  local file = assert(io.open(path, 'wb'))
  file:write(value)
  file:close()
end
write('class A {}')
local digest = vim.fn.sha256('class A {}')
local edit = {
  changes = { [uri] = {} },
  changeAnnotations = { a = { label = 'Rename', needsConfirmation = true } },
  experimental = { expectedDigests = { [uri] = digest } },
}
local applied = 0
local messages = {}
local client = { offset_encoding = 'utf-16', request = function(_, _, _, callback) callback(nil, true); return true end }
vim.lsp.get_client_by_id = function() return client end
vim.lsp.util.apply_workspace_edit = function() applied = applied + 1 end
vim.notify = function(message) table.insert(messages, message) end
vim.ui.select = function(_, _, callback) callback('Cancel') end
jux.rename_handler(nil, edit, { client_id = 1 })
assert(applied == 0, 'cancelled rename must not apply')
vim.ui.select = function(_, _, callback) callback('Apply') end
jux.rename_handler(nil, edit, { client_id = 1 })
assert(applied == 1, 'matching snapshot should apply')
write('class Changed {}')
jux.rename_handler(nil, edit, { client_id = 1 })
assert(applied == 1, 'changed unopened file must not apply')
assert(messages[#messages]:match('changed on disk'), 'changed file should be reported')
os.remove(path)
