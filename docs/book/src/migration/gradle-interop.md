# Gradle Interop

jux can consume a Gradle project's Java compilation view **without replacing the Gradle build**: formatting, linting, semantic checking, `jux explain`, and `jux lsp` all work directly on Gradle repositories. When you need authoritative dependency ordering and module paths, use `jux metadata --sync`, `jux check --sync`, `jux explain --sync` (or the language server's `jux.syncProject` / `--auto-sync`) to run Gradle and export the compilation model. Note: the `jux sync` subcommand is only for native `jux.toml` projects (populating the cache from `jux.lock`) and does not invoke Gradle for Gradle projects.

## Static Discovery vs. Explicit Sync

By default (without `--sync`), jux performs pure static discovery on Gradle projects: it reads `build.gradle(.kts)`, `settings.gradle(.kts)`, and related files to infer modules, source roots, and partial dependency information. Static discovery **does not execute Gradle**, so:

- External dependencies, dynamic source sets, or plugin-contributed source roots may be incomplete;
- The model is marked `partial`, with gaps recorded in `gaps` (for example, `Gradle source-root expression could not be verified`);
- `jux explain` / `jux lsp` display these gaps, and `jux check` prints `note: partial project model: ...`.

When you need an authoritative model, sync explicitly:

```sh
jux metadata --sync --output jux-project.json
jux explain com.example.Foo --sync
jux check --sync
jux lsp --auto-sync
```

**Trust boundary**: Syncing launches Gradle and executes the project's build configuration scripts (`build.gradle(.kts)`, etc., which are arbitrary code). Only run `jux check --sync`, `jux explain --sync`, `jux metadata --sync`, or the language server's `jux.syncProject` / `--auto-sync` on trusted projects. Default static discovery and `jux fmt` / `jux lint` do not execute these scripts; the native lockfile sync command `jux sync` also never executes scripts for Gradle projects.

## Read-Only Export Mechanism

The export flow for `jux check --sync` / `jux metadata --sync` / `jux explain --sync` on Gradle projects:

1. Prefers `gradlew` in the project root (`gradlew.bat` on Windows), falling back to `gradle` on `PATH`;
2. Runs the `juxExportProjectModel` task using jux's built-in temporary init script:

   ```text
   gradle --no-daemon --console=plain -q \
     --init-script <temp>/init.gradle \
     juxExportProjectModel -PjuxExportOut=<temp>/model.json
   ```

3. Inside `gradle.projectsEvaluated`, the init script **only reads the configured project model** and does not trigger any compilation or test tasks (no class files are produced under `build/classes/...`);
4. jux reads the exported JSON, populates `ProjectModel` with each module's classpath, module path, processor path, language level, source roots, and output directories, and then re-runs static completeness auditing (for example, gaps from dynamic `srcDir` expressions, code-generation plugins, and generated directories).

Exported information:

- Module identity: Gradle project path, name, and root directory;
- Sources and outputs: main/test source directories and main/test output directories;
- Compiler flags: `--release`, `sourceCompatibility`/`targetCompatibility`, `compilerArgs`, `--add-modules`, etc. from `compileJava` (and `compileTestJava` in v1); v1 preserves unstructured compiler options such as `--patch-module`, `--add-reads`, `--add-exports`, `--enable-preview`, and `-encoding` in `compiler_options`;
- Ordered search paths: compiler-ordered `classpath.files`, `options.annotationProcessorPath`, module path, and upgrade module path;
- Project dependency mapping: maps dependent projects to the corresponding workspace module's `ModuleOutput` via `ProjectComponentIdentifier.projectPath`, including plain `java` plugin projects whose dependency files have not yet been built into JARs;
- Generated source output directory: `options.generatedSourceOutputDirectory` (recorded as a generated source root even if the directory does not yet exist);
- Toolchain: the `javaCompiler` home directory is registered as a JDK in the model and used to select `JAVA_HOME`.

Under the v1 protocol, the exporter also populates the `test_compilation` test view: test source roots, test language level (including automatic `--patch-module` / `--add-reads` for modular tests), test classpath and processor path, and test generated source roots. The production main view and test view are isolated; the production view never sees test sources or test-scoped dependencies. For field-level details, see the [`jux-project.json` v1 Specification](../reference/jux-project-json-v1.md).

## Version Baseline

- **Gradle 9.9.4** is the validated baseline for the full gate (pinned in repository CI). Prefer pinning your version with the project's Gradle Wrapper or installing 9.9.4 locally.
- The exporter probes newer `compileJava` / `compileTestJava` properties safely (`try/catch`); missing properties or read failures are recorded in `gaps` rather than silently producing a wrong model.
- Gradle 8 is not included in the current validation baseline. If your project must use Gradle 8, verify the exported model in CI first and watch for additional gaps.
- Export requires a local Java runtime to launch Gradle; jux sets `JAVA_HOME` based on the selected toolchain.

## Partial Models

Gradle build scripts are Turing-complete, so arbitrary configurations cannot be guaranteed to export reliably. jux's principle is to **honestly report gaps** rather than output a model that looks complete while actually being incomplete:

- `completeness.status` becomes `"partial"`, and each gap is recorded in `gaps` (`module_id`, `source`, `detail`, `kind`);
- Common gap types: dynamic `srcDir` expressions that cannot be statically evaluated, plugin features that may generate source roots (such as `protobuf`, `openapiGenerator`, `antlr`), property access errors caught by the export script, multiple Java output directories that cannot be represented as a single `output_dirs`, and unknown or unrepresented compiler arguments;
- Static discovery auditing and post-export static auditing are separate: unreadable or malformed build descriptions are rejected first, and then the authoritative modules and source roots are re-audited after export; the two audits are not interchangeable;
- Both TTY and JSON outputs of `jux explain` show gaps; `jux lsp` displays model gaps in the status bar;
- **`ModelCompleteness::Partial` blocks global rename**: even when all known files are indexed, if the model is incomplete, `rename` is refused to avoid missing generated sources or other code outside the model.

Inspect completeness and gaps:

```sh
jux metadata --sync --format-version 1 | jq '.completeness'
```

## Gradle Migration (`jux migrate --from gradle`) Deferred Post-1.0

jux 1.0 **does not provide** `jux migrate --from gradle`; `jux migrate --from` currently accepts `checkstyle` and `maven`.

Reasons for deferring and plans:

- The Gradle DSL is Turing-complete, so static parsing (regex, lightweight Groovy/Kotlin parsing, version catalogs, etc.) cannot reliably recover post-plugin dependencies, variants, BOMs, and source sets, making incorrect migrations likely;
- The planned approach reuses the existing `--sync` authoritative export path: extending `gradle_init.gradle` to emit dependency configurations, repositories, and plugin metadata, with the Rust side generating and merging `jux.toml` using `toml_edit`. Because this executes Gradle's configuration phase, it must require the same explicit trust confirmation as `--sync`;
- Stabilizing v1 of `jux-project.json` (especially the `test_compilation` test view) is a prerequisite before implementing Gradle migration.

Recommended workflow until post-1.0 ships:

- Keep building with Gradle; use `jux fmt`, `jux lint`, `jux check`, `jux explain`, and `jux lsp` to improve editing and checking workflows;
- When you need reproducible native builds, migrate Maven projects with `jux migrate --from maven` or write native manifests manually following the [`jux.toml` v1 Specification](../reference/jux-toml-v1.md);
- Custom build systems (Bazel, Buck2, etc.) can export `jux-project.json` to plug directly into jux's checking and language server features — see the [`jux-project.json` v1 Specification](../reference/jux-project-json-v1.md).

## Limitations and Notes

- `--sync` model export reads only the compilation view and does not run Gradle build, packaging, test, or code-generation tasks; `jux pack` only produces thin JARs and does not replace Gradle's packaging/publishing workflows.
- During export, Gradle runs with `--no-daemon` and executes only the read-only export task; no files are written under `build/classes`.
- `jux check --sync` runs the export first and then checks sources; if the build script fails, the command exits with code `2` and reports the Gradle error as a tool error.
- Generated source roots are recorded in `source_roots` (`kind = "generated"`) even if the directory does not yet exist at export time; they must be generated by Gradle or an external tool before building.
- For Gradle projects, consider adding the following to your local or CI workflow:

```sh
jux metadata --sync --output jux-project.json
jux check --project jux-project.json --fmt
jux fmt --check src/main/java src/test/java
```

Further reading:

- Architecture and protocol: [`jux-project.json` v1 Specification](../reference/jux-project-json-v1.md)
- Editor integration: [LSP and Editors](../guides/lsp-and-editors.md)
- Migrating from Maven: [Migrating from Maven](from-maven.md)
