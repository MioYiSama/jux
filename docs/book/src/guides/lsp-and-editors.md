# LSP and Editors

jux provides a native Java language server (`jux lsp`) along with thin adapter extensions for VS Code, Zed, and Neovim. The language server shares the same semantic engine and fix logic as `jux check`, keeping the diagnostic set, rule codes, and fix results consistent.

## Starting the Language Server

```sh
jux lsp
jux lsp --stdio
jux lsp --listen 127.0.0.1:9257
jux lsp --connect 127.0.0.1:9257
jux lsp --project path/to/jux-project.json
jux lsp --jdk temurin-21
jux lsp --auto-sync
```

| Flag | Description |
| :--- | :--- |
| `--stdio` | Use standard input/output (default). Mutually exclusive with `--listen` / `--connect`. |
| `--listen <ADDR>` | Listen on a TCP address and wait for a client connection. |
| `--connect <ADDR>` | Actively connect to a client at the given TCP address. |
| `--project <PATH>` | Read an explicit `jux-project.json` project model. |
| `--jdk <SPEC_OR_PATH>` | Select a JDK installation or home directory. |
| `--auto-sync` | Run the project build tool to sync the model during initialization. |

TCP connections have **no authentication** and should only be used in trusted environments (such as local debugging); use stdio for everyday editor integration.

The server automatically detects `jux.toml`, Maven, and Gradle projects, and prefers reading a `jux-project.json` file in the workspace when present. By default, it only performs static discovery and does not execute build scripts. When you trust a project, you can run the build tool to sync the model via the client command `jux.syncProject` or the startup flag `--auto-sync` — syncing executes project build scripts and carries arbitrary code execution risk.

### Reading Dependency Sources

Go to Definition on a third-party class or method opens read-only Java source when available. For native projects, run `jux sync` to fetch `-sources.jar` files for existing dependencies, then reload the project. For Maven and Gradle projects, `jux.syncProject` or `--auto-sync` requests sources during synchronization. Static discovery and navigation never download sources.

If sources are unpublished, the download fails, or the declaration cannot be matched, jux shows a declaration generated from bytecode. Compilation does not require source archives.

Hover over a project or dependency symbol to read its Javadoc as Markdown below the signature. Parameters, return values, and exceptions appear in separate sections, and code examples retain indentation. Multiline `///` Markdown documentation comments are also supported.

### Staged Readiness and Reloading

- Opening a file immediately provides syntax diagnostics and document outline;
- Type checking, completions, hover, and go-to-definition follow on demand;
- Find references becomes available after the background global index completes;
- Rename (global refactoring) additionally requires a complete project model (`ModelCompleteness::Complete`) and a ready global reverse index for that snapshot.

Changes to build files (such as `jux.toml`, `jux-project.json`, etc.) trigger a model reload. If reloading fails, unsaved edits are preserved and global rewrites are paused to prevent renaming against an incomplete model.

## Safe Rename Boundaries

Global `Rename` / cross-file refactoring is the operation that requires the most care. jux enforces the following preconditions:

1. **Complete project model**: `completeness.status` must be `complete`. Even if 100% of known files are indexed, if the model is missing items such as generated source roots (`partial`), global rename is blocked with an explanation of the reason.
2. **Global reverse index ready**: Rename is rejected if the current snapshot has not finished building the global reverse index.
3. **Document version match for returned edits**: Open documents on the client use LSP versioned identifiers; edits are rejected on a version mismatch.
4. **Snapshot verification and confirmation for unopened files**: When the server returns edits targeting unopened files on disk, the client must support change confirmation (change annotations / preview confirmation) or verify snapshot digests. The server refuses to edit unopened files when the client lacks the corresponding capability.

Client integration status:

- **VS Code**: Before passing edits to the editor to apply, the extension reads unopened files and compares them against the SHA-256 snapshot returned by the server; any mismatch aborts the rename. VS Code's own change-annotation confirmation still applies.
- **Neovim**: On rename, it first checks open document versions and prompts for server change annotations; before applying, it locally computes the SHA-256 of unopened files and also asks the server to verify again via `jux.verifyUnopenedDigests`. Failure at either step aborts the rename.
- **Zed**: The Zed extension API cannot intercept rename writes and does not support client-side digest verification; the server therefore refuses to edit unopened files unless the client advertises change annotation support. Use VS Code or Neovim if you need client-side snapshot verification.

**Important limitation**: Digest verification and the actual write are not atomic. If an external process modifies a file during preview confirmation or after the server returns edits, a filesystem race condition (TOCTOU) still exists. Avoid modifying affected files concurrently while confirming a rename; the server and clients make a best effort to refuse silent overwrites on any detectable change, but do not claim unconditional safety.

## VS Code

The extension source lives in `editors/vscode/`.

Installation and development:

```sh
cd editors/vscode
npm install
npm run compile
```

Open that directory in VS Code and launch an Extension Development Host to load the extension. The extension requires `jux` to be installed separately (it does not bundle the binary). The workspace must be trusted: the extension declares no support for untrusted workspaces because launching the workspace language server and syncing the project may execute build scripts.

- Set `jux.server.path` to specify the `jux` executable; otherwise it searches `.jux/bin` inside the workspace folder, `PATH`, and `~/.jux/bin` in that order.
- After opening a Java project, the status bar displays indexing readiness and model gaps.
- The Command Palette provides **jux: Sync Project**, **jux: Restart Server**, and **jux: Show Output**.
- Before applying a rename, unopened files are verified against the server's SHA-256 snapshot and disk changes abort the operation; VS Code's change confirmation still applies.
- Verification runs before the editor applies edits; external disk modifications after verification remain a filesystem race condition.

## Zed

The extension lives in `editors/zed/`.

- Install `jux` separately;
- In Zed, run **zed: install dev extension** and select the `editors/zed/` directory (or install through the extension registry distribution channel); the extension bundles Java language definitions, the tree-sitter-java grammar and queries, and registers the `jux` language server;
- If you previously installed Zed's **Java** extension (`zed-extensions/java`), uninstall it or enable only `jux` in `settings.json` to avoid duplicate Java language definitions and `jdtls`:

```json
{
  "languages": {
    "Java": {
      "language_servers": ["jux"]
    }
  }
}
```

- The extension looks for `jux` on the worktree's `PATH`, or you can set `lsp.jux.binary.path` in settings;
- Configure `lsp.jux.initialization_options` and `lsp.jux.settings` as needed.

Because the Zed extension API does not expose rename edit interception or client-side digest verification, the server refuses unopened file edits unless the client advertises the required capability; use VS Code or Neovim when you need client-side snapshot verification.

## Neovim

The client lives in `editors/neovim/`. It requires Neovim 0.11 or newer and `jux` on `PATH`.

```lua
vim.opt.runtimepath:append("/path/to/jux/editors/neovim")
-- Use the standard configuration
vim.lsp.enable("jux")
-- Or override the configuration
require("jux").setup({})
```

Open any Java file inside a jux, Maven, or Gradle project to start it. Provided commands:

| Command | Behavior |
| :--- | :--- |
| `:JuxSync` | Requests the server to reload the project (`jux.syncProject`). |
| `:JuxInfo` | Shows readiness status and model gaps. |
| `:JuxVerifyDigests {json}` | Verifies a JSON object (file URI -> SHA-256 digest), checking file digests locally before sending. |

Rename prompts for the server's change annotations, reads unopened files locally to verify SHA-256 digests before applying, and asks the server to verify the snapshot as well; failure at any step aborts the rename. As with VS Code, external modifications between verification and the actual write remain a filesystem race condition.

## Other LSP Clients

In any LSP client, set the Java language server command to:

```text
jux lsp --stdio
```

Set the root directory to the workspace directory. The client should support:

- LSP change annotations and preview confirmation for server-returned `needsConfirmation`;
- The server's custom `workspace/executeCommand` requests for operations such as `jux.syncProject` and `jux.verifyUnopenedDigests`.

If a client cannot support change confirmation for unopened files, the server conservatively refuses edits targeting unopened files during cross-file renames; regular diagnostics, completions, hover, go-to-definition, and operations within open files are unaffected.

## Diagnostic and Fix Consistency

The language server directly reuses the diagnostics, rule configuration, and `CodeFix` engine from `jux check` / `jux lint`: Diagnostics and Code Actions in the editor map to the exact same rules and fixes as the CLI. Under the same project model, `jux check` and `jux lsp` produce consistent diagnostic sets, rule codes, locations, and fixes. Configured suppressions and `[lint]` rules also apply to the LSP.
