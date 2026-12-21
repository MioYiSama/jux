# jux CLI Reference (v1.2.1)

`jux` has **21 top-level subcommands** and **8 `jux jdk` subcommands**. All subcommands support `-h`/`--help` and `-V`/`--version`.

## Exit Codes

| Code | Meaning |
| :--- | :--- |
| `0` | Success (no failing issues). |
| `1` | Code issues: `fmt --check`/`--diff` needs reformatting; `lint`/`check` found errors (or warnings under `--deny-warnings`); `check --fmt` found formatting differences; `test` had failing tests; `explain` found class/member not visible. |
| `2` | Usage/argument error (`clap`), manifest/config error, I/O error, dependency resolution failure, compilation/build error, tool invocation error, or trace init/flush failure. |

`jux run` and `jux x` forward the executed Java process's exit code. Failed `jux task` commands return `2`.

## Environment Variables

| Variable | Purpose |
| :--- | :--- |
| `JUX_HOME` | Unified root directory (derives `config.toml`, `cache/`, `jdks/`, `bin/`). |
| `JUX_CACHE_DIR` / `JUX_CACHE` | Override cache directory (`JUX_CACHE_DIR` takes precedence). |
| `JUX_CONFIG_HOME` | Directory containing `credentials.toml` (does not affect `config.toml`). |
| `JUX_JDK` | Toolchain selector (lower priority than `--jdk` / `+<spec>`, higher than project files). |
| `JUX_JDK_MIRROR` | JDK download mirror: `cernet`, `upstream` / `off` / `none`, or custom base URL. |
| `JUX_JDK_REGION_PROBE` | Set to `network` to allow a cached (24h) country-code lookup when local locale/timezone cannot determine China region. Off by default. |
| `JUX_JDK_INDEX_URL` | Override the JDK sparse index URL. |
| `JUX_REPO_<ID>_TOKEN` | Bearer/token credential for repository `<ID>` (uppercased, non-alphanumeric → `_`, e.g. `my-repo` → `JUX_REPO_MY_REPO_TOKEN`). |
| `JUX_REPO_<ID>_USERNAME` / `JUX_REPO_<ID>_PASSWORD` | Basic auth credentials for `<ID>` (must both be set). |
| `JUX_TRACE_CHROME` | Write Chrome Trace JSON (`{"traceEvents":[...]}`) to this path. |
| `NO_COLOR` | Disables ANSI color when `--color auto`. |

Default OS directories (when `JUX_HOME` is unset):
- **Data** (managed JDKs, proxies): `${XDG_DATA_HOME:-~/.local/share}/jux` | `%LOCALAPPDATA%\jux`
- **Global config** (`config.toml`): `${XDG_CONFIG_HOME:-~/.config}/jux/config.toml` | `%APPDATA%\jux\config.toml`
- **Cache** (CAS, compile cache): `${XDG_CACHE_HOME:-~/.cache}/jux` | `%LOCALAPPDATA%\jux\cache`

Global `config.toml` keys mentioned in docs: `auto_install` (boolean, enables on-demand JDK installs for non-offline, non-proxy commands), `jdk_mirror`, `jdk_index_url`.

---

## Project & Dependency Commands

### `jux init`
```text
jux init [--name <NAME>] [--group <GROUP>] [--lib | --bin]
```
- Defaults: `--name` = current directory name, `--group` = `com.example`, `--bin` (generates `src/main/java/<group>/App.java`). `--lib` and `--bin` are mutually exclusive.
- Both `--bin` and `--lib` templates are generated default-formatter compliant (2/4-space layout), so `jux fmt --check` passes immediately without writing format config or a lockfile.
- Sets `[package].version = "0.1.0"` and `[compile].release` to detected LTS 17/21/25 (fallback `21`).
- Adds `/target/` to `.gitignore`; refuses to overwrite existing `jux.toml` or source file; validates manifest before writing.

### `jux add`
```text
jux add <COORDINATE> [--dev | --runtime | --provided | --processor | --bom]
        [-p <PACKAGE>] [--offline] [--no-sync]
```
- `<COORDINATE>`: `group:artifact[:version]`. Omitting version fetches latest stable (filters `-SNAPSHOT` and prereleases); forbidden under `--offline`.
- Scope flags (mutually exclusive): default → `[dependencies]`, `--dev` → `[test-dependencies]`, `--runtime` → `[runtime-dependencies]`, `--provided` → `[provided-dependencies]`, `--processor` → `[annotation-processors]`, `--bom` → `[boms]`.
- Preserves TOML formatting/comments; refreshes `jux.lock` unless `--no-sync`.

### `jux remove`
```text
jux remove <COORDINATE> [--dev | --runtime | --provided | --processor | --bom]
           [-p <PACKAGE>] [--no-sync]
```
- `<COORDINATE>` must have exactly two segments (`group:artifact`). Fails without writing if table/key is missing. Preserves empty table headers and comments. Refreshes `jux.lock` unless `--no-sync`.

### `jux lock`
```text
jux lock [--check] [--offline]
```
- `--check`: verify `jux.lock` exists and `manifest-hash` matches, without writing or downloading.
- Default: re-solves if missing/stale, writes atomically, and ensures locked artifacts are in the CAS (`--offline` uses local cache only).

### `jux sync`
```text
jux sync [--locked] [--offline]
```
- Native `jux.toml` workspaces only (does *not* invoke Maven/Gradle — use `--sync` on `check`/`metadata`/`explain`/`lsp` for that).
- Populates and SHA-256 verifies artifacts in CAS. Without `--locked`, re-solves a missing/stale lockfile first; `--locked` fails instead of modifying `jux.lock`.

### `jux tree`
```text
jux tree [-p <PACKAGE>] [--scope <compile|runtime|test-compile|test-runtime|processor>]
```
- Displays the module dependency tree for the chosen scope from `jux.lock` (requires existing, fresh lockfile). Default scope: `compile` (`test` is documented as an alias for `test-runtime`).

### `jux clean`
```text
jux clean
```
- Removes `target/classes`, `target/test-classes`, and `target/jux` per module after safety-checking they do not contain other modules or source inputs. Does *not* delete JARs from `jux pack` or other top-level `.jar` files in each module's `target/`.
- After successful removal, retained immediate regular `.jar` files (ASCII case-insensitive extension; symlinks not followed) are written to stderr as sorted, deduplicated `kept JAR: <path>` notices. Nested or symlinked JARs are not listed; missing target directories are skipped; enumeration errors fail with the path; silent when none remain.

### `jux pack`
```text
jux pack [-p <PACKAGE>] [--locked] [--offline] [--no-daemon]
```
- Compiles main targets (no tests) and creates deterministic thin JAR `target/<name>-<version>.jar` (`0.0.0` if version unset).
- Sorted UTF-8 entries, fixed timestamps/permissions, uncompressed storage, generated `META-INF/MANIFEST.MF` with `Main-Class` if `[package].main` is set. Errors on symlinks. Atomic replace.

---

## Build, Test, Run & Task Commands

### `jux build`
```text
jux build [-p <PACKAGE>] [--test-targets] [--locked] [--offline]
          [--no-daemon] [--jdk <SPEC_OR_PATH>] [--stats-json]
```
- Compiles workspace or selected module via `jux-javacd` (requires host JDK 17+; can target Java 8–25). `--no-daemon` runs `javac` directly.
- `--stats-json` prints `enumerated_paths`, `files_stat_checked`, `files_hashed`, `bytes_read`, `javac_modules_invoked`, `cache_hits`, `abi_avoided_downstream`.

### `jux test`
```text
jux test [-p <PACKAGE>] [--filter <FILTER>] [--cache] [--format <tty|json>]
         [--locked] [--offline] [--no-daemon] [--jdk <SPEC_OR_PATH>]
```
- Compiles and runs JUnit Platform tests (up to 4 concurrent JVMs across independent modules; requires local JDK 17+).
- Runs tests for real every time by default. `--cache` reuses passing results only when `[test].pure = true` (never caches failures, aborts, or 0-invocation runs).
- `--format json` fields: `discovered_tests`, `executed_invocations`, `passed`, `failed`, `skipped`, `aborted`, `failures`.

### `jux run`
```text
jux run [--main <CLASS>] [-p <PACKAGE>] [--locked] [--offline]
        [--no-daemon] [--jdk <SPEC_OR_PATH>] [--] [ARGS...]
jux run <SCRIPT.java> [ARGS...]
```
- Project mode: uses `[package].main` (or `--main`); launches with `--module-path`/`--module` if `module-info.class` exists, else `-classpath`. Adds `--enable-preview` if `[toolchain].preview = true`.
- Script mode: triggered when first positional argument ends with `.java`; disallows `--package` and `--locked`.

### `jux x` (alias `juxx`)
```text
jux x [--jdk <SPEC>] [--main <CLASS>] [--resolver <pubgrub|maven-compat>]
      [--offline] [--repository <ID=URL>]... <COORDINATE> [ARGS...]
```
- Resolves and runs `group:artifact[:version]` in an isolated cache without touching the current workspace.
- `--repository` is repeatable and *replaces* Maven Central.
- `juxx` alias is installed by `jux jdk setup-proxies`.

### `jux task`
```text
jux task [<NAME>] [--list] [--no-cache] [-p <PACKAGE>]
```
- Runs `[tasks.<name>]` (`sh -c` on Unix, `cmd /C` on Windows). Requires either `<NAME>` or `--list`.
- Skips execution only when both `inputs` and `outputs` are non-empty, outputs exist, and digests of `run`, `cwd`, `env`, inputs, and outputs match `target/jux/state/task-<blake3(name)>.txt`.
- Each task actually skipped by the cache writes `{name}: up-to-date (cached)` to stderr once in execution order (shared dependencies deduplicated), never altering task stdout. First runs, input changes, missing outputs, and `--no-cache` print no notice.

---

## Code Quality Commands

### `jux fmt`
```text
jux fmt [PATH...] [--check] [--diff] [--stdin-filename <PATH>]
        [--style <google|palantir|standard>] [--line-width <N>]
        [--indent-width <N>] [--config <FILE>] [--threads <N>]
```
- Zero-JVM, respects `.gitignore` and `.juxignore`. `--check` and `--diff` are mutually exclusive and non-writing.
- `--stdin-filename` cannot be combined with positional `PATH` args. `--threads 0` = auto.
- TTY paths and unified diff headers normalize relative to cwd when inside it, drop leading `./` (headers `a/src/...`, never `a/./...`), preserve outside paths/`..`, and use `/` on Windows; actual file identity and read/write paths are unchanged.

### `jux lint`
```text
jux lint [PATH...] [--fix] [--unsafe-fixes] [--format <tty|json|sarif|checkstyle>]
         [--preset <minimal|recommended|strict>] [--select <LIST>] [--ignore <LIST>]
         [--deny-warnings] [--config <FILE>] [--stdin-filename <PATH>]
         [--color <auto|always|never>] [--threads <N>] [--list-rules]
```
- Zero-JVM single-file syntax and Tier 1 rules. `--stdin-filename` + `--fix` writes fixed source to stdout, diagnostics to stderr.
- TTY `--fix` writes one `Applied N fixes; M diagnostics remaining` line to stderr after diagnostics (`N` counts accepted source-changing fixes, not formatting; never in JSON/SARIF/Checkstyle); TTY paths normalize relative to cwd.
- `--format sarif` for `jux lint` includes only Tier 1 rules (registry order preserved; rule catalog emitted even with zero results). Semantic strict rules (`style/unused-local`, `style/unused-method`) are not run by `jux lint`; use `jux check`/LSP. `--list-rules` shows all 56 rules.

### `jux check`
```text
jux check [PATH...] [--fix] [--unsafe-fixes] [--fmt]
          [--format <tty|json|sarif|checkstyle>]
          [--preset <minimal|recommended|strict>] [--select <LIST>] [--ignore <LIST>]
          [--deny-warnings] [--config <FILE>] [--stdin-filename <PATH>]
          [--color <auto|always|never>] [--threads <N>] [--list-rules]
          [--project <FILE>] [--module <ID>] [--jdk <SPEC_OR_PATH>]
          [--release <N> | --source <N> --target <N>]
          [--add-modules <LIST>] [--classpath <ENTRIES>] [--sync]
          [--experimental-channel <PROFILE:BUILD>]
```
- Project-level semantic + Tier 2 lint checks. `--fmt` checks formatting (`format/not-formatted`); `--fmt --fix` fixes then formats.
- TTY `--fix` writes the same single `Applied N fixes; M diagnostics remaining` stderr summary; TTY paths normalize to cwd; SARIF includes both Tier 1 and Tier 2 rules.
- Strict mode adds `style/unused-local` and `style/unused-method` (`warn`, no fixes; package-private method checks need a complete project view, not detached `--classpath`).
- Partial notes only for real gaps: dependency-free native projects without `jux.lock` are complete; missing-test-graph notes print once per module only when checked files actually use that module's test view; stdin `--fix` suppresses both partial notes; missing JDKs and stale/corrupt locks are never silent.
- `--project` conflicts with `--sync`. `--classpath` conflicts with `--project`, `--module`, `--sync`. `--source` and `--target` must be paired and keep host JDK's API view (unlike `--release`).

---

## Editor, Metadata & Diagnostic Commands

### `jux lsp`
```text
jux lsp [--stdio | --listen <ADDR> | --connect <ADDR>]
        [--project <FILE>] [--jdk <SPEC_OR_PATH>] [--auto-sync]
```
- Default is `--stdio`. TCP modes (`--listen` / `--connect`) are unauthenticated — trusted local debugging only.

### `jux metadata`
```text
jux metadata [PATH] [--project <FILE>] [--format-version <0|1>]
             [--sync] [--jdk <SPEC_OR_PATH>] [--output <FILE>]
```
- Exports `jux-project.json` (default `--format-version 1`; `0` emits deprecated v0 projection, planned for removal in 2.0). Writes atomically with `--output`.

### `jux explain`
```text
jux explain [OPTIONS] <QUERY> [PATH]
```
- `<QUERY>`: fully qualified class name or `Class#member`.
- Options: `--project`, `--module`, `--release`, `--source` + `--target`, `--add-modules`, `--jdk`, `--classpath`, `--sync`, `--format <tty|json>`, `--color <auto|always|never>`.
- Project views search the selected module's existing main output (`target/classes`) after module path and before dependency class path, without building or scanning tests; unbuilt output is skipped and explicit `--classpath` stays detached (no injected output). Host JDK `ct.sym` stubs under `--release` use the `host JDK ct.sym stub classfile <major>.<minor>` label with the actual stub version.

---

## Toolchain & Migration Commands

### `jux jdk`
```text
jux jdk list [--available]        # list: id<TAB>home | --available: vendor<TAB>version<TAB>channel
jux jdk install <SPEC>            # download, SHA-256 verify, atomic install; prints JAVA_HOME
jux jdk use <SPEC>                # write global default to config.toml
jux jdk pin <SPEC>                # pin in current dir's jux.toml [toolchain]
jux jdk path [<SPEC>]             # print resolved JAVA_HOME (may auto-install if configured)
jux jdk uninstall <SPEC>          # remove managed JDK or forget adopted record (keeps original dir)
jux jdk adopt [<PATH>]            # record existing JDK; auto-detects if PATH omitted (errors if >1)
jux jdk setup-proxies             # link java/javac/.../juxx into data bin/; prints dir path
```
- Common `<SPEC>` forms: `21`, `temurin-21`, `25-ea`, `openjdk-25`, `graalvm-21`. Vendors: `temurin`, `corretto`, `zulu`, `graalvm`, `openjdk`, `any`.
- EA builds are only matched when `-ea` is requested or `preview = true`.
- Proxied tools: `java`, `javac`, `jar`, `javadoc`, `jshell`, `jdeps`, `jcmd`, `jfr`, `javap`, `jps`, `jstack`, `jmap`, `jinfo`, `jstat`, `keytool`, `jlink`, `jmod`, `jpackage`, `serialver`, `rmiregistry`, `juxx`.
- On macOS, `adopt` automatically normalizes `Contents/Home`.

### `jux migrate`
```text
jux migrate --from <checkstyle|maven> [PATH]
            [--editorconfig <PATH>] [--output <FILE>] [--dry-run]
```
- `--from checkstyle`: defaults to `checkstyle.xml`, sibling `.editorconfig`, output `jux.toml`.
- `--from maven`: defaults to `pom.xml`; `--editorconfig` and `--output` are rejected. Root `[workspace]` keeps `resolver = "maven-compat"` and omits `members` for single-module projects; Reactor projects write members in Maven order without removing existing keys, and re-running migration is stable.
- `jux migrate --from gradle` does *not* exist in v1.
