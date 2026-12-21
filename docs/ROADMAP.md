# `jux` 完整工程路线图（Master Roadmap）

> **`jux` — The Unified Java Toolchain**
>
> 本路线图是 [架构设计文档集](./architecture/README.md) 与 [核心不变量契约](./architecture/00-core-contracts.md) 的工程执行蓝图，定义了从 `Phase 0` 契约验证到 `v1.0.0` 稳定发布的里程碑、可执行验证目标、显式 Non-Goals、可证伪的 Go/No-Go 验收门禁与风险缓解预案。

---

## 1. 路线图执行哲学

1. **先验证契约，再实现完整前端**：M0 用 Spike A 与 Spike B 验证了增量分析和构建缓存契约。原型已退役，CI 直接测试正式实现。
2. **垂直切片，尽早交付真实价值（Vertical Slices）**：第一条产品线直奔**无项目模型、零 JVM、零侵入的 `jux fmt --check` / `jux fmt`**（且不被 Spike B 阻塞），让团队在现有 Maven/Gradle 仓库中立刻受益。
3. **先读懂现有构建，再替代现有构建**：M2A 先消费 Maven/Gradle 导出的权威有序视图交付 `jux explain`，不等重写完整个 Maven 求解器就有真实用户；独立 Rust 求解器与增量构建引擎在 M2B 完整交付。
4. **门禁必须有反例（Anti-Vacuous Gates）**：拒绝“什么都不做的空实现也能全绿”的弱标准；每个里程碑同时校验**正例（正确接受/真正干活）**与**反例（正确拒绝/删除产物消失/语义值不变）**。
5. **用对照实验约束性能，而非奖励错误的“零工作”**：改一个公开常量只动一个字符，却理应触发大面积下游重编。性能门禁采用**对照对（Paired Invariants）**：① 扩大**无关**仓库规模，局部编辑不增加无关重算；② 扩大**真正受影响**依赖集合，增量结果仍与干净构建一致。

---

## 2. 全局里程碑拓扑与版本规划

```mermaid
flowchart LR
    M0_WS["M0.1: Workspace + 契约原语"] --> SpikeA["M0.2: Spike A (最小前端早停与快照一致性)"]
    M0_WS --> SpikeB["M0.2: Spike B (固定 javac 保序/常量/APT/平台视图)"]
    SpikeA --> Parser["M0.3: Java 8-25 容错 Lexer/Parser"]
    Parser --> M1A["M1A (v0.1): jux fmt --check / fmt"]
    M1A --> M1B_Lint["M1B-1 (v0.2): Tier 1 语法 Linter"]
    M0_WS -. "独立并行轨道" .-> M1B_JDK["M1B-2 (v0.2): jux jdk + Proxy"]
    SpikeB --> M2A["M2A (v0.3): jux_classfile + 导出视图 + jux explain"]
    M1B_JDK --> M2B["M2B (v0.4): jux.toml + PubGrub/MavenCompat + javacd + jux test + jux x"]
    M2A --> M2B
    M2A --> M3A["M3A (v0.5): Salsa 语义 + JLS 25 LTS + jux check"]
    M1B_Lint --> M3A
    M3A --> M3B["M3B (v0.6-v0.9): 原生 jux lsp + Lombok + 编辑器扩展"]
    M2B --> M4["M4 (v1.0): 生态硬化 + Profile 优化 + 协议 v1 冻结"]
    M3B --> M4
    M4 -. "独立可选发布轨道" .-> Opt["Valhalla 晋升 / WASM 沙箱 / 远程缓存 / jux-gen"]
```

> **关键解耦点**：`M1A (jux fmt)` 仅依赖 `M0.3 (Parser)`，**不被 Spike B 阻塞**；`M1B-2 (jux jdk)` 不依赖 Parser，可独立并行推进；`Valhalla 晋升`、`WASM 沙箱` 与 `远程缓存` 为独立发布轨道，**不作为 `v1.0.0` 阻塞条件**。

| 里程碑 | 目标版本 | 核心定位 | 标志性用户命令 | 关键退出门禁（Go/No-Go） |
| :--- | :--- | :--- | :--- | :--- |
| **M0** | `v0.0.x` | 契约原语 + **先跑 Spike A/B** + Java 8–25 容错前端 | CI 显式注册测试 Target | Spike A/B 正反例全绿（含故意破坏必红自检）；Parser 真识别（合法语料 0 `ERROR` 节点 + 损坏后继成员恢复 + 源码可逆） |
| **M1A** | `v0.1.0` | **首发破局产品**：零侵入纯语法格式化 | `jux fmt --check` / `jux fmt` | 未排版文件 `--check` 非零且不改盘 → `fmt` 匹配审定输出 → 再 `--check` 为零；Text Block 运行时字符串值不变；大仓幂等且零注释丢失 |
| **M1B** | `v0.2.0` | 只读 Tier 1 Lint + JDK 运行时供给 | `jux lint` / `jux jdk` / `java` Proxy | 30–50 条高信噪比规则 + `--fix`；Proxy 开销 CI 上限：Linux `< 5 ms`、macOS `< 10 ms`、Windows `< 30 ms`；同一 JDK 并发安装只发布一份完整目录且失败无半成品残留 |
| **M2A** | `v0.3.0` | **读懂现有构建**：二进制视图与类溯源 | `jux metadata` / `jux explain` | 消费外部导出有序视图（协议 `v0` 实验版）；`--release 8` vs `-source 8 -target 8` 平台视图对齐 `javac`；MR-JAR 选条对齐 `javac`；动态插件诚实报 `Partial` |
| **M2B** | `v0.4.0` | 声明式包管理、增量构建与 `jux x` | `jux build` / `jux test` / `jux run` / `jux x` / `jux migrate` | PubGrub + MavenCompat（双发布样例对齐真实 `mvn`）；删除源码/内部类/停止生成 APT 后旧 `.class` 彻底消失；迁移前后实际发现与执行的测试集合对齐 |
| **M3A** | `v0.5.0` | Salsa 增量语义与单 Pass 深度检查 | `jux check` (Tier 1 + Tier 2) | 固定 `langtools` JDK build、分母清单、已知失败与跳过理由，分别验收“正确接受”与“正确拒绝”且 CI 零 Regression；内置 Lombok 核心合成 |
| **M3B** | `v0.6`–`v0.9` | 原生毫秒级 Language Server 与编辑器生态 | `jux lsp` + VS Code / Zed / Neovim 扩展 | 全局改写强校验三条件（模型完整 + 快照索引就绪 + 文档版本匹配）；三条对照基准入 CI；`jux check` 与 `jux lsp` 100% 一致 |
| **M4** | `v1.0.0` | 生态硬化、Profile 驱动优化与 v1 契约冻结 | 全量稳定命令面 | 百万行仓库长时稳定性与火焰图调优；经过外部导出器往返验证后冻结 `jux.toml`/`jux.lock`/`jux-project.json` v1 |

---

## 3. 分阶段详细工程拆解

### M0（Phase 0）：契约原语、先跑双窄实验（Spike A/B）、再建完整前端

**阶段目标**：按“**最小代码先排雷 → 再完善前端**”顺序执行，先用 CI 显式测试 Target 钉死最脆弱的四份契约（见 [00-core-contracts.md](./architecture/00-core-contracts.md)），同时完成 Java 8–25 LTS 容错语法前端。

#### 新建 Crate
- `jux_base`、`jux_diagnostics`、`jux_lexer`、`jux_syntax`。M0 的两个原型仅用于初期验证，不再作为独立 Crate 维护。

#### 严格执行顺序与任务拆解
- [x] **0.1 Workspace 骨架与核心契约原语（最小启动）**
  - 配置根 `Cargo.toml`（Rust Edition 2024、`[workspace.dependencies]`、`[workspace.lints]`、`[profile.dist]`（保留 `panic = "unwind"` 保障 Salsa 取消）、CI `fmt` + `clippy -D warnings` + `test`）。
  - 在 `jux_base` 中落地：`Utf8Offset` / `Utf8Range`、`Utf16Offset`、`LineIndex`（`memchr` SIMD 换行扫描 + 纯 ASCII 快路径 + 代理对双向转换）、`Idx<T>` / `IdxRange<T>` / `Arena<T>`、`SpecChannel`、`ReleaseTarget`、`PlatformApiMode`、`Digest`。
  - 在 `jux_diagnostics` 中落地 `Diagnostic` / `CodeFix` / `Applicability` 与 TTY 基础渲染（含中文 + 4 字节 Emoji 定位测试）。
- [x] **0.2 并行优先运行 Spike A 与 Spike B（不等待完整 Java Parser！）**
  - **Spike A（早停、位置分离与快照一致性，仅用能识别两个真实方法声明的最小前端）**：
    - 落地 Salsa `file_decl_shape`（无位置，标准 `derive(Eq)`）与 `file_source_map`（`DeclIdx -> Utf8Range`）分离。
    - **用例 1（早停 + 位置更新）**：在文件 A 方法 1 插入 500 行，断言文件 B `infer_body` 重算 **= 0**，文件 A 方法 2 跳转落在最新行号。
    - **用例 2（快照一致性）**：旧快照请求已取得方法 2 的 `DeclIdx`，随后在文件头插入新声明导致序号漂移；断言旧请求要么使用原快照 `DeclSourceMap`、要么被取消，**绝不把旧序号套进新映射**。
    - **用例 3（正例失效验证）**：修改方法 2 公开签名，断言文件 B `infer_body` **确实重算（>= 1）**，防止“永不失效的假快”。
    - **自检红测**：故意把位置塞回 `DeclShape` 或取消分离，断言对应测试必须变红。
  - **Spike B（有序 `CompilationView`、`ActionKey` 与平台视图，直接调用固定版本 `javac`，零 Parser 依赖）**：
    - **用例 1（异构插槽双探针保序）**：对同一搜索路径角色（`class_path`）构造 `[外部 JAR A, 本地模块输出目录, 外部 JAR B]`，放入两个探针类——`X` 仅在 `A` 与输出目录中重复，`Y` 仅在输出目录与 `B` 中重复（三处返回可区分值）。经 JSON 往返导出导入并实际调用 `javac` 后，断言往返路径序列完全一致且运行同时得到 **`X` 来自 `A`、`Y` 来自输出目录**（目录前移破 `X`、后移或丢失破 `Y`）。
    - **用例 2（公开常量内联传播）**：修改上游 `public static final` 常量值，断言下游模块必须重编且运行观测到新值。
    - **用例 3（APT 外部配置敏感）**：只修改未知 APT 读取的外部配置文件，断言生成物必须更新（默认不复用缓存）。
    - **用例 4（平台 API 视图三对照，对齐 JEP 247）**：在 JDK 21 上分别以 ① `--release 8`（历史 release，读 `ct.sym`）、② `--release 21`（与当前 JDK 同版本，读当前 `lib/modules` 并约束可观察系统模块，**不得依赖 `ct.sym` 存在 21 签名**）、③ 不指定 bootclasspath 的 `-source 8 -target 8`（读当前 JDK `lib/modules`）编译测例，断言 `jux` 逻辑视图与三次真实 `javac` 结果分别一致。
    - **自检红测**：故意对搜索路径排序、移位/丢弃中间目录插槽，或错误共享 `--release 8`/`-target 8` 视图，断言对应测试必须变红。
- [x] **0.3 Java 8–25 LTS 容错词法与语法前端（可与 Spike B 并行推进）**
  - `jux_lexer`：手写 `[u8; 256]` 首字节查表 + `memchr` SIMD 零拷贝扫描（不上 `logos`）、`\uXXXX` 快慢双路径与偏移映射、上下文关键字、Text Blocks、Markdown Javadoc (`///`)、未闭合字面量容错恢复。
  - `jux_syntax`：手写递归下降 + Pratt 表达式解析 + 有界记忆化泛型/Lambda 前瞻；Rowan 风格 Full-Fidelity Red-Green CST（评估 `rowan` vs 自研 `triomphe::ThinArc` + 有界 `NodeCache`，严禁长驻进程全局无界驻留字符串；Leading/Trailing Trivia 精确附着）；Chameleon `LAZY_BLOCK`；强类型 AST 视图；JEP 512 紧凑源文件与 JEP 513 灵活构造器序言。
  - 在 `tests/fuzz` 下维护模糊测试目标（例如 `cargo +nightly fuzz run --fuzz-dir tests/fuzz fuzz_lexer`），并建立 `proptest` 可逆测试。

#### 显式 Non-Goals（M0 严禁涉足）
- ❌ 不写持久化磁盘 Stub 缓存或全局 `StubIndex`
- ❌ 不写 Maven POM/仓库网络客户端或 PubGrub 求解器
- ❌ 不把 Java 29 / Valhalla 草案位编码冻结进稳定通道

#### Go/No-Go 验收门禁
1. 正式 CI 门禁覆盖原型契约：`extraction`、`incremental_navigation_gate`、`project_v0_gates`、`platform_jep247_gate`、`mr_jar_jep238_gate`、`incremental_workload_and_contracts_gate` 和 `stale_output_pruning_gate`。
2. **Parser 真识别（反空壳门禁）**：
   - 固定一组覆盖 Java 8–25 语法的合法语料，要求 **0 个 `ERROR` 节点 / 0 恢复错误**，且结构断言命中预期的类、方法、泛型与表达式节点；
   - 固定一组损坏语料，要求语法错误之后的下一个合法成员仍能被完整识别；
   - 开源大仓语料（Guava / Spring / Commons Lang）0 Panic 且 100% 满足 `to_full_string() == src`。

---

### M1A（Phase 1A — `v0.1.0`）：零侵入首发产品 `jux fmt`

**阶段目标**：不等待 Spike B 或任何项目模型，交付可在任意现有 Maven/Gradle 仓库直接接入 CI 的 `jux fmt --check` / `jux fmt`。

#### 新建 Crate
- `jux_fmt`、`jux_cli`（最小命令面：`jux fmt`）

#### 任务拆解
- [x] **1A.1 Wadler–Lindig Doc IR 与注释零丢失引擎**
  - 实现 Doc IR 原语（`Group`, `Indent`, `SoftLine`, `HardLine`, `Fill`, `BestFitting`）与线性布局引擎，采用每线程 `bumpalo::Bump` Arena 分配临时 Doc 节点并按文件 `reset()` 复用。
  - 实现 `CommentsTracker`（Leading/Trailing/Dangling 注释、`// @formatter:off` 保护区、Markdown Javadoc），Debug/Test 断言零注释丢失。
- [x] **1A.2 Java 8–25 全语法排版、Text Block 语义保真与容错保持**
  - 覆盖全量声明、泛型、注解、流式调用链、Lambda、Switch 模式匹配、Text Blocks、Record 与模块声明。
  - **Text Block 值不变专项保护**：严格保留附带空白剥离基准（closing delimiter 缩进关系）、行尾 `\s` 与 `\` 续行转义语义，绝不因重排缩进改变编译后的字符串常量值。
  - 遇到 `ERROR` 节点原样保留错误子树字节；仅做纯语法 **Import 分组排序**与**修饰符顺序规范化**（绝不默认删除疑似未使用导入）。
- [x] **1A.3 风格预设、CLI UX 与并发执行**
  - 内置 `google` / `palantir` / `standard` 预设，支持 `jux.toml [fmt]` 与 `.editorconfig` 基础读取。
  - 支持 `jux fmt`、`jux fmt --check`、`jux fmt --diff`、`--stdin-filename`，基于 `ignore::WalkParallel`（自动尊重 `.gitignore`/`.juxignore`）并发遍历执行；在 `jux_cli` 二进制启用平台默认全局分配器（Unix `tikv-jemallocator` / Windows `mimalloc`），严守零 Tokio 初始化。

#### 显式 Non-Goals
- ❌ 严禁默认删除未使用导入（留待 M3A 带语义证明的 `jux check --fix`）
- ❌ 不启动 JVM，不解析 `pom.xml`/`build.gradle` 依赖

#### Go/No-Go 验收门禁
1. **Formatter 真排版（反空壳门禁）**：对明显未排版的固定测试集，首次 `jux fmt --check` 返回**非零退出码且不修改磁盘文件**；执行 `jux fmt` 后输出与人工审定的黄金文件**逐字节相等**；再次运行 `jux fmt --check` 返回 **0**。
2. **Formatter 不改值（Text Block 语义门禁）**：针对含复杂缩进、空行、`\s` 尾随空白与 `\` 续行转义的 Text Block 测例，用真实 `javac` + `java` 或等价值求值器比较格式化前后的**实际运行时字符串值**，必须 100% 逐字符一致。
3. **大仓幂等与兼容**：Guava / Spring / Commons Lang 语料 100% 幂等、零注释丢失、错误区原样保留；对至少 3 个真实 Maven/Gradle 仓库格式化后执行原生编译测试通过。每次 PR 和推送保留全量语料检查；Guava 和 Spring 当次运行原生冒烟测试，全量原生套件每周及手动触发时运行。Commons Lang 每次运行全量原生套件。

---

### M1B（Phase 1B — `v0.2.0`）：只读 Tier 1 Linter + `jux jdk` 与 Proxy

**阶段目标**：沿两条互不阻塞的并行轨道扩充零侵入工具价值。通用 `jux x <coord>` 因需传递依赖解析，延后至 M2B 避免提前写临时 Maven 逻辑。

#### 新建 Crate
- **轨道 1**：`jux_lint`（Tier 1 引擎）、`jux_migrate`（Checkstyle / `.editorconfig` 映射）
- **轨道 2**：`jux_cache`（基础原子 CAS 与单飞安装锁）、`jux_jdk`

#### 任务拆解
- [x] **1B.1 Tier 1 语法与单文件 Linter（`jux lint`）**
  - 规则注册框架、`// jux-ignore` 与 `@SuppressWarnings` 抑制感知。
  - 交付 **30–50 条高信噪比纯语法/单文件规则** + 结构化 `CodeFix`（`--fix` 迭代无冲突应用）。
  - `jux_diagnostics` 补齐 JSON、SARIF 2.1.0、Checkstyle XML 输出；`jux migrate --from checkstyle`。
- [x] **1B.2 JDK 管理器与 Hardlink Proxy（`jux jdk`）**
  - 稀疏静态 JDK 索引（Temurin / Corretto / Zulu / GraalVM / OpenJDK LTS 及隔离 EA 通道，支持企业镜像覆写）。
  - **中国大陆自动检测与镜像加速**：自动检测用户是否位于中国大陆（遵循显式配置 `JUX_JDK_MIRROR` / `config.toml` 优先，其次结合本地环境与轻量网络探测）；命中时优先使用 CERNET MirrorZ 的二进制 302 端点：Temurin 为 `https://mirrors.cernet.edu.cn/Adoptium/<major>/jdk/<arch>/<os>/<file>`，OpenJDK 为 `https://mirrors.cernet.edu.cn/openjdk/<version>/<file>`。镜像缺失或异常时回退上游；若下载内容的 SHA-256 不匹配，则直接拒绝安装，不再回退。
  - 流式下载（`reqwest` + `rustls`，仅网络命令惰性初始化 Tokio）+ SHA-256 实时校验 + `flate2(zlib-rs)`/`tar` 临时目录解压 + 原子 `rename` 发布 + 跨进程文件锁单飞协调（`fs4` 或 MSRV 1.89+ `std::fs::File::lock`，自动归一化 macOS `Contents/Home`）。
  - `jux_cli` 入口最前端实现 `argv[0]` Hardlink Proxy 路由（`+spec` → `JUX_JDK` → `jux.toml`/`.java-version`/`.sdkmanrc` → 全局默认；Unix `execve` 零开销替换）。

#### 显式 Non-Goals
- ❌ **不做通用 `jux x <coord>`**（thin JAR 需要传递依赖解析，统一归口至 M2B）
- ❌ 不在 Tier 1 塞入需要跨文件类型信息的规则

#### Go/No-Go 验收门禁
1. 非 ASCII（中文 + 4 字节 Emoji）黄金测例下，TTY 下划线、SARIF 范围与 `--fix` 替换 100% 精准对齐。
2. **并发安装与镜像路由可观测语义**：多进程同时触发同一 JDK 安装时，**最终只发布一份完整目录，所有等待者获得同一有效路径；中途强杀或校验失败不留下任何可被误认为成功的半成品目录**；使用可注入的区域检测验证中国大陆自动选择 `/Adoptium/…` 或 `/openjdk/…` 端点、镜像缺失时回退上游、显式配置可覆写，且 SHA-256 不匹配一律拒绝。
3. macOS / Linux / Windows 三平台单二进制发布，Proxy 额外转发耗时的配对中位数须低于平台 CI 回归阈值：Linux `5 ms`、macOS `10 ms`、Windows `30 ms`。

---

### M2A（Phase 2A — `v0.3.0`）：读懂现有构建（二进制视图 + 外部导出协议 `v0` + `jux explain`）

**阶段目标**：在不重写 Maven 求解器的前提下，先消费 Maven/Gradle 导出的权威有序视图，结合原生 `jux_classfile` 交付极具价值的 `jux explain` 与 `jux metadata`，同时通过外部往返实践打磨 `jux-project.json` 实验协议。

#### 新建 Crate
- `jux_classfile`、`jux_project`

#### 任务拆解
- [x] **2A.1 零拷贝二进制字节码与 ABI 引擎（`jux_classfile`）**
  - 安全封装只读 `mmap`（仅用于不可变 CAS JAR 与 JDK 文件；本地输出目录 `.class` 一律 `fs::read`）。
  - `lib/modules`（`jimage`）默认只读目录表、按需定位读取单类（兼容 `jlink --compress`）；能保证底层文件在视图生命周期内不可变时，也可使用只读映射。
  - **`lib/ct.sym`（JEP 247）与运行时映像路由**：按目标与宿主机 JDK 精确区分三种平台 API 视图——受支持历史 `--release N`（`N < jdk.major`）读 `ct.sym`；同版本 `--release N`（`N == jdk.major`）读当前 `lib/modules` 并约束可观察系统模块；无 bootclasspath 的 `-source/-target` 读当前 JDK 映像（`lib/modules`）。同时明确承诺边界：**支持以 Java 8–25 LTS 作为编译目标（`--release 8..25`），但运行 `jux-javacd` 与构建宿主机最低要求 JDK 17+**（原生 JDK 8 `rt.jar` 仅在 Proxy 运行旧程序时透传，不为在 JDK 8 上启动构建提前造兼容层）。
  - **无锁并发 JAR / Multi-Release JAR（JEP 238）读取器**：绕开 `zip::ZipArchive` 的 `&mut self` 串行锁瓶颈，对只读 `mmap` 的 CAS JAR 与 `ct.sym` 自研只读 **ZIP / ZIP64 Central Directory** 索引与 `(ArchiveId, ReleaseTarget, Fqn)` 视图选择，按需条目由各线程用 **`flate2`（`zlib-rs` 纯 Rust SIMD）无锁并行解压**；只读物理档案句柄通过 `arc-swap`/`papaya` 无锁缓存共享（`zip` 仅用于写入打包）。
  - 同版本 `--release` 不依赖宿主版本 `.sig`。JDK 24 起，`javac` 使用不带运行时 `ModuleResolution` 标记的签名视图；`jux` 从宿主映像重现这一可见性差异，`-source/-target` 仍保留运行时标记的约束。
  - Java 8–25 LTS 完整 `.class` 解码（Lazy Constant Pool、`Signature`、可见/不可见注解与类型注解、`Record`、`PermittedSubclasses`、`NestHost/Members`、`Module`、`MethodParameters`、`ConstantValue`）；未知高版本或实验标志位返回可解释的 `UnsupportedClassVersion`。
  - 确定性 `PublicAbiFingerprint`（BLAKE3，含 `ConstantValue` 与 `SpecChannel` 命名空间）。
  - 分别建立三个独立基准：`jimage` 目录索引、单 `.class` 按需解码、全量签名解码。
- [x] **2A.2 实验版 `jux-project.json`（`schema_version = 0`）与 `jux explain`**
  - 发布**版本化实验协议 `jux-project.json` v0**：保持 `ordered_classpath`、`ordered_modulepath`、`ordered_upgrade_modulepath`、`ordered_processor_path` 四类搜索路径角色严格分立，**每种角色内部**采用支持 `ExternalJar` 与 `ModuleOutput` 任意交错排布的保序列表，并保留 `logical_filename` 与 `completeness` 字段。
  - 提供极轻量 Maven / Gradle 导出器（直接从真实 Maven/Gradle 导出权威有序编译视图）+ 纯静态补充检查（发现未导出或动态插件缺口时诚实标记 `ModelCompleteness::Partial`）。启动构建工具前，静态发现与审计先拒绝无法读取或格式错误的构建描述；成功导出后，再根据权威模块与源码根重新审计，区分已解决与仍存在的完整性缺口，包括生成源码。两次检查不可互换：若将前置审计移到导出后，例如次级 Gradle 构建描述含无效 UTF-8 时，外部构建工具可能在描述错误报告前执行；静态检查并不验证所有 Gradle DSL。
  - 交付 **`jux metadata`** 与 **`jux explain`**：秒级回答“类 `com.foo.Bar` 实际从哪条搜索路径条目加载、选中了哪层 MR-JAR、是否被前置条目遮蔽、为何在当前 `--release` 下不可见”。

#### 显式 Non-Goals
- ❌ **M2A 不实现独立的 Rust Maven 依赖求解器**（避免写两套临时 Maven 逻辑，求解器与 `MavenCompat` 等价性归口 M2B）
- ❌ M2A 不冻结长期 v1 协议承诺（先以 `v0` 经过外部导出器往返验证）

#### Go/No-Go 验收门禁
1. JDK 21 上分别以 `--release 8`、`--release 21`（不依赖 `ct.sym` 中存在 21 签名）和无 bootclasspath 的 `-source 8 -target 8` 查询平台 API，结果与三次真实 `javac` 分别一致。
2. 同一 MR-JAR 在 release 8 与 release 17 下选中与 `javac` 完全相同的条目。
3. `[JAR A, 本地模块输出目录, JAR B]` 双探针测例（`X` 重复于 A/目录、`Y` 重复于目录/B）经 `jux-project.json` v0 往返导出导入后，同时得到 `X` 来自 A、`Y` 来自目录。
4. 含动态生成源码根且未被静态覆盖的项目，必须返回 `ModelCompleteness::Partial` 与明确缺口说明。

---

### M2B（Phase 2B — `v0.4.0`）：声明式包管理、增量构建引擎与 `jux x`

**阶段目标**：交付完整的声明式包管理（`jux.toml` + `jux.lock`）、独立 Rust 双模式求解器、常驻编译服务 `jux-javacd`、保守可信增量构建与测试运行器，以及通用 `jux x`。

#### 新建 Crate
- `jux_manifest`、`jux_maven`、`jux_resolver`、`jux_javacd`、`jux_build`（编译服务和测试运行器的 Java 源码分别内嵌在后两个 Crate 的 `java/` 目录中）

#### 任务拆解
- [x] **2B.1 声明式清单、锁文件、单文件脚本与通用 `jux x`**
  - `jux_manifest`：完整解析 `jux.toml`（单项目 + Workspace + BOM + 隔离 `[annotation-processors]` + `[tasks]`）与跨平台 `jux.lock`（包目录词典序排序 + Classifier + SHA-256）。
  - JEP 512 紧凑源文件 `/// jux` 内联依赖头（`jux run Script.java`）。
  - 基于完整传递依赖求解器落地通用 **`jux x <coord>`（`juxx`）**，支持 thin JAR 及其完整传递依赖的隔离执行。
- [x] **2B.2 并发仓库协议、双模式求解器与自动模块名保真**
  - `jux_maven`：完整 Effective POM（`<parent>`、BOM `import`、属性插值、`<relocation>`、`<exclusions>`、OS/Arch Profile）、Gradle `.module`（仅 `PubGrub` 模式读取）、`reqwest(rustls)` HTTP/2 并发连接池、归一化元数据 `rkyv`（`bytecheck` 校验）本地缓存、凭证与 `~/.m2/settings.xml` 只读回退。
  - `jux_resolver`：`ResolutionProfile::PubGrub` 与 **`ResolutionProfile::MavenCompat`**（全链路兼容：纯 POM 忽略 `.module` + Maven scope/排除 + BFS 最近优先声明序）。
  - `jux_cache`：全局 CAS 零拷贝 `@argfile` + `--module-path` 无显式模块名 JAR 的零拷贝硬链接/符号链接/`reflink-copy` CoW `logical_filename` 映射（放进 CAS 前后自动模块名 100% 不变）。
- [x] **2B.3 `jux-javacd` 常驻编译服务、产物清理与保守缓存构建**
  - `jux_javacd`（`crates/jux_javacd/java/`）：按 JDK 隔离的守护进程、手写大端长度前缀二进制帧 IPC（零 Java 外部依赖）、`ForwardingJavaFileManager` 元数据缓存、**`javax.tools.Diagnostic` UTF-16 → UTF-8 显式边界转换**、空闲退出与直连 `javac` 回退。
  - `jux_build`：Workspace DAG 并发调度、Stat-First（`mtime + size`）+ BLAKE3 增量扫描（显式包含受管生成源码根而不被 `.gitignore` 误过滤）、严格保序 `ActionKey`、Public ABI Compile Avoidance（含 `ConstantValue`）、四级保守 `CachePolicy`（未知 APT 默认不缓存且严禁上传共享缓存）、**精确陈旧产物清理（Stale Output Pruning）**。
  - `jux test`：内嵌 JUnit Platform 启动器并发跑测（默认真实执行不假绿，仅显式标记纯单元测试 + `--cache` 允许复用），输出结构化测试发现与执行清单。
  - `jux task` 与 `jux migrate --from maven`。

真实 Maven 对照固定在 Apache Commons Geometry 与 Commons Numbers 的发布提交。迁移器报告不能直接转换的 Maven 插件和带过滤或路径重映射的资源配置。

#### 显式 Non-Goals
- ❌ 不重写 Java 字节码发射器
- ❌ 不引入远程分布式缓存服务端（留待独立轨道）

#### Go/No-Go 验收门禁
1. **`MavenCompat` 双发布等价校验**：用 POM 与 `.module` 表达不同依赖的真实/构造双发布样例，对比真实 Maven 的 compile/test/runtime 有序路径，逐项完全一致。
2. **产物消失增量一致性（防陈旧 `.class` 门禁）**：
   - 分别测试“删除一个 `.java` 源码文件”、“删除一个内部类”、“APT 停止生成某个辅助类”三种场景 → 执行增量构建 → **对比完整输出目录文件清单与干净构建**，旧 `.class` 必须彻底消失；若下游仍引用已删除类，增量构建与干净构建必须以相同编译错误失败。
3. **迁移测试调用数等价门禁（含参数化测试）**：至少 2 个真实多模块 Maven 项目经 `jux migrate --from maven` 迁移后，校验 `jux test` 与原 `mvn test` 实际发现并执行的**测试调用总数（含动态/参数化调用）**一致；另配专用参数化测试 fixture（如 20 组参数仅最后 1 组失败），原 Maven 与 `jux test` 必须执行相同调用次数且都在该组失败。
4. **热增量对照工作量基准（区分冷扫与常驻热路径）**：扩大无关模块数量时，同步记录**实际调用 `javac` 模块数、枚举路径数与读取/哈希字节数**（一次性 CLI 若无文件变更日志则如实报告扫描成本，不虚标零扫描）；改实现跳过下游 `javac`；改 `public static final` 常量必重编下游；改 APT 外部配置必重新生成；中文/Emoji 编译诊断精准定位；自动模块名放入 CAS 前后不变。

---

### M3A（Phase 3A — `v0.5.0`）：Salsa 增量语义引擎、JLS 25 LTS 类型系统与 `jux check`

**阶段目标**：构建与 IDE 共享的纯 Rust 增量语义引擎，通过固定分母的 OpenJDK `langtools` 规范测试集检验类型系统一致性，交付单 Pass `jux check`。

#### 新建 Crate
- `jux_vfs`、`jux_stub`、`jux_db`、`jux_hir`、`jux_types`、`jux_augment`、`jux_sema`

#### 任务拆解
- [x] **3A.1 持久化 `DeclShape` 索引与 Salsa 数据库**
  - `jux_vfs`：统一磁盘文件与内存覆盖层。
  - `jux_stub`：紧凑二进制 `DeclShape`（无位置信息，基于 `rkyv` + `bytecheck` 校验持久化与自愈重建，按 `spec_channel` 隔离缓存，合并包 `mmap` / `< 64 KB` 零散文件 `fs::read`）+ 无锁 `StubIndex`（`ShortNameIndex`/`FqnIndex`/`SuperTypeIndex`/`AnnotationIndex`）。
  - `jux_db`：接入 `CompilationViewInput`（含 `PlatformApiMode` 与 `ModelCompleteness`）、`PhysicalArchiveInput`，完整落地 `file_decl_shape` / `file_source_map` 分离、快照一致性与抢占式取消。
- [x] **3A.2 统一符号层与 JLS 8–25 LTS 类型引擎**
  - `jux_hir`：源码与字节码统一符号模型（安全 `u32` `Idx<T>` 句柄）、方法体 HIR 降级与 `SourceMap`。
  - `jux_types`：Interned `Type`（原生预留 `ClassFlavor` / `Nullness` 扩展槽）；JLS §18 泛型约束求解器、Poly Expressions、§15.12 三阶段重载决议、捕获转换、Sealed 穷举；统一空安全格（JSpecify + 存量注解）+ 方法内 CFG（空缩窄、Definite Assignment、`AutoCloseable` 资源跟踪、JEP 513 序言校验）；`TypeKind::Error` 静默吸收防错误雪崩。
  - 搭建 `tests/conformance/` 自动化基线：锁定具体 OpenJDK JDK 17 / 21 / 25 LTS build 标签、明确测试集分母清单、已知失败清单与每条跳过的明确理由。
- [x] **3A.3 虚拟成员合成与 `jux check`（Tier 2 Single-Pass）**
  - `jux_augment`：原生合成 `record` / `enum` / JEP 512 隐式类与 Lombok 核心注解（`@Data`/`@Value`/`@Getter`/`@Setter`/`@Builder`/`@SuperBuilder`/`@Slf4j`/构造器注解 + `lombok.config`）。
  - `jux_sema`：K2 风格只读 `AnalysisSession` 门面。
  - `jux_lint`（Tier 2）：单 Pass 叠加高价值 Error Prone / SpotBugs / 空安全规则，以及**具备完整语义证明的未使用 Import 清理 `CodeFix`**，接入 `jux check` / `jux check --fix`。

#### Go/No-Go 验收门禁
1. **双层可判定 Conformance 门禁**：
   - **必过核心清单（不可豁免）**：按承诺支持的 Java 8–25 特性建立精炼必过正负例清单，100% 通过；负例（应报错程序）**至少核对诊断类别与源码位置**，防止因完全无关的错误被误判为“正确拒绝”；
   - **大规模 `langtools` 趋势基线**：锁定具体 JDK 17 / 21 / 25 LTS build、固定分母清单、已知失败及跳过理由，分别统计“正确接受”与“正确拒绝”，CI 强制**零 Regression**。
2. 完整语义引擎下复验 Spike A 全部 3 条用例（早停 0 重算、快照一致性、公开签名变更必重算）。
3. 真实 Spring + Lombok 仓库运行 `jux check` 零误报雪崩、零 Panic。

---

### M3B（Phase 3B — `v0.6.0` → `v0.9.0`）：原生毫秒级 `jux lsp` 与编辑器生态

**阶段目标**：交付低内存、无全局锁、安全边界清晰的原生 Java Language Server，开箱支持 `jux.toml` 与存量 Maven/Gradle 项目。

#### 新建 Crate
- `jux_ide`、`jux_lsp`（及薄编辑器扩展：VS Code / Zed / Neovim）

#### 任务拆解
- [x] **3B.1 无锁并发主循环、分级就绪与全局改写安全闸门（`v0.6.0`）**
  - `jux_lsp`：基于 `lsp-server` + `lsp-types`（纯 `crossbeam-channel`、零 Tokio 侵入）构建单线程 `MainLoop` 唯一写者 + 只读 `AnalysisSnapshot` Worker Pool + 双优先级队列 + 抢占式取消 + 边界 UTF-16/UTF-8 坐标转换；Unix 下调优 `tikv-jemallocator` 的 `dirty_decay_ms` 稳守 `< 200 MB` RSS 红线。
  - 三级渐进就绪（语法即刻 → 局部语义按需 → 全局反向索引后台预热）。
  - **全局改写（`Rename` / 跨文件重构）强制三重前置校验与未打开文件 TOCTOU 防护**：
    1. **相关项目模型完整（`ModelCompleteness::Complete`）**；
    2. **该快照的全局反向索引就绪**；
    3. **打开文档版本号精确匹配 + 未打开磁盘文件保守处理**：对客户端已打开文档使用 LSP `VersionedTextDocumentIdentifier` 保护；对未打开的磁盘文件，因服务端返回 edit 后到客户端落盘前仍存在磁盘被外部修改的 TOCTOU 窗口，无法保证原子校验时须明确标记需用户预览确认（`needsConfirmation`）或在落盘前失败拒绝，**绝不宣称无条件安全**。
- [x] **3B.2 完整语言智能与重构能力（`v0.7.0`–`v0.8.0`）**
  - 补全（预期类型排序、Auto-Import、Lombok/Record 合成成员、Postfix 模板）。
  - 跳转（Definition / Implementation / Type Definition：源码 ↔ `-sources.jar` ↔ 反编译存根 ↔ Lombok 注解）。
  - Hover（完整泛型签名、空安全状态、Markdown Javadoc）。
  - `Find Usages` 与安全 `Rename`、Semantic Tokens、Inlay Hints（`var` + 字节码 `MethodParameters`）、Code Actions（复用全部 `CodeFix` + Extract Local/Method + Organize Imports）。
- [x] **3B.3 存量工程接入与编辑器发布（`v0.9.0`）**
  - 监听外部构建变更重载 `CompilationView`；发布 VS Code、Zed、Neovim 官方薄适配扩展。

#### Go/No-Go 验收门禁
1. **模型不完整与未打开文件 TOCTOU 防误改门禁**：
   - 构造漏掉生成源码根（`ModelCompleteness::Partial`）但已知文件 100% 建完索引的项目：局部导航可用，全局 `Rename` 必须拦截；
   - 增加客户端级测例：在服务端返回跨文件 `Rename` 编辑后、客户端应用前修改一个**未打开磁盘文件**，验证流程拒绝静默覆盖或强制预览确认。
2. **对照工作量与端到端延迟基准入 CI**：
   - 首次打开仓库三级计时 + 打开源码数/解压 `.class` 字节数（冷/热缓存分别报告）；
   - 连续编辑方法体：同步报告**版本匹配的端到端 P95 延迟、取消后浪费的 CPU、`infer_body` 重算次数、RSS**，并扩大无关仓库规模验证无多余重算，同时测试公开签名变更确认下游精准失效。
3. 同一仓库运行 `jux check` 与 `jux lsp` 的诊断集合、错误码、中文/Emoji 位置与 `CodeFix` **100% 一致**。

---

### M4（Phase 4 — `v1.0.0`）：生态硬化、Profile 驱动优化与稳定契约冻结

**阶段目标**：聚焦稳定性、实测性能调优与协议冻结，按时交付可信的 `v1.0.0`；**不将外部不可控特性绑进 `v1.0.0` 阻塞路径**。

#### `v1.0.0` 核心收口项
- [x] **Profile 驱动的性能调优**：基于真实百万行仓库（Spring / Kafka / Elasticsearch）的工作量计数器、`divan` 分配计数与火焰图数据，针对真实瓶颈做定点优化（仅当实测 Profile 证明必要时，才按需评估 `snmalloc-rs` 对照、`libdeflater`、`sonic-rs`、PGO/BOLT、额外批处理树表示或底层内存压缩）。
- [x] **协议 v1 正式冻结**：经过 M2A–M3B 期间与 Maven/Gradle/Bazel 外部导出器的往返实战检验后，正式冻结 `jux.toml` v1、`jux.lock` v1 与 `jux-project.json` v1 长期兼容承诺。
- [x] **全平台安装器与文档站**：全平台安装器与完整用户/迁移文档站。
- [ ] **7×24 长时稳定性**：7×24 连续编辑压力与内存泄漏检测（当前仅有每周 5 分钟定时门禁，7×24 连续运行尚未实现）。

#### 独立可选发布轨道（不阻塞 `v1.0.0`，成熟即独立发布）
- **轨道 A：Project Valhalla / JDK 29+ 规范晋升**：持续在 `SpecChannel::Experimental` 跟踪 OpenJDK EA 构建；待相关 JEP 正式定稿与 GA 发布后无重构晋升至稳定通道。
- **轨道 B：企业级自定义规则扩展**：声明式 AST/符号 Query DSL + 可选 WASM Component 规则沙箱（硬 Fuel / 内存上限）。
- **轨道 C：远程构建缓存与 `jux-gen` 增量代码生成**：对接标准 HTTP / Bazel Remote Cache（仅允许 `CacheablePure` 与完备输入动作上传）及 Roslyn `IIncrementalGenerator` 风格的声明式增量代码生成协议。

---

## 4. Crate 渐进诞生时序矩阵

遵循“绝不提前建空 Crate”原则，目标 Crate 随里程碑按需引入：

| 里程碑 | 新增 Crate | 累计产品 Crate 数 |
| :--- | :--- | :---: |
| **M0** | `jux_base`, `jux_diagnostics`, `jux_lexer`, `jux_syntax` | 4 |
| **M1A** | `jux_fmt`, `jux_cli` | 6 |
| **M1B** | `jux_lint` (Tier 1), `jux_migrate` (Checkstyle), `jux_cache`, `jux_jdk` | 10 |
| **M2A** | `jux_classfile`, `jux_project` | 12 |
| **M2B** | `jux_manifest`, `jux_maven`, `jux_resolver`, `jux_javacd`, `jux_build` | 17 |
| **M3A** | `jux_vfs`, `jux_stub`, `jux_db`, `jux_hir`, `jux_types`, `jux_augment`, `jux_sema` | 24 |
| **M3B** | `jux_ide`, `jux_lsp` | 26* |

*\*注：`crates/jux_javacd/java/` 和 `crates/jux_build/java/` 为内嵌 Java 源码目录，不单独计入产品 Crate 数。*

---

## 5. 关键技术风险登记册与缓解预案

| 风险项 | 严重度 | 早期预警信号 | 工程缓解与止损预案 |
| :--- | :---: | :--- | :--- |
| **JLS §18 泛型推断与重载决议边界极其复杂** | 高 | 固定分母 `langtools` 的接受/拒绝通过率停滞 | 坚持 Conformance-First 逐项对齐官方用例；区分“正确接受”与“正确拒绝”双指标；错误子表达式由 `TypeKind::Error` 静默吸收防止雪崩 |
| **Lombok 长尾特性与多注解交互组合爆炸** | 高 | 真实 Spring 项目出现无法识别的合成方法/构造器 | M3A 覆盖 95% 高频注解 + `lombok.config`；冷门长尾注解支持显式回退至“读取 `jux build` 生成的 `.class` 字节码”逃生舱 |
| **Gradle 图灵完备插件无法静态求值** | 中高 | 存量 Gradle 项目缺失源码根或依赖 | M2A 优先采用极轻量 Gradle 导出脚本输出权威 `jux-project.json`；静态降级时强制标记 `ModelCompleteness::Partial` 并拦截不安全的全局 `Rename` |
| **Maven POM 历史怪癖与双发布差异** | 中 | `MavenCompat` 与真实 `mvn` classpath 出现偏差 | M2A 先直接消费 Maven 导出视图；M2B 独立求解器用双发布（POM vs `.module`）对抗样例与真实 `mvn` 逐项比对 |
| **陈旧构建产物与未知 APT 隐蔽副作用** | 高 | 删除源码后旧 `.class` 残留，或改 APT 配置未触发重生成 | M2B 强制实现陈旧产物精确清理并做删除后全清单对照干净构建；未知 APT 默认 `UncacheableByDefault`，严禁上传共享缓存 |
| **Valhalla / 未来 JEP 草案在定稿前变动** | 中 | 新 EA build 调整标志位或语法 | 严格隔离在 `SpecChannel::Experimental` 与独立缓存命名空间，且作为独立发布轨道不阻塞 `v1.0.0` |
| **跨平台文件系统与编码差异（Windows 路径/硬链接/UTF-16）** | 中 | Windows CI 出现自动模块名失败或诊断位置偏移 | M0 起纳入 Windows CI 与中文 + 4 字节 Emoji 测例；硬链接失败优雅降级为符号链接/受控复制 |

---

## 6. 早期实施顺序（历史记录）

早期开发分三步完成最小可执行闭环：

1. 初始化根 Workspace（`jux_base`、`jux_diagnostics`），把 **Spike A**（最小前端早停 + 快照一致性 + 公开签名失效 + 破坏即红）与 **Spike B**（固定 `javac` 异构保序 + 常量内联 + APT 外部配置 + `--release 8` vs `-source 8 -target 8` + 破坏即红）作为**真实 CI Cargo test target** 跑绿；
2. 同步推进 `jux_lexer` + `jux_syntax`（通过合法语料 0 `ERROR` + 损坏恢复 + 可逆性门禁）；
3. 落地最小 `jux_fmt` + `jux_cli`，让一个真实未排版 Java 文件（含 Text Block、注释与中文/Emoji）完整走通 **`jux fmt --check` 失败（不改盘）→ `jux fmt` 改写（匹配审定输出且 Text Block 值不变）→ `jux fmt --check` 成功**！
