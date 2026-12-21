---
name: jux
description: Use this skill whenever working with `jux`, the unified Java toolchain (version 1.1.0) — creating or managing native `jux.toml` / `jux.lock` projects and workspaces, installing/switching/adopting JDKs or hardlink proxies with `jux jdk`, building/testing/running/packaging Java apps (`jux build`, `jux test`, `jux run`, `jux pack`, `jux task`), running Maven apps ephemerally (`jux x` / `juxx`) or single-file Java scripts with `/// jux` headers, formatting/linting/type-checking Java code (`jux fmt`, `jux lint`, `jux check`, suppressions, auto-fixes, Checkstyle/SARIF reports), migrating from Maven or Checkstyle (`jux migrate`), integrating with Gradle or custom build systems via `jux-project.json` / `jux metadata`, setting up `jux lsp` in VS Code/Zed/Neovim, or tracing class origins and build performance (`jux explain`, `JUX_TRACE_CHROME`, `--stats-json`). Make sure to trigger this skill even if the user only mentions `jux.toml`, `jux.lock`, `jux-project.json`, `/// jux`, `juxx`, or asks how to do a Java task in a repository that uses `jux`.
---

# jux Usage Guide (v1.1.0)

`jux` is a single-binary unified Java toolchain covering JDK management, dependency locking, incremental compilation, JUnit testing, formatting, linting, semantic checking, single-file scripting, migration, and LSP editor support.

Use this guide for day-to-day workflows and read the focused reference files under `references/` whenever you need exact flags, schema fields, rule IDs, or edge-case behavior.

## Quick Reference Map

| When you need… | Read |
| :--- | :--- |
| Exact flags, exit codes, or environment variables for any subcommand | [references/cli.md](references/cli.md) |
| `jux.toml` v1 schema, workspace inheritance, `toolchain.jux`, `[test]`, `[tasks]`, `[annotation-processors]`, `[[repositories]]`, or v1 boundaries | [references/manifest.md](references/manifest.md) |
| Formatting presets, `.editorconfig` precedence, all 56 lint rules (including strict `style/unused-local` and `style/unused-method`), default levels, reflection/project boundaries, suppressions, or auto-fix rules | [references/quality-and-rules.md](references/quality-and-rules.md) |
| Migrating from Maven or Checkstyle, Gradle interop, `jux-project.json` v1, or editor/LSP setup and safe rename boundaries | [references/migration-and-interop.md](references/migration-and-interop.md) |
| Single-file `/// jux` scripts, `jux x` / `juxx`, `jux explain`, `JUX_TRACE_CHROME`, or build stats | [references/scripts-and-diagnostics.md](references/scripts-and-diagnostics.md) |

## Core Mental Model & Guardrails

Keep these rules in mind before editing manifests or running commands, because `jux` v1 enforces strict contracts:

1. **No credentials in manifests, scripts, or lockfiles.** `[[repositories]]` rejects `username`, `password`, `token`, and URL userinfo (`user:pass@host`). Use `JUX_REPO_<ID>_TOKEN`, `JUX_REPO_<ID>_USERNAME` + `JUX_REPO_<ID>_PASSWORD`, `$JUX_CONFIG_HOME/credentials.toml` (Unix mode `0600`), or read-only `~/.m2/settings.xml`.
2. **Respect trust boundaries on Maven/Gradle projects.** By default, `jux check`, `jux explain`, `jux metadata`, and `jux lsp` use static discovery and do *not* execute build scripts (reporting `partial` models honestly when details are missing). Only pass `--sync` (or LSP `--auto-sync` / `jux.syncProject`) on trusted repositories. Note that `jux sync` is *only* for native `jux.toml` workspaces — it does not run Maven or Gradle.
3. **Commit `jux.toml` and `jux.lock` together.** In CI and reproducible builds, use `--locked` (fails instead of rewriting a stale lockfile) and `--offline` (no network, no JDK downloads).
4. **Understand exit codes.**
   - `0`: success (no failing issues).
   - `1`: code/check issue (`fmt --check`/`--diff` needs changes, `lint`/`check` found errors or warnings with `--deny-warnings`, `check --fmt` found unformatted code, `test` had failures, `explain` found the class/member not visible).
   - `2`: usage, manifest/config, I/O, dependency resolution, compilation, or tool failure.
5. **Know what is *not* in v1.** Do not write `[workspace.fmt]` (only top-level `[fmt]` exists; `[workspace.lint]` *is* supported), do not use a `performance` lint category (it does not exist), and do not invoke `jux migrate --from gradle` (only `maven` and `checkstyle` are supported).

## Common Workflows

### 1. Set Up a JDK (and Optional Proxies)

```sh
jux jdk list --available          # Browse downloadable JDKs for this OS/arch
jux jdk install temurin-21        # Download, SHA-256 verify, and install
jux jdk use temurin-21            # Set global default
jux jdk pin temurin-21            # Pin in current directory's jux.toml
jux jdk adopt                     # Auto-detect and record an existing local JDK
jux jdk setup-proxies             # Print proxy bin/ dir containing java, javac, ..., juxx
```

Resolution order (highest to lowest): `--jdk <SPEC>` (or `+<SPEC>` via proxy, e.g. `java +25 -version`) > `JUX_JDK` > nearest `jux.toml` `[toolchain]` / `[workspace.toolchain]` > `.java-version` / `.sdkmanrc` > global default (`jux jdk use`).

Proxies never download from the network; they only resolve locally installed or adopted JDKs. On Unix, add `export PATH="$(jux jdk setup-proxies):$PATH"` to use them.

### 2. Start a Native Project

```sh
mkdir hello && cd hello
jux init --name hello --group com.example   # Use --lib for a library without main()
jux add org.slf4j:slf4j-api:2.0.16
jux add org.junit.jupiter:junit-jupiter:5.11.3 --dev
```

- Scope flags for `jux add` / `jux remove`: default (`[dependencies]`), `--dev` (`[test-dependencies]`), `--runtime` (`[runtime-dependencies]`), `--provided` (`[provided-dependencies]`), `--processor` (`[annotation-processors]`), `--bom` (`[boms]`).
- Omit the version in `jux add` to pick the latest stable release (requires network; disallowed with `--offline`).
- Pass `--no-sync` to edit `jux.toml` without refreshing `jux.lock`. Use `-p <MODULE>` in multi-module workspaces.

### 3. Format, Lint, Check, and Fix

```sh
jux fmt                           # Format in place (zero-JVM, preserves comments)
jux fmt --check src               # CI check (exit 1 if changes needed)
jux fmt --diff src                # Print unified diff without writing
jux lint src                      # Single-file Tier 1 rules (zero-JVM)
jux lint --fix src                # Apply safe fixes
jux check --fmt --fix             # Semantic + lint + safe fixes, then format
jux check --fmt --deny-warnings   # Strict CI gate (fails on warnings too)
```

- `jux fmt` never removes unused imports — proving an import is unused requires semantic analysis, so run `jux check --fix` for that.
- `--unsafe-fixes` (with `--fix`) also applies behavior-changing fixes.
- `strict` adds `style/unused-local` and `style/unused-method` (`warn`, diagnostic-only with no fixes). They are Tier 2 semantic checks shared by `jux check` and LSP, not run by `jux lint`; package-private method checks require a complete project view (not detached `--classpath`), and reflection cannot be fully determined.
- With TTY output, `--fix` prints one `Applied N fixes; M diagnostics remaining` line to stderr after diagnostics; JSON/SARIF/Checkstyle never include it. TTY paths are cwd-relative (`src/Foo.java`); SARIF from `jux lint` has Tier 1 only while `jux check` has both tiers.
- Use `--format sarif` or `--format checkstyle` to integrate with CI reporting tools.
- Passing a test source path like `jux check src/test/java` automatically switches to the test compilation view. Partial notes only report real gaps: a dependency-free native project without `jux.lock` is complete, empty test directories and main-only checks do not trigger a missing-test-graph note, stdin `--fix` suppresses both partial notes, and missing JDKs or stale/corrupt lockfiles are never silent.

### 4. Build, Test, Run, Package, and Tasks

```sh
jux build                         # Compile via resident jux-javacd daemon
jux build --test-targets          # Also compile test sources
jux build --locked --offline      # Reproducible offline build
jux build --stats-json            # Emit BuildWorkloadStats JSON
jux test                          # Run JUnit tests (always executes by default)
jux test --filter com.example.AppTest
jux test --cache                  # Reuse passing results ONLY if [test].pure = true
jux test --format json            # Structured test report
jux run -- arg1 arg2              # Run [package].main (override with --main)
jux pack                          # Build deterministic thin JAR in target/<name>-<version>.jar
jux task --list                   # List [tasks.*] entries
jux task verify                   # Run task (pass --no-cache to bypass task cache)
```

Key behaviors:
- `jux build` uses `jux-javacd` (requires host JDK 17+ to host the daemon; can target Java 8–25). Pass `--no-daemon` to spawn `javac` directly.
- `jux pack` produces a *thin* deterministic JAR (no dependencies bundled, no shading/SPI merging); use `jux run` or supply the runtime classpath/module-path explicitly.
- `jux clean` deletes `target/classes`, `target/test-classes`, and `target/jux` — it does *not* delete JARs produced by `jux pack`. After a successful clean it reports retained top-level `.jar` files on stderr as sorted, deduplicated `kept JAR: <path>` notices (nested or symlinked JARs are not listed, none means silent).
- `jux task` reports each cache-skipped task on stderr as `{name}: up-to-date (cached)` once in execution order; task stdout is unchanged, and `--no-cache`, input changes, or missing outputs print no notice.
- `jux test` requires a local JDK 17+ to host the launcher JVM.

### 5. Single-File Scripts & Ephemeral Maven Tools

Run a compact Java source file (JEP 512, JDK 25+) with inline dependencies using a `/// jux` header terminated by a bare `///` line:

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
    IO.println(mapper.writeValueAsString(java.util.Map.of("tool", "jux")));
}
```

```sh
jux run Script.java arg1 arg2     # Disallows --package and --locked
jux check Script.java --sync      # Resolve header deps for semantic checking
jux x group:artifact:version arg  # Run any Maven app in an isolated cache (alias: juxx)
```

See [references/scripts-and-diagnostics.md](references/scripts-and-diagnostics.md) for all header fields, parsing rules, and `jux x` options.

### 6. Migrate or Interoperate with Maven, Gradle, and Checkstyle

```sh
jux migrate --from maven --dry-run
jux migrate --from maven
jux migrate --from checkstyle --dry-run
jux migrate --from checkstyle config/checkstyle.xml --editorconfig .editorconfig --output jux.toml
```

- Maven migration writes `resolver = "maven-compat"` (POM-only, nearest-definition-wins), omits `members` for single-module roots (Reactor members stay in Maven order, existing keys preserved, re-run stable), and prints unconvertible plugins/resource filters/profiles to stderr as `not migrated: ...`.
- Checkstyle migration preserves existing `jux.toml` values, writes to `[lint.rules]` (or existing `[workspace.lint]`), and prints `handled by jux fmt: ...` / `not migrated: ...`.
- For Gradle projects (validated baseline: Gradle 9.9.4), keep building with Gradle and use `jux fmt`, `jux lint`, `jux check --sync`, `jux metadata --sync --output jux-project.json`, `jux explain --sync`, and `jux lsp`.

See [references/migration-and-interop.md](references/migration-and-interop.md) for full details and post-migration verification checklists.

### 7. Diagnose Classpath & Performance Issues

```sh
jux tree --scope runtime                         # Ordered runtime dependency paths
jux explain java.util.List                       # Resolution origin & MR-JAR layer
jux explain 'com.example.App#main' --format json # Structured origin + shadowing + gaps
JUX_TRACE_CHROME=/tmp/jux.json jux check         # Chrome Trace JSON (open in Perfetto)
```

- Project views search the selected module's existing main output (`target/classes`) after module path and before dependency class path without building; unbuilt output and explicit `--classpath` detached views do not inject it. Host JDK `ct.sym` stubs under `--release` are labeled `host JDK ct.sym stub classfile <major>.<minor>` with the actual stub version.

When debugging a confusing diagnostic or missing symbol:
1. Check completeness (`jux explain --format json ... | jq .completeness` or `jux metadata --sync`).
2. Run `jux explain <Class>` (or `Class#member`) to see winner, MR-JAR layer, shadowed entries, and invisibility reasons.
3. Capture `JUX_TRACE_CHROME` or `jux build --stats-json` when investigating slow checks or rebuilds.

### 8. Standard CI Pipeline

```sh
# Native jux project
jux fmt --check src
jux check --fmt --deny-warnings
jux lock --check
jux sync --locked
jux build --locked --offline --test-targets
jux test --locked --offline --format json
```
