# jux for VS Code

Install dependencies with `npm install`, run `npm run compile`, then open this directory in VS Code and launch the Extension Development Host. Install `jux` separately. Set `jux.server.path` to select an executable; otherwise the extension searches `.jux/bin` in workspace folders, PATH, then `~/.jux/bin`.

Open a Java project. The status bar shows indexing readiness and model gaps. Use **jux: Sync Project**, **jux: Restart Server**, or **jux: Show Output** from the command palette. Rename checks unopened files against the server's SHA-256 snapshots and aborts if they changed. VS Code's change-annotation confirmation still applies. Verification occurs before the editor applies the edit, so an external change after verification remains a filesystem race.
