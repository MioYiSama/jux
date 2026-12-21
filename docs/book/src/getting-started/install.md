# Install jux

jux is distributed as a single executable for macOS, Linux, and Windows on both x86_64 and aarch64 architectures. Installing jux itself does not require Rust or a JDK; Rust is only needed when building jux from source.

## System Requirements

- **Rust**: Only required when building from source—Rust 1.88 or later (`rust-version = "1.88"`).
- **JDK**: `jux fmt` and single-file `jux lint` do not require a JDK; `jux jdk` itself does not require a preinstalled JDK either (it can download and install one). Building, testing, project-level checks, and external build system integration require a local JDK. JDK 21 is recommended, and jux can also download and manage JDKs for you (see [JDK Management and Proxies](jdk-and-proxy.md)).
- **External build tools**: Only required when explicitly passing `--sync` (Maven projects prefer `mvnw` in the repository; Gradle projects prefer `gradlew`; the Gradle export verification baseline is Gradle 9.9.4). `jux migrate --from maven` parses POM files directly and does not invoke the Maven CLI.

## Install via Script

The repository's `scripts/` directory provides cross-platform installation scripts. Each script downloads the release archive for the current platform and its `.sha256` checksum file from GitHub Releases (when `JUX_VERSION=latest`, it first selects the archive name for the current platform from `SHA256SUMS.txt`), verifies the SHA-256 checksum, and atomically replaces the `jux` executable in the installation directory.

### macOS and Linux (`scripts/install.sh`)

```sh
curl -fsSL https://raw.githubusercontent.com/MioYiSama/jux/main/scripts/install.sh | sh
```

You can also clone the repository and run it locally:

```sh
./scripts/install.sh
```

- Supported platforms: Linux and macOS on x86_64 and aarch64 (release archive: `jux-<version>-<target>.tar.gz`); requires `curl` or `wget`.
- Installs to `$HOME/.local/bin/jux` by default. You can customize this with environment variables:
  - `JUX_VERSION`: Version to install or `latest` (default: `latest`; `latest` selects the archive from the latest release's `SHA256SUMS.txt`);
  - `JUX_INSTALL_DIR`: Installation directory (default: `$HOME/.local/bin`);
  - `JUX_DOWNLOAD_BASE_URL`: Base URL for release downloads (default: `https://github.com/MioYiSama/jux/releases`).
- The script does not modify `PATH` automatically. If `$HOME/.local/bin` is not in your `PATH`, add it yourself and reopen your terminal:

```sh
export PATH="$HOME/.local/bin:$PATH"
```

### Windows (`scripts/install.ps1`)

Run in PowerShell:

```powershell
irm https://raw.githubusercontent.com/MioYiSama/jux/main/scripts/install.ps1 | iex
```

Or run from a local checkout:

```powershell
.\scripts\install.ps1
# Also add the install directory to the user PATH
.\scripts\install.ps1 -AddToPath
```

- Supported platforms: Windows on x86_64 and aarch64 (release archive: `jux-<version>-<target>.zip`).
- Installs to `$HOME\.local\bin\jux.exe` by default. Supports the same `JUX_VERSION`, `JUX_INSTALL_DIR`, and `JUX_DOWNLOAD_BASE_URL` environment variables as `install.sh`.
- When passed `-AddToPath` or when `JUX_ADD_TO_PATH=true` (`1` and `yes` are also accepted), the script writes the installation directory to the current user's `PATH` (it does not modify the system-wide `PATH`). If the current session does not refresh, reopen PowerShell.

## Homebrew / Scoop Templates

The `packaging/` directory maintains package manager templates for releases:

- `packaging/homebrew/jux.rb.tmpl`: Homebrew formula template referencing the macOS (x86_64 / aarch64) and Linux (x86_64 / aarch64) `.tar.gz` release archives and SHA-256 checksums;
- `packaging/scoop/jux.json.tmpl`: Scoop manifest template referencing the Windows x86_64 and aarch64 `.zip` release archives and SHA-256 checksums.

The release workflow renders these templates using `SHA256SUMS.txt` via `.github/scripts/render_pkg_manifests.py`. If you use a tap or bucket maintained from these templates, follow the corresponding repository's installation instructions, for example:

```sh
# Example: replace <tap> with the actual maintained Homebrew tap
brew install <tap>/jux
```

```powershell
# Example: replace <bucket> with the actual maintained Scoop bucket
scoop install jux
```

Refer to the repository's `packaging/` directory and release notes for the authoritative templates and distribution channels.

## Install from Cargo

With Rust 1.88+ installed, you can install directly from the repository:

```sh
cargo install --locked --path crates/jux_cli --bin jux
```

Or build only the release binary:

```sh
cargo build --locked --release -p jux_cli --bin jux
```

The artifact is `target/release/jux` (`target\release\jux.exe` on Windows). Copy it into any directory on your `PATH`.

> Building from source uses the repository's `Cargo.lock` (`--locked`) so dependency versions match CI. If you only need a temporary binary, you can also add the path to `target/release/jux` directly to your `PATH`.

## Verify the Installation

```sh
jux --version
jux --help
```

List all top-level subcommands:

```sh
jux --help
```

You can also verify the formatter without installing a JDK:

```sh
printf 'class A{int x=1;}\n' > A.java
jux fmt --check A.java
```

`jux fmt --check` exits with code 1 when reformatting is needed; run `jux fmt A.java` to write the formatted output.

## Data Directories and Configuration

jux follows operating system user directory conventions and can also be redirected globally using environment variables:

| Purpose | macOS / Linux | Windows |
| :--- | :--- | :--- |
| Data directory (managed JDKs, proxy links, etc.) | `${XDG_DATA_HOME:-~/.local/share}/jux` | `%LOCALAPPDATA%\jux` |
| Global config file (`config.toml`) | `${XDG_CONFIG_HOME:-~/.config}/jux/config.toml` | `%APPDATA%\jux\config.toml` |
| Cache directory (CAS, compile cache, metadata, etc.) | `${XDG_CACHE_HOME:-~/.cache}/jux` | `%LOCALAPPDATA%\jux\cache` |

Override environment variables:

- `JUX_HOME`: Use a unified jux root directory (containing `config.toml`, `cache/`, `jdks/`, `bin/`, etc.).
- `JUX_CACHE_DIR` (takes precedence) or `JUX_CACHE`: Override only the cache directory.
- `JUX_CONFIG_HOME`: Override the directory containing the repository credentials file `credentials.toml` (does not affect `config.toml`).

See the environment variables table in the [CLI Reference](../reference/cli.md) for details.

## Install the Agent Skill

To teach AI coding agents how to use `jux` (CLI flags, `jux.toml` v1 schema, lint rules, single-file scripts, migrations, and diagnostics), install the official English skill:

```sh
npx skills add https://github.com/MioYiSama/jux --skill jux
```

The skill files live in [`skills/jux/`](https://github.com/MioYiSama/jux/tree/main/skills/jux) in the repository.

## Upgrade and Uninstall

- **Upgrade**: Re-run the install script, or replace the existing `jux` binary with the newer version. If a project declares `toolchain.jux` in `jux.toml`, manifest parsing checks whether the current `jux` version satisfies the constraint; if not, it fails with a clear error prompting you to upgrade jux.
- **Uninstall**: Delete the `jux` executable; if you set up proxies, also remove jux's `bin` directory from your `PATH`. You can then delete the data, config, and cache directories listed above. Note that these directories contain JDKs managed by jux and dependency caches referenced by projects—confirm that no other projects need them before deleting.

Next steps: read the [5-Minute Quick Start](quickstart.md), or configure JDKs and command proxies first in [JDK Management and Proxies](jdk-and-proxy.md).
