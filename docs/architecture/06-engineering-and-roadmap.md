# 06. Rust 工程规范、性能预算与分阶段演进路线图

> 本章定义 `jux` 代码库的 Rust 工程纪律、可量化性能/内存红线、测试与安全保障体系，以及从 Phase 0 到 Phase 3 的清晰落地路线图。

---

## 1. Rust 工程规范与代码库纪律

严格遵循项目根规则 [AGENTS.md](../../AGENTS.md) 与 `rust-best-practices`：

### 1.1 Workspace 与依赖治理

- **Rust Edition & MSRV**：全 Workspace 统一采用 **Rust Edition 2024**；在根 `Cargo.toml` 明确声明 `workspace.package.rust-version`（MSRV），仅使用稳定版特性（严禁在 stable 工具链上启用 nightly 特性）。
- **发布构建 Profile 与 Salsa Unwind 铁律**：根 `Cargo.toml` 除默认 `[profile.release]` 外提供正式分发用的 `[profile.dist]`（`lto = "thin"`、`codegen-units = 1`、`strip = "symbols"`）；**严禁对含 `salsa` 的二进制设置 `panic = "abort"`**（Salsa 协作式取消 `salsa::Cancelled` 依赖 `panic = "unwind"` 在工作线程边界安全捕获）。
- **依赖集中管理**：**每一个第三方依赖与内部 Crate 版本均在根 `Cargo.toml` 的 `[workspace.dependencies]` 中统一声明**，子 Crate 仅通过 `{ workspace = true }` 引用，按里程碑按需引入（不为尚未诞生的 Crate 提前添加未使用依赖）；CI 定期运行 `cargo tree --duplicates`、`cargo deny` 与 `cargo audit` 控制编译时间、二进制体积与供应链风险。
- **集中 Lint 策略**：在根 `Cargo.toml` 的 `[workspace.lints.rust]` 与 `[workspace.lints.clippy]` 统一配置严格规则（开启 `unsafe_op_in_unsafe_fn`、Clippy `pedantic` 核心子集）；源码中严禁 `#![deny(warnings)]`，统一在 CI 使用 `cargo clippy --all-targets --all-features -- -D warnings` 门禁，极少数例外使用最窄粒度的 `#[expect(clippy::..., reason = "...")]`。

### 1.2 关键核心依赖选型建议

> 逐项审慎评估（含采纳/调整/延后/避坑理由与按里程碑引入矩阵）详见 [high-perf-lib.md](../high-perf-lib.md)。

| 领域 | 推荐 Crate | 选型理由与约束边界 |
| :--- | :--- | :--- |
| **内存分配器** | Linux/macOS：`tikv-jemallocator`；Windows/兜底：`mimalloc`（仅限 `jux_cli` / `jux_lsp` 二进制） | 兼顾短命 CLI 与长驻 LSP 跨线程释放；`jemalloc` 可通过 `dirty_decay_ms` 稳定归还空闲内存给 OS（守住 `< 200 MB` RSS）并支持堆剖析；`snmalloc-rs` 因 C++20/CMake 交叉编译成本仅留作 M3B/M4 可选压测候选 |
| **增量计算框架** | `salsa` | `rust-analyzer` 与 Astral `ty` 生产验证的增量查询框架（要求二进制保持 `panic = "unwind"`） |
| **并行调度** | `rayon` + `crossbeam-channel` | Work-Stealing 数据并行与 LSP 主循环消息通信 |
| **异步网络 I/O** | `tokio` + `reqwest`（`rustls`，仅限 `jux_jdk`/`jux_maven`/`jux_cache` 且惰性初始化） | 高并发 HTTP/2 连接池，零 OpenSSL 依赖；严格与纯计算核心 Crate（L0/L1/L3/L4/LSP）隔离，CLI 热路径零初始化开销 |
| **L0 原语与 SIMD 扫描** | `memchr` + `jux_base` 自研 `Utf8Offset`/`Utf16Offset`/`Arena<T>`/`Idx<T>`/`IdxRange<T>` | `memchr` SIMD 加速 `LineIndex`（`memchr2` + ASCII 快路径）与 `jux_lexer`；自研零依赖契约原语替代 `text-size`/`la-arena`，避免第三方类型泄漏 |
| **短字符串与驻留** | `smol_str`（不可变短串）+ L3 `salsa::interned`（语义驻留） | `smol_str` ≤23B 内联零分配、>23B `O(1)` 克隆且 Drop 即释放；**严禁在长驻 LSP 中使用永不释放的进程级全局 `lasso::ThreadedRodeo`** |
| **语法树与内部集合** | `rowan` 或自研 `triomphe::ThinArc` CST；不可变 IR 优先 `IdxRange<T>`/`Box<[T]>`，可变小集合按需 `smallvec`/`thin-vec` | `triomphe::Arc` 省去 8 字节 `Weak` 计数；有界 `NodeCache` 仅驻留关键字/高频短 Token；`jux_diagnostics` 公共 API 保持标准 `Vec` |
| **持久化零拷贝缓存** | `rkyv`（强制 `bytecheck` 校验）+ `memmap2` | 用于 `$JUX_CACHE/stubs/` 与 `$JUX_CACHE/metadata/` 冷启动零分配加载；带 `magic + schema + spec_channel + blake3` 头与自愈重建；`< 64 KB` 零散文件直接 `fs::read` 至对齐缓冲防 `SIGBUS`/TLB 开销 |
| **依赖求解器** | `pubgrub` | Rust 原生 CDCL 冲突学习求解器，与 `uv` 同源 |
| **哈希、集合与无锁缓存** | `blake3`、`sha2`、`rustc-hash`、`foldhash`、`indexmap`、`arc-swap`、`papaya` | 整型键用 `FxHashMap`，字符串/外部键用 `foldhash`；影响 `ActionKey`/ABI/锁文件/诊断顺序的一律 `IndexMap`/`BTreeMap`；`arc-swap`/`papaya` 仅用于不可变内容寻址物理档案缓存 |
| **序列化、目录与压缩** | `serde`、`toml`、`serde_json`、`quick-xml`、`flate2`（`zlib-rs`）、`tar`、`zip`（仅写入）、`ignore`、`bumpalo` | `jux_classfile` 用 `memmap2` + 自研只读 ZIP/ZIP64 Central Directory + 无锁并行 `flate2(zlib-rs)` 绕开 `zip::ZipArchive` `&mut self` 串行锁；`bumpalo` 用于 `jux_fmt` 单文件 Doc IR Arena；`ignore` 用于 `fmt`/`lint` 并发遍历 |
| **文件系统与协议** | `fs4`（或 MSRV 1.89+ `std::fs::File::lock`）、`reflink-copy`、`lsp-server` + `lsp-types`、`notify` | 跨进程安装单飞锁、CoW 零拷贝兜底、纯 `crossbeam-channel` 零 Tokio LSP（`sonic-rs` 仅待 M4 火焰图证实后评估） |
| **CLI 与诊断** | `clap`、自研轻量 TTY/SARIF 渲染器（`jux_diagnostics`）、`jux_base::trace`（零第三方依赖的 Chrome Trace 记录器） | 工业级 CLI 参数体验、非 ASCII 精准渲染与 `JUX_TRACE_CHROME` 粗粒度事件追踪；`tracing` 细粒度阶段埋点留待 M4 评估 |
| **测试与基准** | `insta`（快照）、`proptest`（属性）、`divan`（含 `AllocProfiler`） / `criterion`（基准） | 全面覆盖 CST、Formatter、诊断输出、精确分配计数与吞吐回归 |
| **插件沙箱** | `wasmtime`（独立可选轨道 feature） | 支持 Fuel 计费与内存硬上限的工业级 WASM 运行时 |

### 1.3 类型、错误、并发与 Unsafe 铁律

1. **Library vs Application 错误分层**：
   - 所有库 Crate（`jux_*`）定义精炼、可操作的领域错误类型（`thiserror` 实现 `Error + Display + Send + Sync + 'static`），绝不在库公共 API 暴露 `anyhow::Error`；
   - 仅顶层入口 Crate（`jux_cli`、`jux_lsp`）使用 `anyhow` 聚合展示上下文。
2. **让非法状态无法表示**：
   - 跨 Crate 公开枚举标记 `#[non_exhaustive]`；
   - 公共函数**禁止使用 `bool` 参数**（改用显式枚举如 `ParseMode::Full` / `ParseMode::Chameleon`、`ResolveMode::PubGrub` / `ResolveMode::MavenCompat`）；
   - 所有核心 ID 使用 `#[repr(transparent)]` Newtype，严禁裸 `usize`/`u32` 混用；
   - 所有需跨线程共享的核心句柄（如 `AnalysisSnapshot`、`ProjectModel`）通过编译期 `const fn assert_send_sync<T: Send + Sync>()` 钉死并发契约。
3. **严格 `unsafe` 最小化与健全边界**：
   - 全代码库仅在经过性能实证的极窄边界允许 `unsafe`（典型如 `jux_classfile` 对不可变只读 CAS JAR / `jimage` 的 `mmap` 封装，或 `jux_syntax` 底层连续字节缓冲区优化）；
   - 每个 `unsafe` 块必须附带完整 `// SAFETY:` 不变量证明，并作为独立子模块暴露 100% 安全 API；所有含 `unsafe` 的纯内存逻辑均需通过 **Miri** 检查。
4. **内置可观测性与性能剖析**：
   - 已实现（`jux_base::trace`，零第三方依赖；未启用时每次 `span` 仅一次原子读、无分配无锁）：设置 `JUX_TRACE_CHROME=<path>` 后记录 Chrome Trace Event JSON `{"traceEvents":[...]}`，事件为完整 span（`"ph":"X"`），可直接由 Perfetto / `chrome://tracing` 打开；`jux_cli` 在 `proxy::try_dispatch_argv0()` 与 `Cli::parse()` 之后初始化追踪并在退出时刷新收尾（初始化失败报错并以 2 退出，刷新失败输出警告并以 2 退出）。当前覆盖 `main.rs` 的 `cli` 粗粒度 span（所有命令）以及 `fmt`、`lint`、`check`、`build`、`lsp` 子命令各自 span；argv0 Proxy 路径与 `clap` 解析阶段不产生追踪。
   - 已实现微基准：`divan` 基准目标包括 `jux_classfile/classfile_bench`、`jux_syntax/syntax_bench`、`jux_fmt/fmt_bench`、`jux_sema/sema_bench`，通过 `cargo bench -p <crate> --bench <bench>` 运行（`classfile_bench` 需 `JAVA_HOME` 指向 JDK 21 或 25）。
   - 尚未实现（1.0.0 尚无 `tracing` 实现，也未引入 `tracing` / `tracing-chrome` 依赖；后续版本再评估）：对关键阶段（`parse`、`stub`、`classfile_index`、`resolve`、`salsa_query`、`javacd`）打点并基于这些细粒度 span 定位慢查询或慢模块。

---

## 2. 性能度量体系：先证明不做多余工作，再谈吞吐上限

> **首要性能铁律**：最值得押注的优化是让热路径成本与**变化量 `O(|Δ|)`** 成正比，而不是与仓库总量 `O(|Repo|)` 成正比。如果改一个方法仍需扫描全仓，或打开一个文件就解压全部依赖的字节码签名，那么分配器或线程数都不是第一瓶颈。

`jux` 不以模糊口号（如“0ms 跳过”、“全量零延迟”）作为验收标准，而是要求每一项基准明确区分**究竟完成了什么工作**（例如区分“打开 `jimage` 目录表”、“按需解压单个 `.class`”、“全量解码全部类签名”三个完全不同的 benchmark），并以**三条可证伪的端到端场景 + 工作量计数器**作为核心度量：

### 2.1 三条核心可证伪性能承诺

| 场景 | 用户真正关心的完成条件 | 必报工作量计数器（CI 跟踪） |
| :--- | :--- | :--- |
| **1. 首次打开仓库** | 分三级分别计时：<br>① 当前文件语法就绪（格式/语法错误）<br>② 正确解析第一个外部类型（局部补全/Hover）<br>③ 完整全局反向索引就绪（允许全局 `Rename`）<br>*(分别报告无持久缓存 vs 有持久缓存)* | 打开的源码文件数、实际解压的 `.class` 条目数与字节数、前台等待后台任务的时间 |
| **2. 连续编辑方法体** | 从编辑器发出 `didChange` 到收到**对应文档版本**的补全结果（端到端，而非仅计末尾查询函数耗时）；同时配套执行一次**公开签名变更**测试，防止“因漏失效而假快” | P95/P99 端到端延迟、取消后浪费的 CPU 时间、重算的 `infer_body` 次数（方法体编辑应为 1、跨文件调用方为 0）、连续编辑后 RSS |
| **3. 热增量构建** | 严格区分“未调用下游 `javac`”与“整条 CLI 命令墙钟时间”；覆盖三种场景且产物均与干净 `javac` 一致：<br>① 无改动构建<br>② 仅改上游方法实现（Compile Avoidance）<br>③ 修改上游 `public static final` 常量（必须触发下游重编） | 实际调用 `javac` 的模块数、读取与哈希的总字节数、目录遍历数、端到端墙钟时间 |

### 2.2 参考工程包络线（实测校准，非拍脑袋红线）

在满足上述工作量计数器最小化的前提下，以下量级作为系统架构设计的工程参考包络（将在 Phase 1–3 通过真实大型仓库 Spring / Guava / Kafka 持续实测校准）：

| 维度 | 明确定义的工作范围 | 工程参考目标 |
| :--- | :--- | :--- |
| **CLI Proxy 转发开销** | 配对比较直接启动与经 `argv[0]` 代理启动同一探针的耗时，取差值中位数。Unix 使用 `execve`，Windows 创建子进程。 | CI 回归阈值：Linux `< 5 ms`；macOS `< 10 ms`；Windows `< 30 ms` |
| **JDK `jimage` 目录索引** | 仅读取 `lib/modules` 头部与哈希目录表（**不解压单个 `.class` 签名**） | `< 20 ms` |
| **单模块热增量重编** | 仅修改单个模块方法体，经已预热 `jux-javacd` 编译 | `< 100 ms`（视模块文件数而定） |
| **LSP 方法体编辑补全** | 命中 `DeclShape` Early Cutoff 的端到端版本匹配补全（P95） | `< 30–50 ms` |
| **LSP 常驻内存（RSS）** | 100k LOC 典型企业仓库（仅按需展开活跃方法体） | 百 MB 量级（目标 `< 200 MB`） |

---

## 3. 测试、模糊测试与质量保证体系

| 层级 | 测试形态 | 覆盖目标与准入要求 |
| :--- | :--- | :--- |
| **L1 单元测试** | `#[cfg(test)]` 模块内联测试 | 词法边界、Unicode 转义、POM 插值、PubGrub 冲突树、MR-JAR 路由、`ct.sym` 版本隔离 |
| **L2 快照测试** | `insta` 黄金快照（CST 树、Formatter 输出、诊断富文本） | 任何语法树结构、排版策略或报错文案变更均需显式审查 Diff |
| **L3 属性与契约测试** | `proptest` + 核心契约黄金测例 | 1. Parser 100% 源码可逆 `to_full_string() == src`<br>2. Formatter 100% 幂等 `fmt(fmt(x)) == fmt(x)` 且零注释丢失、错误区原样保留<br>3. **非 ASCII 坐标系测例**：中文 + 4 字节 Emoji 位于报错 Token 前方，断言 `jux-javacd` 终端下划线、LSP 波浪线与 CodeFix 精准命中同一 Token<br>4. ABI 哈希：改实现不变、改 `public static final` 常量必变 |
| **L4 模糊测试** | `cargo fuzz`（LibFuzzer） | 对 `jux_lexer`、`jux_syntax`、`jux_classfile`、`jux_maven` 注入随机/畸形字节流，保证 **零 Panic、零越界、零死循环、零 OOM** |
| **L5 规范一致性** | `tests/conformance/` (OpenJDK `langtools`) | **稳定基线**锁定 JDK 17 / 21 / 25 LTS（CI 零 Regression）；**实验基线**独立追踪 Valhalla EA |
| **L6 真实语料与工作量基准** | `corpus.yml` 在固定提交的 Guava / Spring Framework / Commons Lang / Spring Boot Admin 语料上运行只读语料门禁（push/PR 与每周计划）；定时任务另有每周 5 分钟 soak（`JUX_SOAK_SECONDS=300`）；`divan` 基准通过手动 `cargo bench -p <crate> --bench <name>` 运行，当前无 nightly 基准 workflow | 跟踪工作量计数器与端到端延迟，拦截多余重算与内存回退 |

---

## 4. 重排后的渐进式演进路线图概览

> 细粒度的任务拆解、版本规划（`v0.1` → `v1.0`）、Crate 渐进诞生矩阵、显式 Non-Goals 与风险登记册请直接参阅权威总路线图：[docs/ROADMAP.md](../ROADMAP.md)。

避免在产出任何真实用户价值之前耗时数月造“全套共享底座”。`jux` 采用 **“先钉核心契约 + 双窄实验排雷 → 零依赖 `fmt` 率先切入 → 先读懂现有构建再替代构建 → 增量语义与 LSP”** 的务实垂直切片路线：

```mermaid
flowchart LR
    P0["Phase 0: 契约钉死 + 双窄实验 (Lexer/CST + Spike A & B)"] --> P1["Phase 1: 零侵入首发产品 (1A: jux fmt + Tier 1 Lint / 1B: jux jdk)"]
    P1 --> P2["Phase 2: 读懂构建 -> 替代构建 (2A: CompilationView + explain / 2B: jux.toml + javacd)"]
    P2 --> P3["Phase 3: 增量语义与原生 LSP (Salsa + JLS 25 LTS + Tier 2 + LSP)"]
```

### Phase 0：核心契约验证（双窄实验）+ 极简语法前端

> **目标**：不急于造全套 Stub 持久化、POM 求解器或完整字节码体系，先以最小代码量验证最脆弱的两大架构契约，并建立稳定可用的 Java 8–25 LTS 容错语法前端。

- **交付 Crate**：`jux_base`（含 `Utf8Offset`/`Utf16Offset`/`LineIndex`）、`jux_diagnostics`、`jux_lexer`、`jux_syntax`（Red-Green CST + Chameleon 块）。两个初期验证原型已退役，契约由正式实现的集成测试接管：
  - **Spike A（早停与位置契约原型）**：用极简 Salsa 原型验证 `DeclShape` vs `DeclSourceMap` 分离——在文件第一个方法体插入 500 行后，断言跨文件 `infer_body` 重算 **0 次** 且跳转到第二个方法精准落在最新行号。
  - **Spike B（有序缓存与构建一致性原型）**：用最小 `CompilationView` + `ActionKey` + `javac` 原型验证四件事：交换含同名类 JAR 顺序必失效、改 `public static final` 公开常量必重编下游、改 APT 外部配置文件必重新生成、JDK 21 `--release 8` 与 MR-JAR 视图与干净 `javac` 完全一致。
- **验收标准（DoD）**：
  - `jux_stub`、`jux_sema`、`jux_project`、`jux_classfile` 和 `jux_build` 的对应契约测试通过，四份核心契约（[00-core-contracts.md](./00-core-contracts.md)）冻结为代码类型约束；
  - `jux_syntax` 在真实开源语料（Guava / Spring / Commons Lang）与 Java 8–25 LTS 测试集上 100% 零 Panic、满足 `to_full_string() == src`。

### Phase 1：零侵入单点爆款（让团队明天就能在现有 Maven/Gradle 仓库用起来）

- **Milestone 1A（最高优先级首发关键路径）**：
  - **交付 Crate**：`jux_fmt`、`jux_lint`（只读 Tier 1 语法规则子集）、`jux_cli`（最小命令面）
  - **核心价值**：在任意现有 Maven/Gradle 仓库中直接运行 `jux fmt --check` / `jux fmt`——**不启动 JVM、不解析依赖、不要求改项目配置**；纯语法排版（Google/Palantir/Standard 预设 + Import 分组排序，绝不默认删除可能语义相关的导入）；随后叠加高信噪比只读 Tier 1 语法检查。
  - **验收标准（DoD）**：真实开源仓库语料 100% 幂等、零注释丢失、含语法错误文件不破坏错误区、绝不因缺失 Classpath 改坏可编译代码；中文 + Emoji 诊断定位精准。
- **Milestone 1B（并行或紧随）**：
  - **交付 Crate**：`jux_cache`（基础 CAS）、`jux_jdk`、Hardlink Proxy（`java`/`javac`/`jar`）、`jux x`
  - **核心价值**：无缝替代 SDKMAN/jenv（兼容 `.java-version` / `.sdkmanrc`），跨平台单二进制发布。

### Phase 2：先“读懂现有构建”，再“替代现有构建”

- **Milestone 2A（只读构建理解与二进制视图——即使用户不迁移构建也能获益）**：
  - **交付 Crate**：`jux_classfile`（`jimage` + `ct.sym` + Multi-Release JAR + Public ABI 指纹）、`jux_project`（版本化 `ProjectModel` / `CompilationView` + Maven/Gradle 导出视图与 `ModelCompleteness`）
  - **核心能力**：
    - 输出标准化 `jux-project.json` 与保序 `CompilationView`；
    - 提供 **`jux explain`** 诊断命令：秒级回答“类 `com.foo.Bar` 实际来自哪个 JAR / 哪个 MR-JAR 版本、为何选中该版本、是否被前置 JAR 遮蔽”；
    - 对动态 Maven/Gradle 插件明确报告 `Partial` 缺口。
  - **验收标准（DoD）**：JDK 21 + `--release 8` 不暴露高版本 API；MR-JAR 选条与 `javac` 100% 一致；POM 与 `.module` 双发布冲突样例下 `MavenCompat` 与 Maven 的 compile/test/runtime 有序路径逐项对齐。
- **Milestone 2B（声明式包管理与增量构建引擎）**：
  - **交付 Crate**：`jux_manifest`、`jux_maven`、`jux_resolver`、`jux_javacd`、`jux_build`、`jux_migrate`
  - **核心能力**：`jux.toml` + `jux.lock`、PubGrub 与 Maven-Compat 双求解器、自动模块名零拷贝保真、`jux-javacd` 常驻编译服务 + Public ABI Compile Avoidance + 保守四级 `CachePolicy`、`jux test`（默认不假绿）、`jux migrate`。
  - **验收标准（DoD）**：Spike B 全部一致性场景在真实多模块项目上全量通过；热增量工作量计数器证实“改实现不调用下游 `javac`，改常量精准重编下游”。

### Phase 3：Salsa 增量语义、Tier 2 深度检查与原生 LSP

- **交付 Crate**：`jux_stub`（持久化 `DeclShape` + `StubIndex`）、`jux_db`、`jux_hir`、`jux_types`、`jux_augment`、`jux_sema`、`jux_lint`（Tier 2 Single-Pass + CodeFix）、`jux_ide`、`jux_lsp`
- **核心能力**：
  - Salsa 增量语义引擎 + 源码/字节码统一符号层 + K2 风格 `AnalysisSession`；
  - 稳定通道覆盖 **Java 8–25 LTS** 完整类型系统与 JSpecify 空安全，并通过独立实验通道跟踪 Project Valhalla EA；
  - 原生内置 `record`/`enum`/Lombok 虚拟成员合成（`jux_augment`）；
  - `jux check` 单 Pass 融合类型检查与 Tier 2 深度静态分析；
  - 分级就绪的无锁 `jux lsp`（保障局部即刻响应且绝不静默执行不完整全局 `Rename`）；
  - **按真实 Profile 决定扩展项**：依据真实大仓剖析数据，按需评估是否引入批处理专用 Arena 树或 WASM 企业自定义规则沙箱。
- **验收标准（DoD）**：
  - OpenJDK `langtools`（JDK 17 / 21 / 25 LTS）核心类型检查一致性基线达标且 CI 零 Regression；
  - 三条端到端场景工作量计数器全部达标，`jux check` 与 `jux lsp` 在所有诊断、错误码、中文/Emoji 坐标与 `CodeFix` 上 100% 行为一致。
