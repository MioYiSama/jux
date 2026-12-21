# Spike 021: Native project lifecycle CLI (`jux init`, `jux add`, `jux remove`, `jux pack`)

- **状态**：已实现（v1.0.0，验证提交 aae6782；设计契约保留如下）
- **Date**: 2026-12-20
- **Related**: [01-cli-and-manifest.md](./01-cli-and-manifest.md), plan 010 (strict manifest validation)

This spike records the design rationale and original spike questions for the four authoring
commands promised by `docs/architecture/01-cli-and-manifest.md`: project scaffolding, Maven
dependency editing, and packaging compiled classes into a thin JAR. The commands are now
implemented in `crates/jux_cli/src/pkg_cmd.rs` and exercised by
`crates/jux_cli/tests/cli_m2b_commands.rs`; later “prototype” references describe the
pre-implementation spike. Uber/fat JARs, bytecode relocation, and SPI merging remain
explicitly out of scope (see "Open questions").

## CLI contracts

All commands are wired into the single `jux` binary. Successful commands exit `0`.
Usage, manifest, I/O, resolution, build, and packaging failures exit `2` with a
single-line `error: ...` diagnostic on stderr (the existing `main::finish` contract;
clap parse errors also exit `2`).

Commands that only edit configuration or read an existing lockfile (`jux init`,
`jux add <coord> --no-sync`, `jux remove --no-sync`, `jux pack --locked --offline` with a
fresh lockfile) never start a Tokio runtime. `RepositoryClient` only builds its runtime
lazily inside `network()` when an HTTP(S) request is actually made, so explicit-version
and offline paths stay synchronous.

### `jux init [--name <name>] [--group <group>] [--lib | --bin]`

- **Defaults**
  - `--name`: current directory name.
  - `--group`: `com.example`.
  - `--bin` is the default when neither `--lib` nor `--bin` is passed; the two flags are
    mutually exclusive.
  - Version: `0.1.0`.
- **Validation**
  - `--name` must be non-empty ASCII `[A-Za-z0-9][A-Za-z0-9._-]*` (it is also used as the
    artifact filename stem).
  - Every `.`-separated segment of `--group` must be a valid Java identifier (the group
    is emitted as the Java package declaration and `Main-Class` prefix).
- **JDK detection**
  - Reads `JAVA_VERSION` from `$JAVA_HOME/release` (and `$JAVA_HOME/Contents/Home/release`),
    then from the home derived from the first `java` executable on `PATH`, then the
    highest version found by `JdkManager::discover_system()`.
  - If the detected major is an LTS covered by the manifest (`17`, `21`, or `25`), it is
    written to `[compile].release`; otherwise the fallback is `"21"`.
  - No `[toolchain]` section is generated, so host/global JDK selection continues to
    apply and `jux` does not force a network install on the first build.
- **Files**
  - Refuses to overwrite an existing `jux.toml` or generated source file (exit `2`).
  - `jux.toml`:
    ```toml
    [package]
    group = "com.example"
    name = "demo"
    version = "0.1.0"
    main = "com.example.App" # omitted for --lib

    [compile]
    release = "21" # detected LTS 17/21/25, fallback 21
    ```
  - `--bin`: `src/main/java/<group path>/App.java` with a `main` method that prints
    `Hello from <name>!`.
  - `--lib`: `src/main/java/<group path>/<NameInPascalCase>.java` with a final class and
    private constructor.
  - `.gitignore`: created with `/target/`; if one already exists and does not list
    `/target/` or `target/`, `/target/` is appended without disturbing existing entries.
  - The generated manifest is validated with `Manifest::from_toml` (strict Plan 010
    unknown-key validation plus `toolchain.jux` checks) before any file is written.

### `jux add <group:artifact[:version]> [--dev | --runtime | --provided | --processor | --bom] [--package <mod>] [--offline] [--no-sync]`

- **Coordinate**: exactly two or three colon-separated non-empty segments with no
  whitespace: `group:artifact` or `group:artifact:version`.
- **Scope** (mutually exclusive; default is compile):

  | Flag | Manifest table |
  | :--- | :--- |
  | *(none)* | `[dependencies]` |
  | `--dev` | `[test-dependencies]` |
  | `--runtime` | `[runtime-dependencies]` |
  | `--provided` | `[provided-dependencies]` |
  | `--processor` | `[annotation-processors]` |
  | `--bom` | `[boms]` |

- **Target manifest**: with `--package <mod>` the selected module's `jux.toml`
  (`select_module`, accepting module id or unique package name); otherwise the module
  containing the current directory (`current_module`). A workspace root without a
  package requires `--package`.
- **Version resolution**
  - An explicit `:version` is used verbatim (validated non-empty, no whitespace).
  - If `:version` is omitted and `--offline` is set: exit `2` immediately with a message
    telling the user to pass an explicit version; no file or network access occurs.
  - If `:version` is omitted online: query `RepositoryClient::versions(&group:artifact)`
    against the workspace/module `[[repositories]]` list (plus Maven Central when the
    list is empty, matching the resolver). Filter out `-SNAPSHOT` versions and pre-release
    qualifiers (`alpha`, `beta`, `milestone`, `rc`, `cr`, `ea`, `preview`, `m`, and
    `a`/`b` + digits), order the remainder with `MavenVersion`, and pick the maximum.
    If no stable version exists, exit `2` and ask for an explicit version.
- **Writing**
  - Existing key: updates `version`, preserving the value's decor and any other fields
    in a structured dependency table (`classifier`, `exclusions`, etc.).
  - New key: inserts `"group:artifact" = "version"` into the selected table, creating
    the table if absent (preceded by a blank line, matching TOML table formatting).
  - Comment-preserving editing via `toml_edit::DocumentMut`.
  - The edited document is re-validated with `Manifest::from_toml` before the atomic
    same-directory replacement, under `FileLockGuard::acquire_project_config`.
  - Unless `--no-sync` is passed, refreshes `jux.lock` via `sync_lock` (honoring
    `--offline`). `--no-sync` leaves any existing lockfile untouched/stale.

### `jux remove <group:artifact> [--dev | --runtime | --provided | --processor | --bom] [--package <mod>] [--no-sync]`

- Coordinate must be exactly `group:artifact`.
- Scope and target-manifest selection match `jux add`.
- Removes only the matching key from the selected table via
  `toml_edit::DocumentMut`; all other keys, formatting, and comments are preserved.
  The table header is left in place if it becomes empty, so comments attached to the
  table (or its trailing decor) are never dropped.
- Missing key or missing table: exit `2` with a diagnostic; the manifest is not written.
- Re-validates and atomically replaces the manifest under the project config lock, then
  refreshes `jux.lock` unless `--no-sync` is passed.

### `jux pack [-p <package>] [--no-daemon] [--locked] [--offline]`

- Resolves the selected package (`select_module` with `-p`, otherwise
  `current_module`), requiring `[package].name`; `[package].version` defaults to `0.0.0`
  for filename purposes. Name and version must be safe single path components.
- Runs the normal build pipeline with test targets disabled
  (`build_cmd::execute` + `Target::Build { include_tests: false }`), which also performs
  lockfile verification/reuse according to `--locked`/`--offline`.
- Packages the module's `target/classes` output tree (compiled classes plus copied
  resources) into `target/<name>-<version>.jar`.
- If `[package].main` is configured, validates it with the same rule as `jux run` and
  emits `Main-Class`; otherwise the JAR has no `Main-Class`.
- Writes through a temporary file in `target/` and persists atomically over any previous
  JAR.
- **Deterministic thin-JAR layout**
  - All entries (including `META-INF/MANIFEST.MF`) are sorted lexicographically by
    UTF-8 entry name using `/` separators.
  - `META-INF/MANIFEST.MF` is generated (any existing manifest in `target/classes` is
    ignored, case-insensitively).
  - Every entry uses the fixed DOS timestamp `1980-01-01 00:00:00`
    (`zip::DateTime::default()`), `CompressionMethod::Stored`, Unix system, and
    `0644` permissions, so the same compiled outputs produce byte-identical JARs.
  - `MANIFEST.MF` uses CRLF line endings and ends with a blank line. Header lines are
    wrapped at 70 bytes of content per physical line (leading single-space continuation
    lines), keeping every physical line within the JAR specification's 72-byte limit
    including CRLF without splitting UTF-8 code points.
  - Only regular files and directories are packaged; symlinks cause an error instead of
    being followed.

## `toml_edit` preservation rules

1. Parse the existing file into `DocumentMut`; never regenerate the TOML from a
   struct/serializer.
2. Mutate only the selected dependency table and key.
3. When overwriting an existing value, clone its `Decor` onto the new value so inline
   comments and spacing survive.
4. Write with `file_io::replace_file_safely` only when the rendered document differs from
   the original, after strict manifest validation, while holding
   `FileLockGuard::acquire_project_config`.
5. Refuse to write manifests that fail strict validation (e.g. hand-written unknown keys
   or an out-of-range `toolchain.jux`).

## Open questions

- **Uber/fat JARs (`--uber`)**:
  - Shading relocations (rewriting constant pools and package references) are a large
    subsystem; out of scope for this spike.
  - `META-INF/services/*` provider files from dependencies must be concatenated
    deterministically (sorted providers, deduplicated) rather than overwritten;
    multi-release `META-INF/versions/*` entries and manifest merging (`Main-Class`,
    `Multi-Release`, `Automatic-Module-Name`) need explicit rules.
  - Signature files under `META-INF/*.SF`/`*.RSA` must be stripped or rejected when
    repackaging dependency classes.
- **Modular JARs / `Class-Path`**: thin JARs currently carry no dependency metadata.
  A runnable distribution could either generate a `Class-Path` manifest header
  (relative URLs, also subject to 72-byte wrapping) or produce a `--runnable-dir` layout
  with `lib/` and a launcher script, or build a modular JAR that preserves `module-info`
  and uses `--module-path` for dependencies.
- **Compression**: the prototype stores entries uncompressed for maximum reproducibility
  across zlib backends. Revisit deterministic deflate (or zstd) once packaging size
  matters, and pin the compressor level in the contract if used.
- **Version selection**: the prototype queries `versions()` and filters common
  pre-release qualifiers. A future revision should prefer Maven metadata's `<release>`
  or expose a `MavenVersion::is_prerelease()` API instead of a textual heuristic.
- **Workspace editing**: `jux add`/`remove` edit the selected module manifest only.
  Editing `[workspace.dependencies]` or adding `workspace = true` inheritance is a
  separate UX decision.
- **Clean integration**: `jux clean` currently removes managed directories
  (`classes`, `test-classes`, `jux`) but not produced JARs; decide whether packaged
  artifacts should be cleaned too.
