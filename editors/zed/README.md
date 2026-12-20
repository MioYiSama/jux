# jux for Zed

Install `jux` separately, then use **zed: install dev extension** and select this directory. The extension finds `jux` on the worktree PATH; alternatively set `lsp.jux.binary.path` in Zed settings. Configure `lsp.jux.initialization_options` and `lsp.jux.settings` as needed.

This extension defines the Java language, bundles the tree-sitter-java grammar and queries, and registers the `jux` language server. Do not install Zed's separate Java extension alongside it; if it was already installed, uninstall it (or select only `jux` via `languages.Java.language_servers`) and rebuild this extension.

Zed's extension API does not expose rename-edit interception or client-side digest verification. The server therefore refuses edits to unopened files unless the client advertises change-annotation support; use an editor with the jux verification integration when client-side snapshot verification is required.
