local M = {}
local statuses = {}

local function report(message, level)
  vim.notify('jux: ' .. message, level or vim.log.levels.ERROR)
end

local function client_for_buffer()
  return vim.lsp.get_clients({ bufnr = 0, name = 'jux' })[1]
end

local function read_file(uri)
  local ok, path = pcall(vim.uri_to_fname, uri)
  if not ok or not uri:match('^file:') then return nil, 'not a local file: ' .. uri end
  local fd, err = vim.uv.fs_open(path, 'r', 438)
  if not fd then return nil, err end
  local stat, stat_err = vim.uv.fs_fstat(fd)
  if not stat then vim.uv.fs_close(fd); return nil, stat_err end
  local data, read_err = vim.uv.fs_read(fd, stat.size, 0)
  vim.uv.fs_close(fd)
  if not data then return nil, read_err end
  return data
end

local function open_uri(uri)
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(buf) and vim.uri_from_bufnr(buf) == uri then return buf end
  end
end

local function check_versions(edit, digests)
  local targets, versions = {}, {}
  for uri in pairs(edit.changes or {}) do targets[uri] = true end
  for _, change in ipairs(edit.documentChanges or {}) do
    if change.textDocument then
      local doc = change.textDocument
      targets[doc.uri] = true
      local version = doc.version or vim.NIL
      if versions[doc.uri] ~= nil and versions[doc.uri] ~= version then
        return false, 'conflicting versions for ' .. doc.uri
      end
      versions[doc.uri] = version
    elseif change.kind == 'rename' then
      targets[change.oldUri] = true
    else
      return false, 'rename contains unsupported resource operations'
    end
  end
  for uri in pairs(targets) do
    local buf = open_uri(uri)
    local expected = versions[uri]
    if expected ~= nil and expected ~= vim.NIL then
      if not buf or vim.lsp.util.buf_versions[buf] ~= expected then
        return false, 'open document version changed for ' .. uri
      end
    else
      if buf then return false, 'open document has no snapshot version for ' .. uri end
      if not digests[uri] then return false, 'missing snapshot digest for ' .. uri end
    end
  end
  return true
end

local function check_digests(digests)
  for uri, expected in pairs(digests) do
    if type(expected) ~= 'string' or #expected ~= 64 or not expected:match('^[0-9a-f]+$') then
      return false, 'invalid snapshot digest for ' .. uri
    end
    local data, err = read_file(uri)
    if not data then return false, ('cannot read %s: %s'):format(uri, err or 'unknown error') end
    if vim.fn.sha256(data) ~= expected then return false, uri .. ' changed on disk' end
  end
  return true
end

-- Ask the server as well as reading the files locally, immediately before applying.
function M.verify_digests(client, digests, done)
  if not next(digests) then done(true); return end
  local sent = client:request('workspace/executeCommand', {
    command = 'jux.verifyUnopenedDigests', arguments = { digests },
  }, function(err, result)
    if err or result ~= true then done(false, err and err.message or 'server could not verify snapshots'); return end
    done(check_digests(digests))
  end)
  if not sent then done(false, 'could not request snapshot verification') end
end

function M.rename_handler(err, edit, ctx)
  if err then report(err.message or tostring(err)); return end
  if not edit then return end
  local client = vim.lsp.get_client_by_id(ctx.client_id)
  if not client then report('language server disconnected'); return end
  local digests = edit.experimental and edit.experimental.expectedDigests or {}
  if type(digests) ~= 'table' then report('invalid snapshot metadata'); return end
  local valid, reason = check_versions(edit, digests)
  if not valid then report('rename aborted: ' .. reason); return end
  local confirmations = {}
  for _, annotation in pairs(edit.changeAnnotations or {}) do
    if annotation.needsConfirmation then
      table.insert(confirmations, annotation.label .. (annotation.description and (': ' .. annotation.description) or ''))
    end
  end
  local function apply()
    M.verify_digests(client, digests, function(ok, reason)
      if not ok then report('rename aborted: ' .. (reason or 'verification failed')); return end
      local current, changed = check_versions(edit, digests)
      if not current then report('rename aborted: ' .. changed); return end
      vim.lsp.util.apply_workspace_edit(edit, client.offset_encoding)
    end)
  end
  if #confirmations == 0 then apply(); return end
  table.sort(confirmations)
  vim.ui.select({ 'Cancel', 'Apply' }, { prompt = 'Confirm jux rename:\n' .. table.concat(confirmations, '\n') }, function(choice)
    if choice == 'Apply' then apply() end
  end)
end

function M.status_handler(result, ctx)
  statuses[ctx.client_id] = result
  if result and result.gaps and #result.gaps > 0 then
    report((result.stage or 'Unknown') .. ': ' .. table.concat(result.gaps, '; '), vim.log.levels.WARN)
  end
end

function M.setup(opts)
  vim.lsp.config('jux', opts or {})
  vim.lsp.enable('jux')
end

function M.sync()
  local client = client_for_buffer()
  if not client then report('no active jux client'); return end
  client:request('workspace/executeCommand', { command = 'jux.syncProject', arguments = {} }, function(err)
    if err then report(err.message or tostring(err)) end
  end)
end

function M.info()
  local client = client_for_buffer()
  if not client then report('no active jux client'); return end
  local status = statuses[client.id]
  report(status and vim.inspect(status) or 'waiting for workspace status', vim.log.levels.INFO)
end

function M.verify_command(json)
  local client = client_for_buffer()
  if not client then report('no active jux client'); return end
  local ok, digests = pcall(vim.json.decode, json)
  if not ok or type(digests) ~= 'table' then report('expected a JSON object mapping file URIs to SHA-256 digests'); return end
  M.verify_digests(client, digests, function(valid, reason)
    if valid then report('snapshots verified', vim.log.levels.INFO) else report(reason or 'verification failed') end
  end)
end

return M
