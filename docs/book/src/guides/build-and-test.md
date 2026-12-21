# Building and Testing

jux's native build combines a Rust-based project, dependency, and scheduling engine with a resident Java compilation service, `jux-javacd`. Rust handles the module DAG, locking, cache keys, incremental scanning, and artifact cleanup, while `jux-javacd` invokes the target JDK's `javax.tools.JavaCompiler` to emit standard `.class` files.

## Building: `jux build`

```sh
jux build
jux build --test-targets
jux build --locked --offline
jux build --stats-json
jux build -p com.example:app --jdk temurin-21
```

| Flag | Description |
| :--- | :--- |
| `-p, --package <PACKAGE>` | Select a workspace module (module ID or unique package name). |
| `--test-targets` | Also compile test sources. |
| `--locked` | Require an existing `jux.lock` that matches the manifest; do not modify the lockfile. |
| `--offline` | Do not access the network; fail if required dependencies or JDKs are not in the local cache. |
| `--no-daemon` | Spawn a `javac` subprocess directly instead of connecting to the resident `jux-javacd`. |
| `--jdk <SPEC_OR_PATH>` | Select a toolchain specification or JDK home directory. |
| `--stats-json` | Print JSON work statistics for this build: `enumerated_paths`, `files_stat_checked`, `files_hashed`, `bytes_read`, `javac_modules_invoked`, `cache_hits`, `abi_avoided_downstream`. |

Default output directories are fixed:

- Main output: `target/classes`
- Test output: `target/test-classes`
- APT generated sources: `target/jux/generated-sources/apt/main` and `target/jux/generated-sources/apt/test`
- Build state and task cache state: `target/jux/...`

Source, resource, and test roots are configured under `[sources]` and default to `src/main/java`, `src/main/resources`, `src/test/java`, and `src/test/resources`.

### Locking and Syncing

Native projects commit `jux.lock`. Dependency resolution before a build follows these rules:

- Default: if `jux.lock` exists and its `manifest-hash` matches the current manifest, use the lockfile; if missing or stale, re-solve and write the lockfile (using only locally available information under `--offline`).
- `--locked`: **do not modify the lockfile**; error immediately if the lockfile is missing or stale.
- `--offline`: do not access the network; error if a required artifact is missing from the content-addressed store (CAS). Combine with `--locked` in CI to verify fully offline builds.

Related commands:

```sh
jux lock              # Ensure jux.lock exists and is fresh (rewrite if stale) and populate the CAS; --check verifies only, --offline avoids the network
jux sync              # Download/verify required artifacts into the CAS per the lockfile (re-solves if stale)
jux sync --locked     # Require a fresh lockfile and do not modify it
jux tree --scope compile
jux clean
```

`jux clean` removes each module's managed `target/classes`, `target/test-classes`, and `target/jux` directories, verifying that managed outputs do not encompass other module roots or source inputs. JARs produced by `jux pack` are not removed by `clean`.

### Resident Compilation Service: `jux-javacd`

- Each target JDK gets its own daemon process; communication uses a length-prefixed binary framing protocol with no external Java library dependencies.
- The daemon reuses compiler and file-manager metadata in memory, significantly reducing the startup overhead of repeated `javac` invocations.
- At the `jux-javacd` boundary, compiler diagnostics explicitly convert `javax.tools.Diagnostic` UTF-16 offsets into UTF-8 coordinates, so sources containing CJK characters or 4-byte emoji render accurately.
- The daemon exits automatically when idle. If it is unavailable or `--no-daemon` is passed, jux falls back to running `javac` directly as a subprocess.
- Running the resident compilation service requires a host JDK 17+ to launch the daemon JVM. Target bytecode and language level may still be set to Java 8–25; when the target JDK itself satisfies the host requirement, it is preferred.

### Incremental Builds and Caching Strategy

The builder uses a conservative caching and incremental strategy:

- **Stat-First Scanning**: compare file metadata such as `(mtime, size)` first, then compute BLAKE3 digests only for changed inputs.
- **Workspace DAG Scheduling**: build independent modules concurrently according to the dependency graph; `[dependencies]` / `path` module dependencies form an acyclic graph.
- **Ordered Action Key**: classpath / modulepath / processor path ordering, compiler options, target version, and input digests all contribute to the cache key; differing orderings never collide on the same entry.
- **Public ABI Compile Avoidance**: when only method bodies change and the public ABI fingerprint is unchanged (including `public static final` constant values), downstream recompilation is skipped; changing a constant value triggers downstream recompilation.
- **Annotation Processor Caching Policy**:
  - When no processors are declared, `-proc:none` is appended and compilation is cached as pure compilation.
  - When only `org.projectlombok:lombok` is declared, compilation is cached using Lombok inputs, automatically including ancestor `lombok.config` files discovered upward (stopping at `config.stopBubbling = true`).
  - Other processors are **not cached** by default; they are cached against declared inputs only when `cache = "unsafe-allow"` is explicitly set with a non-empty `extra-inputs` list.
  - Compilations with unknown processors and no declared policy are never stored in the shared cache, preventing incorrect reuse.
- **Generated Sources as Inputs**: managed generated source roots (APT output) are explicitly scanned and hashed, so they are not skipped even when matched by `.gitignore`.
- **Stale Output Cleanup**: when a source file or inner class is deleted, or an annotation processor stops generating a helper class, incremental builds remove the obsolete `.class` file so incremental output matches a clean build. If downstream code still references the deleted class, the incremental build fails with a compile error just like a clean build.

When a build fails and `jux-javacd` returns compiler diagnostics, jux prints the module name and diagnostics to stderr and exits with code `2`.

## Running: `jux run`

```sh
jux run -- arg1 arg2
jux run --main com.example.App -- --flag value
```

In project mode, `jux run` reads `[package].main` from the current module (or the module selected by `-p`), which can be overridden with `--main`; the class name must be valid. After building:

- If the output directory contains `module-info.class`, it launches in module mode with `--module-path ... --module <module-name>/<main-class>`.
- Otherwise, it launches with `-classpath ... <main-class>`.
- If the manifest enables `[toolchain].preview = true`, `--enable-preview` is added.
- Arguments after `--` are forwarded verbatim to the application.

`jux run` also supports running a single `.java` file directly (JEP 512 compact source files and `/// jux` headers); see [Single-File Scripts](scripts.md). Script mode disallows `--package` and `--locked`.

## Testing: `jux test`

```sh
jux test
jux test --format json
jux test --filter com.example.AppTest
jux test --cache
jux test -p com.example:app
```

`jux test` compiles test sources (and required main sources) and runs tests in an isolated test JVM via the embedded JUnit Platform launcher. Multiple independent modules execute with bounded concurrency (up to 4 JVMs).

### Test Caching

- **Tests execute for real by default**; cached results are not reused automatically, preventing false greens.
- Passed pure test results may be reused only when `[test] pure = true` is set **and** `--cache` is explicitly passed on the command line. Failed, aborted, or zero-invocation runs are never cached.
- `pure = true` clears the test JVM's environment variables, retaining only those listed in `[test].env-allowlist` (plus `SystemRoot` and `WINDIR` on Windows). The cache key includes `[test].jvm-args`, the filter, classpath, and output class files.
- Test dependencies, `jvm-args`, and the environment allowlist are configured under `[test]` in the [`jux.toml` v1 Specification](../reference/jux-toml-v1.md).

### Filtering and Reporting

- `--filter <FILTER>`: select matching test classes or test invocations.
- `--format <tty|json>`: TTY summary by default; JSON outputs a structured report:

```json
{
  "discovered_tests": 12,
  "executed_invocations": 14,
  "passed": 13,
  "failed": 1,
  "skipped": 0,
  "aborted": 0,
  "failures": ["..."]
}
```

(See `jux test --format json` output and [CLI Reference](../reference/cli.md) for the exact field names.)

Exit codes: `0` when all tests pass; `1` when any test fails; `2` for compilation, configuration, or tooling errors.

Running tests requires a local JDK 17+ (to host the test launcher JVM). Target test code may still use an older or newer language level declared by the project.

## Packaging: `jux pack`

```sh
jux pack
jux pack -p com.example:lib --locked --offline
```

`jux pack` runs a regular build (without compiling tests) and then packages compiled outputs and resources from `target/classes` into a **deterministic thin JAR**:

- Output path: `target/<name>-<version>.jar` (`0.0.0` if no version is set).
- Writes `Main-Class` if `[package].main` is configured and validates the class name format.
- Entries are sorted by UTF-8 name, include a generated `META-INF/MANIFEST.MF`, and ignore any existing manifest in `target/classes`.
- Uses fixed DOS timestamps, fixed Unix permissions, and uncompressed storage, so identical build outputs produce byte-for-byte identical JARs.
- Errors on symlinks rather than following and archiving them.
- Writes to a temporary file first and atomically replaces the target JAR.

This is a thin JAR: it does not bundle dependencies, perform shading/relocation/SPI merging, or generate `Class-Path`. Provide the dependency classpath/module-path yourself when running it, or use `jux run` / `jux x`.

## Declarative Tasks: `jux task`

```toml
[tasks.build]
run = "jux build"

[tasks.verify]
depends = ["build"]
inputs = ["src/**/*.java", "jux.toml"]
outputs = ["target/classes/**"]
run = "jux check --fmt"
cwd = "."
env = { CI = "1" }
```

```sh
jux task --list
jux task build
jux task verify --no-cache
jux task verify -p com.example:app
```

- `depends` runs prerequisite tasks in the same module first; cyclic dependencies are errors.
- `inputs` / `outputs` are files, directories, or globs relative to the module root; absolute paths and `..` are forbidden. Both input and output contents participate in the task cache key.
- Execution is skipped only when both `inputs` and `outputs` are non-empty, outputs exist, and the digests of `run`, `cwd`, `env`, inputs, and outputs match `target/jux/state/task-<hash>.txt`. `--no-cache` forces re-execution.
- `run` executes via `sh -c` on Unix and `cmd /C` on Windows; omitting `run` executes only prerequisites.
- Tasks in the workspace root manifest can be run directly from the root (taking precedence over module tasks with the same name); use `-p` to select a member module. `--list` prints plain task names in single-module projects; in a workspace, it lists root tasks first, then member tasks as `<module-id>:<task>`. The cache file is `target/jux/state/task-<blake3(task-name)>.txt` under the module root, storing the input and output digests.

## Workspaces

The root manifest's `[workspace]` table declares `members`, `exclude`, and `resolver` (default `pubgrub`, optional `maven-compat`), along with shared toolchain, dependencies, and BOMs:

```toml
[workspace]
members = ["modules/*"]
exclude = ["modules/legacy-sandbox"]
resolver = "pubgrub"

[workspace.toolchain]
java = "21"

[workspace.dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"com.example:common" = { path = "modules/common" }
```

- Every member directory must contain a `jux.toml` with a non-empty `[package].name`.
- Members inherit root declarations via `[toolchain] workspace = true` and `{ workspace = true }` in dependency tables; local `path` dependencies may only point to workspace members, and the module dependency graph must be acyclic.
- A single `jux.lock` is maintained at the workspace root.
- All module IDs (`group:name`, or `name` when `group` is omitted) must be unique.

## CI Example

```sh
jux fmt --check src
jux check --fmt --deny-warnings
jux sync --locked
jux build --locked --offline --test-targets
jux test --locked --offline --format json
```

CI environments running full tests and external-export comparisons should provide JDK 21, Maven, and Gradle 9.9.4. See [Profiling and `jux explain`](profiling-and-explain.md) for `--stats-json` and tracing details.
