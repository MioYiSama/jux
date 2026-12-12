# 01. 统一 CLI、声明式清单与外部协议规范

> 对应 Crate：`jux_cli`、`jux_manifest`、`jux_project`

本模块定义开发者与外部工具（IDE、CI、第三方构建系统）接触 `jux` 的所有显式契约：命令行交互体验、Hardlink Proxy 路由、`jux.toml` 声明式清单、`jux.lock` 确定性锁文件，以及 Build-to-IDE 边界协议 `jux-project.json`。

---

## 1. 统一 CLI 入口与命令体系

借鉴 `cargo`、`uv` 与 `vite-plus (vp)` 的收口哲学，`jux` 通过**单一原生二进制**覆盖 Java 开发全生命周期，同时支持作为多工具 Hardlink Proxy 零摩擦接管 JDK 可执行文件。

### 1.1 命令拓扑总览

> 以下为目标态设计，包含尚未实现的命令；当前可用命令与入门示例见[项目 README](../../README.md)。

| 命令组 | 核心子命令 | 功能定位 | 是否触发 JVM |
| :--- | :--- | :--- | :--- |
| **JDK 管理** | `jux jdk install / list / use / pin / uninstall / path` | 自动拉取、校验、切换本地 JDK 与预览通道 | 否 |
| **项目与依赖** | `jux init / new / add / remove / sync / lock / tree / outdated` | 声明式项目脚手架、PubGrub 依赖求解与锁文件同步 | 否 |
| **构建与执行** | `jux build / run / test / pack / clean / task <name>` | 增量编译（Compile Avoidance）、测试执行、Uber/Thin JAR 打包与 Workspace 任务编排 | 仅编译/运行时经 `jux-javacd` 或目标 JDK |
| **代码质量** | `jux fmt` / `jux lint` / `jux check` | 毫秒级格式化、Tier 1+2 静态检查、单次 Pass 融合类型检查与 `--fix` 自动修复 | 否 |
| **语言服务** | `jux lsp` | 启动标准 LSP JSON-RPC 服务（Stdio / Socket），无锁增量分析 | 否 |
| **临时工具** | `jux x <coord> [args...]`（别名 `juxx`） | 类似 `uvx`：在隔离 CAS 缓存中即拉即跑 Maven 发布的 Java CLI 工具，不污染项目依赖 | 仅目标工具运行时 |
| **互操作与迁移** | `jux metadata` / `jux explain` / `jux migrate` / `jux doctor` | 输出稳定 JSON 项目拓扑、解释类来源与版本选择原因、一键迁移 `pom.xml`/Checkstyle/GJF、环境自检 | 否 |

> **`jux check` 的设计定位**（借鉴 `vp check` 与 `oxlint --type-aware --type-check`）：在单条命令中按依赖顺序统一执行 **Format 校验 → Tier 1 语法 Lint → Single-Pass 类型检查 + Tier 2 类型感知 Lint**，成为本地提交前与 CI 流水线的标准质量门禁。

### 1.2 Hardlink Proxy 路由架构（借鉴 `rustup`）

运行 `jux jdk setup-proxies` 后，将命令输出的代理目录加入 `PATH` 最前方。目录默认在 XDG 或 Windows AppData 的 jux 数据目录中，详见[目录布局](04-jdk-pkg-and-build.md#12-安全下载原子安装与目录布局)。代理优先使用指向 `jux` 的硬链接；不支持时回退为符号链接或复制：

```text
代理目录/
├── java     -> hardlink to jux
├── javac    -> hardlink to jux
├── jar      -> hardlink to jux
├── javadoc  -> hardlink to jux
├── jshell   -> hardlink to jux
├── jdeps    -> hardlink to jux
├── jcmd     -> hardlink to jux
└── jfr      -> hardlink to jux
```

#### Proxy 解析优先级链（确定性、无副作用）

当通过 `argv[0]`（如 `java` 或 `javac`）触发 Proxy 模式时，`jux` 按以下严格优先级解析目标 JDK：

```mermaid
flowchart LR
    A["argv[0] = java / javac / ..."] --> B{"1. 首个参数 +spec?"}
    B -- 是 --> P1["剥离 +25 / +29-ea / +temurin-21"]
    B -- 否 --> C{"2. 环境变量 JUX_JDK?"}
    C -- 是 --> P2["使用 JUX_JDK 指定规范"]
    C -- 否 --> D{"3. 目录向上查找配置文件"}
    D -- "jux.toml [toolchain]" --> P3["读取 toolchain.java + vendor"]
    D -- ".java-version / .sdkmanrc" --> P4["兼容读取存量版本声明"]
    D -- 未找到 --> E["4. 全局默认 (config.toml)"]
    P1 --> F["定位本地 JDK 路径"]
    P2 --> F
    P3 --> F
    P4 --> F
    E --> F
    F --> G{"本地已安装?"}
    G -- 否 --> H["按配置自动拉取或提示安装"]
    G -- 是 --> I["Unix: execve 零开销替换进程 / Windows: 透传子进程与信号"]
    H --> I
```

- **零额外驻留开销**：在 macOS/Linux 上使用 `execv`/`execve` 直接替换当前进程映像（PID 不变、信号语义 100% 透明）；`argv[0]` 分发逻辑在进入主 CLI 参数解析器（`clap`）之前执行，冷启动耗时 `< 2ms`。
- **工具链自版本锁定（借鉴 `vite-plus`）**：若 `jux.toml` 声明 `[toolchain] jux = "0.8"`，全局 `jux` 会透明委托给缓存中对应版本的 `jux` 二进制，确保全团队与 CI 行为一致。

### 1.3 单文件紧凑 Java 脚本支持（JEP 512 + PEP 723 启示）

面向 Java 25/29 的紧凑源文件（Compact Source Files & Instance Main Methods，JEP 512），`jux run Script.java` 原生支持在文件顶部声明零配置文件的内联元数据块（基于合法 Java 行注释，完全不破坏 `javac` 兼容性）：

```java
/// jux
/// java = "29"
/// dependencies = [
///     "com.fasterxml.jackson.core:jackson-databind:2.18.2",
///     "org.slf4j:slf4j-simple:2.0.16",
/// ]
///

import com.fasterxml.jackson.databind.ObjectMapper;

void main() throws Exception {
    var mapper = new ObjectMapper();
    IO.println(mapper.writeValueAsString(java.util.Map.of("tool", "jux")));
}
```

`jux` 静态解析该注释块，通过 CAS 缓存瞬时装配 Classpath 并运行，无需创建任何项目目录或 `pom.xml`。

---

## 2. `jux.toml` 声明式清单规范（Single Source of Truth）

`jux.toml` 采用纯声明式 TOML，覆盖单个项目与多模块 Workspace，**解析耗时控制在亚毫秒级且绝不执行任意代码**。

### 2.1 单项目完整 Schema 示例

```toml
[package]
group = "com.acme"
name = "order-service"
version = "1.2.0"
description = "High-throughput order processing service"
license = "Apache-2.0"
# 可选: 指定可执行入口主类 (用于 jux run / jux pack)
main = "com.acme.order.Application"

[toolchain]
# 目标 JDK 版本（支持 LTS / 具体版本 / 预览通道）
java = "29"
# 可选发行商偏好: "temurin" | "corretto" | "zulu" | "graalvm" | "openjdk" | "any"
vendor = "temurin"
# 可选: 启用预览特性 (如 Valhalla 预览期间)
preview = false
# 可选: 锁定 jux 自身版本范围
jux = ">=0.4, <0.5"

[compile]
# 对应 javac --release，默认继承 toolchain.java
release = "29"
encoding = "UTF-8"
# 显式开启 -parameters 以便反射与框架获取参数名
parameters = true
# 显式附加编译器标志（白名单审计，纳入构建缓存键）
args = ["-Xlint:all", "-Werror"]

[dependencies]
# 紧凑写法: "group:artifact" = "version-req"
"org.slf4j:slf4j-api" = "2.0.16"
"com.google.guava:guava" = "^33.3.0-jre"
# 结构化写法: 支持 classifier / exclusions / optional / runtime-only
"io.netty:netty-transport-native-epoll" = { version = "4.1.115.Final", classifier = "linux-x86_64" }
"org.springframework.boot:spring-boot-starter-web" = { version = "3.4.0", exclusions = ["org.springframework.boot:spring-boot-starter-tomcat"] }
# BOM 导入（统一约束传递版本，类似 Maven import scope）
[boms]
"org.springframework.boot:spring-boot-dependencies" = "3.4.0"

[runtime-dependencies]
"ch.qos.logback:logback-classic" = "1.5.12"

[test-dependencies]
"org.junit.jupiter:junit-jupiter" = "5.11.3"
"org.assertj:assertj-core" = "3.26.3"

[annotation-processors]
# 传统 APT 显式声明并独立隔离于主编译 Classpath
"org.mapstruct:mapstruct-processor" = "1.6.3"
# Lombok 声明：同时激活 jux 语义内核的原生虚拟成员合成
"org.projectlombok:lombok" = "1.18.36"

[sources]
# 默认遵循标准目录约定（零配置即可省略）
main = ["src/main/java"]
resources = ["src/main/resources"]
test = ["src/test/java"]
test-resources = ["src/test/resources"]

[fmt]
style = "google"              # "google" | "palantir" | "standard"
line-width = 100
indent-width = 2
import-order = ["java", "javax", "jakarta", "*", "static"]
# 注意：纯格式化器只做语法级 Import 排序/分组，绝不默认删除“未使用导入”
# 证明导入是否真正无用（如通配符遮蔽、Javadoc {@link}、静态导入）属于语义分析范畴，归口于 [lint] / `jux check --fix`

[lint]
preset = "recommended"        # "minimal" | "recommended" | "strict"
select = ["correctness", "valhalla", "nullness", "performance"]
ignore = ["style/missing-javadoc"]
# 针对高价值规则精细调整级别
[lint.rules]
"valhalla/identity-lock-on-value-class" = "error"
"nullness/nullable-dereference" = "error"
"correctness/unclosed-resource" = "warn"

[tasks.verify]
# 声明式缓存感知任务 (借鉴 Vite Task)
depends = ["check", "test"]
inputs = ["src/**/*.java", "jux.toml"]
outputs = ["target/reports/**"]
run = "jux test --coverage"
```

### 2.2 Workspace 多模块拓扑规范

借鉴 `Cargo.toml` Workspace 哲学：根 `jux.toml` 定义成员列表、共享依赖版本与统一工具链，整个 Workspace 根部维护**唯一一份 `jux.lock`**，但**坚决避免 Cargo 式 Feature Unification 传染问题**——每个子模块拥有精确独立的编译 Classpath。

```toml
[workspace]
members = ["modules/*"]
exclude = ["modules/legacy-sandbox"]
resolver = "pubgrub"          # "pubgrub" (默认) | "maven-compat"

[workspace.toolchain]
java = "29"
vendor = "temurin"

[workspace.boms]
"org.junit:junit-bom" = "5.11.3"

[workspace.dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"com.acme:common-core" = { path = "modules/common-core" }

[workspace.lint]
preset = "strict"
```

子模块 `modules/order-service/jux.toml` 通过 `{ workspace = true }` 继承根配置与依赖版本，无需重复维护版本号，且模块间依赖通过 `path` 形成显式无环 DAG。

### 2.3 仓库与凭证配置（绝不写入项目 `jux.toml`）

私有 Maven 仓库 URL 可在 `jux.toml` 的 `[[repositories]]` 声明，但**认证凭证严禁进入版本控制**，统一从以下渠道读取：

1. 环境变量：`JUX_REPO_<ID>_TOKEN` / `JUX_REPO_<ID>_USERNAME` + `JUX_REPO_<ID>_PASSWORD`
2. 用户级配置：`$JUX_CONFIG_HOME/credentials.toml`（权限强制校验 `0600`）
3. 存量兼容：只读回退解析 `~/.m2/settings.xml` 中的 `<mirrors>` 与 `<servers>`

---

## 3. `jux.lock` 确定性跨平台锁文件规范

`jux.lock` 彻底终结 Maven 依赖非确定性与环境漂移问题。应用项目与 Workspace 根目录必须提交 `jux.lock`。

### 3.1 设计原则

1. **全平台单锁文件**：包含多平台 Classifier（如 `linux-x86_64`、`osx-aarch_64`、`windows-x86_64`）的条件 Artifact 条目，同一份锁文件在 macOS / Linux / Windows / CI 上无需重新求解。
2. **强完整性校验**：每个下载单元记录精确的 `sha256` 校验和与文件字节长度，下载解压前强制验证，防御供应链篡改。
3. **Git Diff 友好与搜索路径保序分离**：锁文件中的 `[[package]]` 包目录数组按规范词典序排列以减少多人合并冲突；但**实际编译器看到的 `--class-path` / `--module-path` 搜索路径顺序**由显式有序列表或确定性规则派生并记录于 `CompilationView`，绝不把有序搜索路径当作无序集合随意重排（详见 [00-core-contracts.md](./00-core-contracts.md)）。
4. **可审计依赖图**：显式记录每个节点的 `dependencies` 边，支持离线 `jux tree`、漏洞扫描与 SBOM（CycloneDX / SPDX）一键导出。

### 3.2 `jux.lock` 结构示例

```toml
# This file is automatically @generated by jux.
# It is not intended for manual editing.
version = 1
resolver = "pubgrub"
manifest-hash = "sha256:9f84c2..."

[[package]]
id = "org.slf4j:slf4j-api:2.0.16"
group = "org.slf4j"
artifact = "slf4j-api"
version = "2.0.16"
source = "registry+https://repo1.maven.org/maven2"
artifacts = [
  { ext = "jar", sha256 = "024279...", size = 69412 },
  { ext = "jar", classifier = "sources", sha256 = "8b1e21...", size = 84102, optional = true },
]
dependencies = []

[[package]]
id = "io.netty:netty-transport-native-epoll:4.1.115.Final"
group = "io.netty"
artifact = "netty-transport-native-epoll"
version = "4.1.115.Final"
source = "registry+https://repo1.maven.org/maven2"
artifacts = [
  { ext = "jar", sha256 = "a12bc9...", size = 148204 },
  { ext = "jar", classifier = "linux-x86_64", os = "linux", arch = "x86_64", sha256 = "77de10...", size = 41288 },
  { ext = "jar", classifier = "linux-aarch_64", os = "linux", arch = "aarch64", sha256 = "31fe90...", size = 40912 },
]
dependencies = [
  "io.netty:netty-common:4.1.115.Final",
  "io.netty:netty-transport:4.1.115.Final",
]
```

---

## 4. Build-to-IDE 边界协议：`jux metadata` 与 `jux-project.json`

汲取 Rust（`cargo metadata` + `rust-project.json`）与 Roslyn（`Workspace` 抽象）的成功经验，**`jux` 的语义内核（`jux_db` / `jux_sema` / `jux_lsp`）永远不直接解析 `jux.toml`、`pom.xml` 或 `build.gradle`**，而是统一消费抽象的 `ProjectModel`。

### 4.1 多构建系统发现与适配流程

```mermaid
flowchart TD
    Root["工作区根目录"] --> Check{"探测项目模型来源 (按优先级)"}
    Check -- "1. jux-project.json 存在" --> Direct["直接加载 (Bazel / Buck2 / 自定义构建系统逃生舱)"]
    Check -- "2. jux.toml 存在" --> Native["jux_manifest + jux_resolver 生成 ProjectModel"]
    Check -- "3. pom.xml 存在" --> MavenAdapter["jux_project 内置轻量 Maven 适配器 (纯 Rust 毫秒级解析)"]
    Check -- "4. build.gradle(.kts) 存在" --> GradleAdapter["静态轻量解析 + 可选 BSP / 导出脚本桥接"]
    Check -- "5. 零配置文件 (.java 散文件)" --> Detached["Detached Workspace (使用默认 JDK + 内联脚本头)"]

    Direct --> Model["不可变 ProjectModel 快照"]
    Native --> Model
    MavenAdapter --> Model
    GradleAdapter --> Model
    Detached --> Model

    Model --> Salsa["注入 jux_db (Salsa Input: Crate/Module Graph)"]
```

### 4.2 `jux-project.json` 核心契约 Schema

> 以下格式 1 为目标态设计，当前仅支持实验性格式 0；可运行用法见[项目 README](../../README.md)。

`jux metadata --format-version 1` 与手工/Bazel 生成的 `jux-project.json` 共用同一份严格版本化的 JSON Schema：

```json
{
  "schema_version": 1,
  "workspace_root": "/abs/path/to/repo",
  "completeness": {
    "status": "complete",
    "gaps": []
  },
  "jdks": {
    "jdk-25": {
      "home": "/Users/dev/.jux/jdks/temurin-25.0.1",
      "major": 25,
      "jimage": "/Users/dev/.jux/jdks/temurin-25.0.1/lib/modules",
      "ct_sym": "/Users/dev/.jux/jdks/temurin-25.0.1/lib/ct.sym",
      "src_zip": "/Users/dev/.jux/jdks/temurin-25.0.1/lib/src.zip"
    }
  },
  "modules": [
    {
      "id": "com.acme:order-service",
      "root": "/abs/path/to/repo/modules/order-service",
      "jdk": "jdk-25",
      "language_level": {
        "source": 8,
        "target": 8,
        "platform_api": { "kind": "release", "release": 8 },
        "spec_channel": "stable"
      },
      "source_roots": [
        { "path": "src/main/java", "kind": "main" },
        { "path": "src/test/java", "kind": "test" },
        { "path": "target/jux/generated-sources/apt", "kind": "generated" }
      ],
      "ordered_classpath": [
        {
          "kind": "external_jar",
          "jar": "/Users/dev/.jux/cache/cas/sha256/02/024279....jar",
          "logical_filename": "slf4j-api-2.0.16.jar",
          "sources_jar": "/Users/dev/.jux/cache/cas/sha256/8b/8b1e21....jar",
          "scope": "compile",
          "coordinates": "org.slf4j:slf4j-api:2.0.16"
        },
        {
          "kind": "module_output",
          "module_id": "com.acme:common-core",
          "classes_dir": "/abs/path/to/repo/modules/common-core/target/classes",
          "scope": "compile"
        }
      ],
      "ordered_modulepath": [],
      "augmentations": {
        "lombok": { "enabled": true, "version": "1.18.36", "config_files": ["lombok.config"] },
        "nullness_default": "unspecified"
      }
    }
  ]
}
```

> **完整性诚实原则**：当外部构建适配器（如 Maven/Gradle）检测到无法静态求值的动态代码生成或插件（例如动态添加源码根的插件）时，必须将 `completeness.status` 置为 `"partial"` 并在 `gaps` 中列出明确原因，而不是输出一份看似权威、实则残缺的模型导致编辑器满屏误报。

> **架构红利**：这套 JSON 契约让大型企业即便使用 Bazel / Buck2 / 内部自研构建系统，也只需编写几十行 Starlark 规则导出 `jux-project.json`，即可立刻享受 `jux lsp` 与 `jux check` 的全部增量能力。
