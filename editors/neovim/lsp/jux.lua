local capabilities = vim.lsp.protocol.make_client_capabilities()
capabilities.workspace.workspaceEdit.changeAnnotationSupport = { groupsOnLabel = true }

return {
  cmd = { 'jux', 'lsp', '--stdio' },
  filetypes = { 'java' },
  root_markers = { 'jux.toml', 'jux-project.json', 'pom.xml', 'settings.gradle', 'settings.gradle.kts', 'build.gradle', 'build.gradle.kts', '.git' },
  capabilities = capabilities,
  handlers = {
    ['textDocument/rename'] = function(err, result, ctx)
      require('jux').rename_handler(err, result, ctx)
    end,
    ['jux/status'] = function(_, result, ctx)
      require('jux').status_handler(result, ctx)
    end,
  },
}
