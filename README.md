<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/wordmark-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="./assets/wordmark-light.svg" />
    <img src="./assets/wordmark-light.svg" alt="jux" width="200" />
  </picture>
</p>

<h3 align="center">The unified Java toolchain.</h3>

<p align="center">
  Install JDKs, manage dependencies, build, test, format, lint, run scripts, and power your editor — all from one fast, single-file tool.
</p>

<p align="center">
  <a href="#install">Install</a> &middot;
  <a href="#quick-start">Quick Start</a> &middot;
  <a href="#everyday-tutorials">Tutorials</a> &middot;
  <a href="#bring-an-existing-project">Migrate</a> &middot;
  <a href="#editor-setup">Editors</a> &middot;
  <a href="https://jux.mioyi.net/">Docs</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-09090B?style=flat-square" alt="License: Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/version-1.0.0-FF4D1A?style=flat-square" alt="Version: 1.0.0" />
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux%20%7C%20Windows-09090B?style=flat-square" alt="Platforms: macOS, Linux, Windows" />
</p>

---

## Why `jux`?

Modern Java shouldn't require juggling five separate tools, hunting down a JDK installer, and wrestling with pages of XML just to start building. **`jux` replaces the patchwork with one cohesive experience** that feels snappy from the very first command.

| Pillar | What you get |
| :--- | :--- |
| **JDK** | Download, switch, pin, or adopt existing JDKs on macOS, Linux, and Windows — no manual `JAVA_HOME` setup required. |
| **PKG** | Add Maven dependencies, lock reproducible versions, and inspect your dependency tree with a clean, readable `jux.toml`. |
| **BUILD** | Compile, test, run, package JARs, and automate project tasks with built-in caching. |
| **FMT** | Instant, comment-preserving formatting for any Java file — works right out of the box, even without a JDK installed. |
| **LINT** | Catch real bugs, null issues, and style mistakes early, complete with safe automatic fixes. |
| **LSP** | Fast editor intelligence — diagnostics, completions, hover, go-to-definition, references, and safe renames — in VS Code, Zed, Neovim, and more. |

<p align="center">
  <img src="./assets/png/social-preview.png" alt="jux — The unified Java toolchain: JDK, PKG, BUILD, FMT, LINT, LSP" width="100%" />
</p>

---

## Install

Grab `jux` in one line. No Java or Rust installation needed to get started.

**macOS & Linux**

```sh
curl -sSf https://raw.githubusercontent.com/MioYiSama/jux/main/scripts/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/MioYiSama/jux/main/scripts/install.ps1 | iex
```

Verify it's ready:

```sh
jux --version
```

> **Tip:** On macOS and Linux, `jux` installs to `~/.local/bin` — make sure that folder is on your `PATH`. On Windows, clone the repo and run `.\scripts\install.ps1 -AddToPath` if you'd like the installer to add it for you. You can also pin a version with `JUX_VERSION` or choose a folder with `JUX_INSTALL_DIR`. Package-manager templates for Homebrew and Scoop live in [`packaging/`](packaging/).

<details>
<summary>Prefer to build from source?</summary>

With Rust 1.88 or newer installed:

```sh
cargo build --locked --release -p jux_cli --bin jux
```

The binary is placed at `target/release/jux` (or `target\release\jux.exe` on Windows).

</details>

---

## Quick Start

Go from an empty folder to a formatted, tested, runnable Java app in a couple of minutes.

### 1. Pick your JDK

Need a JDK? Let `jux` fetch one for you — or adopt one you already have:

```sh
# Install and activate Temurin 21
jux jdk install temurin-21
jux jdk use temurin-21

# Already have a JDK on your machine? Auto-detect and adopt it
jux jdk adopt
```

You can browse everything available for your platform with `jux jdk list --available`, or pin a specific version to a single project with `jux jdk pin temurin-21`.

### 2. Create a project

```sh
mkdir hello && cd hello
jux init --name hello --group com.example
```

This creates a clean starter layout with `src/main/java/com/example/App.java`, a `.gitignore`, and a concise `jux.toml`:

```toml
[package]
group = "com.example"
name = "hello"
version = "0.1.0"
main = "com.example.App"

[compile]
release = "21"
```

Building a library instead of an app? Pass `--lib`.

### 3. Add dependencies

```sh
jux add org.slf4j:slf4j-api:2.0.16
jux add org.junit.jupiter:junit-jupiter:5.11.3 --dev
```

`jux` updates your `jux.toml`, locks the exact resolved versions in `jux.lock`, and downloads what you need. Leave off the version number to grab the latest stable release, or use `--runtime`, `--provided`, `--processor`, or `--bom` to place a dependency in the right section.

### 4. Format, check, and fix

```sh
jux fmt                  # Format all Java files
jux check --fmt --fix    # Check types, nulls, style, and apply safe fixes
```

Commit `jux.toml` and `jux.lock` so everyone on your team gets the exact same setup.

### 5. Build, test, run, and package

```sh
jux build                # Compile your project
jux test                 # Run JUnit tests
jux run -- hello world   # Run your app with arguments
jux pack                 # Package a clean JAR in target/
```

That's it — one tool, zero boilerplate.

---

## Everyday Tutorials

### Format and lint any Java file (even without a project)

Drop into any folder with `.java` files and clean them up immediately:

```sh
jux fmt A.java                   # Reformat in place, keeping your comments intact
jux fmt --check A.java           # Check formatting in CI without editing files
jux lint A.java                  # Run fast style and bug checks
jux lint --fix A.java            # Automatically apply safe fixes
jux check --fmt A.java           # Full check (types, nulls, resources, and style)
```

Want to allow fixes that may slightly change behavior? Add `--unsafe-fixes`. Want warnings to fail your CI step? Add `--deny-warnings`.

### Run single-file Java scripts with dependencies

Skip creating a project folder for quick utilities and experiments. Put your dependencies right at the top of a `.java` file using `/// jux` comments (requires JDK 25+ for compact source files):

```java
/// jux
/// java = "25"
/// dependencies = [
///   "com.fasterxml.jackson.core:jackson-databind:2.18.2",
/// ]
///

import com.fasterxml.jackson.databind.ObjectMapper;

void main() throws Exception {
    var mapper = new ObjectMapper();
    System.out.println(mapper.writeValueAsString(java.util.Map.of("tool", "jux")));
}
```

Run it directly or check it before sharing:

```sh
jux run Script.java
jux check Script.java --sync
```

### Run any Maven tool without installing it

Try out or run a Maven application on the fly without touching your current project:

```sh
jux x group:artifact:version arg1 arg2
```

Run `jux jdk setup-proxies` once to also get the handy `juxx` shortcut — plus direct `java` / `javac` shims powered by your selected JDK.

### Manage dependencies and repeatable builds

```sh
jux tree --scope runtime         # See your runtime dependency order
jux lock --check                 # Verify jux.lock is up to date (great for CI)
jux sync --locked                # Download everything pinned in jux.lock
jux build --locked --offline     # Build strictly from local files
jux clean                        # Remove managed build outputs
```

### Define reusable tasks

Add custom workflows right inside `jux.toml`:

```toml
[tasks.build]
run = "jux build"

[tasks.verify]
depends = ["build"]
inputs = ["src/**/*.java", "jux.toml"]
outputs = ["target/classes/**"]
run = "jux check --fmt"
```

List and run them anytime:

```sh
jux task --list
jux task verify
```

### Ask where a class or member comes from

Debugging a tricky classpath? Let `jux` trace it for you:

```sh
jux explain java.util.List
jux explain com.example.App#main
```

---

## Bring an Existing Project

### Migrate from Maven or Checkstyle

Preview what `jux` will generate before changing a single file:

```sh
# Convert a Maven project
jux migrate --from maven --dry-run
jux migrate --from maven

# Or convert your Checkstyle & EditorConfig rules
jux migrate --from checkstyle --dry-run
```

If a plugin or custom resource filter can't be converted automatically, `jux` tells you clearly so nothing gets silently dropped.

### Keep using Maven or Gradle

Not ready to migrate? You don't have to. `jux` recognizes Maven and Gradle projects out of the box for checks, class explanations, metadata export, and editor support:

```sh
jux check
jux metadata
```

> **Good to know:** `jux` avoids running Maven or Gradle scripts by default. Pass `--sync` only for projects you trust when you want full dependency resolution from their build scripts.

---

## Editor Setup

Put `jux` on your `PATH` and install the extension for your editor:

- **[VS Code](editors/vscode/README.md)** — status bar readiness, project sync command, diagnostics, and full navigation.
- **[Zed](editors/zed/README.md)** — bundled Java language support powered directly by `jux`.
- **[Neovim](editors/neovim/README.md)** — native support for Neovim 0.11+ with `:JuxSync` and `:JuxInfo`.
- **Any other LSP editor** — set your Java language server command to `jux lsp --stdio`.

`jux` automatically picks up `jux.toml`, Maven, and Gradle projects. Syntax diagnostics and file outlines show up immediately, followed by full type checking, completions, hover docs, go-to-definition, find references, and project-wide rename.

---

## Use with AI Agents

Install the official English `jux` skill so coding agents know `jux` commands, `jux.toml` v1 rules, lint categories, migration steps, and single-file script syntax:

```sh
npx skills add https://github.com/MioYiSama/jux --skill jux
```

The skill source lives in [`skills/jux/`](skills/jux/SKILL.md) with on-demand reference guides for the CLI, manifest schema, lint rules, migration/interop, and diagnostics.

---

## Learn More

- **[Documentation Site](https://jux.mioyi.net/)** — full step-by-step guides and reference (English & [中文](https://jux.mioyi.net/zh/))
- **[`jux.toml` Reference](docs/manifest-reference.md)** — every supported project setting and script header option
- **[Roadmap](docs/ROADMAP.md)** — where `jux` is heading next
- **[Brand Assets](assets/README.md)** — logos, icons, colors, and social preview graphics

---

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/icon-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="./assets/icon-light.svg" />
    <img src="./assets/icon-light.svg" alt="jux icon" width="44" />
  </picture>
</p>

<p align="center">
  Licensed under the <a href="LICENSE">Apache License 2.0</a>.
</p>
