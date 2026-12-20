# jux for Neovim

Requires Neovim 0.11 or later and `jux` on PATH. Add this directory to `runtimepath`, then call `vim.lsp.enable('jux')`, or `require('jux').setup({})` to override the standard configuration. Open a Java file in a jux, Maven, or Gradle project. Use `:JuxSync` to reload the project and `:JuxInfo` to inspect readiness and model gaps.

Rename prompts for server change annotations and checks unopened files locally against the server's SHA-256 snapshots immediately before applying. It also asks the server to verify the snapshots. `:JuxVerifyDigests {json}` runs the same checks for a JSON object mapping file URIs to digests. An external write after verification remains a filesystem race.
