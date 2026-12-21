# Introduction

**jux** is a native toolchain for Java projects. In a single Rust-built executable (`jux`), it covers the core workflows of Java development: formatting, linting, semantic checking, project and dependency management, incremental builds, test execution, packaging, JDK management, a language server, class-resolution diagnostics, and migration from existing tooling.

## What jux Solves

Traditional Java toolchains are stitched together from separate tools: Maven or Gradle for builds, another tool for formatting, separate processes for linting and type checking, and manual JDK version management. jux is designed around five principles:

- **Zero-intrusion adoption for existing projects**: `jux fmt --check`, `jux lint`, and static-mode `jux check` run without executing build scripts or starting a JVM, so they drop straight into existing Maven/Gradle repositories and CI pipelines.
- **Declarative, deterministic native projects**: describe a single project or workspace with `jux.toml`, and pin cross-platform dependencies and **ordered** compile search paths with `jux.lock`.
- **Conservative, trustworthy incremental builds**: a persistent compiler daemon (`jux-javacd`), content-fingerprint incremental scanning, public ABI reuse, explicit annotation-processor caching policies, and stale-output cleanup.
- **One shared project model**: `jux metadata` exports the versioned `jux-project.json` view, and `jux check`, `jux explain`, and `jux lsp` all operate on the same compilation model—honestly reporting `partial` status and missing pieces when a model is incomplete.
- **Pure-Rust hot paths**: formatting, linting, incremental semantics, and the language server avoid Tokio and global locks; only commands that genuinely need networking or Java execution spawn those processes.

## Command Overview

jux provides 21 top-level subcommands:

| Area | Commands |
| :--- | :--- |
| Projects & dependencies | `init`, `add`, `remove`, `lock`, `sync`, `tree`, `clean`, `pack` |
| Building & running | `build`, `test`, `run`, `x` (alias `juxx`), `task` |
| Code quality | `fmt`, `lint`, `check` |
| Editors & diagnostics | `lsp`, `explain`, `metadata` |
| Environment & migration | `jdk`, `migrate` |

See the [CLI Reference](reference/cli.md) for flags and exit codes for every command.

## Documentation Map

- New here? Start with [Install jux](getting-started/install.md) and the [5-Minute Quick Start](getting-started/quickstart.md).
- JDKs and toolchains: read [JDK Management and Proxies](getting-started/jdk-and-proxy.md).
- Day-to-day development: [Formatting and Linting](guides/formatting-and-linting.md), [Building and Testing](guides/build-and-test.md), [Single-File Scripts](guides/scripts.md), [LSP and Editors](guides/lsp-and-editors.md), and [Profiling and `jux explain`](guides/profiling-and-explain.md).
- Existing projects: [Migrating from Maven](migration/from-maven.md), [Gradle Interop](migration/gradle-interop.md), and [Migrating from Checkstyle and EditorConfig](migration/from-checkstyle.md).
- Specifications: [CLI Reference](reference/cli.md), [`jux.toml` v1 Specification](reference/jux-toml-v1.md), [`jux.lock` v1 Specification](reference/jux-lock-v1.md), and [`jux-project.json` v1 Specification](reference/jux-project-json-v1.md).
- AI coding agents: install the official `jux` skill with `npx skills add https://github.com/MioYiSama/jux --skill jux` (source in [`skills/jux/`](https://github.com/MioYiSama/jux/tree/main/skills/jux)).

## Versions and Compatibility

- jux 1.0 freezes three public formats: v1 of `jux.toml`, `jux.lock`, and `jux-project.json`.
- Supported Java release targets are **Java 8–25** (`--release 8..=25`). The build daemon and test launcher require **JDK 17+** on the host; JEP 512 compact source-file scripts require **JDK 25+**.
- Basic format checks and single-file linting do not require a JDK. Running the full test suite, comparing against external Maven/Gradle exporters, or running CI conformance gates is recommended with **JDK 21**; the Gradle export baseline is **Gradle 9.9.4**. Exporting compilation views from Maven/Gradle requires the corresponding build tool (preferring repository `mvnw` / `gradlew` wrappers), whereas `jux migrate --from maven` parses POMs directly without calling the Maven CLI.
- Architecture design docs describe long-term blueprints and may include unimplemented options; this manual documents jux 1.0's public behavior and frozen formats. For the exact set of supported manifest fields, see the [`jux.toml` v1 Specification](reference/jux-toml-v1.md).
