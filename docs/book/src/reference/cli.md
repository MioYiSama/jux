# CLI Reference

The `clean`, `pack`, `explain`, and `migrate` commands display paths under the working directory as relative paths with `/` separators. `explain` shows Java modifiers alongside hexadecimal JVM flags. JSON retains the original paths and numeric flags.

`jux` is a single executable with **21 top-level subcommands**, plus 8 subcommands under `jux jdk`. Run `jux --help` to list top-level commands and `jux <command> --help` for argument details. All subcommands support `--version`.

```text
jux build      Compile Workspace targets
jux test       Compile and run JUnit tests
jux run        Run a Java project or single-file script
jux x          Resolve and run an application from a Maven repository (alias juxx)
jux task       Run declared developer tasks
jux init       Create a native jux project
jux add        Add a Maven dependency to the manifest
jux remove     Remove a Maven dependency from the manifest
jux lock       Generate or verify the Workspace lockfile
jux sync       Resolve dependencies from the lockfile and populate the cache
jux tree       Display the dependency tree for each module
jux clean      Remove managed build outputs
jux pack       Compile and package as a thin JAR
jux fmt        Format Java source files (zero JVM, preserves comments)
jux lint       Single-file syntax and rule checks
jux check      Project-level syntax, semantic, and lint checks
jux lsp        Start the language server
jux migrate    Migrate existing tool configurations
jux jdk        Install and switch JDK toolchains
jux metadata   Export the project compilation view
jux explain    Explain the resolution source of a class or member
```

## Exit Code Conventions

| Exit Code | Meaning |
| :--- | :--- |
| `0` | Success (or the check command found no issues requiring failure). |
| `1` | Code issues found: `fmt --check` / `fmt --diff` found files needing reformatting; `lint` / `check` found error-level diagnostics, or warnings under `--deny-warnings`; `check --fmt` found formatting differences (`format/not-formatted` error); `test` had failing tests; the class/member queried by `explain` is not visible. |
| `2` | Usage, manifest/configuration, I/O, dependency resolution, build/compilation, tool invocation, or trace initialization/flush failure; error messages are printed to stderr. clap argument parsing errors also exit with 2. |

By default, `jux lint` and `jux check` return 1 only when `error`-level diagnostics are present; warnings require `--deny-warnings` to cause failure. `jux fmt` in write mode returns 2 on configuration/I/O errors. `jux run` and `jux x` forward the exit code of the executed Java process; command failures in `jux task` return 2 as tool errors.

## Global Environment Variables

| Variable | Purpose |
| :--- | :--- |
| `JUX_HOME` | Use a unified jux root directory (derives config, cache, JDK, and proxy directories together). |
| `JUX_CACHE_DIR` / `JUX_CACHE` | Override the cache directory; takes precedence over platform defaults and `cache/` under `JUX_HOME`. `JUX_CACHE_DIR` takes precedence over `JUX_CACHE`. |
| `JUX_CONFIG_HOME` | Directory containing the repository credentials file `credentials.toml`; defaults to the platform configuration directory when unset. |
| `JUX_JDK` | Toolchain selector (lower precedence than explicit `--jdk` / `+spec`, higher than project declarations). |
| `JUX_JDK_MIRROR` | JDK download mirror: `cernet`, `upstream` / `off` / `none`, or a custom base URL. |
| `JUX_JDK_REGION_PROBE` | When explicitly set to `network`, allows a network lookup for the country code if local locale/timezone cannot determine the China region (cached for 24 hours). Off by default; no network probe occurs. |
| `JUX_JDK_INDEX_URL` | Override the JDK sparse index URL. |
| `JUX_REPO_<ID>_TOKEN` | Bearer/token credential for repository `<ID>` (`<ID>` is uppercased and non-alphanumeric characters are replaced with `_`, e.g., `my-repo` -> `JUX_REPO_MY_REPO_TOKEN`). |
| `JUX_REPO_<ID>_USERNAME`, `JUX_REPO_<ID>_PASSWORD` | Basic auth credentials for repository `<ID>` (same conversion rule; both must be set together). |
| `JUX_TRACE_CHROME` | When non-empty, writes Chrome Trace JSON to the specified path (see [Profiling and `jux explain`](../guides/profiling-and-explain.md)). |
| `NO_COLOR` | When non-empty, affects colored output such as `explain --color auto`. |

Repository credentials can also be stored in `$JUX_CONFIG_HOME/credentials.toml` (mode `0600` required on Unix), or read as a read-only fallback from `~/.m2/settings.xml`. **Never write any credentials into `jux.toml`, script headers, or `jux.lock`.**

---

## Projects and Dependencies

### `jux init`

```text
jux init [--name <NAME>] [--group <GROUP>] [--lib | --bin]
```

Creates a new native project. `--name` defaults to the current directory name and `--group` defaults to `com.example`. `--bin` is the default and generates `src/main/java/<group path>/App.java`; `--lib` generates a library class without a main method. The two flags are mutually exclusive. The generated `[package].version` is `0.1.0`, and `[compile].release` uses the detected JDK 17/21/25 LTS, or `21` otherwise. Both generated templates are already compliant with the default formatter (2/4-space layout), so `jux fmt --check` passes immediately without creating formatter overrides or a lockfile. Creates or updates `.gitignore` to add `/target/`, and refuses to overwrite an existing `jux.toml` or source file. Validates the generated `jux.toml` with strict manifest validation before writing.

### `jux add`

```text
jux add <COORDINATE> [--dev | --runtime | --provided | --processor | --bom]
        [-p <PACKAGE>] [--offline] [--no-sync]
```

Adds a dependency to the selected module manifest. `<COORDINATE>` is `group:artifact[:version]`.

- Scope flags are mutually exclusive: default writes to `[dependencies]`, `--dev` -> `[test-dependencies]`, `--runtime` -> `[runtime-dependencies]`, `--provided` -> `[provided-dependencies]`, `--processor` -> `[annotation-processors]`, `--bom` -> `[boms]`.
- `--package` / `-p` selects a module (by module ID or unique package name); otherwise uses the module containing the current directory.
- An explicit version is used as-is; omitting the version queries the repository for the latest stable version (filtering out `-SNAPSHOT` and common prerelease qualifiers). Omitting the version under `--offline` fails and requires an explicit version.
- Updating an existing dependency preserves existing TOML formatting, comments, and other fields; after re-validating the manifest, it replaces the file atomically and refreshes `jux.lock` by default. `--no-sync` modifies only the manifest.

### `jux remove`

```text
jux remove <COORDINATE> [--dev | --runtime | --provided | --processor | --bom]
           [-p <PACKAGE>] [--no-sync]
```

Removes `group:artifact` from the corresponding dependency table. The coordinate must have exactly two segments. Preserves comments and formatting; empty table headers are not deleted. Fails without writing if the key or table is missing; refreshes the lockfile by default unless `--no-sync` is passed.

### `jux lock`

```text
jux lock [--check] [--offline]
```

Generates, refreshes, or verifies `jux.lock` at the Workspace root. `--check` only verifies that the existing lockfile exists and that its `manifest-hash` matches the manifest, without modifying files or downloading artifacts. `--offline` makes no network requests. Outside `--check` mode, if the lockfile is missing or its `manifest-hash` is stale, it re-solves and writes atomically, and ensures locked artifacts are downloaded, verified, and placed in the CAS (`--offline` uses only the local cache).

### `jux sync`

```text
jux sync [--locked] [--offline]
```

Ensures that artifacts locked in `jux.lock` are downloaded, verified via SHA-256, and populated into the content-addressed store (CAS). Without `--locked`, a missing or stale lockfile is re-solved and written back first. `--locked` requires the lockfile to exist and be fresh, and never modifies it. `--offline` neither accesses the network nor installs JDKs. This subcommand targets native `jux.toml` Workspaces; compilation view export for Maven/Gradle projects is triggered via `--sync` on `check` / `metadata` / `explain` / `lsp`.

### `jux tree`

```text
jux tree [-p <PACKAGE>] [--scope <compile|runtime|test-compile|test-runtime|processor>]
```

Shows a dependency tree per module for the selected scope. Direct dependencies appear under the module, with transitive dependencies nested below them. `(*)` marks a repeated subtree or cycle. A module with no dependencies appears on its own. `--scope` defaults to `compile`; `test` is an alias for `test-runtime`. Requires the lockfile to exist and be fresh.

### `jux clean`

```text
jux clean
```

Removes the managed output directories for each module in the Workspace: `target/classes`, `target/test-classes`, and `target/jux`. Before deleting, checks that these directories do not contain other Workspace modules or source inputs. Does not delete JARs produced by `jux pack` (or any other top-level `.jar` files in each module's `target/` directory): after a successful clean, retained immediate regular `.jar` files (ASCII case-insensitive extension, symlinks not followed) are reported to stderr as `kept JAR: <path>`, sorted and deduplicated; nested or symlinked JARs are not listed, missing target directories are skipped, and enumeration errors fail with the path. With no retained JARs the command is silent.

### `jux pack`

```text
jux pack [-p <PACKAGE>] [--locked] [--offline] [--no-daemon]
```

Compiles the selected module (without compiling tests) and packages `target/classes` into `target/<name>-<version>.jar` (`0.0.0` when version is unset). Writes `Main-Class` if `[package].main` is set. The output is a deterministic thin JAR: sorted entries, fixed timestamps and permissions, and uncompressed storage. Errors on symlinks and replaces atomically via a temporary file. Supports `--locked` / `--offline` and `--no-daemon`.

---

## Building and Running

### `jux build`

```text
jux build [-p <PACKAGE>] [--test-targets] [--locked] [--offline]
          [--no-daemon] [--jdk <SPEC_OR_PATH>] [--stats-json]
```

Compiles the selected module or the entire Workspace. `--test-targets` also compiles test sources; `--no-daemon` bypasses `jux-javacd` and runs `javac` directly; `--stats-json` prints build work statistics as JSON. See [Building and Testing](../guides/build-and-test.md).

### `jux test`

```text
jux test [-p <PACKAGE>] [--filter <FILTER>] [--cache] [--format <tty|json>]
         [--locked] [--offline] [--no-daemon] [--jdk <SPEC_OR_PATH>]
```

Compiles and runs JUnit tests. Tests execute for real on every run by default; `--cache` reuses passing pure test results only when `[test].pure = true`. `--filter` selects matching test classes or invocations; `--format json` outputs a structured report (`discovered_tests`, `executed_invocations`, `passed`, `failed`, `skipped`, `aborted`, `failures`). Returns 1 if any test fails.

### `jux run`

```text
jux run [--main <CLASS>] [-p <PACKAGE>] [--locked] [--offline]
        [--no-daemon] [--jdk <SPEC_OR_PATH>] [--] [ARGS...]
jux run <SCRIPT.java> [ARGS...]
```

Runs a project main class or a single-file script. Project mode requires `[package].main` or `--main`. Script mode is detected when the first argument ends with `.java`, and disallows `--package` and `--locked`. Arguments after `--` are passed to the application. See [Single-File Scripts](../guides/scripts.md).

### `jux x`

```text
jux x [--jdk <SPEC>] [--main <CLASS>] [--resolver <pubgrub|maven-compat>]
      [--offline] [--repository <ID=URL>]... <COORDINATE> [ARGS...]
```

Resolves and runs a Maven application's transitive runtime dependencies in an isolated cache without reading or modifying the current Workspace. `<COORDINATE>` is `group:artifact[:version]`; `--main` overrides the JAR's `Main-Class`; `--resolver` defaults to `pubgrub`, while `maven-compat` uses pure Maven POM resolution with nearest-definition-wins rules; `--repository` can be repeated to specify repositories replacing Central. The `juxx` alias installed by `jux jdk setup-proxies` is equivalent to `jux x`.

### `jux task`

```text
jux task [<NAME>] [--list] [--no-cache] [-p <PACKAGE>]
```

Executes tasks declared under `[tasks.<name>]`. Either a task name or `--list` is required. `--no-cache` ignores task input/output caching and forces execution; `--package` selects a module. For every task actually skipped by the cache, jux writes `{name}: up-to-date (cached)` to stderr once in execution order (shared dependencies are not reported twice), without changing task stdout. First runs, input changes, missing outputs, and `--no-cache` produce no cache notice. See [Building and Testing](../guides/build-and-test.md).

---

## Code Quality

### `jux fmt`

```text
jux fmt [PATH...] [--check] [--diff] [--stdin-filename <PATH>]
        [--style <google|palantir|standard>] [--line-width <N>]
        [--indent-width <N>] [--config <FILE>] [--threads <N>]
```

Formats Java source files (defaults to the current directory). `--check` and `--diff` do not write to disk, are mutually exclusive, and return 1 when reformatting is needed. `--stdin-filename` reads from stdin, resolves configuration using that path, and cannot be combined with positional `PATH` arguments. Conflicting combinations are rejected with exit code 2. TTY paths and unified diff headers display paths relative to the cwd when inside it, dropping a leading `./` (never `a/./...`), preserve paths outside the cwd, and render Windows separators as `/`; actual read/write paths remain unchanged. `--config` specifies a configuration file; `--threads 0` selects automatically. See [Formatting and Linting](../guides/formatting-and-linting.md).

### `jux lint`

```text
jux lint [PATH...] [--fix] [--unsafe-fixes] [--format <tty|json|sarif|checkstyle>]
         [--preset <minimal|recommended|strict>] [--select <LIST>] [--ignore <LIST>]
         [--deny-warnings] [--config <FILE>] [--stdin-filename <PATH>]
         [--color <auto|always|never>] [--threads <N>] [--list-rules]
```

Single-file syntax and rule checks (Tier 1). `--fix` applies safe fixes, and `--unsafe-fixes` (with `--fix`) enables unsafe fixes. When `--stdin-filename` is combined with `--fix`, the fixed source is written to stdout and diagnostics to stderr. In TTY output, `--fix` also writes one `Applied N fixes; M diagnostics remaining` line to stderr after diagnostics (`N` counts accepted fixes that changed source; formatting changes are not counted; the line is never included in JSON/SARIF/Checkstyle), and TTY source paths use cwd-relative display. `--format sarif` lists only Tier 1 syntax/single-file rules for `jux lint` (unlike `jux check`, which includes both tiers), preserving registry order and rule metadata even with zero results. `--list-rules` lists the complete 56-rule catalog. The semantic strict rules (`style/unused-local`, `style/unused-method`) are not run by `jux lint`; use `jux check` or LSP. See [Formatting and Linting](../guides/formatting-and-linting.md).

### `jux check`

```text
jux check [PATH...] [--fix] [--unsafe-fixes] [--fmt]
          [--format <tty|json|sarif|checkstyle>] [--preset ...]
          [--select <LIST>] [--ignore <LIST>] [--deny-warnings]
          [--config <FILE>] [--stdin-filename <PATH>] [--color ...] [--threads <N>]
          [--project <FILE>] [--module <ID>] [--jdk <SPEC_OR_PATH>]
          [--release <N> | --source <N> --target <N>]
          [--add-modules <LIST>] [--classpath <ENTRIES>] [--sync]
          [--experimental-channel <PROFILE:BUILD>]
```

Project-level syntax, semantic, and lint checks. Inherits the check and output flags from `jux lint`. `--fmt` also checks formatting, and `--fmt --fix` formats after applying fixes. TTY output with `--fix` writes the same single `Applied N fixes; M diagnostics remaining` stderr summary; TTY source paths are normalized as in `jux fmt`. SARIF includes both Tier 1 and Tier 2 rules. `--project` reads an explicit `jux-project.json`; `--module` selects a module; `--release` uses the target version's standard library view; `--source` and `--target` must be given as a pair and retain the host JDK's API view; `--add-modules` adds platform modules; `--classpath` uses a standalone detached classpath; `--sync` runs the build tool to export the model; `--experimental-channel` enables an experimental specification channel. Strict mode adds semantic `style/unused-local` and `style/unused-method` diagnostics (no auto-fixes; package-private method checks require a complete project view, not detached `--classpath`). Partial-model notes are limited to real gaps: a dependency-free native project without `jux.lock` is complete, the missing-test-graph note is printed once per module only when checked files actually use that module's test view, and stdin `--fix` suppresses both partial notes; missing JDKs and stale/corrupt locks are never silent. See [Formatting and Linting](../guides/formatting-and-linting.md).

---

## Editors and Diagnostics

### `jux lsp`

```text
jux lsp [--stdio] [--listen <ADDR> | --connect <ADDR>]
        [--project <FILE>] [--jdk <SPEC_OR_PATH>] [--auto-sync]
```

Starts the language server. Uses stdio by default; `--listen` / `--connect` are for TCP debugging (unauthenticated, trusted environments only). `--project` reads an explicit model; `--auto-sync` runs build tool sync on initialization. See [LSP and Editors](../guides/lsp-and-editors.md).

### `jux metadata`

```text
jux metadata [PATH] [--project <FILE>] [--format-version <0|1>]
             [--sync] [--jdk <SPEC_OR_PATH>] [--output <FILE>]
```

Exports `jux-project.json`. `--format-version` defaults to `1` (frozen v1); `0` emits a v0 projection compatible with older consumers (for non-native build systems it omits `test_compilation` and strips v1-only fields); any other value fails. `--project` reads an existing model; `--sync` runs the build tool to export; `--output` writes atomically to a file instead of stdout. Validates the model before output. See [`jux-project.json` v1 Specification](jux-project-json-v1.md).

### `jux explain`

```text
jux explain [OPTIONS] <QUERY> [PATH]
```

Explains the resolution source, MR-JAR selection, shadowing, and invisibility reasons for a class or member (`Class#member`). Options: `--project`, `--module`, `--release`, `--source` + `--target`, `--add-modules`, `--jdk`, `--classpath`, `--sync`, `--format <tty|json>`, `--color <auto|always|never>`. For project views, the selected module's existing main output (`target/classes`) is searched after module path and before dependency class path without building the project or scanning test outputs; unbuilt output is skipped and explicit `--classpath` remains detached without injecting it. Host JDK `ct.sym` stubs under `--release` are labeled `host JDK ct.sym stub classfile <major>.<minor>` with the actual stub version. Returns 1 if the class/member is not visible. See [Profiling and `jux explain`](../guides/profiling-and-explain.md).

---

## Environment and Migration

### `jux jdk`

```text
jux jdk list [--available]
jux jdk install <SPEC>
jux jdk use <SPEC>
jux jdk pin <SPEC>
jux jdk path [<SPEC>]
jux jdk uninstall <SPEC>
jux jdk adopt [<PATH>]
jux jdk setup-proxies
```

Manages toolchains, adopts local JDKs, and creates Java command proxies. `list` outputs `id<TAB>home`; `list --available` outputs `vendor<TAB>version<TAB>channel`; `install`/`path` outputs the JDK home directory; `setup-proxies` outputs the proxy `bin` directory. See [JDK Management and Proxies](../getting-started/jdk-and-proxy.md).

### `jux migrate`

```text
jux migrate --from <checkstyle|maven> [PATH]
            [--editorconfig <PATH>] [--output <FILE>] [--dry-run]
```

Converts existing configurations:

- `--from checkstyle`: reads Checkstyle XML (defaults to `checkstyle.xml`), optional `.editorconfig` (defaults to the same directory as the XML), and output (defaults to `jux.toml` in the same directory). `--dry-run` prints the proposed TOML.
- `--from maven`: reads `pom.xml` (path can be given explicitly). `--dry-run` prints the proposed manifest for each module. The root `[workspace]` keeps `resolver = "maven-compat"` but omits `members` for a single-module project unless the POM is a Reactor; Reactor modules are written in Maven order, existing keys/comments are preserved, and re-running migration is stable. `--editorconfig` and `--output` do not apply to Maven migration.
- Plugins, modules, or resource directories that cannot be migrated are printed to stderr as `not migrated: ...`.

See [Migrating from Checkstyle and EditorConfig](../migration/from-checkstyle.md) and [Migrating from Maven](../migration/from-maven.md).
