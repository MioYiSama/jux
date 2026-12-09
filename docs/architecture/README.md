# `jux` 完整架构设计文档

> **`jux` — The Unified Java Toolchain**
>
> 一套用 Rust 构建的、面向现代 Java（稳定支持 Java 8–25 LTS，并预留 Project Valhalla / 未来预览规范的隔离实验通道）的统一工具链，将 **JDK 管理、包管理、增量构建、代码格式化、静态检查与原生 Language Server** 收口于单一高性能原生二进制与共享增量内核。

本套架构设计基于 [unified-toolchain-study.md](../unified-toolchain-study.md) 对 Rust、Astral (Python)、VoidZero (JS/TS)、Roslyn (.NET) 与 JetBrains IntelliJ PSI 五大体系的调研结论，旨在成为 `jux` 从 Phase 0 到 Phase 3 落地的唯一权威架构蓝图。

---

## 文档导航

| 编号 | 文档 | 核心覆盖内容 |
| :--- | :--- | :--- |
| **总览** | [README.md](./README.md) | 架构愿景、核心不变量、系统分层、目标 Crate 拓扑、关键数据流与架构决策记录（ADR） |
| **00** | [00-core-contracts.md](./00-core-contracts.md) | **动工前必须钉死的四份核心契约**：`CompilationView`、`ActionKey` + `CachePolicy`、`DeclShape`/`DeclSourceMap` 分离、UTF-8/UTF-16 多坐标系边界 |
| **01** | [01-cli-and-manifest.md](./01-cli-and-manifest.md) | 统一 CLI 命令面、Hardlink Proxy 路由机制、`jux.toml` 完整规范、`jux.lock` 锁文件格式、`jux metadata` 与 `jux-project.json` 协议 |
| **02** | [02-frontend-and-bytecode.md](./02-frontend-and-bytecode.md) | 容错 Lexer/Parser、Full-Fidelity Red-Green CST、Chameleon 懒解析、`StubTree`/`StubIndex`、零拷贝 `.class`/JAR/`jimage` 引擎（含 Valhalla 字节码扩展） |
| **03** | [03-semantic-and-salsa.md](./03-semantic-and-salsa.md) | Salsa 增量查询架构、源码与字节码统一符号抽象、语法/语义解耦（K2 范式）、JLS 29 + Valhalla 类型系统、虚拟成员注入（Lombok/Record）、Conformance 测试基线 |
| **04** | [04-jdk-pkg-and-build.md](./04-jdk-pkg-and-build.md) | JDK 稀疏索引与自动供给、PubGrub 求解器与 Maven POM/Gradle Metadata 解析、全局 CAS 缓存与零拷贝 Classpath、ABI 指纹与增量构建、`jux-javacd` 常驻编译服务、APT 隔离与增量代码生成 |
| **05** | [05-formatter-linter-lsp.md](./05-formatter-linter-lsp.md) | Wadler–Lindig Doc IR Formatter、双层 Linter（Tier 1 语法 + Tier 2 Single-Pass 类型感知）与统一 CodeFix、WASM 沙箱扩展、无锁毫秒级 LSP 与存量 Maven/Gradle 渐进接管 |
| **06** | [06-engineering-and-roadmap.md](./06-engineering-and-roadmap.md) | Rust Edition 2024 工程规范、内存/并发/错误模型、可证伪工作量基准与测试体系 |
| **选型** | [high-perf-lib.md](../high-perf-lib.md) | **高性能 Rust 依赖选型审慎评估**：全局分配器、`rkyv` 校验缓存、无锁并发 JAR 读取、按里程碑引入矩阵与避坑红线 |
| **路线图** | [ROADMAP.md](../ROADMAP.md) | **完整工程路线图**：M0 → M4 (`v0.1`–`v1.0`) 细粒度任务清单、Crate 诞生矩阵、Go/No-Go 验收门禁、Non-Goals 与风险登记册 |

---

## 1. 设计目标与架构不变量

### 1.1 我们解决什么问题

Java 生态当前的工具链呈现显著的**五重割裂**：

1. **运行时割裂**：SDKMAN / jenv / mise / 手动 `JAVA_HOME` 混杂，多发行商版本切换摩擦大。
2. **构建与依赖割裂**：Maven 缺少确定性锁文件与真正的冲突求解器、多模块构建慢；Gradle 采用图灵完备 DSL，配置期动辄数十秒、IDE Sync 脆弱、常驻 Daemon 吃掉数 GB 内存。
3. **格式化与 Lint 割裂**：`google-java-format` 与 `Error Prone` 强耦合 `javac` 内部 AST，需要 `--add-exports` 且无法处理语法残缺代码；Checkstyle/PMD/SpotBugs 各自独立解析，冷启动与重复计算开销巨大。
4. **IDE 语言服务割裂**：开源侧只有沉重的 Eclipse JDT.LS（OSGi + JVM，1–4 GB 内存），而体验最好的 IntelliJ IDEA 是闭源且绑定单一 IDE 的。
5. **面向 Java 29 LTS / Project Valhalla 的代际断层**：值类（`value class`）、空约束类型与严格字段初始化对旧一代工具构成伤筋动骨的改造门槛。

### 1.2 十大架构不变量（Architectural Invariants）

以下十条铁律在 `jux` 全生命周期中不可违背，任何新增特性与 PR 都必须满足：

1. **单一原生二进制 + 零托管运行时冷启动**：`jux` 自身是纯 Rust 静态/原生可执行文件；高频命令（`fmt`、`lint`、`jdk`、元数据解析）不启动 JVM，目标冷启动 `< 15ms`。
2. **声明式配置为唯一事实源**：`jux.toml` 纯声明式，严禁在配置解析主路径执行图灵完备脚本。
3. **单一全保真容错前端**：Formatter、Linter、增量构建 ABI 提取与 LSP 共享同一套手写容错、保留全量 `SyntaxTrivia` 的 Java CST 前端；严禁任何工具耦合 `javac` 内部 AST。
4. **语法层与语义层严格解耦，且声明形状与位置映射分离**：CST 节点永不持有语义符号或数据库引用；持久化/早停索引只存储位置无关的 `DeclShape`，源码位置始终由当前版本的 `DeclSourceMap` 按需提供（详见 [00-core-contracts.md](./00-core-contracts.md)）。
5. **无锁不可变并发 + 分级就绪安全边界**：交互式内核采用不可变快照 + Salsa 按需增量查询，彻底禁止应用级全局可变读写锁；允许在全局索引预热期间响应局部补全与诊断，但**严禁在索引不完整时悄悄执行不完整的全局重命名**。
6. **物理字节共享，逻辑编译视图隔离**：JDK（`lib/modules` vs `ct.sym`）与第三方 JAR（含 Multi-Release JAR 与自动模块名）在物理存储上全局共享一次，但在语义与构建层严格按 `CompilationView`（`release`、有序搜索路径、规范通道）派生逻辑视图。
7. **增量工作量优先于过早微优化**：热路径成本必须与变化量 `O(|Δ|)` 成正比而非仓库总量 `O(|Repo|)`；默认以单一 Red-Green CST 起步，仅在真实工作量计数与 Profile 证实瓶颈后才引入额外树表示或底层内存压缩。
8. **保守可信的构建缓存与 CI/IDE 诊断一致**：`ActionKey` 严格保序；输入不可穷举的动作（未知 APT、任意外部集成测试）默认不复用缓存；`jux check` 与 `jux lsp` 共享同一语义与 `CodeFix` 引擎。
9. **Build-to-IDE 协议彻底解耦 + 诚实完整性报告**：分析内核只消费抽象 `ProjectModel` / `CompilationView`；适配存量 Maven/Gradle 时，对无法静态求值的插件显式报告 `Partial` 缺口而非伪装完整。
10. **Conformance-First + 稳定/实验通道隔离**：稳定通道严格锁定已定稿的 JLS/JVMS 规范（Java 8–25 LTS）与 OpenJDK 测试语料；Project Valhalla / 预览规范置于独立开关与独立缓存命名空间的实验通道，不将草案位编码冻结成稳定 ABI。

---

## 2. 系统总体分层架构

`jux` 采用清晰的四层架构，自底向上依赖单向流动，严禁循环依赖：

```mermaid
flowchart TD
    subgraph L4["Layer 4: 统一入口与协议适配层 (Entry & Adapters)"]
        CLI["jux CLI + Hardlink Proxy (java/javac/jar/jshell/juxx)"]
        LSP["jux_lsp (LSP JSON-RPC + Inlay/CodeAction/SemanticTokens)"]
        Migrate["jux_migrate (pom.xml / build.gradle / Checkstyle / GJF 迁移)"]
    end

    subgraph L3["Layer 3: 开发者工具与执行引擎层 (Tools & Execution)"]
        Fmt["jux_fmt (Wadler-Lindig Doc IR + Import/Modifier IR Transform)"]
        Lint["jux_lint (Tier 1 语法规则 + Tier 2 类型感知规则 + CodeFix + WASM 沙箱)"]
        IDE["jux_ide (补全 / 跳转 / 重命名 / Find Usages / Diagnostics)"]
        Build["jux_build (DAG 调度 / ABI Compile Avoidance / 测试运行 / Task Runner)"]
        Javacd["jux_javacd (常驻 javac Compiler Server + APT 隔离 + jux-gen 协议)"]
    end

    subgraph L2["Layer 2: 共享前端、二进制索引与增量语义内核 (Core Engine)"]
        Syntax["jux_syntax (容错 Lexer/Parser + Red-Green CST + Chameleon 懒解析)"]
        Stub["jux_stub (StubTree / StubIndex 持久化声明骨架)"]
        Classfile["jux_classfile (mmap 零拷贝 .class / JAR / jimage 读取 + ABI 指纹)"]
        Sema["jux_sema + jux_db (Salsa 增量 DB + 统一符号层 + JLS 29/Valhalla 类型 + Light Symbols)"]
    end

    subgraph L1["Layer 1: 运行时、依赖与项目模型底座 (Platform & Workspace)"]
        JDK["jux_jdk (稀疏 JDK 索引 / 自动下载校验 / Toolchain 路由)"]
        Pkg["jux_pkg (PubGrub 求解器 / POM & .module 解析 / 全局 CAS 缓存 / jux.lock)"]
        Model["jux_project (jux.toml / jux-project.json / Maven & Gradle 适配器 / VFS)"]
        Base["jux_base (诊断模型 / TextRange / Interner / 压缩句柄 / 路径与哈希原语)"]
    end

    CLI --> JDK
    CLI --> Pkg
    CLI --> Build
    CLI --> Fmt
    CLI --> Lint
    CLI --> LSP
    CLI --> Migrate

    LSP --> IDE
    IDE --> Sema
    IDE --> Fmt
    IDE --> Lint

    Fmt --> Syntax
    Lint --> Syntax
    Lint --> Sema

    Build --> Model
    Build --> Pkg
    Build --> JDK
    Build --> Classfile
    Build --> Javacd

    Sema --> Syntax
    Sema --> Stub
    Sema --> Classfile
    Sema --> Model

    Stub --> Syntax
    Model --> Base
    Syntax --> Base
    Classfile --> Base
    Pkg --> Base
    JDK --> Base
```

### 关键架构解耦点

| 边界 | 契约载体 | 解决的核心问题 |
| :--- | :--- | :--- |
| **CLI Proxy ↔ JDK 运行时** | `argv[0]` + Toolchain 解析链 | 零环境变量污染、按目录自动切换 JDK 与配套工具 |
| **构建系统 ↔ 语义/LSP 内核** | `ProjectModel` (`jux-project.json` / `jux metadata`) | LSP 可无痛接入 `jux.toml`、存量 Maven、Gradle 与 Bazel/Buck2 |
| **语法树 ↔ 语义引擎** | `StubTree` + 不可变 `SyntaxNodeId` + `AnalysisSession` | 避免 PSI/K1 式内存泄漏与耦合；修改方法体触发 Salsa Early Cutoff |
| **源码符号 ↔ 字节码符号** | 统一只读 `TypeDef` / `MemberDef` IR | 类型推导与补全无需区分 JDK/JAR `.class` 与本地 `.java` |
| **Rust 构建编排 ↔ `javac` 发射** | `jux-javacd` 二进制 IPC 协议 + Public ABI 指纹 | 兼具 Rust 级增量调度速度与官方 `javac` 100% 字节码合规性 |
| **核心引擎 ↔ 自定义规则** | WASM Component / WIT 接口 + AST Query DSL | 兼顾企业级扩展需求与 LSP 响应时间确定性 |

---

## 3. 目标 Rust Workspace Crate 拓扑设计

遵循 [AGENTS.md](../../AGENTS.md) 与 `rust-best-practices` 规范，采用**扁平单职责 `crates/` Workspace**，所有第三方依赖与 Lint 规则统一收口于根 `Cargo.toml` 的 `[workspace.dependencies]` 与 `[workspace.lints]`，严禁嵌套 Crate。

> **按垂直切片渐进实例化**：下方目录是全功能目标模块地图（共 26 个 Rust Crate），**严禁在 Phase 0 一次性创建空 Crate**；遵循 [ROADMAP.md](../ROADMAP.md) 的分阶段路线，随每个垂直交付切片按需长出对应 Crate。

```text
jux/
├── Cargo.toml                      # Workspace 根配置 ([workspace.package/dependencies/lints])
├── Cargo.lock                      # 二进制确定性锁文件
├── crates/
│   ├── jux_cli/                    # 主二进制入口 (bin: jux), Proxy 分发, CLI UX, jemalloc(Unix)/mimalloc(Win)
│   ├── jux_base/                   # 基础原语: Utf8Offset/Utf16Offset, LineIndex(memchr), Arena/Idx/IdxRange, Digest, SpecChannel
│   ├── jux_diagnostics/            # 统一诊断模型 (Diagnostic, Fix, TextEdit, SARIF/TTY/JSON 渲染)
│   ├── jux_vfs/                    # 虚拟文件系统, 内存覆盖层 (LSP overlay), 内容哈希, FileId
│   ├── jux_manifest/               # jux.toml 解析/校验/序列化, jux.lock 读写
│   ├── jux_project/                # 抽象 ProjectModel (jux-project.json), Maven/Gradle 轻量项目适配器
│   ├── jux_cache/                  # 全局内容寻址缓存 (CAS), 文件锁, 原子落盘, GC 策略
│   ├── jux_jdk/                    # JDK 稀疏索引, Foojay 同步格式, 并发下载校验, Toolchain 路由
│   ├── jux_maven/                  # Maven POM XML 继承/BOM/插值解析, Gradle .module 解析, 仓库客户端
│   ├── jux_resolver/               # PubGrub 依赖求解器 + Maven 兼容调解模式 + Lockfile 生成
│   ├── jux_lexer/                  # 零拷贝容错 Java 8–29 词法分析器 (含 Markdown Javadoc / Text Blocks)
│   ├── jux_syntax/                 # 手写容错 Parser, Rowan Red-Green CST, Chameleon 块, AST 类型化视图
│   ├── jux_stub/                   # 声明级 StubTree 提取, 紧凑二进制序列化, StubIndex 倒排索引
│   ├── jux_classfile/              # mmap 零拷贝 .class / JAR / jimage 解析器, Valhalla 属性, ABI 指纹
│   ├── jux_db/                     # Salsa 增量数据库定义, 快照取消机制, 并发工作区状态
│   ├── jux_hir/                    # 解耦的高级中间表示 (ItemTree, Body HIR, Name Resolution 骨架)
│   ├── jux_types/                  # JLS 29 + Valhalla 类型系统, 泛型推断, 重载决议, 空安全与严格字段分析
│   ├── jux_augment/                # 虚拟成员合成扩展点 (Lombok, Record, Enum, Spring/JPA 语义内置)
│   ├── jux_sema/                   # 对外只读语义会话门面 (AnalysisSession, K2 风格解耦 API)
│   ├── jux_fmt/                    # Wadler-Lindig Doc IR, Java 排版引擎, Import/Modifier IR Transform
│   ├── jux_lint/                   # Tier 1 + Tier 2 Linter 引擎, 内置规则库, CodeFix, WASM 沙箱宿主
│   ├── jux_javacd/                 # 常驻 javac Compiler Server 客户端/生命周期管理 + 内嵌 Java Agent 源码
│   ├── jux_build/                  # 增量构建图, Compile Avoidance, JUnit/Test Runner, Task Runner
│   ├── jux_ide/                    # 语言智能原语 (补全, 跳转, Hover, 重命名, Find Usages, Inlay Hints)
│   ├── jux_lsp/                    # LSP JSON-RPC 服务端, 增量文档同步, 请求取消与调度
│   └── jux_migrate/                # 存量项目迁移器 (pom.xml, build.gradle, Checkstyle, GJF)
├── runtime/
│   └── javacd/                     # 极简无依赖 Java 源码 (编译为内嵌资源供 jux_javacd 使用)
├── tests/
│   ├── conformance/                # OpenJDK langtools (JDK 21/25/29/Valhalla) 一致性测试驱动
│   └── benchmarks/                 # 大型开源 Java 仓库 (Spring/Guava/Kafka) 性能回归基准
└── docs/
    ├── unified-toolchain-study.md  # 前期调研报告
    ├── high-perf-lib.md            # 高性能 Rust 依赖选型评估与分阶段引入矩阵
    ├── ROADMAP.md                  # 完整工程路线图
    └── architecture/               # 本架构设计文档集
```

### Crate 分层依赖矩阵（编译防火墙原则）

为了保证 Rust 增量编译速度与严格边界，每个 Crate 仅允许依赖同层或更低层：

| 层级 | Crate 集合 | 禁止依赖 |
| :--- | :--- | :--- |
| **L0 原语层** | `jux_base`, `jux_diagnostics`, `jux_vfs` | 任何上层业务 Crate、网络库、Salsa |
| **L1 语法与二进制层** | `jux_lexer`, `jux_syntax`, `jux_stub`, `jux_classfile`, `jux_manifest` | `jux_db` (Salsa)、`jux_sema`、HTTP/IO 运行时 |
| **L2 平台与依赖层** | `jux_cache`, `jux_jdk`, `jux_maven`, `jux_resolver`, `jux_project` | `jux_sema`, `jux_lsp`, `jux_fmt`, `jux_lint` |
| **L3 增量语义层** | `jux_db`, `jux_hir`, `jux_types`, `jux_augment`, `jux_sema` | `jux_cli`, `jux_lsp`, `jux_build`, 网络 I/O |
| **L4 产品能力层** | `jux_fmt`, `jux_lint`, `jux_javacd`, `jux_build`, `jux_ide`, `jux_migrate` | `jux_cli`（`jux_fmt` 甚至不依赖 L3 语义层） |
| **L5 交付入口层** | `jux_cli`, `jux_lsp` | 无（唯一允许使用 `anyhow` 整合顶层错误） |

> **关键设计收益**：`jux_fmt` 只依赖 L0–L1（纯语法层），`jux_lint` 的 Tier 1 规则也可在无 L3 语义层时毫秒级执行；而 `jux_syntax` 与 `jux_types` 脱离所有文件系统/网络 I/O，未来可直接编译为 **WASM** 赋能浏览器 Playground 与云端校验。

---

## 4. 两条核心端到端数据流

### 4.1 交互式编辑与 LSP 响应流（毫秒级无锁路径）

```mermaid
sequenceDiagram
    participant Editor as IDE / Editor
    participant LSP as jux_lsp (Main Loop)
    participant VFS as jux_vfs
    participant DB as jux_db (Salsa)
    participant Pool as Worker Pool (Readonly Snapshots)

    Editor->>LSP: textDocument/didChange (增量文本编辑)
    LSP->>VFS: 更新内存 Overlay 文本
    LSP->>DB: 写入新的 FileText Input (原子递增 Revision)
    Note over DB: 进行中的旧 Snapshot 自动收到 Cancellation 信号
    LSP->>Pool: 派发不可变 Snapshot 处理 completion / diagnostics
    Pool->>DB: 查询 file_stub(file_id)
    alt 仅修改方法体内部 (Chameleon 块内)
        Note over DB: Stub 哈希未变 -> Early Cutoff!
        Note over DB: 全项目其余 99.9% 文件类型检查直接复用缓存
        Pool->>DB: 仅局部重解析当前方法体并推断局部类型
    else 修改了公开类/方法签名
        Pool->>DB: 更新 StubIndex 并仅失效直接依赖该符号的查询
    end
    Pool-->>LSP: 返回补全项 / Tier 1+2 诊断 + CodeFix
    LSP-->>Editor: 毫秒级推送结果 (全程零全局读写锁)
```

### 4.2 声明式构建与增量编译流（Compile Avoidance + 常驻 `javac`）

```mermaid
sequenceDiagram
    participant User as Developer / CI
    participant CLI as jux_cli
    participant Build as jux_build
    participant CAS as jux_cache (CAS)
    participant CF as jux_classfile
    participant Daemon as jux-javacd (Resident JVM)

    User->>CLI: jux build
    CLI->>Build: 加载 jux.toml + jux.lock + JDK 路由
    Build->>Build: 构建模块 DAG + 扫描变更源文件哈希
    Build->>CAS: 查验本地/远程构建缓存 (输入指纹 = 源码 + 依赖 ABI + JDK + Flag)
    alt 缓存命中
        CAS-->>Build: 直接复用产物映射 (0ms 编译)
    else 需要编译模块 A
        Build->>Daemon: 发送编译请求 (通过 @argfile 传递只读 CAS JAR 路径)
        Daemon-->>Build: 发射 .class 到输出目录 (JIT 已预热, 无冷启动)
        Build->>CF: 计算模块 A 新产物的 Public ABI 指纹
        alt 模块 A 的 Public ABI 未变
            Note over Build: Compile Avoidance 触发! 下游模块 B/C 跳过重编
        else Public ABI 发生变化
            Build->>Daemon: 并发调度受影响的下游模块编译
        end
    end
    Build-->>CLI: 输出结构化构建摘要与诊断
```

---

## 5. 核心架构决策记录（ADR 摘要）

| ADR | 决策主题 | 选定方案 | 放弃方案及原因 |
| :--- | :--- | :--- | :--- |
| **ADR-001** | 配置文件格式 | 单一声明式 `jux.toml` + `jux.lock` | 放弃图灵完备 DSL（Gradle Groovy/Kotlin）与冗长 XML（Maven），根治 IDE Sync 卡死与状态脱节 |
| **ADR-002** | 语法树与早停索引 | Rowan 风格 Full-Fidelity Red-Green CST + Chameleon 懒解析 + `DeclShape`/`DeclSourceMap` 严格分离 | 放弃可变树（PSI 全局锁）；放弃把字节偏移塞进早停 Stub（会引发位置漂移或早停失效）；首版不预建两套语法树 |
| **ADR-003** | 增量计算与构建缓存 | Salsa 按需查询 + 有序 `CompilationView` + 分级 `CachePolicy`（未封闭输入默认不缓存） | 放弃把有序 classpath 当无序集合哈希；放弃对未知 APT 与集成测试默认复用缓存 |
| **ADR-004** | 字节码发射策略 | Rust 编排增量与 ABI + `jux-javacd` 常驻官方 `javac` | Phase 0–3 不重写字节码发射器，避免陷入海量 JEP/InvokeDynamic/Valhalla 发射细节泥潭 |
| **ADR-005** | 第三方依赖元数据 | 原生 Rust `mmap` 零拷贝读取 `.class`/JAR/`jimage` | 放弃依赖外部反编译或启动 JVM 反射提取符号，将启动时间从数秒压至数十毫秒 |
| **ADR-006** | Lombok 与框架支持 | 原生内置虚拟成员合成（`jux_augment`）+ 显式 APT 隔离 + 声明式 `jux-gen` | 放弃在 LSP 中运行真实 `javac` APT，避免键入延迟灾难与非公开内部 API 脆弱性 |
| **ADR-007** | Linter 扩展策略 | 80%+ 高频规则全量 Rust 内置 + WASM 沙箱/AST Query 自定义扩展 | 放弃进程内运行第三方 JVM 规则（会摧毁冷启动与 LSP 稳定性） |
| **ADR-008** | 存量生态切入策略 | `jux-project.json` 抽象 + 只读构建理解（`jux explain`）+ 诚实 `ModelCompleteness` + `jux migrate` | 放弃强迫用户第一天迁移构建系统，先以零配置 `jux fmt --check` 与只读项目视图切入 |
| **ADR-009** | 稳定 vs 实验规范通道 | 稳定通道锁定 Java 8–25 LTS 已定稿规范；Valhalla / 预览特性隔离于独立实验通道与独立缓存命名空间 | 放弃将未定稿的预览字节码位编码冻结进稳定 ABI |
| **ADR-010** | 文本位置坐标系 | `jux_base` 区分 `Utf8Offset` / `Utf16Offset` / `LineCol`，在 `jux-javacd` 与 `jux_lsp` 边界显式转换 | 放弃跨 Rust/Java/LSP 共享裸整数偏移（含中文/Emoji 时必然错位） |

---

## 6. 下一步阅读建议

- 了解用户看到的命令面、配置文件与外部构建协议：继续阅读 [01-cli-and-manifest.md](./01-cli-and-manifest.md)
- 深入解析器、CST、Stub 与 Valhalla 字节码引擎：继续阅读 [02-frontend-and-bytecode.md](./02-frontend-and-bytecode.md)
- 深入 Salsa 增量语义、类型系统与 Lombok 虚拟成员：继续阅读 [03-semantic-and-salsa.md](./03-semantic-and-salsa.md)
- 深入 JDK 管理、PubGrub 依赖求解与增量构建：继续阅读 [04-jdk-pkg-and-build.md](./04-jdk-pkg-and-build.md)
- 深入 Formatter、Linter、LSP 设计：继续阅读 [05-formatter-linter-lsp.md](./05-formatter-linter-lsp.md)
- 深入 Rust 工程规范、性能预算与分阶段路线图：继续阅读 [06-engineering-and-roadmap.md](./06-engineering-and-roadmap.md)
