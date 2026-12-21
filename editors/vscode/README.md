![jux — The unified Java toolchain](https://raw.githubusercontent.com/MioYiSama/jux/main/assets/png/social-preview.png)

# Jux (The unified Java toolchain)

Fast, native Java language support powered by [`jux`](https://github.com/MioYiSama/jux) (`jux lsp`). It shares the same semantic engine, lint rules, and fix logic as `jux check`, so diagnostics and quick fixes in VS Code match the CLI.

## Features

- **Real-time diagnostics & lint parity** — syntax errors, type checks, nullability and resource checks, and lint rules aligned with `jux check` / `jux lint`.
- **Code intelligence** — completions, signature help, hover docs, semantic tokens, and inlay hints.
- **Navigation & symbols** — go to definition, type definition, implementation, find references, document outline, and workspace symbols.
- **Formatting & code actions** — comment-preserving document/range formatting, quick fixes, organize imports, and extract refactors.
- **Snapshot-verified rename** — checks unopened files against the server's SHA-256 snapshots and verifies open document versions before applying edits.
- **Automatic project detection** — detects `jux.toml`, `jux-project.json`, Maven (`pom.xml`), and Gradle (`build.gradle` / `build.gradle.kts`) workspaces.
- **Readiness status bar** — shows staged indexing progress and any project model gaps directly in the status bar.

## Requirements

This extension does **not** bundle the `jux` binary — install `jux` separately:

**macOS & Linux**

```sh
curl -sSf https://raw.githubusercontent.com/MioYiSama/jux/main/scripts/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/MioYiSama/jux/main/scripts/install.ps1 | iex
```

Or download a prebuilt archive from [GitHub Releases](https://github.com/MioYiSama/jux/releases).

## Installation

Install the `.vsix` file from [GitHub Releases](https://github.com/MioYiSama/jux/releases):

```sh
code --install-extension jux-1.2.0.vsix
```

Or in VS Code: **Extensions** → `...` → **Install from VSIX...**.

## Configuration

| Setting | Default | Description |
| :--- | :--- | :--- |
| `jux.server.path` | `""` | Path to the `jux` executable. When empty, searches `.jux/bin` in trusted workspace folders, `PATH`, `~/.local/bin`, and `~/.jux/bin` in that order. |

## Commands

Open the Command Palette (`Cmd+Shift+P` / `Ctrl+Shift+P`):

| Command | Description |
| :--- | :--- |
| **jux: Sync Project** | Runs the workspace build tool to refresh the project model (`jux.syncProject`). |
| **jux: Restart Server** | Stops and restarts the `jux lsp` server process. |
| **jux: Show Output** | Opens the `jux` language server output channel. |

## Workspace Trust & Safe Rename

- **Trusted workspaces required** — the extension is disabled in untrusted workspaces because launching a language server and syncing a project may execute build scripts.
- **Safe rename boundary** — before applying a cross-file rename, the extension verifies unopened files against the server's SHA-256 snapshots and aborts if any file changed; VS Code's own change-annotation confirmation still applies. Because verification runs before the editor applies edits, an external disk change after verification remains a filesystem race condition.

## Development

```sh
cd editors/vscode
npm install
npm run compile
```

Open `editors/vscode` in VS Code and launch the Extension Development Host.

## Links

- [Documentation (English)](https://jux.mioyi.net/) · [中文文档](https://jux.mioyi.net/zh/)
- [Source Code](https://github.com/MioYiSama/jux)
- [Issue Tracker](https://github.com/MioYiSama/jux/issues)
- Licensed under [Apache-2.0](https://github.com/MioYiSama/jux/blob/main/LICENSE)
