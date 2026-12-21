# Single-File Scripts, `jux x`, `jux explain`, and Profiling

## Single-File Scripts (`/// jux`)

Run or check standalone Java files with inline dependencies — designed for **JEP 512** compact source files and instance `main` methods (JDK 25+). No `jux.toml` or `jux.lock` is created.

```sh
jux run Script.java
jux run Script.java arg1 arg2
jux run --offline Script.java
jux run --jdk temurin-25 Script.java
jux check Script.java --sync
jux check --fix Script.java
```

- Triggered when the first positional argument to `jux run` ends with `.java`.
- Disallows `--package` and `--locked`. Allows `--jdk`, `--offline`, `--no-daemon`.
- JDK selection precedence: CLI `--jdk` > header `java`/`vendor` > `JUX_JDK` / project / global default.
- Working directory: script JVM inherits caller's CWD; JDK discovery uses the script's parent directory.
- Checking without `--sync` or `--classpath` when dependencies/BOMs are declared prints `note: partial project model: ...` and continues partially. For scripts, `--sync` resolves the `/// jux` header dependencies directly (it does *not* invoke an external build tool).

### Header Syntax Rules

1. Optional UTF-8 BOM allowed.
2. First non-blank line (trimmed) must be **exactly** `/// jux`.
3. Every following line (after leading whitespace) must start with `///`.
4. Terminate with a line containing only `///` (and optional whitespace). Reaching EOF or a non-`///` line first fails with `unterminated jux header` (exit code `2`).
5. Strip `///` and at most one space; parse concatenated text as TOML. Unknown keys are currently ignored.
6. `[[repositories]]` forbids credentials (`username`, `password`, `token`, URL userinfo).

| Field | Type | Default | Notes |
| :--- | :--- | :--- | :--- |
| `java` | string | none | JDK selector, e.g. `"25"`, `"temurin-25"`. |
| `vendor` | string | none | Preferred vendor (`any` = unrestricted). |
| `preview` | bool | `false` | Passes `--enable-preview`; requires target `release` == selected JDK major. |
| `release` | string | none | Target release (cannot exceed selected JDK major). |
| `dependencies` | string[] | `[]` | Full `"group:artifact:version"` coords; duplicates error. |
| `boms` | string[] | `[]` | Full `"group:artifact:version"` coords. |
| `repositories` | table[] | `[]` | Same schema as `jux.toml` `[[repositories]]` (no credentials). |
| `args` | string[] | `[]` | Extra JVM arguments passed when running the script. |

```java
/// jux
/// java = "25"
/// vendor = "temurin"
/// release = "25"
/// preview = false
/// dependencies = [
///   "com.fasterxml.jackson.core:jackson-databind:2.18.2",
/// ]
/// boms = [
///   "org.junit:junit-bom:5.11.3",
/// ]
/// args = ["-Xmx256m"]
///

import com.fasterxml.jackson.databind.ObjectMapper;

void main() throws Exception {
    var mapper = new ObjectMapper();
    IO.println(mapper.writeValueAsString(java.util.Map.of("tool", "jux")));
}
```

---

## Ephemeral Maven Apps (`jux x` / `juxx`)

Run a Maven artifact and its runtime transitive dependencies in an isolated cache without touching the current workspace:

```sh
jux x group:artifact:version arg1 arg2
jux x --resolver maven-compat group:artifact:version arg1
jux x --main com.example.Cli --jdk temurin-21 group:artifact:version
jux x --repository corp=https://repo.example.com/maven group:artifact:version
juxx group:artifact:version arg1    # alias created by `jux jdk setup-proxies`
```

- `--resolver`: `pubgrub` (default) or `maven-compat` (POM-only, nearest-definition-wins).
- `--repository <ID=URL>`: repeatable; *replaces* Maven Central.
- `--offline`: use cached artifacts only.
- Forwards the Java process's exit code.

---

## Class & Member Resolution (`jux explain`)

Trace exactly where a class or member (`Class#member`) resolves without launching a JVM:

```sh
jux explain java.lang.String
jux explain 'com.example.App#main'
jux explain org.slf4j.Logger --format json | jq .winner.origin
jux explain java.sql.Connection --release 17 --add-modules java.sql
```

Search order (highest → lowest):
1. `upgrade-module-path`
2. Platform API / `boot-classpath` (`--release N` uses target stdlib view; `--source`/`--target` keeps host JDK API view)
3. `module-path`
4. `class-path`

Reports:
- `Platform:` mode (e.g. `host jimage` vs `ct.sym` vs `--source/--target`)
- `Found:` winning origin, classfile major.minor version, access flags, signature, member descriptor/flags/constant
- `Not visible:` reason (excluded by `--release`, MR-JAR minimum layer too high, missing `Multi-Release: true`, etc.)
- `Shadowed:` later candidates overridden by the winner
- `Partial project model:` completeness gaps

Exit codes: `0` visible, `1` not visible, `2` error.

---

## Performance Profiling

### Chrome Trace Events (`JUX_TRACE_CHROME`)
```sh
JUX_TRACE_CHROME=/tmp/jux-trace.json jux check
JUX_TRACE_CHROME=/tmp/jux-build.json jux build
jq -r '.traceEvents[] | select(.ph=="X") | "\(.name)\t\(.dur / 1000) ms"' /tmp/jux-trace.json | sort -k2 -nr
```
Open the JSON file in [Perfetto](https://ui.perfetto.dev/) or `chrome://tracing`.
- Categories include `cli`, `parse`, `salsa_query`, `build`, `resolve`, `stub`, `classfile_index`, `javacd`, `lsp`.
- Counter events (`ph: "C"`): `workload` counts (`parse_skeleton`, `decl_shape`, `source_map`, `lower_body`, `infer_body`, `pending_requests`) and `memory` (`rss_bytes` sampled every 1s in LSP).
- Proxy dispatch happens before `clap` parsing and tracing init, so proxy calls do not emit trace events.
- Trace init/flush errors exit with code `2`.

### Build Workload Stats (`jux build --stats-json`)
Emits JSON with: `enumerated_paths`, `files_stat_checked`, `files_hashed`, `bytes_read`, `javac_modules_invoked`, `cache_hits`, `abi_avoided_downstream`.

### Troubleshooting Sequence
1. Verify model completeness: `jux explain --format json <Class> | jq .completeness` or `jux metadata --sync --output jux-project.json`.
2. Trace classpath/MR-JAR/shadowing issues with `jux explain <Class>` or `jux tree --scope runtime`.
3. Capture `JUX_TRACE_CHROME` or `jux build --stats-json` to spot slow stages or unexpected rebuilds.
4. For annotation-processor rebuilds, check `[annotation-processors]` caching policy (`lombok` auto-caches; custom processors do not unless `cache = "unsafe-allow"` + `extra-inputs`).
