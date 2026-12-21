# `jux.toml` v1 Reference

`jux.toml` is the declarative manifest for single projects and multi-module workspaces. Parsing executes no code, enforces strict allowlists (unknown keys fail), and forbids credentials. Relative paths use `/` separators and must stay inside the module or workspace root. Explicit list fields *replace* defaults rather than appending.

## Allowed Top-Level Keys (16)

`package`, `workspace`, `toolchain`, `compile`, `sources`, `dependencies`, `provided-dependencies`, `runtime-dependencies`, `test-dependencies`, `boms`, `annotation-processors`, `test`, `tasks`, `repositories`, `fmt`, `lint`.

Static discovery treats a directory as a native project/workspace if `[package]` is present or `[workspace]` contains `members`. All workspace module IDs (`group:name`, or `name` if `group` omitted) must be unique.

## `[package]`

| Key | Type | Default | Notes |
| :--- | :--- | :--- | :--- |
| `group` | string | none | Maven group ID. |
| `name` | string | none | Required (non-empty) when loading a project/member. |
| `version` | string | none | Used in `jux pack` filename (`0.0.0` if unset). |
| `description` | string | none | Human-readable description. |
| `license` | string | none | SPDX license expression. |
| `main` | string | none | Default main class for `jux run` and `jux pack`. |

## `[toolchain]` / `[workspace.toolchain]`

Accepts a string shorthand (`toolchain = "temurin-21"`) or a table:

| Key | Type | Default | Notes |
| :--- | :--- | :--- | :--- |
| `java` (aliases: `jdk`, `version`) | string | none | JDK selector (e.g. `"21"`, `"temurin-21"`, `"29-ea"`). Specify at most one alias. |
| `vendor` | string | none | `temurin`, `corretto`, `zulu`, `graalvm`, `openjdk`, or `any`. |
| `preview` | bool | `false` | Appends `-ea` if absent and adds `--enable-preview` on compile/script run. |
| `jux` | string | none | Parse-time version gate (does *not* auto-download another `jux` binary in v1). |
| `workspace` | bool | `false` | Members only: inherits entire `[workspace.toolchain]` (errors if root omits it). |

`toolchain.jux` syntax: comma-separated clauses with `>=`, `<=`, `>`, `<`, `=`, `^`, `~`, or bare (caret). 1–3 decimal components only (no `x` wildcards or prereleases). Examples: `"^1.0"`, `">=1.0, <2.0"`, `"~1.0.0"`.

## `[compile]`

| Key | Type | Default | Notes |
| :--- | :--- | :--- | :--- |
| `release` | string | none | Passed as `--release`. Do *not* combine with `source`/`target`. |
| `source` / `target` | string | none | Passed as `-source` / `-target`. |
| `encoding` | string | `"UTF-8"` | Passed as `-encoding`. |
| `parameters` | bool | `false` | Appends `-parameters`. |
| `args` | string[] | `[]` | Extra `javac` args passed verbatim in declaration order (enters cache key). |

## `[sources]`

| Key | Type | Default |
| :--- | :--- | :--- |
| `main` | string[] | `["src/main/java"]` |
| `resources` | string[] | `["src/main/resources"]` |
| `test` | string[] | `["src/test/java"]` |
| `test-resources` | string[] | `["src/test/resources"]` |

Output directories are fixed and not configurable: `target/classes`, `target/test-classes`, `target/jux/generated-sources/apt/main`, and `target/jux/generated-sources/apt/test`. Workspace members may reference shared files within the workspace root via `../`; escaping the root is an error.

## Dependency Tables & Fields

| Table | Scope |
| :--- | :--- |
| `[dependencies]` | main compile, main runtime, test compile, test runtime |
| `[provided-dependencies]` | main compile, test compile (excluded from runtime) |
| `[runtime-dependencies]` | main runtime, test runtime |
| `[test-dependencies]` | test compile, test runtime |
| `[boms]` | Maven BOM imports |
| `[annotation-processors]` | Isolated `-processorpath` (never mixed into compile classpath) |
| `[workspace.dependencies]` | Shared workspace dependencies & version constraints |
| `[workspace.boms]` | Shared workspace BOMs |

Keys are `"group:artifact"`. Values are either a version string or a table with these allowlisted keys:

| Key | Type | Default | Notes |
| :--- | :--- | :--- | :--- |
| `version` | string | none | Optional for `path` deps or BOM/workspace-managed deps. |
| `classifier` | string | none | e.g. `"tests"`, `"linux-x86_64"`. |
| `ext` | string | none | Artifact extension; for `path` deps, `"test-jar"` selects `<module>#test`. |
| `exclusions` | string[] | `[]` | `"group:artifact"` strings. |
| `optional` | bool | `false` | Combined with OR on workspace inheritance. |
| `workspace` | bool | `false` | Inherits from `[workspace.dependencies]` (or `[workspace.boms]` for `[boms]`). |
| `path` | string | none | Relative path to another workspace member (must be acyclic). |
| `cache` | string | none | Annotation processor cache hint: only `"unsafe-allow"` is recognized (requires non-empty `extra-inputs`). |
| `extra-inputs` | string[] | `[]` | Extra files/dirs for processor cache keys and clean safety checks. |

### Annotation Processor Caching Policy
- **No processors**: appends `-proc:none`; cached as pure compilation.
- **Lombok only** (`org.projectlombok:lombok`): cached with ancestor `lombok.config` files (stopping at `config.stopBubbling = true`).
- **Custom processors**: *not* cached (and not uploaded to shared caches) unless `cache = "unsafe-allow"` with non-empty `extra-inputs`.

### Workspace Inheritance
- `{ workspace = true }` in `[dependencies]`, `[provided-dependencies]`, `[runtime-dependencies]`, `[test-dependencies]`, and `[annotation-processors]` all read from `[workspace.dependencies]`; `[boms]` reads from `[workspace.boms]`.
- Local fields override `version`, `classifier`, `ext`, `path`, and `cache`; `optional` ORs; `exclusions` and `extra-inputs` append; shared `path` is rebased relative to the member directory.

## `[[repositories]]`

| Key | Type | Default | Notes |
| :--- | :--- | :--- | :--- |
| `id` | string | required | Used for deduplication and credential lookup. |
| `url` | string | required | Only `https://`, `file://`, or loopback `http://` (`127.0.0.1` / `::1`). |
| `releases` | bool | `true` | Enable release artifacts. |
| `snapshots` | bool | `true` | Enable snapshot artifacts. |

Never put `username`, `password`, `token`, or `user:pass@` in `url`. Maven Central (`id = "central"`) is added automatically when no repositories are declared (and in `maven-compat` mode whenever `central` is omitted).

## `[workspace]`

| Key | Type | Default | Notes |
| :--- | :--- | :--- | :--- |
| `members` | string[] | `[]` | Globs (`*`, `?`, `**`); each must match ≥1 dir; no `..`, absolute paths, `\`, or `:`. |
| `exclude` | string[] | `[]` | Globs excluded from `members`. |
| `resolver` | string | `"pubgrub"` | `"pubgrub"` (reads Gradle `.module` metadata) or `"maven-compat"` (POM-only, nearest-definition-wins). |
| `toolchain` | string/table | none | Shared `[workspace.toolchain]`. |
| `dependencies` | table | `{}` | Shared `[workspace.dependencies]`. |
| `boms` | table | `{}` | Shared `[workspace.boms]`. |
| `lint` | table | none | Shared `[workspace.lint]` (supported in v1). |

**Note:** `[workspace.fmt]` is *not* supported in v1 and fails strict validation — put `[fmt]` at the top level of each manifest instead.

## `[test]`

| Key | Type | Default | Notes |
| :--- | :--- | :--- | :--- |
| `pure` | bool | `false` | Clears test JVM env and allows caching *only* with `jux test --cache`. |
| `env-allowlist` | string[] | `[]` | Env vars forwarded when `pure = true` (Windows always keeps `SystemRoot`, `WINDIR`). |
| `jvm-args` | string[] | `[]` | Extra test JVM args (part of cache key). |

## `[tasks.<name>]`

| Key | Type | Default | Notes |
| :--- | :--- | :--- | :--- |
| `depends` | string[] | `[]` | Prerequisite tasks in the same module (cycles error). |
| `inputs` | string[] | `[]` | Relative files/dirs/globs (no `..`, absolute paths, or `"."`). |
| `outputs` | string[] | `[]` | Same path rules as `inputs`; symlinks are not followed. |
| `run` | string | none | Shell command (`sh -c` / `cmd /C`). If omitted, runs only `depends`. |
| `cwd` | string | module root | Relative working directory. |
| `env` | table | `{}` | Extra/override environment variables. |

## `[fmt]` (top-level only)

Use only the keys below. The formatter rejects unknown keys such as `line_width`; use `line-width`.

| Key | Type | Default |
| :--- | :--- | :--- |
| `style` | string | `"google"` (`"google"` \| `"palantir"` \| `"standard"`) |
| `line-width` | int > 0 | preset (`100` / `120` / `100`) |
| `indent-width` | int > 0 | preset (`2` / `4` / `4`); updates continuation to `2×` unless explicitly set |
| `continuation-indent-width` | int > 0 | preset (`4` / `8` / `8`) |
| `indent-style` | string | `"spaces"` (`"spaces"` \| `"tabs"`) |
| `line-ending` | string | `"auto"` (`"lf"` \| `"crlf"` \| `"auto"`) |
| `import-order` | string[] | preset; entries: `"static"`, `"module"`, `"*"`, or package prefix |

## `[lint]` and `[workspace.lint]`

Strictly rejects unknown keys.

| Key | Type | Default | Notes |
| :--- | :--- | :--- | :--- |
| `preset` | string | `"recommended"` | `"minimal"`, `"recommended"`, or `"strict"`. |
| `select` | string[] | `[]` | Category names or rule IDs enabled on top of preset. |
| `ignore` | string[] | `[]` | Category names or rule IDs disabled after `select`. |
| `rules` | table | `{}` | Full rule ID → `"allow"\|"info"\|"warn"\|"error"` or `{ level = "...", max = N }` (`max > 0`). |

Valid categories (7): `correctness`, `suspicious`, `style`, `complexity`, `restriction`, `nullness`, `valhalla`. There is **no** `performance` category.

Precedence: `preset` → `select` → `ignore` → `rules` (highest).

## Minimal Workspace Example

Root `jux.toml`:
```toml
[workspace]
members = ["modules/*"]
exclude = ["modules/sandbox"]
resolver = "pubgrub"

[workspace.toolchain]
java = "21"
vendor = "temurin"
jux = "^1.0"

[workspace.dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"com.example:common" = { path = "modules/common" }

[workspace.boms]
"org.junit:junit-bom" = "5.11.3"

[workspace.lint]
preset = "recommended"
select = ["nullness"]
```

Member `modules/app/jux.toml`:
```toml
[package]
group = "com.example"
name = "app"
version = "0.1.0"
main = "com.example.App"

[toolchain]
workspace = true

[dependencies]
"org.slf4j:slf4j-api" = { workspace = true }
"com.example:common" = { workspace = true }

[boms]
"org.junit:junit-bom" = { workspace = true }
```

## Frozen v1 Boundaries

- **Included**: `[workspace.lint]`, full dependency table fields (`workspace`, `path`, `cache`, `extra-inputs`), `[[repositories]]` `releases`/`snapshots`, `[test]`, `[tasks]`.
- **Excluded (post-1.0 / rejected)**: `[workspace.fmt]`, `performance` lint category, manifest-level `compile.args` allowlist, automatic `jux` version downloading/proxying for `toolchain.jux`.
