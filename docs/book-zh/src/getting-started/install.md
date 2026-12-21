# 安装 jux

jux 以单一可执行文件发布，支持 macOS、Linux 与 Windows，以及 x86_64 和 aarch64 架构。安装 jux 本身不需要 Rust 或 JDK；只有从源码构建 jux 时才需要 Rust。

## 系统要求

- **Rust**：仅从源码构建时需要 Rust 1.88 或更高版本（`rust-version = "1.88"`）。
- **JDK**：`jux fmt` 与单文件 `jux lint` 不需要 JDK；`jux jdk` 自身也不需要预装 JDK（可下载安装）。构建、测试、项目级检查以及外部构建系统对接需要本机 JDK；推荐 JDK 21，jux 也可以自行下载和管理 JDK（见 [JDK 管理与代理](jdk-and-proxy.md)）。
- **外部构建工具**：仅在显式使用 `--sync` 时才需要对应构建工具（Maven 项目优先使用仓库中的 `mvnw`，Gradle 项目优先使用 `gradlew`；Gradle 导出的验证基线为 Gradle 9.9.4）。`jux migrate --from maven` 直接解析 POM，不调用 Maven CLI。

## 使用安装脚本

仓库的 `scripts/` 目录提供跨平台安装脚本。脚本会从 GitHub Releases 下载对应平台的发布归档及其 `.sha256` 校验文件（`JUX_VERSION=latest` 时先从 `SHA256SUMS.txt` 选出当前平台的归档名），比对 SHA-256 通过后以原子方式替换安装目录中的 `jux` 可执行文件。

### macOS 与 Linux（`scripts/install.sh`）

```sh
curl -fsSL https://raw.githubusercontent.com/MioYiSama/jux/main/scripts/install.sh | sh
```

也可以克隆仓库后在本地执行：

```sh
./scripts/install.sh
```

- 支持的平台：Linux / macOS 的 x86_64 与 aarch64（发布归档为 `jux-<version>-<target>.tar.gz`）；需要 `curl` 或 `wget`。
- 默认安装到 `$HOME/.local/bin/jux`。可以通过环境变量调整：
  - `JUX_VERSION`：要安装的版本号或 `latest`（默认 `latest`；`latest` 从最新 release 的 `SHA256SUMS.txt` 选择归档）；
  - `JUX_INSTALL_DIR`：安装目录（默认 `$HOME/.local/bin`）；
  - `JUX_DOWNLOAD_BASE_URL`：发布下载基础地址（默认 `https://github.com/MioYiSama/jux/releases`）。
- 脚本不会自动修改 `PATH`。如果 `$HOME/.local/bin` 不在 `PATH` 中，请自行将其加入并重新打开终端：

```sh
export PATH="$HOME/.local/bin:$PATH"
```

### Windows（`scripts/install.ps1`）

在 PowerShell 中执行：

```powershell
irm https://raw.githubusercontent.com/MioYiSama/jux/main/scripts/install.ps1 | iex
```

或者从本地检出运行：

```powershell
.\scripts\install.ps1
# 同时把安装目录加入用户 PATH
.\scripts\install.ps1 -AddToPath
```

- 支持的平台：x86_64 与 aarch64 Windows（发布归档为 `jux-<version>-<target>.zip`）。
- 默认安装到 `$HOME\.local\bin\jux.exe`。支持与 `install.sh` 相同的 `JUX_VERSION`、`JUX_INSTALL_DIR`、`JUX_DOWNLOAD_BASE_URL` 环境变量。
- 传入 `-AddToPath` 或设置 `JUX_ADD_TO_PATH=true`（也接受 `1`、`yes`）时，脚本会把安装目录写入当前用户的 `PATH`（不会修改系统级 `PATH`）。若未刷新当前会话，请重新打开 PowerShell。

## 使用 Homebrew / Scoop 模板

`packaging/` 目录维护发布用的包管理模板：

- `packaging/homebrew/jux.rb.tmpl`：Homebrew formula 模板，引用 macOS（x86_64 / aarch64）与 Linux（x86_64 / aarch64）的 `.tar.gz` 发布归档及 SHA-256；
- `packaging/scoop/jux.json.tmpl`：Scoop manifest 模板，引用 Windows x86_64 与 aarch64 的 `.zip` 发布归档及 SHA-256。

发布流程通过 `.github/scripts/render_pkg_manifests.py` 使用 `SHA256SUMS.txt` 渲染这些模板。若你使用基于模板维护的 tap 或 bucket，可按对应仓库的说明安装，例如：

```sh
# 示例：将 <tap> 替换为实际维护的 Homebrew tap
brew install <tap>/jux
```

```powershell
# 示例：将 <bucket> 替换为实际维护的 Scoop bucket
scoop install jux
```

模板与安装渠道以仓库 `packaging/` 目录及发布说明为准。

## 从 Cargo 安装

安装了 Rust 1.88+ 后，可以从仓库直接安装：

```sh
cargo install --locked --path crates/jux_cli --bin jux
```

或者只构建发布二进制：

```sh
cargo build --locked --release -p jux_cli --bin jux
```

产物为 `target/release/jux`（Windows 上为 `target\release\jux.exe`）。将产物复制到 `PATH` 中的任意目录即可。

> 从源码构建使用仓库的 `Cargo.lock`（`--locked`），确保依赖版本与 CI 一致。若只需要一个临时二进制，也可以直接把 `target/release/jux` 的路径加入 `PATH`。

## 验证安装

```sh
jux --version
jux --help
```

查看所有顶层子命令：

```sh
jux --help
```

不安装 JDK 也可以先验证格式化器：

```sh
printf 'class A{int x=1;}\n' > A.java
jux fmt --check A.java
```

`jux fmt --check` 发现需要重新排版时返回退出码 1；执行 `jux fmt A.java` 即可写入格式化结果。

## 数据目录与配置

jux 遵循操作系统的用户目录约定，也可以用环境变量整体重定向：

| 用途 | macOS / Linux | Windows |
| :--- | :--- | :--- |
| 数据目录（受管 JDK、代理链接等） | `${XDG_DATA_HOME:-~/.local/share}/jux` | `%LOCALAPPDATA%\jux` |
| 全局配置文件（`config.toml`） | `${XDG_CONFIG_HOME:-~/.config}/jux/config.toml` | `%APPDATA%\jux\config.toml` |
| 缓存目录（CAS、编译缓存、元数据等） | `${XDG_CACHE_HOME:-~/.cache}/jux` | `%LOCALAPPDATA%\jux\cache` |

可覆盖的环境变量：

- `JUX_HOME`：使用统一的 jux 根目录（其中包含 `config.toml`、`cache/`、`jdks/`、`bin/` 等）。
- `JUX_CACHE_DIR`（优先）或 `JUX_CACHE`：单独覆盖缓存目录。
- `JUX_CONFIG_HOME`：覆盖仓库凭据文件 `credentials.toml` 所在目录（不影响 `config.toml`）。

详见 [CLI 参考](../reference/cli.md) 中的环境变量表。

## 安装 Agent Skill

如需让 AI 编程 Agent 掌握 `jux` 的用法（CLI 参数、`jux.toml` v1 规范、Lint 规则、单文件脚本、迁移与诊断），可以安装官方英文 Skill：

```sh
npx skills add https://github.com/MioYiSama/jux --skill jux
```

Skill 源码位于仓库的 [`skills/jux/`](https://github.com/MioYiSama/jux/tree/main/skills/jux) 目录。

## 升级与卸载

- **升级**：重新运行安装脚本，或用新版本的二进制替换现有 `jux`。项目若在 `jux.toml` 中声明了 `toolchain.jux`，清单解析阶段会检查当前 `jux` 版本是否满足约束；不满足时会明确报错，提示升级 jux。
- **卸载**：删除 `jux` 可执行文件；若使用过代理，还要从 `PATH` 中移除 jux 的 `bin` 目录。随后可以删除上表中的数据、配置与缓存目录。注意这些目录中包含由 jux 管理的 JDK 与已被项目引用的依赖缓存，删除前请确认其他项目不再使用。

下一步：阅读[五分钟快速上手](quickstart.md)，或先配置 JDK 与命令代理：[JDK 管理与代理](jdk-and-proxy.md)。
