# `jux-project.json` v1 Specification

`jux-project.json` is jux's Build-to-IDE compilation view protocol, and v1 is frozen in jux 1.0. `jux check`, `jux explain`, `jux lsp`, and `jux metadata` all consume this model; third-party build systems (such as Bazel / Buck2) can also export the same format directly to connect jux's checks and language server to custom builds.

## Versioning and Export

- `schema_version = 1` is the frozen format; `jux metadata` in jux 1.0 outputs v1 by default.
- Readers remain compatible with `schema_version = 0` (the legacy experimental format) and run the corresponding validation per version.
- `jux metadata --format-version 0` outputs a **v0 projection** as a transition path for consumers that have not yet upgraded:
  - Field shapes match legacy v0: `test_compilation` retains only `generated_roots` and `ordered_classpath` (and is emitted only for native `build_system = "jux"` projects; Maven/Gradle and other non-native models omit `test_compilation` when projected); `language_level` strips `compiler_options`; `test_compilation.language_level` and the test view's `ordered_modulepath`, `ordered_upgrade_modulepath`, and `ordered_processor_path` are removed (the four `ordered_*` fields on the main module view are retained).
  - Projection does not mutate the in-memory model; `--format-version` rejects any value other than `0` or `1`.
  - Deprecation window: v0 remains readable and projectable throughout 1.x; v0 support is planned for removal in 2.0.
- Strict model validation runs before output; `--output <FILE>` writes atomically to the file, otherwise output goes to stdout.

## Top-Level Structure

```json
{
  "schema_version": 1,
  "workspace_root": "/abs/repo",
  "build_system": "jux",
  "completeness": { "status": "complete", "gaps": [] },
  "jdks": {
    "default": { "home": "/abs/jdk-25", "feature": 25 }
  },
  "modules": []
}
```

| Field | Type | Description |
| :--- | :--- | :--- |
| `schema_version` | integer | Fixed at `1` (readers accept `0`). Any other value reports `unsupported schema_version <n> (expected 0 or 1)`. |
| `workspace_root` | path string | Workspace root directory (exported as a canonical absolute path in v1). |
| `build_system` | string enum | `jux`, `maven`, `gradle`, `detached`. Indicates the origin of the model. |
| `completeness` | object | `{ "status": "complete" \| "partial", "gaps": [...] }`. |
| `jdks` | object map | Named JDK descriptors: `{ "home": path \| null, "feature": integer \| null }`. Derived paths such as `jimage` / `ct_sym` / `src_zip` are excluded. |
| `modules` | array | List of compilation modules; see below. |

### `completeness`

- `status`: `complete` or `partial`. Any known gap forces the status to `partial`.
- `gaps`: array of gap entries, each containing:

| Field | Type | Description |
| :--- | :--- | :--- |
| `kind` | string | `external_dependencies` (dependency paths must be exported by the build system), `unresolved_build_configuration` (build expressions or parent configuration could not be evaluated), `dynamic_sources` (generated or dynamically configured sources may be missing), `missing_jdk` (no usable JDK is available). |
| `module_id` | string \| null | Affected module ID, if known. |
| `source` | path string \| null | Build file or other source of the gap. |
| `detail` | string | Actionable explanation. |

**Honesty principle**: Whenever static discovery or an external export has known omissions, it must mark the model `partial` and list the reasons instead of emitting a seemingly authoritative incomplete model. `CompletenessStatus::Partial` disables global rename in `jux lsp`; `jux check` prints `note: partial project model: ...` to stderr; `jux explain` displays a `Partial project model:` list.

Two-pass exporter audit rule (frozen v1 behavior requirement for Maven/Gradle): before invoking the build tool, run static discovery and audit to reject unreadable or malformed build descriptors (for example, secondary build files containing invalid UTF-8); after a successful export, re-audit against the authoritative modules and source roots to distinguish resolved gaps from remaining gaps (including generated sources). The two passes are not interchangeable.

## Modules (`modules[]`)

```json
{
  "id": "app",
  "name": "app",
  "root": "/abs/repo/app",
  "jdk": "default",
  "language_level": {
    "release": 21,
    "source": null,
    "target": null,
    "compiler_options": ["--enable-preview"],
    "extra_add_modules": [],
    "boot_classpath": []
  },
  "source_roots": [
    { "path": "/abs/repo/app/src/main/java", "kind": "main" },
    { "path": "/abs/repo/app/src/test/java", "kind": "test" },
    { "path": "/abs/repo/app/target/jux/generated-sources/apt/main", "kind": "generated" }
  ],
  "output_dirs": {
    "main": "/abs/repo/app/target/classes",
    "test": "/abs/repo/app/target/test-classes"
  },
  "ordered_classpath": [],
  "ordered_modulepath": [],
  "ordered_upgrade_modulepath": [],
  "ordered_processor_path": [],
  "test_compilation": { "...": "..." }
}
```

| Field | Type | Description |
| :--- | :--- | :--- |
| `id` | string | Stable module identifier; **must not end with the reserved suffix `#test`**. |
| `name` | string | Display name. |
| `root` | path string | Module root directory (exported as an absolute path in v1). |
| `jdk` | string | Must be a key present in `jdks`. |
| `language_level` | object | Main compilation language level; see below. |
| `source_roots` | array | Source roots: `{ "path": path, "kind": "main" \| "test" \| "generated" }`. |
| `output_dirs` | object | `{ "main": path, "test": path }`. |
| `ordered_classpath` | array | Ordered classpath `SearchPathEntry` items. |
| `ordered_modulepath` | array | Ordered modulepath items. |
| `ordered_upgrade_modulepath` | array | Ordered upgrade-module-path items. |
| `ordered_processor_path` | array | Ordered annotation processor path items. |
| `test_compilation` | object \| omitted | Test compilation view; `null`/omitted means absent or supplied by a legacy model. |

v1 does not include `augmentations` (Lombok / nullness defaults are derived from paths) or `platform_api` / `spec_channel` (internal derived values in the semantic layer); do not add these fields to v1 JSON. v1 validation checks `ModuleOutput` across all ordered paths and `boot_classpath` in both the main view and the test view.

### `language_level`

| Field | Type | Description |
| :--- | :--- | :--- |
| `release` | integer \| null | `--release` target (Java feature number, ≥7; 8–25 on the stable channel, higher versions use the experimental channel). |
| `source` | integer \| null | `-source` level. |
| `target` | integer \| null | `-target` level. |
| `compiler_options` | string array | Unstructured `javac` options **in their original order** (such as `--patch-module`, `--add-reads`, `--add-exports`, `--enable-preview`, `-encoding`). Structured path flags (classpath/modulepath/processor path/upgrade module path) and `--add-modules` are not duplicated here. For native projects, this is assembled in order from `toolchain.preview` (`--enable-preview`) and `compile.args`. |
| `extra_add_modules` | string array | Additional platform system modules to resolve (such as `java.sql`). |
| `boot_classpath` | array | Ordered list of `SearchPathEntry` items for an explicit boot classpath. |

A `language_level` version below the minimum supported version (Java 7), or a `jdks[*].feature` lower than that level, fails validation.

### `source_roots` and Path Normalization

- v1 exporters **always emit canonical absolute paths** (canonicalizing the existing prefix while preserving trailing components that do not yet exist). Readers accept relative paths and resolve them against `workspace_root` before validation and comparison.
- The same path cannot have both `main` and `test` roles; doing so reports `ambiguous overlapping main and test source root`.
- Generated source roots (including test generated roots) must appear in `source_roots` with `kind = "generated"`; `test_compilation.generated_roots` is compared against the main module's `source_roots` by **canonicalized path**. Configured generated directories may be recorded as generated roots even if they do not exist yet.
- The main view must never see test source roots or test dependencies; the test view is represented via `test_compilation`.

### `SearchPathEntry`

Search path entries are tagged unions keyed by `kind`:

```json
{
  "kind": "external_jar",
  "jar": "/abs/cache/cas/sha256/ab/....jar",
  "logical_filename": "slf4j-api-2.0.16.jar",
  "sha256": "64 lowercase hex",
  "sources_jar": "/abs/cache/cas/sha256/cd/....jar",
  "scope": "compile",
  "coordinates": "org.slf4j:slf4j-api:2.0.16"
}
```

```json
{
  "kind": "module_output",
  "module_id": "com.example:common",
  "classes_dir": "/abs/repo/modules/common/target/classes",
  "scope": "compile"
}
```

| Variant | Field | Description |
| :--- | :--- | :--- |
| `external_jar` | `jar` (required) | Physical archive path. |
| | `logical_filename` (required) | Original filename (kept logical even when stored in CAS so automatic module names and tool-visible names are preserved). |
| | `sha256` (optional) | 64 lowercase hex SHA-256 characters (`Sha256Digest` serialized without a prefix). |
| | `sources_jar` (optional) | Sources archive path. |
| | `scope` (required) | Dependency scope. |
| | `coordinates` (optional) | Build-system coordinates string. |
| `module_output` | `module_id` (required) | Referenced workspace module ID; **may carry the `#test` suffix for test output** (see validation rules). The reserved value `standalone` denotes a classes directory without a workspace module owner (it is not a real module ID, and exporters must also record a completeness gap). |
| | `classes_dir` (required) | Compiled classes directory. |
| | `scope` (required) | Dependency scope. |

Allowed `scope` values: `compile` (default), `test`, `runtime`, `provided`, `system`.

The four search-path roles are strictly distinct: `ordered_upgrade_modulepath`, `boot_classpath`, `ordered_modulepath`, and `ordered_classpath` correspond to upgrade module path, platform/explicit boot classpath, modulepath, and classpath respectively. Within each role, entries form an ordered array where `external_jar` and `module_output` may be freely interleaved; array order is compiler order, and exporters must not sort or merge them.

#### `ModuleOutput` Validation

- Every `ModuleOutput.module_id` must reference an existing module in `modules` (or, with a `#test` suffix, that base module's test output). The only exception is the reserved value `standalone`, which represents a classes directory not owned by any workspace module (such as a manually added classpath directory or a loose `directory.jar`) and is not a real module ID. Exporters using `standalone` must also record a gap in `completeness.gaps`; standalone `--classpath` queries use it as well. `standalone` must match exactly—`standalone#test` is still rejected as an unknown module.
- If `module_id` ends with `#test`, `classes_dir` must equal the target module's `output_dirs.test`; otherwise it must equal the target module's `output_dirs.main`. v1 compares canonicalized paths during validation. `standalone` skips module lookup and `output_dirs` directory checks.
- Validation covers `ordered_classpath`, `ordered_modulepath`, `ordered_upgrade_modulepath`, `ordered_processor_path`, and `boot_classpath` on both the main module and the test view. Aside from `standalone`, any unknown module or directory mismatch fails validation of the entire model.
- Test `ordered_classpath` must not list the module's own `output_dirs.test` as a dependency; reference the module's own main output using the unsuffixed base module ID (`module_id` = this module's id, `classes_dir = output_dirs.main`).
- Workspace module IDs must not end with `#test`; the test view module ID is always `{module.id}#test`.

### Test Compilation View (`test_compilation`)

```json
{
  "generated_roots": ["/abs/repo/app/target/generated-test-sources/test-annotations"],
  "language_level": {
    "release": 21,
    "source": null,
    "target": null,
    "compiler_options": [
      "--add-modules", "java.sql",
      "--patch-module", "demo.main=/abs/repo/app/target/classes:/abs/repo/app/src/test/java",
      "--add-reads", "demo.main=ALL-UNNAMED",
      "-encoding", "UTF-8"
    ],
    "extra_add_modules": ["java.sql"],
    "boot_classpath": []
  },
  "ordered_classpath": [
    {
      "kind": "external_jar",
      "jar": "/abs/cache/cas/sha256/cd/cd....jar",
      "logical_filename": "junit-jupiter-api-5.11.3.jar",
      "scope": "test",
      "coordinates": "org.junit.jupiter:junit-jupiter-api:5.11.3"
    }
  ],
  "ordered_modulepath": [
    {
      "kind": "module_output",
      "module_id": "app",
      "classes_dir": "/abs/repo/app/target/classes",
      "scope": "compile"
    }
  ],
  "ordered_upgrade_modulepath": [],
  "ordered_processor_path": []
}
```

Fields:

| Field | Type | Description |
| :--- | :--- | :--- |
| `generated_roots` | array | Generated source roots for test compilation; every entry must appear in the module's `source_roots` with `kind = "generated"` (compared by canonicalized path). |
| `language_level` | object \| omitted | Test-specific language level. `null`/omitted inherits the module's `language_level`; when present (`Some`), supplies the effective test settings (`release` / `source` / `target` independent of the main module, `compiler_options` may contain `--patch-module`, `--add-reads`, `--add-exports`, `--enable-preview`, `-encoding`, etc., and `extra_add_modules` and `boot_classpath` are the test values). |
| `ordered_classpath` | array \| `null` | Test classpath; `None`/`null` means the test dependency graph is unavailable. |
| `ordered_modulepath` | array \| `null` | Test modulepath; `Some([])` is an authoritative empty path. |
| `ordered_upgrade_modulepath` | array \| `null` | Test upgrade modulepath; `Some([])` is an authoritative empty path. |
| `ordered_processor_path` | array \| `null` | Test annotation processor path; `None`/`null` inherits the main module's `ordered_processor_path`. |

#### `None` vs. `Some([])` Semantics (Frozen in v1)

`null` (legacy model or missing graph information) and an empty array (authoritative empty path) have distinct semantics; exporters must differentiate them explicitly:

| Field | `null` / missing | `[]` (authoritative empty) | Non-empty array |
| :--- | :--- | :--- | :--- |
| `ordered_classpath` | Test classpath unavailable: test view gets `classpath = []`, `complete = false`, `source_visibility = transitive`; `jux check` / LSP prompt the user to run sync. Non-native models must not silently treat this as complete. | Authoritative empty classpath (whether `complete` is true depends on overall model completeness). | Authoritative ordered test classpath; must exclude the module's own `output_dirs.test`, and map the module's own main output to a `module_output` using the base module ID. |
| `ordered_modulepath` | Legacy behavior: treated as an empty modulepath (test view clears modulepath). | Authoritative empty modulepath. | Authoritative ordered test modulepath (such as `target/classes` and dependency modules for modular Maven/Gradle tests). |
| `ordered_upgrade_modulepath` | Legacy behavior: treated as empty. | Authoritative empty upgrade modulepath. | Authoritative ordered upgrade modulepath. |
| `ordered_processor_path` | Inherits the main module's `ordered_processor_path`. | Authoritative empty processor path (annotation processors disabled for test compilation). | Authoritative ordered test processor path. |
| `language_level` | Inherits the module's language level. | N/A (field is an object or `null`). | Overrides the effective language level for the test view. |

Semantic conventions:

- Whenever `test_compilation` is present or the module contains any `kind = "test"` source root, a test view is always synthesized with ID `{module.id}#test`; the main view must never include test roots.
- The production `main` view uses `source_visibility = direct` only when `test_compilation.ordered_classpath` is non-`null`; unsynchronized external static models stay `transitive` and incomplete. When `ordered_classpath` is `null`, the test view always uses `source_visibility = transitive` and `complete = false`.
- The Maven exporter invokes `test-compile` (capturing `Classpath`, `Modulepath`, `Source roots`, and `Command line options` for both `compile` and `testCompile` in a single run), mapping test-scoped dependencies and modular `--patch-module` / `--add-reads` / `--add-modules` flags. If main compilation succeeds while test compilation fails, the main view is retained and the model is marked partial; if there are no test sources, an authoritative empty test view is emitted. The Gradle exporter reads `compileTestJava` and the `test` source set and maps project dependencies without executing any compilation tasks.

## Path Normalization and Platforms

- Exporters emit canonical absolute paths: existing prefixes are resolved to real paths while non-existent trailing components are preserved; Windows uses native platform path separators. Readers join relative paths against `workspace_root` before normalizing and validating them.
- This rule applies to `jdks[*].home`, `workspace_root`, `root`, `source_roots[*].path`, `output_dirs`, `jar`, `sources_jar`, `classes_dir`, and `test_compilation.generated_roots`.
- JDK descriptors need only `home` and `feature`; `feature` must be ≥ 7 (`ReleaseTarget::MIN_SUPPORTED`, with 8–25 on the stable channel). Paths such as `jimage`, `ct.sym`, and `src.zip` are derived by consumers from `home`.
- `source`/`target`/`release` use Java feature numbers (such as `21`), not `"1.8"` strings.

## Third-Party Exporter Guide (Bazel / Buck2, etc.)

Custom build systems can integrate with jux by writing a small rule that generates `jux-project.json`. Follow these guidelines:

1. **Placement or explicit flag**: Placing `jux-project.json` at the workspace root enables automatic discovery (it takes precedence over `jux.toml`, `pom.xml`, and Gradle build files). Alternatively, pass `--project <PATH>` explicitly to `check` / `explain` / `lsp` / `metadata` to avoid ambiguity.
2. **Complete top-level structure**: Include `schema_version: 1`, canonical absolute `workspace_root`, `build_system`, `completeness`, `jdks`, and non-empty `modules`. The only valid `build_system` values are `jux`, `maven`, `gradle`, and `detached`; use `detached` when there is no matching native build system—do not invent new enum values. `modules[*].jdk` must reference a key in `jdks`, and each `jdks` entry must provide at least `home` or `feature`.
3. **Describe every module completely**: Include `id`, `name`, `root`, `jdk`, `language_level`, `source_roots`, `output_dirs`, and all four `ordered_*` paths. `id` must be unique and must not end with `#test`.
4. **Emit canonical absolute paths everywhere**: This includes source roots, output directories, generated roots, JARs, classes directories, and source archives; do not make readers guess relative paths.
5. **Test view**: When test sources exist, provide `test_compilation`:
   - Add test source roots to `source_roots` with `kind = "test"`, and add test generated directories to `source_roots` with `kind = "generated"` as well as to `generated_roots`;
   - Distinguish `null` from `[]` explicitly: use `null` when a path cannot be determined (and set `completeness.status = "partial"` with a gap), and `[]` when it is authoritatively empty;
   - Override `release/source/target`, `compiler_options`, `extra_add_modules`, and `boot_classpath` on `test_compilation.language_level` as needed;
   - Exclude the module's own test output from `ordered_classpath`; use base module IDs when referencing this module's or another module's main output, and use `{id}#test` with `classes_dir = output_dirs.test` when referencing test output.
6. **Preserve order**: Emit `ordered_classpath`, `ordered_modulepath`, `ordered_upgrade_modulepath`, `ordered_processor_path`, and `boot_classpath` in actual compiler order; never mix roles. `external_jar` and `module_output` may be interleaved within the same role.
7. **`SearchPathEntry` details**:
   - `external_jar` requires `jar`, `logical_filename`, and `scope`; `sha256` uses 64 lowercase hex characters (no `sha256:` prefix); `sources_jar` and `coordinates` are optional;
   - `module_output` requires `module_id`, `classes_dir`, and `scope`; except for the reserved value `standalone`, `classes_dir` must match the target module's `output_dirs.main` or `output_dirs.test` (compared after normalization).
8. **Be honest about completeness**: Whenever there are dynamic sources, unmodeled dependencies, missing generated roots, or unevaluated configuration, set `completeness.status = "partial"` and report `kind`, `module_id`, `source`, and `detail` in `gaps`. Never emit `complete` with empty gaps to mask unknowns.
9. **Validation**: jux invokes `ProjectModel::validate()` when loading a model (`lsp --project`, `check --project`, `explain --project`, `metadata --project`). You can also validate and re-emit with `jux metadata --project jux-project.json --format-version 1`. Validation checks `schema_version`, reserved `#test` module suffixes, JDK references and minimum feature level, language-level minimums, generated-root consistency, and `ModuleOutput` module references and directory matches (except for reserved `standalone`).

## v0 Projection and Migration

- `jux metadata --format-version 0` emits a pure compatibility shape: it keeps `test_compilation`'s `generated_roots` and `ordered_classpath` only for native `jux` projects, and omits `test_compilation` when projecting non-native models such as Maven/Gradle (because v0 consumers check `build_system == "jux"` to decide whether to use the test view). `language_level.compiler_options` is excluded in v0.
- Readers accept `schema_version = 0` or `1`; v0 validation covers only legacy fields (for example, validating `ModuleOutput` only in test `ordered_classpath`). v1 validation extends to all ordered paths and `boot_classpath`.
- New code should consume v1 directly; the planned deprecation path is to keep accepting v0 during 1.x and remove v0 in 2.0.
