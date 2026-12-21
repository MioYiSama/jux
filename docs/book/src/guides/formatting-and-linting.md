# Formatting and Linting

jux provides three progressively richer layers of code quality tooling, all built into the same binary:

| Command | Input | Needs Project Model / JDK | Purpose |
| :--- | :--- | :--- | :--- |
| `jux fmt` | Java source files | No | Pure syntax formatting that preserves comments, error regions, and text block runtime string values |
| `jux lint` | Java source files | No | Tier 1 syntax and single-file rules with suppressions and safe auto-fixes |
| `jux check` | Project or files | Yes (static model or `jux-project.json`) | Type, nullness, and resource checking over the project classpath, plus Tier 2 semantic lints and optional format checking/fixing |

## Formatting: `jux fmt`

### Basic Usage

```sh
jux fmt                    # Format Java files under the current directory
jux fmt src/main/java      # Format specific files or directories
jux fmt --check src        # Check formatting only; exit 1 if changes are needed without writing
jux fmt --diff src         # Print unified diff; exit 1 if changes are needed without writing
jux fmt --stdin-filename src/Foo.java < src/Foo.java
```

Default directory traversal respects `.gitignore` and `.juxignore`. Formatting is a zero-JVM, project-model-free syntactic pass, so it can run directly in any Maven/Gradle repository or even in directories without build configuration.

Common flags:

| Flag | Description |
| :--- | :--- |
| `--check` | Check formatting only; exit with code 1 if any file would change. |
| `--diff` | Print a unified diff only; exit with code 1 if any file differs. |
| `--stdin-filename <PATH>` | Read source from stdin and resolve config/filename using `<PATH>`. Writes formatted output to stdout in write mode; still exits with code 1 when paired with `--check` / `--diff` and changes are needed. |
| `--style <google\|palantir\|standard>` | Temporarily override the style preset. |
| `--line-width <N>` | Temporarily override the maximum line width. |
| `--indent-width <N>` | Temporarily override the block indent width. |
| `--config <PATH>` | Read formatting configuration from the specified `jux.toml`. |
| `--threads <N>` | Number of parallel worker threads; `0` means auto. |

Exit codes: `0` when done (or no changes needed under `--check` / `--diff`); `1` when formatting changes are required; `2` for configuration, I/O, or other tooling errors.

Human-readable TTY output and unified diff headers normalize displayed paths against the command's current working directory: files below it are shown relative to it (implicit traversal, an explicit `./src/Foo.java`, and an absolute path under the cwd all render as `src/Foo.java`), a leading `./` is removed, paths outside the cwd keep their prefix or `..`, and Windows path components are rendered with `/`. Diff headers therefore read `a/src/...` and `b/src/...`, never `a/./...`. For an external absolute path such as `/tmp/Ec.java`, the patch headers use `a/tmp/Ec.java` and `b/tmp/Ec.java`. This is presentation only: file identity, read/write paths, stdin virtual filenames, and machine-readable formats are unchanged.

### Style Presets and Configuration

Presets do not guarantee byte-for-byte compatibility with other formatters. Wrapped calls normally keep `);` with the last argument unless a line comment or another hard break intervenes. A chain of additions shares one continuation indent.

Built-in presets:

| Style | `line-width` | `indent-width` | `continuation-indent-width` | `indent-style` | `line-ending` | Default `import-order` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `google` (default) | 100 | 2 | 4 | `spaces` | `auto` | `["static", "*", "module"]` |
| `palantir` | 120 | 4 | 8 | `spaces` | `auto` | `["*", "static", "module"]` |
| `standard` | 100 | 4 | 8 | `spaces` | `auto` | `["java", "javax", "jakarta", "*", "static", "module"]` |

`[fmt]` is only supported as a top-level table (`[workspace.fmt]` is not in v1 and is deferred to post-1.0). Supported keys:

```toml
[fmt]
style = "google"
line-width = 100
indent-width = 2
continuation-indent-width = 4
indent-style = "spaces"       # "spaces" | "tabs"
line-ending = "auto"          # "lf" | "crlf" | "auto"
import-order = ["static", "*", "module"]
```

- When `style` is specified, settings reset to that preset before other explicit keys are applied.
- `line-width`, `indent-width`, and `continuation-indent-width` must be greater than 0. If `indent-width` is set without `continuation-indent-width`, continuation indentation is updated to `indent-width * 2`.
- `indent-style` is `spaces` or `tabs`; `line-ending` is `lf`, `crlf`, or `auto` (CRLF if the source file contains CRLF, otherwise LF).
- In `import-order`, `static` matches static imports, `module` matches JEP 511 module imports, `*` is the catch-all group for non-static imports, and all other entries are package prefixes (trailing `.` is ignored). Matching picks the longest package-prefix group; if no matching group exists, the import falls into the last group. `jux fmt` only groups and sorts imports syntactically and **never removes unused imports by default** — proving an import is unused requires semantic analysis and is handled by `jux check --fix`.

Configuration precedence (lowest to highest):

1. Default preset (`google`); if the nearest `jux.toml` specifies `style`, reset to that preset first.
2. `.editorconfig` (applied from farthest ancestor to nearest directory, stopping upward discovery at `root = true`).
3. Explicit keys under `[fmt]` in the nearest `jux.toml` (overriding `.editorconfig`).
4. Explicit CLI flags such as `--style`, `--line-width`, and `--indent-width`.

When `--config <PATH>` is passed, `[fmt]` is read only from that file (skipping `.editorconfig` and `jux.toml` discovery); CLI flags still override its keys.

For Java files, `.editorconfig` supports section headers `*`, `*.java`, `**.java`, and `*.{...}` lists containing `java`, recognizing `indent_style` (`space` / `tab`), `indent_size` / `tab_width`, `max_line_length`, and `end_of_line` (`lf` / `crlf`).

### Fidelity and Protected Regions

- The formatter operates on a full-fidelity syntax tree that preserves trivia, so comments are never dropped; comment positions reflow with adjacent syntax.
- Bytes between `// @formatter:off` and `// @formatter:on` are preserved verbatim; an unclosed `@formatter:off` protects through the end of the file.
- Syntax-error regions (parser `ERROR` nodes) are preserved verbatim without rewriting.
- Text block re-indentation preserves the exact runtime string value (strictly honoring the closing delimiter's incidental-whitespace stripping baseline, trailing `\s`, and `\` line-continuation semantics).
- Syntax errors, I/O errors, or invalid configuration return exit code 2.

## Single-File Linting: `jux lint`

### Basic Usage

```sh
jux lint src
jux lint --format json A.java
jux lint --fix src
jux lint --fix --unsafe-fixes src
jux lint --list-rules
```

By default, `jux lint` inspects Java files under the current directory without starting a JVM or invoking a build tool. Common flags:

| Flag | Description |
| :--- | :--- |
| `--fix` | Apply safe (`Safe`) fixes, then report remaining diagnostics. |
| `--unsafe-fixes` | Used with `--fix` to also apply fixes that may change program behavior. |
| `--format <tty\|json\|sarif\|checkstyle>` | Output format; `checkstyle` emits Checkstyle XML and `sarif` emits SARIF 2.1.0. |
| `--preset <minimal\|recommended\|strict>` | Override the active preset. |
| `--select <LIST>` | Comma-separated rule IDs or category names to enable; replaces the config file's `select` list when provided. |
| `--ignore <LIST>` | Comma-separated rule IDs or category names to disable (takes precedence over `select` and removes matching explicit rule overrides); replaces the config file's `ignore` list when provided. |
| `--deny-warnings` | Also return exit code 1 when warnings are present. |
| `--config <PATH>` | Use the specified TOML configuration file instead of discovering `jux.toml`. |
| `--stdin-filename <PATH>` | Lint stdin as if it were `<PATH>`; with `--fix`, write fixed source to stdout and diagnostics to stderr. |
| `--color <auto\|always\|never>` | TTY coloring policy. |
| `--threads <N>` | Number of parallel worker threads; `0` means auto. |
| `--list-rules` | Print all rule IDs and summaries and exit. |

Exit codes: `0` when there are no error-level diagnostics (unless `--deny-warnings`); `1` when error-level diagnostics exist, or warnings exist under `--deny-warnings`; `2` for configuration, argument, or tooling errors.

### Rules, Presets, and Configuration

Rules are organized into 7 categories (**there is no `performance` category**):

`correctness`, `suspicious`, `style`, `complexity`, `restriction`, `nullness`, `valhalla`.

Presets enable rules cumulatively as `minimal < recommended < strict`:

- `minimal`: deterministic correctness rules whose minimum preset is `minimal` (such as self-assignment, `return` in `finally`, literal division by zero).
- `recommended` (default): adds high-signal rules on top of `minimal`, including syntax style, `suspicious/*`, and high-value semantic rules (`nullness/*`, `correctness/unclosed-resource`, `style/unused-import`, and others).
- `strict`: adds naming conventions, complexity limits (cyclomatic complexity, parameter count, nesting depth, method length), and two semantic unused-code rules, `style/unused-local` and `style/unused-method` (both default to `warn` and are diagnostic-only).
- Two `restriction/*` rules (`restriction/avoid-star-import`, `restriction/no-system-print`) are not enabled by any preset and must be opted into via `select` or `rules`.

The two strict unused-code rules are semantic (Tier 2) rules: `jux lint` is syntax/single-file only and does not run them; `jux check` and `jux lsp` share the same implementations. `--list-rules` includes them in the full catalog.

`--format sarif` emits SARIF 2.1.0. `jux lint` includes only Tier 1 syntax/single-file rules in its SARIF rule list and results; `jux check` includes both Tier 1 and Tier 2 rules. Rule metadata in `runs[0].tool.driver.rules` follows the global registration order, result `ruleId` values reference those descriptors, and the rule catalog is still emitted when there are no results. `--list-rules` is unchanged.

`[lint]` configuration (also supported as `[workspace.lint]` in a workspace root manifest):

```toml
[lint]
preset = "recommended"
select = ["nullness", "restriction/avoid-star-import"]
ignore = ["suspicious/lowercase-long-suffix"]

[lint.rules]
"nullness/nullable-dereference" = "error"
"style/unused-import" = "warn"
"complexity/cyclomatic-complexity" = { level = "warn", max = 20 }
```

- `preset` accepts `minimal`, `recommended`, or `strict`.
- `select` / `ignore` accept category names or full rule IDs; unknown selectors fail with exit code 2.
- Keys in `rules` must be full rule IDs with level `allow`, `info`, `warn`, `error`, or a table with `level` and `max`; `max` must be greater than 0 and is currently consumed by complexity rules.
- Precedence order: preset enables → `select` enables → `ignore` disables → `rules` explicit overrides (highest priority; can disable a rule with `allow` or enable one not included in the preset).
- Config discovery: without `--config`, jux walks upward from the checked file's directory to the **nearest `jux.toml` containing `[lint]` or `[workspace.lint]`** (manifests without either table are skipped and discovery continues upward). Within the same file, top-level `[lint]` takes precedence over `[workspace.lint]`. A member manifest defining `[lint]` is matched first and overrides a root manifest's `[workspace.lint]`. See the [`jux.toml` v1 Specification](../reference/jux-toml-v1.md).
- CLI `--preset`, `--select`, and `--ignore` override the corresponding fields in the config file; `--select` / `--ignore` replace the config file's lists rather than merging with them.

### Suppressing Diagnostics

Diagnostics can be suppressed with comments or annotations using the same mechanism for both syntax rules and semantic rules (`jux check`):

```java
// jux-ignore
int x = 1; // suppress all rules on this line

// jux-ignore: suspicious/lowercase-long-suffix
long n = 12l;

// jux-ignore: suspicious/lowercase-long-suffix, style/unused-import -- reason
// standalone comment line applies to the next line of code

// jux-ignore-start: style
// region start
// jux-ignore-end
```

- Directives are written in line comments (`//`; a `///` prefix is stripped during parsing). `jux-ignore` may be followed by `: <name list>`, comma-separated, with an optional `--` explanation. Omitting names suppresses all rules (equivalent to `all`).
- If code precedes `jux-ignore` on the same line, it applies to that line; otherwise, it applies to the next line containing code.
- `jux-ignore-start` through `jux-ignore-end` suppresses the entire region using the same name-matching rules; an unclosed region continues to the end of the file.
- Names may match: rule codes (such as `suspicious/lowercase-long-suffix`), `jux:`-prefixed codes, `all`, `javac` lint aliases, and Checkstyle aliases (or `checkstyle:`-prefixed aliases).
- `@SuppressWarnings` / `@java.lang.SuppressWarnings` annotations are also supported and apply to the annotated declaration or variable (class, interface, enum, record, annotation type, method, constructor, field, local variable, parameter, record component, etc.). Matching uses the same rules as above: rule codes, `jux:`-prefixed codes, `javac` aliases, or `all`.

### Auto-Fixes

Diagnostics carrying a `CodeFix` mark its applicability as `Safe`, `Unsafe`, or `DisplayOnly`. `--fix` applies non-overlapping safe fixes for up to 10 iterations (rejecting any edit that introduces new syntax or semantic errors) and then reports remaining diagnostics on the updated source; `--unsafe-fixes` additionally applies fixes that may change behavior. Remaining diagnostic spans are mapped onto the updated source. `jux lsp` reuses the exact same fixes as editor code actions, keeping one-click editor fixes consistent with CI `--fix`.

With `--fix` in TTY output, jux writes one summary line to stderr after the diagnostics: `Applied N fixes; M diagnostics remaining`. `N` counts fixes that were actually accepted and changed the source (`0` when nothing changed; a fix containing several edits counts once, while discarded trial/reverted candidates and formatting edits under `--fmt` are not counted). `M` is the number of diagnostics in the final report. JSON, SARIF, and Checkstyle output never include this summary. With `--stdin-filename`, stdout remains fixed source only, while diagnostics and the summary go to stderr.

TTY diagnostic source paths use the same current-directory normalization as `jux fmt` (for example `src/Foo.java`); JSON, SARIF, Checkstyle, and stdin virtual filenames keep their machine-protocol paths.

## Project Checking: `jux check`

`jux check` layers semantic analysis on top of syntax and single-file linting: it checks types, nullness flow, and resource usage against project sources and classpath, and runs Tier 2 rules (such as nullness and unused imports). When no paths are passed, it checks project source roots; passing test source paths switches to the corresponding test compilation view.

```sh
jux check                       # Check project source roots
jux check src/test/java         # Check tests using the test compilation view
jux check --fmt                 # Check formatting as well
jux check --fix                 # Write safe fixes
jux check --fmt --fix           # Fix, then format
jux check --deny-warnings
jux check --format sarif > jux.sarif
```

Common flags:

- Inherits `--fix`, `--unsafe-fixes`, `--format`, `--preset`, `--select`, `--ignore`, `--deny-warnings`, `--config`, `--stdin-filename`, `--color`, and `--threads` from `jux lint`.
- `--fmt`: also check formatting (emitting `format/not-formatted` error diagnostics); when combined with `--fix`, applies fixes first and then formats the result.
- `--project <PATH>`: read an explicit `jux-project.json` instead of auto-discovering; conflicts with `--sync`.
- `--module <ID>`: check only the specified compilation module; conflicts with `--classpath`.
- `--jdk <SPEC_OR_PATH>`: select a JDK installation or home directory.
- `--release <N>`: use the standard-library API view for the specified release (conflicts with `--source` / `--target`).
- `--source <N>`, `--target <N>`: override source level and bytecode target while retaining the host JDK's platform API view (both must be provided together).
- `--add-modules <LIST>`: add named platform modules (comma-separated).
- `--classpath <ENTRIES>`: use a standalone host path list (platform syntax: `:` on Unix, `;` on Windows) without reading a project model; conflicts with `--project`, `--module`, and `--sync`.
- `--sync`: run the project's build tool to export the compilation view (Maven/Gradle); use only on trusted projects.
- `--experimental-channel <PROFILE:BUILD>`: enable an experimental specification channel.

### Strict unused-code checks

The `strict` preset enables two semantic diagnostic-only rules (default `warn`):

- `style/unused-local` reports the name of unused ordinary local declarations (each variable declarator, `for` initializer, and enhanced-`for` variable), not the whole line. Fields, resources, parameters, pattern variables, and anonymous placeholders are excluded; parameters still participate in shadowing without being reported. A plain assignment target is not a read, whereas compound operations, receiver calls, lambda captures, and method references count as reads. Member names do not count as reads of a same-named local.
- `style/unused-method` reports private and package-private methods with no call found in the current project. Private methods are checked across the whole file including nested classes; package-private methods are checked only in a complete project view (`jux check` project scope, not detached `--classpath` views or local-only editor analysis) across all registered same-package sources, including tests, unselected files, and overlays. Constructors, methods without a source body, `public`/`protected` methods, implicitly public interface methods, `main` entry points, annotation methods, serialization hooks, overriding/implementing methods, and synthetic methods are skipped; methods that uncertain inheritance could make overrides are also skipped conservatively. Calls and `::` method references are resolved across the project once per view; unresolved or ambiguous references are not treated as proof, and resolved calls on unrelated types with the same name do not count. The diagnostic states that no call was found in the current project and notes that reflection cannot be fully determined.

Neither rule offers an auto-fix (local initializers may have side effects and methods may be invoked reflectively), and `jux lint` never runs them. `jux check` and `jux lsp` share the same checks, with project-wide results available after global indexing.

### Project Model, External Dependencies, and `--sync`

By default, `jux check` **does not run build tools**:

- For native projects, it reads `jux.toml`, `jux.lock`, and the local dependency cache. A native project with no `jux.lock` and no entries in any dependency table (compile/provided/runtime/test, BOMs, or annotation processors), as produced by `jux init`, is treated as a known-empty dependency graph: no partial note is emitted and the test compilation view still includes main module outputs. An existing lockfile is still checked even when every dependency table is empty; stale or corrupt lockfiles, unreadable lock paths, and missing JDKs are never silently treated as complete.
- For Maven/Gradle projects, it uses static discovery; external dependencies or dynamically generated sources may be incomplete, stderr prints `note: partial project model: ...`, and some symbols cannot be verified.
- Supply search paths manually with `--classpath`, or run `jux check --sync` on trusted projects to invoke Maven/Gradle and export the compilation view. Explicit `--classpath` is a detached view and is not reported as partial merely for being detached; only real model gaps produce notes. If a gap has no specific detail, jux prints `compilation information is incomplete`.
- The test-view note (`note: partial test compilation for <module>: test graph unavailable; run jux sync`) is emitted only for modules whose test view is actually used by checked files or stdin, once per module in model order. Main-only checks and empty or absent test directories do not emit it. With dependencies but no lockfile, checking main sources reports only the project-level partial note; checking a test Java file then adds the test-view note.
- A dependency-free `/// jux` script needs no `--sync` or `--classpath` and emits neither partial note. A script declaring dependencies or BOMs that has not been synced and uses no explicit `--classpath` still emits the script-dependency note, which takes precedence over a generic gap.

`--release` selects the target release's standard-library view (distinguishing historical `ct.sym`, matching `lib/modules`, and the current JDK image per JEP 247); `--source` and `--target` keep the host JDK's API view. If no JDK is specified and no platform view is available, platform API diagnostics may be omitted or reported as a partial model.

### Fixes, Formatting, and stdin

- `--fix` writes safe fixes (including semantically proven unused-import removals); `--unsafe-fixes` also allows unsafe fixes.
- `--fmt --fix` formats after applying fixes; `--fmt` alone only checks formatting.
- With `--fix` in TTY output, the same single `Applied N fixes; M diagnostics remaining` summary line is written to stderr after diagnostics. `N` counts accepted fixes that changed source (formatting edits are not counted; `0` is shown when nothing changed), and `M` reflects the final diagnostic count after formatting. JSON, SARIF, and Checkstyle do not include the summary.
- `--stdin-filename <PATH> --fix` writes fixed source to stdout and diagnostics to stderr, and suppresses both the project partial-model and missing-test-graph notes.
- TTY diagnostic paths use the same current-directory normalization as `jux fmt`; structured formats and stdin virtual filenames are unchanged.
- In-place writes perform a guarded compare-and-replace against the original contents so files modified externally during checking are not overwritten.

Exit codes match `jux lint`: `1` on error diagnostics (or warnings under `--deny-warnings`, or formatting diffs under `--fmt`); `2` on manifest, configuration, model, or tooling errors.

## Recommended CI Setup

```sh
jux fmt --check src
jux check --fmt --deny-warnings
```

If the project depends on external repositories, run `jux sync --locked` first, then run `jux build --locked --offline` and `jux test --locked --offline` offline. For Checkstyle rule migration, see [Migrating from Checkstyle and EditorConfig](../migration/from-checkstyle.md); for the full rule and configuration schema, see the [`jux.toml` v1 Specification](../reference/jux-toml-v1.md).
