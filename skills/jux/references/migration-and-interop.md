# Migration, Interop, and Editor Setup

## Migrating from Maven (`jux migrate --from maven`)

```sh
jux migrate --from maven --dry-run      # Preview without modifying files
jux migrate --from maven                # Generate or merge jux.toml files
jux migrate --from maven path/to/pom.xml
```

- `--editorconfig` and `--output` are **not** valid with `--from maven`.
- Preserves existing `jux.toml` keys and comments (only fills missing settings).
- Single-module and Reactor projects both receive `[workspace]` with `resolver = "maven-compat"` (POM-only, ignores Gradle `.module` metadata, uses nearest-definition-wins mediation). Non-root `packaging = pom` aggregators are skipped.
- Converts local Reactor deps to `path = "..."` when versions match; `compile`/`provided` Lombok is also added to `[annotation-processors]`.
- Scope mapping: `compile` → `[dependencies]`, `provided` → `[provided-dependencies]`, `runtime` → `[runtime-dependencies]`, `test` → `[test-dependencies]`. Unsupported scopes (e.g. `system`) abort.
- Keeps `release` and omits `source`/`target` when both are present.
- `<dependencyManagement>` BOM imports map to `[boms]` / `[workspace.boms]`; other managed deps map to `[workspace.dependencies]`.
- Plain resource dirs map to `[sources].resources` / `test-resources`; filtered/remapped resources are reported as `not migrated`.
- Never migrates credentials; repository URLs containing credentials abort.

**Not migrated automatically (reported to stderr):**
- Maven plugins other than `maven-compiler-plugin` (including Shade, Spring Boot repackage, Assembly, protobuf/OpenAPI/ANTLR, deploy; `maven-toolchains-plugin` numeric JDK is read into `[toolchain]`, though the plugin itself is flagged).
- `<executions>` or unrecognized `maven-compiler-plugin` config.
- Resource filtering, `<targetPath>`, or custom includes/excludes.
- Conditional dependency profiles (expanded for current host only — review other targets).
- `maven-toolchains-plugin` version ranges/expressions.
- Packaging beyond deterministic thin JARs (`jux pack`).

**Post-migration checklist:**
```sh
jux migrate --from maven --dry-run
jux migrate --from maven
# Inspect stderr `not migrated:` items and git diff
jux lock
jux tree --scope runtime
jux build --locked
jux test --locked --format json
```
Compare `jux tree` per scope against Maven, verify JUnit test discovery/counts, and run `jux check --fmt`.

---

## Migrating from Checkstyle & EditorConfig (`jux migrate --from checkstyle`)

```sh
jux migrate --from checkstyle --dry-run
jux migrate --from checkstyle config/checkstyle.xml \
  --editorconfig .editorconfig \
  --output jux.toml
```

- Defaults: `checkstyle.xml`, sibling `.editorconfig`, output `jux.toml`.
- Losslessly merges into existing `jux.toml` (existing settings win). Writes lint rules to `[lint.rules]`, or existing `[workspace.lint]` if `[lint]` is absent.
- Severity mapping: `error` → `error`, `warning` → `warn`, `info` → `info`, `ignore` → `allow` (formatting-only modules with `ignore` are omitted).
- Strips trailing `Check` suffix and matches Checkstyle aliases; threshold attributes (`max`) map on complexity rules.
- Reports to stderr (does *not* fail exit code 0):
  - `handled by jux fmt: <module>` (layout rules like `LineLength`, `WhitespaceAround`, `LeftCurly`, `RightCurly`, `NewlineAtEndOfFile`, etc.)
  - `not migrated: <module>` (unrecognized rules, extra unrepresentable attributes, or semantic rules without aliases).
- `UnusedImports` maps to `style/unused-import`. Run `jux check` to include semantic rules.
- EditorConfig mapping (precedence: existing `jux.toml` > Checkstyle > `.editorconfig`): `indent_style`, `indent_size`/`tab_width`, `max_line_length`, `end_of_line`.
- If CI still expects Checkstyle XML or SARIF, emit them with `jux lint --format checkstyle` / `--format sarif`.

---

## Gradle Interop (No `jux migrate --from gradle` in v1)

Keep building with Gradle and layer `jux` for formatting, linting, checking, `explain`, and LSP.

- **Validated baseline:** Gradle 9.9.4 (Gradle 8 is not in the validation baseline; verify in CI if used).
- **Default (static discovery):** does *not* execute Gradle; marks dynamic/plugin-driven details as `partial` with honest `gaps`.
- **Authoritative export (`--sync`, trusted projects only):**
  ```sh
  jux metadata --sync --output jux-project.json
  jux check --project jux-project.json --fmt
  jux explain com.example.Foo --sync
  jux metadata --sync --format-version 1 | jq '.completeness'
  ```
- Export runs `gradlew --no-daemon --console=plain -q --init-script <temp>/init.gradle juxExportProjectModel -PjuxExportOut=<temp>/model.json` — read-only inside `gradle.projectsEvaluated` (does not compile classes or run tests).
- Never run `--sync` or LSP `--auto-sync` / `jux.syncProject` on untrusted repos, because Gradle scripts execute arbitrary code.
- Remember: `jux sync` (subcommand) is *only* for native `jux.toml` lockfiles and never runs Gradle.

---

## `jux-project.json` v1 Overview

Exported by `jux metadata` (default `--format-version 1`; `--format-version 0` emits deprecated v0 projection, planned for removal in 2.0). Custom build systems (Bazel, Buck2) can emit this JSON to plug into `jux check`, `jux explain`, and `jux lsp`.

Top-level fields: `schema_version` (`1`), `workspace_root` (canonical absolute path), `build_system` (`jux`|`maven`|`gradle`|`detached`), `completeness` (`{ status: "complete"|"partial", gaps: [...] }`), `jdks`, `modules`.

Gap `kind` values: `external_dependencies`, `unresolved_build_configuration`, `dynamic_sources`, `missing_jdk`.

Module IDs must not end with the reserved suffix `#test`. Each module has `id`, `name`, `root`, `jdk`, `language_level`, `source_roots` (`main`|`test`|`generated`), `output_dirs`, `ordered_classpath`, `ordered_modulepath`, `ordered_upgrade_modulepath`, `ordered_processor_path`, and optional `test_compilation`.

---

## LSP & Editor Setup (`jux lsp`)

`jux lsp` shares the exact same semantic and `CodeFix` engine as `jux check`.

- Default transport: `--stdio`. TCP (`--listen` / `--connect`) is unauthenticated — trusted local debugging only.
- Auto-detects `jux.toml`, Maven, Gradle, or an existing `jux-project.json`. Static discovery by default; `--auto-sync` or `jux.syncProject` executes build tools on trusted projects.
- Staged readiness: syntax diagnostics & outline immediately → types/completions/hover/go-to-def on demand → find references after background index → global rename only when model is `complete` *and* reverse index is ready.

### Safe Rename Boundaries
Global cross-file rename requires:
1. `completeness.status == "complete"` (`partial` blocks rename to avoid missing generated/unindexed code).
2. Ready global reverse index for the current snapshot.
3. Matching LSP document versions for open files.
4. Change confirmation and/or SHA-256 snapshot verification for unopened files.

Note: Digest verification and the editor write are not atomic (a TOCTOU race still exists if an external process edits the file during confirmation).

### Editor Adapters

- **VS Code** (`editors/vscode/`): build with `npm install && npm run compile`. Requires `jux` installed separately and a **trusted workspace**. Looks up `jux.server.path`, then `.jux/bin`, `PATH`, `~/.jux/bin`. Commands: **jux: Sync Project**, **jux: Restart Server**, **jux: Show Output**. Verifies unopened-file SHA-256 digests before applying renames.
- **Zed** (`editors/zed/`): install dev extension from `editors/zed/`. Uninstall or disable `zed-extensions/java` (set `"languages": { "Java": { "language_servers": ["jux"] } }`). Binary via `PATH` or `lsp.jux.binary.path`. Note: Zed's extension API cannot intercept rename writes for digest checks, so the server refuses unopened-file edits unless the client advertises change annotation support.
- **Neovim 0.11+** (`editors/neovim/`): add to `runtimepath` and call `vim.lsp.enable("jux")` (or `require("jux").setup({})`). Commands: `:JuxSync`, `:JuxInfo`, `:JuxVerifyDigests {json}`. Performs both local and server-side SHA-256 verification before applying renames.
- **Other LSP editors:** command `jux lsp --stdio`, root = workspace directory. Support change annotations and `workspace/executeCommand` (`jux.syncProject`, `jux.verifyUnopenedDigests`) for full rename support.
