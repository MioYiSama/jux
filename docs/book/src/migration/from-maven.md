# Migrating from Maven

`jux migrate --from maven` converts a Maven project (single-module or Reactor) into native jux manifests: it generates or merges `jux.toml` at the project root and in each module, preserves existing configuration and comments, and reports Maven plugins and resource settings that cannot be converted automatically.

## Migration Command

```sh
jux migrate --from maven --dry-run
jux migrate --from maven
```

- By default, it reads `pom.xml` in the current directory; you can also pass an explicit path: `jux migrate --from maven path/to/pom.xml`.
- `--dry-run`: prints all proposed manifests to stdout (separated by `# <path>` for multiple files) without modifying any files; items that cannot be migrated are still listed on stderr.
- Without `--dry-run`: writes manifests under the project lock protocol. Before writing, it verifies the file was not modified during migration and publishes using safe replace/create semantics; existing keys and comments in an existing `jux.toml` are preserved (migration only fills in missing settings and never overwrites user-defined ones).
- `--editorconfig` and `--output` apply only to Checkstyle migration; passing them with `--from maven` returns an error.
- Unresolvable POMs/properties, duplicate Reactor coordinates, unsupported scopes (such as `system`), and repository URLs containing credentials fail and abort; unconvertible plugins, resource filtering, and conditional profiles are printed to stderr as `not migrated: ...`.

## What Gets Converted

### Project Structure and Workspace

- Follows local relative `<parent>` paths to resolve the effective POM; the root manifest always receives `[workspace]` and `resolver = "maven-compat"`, skipping non-root `packaging = pom` aggregator modules. `members` is written only for Reactor projects (or a non-empty member list): a single-module project omits the key instead of writing `members = []`, while existing user keys are never removed. Reactor members are written in Maven module order, and re-running migration on its own output is stable.
- Single-module projects write `[package]` and `[compile]` in the root manifest; Reactor roots declaring shared toolchains, BOMs, or dependency management write `[workspace.toolchain]`, `[workspace.boms]`, and `[workspace.dependencies]`.
- Each buildable module gets `[package]`: `group`, `name` (`artifactId`), `version`, `description`, and `license` (the first name from `<licenses>`).
- Dependencies on local modules within the Reactor are converted to relative `path = "..."` dependencies when versions match.

### Toolchain and Compiler Options

- When `maven-toolchains-plugin` is declared with a concrete numeric JDK version (not a range or complex match expression), it is migrated to `java` and `vendor` under `[toolchain]`.
- `[compile]` reads `maven.compiler.release`, `maven.compiler.source`, `maven.compiler.target`, and `project.build.sourceEncoding`, as well as `release`, `source`, `target`, `encoding`, `parameters`, and `compilerArgs` (written verbatim to `args` in declaration order) from `maven-compiler-plugin` configuration.
- `<annotationProcessorPaths>` from `maven-compiler-plugin` maps to `[annotation-processors]`.
- Consistent with `javac` semantics: when both `release` and `source`/`target` are present, migration keeps `release` and omits `source`/`target` following Maven Compiler Plugin rules (existing user settings in `[compile]` take precedence).

### Dependencies, BOMs, and Repositories

- Maven scope mapping:

| Maven scope | jux manifest table |
| :--- | :--- |
| `compile` (default) | `[dependencies]` |
| `provided` | `[provided-dependencies]` |
| `runtime` | `[runtime-dependencies]` |
| `test` | `[test-dependencies]` |

  Other scopes (such as `system`) fail and abort. Duplicate coordinates within the same scope in the same module also fail.

- `org.projectlombok:lombok` in `compile`/`provided` scope is also automatically added to `[annotation-processors]`.
- `classifier`, `type` (mapped to `ext` when not `jar`), `optional`, and `exclusions` (`group:artifact` strings) are preserved; versions come from the dependency declaration or `<dependencyManagement>`.
- BOM `import` entries in `<dependencyManagement>` (`type = pom`, `scope = import`) map to `[boms]` / `[workspace.boms]`; other managed dependencies are written to `[workspace.dependencies]` at the Reactor root as shared constraints.
- `<repositories>` from each module and parent POMs are emitted as `[[repositories]]` (`id`, `url`, `releases`, `snapshots`); URLs containing credentials fail and abort. Credentials are never migrated from POMs; at runtime, jux reads credentials from `JUX_REPO_<ID>_*` environment variables, `$JUX_CONFIG_HOME/credentials.toml`, or read-only fallback `~/.m2/settings.xml`.

### Source and Resource Directories

- `<sourceDirectory>` / `<testSourceDirectory>` (including parent POMs and property interpolation) map to `[sources].main` / `test`.
- Plain resource directories without filtering or path remapping (`plain_copy`) are written to `[sources].resources` / `test-resources`; **resource directories with `<filtering>`, `<targetPath>`, or custom includes/excludes are not migrated** and are reported as `not migrated: configured resources directory ...` for manual handling.

## What Cannot Be Migrated Automatically

Migration reports the following items to stderr for manual review:

- **Maven plugins other than `maven-compiler-plugin`**: each plugin is reported as `not migrated: group:artifact (pom path)`, including `maven-toolchains-plugin` (its concrete numeric JDK version is still read into `[toolchain]`, though the plugin itself is not migrated), packaging/repackaging (such as Spring Boot repackage, Shade, Assembly), code generation (protobuf, OpenAPI, ANTLR, etc.), resource processing, and deployment plugins; `<executions>` or unrecognized configuration on `maven-compiler-plugin` are also reported. jux replaces only compilation and JUnit test execution; it does not run Maven lifecycle plugins.
- **Resource directories with filtering rules or path remapping**: decide manually whether to handle them in jux or keep generating them externally.
- **Conditional dependency profiles**: dependency selection affected by profile activation is reported as `module <coord>: profile <id> in <owner>: host-specific dependency selection; review selections on other targets`. Migration only expands the effective POM for the current host; dependency selection on other target platforms or activation conditions must be reviewed manually (jux lockfiles still record resolution results across all six platforms).
- **`maven-toolchains-plugin` expressions/ranges**: non-numeric version requirements are not written to `[toolchain]`; set a concrete `java` version or selector manually.
- **Release artifact format**: `jux pack` produces deterministic thin JARs and does not execute Maven war/uber-jar/shading packaging workflows.

## Using the `maven-compat` Resolver

By default, migration writes the following to the root manifest (single-module projects omit `members`; Reactor projects also add `members` in Maven module order):

```toml
[workspace]
resolver = "maven-compat"
```

The `maven-compat` resolution mode is designed to match Maven's dependency mediation rules:

- Reads only POMs and **ignores Gradle `.module` metadata**;
- Expands the dependency graph using Maven's scope and exclusion rules;
- Resolves version conflicts with breadth-first nearest-definition-first mediation and declaration order.

The resolver supports effective POM `<parent>`, BOM `import`, property interpolation, `<relocation>`, `<exclusions>`, and OS/architecture profiles, selecting dependencies for the current host. If you prefer constraint-solving semantics, you can switch `resolver` to `"pubgrub"` after review; for projects migrated from Maven, start with `maven-compat` for behavioral parity.

You can select the same rules when running Maven apps with `jux x`:

```sh
jux x --resolver maven-compat group:artifact:version
```

## Post-Migration Verification Workflow

```sh
jux migrate --from maven --dry-run
jux migrate --from maven
# Review the not migrated list on stderr and git diff
jux lock
jux tree --scope runtime
jux build --locked
jux test --locked --format json
```

Verify in the following order:

1. **Dependency graph**: compare `jux tree --scope compile|runtime|test-compile|test-runtime|processor` against Maven's dependency tree; cross-platform dependency selection is recorded in `jux.lock` as a six-platform matrix — see the [`jux.lock` v1 Specification](../reference/jux-lock-v1.md).
2. **Build and resources**: verify resource directories, generated sources, and compiler options. For code-generation plugins, continue generating files with external tools into directories configured in `[sources]` or `[sources].main`, or place generated sources in the source root first.
3. **Tests**: `jux test` uses an embedded JUnit Platform launcher instead of Surefire/Failsafe and executes tests for real by default; passing results are only reused when `[test].pure = true` and `--cache` is passed explicitly. Verify that discovered tests and invocation counts (including parameterized and dynamic tests) match your original Maven build, and review cases that rely on test-plugin-specific features.
4. **Native project checks**: `jux check --fmt` runs directly on the migrated project; if issues remain, you can also keep the Maven build temporarily and adopt `jux fmt`, `jux lint`, and `jux check` incrementally.

## Related Links

- Native builds and tests: [Building and Testing](../guides/build-and-test.md)
- Manifest and lockfile specs: [`jux.toml` v1 Specification](../reference/jux-toml-v1.md), [`jux.lock` v1 Specification](../reference/jux-lock-v1.md)
- Inspecting externally exported views: [Gradle Interop](gradle-interop.md) and [`jux-project.json` v1 Specification](../reference/jux-project-json-v1.md)
