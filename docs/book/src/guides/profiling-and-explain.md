# Profiling and `jux explain`

This page explains how to inspect jux runtime timings and build workload, and how to use `jux explain` to determine which search path entry ultimately provides a class or member.

## Trace Profiling: `JUX_TRACE_CHROME`

jux includes a zero-dependency Chrome Trace Event recorder controlled by the `JUX_TRACE_CHROME` environment variable:

```sh
JUX_TRACE_CHROME=/tmp/jux-trace.json jux check
JUX_TRACE_CHROME=/tmp/jux-build.json jux build
```

- Set `JUX_TRACE_CHROME` to a non-empty file path to enable recording; unset or empty disables it.
- Output is `{"traceEvents":[...]}` JSON where each span is a complete event (`"ph":"X"`) containing `name`, `cat`, `ts`, `dur` (microseconds), `pid`, and `tid`.
- You can open the generated JSON directly in [Perfetto](https://ui.perfetto.dev/) or `chrome://tracing`; on exit, jux writes the closing brackets and flushes the file.
- Tracing is initialized **after** `argv[0]` proxy dispatch and `clap` argument parsing, so proxy invocation itself and CLI parsing emit no events.
- Failure to initialize the trace file prints an error and exits with code `2`; failure to flush on exit prints a warning and exits with code `2`.
- When disabled, each span performs only a single atomic read with no allocation or locking, keeping hot-path overhead minimal.

Currently instrumented spans (by category):

- `cli`: the top-level coarse `cli` span, plus individual spans for `fmt`, `lint`, `check`, `build`, and `lsp` subcommands;
- `parse`: `parse` (with byte-count detail), `parse_into_sink`, `parse_block`;
- `salsa_query`: `parse_skeleton`, `file_decl_shape`, `expanded_file`, `check_file` (with file detail), `infer_body`;
- `build`: `scan_inputs`, `abi_fingerprint`, and `build_module` with module detail;
- `resolve`: `resolve_workspace` with workspace detail and `ensure_locked_artifacts`;
- `stub`: `extract` with file detail and `load_stub_pack`;
- `classfile_index`: `decode_class`, `jar_open`, `jimage_open`, `ct_sym_open`;
- `javacd`: `compile_request`;
- `lsp`: `index_warmup`, `publish_diagnostics`, and `lsp_request` with request method detail.

The recorder also emits counter events (`"ph":"C"`): under category `workload` it records query counts such as `parse_skeleton`, `decl_shape`, `source_map`, `lower_body`, and `infer_body`, plus the language server's `pending_requests`; under category `memory` the language server samples `rss_bytes` once per second. You can summarize quickly with `jq`:

```sh
jq -r '.traceEvents[] | "\(.name)\t\(.dur / 1000) ms"' /tmp/jux-trace.json | sort -k2 -nr
```

### Viewing in Perfetto

1. Run a command to produce a trace file, for example `JUX_TRACE_CHROME=/tmp/jux.json jux check`;
2. Open <https://ui.perfetto.dev/>, click **Open trace file**, and select `/tmp/jux.json`;
3. Inspect the durations of `cli` and subcommand spans on the timeline; multiple `tid` rows represent different worker threads.

### Build Stats and Benchmarks

- `jux build --stats-json` prints the actual work performed by the build as JSON (`BuildWorkloadStats`) with fields `enumerated_paths` (`u64`, enumerated directory entries), `files_stat_checked` (files whose metadata was checked), `files_hashed` (files whose content digest was computed), `bytes_read` (bytes read for fingerprinting), `javac_modules_invoked` (actual compile tasks invoked), `cache_hits` (reused compile results), and `abi_avoided_downstream` (downstream compiles skipped because the ABI fingerprint was unchanged). This is useful for comparing incremental efficiency in CI or locally.
- The repository provides `divan` benchmark targets for pure-Rust critical paths (requires a Rust toolchain; `classfile_bench` requires `JAVA_HOME` pointing to JDK 21 or 25):

```sh
cargo bench -p jux_syntax --bench syntax_bench
cargo bench -p jux_fmt --bench fmt_bench
cargo bench -p jux_classfile --bench classfile_bench
cargo bench -p jux_sema --bench sema_bench
cargo bench -p jux_lint --bench lint_bench
cargo bench -p jux_stub --bench stub_bench
cargo bench -p jux_ide --bench ide_bench
```

- Run performance verification on release builds (`cargo build --release` or `--profile dist` used for releases). jux does not currently expose additional public memory-profiling flags; use your OS sampling tools or an external profiler against the release binary.

## Explaining Class Origins: `jux explain`

Without launching a JVM or modifying the project, `jux explain` answers:

- Which search path entry actually loads class `com.foo.Bar` (or member `#member`)?
- If it comes from a Multi-Release JAR (JEP 238), which layer is selected?
- Does an earlier definition shadow a later one?
- Why is it invisible under the current `--release` / platform API view?

### Basic Usage

```sh
jux explain java.lang.String
jux explain 'com.example.App#main'
jux explain org.slf4j.Logger
jux explain java.sql.Connection --release 17 --add-modules java.sql
jux explain --format json com.example.Foo
```

Arguments:

```text
jux explain [OPTIONS] <QUERY> [PATH]
```

| Flag | Description |
| :--- | :--- |
| `<QUERY>` | Fully qualified class name, optionally followed by `#member` (e.g., `com.example.App#main`). |
| `[PATH]` | File or directory used for project discovery; defaults to `.`. |
| `--project <PATH>` | Read an explicit `jux-project.json`; conflicts with `--sync`. |
| `--module <ID>` | Select a compilation module; conflicts with `--classpath`. |
| `--release <N>` | Resolve against a Java API release (conflicts with `--source` / `--target`). |
| `--source <N>`, `--target <N>` | Override source level and bytecode target (must be passed together), keeping the host JDK's platform API view. |
| `--add-modules <LIST>` | Add named system modules (comma-separated). |
| `--jdk <SPEC_OR_PATH>` | Select an installed JDK or home directory. |
| `--classpath <ENTRIES>` | Use a standalone host path list (`:`-separated on Unix, `;`-separated on Windows) without reading a project model; conflicts with `--project`, `--module`, and `--sync`. |
| `--sync` | Run the project build tool to export the compilation view (only use on trusted projects). |
| `--format <tty\|json>` | Human-readable output or structured JSON. |
| `--color <auto\|always\|never>` | TTY coloring policy (`NO_COLOR` also affects `auto`). |

### Output Structure

TTY output is organized as follows:

- Header line: query, module ID, and target Java version (`target Java N`);
- `Platform:`: current platform API mode (or `no JDK selected`);
- `Found:`: selected origin (search role and path/location) plus classfile major.minor version, access flags, `Signature`, and member descriptor/flags/signature/constant value; if the class exists but the queried member is missing, it is labeled `Class:` with an explanation of why the member is not visible. When the winner is a platform class read from the host JDK's `ct.sym` archive, the label is `host JDK ct.sym stub classfile <major>.<minor>`; the actual host stub version is shown, while the target release and `Platform: --release N (ct.sym)` stay unchanged and non-stub classfiles keep the plain `classfile` label. JSON structure is unchanged;
- `Not visible:`: invisibility reason (for example excluded by `--release`, MR-JAR minimum layer is higher than the target release, JAR lacks `Multi-Release: true`, not visible in the platform API, or not found);
- `Shadowed:`: later candidate definitions that are shadowed (same-path entries appearing after the selected winner do not override it);
- `Partial project model:`: list of model gaps warning that the result may be incomplete.

`--format json` outputs the corresponding structured object with fields such as `query`, `module`, `target_release`, `platform_mode`, `winner`, `shadowed`, `invisibility`, and `completeness`.

### Search Order and MR-JAR Selection

Resolution inspects compiler search path roles from highest to lowest precedence:

1. `upgrade-module-path`;
2. Platform API / `boot-classpath` (depending on the `--release` or `--source/--target` platform API mode);
3. `module-path`;
4. The selected module's own compiled main output (`target/classes`, compile scope), when using a non-detached project view and the directory exists — placed before dependency class-path entries and skipped if the same resolved directory is already on the class path;
5. `class-path` (dependency entries).

Ordering within each search path role is strictly preserved, and directories and JARs may be interleaved. For Multi-Release JARs, the target release determines which layer is selected (JEP 238); if the queried class only exists in a higher layer than the target release, it is reported as invisible with the reason. `--source/--target` and `--release` differ in their platform API view: `--release N` uses the target version's standard library view, whereas `--source` / `--target` keeps the host JDK's API view; the effect is reflected in the `Platform:` line and invisibility reason.

For project views, `jux explain` checks the selected module's existing main output directory without building the project and does not scan test outputs. Selecting `--module` uses that module's own output; an unbuilt main output is skipped (and the query exits 1 if nothing else provides the class or member), and explicit `--classpath` uses a detached view that never injects module output. A same-named definition from a class-path dependency therefore appears under `Shadowed:` when the module's own class wins, and JSON `winner.origin` identifies the same module output directory.

When `--release N` selects the host JDK's historical signature archive (`Platform: --release N (ct.sym)`), the inspected classfile is a stub from that archive, so the `Found:` line includes its actual host stub version with the `host JDK ct.sym stub classfile` label; for example, JDK 25's `ct.sym` reports `69.0` even under `--release 17`.

### Exit Codes

- `0`: class/member is visible (`invisibility` is empty);
- `1`: class or member is not visible (an `invisibility` reason is present);
- `2`: error such as malformed query, invalid model, or archive read failure.

### Examples

```sh
$ jux explain java.lang.String
java.lang.String — module app, target Java 21
Platform: --release 21 (host jimage)     # When host JDK is 21; newer host JDKs show --release 21 (ct.sym)
Found: java.base (/path/to/jdk/lib/modules)
  java/lang/String — classfile 65.0, public final (flags 0x0031)
  #equals (Ljava/lang/Object;)Z — public (flags 0x0001)
  ...
```

```sh
$ jux explain java.sql.Connection --release 17 --add-modules java.sql
java.sql.Connection — module app, target Java 17
Platform: --release 17 (ct.sym)
Found: java.sql (/path/to/jdk/lib/ct.sym)
  java/sql/Connection — host JDK ct.sym stub classfile 69.0, public abstract (flags 0x0601)
  ...
```

```sh
$ jux explain org.slf4j.Logger --format json | jq .winner.origin
```

For statically discovered Maven/Gradle projects, the output lists `Partial project model` gaps; use `--sync` or an explicit `--project` to inspect a complete ordered view. A freshly initialized dependency-free native project with no `jux.lock` is complete and does not report a lockfile gap; missing JDKs, corrupt lockfiles, and actual model gaps remain visible. `jux explain` shares the same `CompilationView` and classpath ordering as `jux check` / `jux lsp`, so explanations match checker behavior.

## Recommended Troubleshooting Workflow

1. First confirm whether the model is complete: run `jux metadata --sync --output jux-project.json`, or inspect `completeness.gaps` with `jux explain --format json`;
2. Use `jux explain` to diagnose class origin, shadowing, and MR-JAR layer selection;
3. Use `JUX_TRACE_CHROME` to inspect command-level timings and `jux build --stats-json` to compare incremental build workload;
4. Use the repository's `divan` benchmarks for regression comparisons on pure-Rust hot paths.
