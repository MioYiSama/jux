# Single-File Scripts

jux supports running or checking single Java files with inline dependency metadata, targeting **JEP 512 (Compact Source Files and Instance Main Methods)** in JDK 25 — no `jux.toml`, directory layout, or `pom.xml` required. The design mirrors PEP 723 inline script metadata, except the metadata itself consists of valid Java line comments that `javac` ignores directly.

## Running Scripts

```sh
jux run Script.java
jux run Script.java arg1 arg2
jux run --offline Script.java
jux run --jdk temurin-25 Script.java
```

- When the first positional argument to `jux run` ends with `.java`, jux enters script mode and forwards all remaining arguments verbatim to the script's `main`. The file path is resolved and normalized relative to the current directory; JDK selection uses the script's parent directory as context, while the script JVM inherits the caller's working directory.
- Script mode disallows `--package` and `--locked`; execution flags such as `--jdk`, `--offline`, and `--no-daemon` are allowed.
- jux reads the script's `/// jux` header, selects and resolves the JDK, solves dependencies and BOMs, populates the CAS cache, compiles, and runs the script. The build cache is isolated by script content, script path, selected JDK, and version digest; no `jux.toml` or `jux.lock` is generated in the current directory.
- Running compact source files with instance `main` methods requires JDK 25+. JDK selection precedence is: CLI `--jdk` > combined `java` / `vendor` header selectors > `JUX_JDK` environment variable and normal project/global resolution. Install a JDK beforehand with `jux jdk install <SPEC>`.

## The `/// jux` Header Format

The header must appear at the start of the file (an optional UTF-8 BOM is allowed). The first non-blank line, trimmed of leading and trailing whitespace, must be **exactly** `/// jux` (not another comment like `/// jux ...`). Each subsequent line, after trimming leading whitespace, must start with `///`; a line containing only whitespace after `///` (typically a bare `///`) ends the header, and Java source follows. Reaching EOF without a terminator reports `unterminated jux header`.

```java
/// jux
/// java = "25"
/// vendor = "temurin"
/// release = "25"
/// preview = false
/// dependencies = [
///   "com.fasterxml.jackson.core:jackson-databind:2.18.2",
///   "org.slf4j:slf4j-simple:2.0.16",
/// ]
/// boms = [
///   "org.junit:junit-bom:5.11.3",
/// ]
/// args = ["-Xmx256m"]
/// [[repositories]]
/// id = "company"
/// url = "https://repo.example.com/maven"
/// releases = true
/// snapshots = false
///

import com.fasterxml.jackson.databind.ObjectMapper;

void main() throws Exception {
    var mapper = new ObjectMapper();
    IO.println(mapper.writeValueAsString(java.util.Map.of("tool", "jux")));
}
```

Parsing rules:

- Each line strips leading whitespace, the `///` prefix, and at most one immediately following space, then lines are concatenated and parsed as TOML.
- Encountering a line that does not start with `///` before the closing marker (an empty `///` line) fails with `unterminated jux header` and exit code 2.
- Files that do not begin with `/// jux` are treated as plain Java files with no script header.
- Repository declarations reuse `jux.toml` validation rules: credential fields such as `username`, `password`, and `token` are forbidden in `[[repositories]]`, as is userinfo in URLs.
- Header contents must be valid TOML; unknown fields are ignored (the current header struct does not reject unknown keys).
- The parser reads only the fields listed in the table below; other fields are ignored.

| Field | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `java` | string | none | JDK version or spec selector, e.g. `"25"`, `"temurin-25"`. |
| `vendor` | string | none | Preferred JDK vendor; `any` imposes no restriction. |
| `preview` | boolean | `false` | Enable preview features; requires the selected JDK major version to match the target `release`. |
| `release` | string | none | Target Java release; cannot exceed the selected JDK's major version. |
| `dependencies` | string array | `[]` | Maven dependency coordinates; each element must be a full `"group:artifact:version"` string. Duplicate coordinates are errors. |
| `boms` | string array | `[]` | Maven BOM coordinates; each element must be a full `"group:artifact:version"` string. |
| `repositories` | table array | `[]` | Extra Maven repositories with required `id` and `url`, plus `releases` and `snapshots` (default `true`). Credentials are forbidden. |
| `args` | string array | `[]` | Extra JVM arguments passed to `java` when running the script. |

When `preview = true`, jux compiles and runs the script with `--enable-preview` and requires the target release to match the selected JDK's major version. `release` may not exceed the selected JDK's major version.

## Checking Single-File Scripts

`jux check Script.java` also parses the `/// jux` header and applies its dependencies and JDK selection when available:

```sh
jux check Script.java
jux check Script.java --sync
jux check --fix Script.java
```

- If the header declares `dependencies` or `boms` and neither `--sync` nor `--classpath` is passed, jux prints `note: partial project model: script dependencies are unavailable without --sync or --classpath` to stderr and continues checking with a partial model.
- Single-file checking does not invoke build tools by default. Pass `--sync` (which for single-file scripts resolves the `/// jux` header's dependencies and BOMs rather than calling a project build tool) or an explicit `--classpath` to resolve header dependencies. Header JDK selection, `release`, and `preview` are applied to the check as well.
- Supports the same `--fix`, `--fmt`, `--format`, `--deny-warnings`, and related flags as project checks, with identical exit code rules.

## Common Uses

- Sharing reproducible one-off utility scripts: pin dependency coordinates in the `/// jux` header so anyone receiving the file only needs `jux run Script.java`.
- Running standalone maintenance tasks or data migration scripts in CI without setting up a full project.
- Checking syntax, semantics, and lint rules before committing with `jux check Script.java`.

For multi-file applications, tests, and published artifacts, use a standard jux project: see [5-Minute Quick Start](../getting-started/quickstart.md) and [Building and Testing](build-and-test.md).
