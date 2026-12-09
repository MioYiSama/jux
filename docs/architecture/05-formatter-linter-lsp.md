# 05. 开发者工具产品层：Formatter、双层 Linter 与原生 LSP

> 对应 Crate：`jux_fmt`、`jux_lint`、`jux_diagnostics`、`jux_ide`、`jux_lsp`、`jux_migrate`

本层直接面向开发者日常编码体验与 CI 质量门禁。所有工具共享底层全保真 CST 与 Salsa 增量语义引擎，彻底终结“IDE 报一套错、CI 报另一套错、Formatter 遇到残缺代码就罢工”的历史顽疾。

---

## 1. 代码格式化器（`jux_fmt`）

### 1.1 Wadler–Lindig Doc IR 管线（借鉴 `ruff_formatter` + `oxfmt` + Roslyn `SyntaxTrivia`）

`jux_fmt` 完全脱离 `javac` 与 JVM，直接消费 `jux_syntax` 的全保真 CST，历经四步确定性管线输出源码：

```mermaid
flowchart LR
    CST["Full-Fidelity Red-Green CST (含全部 Trivia)"] --> Builder["Java Format Builder (AST 节点实现 Format Trait)"]
    Builder --> DocIR["Doc IR 原语树 (Group / Indent / SoftLine / HardLine / Fill / BestFitting)"]
    DocIR --> Transform["IR Transform 阶段 (纯语法 Import 分组排序 / 修饰符顺序规范化)"]
    Transform --> Printer["Wadler-Lindig 线性布局引擎 (按 line-width 决策平铺或折行)"]
    Printer --> Out["格式化后 UTF-8 源码 (或 LSP TextEdits)"]
```

### 1.2 核心设计保障

1. **100% 注释零丢失不变量（Full-Fidelity Comment Accounting）**：
   - 基于 Roslyn 风格的 `LeadingTrivia` / `TrailingTrivia` 精确附着，所有行注释、块注释、Javadoc（含 Java 23+ Markdown `///` 注释）与 `// @formatter:off` 保护区都被注册到 `CommentsTracker` 中；
   - 排版结束时（在 Debug 与测试模式下强制断言）校验**每一条注释都被精准消费且仅输出一次**，从根源上消灭传统格式化器“静默吞注释”的致命 Bug。
2. **语法错误容错与局部格式化**：
   - 遇到包含 `ERROR` 节点的残缺代码（如正在编辑的未闭合方法）时，Formatter 保留错误子树的原始文本逐字节不变，同时正常格式化同一文件内其余完好的类与方法；
   - 原生支持 LSP `textDocument/rangeFormatting`，精准映射选区对应的最小可格式化语法边界并产出最小 `TextEdit` 集合。
3. **纯排版边界与渐进迁移（绝不因缺 Classpath 改坏代码）**：
   - `jux fmt` 严格限定为**纯语法排版**：支持 `google` / `palantir` / `standard` 预设与 Import 分组排序，但**绝不默认删除“未使用导入”**（在缺乏完整 Classpath 与语义模型时，无法安全证明某 Import 未被 Javadoc `{@link}`、静态导入或通配符遮蔽所依赖；移除未使用导入归口于带语义证明的 `jux check --fix`）；
   - **务实兼容原则**（借鉴 `oxfmt`）：高度兼容主流风格且可通过 `jux migrate` 读取 `.editorconfig` / Checkstyle / Spotless 配置，但不盲目复刻 `google-java-format` 依赖旧版 `javac` 导致的历史排版怪癖。
- **单文件 Arena 分配（`bumpalo`）**：格式化单个文件时会生成数万个临时 `DocIR` 节点，采用每线程 `bumpalo::Bump` 指针碰撞分配（`DocIR` 节点仅含 `Copy` 数据与借用切片，无 `Drop` 开销），单文件排版结束直接 `reset()` 复用内存块，彻底消除海量小 `Box`/`Vec` 释放。
- **并发仓库遍历（`ignore::WalkParallel`）**：CLI 批处理（`jux fmt` / `jux lint`）采用 `ignore`（`ripgrep` 同款）原生多线程遍历 `.java` 并自动尊重 `.gitignore` / `.juxignore`，仅在字节内容发生变化时才执行写盘（并可配合文件 `mtime + size` + BLAKE3 缓存跳过未修改文件）。
- **数学幂等性**：通过属性测试强制保障 `fmt(fmt(src)) == fmt(src)`。

---

## 2. 双层静态检查与统一自动修复引擎（`jux_lint` + `jux_diagnostics`）

### 2.1 双层架构 + Single-Pass 融合（借鉴 `oxlint` + `tsrs` + Roslyn `DiagnosticAnalyzer`）

| 层次 | 运行依赖 | 执行耗时 | 覆盖规则类别（内置 Rust 实现） |
| :--- | :--- | :--- | :--- |
| **Tier 1：语法与单文件语义层** | 仅需 `jux_syntax`（零 Classpath、零 Salsa） | 毫秒级（全仓百兆代码 `< 1s`） | **Checkstyle + PMD 高价值子集**：命名规范、未使用 Import/局部变量、空 catch 块、冗余修饰符、圈复杂度、Switch 缺省分支、代码风格与明显反模式 |
| **Tier 2：类型感知与控制流层** | `jux_sema::AnalysisSession`（与类型检查 **Single-Pass 融合**） | 与类型检查共享同一遍计算，额外开销 `< 15%` | **Error Prone + SpotBugs + 现代 Java 核心规则**：<br>• **Valhalla 专属**：`value class` 误用 `synchronized` / `WeakReference` / 身份锁、`==` 语义告警<br>• **空安全**：Valhalla `T!` 与 JSpecify `@Nullable` 联合解引用/传参校验、控制流缩窄后冗余判空<br>• **资源与并发**：未关闭 `AutoCloseable`、错误锁粒度、非线程安全 `SimpleDateFormat` 共享<br>• **语义陷阱**：`equals`/`hashCode` 缺失配对、错误泛型 `Collection.remove(Object)`、误用 `Optional.get()`、忽略 `@CheckReturnValue` 返回值、流式 API 未终止 |

### 2.2 统一 `CodeFix` 模型（CLI 与 IDE 100% 一致）

借鉴 Roslyn `DiagnosticAnalyzer` + `CodeFixProvider` 机制，每条诊断规则在 `jux_diagnostics` 中原生携带结构化修复建议：

```rust
pub struct Diagnostic {
    pub code: LintCode,                // 如 "valhalla/identity-lock-on-value-class"
    pub severity: Severity,            // Error | Warning | Info | Hint
    pub message: String,
    pub primary_span: FileSpan,
    pub related: Vec<RelatedSpan>,     // 辅助定位 (如符号声明处、冲突分支)
    pub fixes: Vec<CodeFix>,           // 一个或多个可选自动修复
}

pub struct CodeFix {
    pub title: String,
    pub applicability: Applicability,  // Safe (自动 --fix 应用) | Unsafe (--unsafe-fixes) | DisplayOnly
    pub edits: Vec<FileTextEdit>,      // 精确字节范围替换, 支持跨文件与自动添加 Import
}
```

- **CLI 端**：`jux check --fix` 自动收集无重叠的 `Safe` 修复并迭代应用（最多 N 轮收敛，避免二次引入语法错误）。
- **IDE 端**：`jux_lsp` 直接将 `Diagnostic.fixes` 映射为 LSP `CodeAction`（灯泡一键修复），保证开发者在编辑器里点一下和 CI 里跑 `jux check --fix` 产出**逐字节完全一致**的代码。

### 2.3 沙箱化企业自定义规则（吸取 Roslyn 第三方 Analyzer 教训）

核心通用规则 100% 原生内置于 Rust 保证极致性能；针对大型企业“自定义业务架构合规规则”（如禁止某层直接调用某 DAO 包、强制特定自定义注解规范）的刚需，提供**两级安全隔离扩展**：

1. **声明式 AST / 符号匹配规则（YAML/TOML Query DSL）**：零编译成本，直接由 Rust 内置匹配引擎以微秒级速度执行，覆盖 80% 简单架构约束。
2. **WASM Component 插件沙箱（`wasmtime` + WIT 契约）**：
   - 插件仅能通过稳定只读 WIT 接口查询精简后的语法/类型视图，**无法访问文件系统、网络或宿主内存**；
   - **硬性执行预算（Fuel & Memory Cap）**：每个文件对单个插件施加严格的 CPU 指令配额（Fuel）与线性内存上限；一旦超时或越界，宿主立即中断该插件并向用户上报插件告警，**绝不允许任何第三方规则拖垮或泄漏 LSP 进程**。

### 2.4 多格式诊断渲染（`jux_diagnostics`）

一套诊断对象支持多种输出后端：
- **TTY 终端富文本**（类 `rustc` / `ruff` 彩色源码片段、下划线标注与修复预览）
- **SARIF 2.1.0**（直连 GitHub Code Scanning / GitLab Security Dashboard）
- **JSON / Checkstyle XML 兼容格式**（平滑对接存量 CI 门禁与 SonarQube）

---

## 3. 原生毫秒级 Language Server（`jux_ide` + `jux_lsp`）

### 3.1 无锁并发主循环架构

借鉴 `rust-analyzer` 与 Roslyn 不可变快照模型，`jux_lsp` 基于 **`lsp-server` + `lsp-types`（纯 `crossbeam-channel`、零 Tokio 侵入）** 与 `serde_json` 构建协议层，并将状态修改与耗时计算严格拆分为两个执行域（Unix 下配合 `tikv-jemallocator` 的 `dirty_decay_ms` 主动将空闲内存归还 OS，稳守 `< 200 MB` RSS 红线；仅当 M4 真实火焰图证明 JSON 序列化成为瓶颈时再按需评估 `RawValue` 或 SIMD JSON 优化）：

```mermaid
flowchart TD
    Client["IDE Client (VS Code / Neovim / Zed / Helix)"] <-->|"JSON-RPC (Stdio / Socket)"| MainLoop["MainLoop Thread (单线程状态协调, 绝不执行重计算)"]

    MainLoop -->|"didOpen / didChange / didSave"| VFS["jux_vfs (内存 Overlay 覆盖层)"]
    VFS -->|"同步写入新 Revision (微秒级)"| RootDB["Root Salsa Database (写者唯一)"]
    MainLoop -->|"didChangeWatchedFiles (jux.toml / pom.xml)"| Reload["后台异步重建 ProjectModel"]

    RootDB -->|"snapshot() O(1) 无锁克隆只读快照"| Pool["Rayon Worker Pool (高优先级交互队列 + 低优先级后台诊断队列)"]
    Pool -->|"Cancellation 信号自动中止过期请求"| IDE["jux_ide (Completion / Hover / Goto / Rename / Tier 1+2 Diagnostics)"]
    IDE -->|"Result / Cancelled"| MainLoop
```

#### 核心交互体验保证

1. **双优先级任务队列**：
   - **高优交互队列**：`completion`、`signatureHelp`、`hover`、`definition`、`formatting`、`codeAction`，确保按键即时响应（目标 P95 `< 30ms`）；
   - **低优后台队列**：全文件 `diagnostics`、`semanticTokens`、`inlayHints`、后台 `StubIndex` 预热；一旦新编辑到达，旧后台诊断立刻被 Salsa Cancellation 抢占取消。
2. **分级就绪与全局操作安全边界（拒绝全盘阻塞，更拒绝静默改坏代码）**：
   - 打开大型仓库时，LSP 按三级渐进就绪：
     1. **语法即刻就绪**：当前打开文件立即可用格式化、语法诊断与大纲；
     2. **局部语义按需就绪**：挂载 `CompilationView`、JDK `jimage`/`ct.sym` 与 JAR Central Directory，仅按需解压当前文件引用的外部类，快速提供局部补全、Hover 与直接跳转；
     3. **全局反向索引就绪**：后台低优先级完成全仓库 `DeclShape` 扫描。
   - **全局改写三重安全红线**：局部导航与补全在阶段 2 即可响应，但执行全局 `Rename` / 跨文件重构必须**同时满足三项条件**：① 相关项目模型完整（`ModelCompleteness::Complete`，即使已知文件 100% 建完索引，漏掉生成源码根仍不允许安全改写）；② 该快照全局反向索引已就绪；③ 应用编辑时文档版本号匹配。任一不满足即拦截并明确告知用户原因。
3. **坐标系边界严格转换**：所有来自 LSP 客户端的 `(line, utf16_col)` 与发往客户端的诊断/Edit 范围，统一在 `jux_lsp` 协议边界通过 `LineIndex` 与内部 `Utf8Range` 双向转换（含中文与 Emoji 代理对回归覆盖）。

### 3.2 `jux_ide` 核心智能能力矩阵

| 功能 | 底层实现机制 | 关键体验亮点 |
| :--- | :--- | :--- |
| **代码补全 (`completion`)** | 当前块局部类型推断 + `StubIndex` 全局短名索引 + `jux_augment` 合成成员 | 支持预期类型加权排序（Expected-Type Sorting）、自动插入缺失 `import`、Lombok `@Builder`/Getter 瞬间补全、常用 Postfix 模板（`.var`, `.if`, `.for`, `.nn`, `.return`） |
| **精准跳转 (`definition` / `implementation` / `typeDefinition`)** | `jux_sema` 符号解析 + `SuperTypeIndex` 反向查找 | 源码 ↔ `-sources.jar` ↔ 字节码反编译存根无缝穿透；Lombok 虚拟成员精准跳回源注解/字段 |
| **悬停文档 (`hover`)** | `jux_sema` 类型渲染 + Markdown Javadoc 解析器 | 显示完整泛型实例化类型、Valhalla `value`/`identity` 标记、JSpecify/Valhalla 空性状态与渲染后的 Javadoc |
| **全局查找与安全重命名 (`references` / `rename`)** | `StubIndex` / 文本三元组快速粗筛候选文件 → `jux_sema` 逐一精确语义验证 | 百万行仓库重命名仅需解析包含目标标识符的极少数候选文件，兼顾秒级速度与 100% 语义精准（含重写方法链与 Lombok 联动） |
| **语义高亮与内联提示 (`semanticTokens` / `inlayHints`)** | `BodyHir` + `InferenceResult` + 字节码 `MethodParameters` | 展示 `var` 推断类型、Lambda 参数类型、链式调用中间类型、方法形参名提示及空安全标记 |
| **代码重构 (`codeAction`)** | `jux_lint` 统一 `CodeFix` + 结构化 CST 重构引擎 | 一键修复所有 Lint 规则、Organize Imports、Generate Constructor/Override、Extract Local Variable/Method、自动在传统类与 `record` / `value class` 间辅助转换 |

---

## 4. 存量项目零摩擦接管与迁移（`jux_migrate`）

汲取 `vite-plus (vp migrate)` 与 Astral 的渐进采纳策略，`jux` 允许开发者以**零迁移成本**逐步升级：

1. **只读无缝接管（无需改项目配置）**：
   - 在任意现有 Maven (`pom.xml`) 项目目录中直接运行 `jux fmt`、`jux lint`、`jux check` 或打开编辑器连接 `jux lsp`，`jux_project` 内置的纯 Rust Maven 适配器毫秒级计算模块拓扑与本地 `~/.m2/repository` / CAS 映射，开箱即用。
2. **一键迁移命令（`jux migrate`）**：
   - `jux migrate --from maven`：读取单模块或多模块 `pom.xml`（含 Parent POM、BOM、依赖排除、编译版本、APT 处理器），生成整洁的 `jux.toml` + `jux.lock`（自动附带 `resolver = "maven-compat"` 选项确保依赖树 100% 等价），并输出无法静态映射的自定义 Maven Plugin 清单供人工确认；
   - `jux migrate --from checkstyle` / `--from gjf`：自动将现有 `checkstyle.xml`、`.editorconfig` 映射为 `[fmt]` 与 `[lint]` 配置节，降低团队切换的心理与工程门槛。
