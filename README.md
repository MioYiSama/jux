# jux

jux 是面向 Java 项目的原生工具链。除了 `fmt`、`lint`、`jdk`、`metadata` 和 `explain`，它还可通过 `jux.toml` 管理依赖、编译和运行测试。完整规划见 [路线图](docs/ROADMAP.md)，完整中文文档站见 [mdBook 文档](https://mioyisama.github.io/jux/)（源码位于 [`book/`](book/)）。

## 构建

需要 Rust 1.88 或更高版本。从仓库根目录构建：

```sh
cargo build --locked --release -p jux_cli --bin jux
```

产物位于 `target/release/jux`；Windows 上为 `target/release/jux.exe`。下面以 `jux` 表示该可执行文件，可将其所在目录加入 `PATH`。

也可以直接使用安装脚本（Linux / macOS / Windows x86_64 与 aarch64）：

```sh
curl -sSf https://raw.githubusercontent.com/MioYiSama/jux/main/scripts/install.sh | sh
```

```powershell
irm https://raw.githubusercontent.com/MioYiSama/jux/main/scripts/install.ps1 | iex
```

安装脚本支持 `JUX_VERSION`、`JUX_INSTALL_DIR` 与 `JUX_DOWNLOAD_BASE_URL`；Homebrew / Scoop 清单模板位于 `packaging/`。

## 入门

在包含 Java 文件的目录执行：

```sh
jux fmt --check A.java
jux lint --format json A.java
jux check --fmt A.java
jux metadata
```

`jux check` 在语法检查和单文件 lint 之外，还会根据项目的源码和类路径检查类型、空值与资源使用。省略路径时检查项目源码根；`--fmt` 同时检查格式，`--fix` 写入安全修复，`--fmt --fix` 在修复后排版。`--unsafe-fixes` 允许可能改变行为的修改。检查错误、格式不符或 `--deny-warnings` 下的警告返回 1，配置和工具错误返回 2。

默认不运行构建工具。外部依赖不完整时，部分符号无法验证；可用 `--classpath` 指定搜索路径，或在信任项目构建脚本时运行 `jux check --sync`。`--release` 选择目标版本的标准库，`--source` 和 `--target` 则保留本机 JDK 的 API 视图。

`fmt --check` 只检查格式，不修改文件；需要调整时返回非零状态。`lint` 默认只报告诊断，`--fix` 会写入修复。`metadata` 默认输出已随 1.0 冻结的 `jux-project.json` v1 编译视图；旧消费者可显式传入 `--format-version 0` 获取 v0 投影（1.x 兼容，计划在 2.0 移除）。对 Maven 或 Gradle 项目，显式指定 `--sync` 会执行相应构建工具以导出编译视图；对原生项目，`--sync` 解析 `jux.toml` 并填充依赖缓存。不指定时，原生项目仅读取本地锁文件和缓存。

基本的格式检查和单文件 lint 不需要 JDK。运行完整测试及外部构建导出器对照则需要 JDK 21（`JAVA_HOME` 与 `PATH` 指向同一套 JDK）、Gradle 9.9.4 和 Maven。

## 编辑器与语言服务

将 `jux` 加入 `PATH`，按 [VS Code](editors/vscode/README.md)、[Zed](editors/zed/README.md) 或 [Neovim](editors/neovim/README.md) 的说明安装扩展。其他 LSP 客户端将 Java 启动命令设为 `jux lsp --stdio`，以工作区目录为根。也可以用 `--listen 127.0.0.1:9257` 或 `--connect 127.0.0.1:9257` 调试单个客户端；TCP 连接没有身份认证，只应在可信环境使用。

服务端自动识别 `jux.toml`、Maven 和 Gradle 项目；用 `--project path/to/jux-project.json` 指定导出的模型，用 `--jdk` 选择工具链。默认只做静态发现。**仅在信任项目时**运行 `jux.syncProject` 或启用 `--auto-sync`，因为同步可以执行项目的构建脚本。构建文件变更会触发重载；重载失败时保留未保存的编辑，并暂停全局改写。

语法诊断和大纲先可用，随后是类型检查、补全、悬停和跳转。全局索引完成后才可查找引用；重命名还要求项目模型完整。打开的文档按版本校验。涉及未打开文件时，客户端必须支持修改确认；VS Code 和 Neovim 还会校验磁盘内容的 SHA-256。校验和实际写入不是原子操作，确认预览期间请避免同时修改文件。Zed 扩展不能拦截写入进行摘要校验。

## 构建与依赖管理

在项目根目录创建 `jux.toml`，例如以下不含外部依赖的配置：

```toml
[package]
name = "example"

[compile]
release = "17"

[lint]
preset = "minimal"

[lint.rules]
"suspicious/lowercase-long-suffix" = "error"
```

源码默认位于 `src/main/java`，测试位于 `src/test/java`。在项目根目录运行 `jux check` 检查本地源码，或运行 `jux check --fix` 写入安全修复；这个示例不需要联网解析依赖。对于有外部依赖的原生项目，`jux sync` 会联网解析依赖并填充缓存。[声明式清单规范](docs/architecture/01-cli-and-manifest.md#2-juxtoml-声明式清单规范single-source-of-truth) 是架构设计目标，包含尚未实现的配置，并非当前版本的配置参考；当前版本实际支持的配置项见[当前版本 `jux.toml` 配置参考](docs/manifest-reference.md)。

已有 Maven 项目可先预览迁移：

```sh
jux migrate --from maven --dry-run
jux migrate --from maven
jux lock
jux tree --scope runtime
jux build --locked
jux test --locked --format json
```

迁移会报告无法直接转换的 Maven 插件和带过滤规则或重映射路径的资源目录；这些配置需要手工迁移。迁移会按当前主机选择依赖，并提示受条件 profile 影响的配置，请手工检查其他目标平台的依赖选择。提交 `jux.lock` 以固定版本、校验和和搜索路径顺序。若 POM 按 OS 或架构选择依赖，锁文件会分别记录 Linux、macOS 和 Windows 的 x86_64 / aarch64 搜索路径。`jux sync --locked` 按锁文件填充缓存，`jux build --locked --offline` 只使用本地数据。`jux test` 默认每次运行测试；只有 `[test] pure = true` 且显式传入 `--cache` 时才可复用通过结果。`jux task --list` 显示已声明任务，`jux clean` 删除项目内的受管构建产物。

用 `jux run --main com.example.App -- arg` 启动项目，或用 `jux run Script.java arg` 运行带 `/// jux` 依赖头的单文件脚本。`jux x group:artifact:version arg` 解析 Maven 应用及其运行期传递依赖，可用 `--resolver maven-compat` 采用 Maven 的版本调解规则；`jux jdk setup-proxies` 同时安装可直接调用的 `juxx` 别名。

## JDK 管理

受管 JDK 归档覆盖 macOS、Linux 和 Windows 的 x86_64 与 aarch64；具体版本和发行商以当前平台可用列表为准。标准 Linux 归档不含 musl。已有 JDK 可通过 `jux jdk adopt` 接纳而不修改原安装；传入路径可指定 JDK，省略路径则自动检测。可用子命令和参数见 `jux jdk --help`。

## 许可证

本项目以 [Apache License 2.0](LICENSE-APACHE) 或 [MIT License](LICENSE-MIT) 双重许可，使用时可任选其一（SPDX：`Apache-2.0 OR MIT`）。
