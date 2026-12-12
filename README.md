# jux

jux 是面向 Java 项目的原生工具链。当前提供 `fmt`、`lint`、`migrate`、`jdk`、`metadata` 和 `explain` 六个顶层命令；完整规划见 [路线图](docs/ROADMAP.md)。

## 构建

需要 Rust 1.88 或更高版本。从仓库根目录构建：

```sh
cargo build --locked --release -p jux_cli --bin jux
```

产物位于 `target/release/jux`；Windows 上为 `target/release/jux.exe`。下面以 `jux` 表示该可执行文件，可将其所在目录加入 `PATH`。

## 入门

在包含 Java 文件的目录执行：

```sh
jux fmt --check A.java
jux lint --format json A.java
jux metadata --format-version 0
```

`fmt --check` 只检查格式，不修改文件；需要调整时返回非零状态。`lint` 默认只报告诊断，`--fix` 会写入修复。`metadata` 输出实验性的 `jux-project.json` v0 编译视图，当前只接受格式版本 0，不是已冻结的稳定接口。显式指定 `--sync` 会执行外部构建工具以导出编译视图；不指定时不会执行外部构建。

基本的格式检查和单文件 lint 不需要 JDK。运行完整测试及外部构建导出器对照则需要 JDK 21（`JAVA_HOME` 与 `PATH` 指向同一套 JDK）、Gradle 8.14.3 和 Maven。

## JDK 管理

受管 JDK 归档覆盖 macOS、Linux 和 Windows 的 x86_64 与 aarch64；具体版本和发行商以当前平台可用列表为准。标准 Linux 归档不含 musl。已有 JDK 可通过 `jux jdk adopt` 接纳而不修改原安装；传入路径可指定 JDK，省略路径则自动检测。可用子命令和参数见 `jux jdk --help`。
