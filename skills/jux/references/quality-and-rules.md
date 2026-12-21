# Formatting, Linting, and Checking

Three progressive code-quality layers share the same parser, rules, and fix engine as `jux lsp`:

| Command | Needs JDK / Project Model | Purpose |
| :--- | :--- | :--- |
| `jux fmt` | No | Pure syntax formatting; preserves comments, error regions, and text block values |
| `jux lint` | No | Tier 1 syntax & single-file rules, suppressions, safe/unsafe auto-fixes |
| `jux check` | Yes (static model or `jux-project.json`) | Types, nullness flow, resource analysis, Tier 2 semantic rules, optional `--fmt` |

## Formatting (`jux fmt`)

Built-in presets:

| Preset | `line-width` | `indent-width` | `continuation-indent-width` | `indent-style` | `line-ending` | Default `import-order` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `google` (default) | 100 | 2 | 4 | `spaces` | `auto` | `["static", "*", "module"]` |
| `palantir` | 120 | 4 | 8 | `spaces` | `auto` | `["*", "static", "module"]` |
| `standard` | 100 | 4 | 8 | `spaces` | `auto` | `["java", "javax", "jakarta", "*", "static", "module"]` |

**Precedence (lowest → highest):**
1. Default preset (`google`); if the nearest `jux.toml` specifies `style`, reset to that preset first.
2. `.editorconfig` (farthest ancestor → nearest directory; stops at `root = true`).
3. Explicit `[fmt]` keys in the nearest `jux.toml`.
4. CLI flags (`--style`, `--line-width`, `--indent-width`).

Passing `--config <FILE>` reads only `[fmt]` from that file and skips `.editorconfig` and `jux.toml` discovery (CLI flags still override it).

Supported `.editorconfig` Java sections: `*`, `*.java`, `**.java`, `*.{...,java,...}`. Recognized keys: `indent_style` (`space`/`tab`), `indent_size` / `tab_width`, `max_line_length`, `end_of_line` (`lf`/`crlf`).

**Protected regions & guarantees:**
- Wrap sections in `// @formatter:off` and `// @formatter:on` to preserve bytes verbatim (unclosed runs to EOF).
- Parser `ERROR` nodes are left untouched.
- Text block re-indentation preserves exact runtime string values (closing delimiter baseline, `\s`, `\`).
- `import-order` matches `"static"`, `"module"` (JEP 511), longest package prefix, or `"*"` fallback (unknown group falls into the last group). `jux fmt` *never* removes unused imports — use `jux check --fix`.
- TTY paths and unified diff headers display paths relative to the current directory when inside it (implicit traversal, `./...`, and absolute inputs under cwd all show `src/...`; headers are `a/src/...`, not `a/./...`), preserve paths outside cwd and `..`, and use `/` on Windows; file identity and read/write paths are unchanged.

Remember: `[workspace.fmt]` is **not** supported in v1; configure top-level `[fmt]` per manifest or use `.editorconfig`.

## Linting & Checking (`jux lint` / `jux check`)

### Config Discovery & Precedence
- Without `--config`, `jux` walks upward from the checked file to the **nearest `jux.toml` containing `[lint]` or `[workspace.lint]`** (skipping manifests that contain neither).
- Within the same file, top-level `[lint]` overrides `[workspace.lint]`.
- Rule precedence: `preset` → `select` → `ignore` → `rules` (highest; can re-enable or set `"allow"`).
- CLI `--select` and `--ignore` *replace* the config file's lists rather than merging with them.
- There is **no `performance` category** — using it fails with exit code 2.

### Presets
- `minimal`: deterministic correctness rules.
- `recommended` (default): `minimal` + high-signal style, `suspicious/*`, and key semantic rules (`nullness/*`, `correctness/unclosed-resource`, `style/unused-import`, etc.).
- `strict`: `recommended` + naming conventions, complexity thresholds, and the semantic `style/unused-local` and `style/unused-method` rules (both default `warn`, diagnostic-only).
- `restriction/*` rules are disabled in all presets; opt in explicitly via `select` or `rules`.
- The two strict unused-code rules are Tier 2 semantic diagnostics shared by `jux check` and `jux lsp`; `jux lint` never runs them.

### Complete Rule Catalog (56 rules, 7 categories)

Verify live with `jux lint --list-rules`.

**`correctness` (16)**
- `correctness/division-by-zero-literal` — Division by zero literal
- `correctness/duplicate-branch-condition` — Repeated branch condition
- `correctness/equals-hashcode-mismatch` — Equals and hashCode mismatch
- `correctness/float-nan-comparison` — Comparison with NaN
- `correctness/ignored-return-value` — Ignored return value
- `correctness/impossible-shift-amount` — Out-of-range shift amount
- `correctness/incompatible-collection-arg` — Incompatible collection argument
- `correctness/instantiating-boxed-primitive` — Boxed primitive constructor
- `correctness/jump-in-finally` — Jump in finally
- `correctness/optional-get-without-is-present` — Optional access without presence check
- `correctness/return-in-finally` — Return in finally
- `correctness/self-assignment` — Assignment to itself
- `correctness/self-comparison` — Comparison with itself
- `correctness/string-literal-equality` — Reference equality with string literal
- `correctness/throw-in-finally` — Throw in finally
- `correctness/unclosed-resource` — Unclosed resource

**`nullness` (3)**
- `nullness/nullable-assignment` — Nullable assignment
- `nullness/nullable-dereference` — Nullable dereference
- `nullness/redundant-null-check` — Redundant null check

**`suspicious` (13)**
- `suspicious/assignment-in-condition` — Assignment in condition
- `suspicious/confusing-octal-literal` — Confusing octal literal
- `suspicious/default-not-last` — Default branch is not last
- `suspicious/double-brace-initialization` — Double brace initialization
- `suspicious/empty-catch-block` — Empty catch block
- `suspicious/empty-control-body` — Empty control body
- `suspicious/equals-without-hashcode` — Equals without hashCode
- `suspicious/finalize-declaration` — Finalize declaration
- `suspicious/lowercase-long-suffix` — Lowercase long suffix
- `suspicious/missing-control-braces` — Control statement lacks braces
- `suspicious/missing-switch-default` — Missing switch default
- `suspicious/reference-equality` — Reference equality on value types
- `suspicious/switch-fallthrough` — Switch fallthrough

**`style` (16)**
- `style/c-style-array-declarator` — C-style array declarator
- `style/duplicate-import` — Duplicate import
- `style/explicit-diamond-type-args` — Explicit diamond type arguments
- `style/java-lang-import` — Redundant java.lang import
- `style/member-and-local-naming-convention` — Member and local naming convention
- `style/modifier-order` — Modifier order
- `style/multiple-variable-declarations` — Multiple variable declarations
- `style/one-top-level-type` — Multiple top-level types
- `style/redundant-boolean-literal` — Redundant boolean literal
- `style/redundant-modifier` — Redundant modifier
- `style/same-package-import` — Import from same package
- `style/type-naming-convention` — Type naming convention
- `style/unnecessary-semicolon` — Unnecessary semicolon
- `style/unused-import` — Unused import
- `style/unused-local` — Unused local variable
- `style/unused-method` — Unused private or package-private method

**`complexity` (4) — accept `{ level = "...", max = N }` (`max > 0`)**
- `complexity/cyclomatic-complexity` — Cyclomatic complexity (default `max = 15`)
- `complexity/too-many-parameters` — Too many parameters (default `max = 7`)
- `complexity/deep-nesting` — Excessive nesting (default `max = 4`)
- `complexity/method-too-long` — Method too long (default `max = 100` lines)

**`restriction` (2) — off in all presets**
- `restriction/avoid-star-import` — Wildcard import
- `restriction/no-system-print` — System output

**`valhalla` (2)**
- `valhalla/identity-lock-on-value-class` — Identity lock on value class
- `valhalla/identity-sensitive-value-class` — Identity-sensitive operation on value class

### Strict Unused-Code Rules (default `warn`, `strict`, no fix)

- `style/unused-local`: reports unused ordinary local declaration names (variable declarators, `for` initializers, and enhanced-`for` variables), anchored on the name. Fields, resources, parameters, pattern variables, and anonymous placeholders are excluded; parameters still participate in shadowing but are not reported. A plain assignment target is not a read; compound operations, receiver calls, lambda captures, and method references are reads. Member names do not count as reads of a same-named local.
- `style/unused-method`: private methods are checked across the whole file including nested classes. Package-private methods are checked only in a complete Project view (not detached `--classpath`, not per-file local analysis), across all registered same-package sources including tests, unselected files, and overlays. Constructors, methods without a source body, `public`/`protected`, implicitly public interface methods, `main` entry points, annotation methods, serialization hooks, overriding/implementing methods, and synthetic methods are skipped; methods that uncertain inheritance could make overrides are skipped too. Calls and `::` method references are resolved once per view; unresolved or ambiguous references are skipped conservatively, and resolved calls on unrelated types with the same name do not count. The diagnostic says no call was found in the current project and notes that reflection cannot be fully determined.
- Both are Tier 2 semantic rules executed by `jux check` and the LSP (`LocalSemanticReady` uses file scope, `GlobalIndexReady` uses project scope once indexed); `jux lint --list-rules` lists them, but `jux lint` never runs them. Neither offers a `CodeFix` (initializers may have side effects; methods may be called reflectively).

## Suppression Directives

Work identically for both `jux lint` and `jux check`:

```java
// jux-ignore
int x = 1; // suppresses all rules on this line

// jux-ignore: suspicious/lowercase-long-suffix
long n = 12l;

// jux-ignore: suspicious/lowercase-long-suffix, style/unused-import -- reason
// standalone line applies to the next line of code

// jux-ignore-start: style
// ...
// jux-ignore-end
```

- Comment directives work in `//` (and `///` prefix is stripped). Unclosed `jux-ignore-start` runs to EOF.
- Accepted names: rule codes, `jux:`-prefixed codes, `all`, `javac` lint aliases, and Checkstyle aliases (optionally `checkstyle:`-prefixed).
- `@SuppressWarnings` / `@java.lang.SuppressWarnings` is also supported on declarations and variables with the same matching rules.

## Auto-Fixes

- Fixes carry applicability `Safe`, `Unsafe`, or `DisplayOnly`. The two strict unused-code rules have **no** fixes.
- `--fix` runs up to 10 iterations of non-overlapping safe fixes, rejecting edits that introduce new syntax/semantic errors.
- `--unsafe-fixes` (requires `--fix`) also applies behavior-changing fixes.
- `jux check --fmt --fix` applies fixes first, then formats; formatting edits are not counted as fixes.
- In TTY output, `--fix` writes one `Applied N fixes; M diagnostics remaining` line to stderr after diagnostics. `N` counts accepted fixes that changed source (`0` when nothing changed; a multi-edit fix counts once; trial/reverted candidates are excluded), and `M` is the final diagnostic count. JSON, SARIF, and Checkstyle never include the summary; with `--stdin-filename`, stdout remains fixed source only and diagnostics/summary stay on stderr.
- TTY source paths and `jux fmt --diff` headers normalize relative to the current directory: files under cwd show relative without `./` (so `a/src/...`, never `a/./...`), outside paths keep their prefix/`..`, and Windows separators display as `/`. File identity, read/write paths, stdin virtual names, and machine formats are unchanged.
- In-place edits use guarded compare-and-replace so concurrent external modifications are never silently overwritten.
- `jux lsp` code actions reuse the exact same `CodeFix` engine as the CLI.

## Project View Selection for `jux check`

- Native `jux.toml`: reads `jux.toml`, `jux.lock`, and local CAS cache. A native project without `jux.lock` and with no entries in any dependency table (compile/provided/runtime/test, BOMs, annotation processors), such as fresh `jux init` output, is a known-empty graph: no partial note, and test classpaths still include main module outputs. Existing lockfiles are still validated even when empty; stale/corrupt locks, unreadable lock paths, and missing JDKs are never silently ignored.
- Maven/Gradle: static discovery by default (prints `note: partial project model: ...` if incomplete). Pass `--classpath <ENTRIES>` (`:` on Unix, `;` on Windows) or `--sync` (trusted projects only). Explicit `--classpath` is detached and is not marked partial merely for being detached; only real gaps produce notes, using `compilation information is incomplete` when no detail exists.
- The missing-test-graph note (`note: partial test compilation for <module>: test graph unavailable; run jux sync`) is printed only for modules whose test view is actually used by checked files/stdin, once per module in model order. Main-only checks and empty/absent test directories do not trigger it. With dependencies but no lock, main-only checks report just the project partial note; checking a test Java file adds the test note.
- A dependency-free `/// jux` script needs no `--sync` and emits neither partial note; an unsynced script declaring dependencies or BOMs still prints the script-dependency note (taking precedence over generic gaps) unless explicit `--classpath` is supplied. With `--stdin-filename --fix`, both partial notes are suppressed.
- `--release <N>`: uses the target release's standard library API view (`ct.sym` / `lib/modules` / host jimage).
- `--source <N> --target <N>`: must be paired; retains the host JDK's platform API view.
- Output formats: `tty` (default), `json`, `sarif` (SARIF 2.1.0), `checkstyle` (Checkstyle XML). SARIF from `jux lint` contains only Tier 1 syntax/single-file rules; `jux check` contains Tier 1 and Tier 2. Rule metadata follows global registration order, results reference those descriptors, and the rule catalog is emitted even when there are no results. `--list-rules` is unchanged.
