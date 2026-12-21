# Migrating from Checkstyle and EditorConfig

`jux migrate --from checkstyle` reads a Checkstyle XML configuration (and optionally an `.editorconfig`), writes expressible lint and formatting rules into an existing or new `jux.toml`, and explicitly reports which Checkstyle modules are handled by `jux fmt` and which cannot be migrated completely.

## Migration Command

```sh
jux migrate --from checkstyle --dry-run
jux migrate --from checkstyle
jux migrate --from checkstyle config/checkstyle.xml
jux migrate --from checkstyle config/checkstyle.xml \
  --editorconfig .editorconfig \
  --output jux.toml
```

Arguments:

| Argument | Default | Description |
| :--- | :--- | :--- |
| `[PATH]` | `checkstyle.xml` | Input Checkstyle XML configuration file. |
| `--editorconfig <PATH>` | `.editorconfig` next to the XML file (if present) | EditorConfig file used as formatting defaults. |
| `--output <PATH>` | `jux.toml` next to the XML file | Target TOML file to write or merge into. |
| `--dry-run` | off | Print the resulting TOML to stdout without modifying any files. |

Behavior details:

- Existing target `jux.toml` files are preserved and merged: migration only fills in missing keys, **existing settings take precedence**, and comments and formatting are preserved via lossless TOML editing; `--dry-run` also prints only the merged result.
- Generated rules are written to `[lint.rules]`; if the root manifest lacks `[lint]` but already has `[workspace.lint]`, rules are written to `[workspace.lint]` (the migrator recognizes both locations).
- After migration, the generated formatting configuration is validated; invalid configuration produces an error and aborts.
- Two categories of reports are written to stderr:

  ```text
  handled by jux fmt: <Checkstyle module name>
  not migrated: <Checkstyle module name or config path>
  ```

  These reports only flag items for manual review and do not prevent a successful exit (exit code 0); XML parse failures or I/O errors exit with code 2.

## Rule and Severity Mapping

Every Checkstyle `severity` maps to a jux Lint level:

| Checkstyle severity | jux level |
| :--- | :--- |
| `error` | `error` |
| `warning` | `warn` |
| `info` | `info` |
| `ignore` | `allow` (lint-mapped rules are written as `allow`; formatting-only modules handled by `jux fmt` are not written) |

Child modules without an explicit `severity` inherit their parent's level (root default is `error`). The trailing `Check` suffix is stripped from the Checkstyle module name (for example, `EqualsHashCodeCheck` -> `EqualsHashCode`) and matched against jux rule Checkstyle aliases, writing the full rule ID under `[lint.rules]`. Complexity rules that support thresholds map Checkstyle's `max` to `{ level = "...", max = N }`; non-complexity rules carrying extra attributes such as `max` are treated as incomplete and reported. When a module carries unrepresentable attributes (such as `tokens`, `format`, or custom options), the expressible part is still migrated and `not migrated: <module name>` is logged (`handled by jux fmt` may still appear alongside it). Unknown severities or structurally incomplete modules are also reported.

Completely unrecognized modules (including `UnusedImports`, which has no Checkstyle alias) are reported as `not migrated`; review manually whether a corresponding jux Lint rule is needed.

## Formatting Module Mapping

Style- and layout-oriented Checkstyle modules are natively handled by `jux fmt`:

| Checkstyle module | Mapped `[fmt]` setting or behavior |
| :--- | :--- |
| `LineLength` | `max` -> `line-width` (default 80 if omitted); attributes other than `max` / `severity` trigger an additional `not migrated` report |
| `Indentation` | `basicOffset` -> `indent-width` (default 4 if omitted); `lineWrappingIndentation` -> `continuation-indent-width` (default 4 if omitted). Because other indentation options cannot be represented completely, this currently always logs `not migrated` as well |
| `FileTabCharacter` | `indent-style = "spaces"`; currently always logs `not migrated` as well |
| `WhitespaceAround`, `WhitespaceAfter`, `NoWhitespaceBefore`, `NoWhitespaceAfter`, `LeftCurly`, `RightCurly`, `NewlineAtEndOfFile` | Covered by `jux fmt` layout rules and reported as `handled by jux fmt`; extra non-`severity` attributes also trigger `not migrated` |
| `ImportOrder` | Attempts to map `groups` and `option` (`top`/`bottom`) to `fmt.import-order`, but ordering, blank-line grouping, and regex matching are not fully equivalent, so it is not reported as `handled` and is reported as incompletely migrated |
| `CustomImportOrder` | Only attempts to map `import-order` from `customImportOrderRules`; likewise reported as incompletely migrated |
| `Checker`, `TreeWalker` | Container modules (only `severity` attribute is allowed) |

Unlisted Checkstyle modules without a matching jux Lint rule are reported as `not migrated`; rules with matching Checkstyle aliases (such as `EqualsHashCode`, `EmptyCatchBlock`, `RedundantImport`, `SimplifyBooleanExpression`, `AvoidStarImport`, etc.) are mapped to `[lint.rules]` according to the rules above. Semantic rules such as `UnusedImports` currently have no Checkstyle alias and are reported as unmigrated. Formatting modules with `severity = ignore` are not written to `[fmt]`; if they have no Lint alias, they may still appear under `not migrated` for manual confirmation.

## EditorConfig Migration

`jux migrate --from checkstyle` reads `.editorconfig` (by default next to the XML file, or via `--editorconfig`), recognizing Java sections `*`, `*.java`, `**.java`, and `*.{...,java,...}` lists containing `java`. Supported keys:

| EditorConfig key | Mapped `[fmt]` setting |
| :--- | :--- |
| `indent_style = space\|tab` | `indent-style = "spaces"\|"tabs"` |
| `indent_size` (or `tab_width` when unset) | `indent-width` |
| `max_line_length` | `line-width` |
| `end_of_line = lf\|crlf` | `line-ending` |

Precedence from highest to lowest is: existing `jux.toml` settings > Checkstyle configuration > `.editorconfig`. After migration, `jux fmt` continues to resolve at runtime as "preset < `.editorconfig` < `jux.toml [fmt]`": `.editorconfig` only supplies defaults not explicitly set in `jux.toml`.

## Example

Input `checkstyle.xml`:

```xml
<module name="Checker">
  <module name="LineLength">
    <property name="max" value="120"/>
  </module>
  <module name="TreeWalker">
    <module name="EqualsHashCode"/>
    <module name="UnusedImports">
      <property name="severity" value="warning"/>
    </module>
    <module name="CyclomaticComplexity">
      <property name="max" value="20"/>
    </module>
    <module name="JavadocMethod"/>
  </module>
</module>
```

Run:

```sh
jux migrate --from checkstyle --dry-run
```

Generated TOML snippet (missing keys merged into an existing `jux.toml`):

```toml
[fmt]
line-width = 120

[lint.rules]
"suspicious/equals-without-hashcode" = "error"
"complexity/cyclomatic-complexity" = { level = "error", max = 20 }
```

(`EqualsHashCode` maps via the alias table to `suspicious/equals-without-hashcode`; `CyclomaticComplexity` inherits the default `error` level with `max = 20`; `UnusedImports` currently has no Checkstyle alias, so it is not migrated.)

Stderr looks like:

```text
handled by jux fmt: LineLength
not migrated: UnusedImports
not migrated: JavadocMethod
```

## Post-Migration Checklist

1. Run `jux fmt --check src` to confirm the formatting matches team expectations; adjust `jux.toml [fmt]` or `.editorconfig` as needed.
2. Run `jux lint src` or `jux check --fmt` and compare against your previous Checkstyle report; run `jux lint --list-rules` for the full rule list and summaries.
3. If downstream CI still consumes Checkstyle XML or SARIF, jux can emit them directly:
   ```sh
   jux lint --format checkstyle src > checkstyle-result.xml
   jux lint --format sarif src > jux.sarif
   ```
4. Review every `not migrated` module: if you need to keep a check, look for a matching jux Lint rule or enable it explicitly in `[lint.rules]`; for checks jux does not provide, keep the original tool or configure a custom task (`[tasks]`).

See the [`jux.toml` v1 Specification](../reference/jux-toml-v1.md) for the complete `[fmt]` and `[lint]` fields, and [Formatting and Linting](../guides/formatting-and-linting.md) for formatting and suppression details.
