# JDK Management and Proxies

jux includes a built-in JDK manager (`jux jdk`) that can download, verify, install, switch, and adopt local JDKs, and uses hardlink proxies so commands like `java` and `javac` automatically run the toolchain selected by your project.

## `jux jdk` Subcommands

```text
jux jdk list [--available]
jux jdk install <SPEC>
jux jdk use <SPEC>
jux jdk pin <SPEC>
jux jdk path [<SPEC>]
jux jdk uninstall <SPEC>
jux jdk adopt [<PATH>]
jux jdk setup-proxies
```

| Subcommand | Behavior |
| :--- | :--- |
| `list` | List installed or adopted JDKs (prints `id` and install directory). Pass `--available` to list downloadable distributions, versions, and channels for the current platform. |
| `install <SPEC>` | Select the latest matching release from the index, stream-download and verify its SHA-256 checksum, extract it, atomically publish it to the data directory, and print the JDK home path. |
| `use <SPEC>` | Set the global default JDK by writing it to the global `config.toml`. |
| `pin <SPEC>` | Pin the toolchain in `[toolchain]` of the current directory's `jux.toml`. |
| `path [<SPEC>]` | Resolve the toolchain and print its `JAVA_HOME` path. If `auto_install = true` is set in the global config and the version is missing, it is installed on demand. |
| `uninstall <SPEC>` | Remove a JDK installed by jux, or remove the record of an adopted JDK (without deleting its original directory). |
| `adopt [<PATH>]` | Adopt an existing JDK without modifying its original installation. When a path is provided, adopt that JDK; when omitted, detect system JDKs—if exactly one is found, adopt it directly; if multiple are found, list them and error asking for an explicit path. |
| `setup-proxies` | Create Java tool proxies under the `bin/` directory of jux's data directory (see below) and print that directory path. |

`SPEC` is a toolchain selector; common forms include `21`, `temurin-21`, `25-ea`, `openjdk-25`, and `graalvm-21`. Vendors include `temurin`, `corretto`, `zulu`, `graalvm`, and `openjdk`; `any` matches any vendor. By default only GA (including LTS) releases are matched; the EA channel is only used when `-ea` is explicitly requested or `preview = true` is set in the manifest.

Managed archives cover macOS, Linux, and Windows on x86_64 and aarch64; run `jux jdk list --available` for the exact versions and vendors. Standard Linux archives do not include musl.

## Toolchain Resolution Precedence

Multiple commands (`build`, `run`, `test`, `check --jdk`, `explain --jdk`, `metadata --jdk`, `lsp --jdk`) and the proxy share the same resolution rules. From highest to lowest priority:

1. **Explicit selector**: `--jdk <SPEC>` on the command line, or a `+<SPEC>` argument in proxy mode (such as `java +25 -version`);
2. **Environment variable `JUX_JDK`**;
3. **Project declaration**: Search upward from the current directory; in each directory, check `jux.toml`'s `[toolchain]` (or `[workspace.toolchain]`) first, then `.java-version` and `.sdkmanrc` (`java=<spec>` line) in that directory. The declaration found in the nearest directory wins;
4. **Global default**: The default toolchain written to `config.toml` by `jux jdk use`.

Settings such as `release` in `[compile]` do not determine which JDK version is downloaded; the toolchain is determined by the selection chain above or by `[toolchain]`. In the manifest, `[toolchain]` accepts either a string shorthand (such as `toolchain = "temurin-21"`) or a table form; `java`, `jdk`, and `version` are aliases for the same selector, and at most one may be specified at a time. `preview = true` appends `-ea` to the selector (if not already present) and enables `--enable-preview` when compiling and running scripts.

Workspace members can use `[toolchain] workspace = true` to inherit the root manifest's `[workspace.toolchain]`; an error is reported if the root does not declare a toolchain. See the [`jux.toml` v1 Specification](../reference/jux-toml-v1.md) for details.

## Hardlink Proxies

Run:

```sh
jux jdk setup-proxies
```

This creates links in the `bin/` directory of jux's data directory pointing to the current `jux` executable (preferring hardlinks, falling back to symlinks or copies if unsupported) for the following tools:

```text
java  javac  jar  javadoc  jshell  jdeps  jcmd  jfr
javap jps  jstack jmap  jinfo  jstat  keytool  jlink
jmod  jpackage  serialver  rmiregistry  juxx
```

`juxx`, installed alongside them, is an alias for `jux x`. Put this `bin/` directory at the front of your `PATH` to take over Java commands:

```sh
export PATH="$(jux jdk setup-proxies):$PATH"
```

On Windows, add the printed directory to your `PATH`. The proxy never overwrites an unrelated file with the same name; if the target path already exists and is neither the same executable nor an identical copy, the command reports an error.

### Proxy Resolution Flow

When invoked as `java`, `javac`, or another proxied name, jux dispatches on `argv[0]` **before** entering `clap` argument parsing:

1. If the first argument starts with `+` (such as `+21`, `+temurin-21`, `+29-ea`), strip `+` and use it as the toolchain selector for this invocation;
2. Otherwise read `JUX_JDK`;
3. Otherwise search the project declaration chain (`jux.toml`, `.java-version`, `.sdkmanrc`);
4. Otherwise use the global default.

The proxy only resolves locally installed or adopted JDKs and **never installs from the network**; if none is found, it writes a diagnostic to stderr and exits with status 2. Once the target JDK is found, the proxy sets `JAVA_HOME` to that JDK's home directory and runs the corresponding tool directly:

- On macOS/Linux, it replaces the current process via `execve`, leaving no extra resident process, with transparent signal and exit behavior;
- On Windows, it forwards child console events and the exit code.

Because proxy dispatch occurs before `clap` parsing and trace initialization, proxy invocations themselves do not appear in `JUX_TRACE_CHROME` traces.

## Downloads, Mirrors, and Security

- **Mandatory SHA-256 verification**: Downloads are hashed while being written to disk. If the digest does not match the index record, installation is **immediately rejected** with no fallback to another mirror. Installation writes to a temporary directory first and publishes via an atomic `rename` on success; concurrent installs of the same JDK are coordinated by a cross-process lock so only one complete directory is published, and failures or interruptions never leave a partial directory that could be mistaken for a successful install.
- **Mainland China mirror**: For GA Temurin and OpenJDK builds, jux can prefer CERNET MirrorZ (`https://mirrors.cernet.edu.cn`) download paths when it detects a mainland China environment. If the mirror returns 403, 404, or a 5xx status, or fails to connect, jux falls back to the official upstream source; if the checksum mismatches, installation is rejected.
- **Mirror configuration**: The `JUX_JDK_MIRROR` environment variable takes precedence over `jdk_mirror` in the global `config.toml`:
  - `cernet`: Always use CERNET MirrorZ;
  - `upstream` / `off` / `none`: Disable mirroring and use upstream directly;
  - Any other non-empty string: Treated as a custom mirror base URL (using the same path concatenation as CERNET).
  Region detection only runs when no mirror is explicitly configured. By default it uses only local locale/timezone signals without making any network requests; if local signals are inconclusive, it falls back to upstream. Setting `JUX_JDK_REGION_PROBE=network` explicitly allows looking up the country code over the network (cached for 24 hours) when local signals are inconclusive to enable automatic mainland China mirroring, or you can set `JUX_JDK_MIRROR=cernet` / `upstream` directly.
- **Sparse index override**: `JUX_JDK_INDEX_URL` (takes precedence) or `jdk_index_url` in `config.toml` can specify a remote sparse index URL for internal enterprise distribution.
- **Auto-install**: Setting `auto_install = true` in the global `config.toml` allows commands that need to resolve a toolchain (such as `jux jdk path`, `build`, `test`, and `run`) to install the target JDK on demand when it is missing. `--offline` invocations and the proxy path never install from the network; proxies always use only locally installed or adopted JDKs.

## Adopt an Existing JDK

If you have already installed a JDK via a system package manager or enterprise mirror and do not want to download it again:

```sh
jux jdk adopt
# Or specify explicitly
jux jdk adopt /Library/Java/JavaVirtualMachines/temurin-21.jdk
```

`adopt` only records the JDK's home directory and version metadata (on macOS it automatically normalizes `Contents/Home`) and does not modify the original installation directory. You can then use it in `jux.toml`, `--jdk`, or via proxies just like a managed JDK.

## Next Steps

- Configure toolchain declarations: `[toolchain]` and `[workspace.toolchain]` in the [`jux.toml` v1 Specification](../reference/jux-toml-v1.md).
- View all JDK-related flags: [CLI Reference](../reference/cli.md).
