# jux for Zed

Install `jux` separately, then use **zed: install dev extension** and select this directory. The extension finds `jux` on the worktree PATH; alternatively set `lsp.jux.binary.path` in Zed settings. Configure `lsp.jux.initialization_options` and `lsp.jux.settings` as needed.

Zed's extension API does not expose rename-edit interception or client-side digest verification. The server therefore refuses edits to unopened files unless the client advertises change-annotation support; use an editor with the jux verification integration when client-side snapshot verification is required.
