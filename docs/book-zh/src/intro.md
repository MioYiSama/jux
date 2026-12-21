# 简介

**jux** 是面向 Java 项目的原生工具链。它以一个 Rust 编写的单一可执行文件 `jux` 覆盖 Java 开发的主要环节：格式化、Lint、语义检查、项目与依赖管理、增量构建、测试执行、打包、JDK 管理、语言服务器、类来源解释与现有工具配置迁移。

## jux 解决什么问题

传统的 Java 工具链往往由多套独立工具拼装而成：构建交给 Maven 或 Gradle，格式化交给另一套工具，Lint 与类型检查又分别依赖不同进程，JDK 版本靠手工维护。jux 的设计目标是：

- **零侵入接入既有项目**：`jux fmt --check`、`jux lint` 与静态模式下的 `jux check` 不执行构建脚本、不启动 JVM，可直接在现有 Maven/Gradle 仓库与 CI 中使用。
- **声明式且确定性的原生项目**：使用 `jux.toml` 描述单个项目或 Workspace，使用 `jux.lock` 固定跨平台依赖与**有序**编译搜索路径。
- **保守可信的增量构建**：常驻编译服务 `jux-javacd`、基于文件指纹的增量扫描、公开 ABI 复用、注解处理器缓存策略与陈旧产物清理。
- **围绕单一项目模型协作**：`jux metadata` 导出版本化的 `jux-project.json`，`jux check`、`jux explain` 与 `jux lsp` 共享同一份编译视图，对不完整的模型诚实标记 `partial` 与缺口。
- **纯 Rust 热路径**：格式化、Lint、增量语义与语言服务器不引入 Tokio 或全局锁；只有真正需要网络或运行 Java 的命令才会启动相应进程。

## 命令一览

jux 提供 21 个顶层子命令：

| 领域 | 命令 |
| :--- | :--- |
| 项目与依赖 | `init`、`add`、`remove`、`lock`、`sync`、`tree`、`clean`、`pack` |
| 构建与运行 | `build`、`test`、`run`、`x`（别名 `juxx`）、`task` |
| 代码质量 | `fmt`、`lint`、`check` |
| 编辑器与诊断 | `lsp`、`explain`、`metadata` |
| 环境与迁移 | `jdk`、`migrate` |

每个命令的参数与退出码见 [CLI 参考](reference/cli.md)。

## 文档地图

- 初次使用：从[安装 jux](getting-started/install.md)与[五分钟快速上手](getting-started/quickstart.md)开始。
- JDK 与工具链：阅读 [JDK 管理与代理](getting-started/jdk-and-proxy.md)。
- 日常开发：[格式化与 Lint 检查](guides/formatting-and-linting.md)、[构建与测试](guides/build-and-test.md)、[单文件脚本](guides/scripts.md)、[LSP 与编辑器](guides/lsp-and-editors.md)、[性能剖析与 jux explain](guides/profiling-and-explain.md)。
- 存量项目：[从 Maven 迁移](migration/from-maven.md)、[Gradle 互操作](migration/gradle-interop.md)、[从 Checkstyle 与 EditorConfig 迁移](migration/from-checkstyle.md)。
- 协议与契约：[CLI 参考](reference/cli.md)、[`jux.toml` v1 规范](reference/jux-toml-v1.md)、[`jux.lock` v1 规范](reference/jux-lock-v1.md)、[`jux-project.json` v1 规范](reference/jux-project-json-v1.md)。
- AI 编程 Agent：运行 `npx skills add https://github.com/MioYiSama/jux --skill jux` 安装官方英文 `jux` Skill（源码位于 [`skills/jux/`](https://github.com/MioYiSama/jux/tree/main/skills/jux)）。

## 版本与兼容性

- jux 1.0 冻结三份公开协议：`jux.toml`、`jux.lock` 与 `jux-project.json` 的 v1 格式。
- 稳定的 Java 目标版本为 **Java 8–25**（`--release 8..=25`）。构建守护进程与测试启动器需要宿主机具备 **JDK 17+**；JEP 512 紧凑源文件脚本需要 **JDK 25+**。
- 基础的格式化检查与单文件 Lint 不需要 JDK。运行完整测试、对照外部 Maven/Gradle 导出器以及持续集成门禁时，推荐使用 **JDK 21**；Gradle 导出的门禁基线为 **Gradle 9.9.4**。Maven/Gradle 编译视图导出需要本机可用的对应构建工具（优先使用项目内的 `mvnw` / `gradlew` 包装器），而 `jux migrate --from maven` 直接解析 POM，不要求安装 Maven CLI。
- 架构设计文档描述的是长期设计蓝图，可能包含尚未实现的配置；本手册描述 jux 1.0 的对外行为与冻结协议。实际配置字段以 [参考](reference/jux-toml-v1.md) 为准。
