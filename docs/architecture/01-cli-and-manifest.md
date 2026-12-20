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
- **工具链版本门禁（v1 冻结）**：若 `jux.toml` 或 `[workspace.toolchain]` 声明 `jux = "^1.0"` / `">=1.0, <2.0"`，`jux` 在清单解析期（`Manifest::from_toml` / `load`）校验当前二进制版本；不满足或语法非法时直接返回 `toolchain.jux` / `workspace.toolchain.jux` 诊断。按 `toolchain.jux` 自动代理/下载匹配版本的二进制属于 post-1.0 功能，v1 不实现。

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
jux = "^1.0"

[compile]
# 对应 javac --release，默认继承 toolchain.java
release = "29"
encoding = "UTF-8"
# 显式开启 -parameters 以便反射与框架获取参数名
parameters = true
# 显式附加编译器标志：按原始顺序透传到 javac 与编译缓存键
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
select = ["correctness", "valhalla", "nullness"]
ignore = ["style/missing-javadoc"]
# 针对高价值规则精细调整级别
[lint.rules]
"valhalla/identity-lock-on-value-class" = "error"
"nullness/nullable-dereference" = "error"
"correctness/unclosed-resource" = "warn"
# Lint 类别固定为 correctness / suspicious / style / complexity / restriction / nullness / valhalla；
# 没有 performance 类别，写入 performance 会作为未知选择器报错。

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

- 成员可通过 `[toolchain] workspace = true` 与 `{ workspace = true }` 继承根声明；v1 的六个依赖表（`dependencies`、`provided-dependencies`、`runtime-dependencies`、`test-dependencies`、`annotation-processors`、`boms`）均支持从对应的 `[workspace.*]` 继承。
- `[workspace.lint]` 是 v1 合法的 Workspace 配置表（结构同顶层 `[lint]`，必须为表）；同一清单中顶层 `[lint]` 优先于 `[workspace.lint]`，成员清单自己的 `[lint]` 也会在祖先查找时覆盖根配置。
- 模块间依赖通过 `path` 形成显式无环 DAG。

### 2.3 仓库与凭证配置（绝不写入项目 `jux.toml`）

私有 Maven 仓库 URL 可在 `jux.toml` 的 `[[repositories]]` 声明，但**认证凭证严禁进入版本控制**，统一从以下渠道读取：

1. 环境变量：`JUX_REPO_<ID>_TOKEN` / `JUX_REPO_<ID>_USERNAME` + `JUX_REPO_<ID>_PASSWORD`
2. 用户级配置：`$JUX_CONFIG_HOME/credentials.toml`（权限强制校验 `0600`）
3. 存量兼容：只读回退解析 `~/.m2/settings.xml` 中的 `<mirrors>` 与 `<servers>`

---

## 3. `jux.lock` 确定性跨平台锁文件规范

`jux.lock` 彻底终结 Maven 依赖非确定性与环境漂移问题。应用项目与 Workspace 根目录必须提交 `jux.lock`。

### 3.1 设计原则

1. **全平台单锁文件**：使用冻结的六平台矩阵 `linux-x86_64`、`linux-aarch64`、`macos-x86_64`、`macos-aarch64`、`windows-x86_64`、`windows-aarch64`（baseline 为 `linux-x86_64`），平台专用 artifact 与 `[platform.<os-arch>]` 差异路径共用同一份锁文件；未知平台回退到 baseline。
2. **强完整性校验**：每个下载单元记录精确的 `sha256` 校验和与文件字节长度，下载解压前强制验证，防御供应链篡改。
3. **Git Diff 友好与搜索路径保序分离**：锁文件中的 `[[package]]` 包目录数组按规范词典序排列以减少多人合并冲突；但**实际编译器看到的 `--class-path` / `--module-path` 搜索路径顺序**由显式有序列表或确定性规则派生并记录于 `CompilationView`，绝不把有序搜索路径当作无序集合随意重排（详见 [00-core-contracts.md](./00-core-contracts.md)）。
4. **可审计依赖图**：显式记录每个节点的 `dependencies` 边，支持离线 `jux tree`、漏洞扫描与 SBOM（CycloneDX / SPDX）一键导出。

### 3.2 `jux.lock` v1 结构示例

`jux.lock` v1 随 jux 1.0 冻结；所有层级启用未知键拒绝（`deny_unknown_fields`）。`version` 必须为 `1`，`manifest-hash` 必须为 `sha256:` + 64 位小写十六进制（算法 `jux-manifest-canonical-v2`）。`[[package]]` 记录依赖及 `artifacts`（`ext`、可选 `classifier`/`logical_filename`/`source`/`repository_id`/`url`/`coordinate`/`os`/`arch`/`optional`、必填 `sha256`（64 位小写十六进制）与 `size`）；`[[module]]` 以有序引用记录每个 Workspace 模块的 `compile` / `runtime` / `test_compile` / `test_runtime` / `processor` 路径，引用语法为 `module:<id>`、`pkg:<id>` 或 `pkg:<id>:<classifier>`（artifact 后缀 `@v1:<digest>:<hex-ext>:<hex-filename>`，兼容旧式 `@<digest>`）。平台路径差异写入 `[[platform."<os-arch>"]]`，仅当该平台与 baseline 不同才出现。

```toml
# This file is automatically @generated by jux.
# It is not intended for manual editing.
version = 1
resolver = "pubgrub"                         # "pubgrub" | "maven-compat"
manifest-hash = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

[[package]]
id = "org.slf4j:slf4j-api:2.0.16"
group = "org.slf4j"
artifact = "slf4j-api"
version = "2.0.16"
source = "https://repo.maven.apache.org/maven2"
repository_id = "central"
artifacts = [
  { ext = "jar", sha256 = "0242793aee6dfc6c9e06f6b26e9c4f6a0d2a4f5e0a6a8e7db8c2a1f0e9d8c7b6", size = 69412 },
  { ext = "jar", classifier = "sources", optional = true, sha256 = "8b1e210000000000000000000000000000000000000000000000000000000000", size = 84102 },
]
dependencies = []

[[package]]
id = "io.netty:netty-transport-native-epoll:4.1.115.Final"
group = "io.netty"
artifact = "netty-transport-native-epoll"
version = "4.1.115.Final"
source = "https://repo.maven.apache.org/maven2"
artifacts = [
  { ext = "jar", sha256 = "a12bc90000000000000000000000000000000000000000000000000000000000", size = 148204 },
  { ext = "jar", classifier = "linux-x86_64", os = "linux", arch = "x86_64", sha256 = "77de100000000000000000000000000000000000000000000000000000000000", size = 41288 },
  { ext = "jar", classifier = "osx-aarch_64", os = "macos", arch = "aarch64", sha256 = "31fe900000000000000000000000000000000000000000000000000000000000", size = 40912 },
]
dependencies = [
  "io.netty:netty-common:4.1.115.Final",
  "io.netty:netty-transport:4.1.115.Final",
]

[[module]]
id = "com.example:app"
compile = [
  "pkg:org.slf4j:slf4j-api:2.0.16@v1:0242793aee6dfc6c9e06f6b26e9c4f6a0d2a4f5e0a6a8e7db8c2a1f0e9d8c7b6:6a6172:736c66346a2d6170692d322e302e31362e6a6172",
]
runtime = []
test_compile = []
test_runtime = []
processor = []

# 平台敏感时，仅当某平台的 [[module]] 与 baseline 不同才出现：
# [[platform."macos-aarch64"]]
# id = "com.example:app"
# compile = [...]
```

`manifest-hash` 由 `jux-manifest-canonical-v2` 计算：包含 resolver、根 repositories、`[workspace.dependencies]`、展开后的模块相对路径/ID/包元数据/自身 repositories/`compile.release`/`compile.target` 与六个依赖表（`workspace = true` 先继承再参与）；不包含 `description`/`license`/`main`、`compile.source`/`encoding`/`parameters`/`args`、`toolchain`、`sources`、`test`、`tasks`、`fmt`、`lint`、`cache`/`extra-inputs` 与 `workspace.members`/`exclude` 模式本身。来源重放按 artifact `source` 覆盖包级 `source`，`repository_id` 逐级回退，缺失时使用 `locked`；`system:<path>` 直接读取本地来源。凭证永不写入锁文件。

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

### 4.2 `jux-project.json` v1 核心契约 Schema

`jux metadata` 默认输出 **v1**（随 jux 1.0 冻结）；`--format-version 0` 输出仅含旧字段的 v0 投影，供尚未升级的消费者过渡。读取端同时接受 `schema_version = 0` 与 `1`，并按版本执行对应校验；其它值报 `unsupported schema_version <n> (expected 0 or 1)`。`--output <FILE>` 原子写入，否则写到 stdout。

```json
{
  "schema_version": 1,
  "workspace_root": "/abs/repo",
  "build_system": "jux",
  "completeness": { "status": "complete", "gaps": [] },
  "jdks": {
    "default": { "home": "/abs/jdk-25", "feature": 25 }
  },
  "modules": [
    {
      "id": "com.example:app",
      "name": "app",
      "root": "/abs/repo/app",
      "jdk": "default",
      "language_level": {
        "release": 21,
        "source": null,
        "target": null,
        "compiler_options": ["--patch-module", "demo.main=src/test/java", "--add-reads", "demo.main=ALL-UNNAMED"],
        "extra_add_modules": [],
        "boot_classpath": []
      },
      "source_roots": [
        { "path": "/abs/repo/app/src/main/java", "kind": "main" },
        { "path": "/abs/repo/app/src/test/java", "kind": "test" },
        { "path": "/abs/repo/app/target/jux/generated-sources/apt/main", "kind": "generated" }
      ],
      "output_dirs": {
        "main": "/abs/repo/app/target/classes",
        "test": "/abs/repo/app/target/test-classes"
      },
      "ordered_classpath": [],
      "ordered_modulepath": [],
      "ordered_upgrade_modulepath": [],
      "ordered_processor_path": [],
      "test_compilation": {
        "generated_roots": ["/abs/repo/app/target/generated-test-sources/test-annotations"],
        "language_level": {
          "release": 21,
          "source": null,
          "target": null,
          "compiler_options": ["--add-reads", "demo.main=ALL-UNNAMED"],
          "extra_add_modules": [],
          "boot_classpath": []
        },
        "ordered_classpath": [
          {
            "kind": "external_jar",
            "jar": "/abs/cache/cas/sha256/cd/cd....jar",
            "logical_filename": "junit-jupiter-api-5.11.3.jar",
            "scope": "test",
            "coordinates": "org.junit.jupiter:junit-jupiter-api:5.11.3"
          }
        ],
        "ordered_modulepath": [
          {
            "kind": "module_output",
            "module_id": "com.example:app",
            "classes_dir": "/abs/repo/app/target/classes",
            "scope": "compile"
          }
        ],
        "ordered_upgrade_modulepath": [],
        "ordered_processor_path": []
      }
    }
  ]
}
```

- 顶层：`schema_version`、`workspace_root`、`build_system`（`jux` / `maven` / `gradle` / `detached`）、`completeness`（`status` 为 `complete` 或 `partial`，`gaps` 项含 `kind` / `module_id` / `source` / `detail`）、`jdks`（`{ home, feature }`，不含派生路径）、`modules`。v1 不包含旧蓝图的 `augmentations`、`platform_api`、`spec_channel`。
- 模块：`id`（不得以保留后缀 `#test` 结尾）、`name`、`root`、`jdk`、`language_level`、`source_roots`（`main` / `test` / `generated`）、`output_dirs`（`main` / `test`）、四类有序 `ordered_*` 路径与可选 `test_compilation`。
- `language_level`：`release` / `source` / `target` 为 Java feature 号（≥7）；`compiler_options` 按原始顺序保存非结构化 `javac` 选项（`--patch-module`、`--add-reads`、`--add-exports`、`--enable-preview`、`-encoding` 等）；`extra_add_modules` 与 `boot_classpath` 单独成字段。原生项目由 `toolchain.preview`（`--enable-preview`）与 `compile.args` 按序组成。
- `SearchPathEntry` 为标签联合：`external_jar`（`jar`、`logical_filename`、`scope`，可选 `sha256`/`sources_jar`/`coordinates`）与 `module_output`（`module_id`、`classes_dir`、`scope`）；角色之间不可混用，同一角色内顺序即编译器顺序。
- `test_compilation`：`generated_roots`、可选 `language_level`（省略/`null` 继承主模块）、`ordered_classpath` / `ordered_modulepath` / `ordered_upgrade_modulepath` / `ordered_processor_path`。v1 严格区分 `null`（不可用/继承）与 `[]`（权威空路径）：`ordered_classpath = null` 表示测试依赖图不可用（测试视图 `complete = false`，提示运行 `jux sync`），`Some([])` 是权威空类路径；`ordered_processor_path = null` 表示继承主模块处理器路径，`Some([])` 表示禁用处理器。
- `ModuleOutput` 校验覆盖主模块与测试视图的 `ordered_classpath`、`ordered_modulepath`、`ordered_upgrade_modulepath`、`ordered_processor_path` 及 `boot_classpath`：`module_id` 必须引用已存在的模块（带 `#test` 后缀时引用对应模块的测试输出），`classes_dir` 必须等于目标模块的 `output_dirs.main`（或 `#test` 对应的 `output_dirs.test`，规范化后比较）；测试 classpath 不得包含自身测试输出，引用自身主输出使用基础模块 ID。生成根按规范化路径与 `source_roots` 中 `kind = "generated"` 匹配。
- 路径规范化：v1 导出端输出规范化绝对路径（已存在前缀解析真实路径，不存在尾部保留）；读取端兼容相对路径并按 `workspace_root` 解析比较。`completeness` 只要存在已知缺口就必须为 `partial`，并列出可操作原因；`jux lsp` 在 `partial` 时阻止全局重命名。
- 第三方导出器（Bazel / Buck2 等）：可直接生成该 JSON 并置于工作区根目录或通过 `--project <PATH>` 传入；必须填写完整顶层与模块字段、区分 `null` 与 `[]`、保持所有有序路径顺序并诚实标注缺口。校验通过 `ProjectModel::validate()` 在读取 `jux-project.json` 或执行 `jux metadata --project ...` 时触发。
- v0 投影（`--format-version 0`）：`schema_version = 0`；省略 `language_level.compiler_options`、`test_compilation.language_level`、`test_compilation.ordered_modulepath`、`ordered_upgrade_modulepath`、`ordered_processor_path`；`test_compilation` 仅对 `build_system = "jux"` 输出 `generated_roots` 与 `ordered_classpath`，Maven/Gradle 等非原生模型投影时省略 `test_compilation`。1.x 继续接受 v0，计划在 2.0 移除。

> **架构红利**：这套 JSON 契约让大型企业即便使用 Bazel / Buck2 / 内部自研构建系统，也只需编写几十行 Starlark 规则导出 `jux-project.json`，即可立刻享受 `jux lsp` 与 `jux check` 的全部增量能力。
