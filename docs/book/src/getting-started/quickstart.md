# 5-Minute Quick Start

This page walks through the complete workflow for a native jux project in five minutes: creating a project, formatting, linting, semantic checking, adding dependencies, building, testing, running, packaging, tasks, and exporting compile views.

Before starting, make sure `jux` is installed (see [Install jux](install.md)). If your machine does not have a JDK yet, you can install one managed by jux:

```sh
jux jdk install temurin-21
jux jdk use temurin-21
```

## 1. Create a Project

```sh
mkdir hello
cd hello
jux init --name hello --group com.example
```

`jux init` creates:

- `jux.toml`: package manifest and compiler options;
- `src/main/java/com/example/App.java`: default executable entry point;
- `.gitignore`: includes `/target/`.

The generated `jux.toml` looks like:

```toml
[package]
group = "com.example"
name = "hello"
version = "0.1.0"
main = "com.example.App"

[compile]
release = "21"
```

`--lib` generates a library project without a `main` method; `--name` and `--group` are optional and default to the current directory name and `com.example`, respectively. If JDK 17, 21, or 25 is detected locally, `[compile].release` follows that LTS major version; otherwise it falls back to `"21"`.

## 2. Format, Lint, and Check

```sh
jux fmt --check src
jux fmt src
jux lint src
jux check --fmt
```

- `jux fmt --check` checks formatting without modifying files and returns 1 if changes are needed. `jux fmt` writes the formatted output.
- `jux lint` runs syntax and single-file rules (default preset: `recommended`). `jux lint --fix` applies safe fixes; `--unsafe-fixes` allows fixes that may change behavior.
- `jux check --fmt` performs type, null-safety, and resource checks in the project context, along with a formatting check. Fixes and formatting can be run together:

```sh
jux check --fmt --fix
```

When paths are omitted, `jux check` checks the project source root (default `src/main/java`); when given paths like `src/test/java`, it selects the corresponding test view based on the project model. Check errors, formatting mismatches, or warnings under `--deny-warnings` return 1; configuration and tool errors return 2.

## 3. Add Dependencies and Lock

The easiest way to edit the manifest is `jux add`:

```sh
jux add org.slf4j:slf4j-api:2.0.16
jux add org.junit.jupiter:junit-jupiter:5.11.3 --dev
```

`--dev` writes to `[test-dependencies]`; other scope flags include `--runtime`, `--provided`, `--processor`, and `--bom`. When no version is given, jux queries the repository for the latest stable version; with `--offline`, an explicit version is required. By default `jux add` refreshes the lockfile; pass `--no-sync` to edit only the manifest.

Manage the lockfile and dependency cache directly:

```sh
jux lock                 # Resolve and ensure jux.lock and the dependency cache (rewriting if stale)
jux lock --check         # Only check that the lockfile exists and matches the manifest
jux sync                 # Populate the CAS cache from the lockfile (re-resolving first if stale)
jux sync --locked        # Require an existing, fresh lockfile without modifying it
jux sync --offline       # Do not access the network
jux tree --scope runtime # View the ordered runtime dependency paths
```

Commit `jux.lock` to version control. `jux build --locked --offline` uses only the local lockfile and cache.

## 4. Build, Test, and Run

```sh
jux build
jux build --stats-json
jux test
jux test --format json
jux run -- arg1 arg2
```

- `jux build` compiles main sources through the resident compiler service `jux-javacd`; `--test-targets` compiles test sources as well. `--no-daemon` invokes the `javac` subprocess directly instead.
- `jux test` compiles and runs JUnit tests, executing them for real every time by default; passing results are reused only when `[test].pure = true` and `jux test --cache` is explicitly passed. `--filter` filters by test class or test invocation.
- `jux run` reads `[package].main`; override it with `--main com.example.App`. Arguments after `--` are passed to the application.

Write a test (for example `src/test/java/com/example/AppTest.java`) and make sure test dependencies include JUnit 5, for example:

```toml
[test-dependencies]
"org.junit.jupiter:junit-jupiter" = "5.11.3"
```

Then run `jux test`.

## 5. Package

```sh
jux pack
```

`jux pack` compiles the selected package and packages `target/classes` (including copied resources) into `target/<name>-<version>.jar`. If `[package].main` is configured, `Main-Class` is written into the JAR's `MANIFEST.MF`. This is a **deterministic thin JAR**: dependencies are excluded, and entry ordering and timestamps are fixed; supply dependencies via classpath or module path at runtime. In a workspace, select a module with `-p <package>`.

## 6. Declarative Tasks

Declare tasks in `jux.toml`:

```toml
[tasks.verify]
depends = ["build"]
inputs = ["src/**/*.java", "jux.toml"]
outputs = ["target/classes/**"]
run = "jux check --fmt"

[tasks.build]
run = "jux build"
```

```sh
jux task --list
jux task verify
jux task verify --no-cache
```

Tasks can declare `depends`, `inputs`, `outputs`, `run`, `cwd`, and `env`. Execution is skipped only when both `inputs` and `outputs` are non-empty, the outputs exist, and the input/output content digests match the last recorded run; `--no-cache` forces re-execution. `run` executes via `sh -c` on Unix and `cmd /C` on Windows.

## 7. Run Maven Applications Ephemerally

`jux x` resolves and runs a Maven application and its runtime transitive dependencies in an isolated cache without modifying the current project:

```sh
jux x group:artifact:version arg1 arg2
jux x --resolver maven-compat group:artifact:version arg1
```

`--jdk`, `--main`, `--offline`, and repeatable `--repository ID=URL` flags control the JDK, entry class, offline mode, and repositories. After running `jux jdk setup-proxies`, you can also use the `juxx` alias directly. With `--resolver maven-compat`, version mediation follows Maven's pure-POM, nearest-definition-wins, and declaration-order rules (see [Migrating from Maven](../migration/from-maven.md)).

## 8. Export the Compile View

`jux metadata` outputs `jux-project.json` for editors or external tools:

```sh
jux metadata > jux-project.json
jux metadata --format-version 0 > jux-project-v0.json
```

jux 1.0 outputs `schema_version = 1` by default; `--format-version 0` projects it into the legacy v0 shape for consumers that have not yet upgraded. See the [`jux-project.json` v1 Specification](../reference/jux-project-json-v1.md) for field definitions.

For Maven or Gradle projects, static discovery does not run build tools by default; pass `--sync` to execute the build and extract the authoritative compile view:

```sh
jux metadata --sync --output jux-project.json
```

Only use `--sync` when you trust the project's build scripts.

## 9. Single-File Scripts

Without a project directory, you can directly run a Java compact source file (JEP 512, requires JDK 25+) with a `/// jux` dependency header:

```sh
jux run Script.java hello
```

See [Single-File Scripts](../guides/scripts.md) for example file contents and full rules.

## Next Steps

- Connect an editor: [LSP and Editors](../guides/lsp-and-editors.md).
- Dive deeper into formatting, linting, and checks: [Formatting and Linting](../guides/formatting-and-linting.md).
- Reduce CI and local check times: [Building and Testing](../guides/build-and-test.md).
- Migrate an existing Maven project: [Migrating from Maven](../migration/from-maven.md).
