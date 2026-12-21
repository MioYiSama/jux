# `jux.toml` v1 Specification

`jux.toml` is the declarative manifest (Single Source of Truth) for native jux projects, covering both single projects and multi-module workspaces. The v1 specification is frozen in jux 1.0: parsing executes no arbitrary code, unknown keys are strictly rejected, and credentials never belong in the manifest. `jux.toml` only declares configuration; unless otherwise noted, all paths are relative to the root of the module that declares them, and explicitly specified list fields replace the default list in full rather than appending to it.

## Parsing and Strict Validation

- Only the following top-level keys are allowed:

  `package`, `workspace`, `toolchain`, `compile`, `sources`, `dependencies`, `provided-dependencies`, `runtime-dependencies`, `test-dependencies`, `boms`, `annotation-processors`, `test`, `tasks`, `repositories`, `fmt`, `lint`.

- Every structured table (`package`, `toolchain`, `compile`, `sources`, `test`, `tasks.*`, `repositories`, `workspace`, and all dependency tables) enforces a strict allowlist; unknown keys fail with `...: unknown manifest key`.
- `[fmt]` and `[lint]` must be tables at the top level. `[lint]` is parsed by `jux_lint` and strictly rejects unknown keys; `[fmt]` is parsed by `jux_fmt`, where unrecognized keys are currently ignored. The manifest layer treats both as tool-owned configuration and does not recursively validate their contents. Rejecting `[workspace.fmt]` appends `hint: use top-level [fmt] or .editorconfig` to the unknown-key error.
- Static discovery recognizes a directory as a native project or workspace when a `[package]` table is present, or when a `[workspace]` table contains a `members` key (`has_project_or_workspace_manifest`). A workspace root manifest may also declare `[package]` (making the root directory itself a module).
- All module IDs within a workspace (`group:name`, or `name` when `group` is omitted) must be unique.
- `repositories` rejects `username`, `password`, and `token` keys as well as `user:pass@host` userinfo in URLs; error messages never echo credentials.

## `[package]`

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `group` | string | none | Maven group; module ID is `group:name`, or `name` when omitted. |
| `name` | string | none | Module name; must be non-empty when loading a project or workspace member. |
| `version` | string | none | Package version metadata (used in `jux pack` filenames; defaults to `0.0.0`). |
| `description` | string | none | Human-readable description. |
| `license` | string | none | SPDX license expression. |
| `main` | string | none | Default main class; used by `jux run` and `jux pack`. |

## `[toolchain]` and `[workspace.toolchain]`

`toolchain` accepts either a string shorthand (such as `toolchain = "temurin-21"`) or a table:

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `java` (aliases: `jdk`, `version`) | string | none | JDK version/spec selector, such as `"21"`, `"temurin-21"`, or `"29-ea"`. At most one alias may be specified at a time. |
| `vendor` | string | none | Preferred distribution: `temurin`, `corretto`, `zulu`, `graalvm`, `openjdk`; `any` imposes no restriction. |
| `preview` | boolean | `false` | Requests the EA channel (appending `-ea` if not already present in the selector) and passes `--enable-preview` when compiling and running scripts. |
| `jux` | string | none | jux version constraint required by the project; validated during manifest **parsing**. |
| `workspace` | boolean | `false` | Workspace members only: when `true`, inherits `[workspace.toolchain]` from the root manifest; errors if the root does not declare a toolchain. |

`workspace = true` replaces the member's entire `[toolchain]` with the shared toolchain.

### `toolchain.jux` Version Constraints

`toolchain.jux` and `workspace.toolchain.jux` are checked against the running `jux` version during `Manifest::from_toml` / `load`. In v1 they act **strictly as a parse-time version gate** and do not automatically download or proxy to another jux version (transparent proxying is a post-1.0 feature).

Syntax:

- May contain multiple comma-separated clauses, all of which must match; each clause may start with `>=`, `<=`, `>`, `<`, `=`, `^`, or `~`, or omit the operator.
- Version numbers accept only 1–3 decimal components (such as `1.0` or `1.0.0`); wildcards (`x`), prerelease suffixes, and fourth components are rejected.
- An omitted operator and `^` use caret semantics: `1.0` means `>=1.0.0, <2.0.0`; `0.0.3` means `>=0.0.3, <0.0.4`; `1.2` means `>=1.2.0, <2.0.0`.
- `~`: with 1 component allows up to the next major (`~1` means `>=1.0.0, <2.0.0`), otherwise up to the next minor (`~1.0.0` means `>=1.0.0, <1.1.0`).
- `=`: 3 components match exactly; 2 components match the same major.minor (`=1.0` matches `1.0.x`); 1 component matches the same major.
- Unsatisfied constraints or invalid syntax produce a `toolchain.jux` / `workspace.toolchain.jux` diagnostic.

```toml
[toolchain]
java = "21"
vendor = "temurin"
preview = false
jux = ">=1.0, <2.0"

[workspace.toolchain]
jux = "^1.0"
java = "21"
```

## `[compile]`

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `release` | string | none | Passed to `javac` as `--release`. |
| `source` | string | none | Passed to `javac` as `-source`. |
| `target` | string | none | Passed to `javac` as `-target`. |
| `encoding` | string | `"UTF-8"` | Source encoding, passed as `-encoding`. |
| `parameters` | boolean | `false` | Appends `-parameters` when `true`. |
| `args` | string array | `[]` | Extra arguments **passed through in declaration order** to `javac`. |

- **`compile.args` semantics (frozen in v1)**: the manifest layer accepts an arbitrary string array and appends it verbatim to the compiler command line in declaration order; v1 does not guarantee manifest-layer allowlist auditing. The execution layer owns cache-key computation and security policy; changing `args` enters the compilation inputs. Unstructured flags inside `args` (such as `--add-modules`, `--patch-module`, etc.) are handled according to the tooling layer's rules.
- Do not set `release` together with `source`/`target`, or `javac` will fail due to mutually exclusive flags.

## `[sources]`

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `main` | string array | `["src/main/java"]` | Production Java source roots. |
| `resources` | string array | `["src/main/resources"]` | Production resource roots, copied to the main output directory. |
| `test` | string array | `["src/test/java"]` | Test Java source roots. |
| `test-resources` | string array | `["src/test/resources"]` | Test resource roots. |

Managed output directories are fixed at `target/classes` (main) and `target/test-classes` (test); APT generated source directories are fixed at `target/jux/generated-sources/apt/main` and `target/jux/generated-sources/apt/test`. They cannot be configured through `[sources]`.

All paths must be relative and use `/` separators (empty strings, absolute paths, `\`, and `:` are rejected), and must resolve inside the workspace root (or the module root for standalone projects). Workspace members may reference shared directories within the workspace root via `../`; paths escaping the root are rejected with an error.

## Dependency Tables

| Table | Purpose and Scope |
| :--- | :--- |
| `[dependencies]` | `compile` scope; included in main compile, main runtime, test compile, and test runtime paths. |
| `[provided-dependencies]` | `provided` scope; included in main compile and test compile paths, excluded from runtime paths. |
| `[runtime-dependencies]` | `runtime` scope; included only in main runtime and test runtime paths. |
| `[test-dependencies]` | `test` scope; included only in test compile and test runtime paths. |
| `[boms]` | Dependency management constraints imported from Maven BOMs. |
| `[annotation-processors]` | Annotation processors; resolved onto an isolated processor path and never mixed into the compile classpath. |
| `[workspace.dependencies]` | Shared workspace dependencies and version-constraint source. |
| `[workspace.boms]` | Shared workspace BOM declarations. |

### Entry Syntax and Fields

Keys are `"group:artifact"` coordinate strings; values may be either a version-string shorthand or a detail table:

```toml
[dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"io.netty:netty-transport-native-epoll" = { version = "4.1.115.Final", classifier = "linux-x86_64" }
"org.springframework.boot:spring-boot-starter-web" = { version = "3.4.0", exclusions = ["org.springframework.boot:spring-boot-starter-tomcat"] }
```

Detail tables in every dependency table (including `[workspace.dependencies]`, `[workspace.boms]`, `[boms]`, and `[annotation-processors]`) share the same allowlisted keys:

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `version` | string | none | Maven version or constraint; optional for `path` dependencies or dependencies managed by a BOM/workspace. |
| `classifier` | string | none | Maven artifact classifier, such as `tests` or `linux-x86_64`. |
| `ext` | string | none | Artifact extension/type; for local `path` module dependencies, `ext = "test-jar"` selects that module's test output (`<module>#test`). |
| `exclusions` | string array | `[]` | Exclusion patterns in `"group:artifact"` format. |
| `optional` | boolean | `false` | Whether the dependency is optional. |
| `workspace` | boolean | `false` | When `true`, inherits from the corresponding workspace table (dependency tables inherit from `[workspace.dependencies]`, `[boms]` from `[workspace.boms]`); missing entries fail with `<coord>: workspace dependency not found`. |
| `path` | string | none | Relative path to another member directory within the same workspace; the target must belong to the current workspace, and the module dependency graph must be acyclic. |
| `cache` | string | none | Annotation processor caching policy hint; currently only `"unsafe-allow"` is recognized (requires non-empty `extra-inputs`). |
| `extra-inputs` | string array | `[]` | Additional input files or directories declared for an annotation processor (relative to the module root or absolute), included in build cache keys and cleanup safety checks. |

### Workspace Inheritance Rules

- Toolchain inheritance is written `[toolchain] workspace = true` (or `toolchain = { workspace = true }`).
- Dependency inheritance is written `{ workspace = true }`, e.g., `"org.slf4j:slf4j-api" = { workspace = true }`.
- **`[workspace.dependencies]` is shared across all dependency sections**: `workspace = true` in `[dependencies]`, `[provided-dependencies]`, `[runtime-dependencies]`, `[test-dependencies]`, and `[annotation-processors]` all look up the matching coordinate in `[workspace.dependencies]`; `[boms]` looks up `[workspace.boms]`.
- Local declarations override inherited `version`, `classifier`, `ext`, `path`, and `cache`; `optional` is combined with logical OR; `exclusions` and `extra-inputs` are appended to the inherited lists; a shared `path` is rebased from workspace-root-relative to member-directory-relative; after inheritance, `workspace` is cleared to `false`.
- `path` module dependencies in the graph must point to workspace members; cycles fail at load time with `dependency cycle: a -> b -> a`.
- `[workspace.dependencies]` also serves as a version-management constraint source for non-`path` declarations.

### `[annotation-processors]` and Caching Policy

```toml
[annotation-processors]
"org.projectlombok:lombok" = "1.18.36"
"com.example:custom-processor" = {
  version = "1.0.0",
  cache = "unsafe-allow",
  extra-inputs = ["config/processor", "src/main/resources/META-INF/services"],
}
```

- Processors are resolved onto an isolated `-processorpath`; processor JARs are never mixed into the main or test compile classpath.
- When no processors are declared, compilation appends `-proc:none` and is cached as a pure compile.
- If every processor is either `org.projectlombok:lombok` or declares `cache = "unsafe-allow"` with non-empty `extra-inputs`, compilation is cached with declared inputs. Lombok automatically includes ancestor `lombok.config` files (stopping at `config.stopBubbling = true`) in the input digest.
- Any other unknown processor disables compilation caching and skips uploading results to shared caches by default; caching requires an explicit policy and all extra inputs.
- `cache` currently recognizes only `"unsafe-allow"`; other values do not enable caching.

## `[[repositories]]`

Array of tables declaring additional Maven repositories:

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `id` | string | required | Repository identifier used for credential lookup and deduplication. |
| `url` | string | required | Repository base URL. |
| `releases` | boolean | `true` | Whether release artifacts are enabled. |
| `snapshots` | boolean | `true` | Whether snapshot artifacts are enabled. |

```toml
[[repositories]]
id = "company"
url = "https://repo.example.com/maven"
releases = true
snapshots = false
```

- **Credentials are forbidden in `jux.toml`**: `username`, `password`, and `token` keys as well as URL userinfo are rejected (`credentials are not permitted`). Credentials are read from environment variables `JUX_REPO_<ID>_TOKEN` or `JUX_REPO_<ID>_USERNAME` + `JUX_REPO_<ID>_PASSWORD`, `$JUX_CONFIG_HOME/credentials.toml` (requires `0600` permissions on Unix), or read-only fallback `~/.m2/settings.xml`.
- Repository URLs may only use `https://`, `file://`, or `http://` targeting a loopback address (`127.0.0.1` / `::1`).
- During resolution, repositories are merged with root manifest repositories first and module repositories deduplicated by `id`. If no repositories are declared, Maven Central (`id = "central"`, `https://repo.maven.apache.org/maven2`) is added automatically; in `maven-compat` mode it is also added whenever `central` is not declared.

## `[workspace]`

`[workspace]` declares a root manifest; static discovery uses the presence of the `members` key to identify a native workspace (unless the root manifest also declares `[package]`).

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `members` | string array | `[]` (key must be present for workspace discovery) | Relative member-directory patterns supporting `*`, `?`, and `**`. Each pattern must match at least one directory; absolute paths, backslashes, colons, and `..` are rejected; resolved real paths must stay inside the workspace root. |
| `exclude` | string array | `[]` | Relative path patterns supporting `*`, `?`, and `**` that exclude matching directories from `members` expansion. |
| `resolver` | string | `"pubgrub"` | Dependency resolution strategy: `"pubgrub"` (constraint solver reading Gradle metadata) or `"maven-compat"` (POM-only, Maven nearest-definition mediation). |
| `toolchain` | string or table | none | Shared toolchain; same fields as `[toolchain]`. |
| `dependencies` | dependency table | `{}` | Shared dependencies (`[workspace.dependencies]`). |
| `boms` | dependency table | `{}` | Shared BOMs (`[workspace.boms]`). |
| `lint` | table | none | Workspace-level lint configuration (`[workspace.lint]`). |

- Every member directory must contain a `jux.toml` with a `[package]` table and a non-empty `name`.
- Members inherit toolchains, dependencies, and BOMs via `workspace = true`.
- **`[workspace.lint]` (supported in v1)**: v1 allowlists `lint` as a table under `[workspace]`. When discovering lint configuration, jux walks upward from the checked file's directory to find the **nearest `jux.toml` containing `[lint]` or `[workspace.lint]`** (manifests without either table are skipped); within the same manifest, top-level `[lint]` takes precedence over `[workspace.lint]`. A member manifest defining its own `[lint]` matches first and overrides an ancestor root's `[workspace.lint]`. The migration tool (`jux migrate --from checkstyle`) also reuses an existing `[workspace.lint]`.
- **`[workspace.fmt]` (post-1.0)**: v1 does **not** support `[workspace.fmt]`; `[fmt]` is allowed only at the top level. Workspace-wide formatting configuration is deferred to post-1.0, and `[workspace.fmt]` is rejected by strict validation. Members may declare top-level `[fmt]` individually.

```toml
[workspace]
members = ["modules/*"]
exclude = ["modules/legacy-sandbox"]
resolver = "maven-compat"

[workspace.toolchain]
java = "21"
vendor = "temurin"
jux = ">=1.0, <2.0"

[workspace.dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"com.example:common" = { path = "modules/common" }

[workspace.boms]
"org.junit:junit-bom" = "5.11.3"

[workspace.lint]
preset = "strict"
```

Example member manifest:

```toml
[package]
group = "com.example"
name = "app"

[toolchain]
workspace = true

[dependencies]
"org.slf4j:slf4j-api" = { workspace = true }
"com.example:common" = { workspace = true }

[boms]
"org.junit:junit-bom" = { workspace = true }

[tasks.test]
run = "jux test"
```

## `[test]`

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `pure` | boolean | `false` | Marks tests as pure; passing results may be reused only when `true` and `jux test --cache` is explicitly passed, while clearing the test JVM environment. |
| `env-allowlist` | string array | `[]` | Effective only when `pure = true`: allowlist of environment variable names forwarded to the pure test JVM (Windows additionally preserves `SystemRoot` and `WINDIR`). |
| `jvm-args` | string array | `[]` | Extra arguments passed to the test JVM and included in the test cache key. |

`jux test` runs tests for real by default; only pure test runs that do not fail, are not aborted, and execute at least one invocation are cached.

## `[tasks.<name>]`

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `depends` | string array | `[]` | Names of same-module tasks to execute first; cycles fail with an error. |
| `inputs` | string array | `[]` | Input file/directory/glob patterns relative to the module root (absolute paths and `..` are rejected); contents contribute to the task cache key. |
| `outputs` | string array | `[]` | Output file/directory/glob patterns; same restrictions as `inputs`. |
| `run` | string | none | Shell command to run (`sh -c` on Unix, `cmd /C` on Windows); if omitted, only dependencies are executed. |
| `cwd` | string | module root | Command working directory, relative to the module root. |
| `env` | string table | `{}` | Environment variables to add or override for the task process. |

- Execution is skipped only when both `inputs` and `outputs` are non-empty, all outputs exist, and the digest computed from `run`, `cwd`, `env`, input contents, and output contents matches `target/jux/state/task-<hash>.txt` (where `<hash>` is the BLAKE3 digest of the task name). `--no-cache` bypasses the cache.
- `inputs` / `outputs` path syntax is normalized (leading `./` and trailing `/` are treated as equivalent); empty patterns and `"."` fail with an error; symlinks are neither followed nor read.
- Unknown task names or missing dependencies fail with an error; tasks in a root workspace manifest can be invoked from the root; in multi-module workspaces, select a module with `--package <id>`.

```toml
[tasks.build]
run = "jux build"

[tasks.verify]
depends = ["build"]
inputs = ["src/**/*.java", "jux.toml"]
outputs = ["target/classes/**"]
run = "jux check"
cwd = "."
env = { CI = "1" }
```

## `[fmt]`

Supported only as a top-level table (`[workspace.fmt]` is deferred to post-1.0). The current parser reads the following keys and ignores any unlisted keys:

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `style` | string | `"google"` | Style preset: `"google"`, `"palantir"`, or `"standard"`. When set, resets defaults to that preset before applying other explicit keys. |
| `line-width` | positive integer | preset: `100` / `120` / `100` | Maximum line width (display columns); must be greater than 0. |
| `indent-width` | positive integer | preset: `2` / `4` / `4` | Width per indentation level; must be greater than 0. When `continuation-indent-width` is not explicitly set, it follows `indent-width * 2`. |
| `continuation-indent-width` | positive integer | preset: `4` / `8` / `8` | Continuation indentation width; must be greater than 0. When set explicitly, overrides the value derived from `indent-width`. |
| `indent-style` | string | `"spaces"` | Indentation character: `"spaces"` or `"tabs"`. |
| `line-ending` | string | `"auto"` | Line endings: `"lf"`, `"crlf"`, or `"auto"` (uses CRLF if the source file contains CRLF, otherwise LF). |
| `import-order` | string array | see preset | Import grouping and ordering; entries cannot be empty after trimming. `"*"` is the non-static fallback group, `"static"` is the static-import group, `"module"` is the JEP 511 module-import group, and all other entries are treated as package prefixes (trailing `.` stripped). |

Preset defaults:

| `style` | `line-width` | `indent-width` | `continuation-indent-width` | `indent-style` | `line-ending` | Default `import-order` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `google` | 100 | 2 | 4 | `spaces` | `auto` | `["static", "*", "module"]` |
| `palantir` | 120 | 4 | 8 | `spaces` | `auto` | `["*", "static", "module"]` |
| `standard` | 100 | 4 | 8 | `spaces` | `auto` | `["java", "javax", "jakarta", "*", "static", "module"]` |

`import-order` matching: `import static` belongs to `"static"` and `import module` belongs to `"module"`. Non-static imports match the longest package-prefix group (where the prefix equals the package name or is followed by `.`), falling back to `"*"`; if the configured order omits the target group, the import falls into the last group.

Configuration precedence (lowest to highest): preset defaults < `.editorconfig` < explicit `[fmt]` keys in the nearest `jux.toml` < CLI `--style` / `--line-width` / `--indent-width`. If the nearest `jux.toml` specifies `style`, jux initializes from that preset first, then applies `.editorconfig` files from farthest to nearest, and finally applies that `jux.toml`'s explicit `[fmt]` keys. Passing `--config <FILE>` reads only `[fmt]` from that file and skips `.editorconfig` and `jux.toml` discovery.

## `[lint]`

`[lint]` is a top-level table and rejects unknown keys. `[workspace.lint]` shares the same schema (supported in v1).

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `preset` | string | `"recommended"` | Base preset: `"minimal"`, `"recommended"`, or `"strict"` (lowercase). |
| `select` | string array | `[]` | Category names or rule IDs enabled in addition to the preset; unknown selectors fail with an error. |
| `ignore` | string array | `[]` | Category names or rule IDs disabled after `select`; unknown selectors fail with an error. |
| `rules` | table (rule ID → setting) | `{}` | Explicit per-rule overrides (highest precedence); keys must be full rule IDs (not category names), and unknown rules fail with an error. |

- **Category names** (valid selectors for `select` / `ignore`): `correctness`, `suspicious`, `style`, `complexity`, `restriction`, `nullness`, `valhalla`. **There is no `performance` category**; writing `performance` is rejected as an unknown selector.
- Rule settings accept two equivalent forms: a severity string (`"allow"`, `"info"`, `"warn"`, `"error"`), or a table `{ level = "warn", max = 20 }` where `level` is required and `max` is optional and must be greater than 0 (`max = 0` fails with `invalid threshold for lint rule: <id>`).
- Effective precedence: preset enabled → `select` enabled → `ignore` disabled → explicit `rules` level (may set `"allow"` to disable, or enable rules outside the preset).
- Presets accumulate as `minimal < recommended < strict`. `max` is currently consumed by complexity rules with defaults: `complexity/cyclomatic-complexity` 15, `complexity/too-many-parameters` 7, `complexity/deep-nesting` 4, `complexity/method-too-long` 100 (lines). Both `restriction/*` rules (`restriction/avoid-star-import`, `restriction/no-system-print`) are disabled in all presets and must be turned on explicitly via `select` or `rules`.
- `strict` also enables two diagnostic-only Tier 2 rules, `style/unused-local` and `style/unused-method` (default level `warn`, no auto-fixes). `jux lint` does not run semantic rules; `jux check` and `jux lsp` do. `style/unused-local` reports unused ordinary local declarations (excluding fields, resources, parameters, pattern variables, and anonymous placeholders; write-only assignment is not a read, whereas compound operations, receiver calls, lambda captures, and method references are reads, and member names do not count). `style/unused-method` checks private methods file-wide (including nested classes) and package-private methods only in a complete project view for the same package (including tests, unselected files, and overlays; not detached `--classpath` or per-file local analysis), skipping constructors, bodyless/public/protected/implicitly public interface/`main`/annotation/serialization/override/synthetic methods and uncertain possible overrides; reflection cannot be fully determined.
- Inspect the full list of 56 rules (syntax and semantic Tier 1/Tier 2 rules) with `jux lint --list-rules`. Config lookup honors `--config` first; otherwise it walks upward from the target file to the nearest `jux.toml` containing `[lint]` or `[workspace.lint]`. CLI flags `--preset` / `--select` / `--ignore` override the corresponding configuration fields.

```toml
[lint]
preset = "recommended"
select = ["nullness", "restriction/avoid-star-import"]
ignore = ["suspicious/lowercase-long-suffix"]

[lint.rules]
"nullness/nullable-dereference" = "error"
"nullness/nullable-assignment" = "error"
"style/unused-import" = "warn"
"complexity/cyclomatic-complexity" = { level = "warn", max = 20 }
```

## Full Example

```toml
[package]
group = "com.example"
name = "demo"
version = "0.1.0"
description = "Example project"
license = "Apache-2.0"
main = "com.example.App"

[toolchain]
java = "21"
vendor = "temurin"
preview = false
jux = ">=1.0, <2.0"

[compile]
release = "21"
encoding = "UTF-8"
parameters = true
args = ["-Xlint:all"]

[sources]
main = ["src/main/java"]
resources = ["src/main/resources"]
test = ["src/test/java"]
test-resources = ["src/test/resources"]

[[repositories]]
id = "central"
url = "https://repo.maven.apache.org/maven2"
releases = true
snapshots = false

[dependencies]
"com.google.guava:guava" = "33.3.0-jre"
"org.slf4j:slf4j-api" = { version = "2.0.16", optional = false }

[provided-dependencies]
"jakarta.annotation:jakarta.annotation-api" = "2.1.1"

[runtime-dependencies]
"ch.qos.logback:logback-classic" = "1.5.12"

[test-dependencies]
"org.junit.jupiter:junit-jupiter" = "5.11.3"

[boms]
"org.junit:junit-bom" = "5.11.3"

[annotation-processors]
"org.projectlombok:lombok" = "1.18.36"
"com.example:custom-processor" = { version = "1.0.0", cache = "unsafe-allow", extra-inputs = ["config/processor"] }

[test]
pure = true
env-allowlist = ["HOME", "PATH"]
jvm-args = ["-Xmx512m"]

[tasks.build]
run = "jux build"

[tasks.verify]
depends = ["build"]
inputs = ["src/**/*.java", "jux.toml"]
outputs = ["target/classes/**"]
run = "jux check"
cwd = "."
env = { CI = "1" }

[fmt]
style = "google"
line-width = 100
indent-width = 2
continuation-indent-width = 4
indent-style = "spaces"
line-ending = "auto"
import-order = ["static", "*", "module"]

[lint]
preset = "recommended"
select = ["nullness"]
ignore = ["suspicious/lowercase-long-suffix"]

[lint.rules]
"nullness/nullable-dereference" = "error"
"complexity/cyclomatic-complexity" = { level = "warn", max = 20 }
```

## Frozen v1 Boundaries

- **Included in v1**: all keys documented above, including `[workspace.lint]`, the full dependency field set (`workspace`, `path`, `cache`, `extra-inputs`, etc.), `releases` / `snapshots` on `[[repositories]]`, `[test]`, and `[tasks]`.
- **Explicitly excluded from v1**: `[workspace.fmt]` (post-1.0), the `performance` lint category, manifest-layer allowlisting for `compile.args`, and automatic proxying/downloading of matching binaries for `toolchain.jux` (post-1.0).
- Any future breaking semantic change must be introduced under a new protocol version rather than adding undocumented fields to v1.
