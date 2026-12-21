# `jux` 高性能 Rust 依赖选型审慎评估与落地方案

> 本文对 `jux`（编译前端 + Salsa 增量语义 + 原生 LSP + 构建编排）的高性能基础库选型进行逐项审慎评估，明确区分 **直接采纳**、**调整后采纳**、**延后按实测评估** 与 **不采纳**，并与 [核心契约](./architecture/00-core-contracts.md)、[工程规范](./architecture/06-engineering-and-roadmap.md) 及 [总路线图](./ROADMAP.md) 保持严格同步。
>
> **核心纪律**：
> 1. 严守架构不变量 7——**先证明不做多余工作 `O(|Δ|)`，再谈吞吐上限**；
> 2. 严守 `rust-best-practices` 依赖治理——**不为尚未诞生的 Crate 提前往 `Cargo.toml` 塞未使用的依赖**，按里程碑按需引入，统一收口于根 `[workspace.dependencies]`；
> 3. 严守编译防火墙——**绝不向 L0/L1/L3/L4/LSP 渗透 Tokio 或网络 I/O 依赖**。

---

## 一、三大关键架构级升级的审慎评估

### 1. 全局分配器：`tikv-jemallocator` (Unix) + `mimalloc` (Windows) 作为默认基线，`snmalloc-rs` 降级为 M3B/M4 压测候选

`jux` 存在两类截然不同的工作负载：
- **短命批处理 CLI（`jux fmt` / `jux lint` / Hardlink Proxy）**：追求极低冷启动开销（`< 15ms`，Proxy 优化目标：Unix `< 5 ms`、Windows `< 20 ms`）和低初始 RSS。Proxy 的 CI 回归阈值按配对中位数判定：Linux `< 5 ms`、macOS `< 10 ms`、Windows `< 30 ms`；
- **长驻交互进程（`jux lsp` + Salsa + Rayon）**：MainLoop 写入新 Revision，Rayon Worker 产生大量 `GreenNode` / `BodyHir` / `InferenceResult`，旧快照淘汰时存在**高频跨线程释放小对象**与长驻 RSS 归还 OS 的双重要求（目标 `< 200 MB` RSS）。

| 分配器 | 优势 | 隐性代价与风险 | 审慎结论 |
| :--- | :--- | :--- | :--- |
| **`tikv-jemallocator`** | 跨线程释放表现优异；支持 `dirty_decay_ms` / `muzzy_decay_ms` 稳定把空闲内存归还 OS；支持 `prof:true` 堆剖析；`rust-analyzer` / `ruff` / `uv` 生产验证 | 不支持 Windows；部分 musl 目标（如部分 arm64 musl）需注意页大小配置 | **采纳为 Linux/macOS 默认分配器**（M1A 引入 `jux_cli`，M3B 调优 `dirty_decay_ms`） |
| **`mimalloc`** | 纯 C、编译极快、无 CMake 依赖、Windows 表现极佳、短命 CLI 冷启动轻 | 高跨线程释放长尾延迟略逊于 `jemalloc` | **采纳为 Windows（及非 jemalloc 目标）默认分配器** |
| **`snmalloc-rs`** | 跨线程消息队列释放 p99 极强 | **需要 C++20 编译器 + CMake 构建**，显著抬高跨平台/musl/Nix/发行版打包与 CI 编译复杂度，且短命 CLI 虚拟内存/基线 RSS 偏高 | **不作为默认分配器**；仅在 M3B/M4 以可选 Cargo feature 参与 LSP 长时压测对照 |

> **工程提醒**：分配器只在最终二进制 Crate（`jux_cli`、`jux_lsp`）配置，绝不在任何库 Crate 设置 `#[global_allocator]`；且 Hardlink Proxy 在 `argv[0]` 入口最前端直接 `execve`，尽量避免触发重度分配路径。

---

### 2. `jux_stub` / `jux_cache` 持久化缓存：`rkyv` + 分层安全读取（调整后采纳）

`$JUX_CACHE/stubs/`（持久化位置无关 `DeclShape`）和 `$JUX_CACHE/metadata/`（归一化 Effective POM / `.module`）是典型的**“写一次、冷启动读数千次”**负载。契约三规定 `DeclShape` 纯值、无偏移、带 `u32` 索引，天然契合 `rkyv`（0.8+）零拷贝布局。

但落地时必须补充 **4 条强制安全边界**，绝不可无脑 `mmap + access_unchecked`：

1. **严禁 `access_unchecked`，强制 `rkyv::access`（`bytecheck`）校验**：磁盘缓存可能遭遇断电截断、磁盘静默损坏或外部篡改；未校验的反序列化会直接触发 UB。`bytecheck` 是线性扫描，仍比 `serde_json` / `bincode` 堆分配快一个数量级。
2. **文件头自检与自愈重建**：所有 `rkyv` 缓存文件必须带定长头部：
   `magic + format_version + target_endian_tag + schema_hash + spec_channel + blake3_payload_digest`。
   任何版本升级、规范通道切换或校验失败一律**静默删除并重建**（缓存永远可重建）。
3. **严格区分 `mmap` 与 `fs::read` 的粒度边界（防 `SIGBUS` 与 TLB 开销）**：
   - `mmap` **仅允许**用于**内容寻址、写临时文件 + `fsync` + 原子 `rename` 落盘、永不原地覆写**的大体量合并包（如合并后的模块 Stub Pack、`lib/modules`、CAS JAR）；
   - 对于单个 `< 64 KB` 的零散缓存文件，直接 `fs::read` 读入对齐缓冲（`rkyv::util::AlignedVec`）比 `mmap` **更快且无 `SIGBUS`/TLB shootdown 风险**。
4. **`jux_javacd` IPC 绝不上 `rkyv`**：对端是零依赖 Java `crates/jux_javacd/java/`，坚持手写极简大端定长长度前缀二进制帧（Length-Prefixed Binary Frame + UTF-8）最快最稳。

---

### 3. `jux_classfile` 并发读 JAR / `ct.sym` / `jimage`：手写只读 ZIP Central Directory + 无锁 `flate2` (`zlib-rs`)（直接采纳并补全边界）

`zip::ZipArchive` 读取条目需要 `&mut self`（内部持有 `Seek` 游标），多 Rayon 线程并发按需解压同一大型 JAR（如 `spring-core.jar`、`guava.jar`）或 `ct.sym` 时会被迫加锁串行。

**定案架构（M2A `jux_classfile`）**：
- **读取路径**：对只读不可变 CAS JAR 与 `$JDK_HOME/lib/ct.sym` 通过 `memmap2` 映射为只读 `&[u8]`（对可变本地 `target/classes/*.class` 坚持 `fs::read`），自研 ~150–200 行只读 **ZIP / ZIP64 Central Directory** 解析器：
  - 建表一次产出只读索引 `Fqn -> (local_header_offset, compressed_len, uncompressed_len, method)`；
  - 同一遍顺带处理 **ZIP64**（超 65535 条目/大归档）与 **Multi-Release JAR（JEP 238 `META-INF/versions/<N>/`）** 版本路由；
  - 读取单条目时校验 Local File Header 偏移边界，直接对 `&mmap[data_start..data_end]` 在各线程内**完全无锁并行解压**。
- **解压后端首选 `flate2`（`zlib-rs` 后端），暂不引入 `libdeflater`**：
  - `zlib-rs` 是 100% 纯 Rust + SIMD（AVX2/NEON），无 C 编译器依赖且内存安全（`Cargo.lock` 中已通过 `zip` 间接引入，零额外工具链负担）；
  - `libdeflater` 虽有 ~1.2–1.5x 理论峰值，但引入 C 构建与不安全 FFI，仅留待 M4 火焰图证实解压成为真实瓶颈时再做对照评估。
- **保留 `zip` Crate 的定位**：继续用于**写入/打包**场景（`jux_project` 测试夹具、`jux pack` 打 JAR）。
- **补全 `jimage` 压缩资源支持**：OpenJDK `jlink --compress` 产出的自定义 JDK 映像中 `lib/modules` 资源可含压缩头（`ZIP` / `STRINGS` 压缩器），M2A 的 `jux_classfile` 需在只读 `mmap` 上一并兼容压缩与未压缩 `jimage` 条目。

---

## 二、逐项审慎评估：按 `jux` 六层架构对齐的 Crate 清单

| 所属层 / 目标 Crate | 原建议库 | 审慎评估结论 | 调整后选型与精准边界说明 | 引入阶段 |
| :--- | :--- | :--- | :--- | :--- |
| **L0 `jux_base`** | `text-size` | **不采纳** | `jux_base` 已有更强契约保护的 `Utf8Offset`/`Utf8Range`/`Utf16Offset`/`Utf16Range`（契约四严禁混用 UTF-8/UTF-16），无需为包一层 `u32` 引入外部依赖；若 M0.3 选用 `rowan`，仅在 `jux_syntax` 内部边界转换，不泄漏至 `jux_base` 公共 API | — |
| **L0 `jux_base`** | `la-arena` | **不采纳（已自研替代）** | `jux_base` 已落地 `Idx<T>`，直接内置零依赖、零 `unsafe` 的紧凑 **`Arena<T>` + `IdxRange<T>`**（仅 ~120 行），彻底避免第三方类型泄漏且与 `Idx<T>` 100% 统一 | **M0.1–0.2（已同步代码）** |
| **L0 `jux_base` / L1 `jux_lexer`** | **`memchr`** | **直接采纳** | 零依赖纯 Rust SIMD（已在 `Cargo.lock` 中）。① 立刻加速 `jux_base::LineIndex`（`memchr2(b'\n', b'\r')` + `line.is_ascii()` 快路径跳过逐字符解码）；② M0.3 用于 `jux_lexer` `\u` 快路径探测与注释/字符串高速扫描 | **M0.1–0.2（已同步代码）** |
| **L0 `jux_base` / L1 `jux_syntax` / L3 `jux_hir`** | `lasso` + `smol_str` / `compact_str` | **调整后采纳（警惕 LSP 内存泄漏！）** | **关键避坑**：长驻 `jux_lsp` 中若用全局 `lasso::ThreadedRodeo` 驻留键入过程中的所有临时标识符/注释/字符串，**永不释放会导致持续内存泄漏**！正确分工：① 非驻留短文本与频繁跨 Salsa 克隆的不可变串首选 **`smol_str`**（≤23B 内联零分配、>23B `Arc<str>` O(1) 克隆、Drop 即释放）；② L3 语义符号驻留优先复用 **Salsa `#[salsa::interned]`**；③ `lasso::Rodeo` 仅用于短命批处理或可随快照丢弃的局部作用域 | **M0.3 / M3A** |
| **L1 `jux_syntax`** | `cstree` + `triomphe` | **调整后采纳（慎用 `cstree`）** | `cstree` 强绑定 `lasso::Resolver`（全局读文本处处传 `&Resolver`，且在 LSP 下若全局驻留注释/字面量易泄漏内存）。优先对比 **`rowan`** 与 **自研 ~500 行 `triomphe::ThinArc` Red-Green CST**：`triomphe::Arc` 省去 8 字节 `Weak` 计数，仅在有界 `NodeCache` 内驻留关键字/标点/高频短标识符，大字符串与注释随 `GreenToken` 自然释放，并原生支持 Chameleon `LAZY_BLOCK` | **M0.3** |
| **L0 `jux_diagnostics` / L1–L3 IR** | `smallvec` + `thin-vec` | **调整后采纳（不可变 IR 优先 Arena 切片）** | ① `jux_diagnostics::Diagnostic` 面向公共 API 且实例数有限，保持标准 `Vec` 不泄漏第三方类型；② `DeclShape` / `BodyHir` / `Type` 等百万级**不可变**内部节点，优先用 **`IdxRange<T>`（仅 8 字节、零额外堆分配）** 与 **`Box<[T]>`（16 字节、无多余容量）**；③ 仅对构建期可变小列表与 90% 为空的内部可选字段按需使用 `smallvec` / `thin-vec` | **M2A / M3A** |
| **L1/L2/L3 全局查表** | `rustc-hash` / `foldhash` + `indexmap` | **直接采纳（补安全边界）** | ① 内部受控整型键（`u32`/`FileId`/`Idx<T>`/`ClassId`）用 **`rustc-hash` 2.x**（`FxHashMap`）；② 字符串/外部元数据键优先 **`foldhash`**（`RandomState` 兼具高速与抗哈希碰撞）；③ **凡影响 `ActionKey` / `PublicAbiFingerprint` / `jux.lock` / `jux-project.json` / 诊断输出顺序的一律使用 `IndexMap` 或 `BTreeMap` 或显式排序**（严守契约二） | **M0.3 / M2A** |
| **L2 `jux_classfile` / L3 `jux_stub`** | `arc-swap` + `papaya` | **调整后采纳（严守契约三边界）** | **`arc-swap` / `papaya` 仅可用于严格不可变、内容寻址的物理资源缓存**（如 `CasSha256 -> Arc<MmapJar>`、`JdkId -> Arc<Jimage>`），**严禁**用于存放依赖 Revision 的语义可变状态（语义状态全部由 Salsa 管控，防止破坏快照一致性与早停） | **M2A / M3A** |
| **L2 `jux_cache` / `jux_jdk` / `jux_maven`** | `fs4` + `reflink-copy` | **直接采纳（补充 MSRV 演进与 TLS）** | ① `fs4` 提供跨进程单飞安装锁（若后续将 MSRV 从 `1.88` 升至 `1.89+`，可直接替换为标准库 `std::fs::File::lock` 去掉外部依赖）；② `reflink-copy` 用于硬链接失败时的 APFS/Btrfs/XFS 零拷贝 CoW 兜底；③ `reqwest` 强制使用 **`rustls`**（零 OpenSSL 链接问题） | **M1B / M2B** |
| **L4 `jux_fmt` / `jux_lint`** | **`ignore`** | **直接采纳（注意与 `jux_build` 边界）** | `WalkParallel` 原生并发遍历 `.java` 并尊重 `.gitignore` / `.juxignore`；**注意**：`jux_build`（M2B）不可盲目套用 `.gitignore` 过滤，必须显式包含 `target/jux/generated-sources/apt` 等受管生成源码根 | **M1A** |
| **L4 `jux_fmt`** | **`bumpalo`** | **直接采纳** | 单文件排版期在线程局部 `bumpalo::Bump` 中指针碰撞分配 `DocIR` 节点（节点仅含 `Copy` 与借用 `&'a str` / `&'a [Doc<'a>]` 避免 `Drop` 泄漏），每文件排完 `O(1)` `reset()` 复用内存块 | **M1A** |
| **L5 `jux_lsp`** | `lsp-server` + `lsp-types` + `sonic-rs` | **部分采纳（延后 `sonic-rs`）** | **`lsp-server` + `lsp-types` + `serde_json` 直接采纳**（纯 `crossbeam-channel`、零 Tokio、与 `rust-analyzer` / `ruff` 同构）；**延后 `sonic-rs`**：`lsp-server` 内部协议层绑定 `serde_json`，且 `sonic-rs` 强依赖 x86_64/aarch64 SIMD 与大量 `unsafe`，对 `SemanticTokens`（纯整数数组）收益远低于维护成本——仅当 M4 真实 LSP 火焰图证明 JSON 序列化占 P95 延迟 `> 5%` 时再按需评估（优先先用 `serde_json::value::RawValue`） | **M3B（`sonic-rs` 延后 M4）** |

---

## 三、扩充的关键系统级性能工程实践（原清单未覆盖的高杠杆项）

以下 5 项实践与第三方库同等重要，对最终用户体感的冷启动、增量延迟与峰值内存具有决定性影响：

### 1. 编译发布 Profile 与 Salsa Unwind 铁律（已在根 `Cargo.toml` 同步）

- 区分日常开发释放 `[profile.release]` 与正式分发 `[profile.dist]`：分发构建启用 `lto = "thin"`、`codegen-units = 1`、`strip = "symbols"`，对递归下降 Parser 与 Formatter 通常可免费带来 **15–30% 吞吐提升**。
- **高危红线——严禁设置 `panic = "abort"`**：`salsa`（0.28）的协作式抢占取消（`salsa::Cancelled`）依赖栈展开（`catch_unwind`）在工作线程边界拦截取消信号。对含 Salsa 的二进制设置 `panic = "abort"` 会导致每次编辑取消旧查询时直接杀掉整个 LSP 进程！
- **M4 进一步优化**：在 M4 百万行语料（Guava / Spring / Kafka）上评估 **PGO（Profile-Guided Optimization）** 与 Linux **BOLT**，对分支密集的 Java Parser/TypeChecker 往往可再提速 10–20%。

### 2. Tokio 运行时惰性初始化（控制 CLI 冷启动和 Proxy 转发开销）

- 即使在顶层二进制 `jux_cli` 链接了 `jux_jdk` / `jux_maven`（其内部使用 `tokio` + `reqwest(rustls)`），**绝不在 `main()` 入口无条件初始化 Tokio Runtime 或加载 TLS 根证书**；
- `argv[0]` Hardlink Proxy 路由位于最前端（甚至早于 `clap` 参数解析）；`jux fmt` / `jux lint` / `jux check` / `jux explain` / `jux lsp` 全程 **0 线程 Tokio 开销**，仅当执行真正触发网络的命令（`jux jdk install`、`jux sync`、`jux add`、`jux x` 缓存未命中）时才惰性构造局部单次 `tokio::runtime::Runtime`。

### 3. Stat-First 增量变更扫描与文件监听（`jux_build` / `jux_vfs`）

- 一次性 CLI 执行 `jux build` 时，对全仓文件做内容哈希前先采用 **`(mtime, size, inode/file_id)` 快速指纹缓存**，仅对元数据变化或 `mtime` 与上次缓存处于同一时间戳粒度窗口（防秒级/毫秒级文件系统竞态）的文件重算 BLAKE3，避免大仓无改动构建重复读盘；
- 长驻 `jux_lsp` 监听外部构建文件（`jux.toml` / `pom.xml` / `jux-project.json`）变更时，采用 `notify` + 去抖（debounce），并遵守契约四/不变量 5 异步重建不可变 `ProjectModel` 快照。

### 4. 流式下载校验与零二次读盘（`jux_jdk` / `jux_maven`）

- 下载 200 MB JDK 发行包或批量拉取 Maven JAR 时，使用 HTTP/2 连接复用，边接收流边喂入 `jux_base::Sha256Hasher` 并落盘至 `.tmp-<ulid>`（零二次全文件读盘校验），校验通过后以 `flate2`（`zlib-rs`）+ `tar` 解压并原子 `rename` 发布。

### 5. 分配计数与火焰图门禁（让性能优化可证伪）

- 微基准优先使用 **`divan`**（内置 `AllocProfiler` 可直接统计每次解析/格式化/索引的精确分配次数与字节数，天然呼应不变量 7）；当前已提供四个基准目标：`jux_classfile` 的 `classfile_bench`、`jux_syntax` 的 `syntax_bench`、`jux_fmt` 的 `fmt_bench`、`jux_sema` 的 `sema_bench`，用 `cargo bench -p <crate> --bench <bench>` 运行（`classfile_bench` 需 `JAVA_HOME` 指向 JDK 21 或 25）；
- 内置追踪已由 `jux_base::trace` 以**零第三方依赖**实现：`JUX_TRACE_CHROME=<path>` 输出可被 Perfetto / `chrome://tracing` 打开的 `{"traceEvents":[...]}` JSON（完整事件 `"ph":"X"`），在 `proxy::try_dispatch_argv0()` 与 `Cli::parse()` 之后初始化、退出时刷新；当前覆盖 `cli` 粗粒度 span 与 `fmt`/`lint`/`check`/`build`/`lsp` 子命令 span，尚未引入 `tracing` / `tracing-chrome` 依赖；更细粒度的 `tracing` 阶段打点（`stub`、`classfile_index`、`resolve`、`salsa_query`、`javacd` 等）属于 M4（`v1.0.0`）计划工作；
- 长驻内存剖析可在 Linux/macOS 下结合 `tikv-jemallocator` 的 `prof` 能力与上述 `JUX_TRACE_CHROME` 输出做进一步评估；
- CI 定时任务目前运行 `cargo tree --duplicates`、`cargo deny` 和 RustSec 审计（`cargo audit`），守住二进制体积与增量编译时间；未使用依赖（unused-dependency）检查尚未配置到 CI。

---

## 四、反直觉避坑红线汇总

1. **绝不把 `tokio` 引入 L0/L1/L3/L4/LSP**——守住工具链冷启动与纯计算内核的可 WASM 化能力。
2. **`jux_lexer` 优先“手写 + `[u8; 256]` 查表 + `memchr`”，不上 `logos`**——Java 的 `\uXXXX` 预处理、Text Blocks、`///` Markdown Javadoc 与未闭合字面量恢复需要精细状态控制，手写状态机与 `logos` 同速但容错远胜。
3. **严禁在 `jux_lsp` 中维护永不释放的全局字符串 Interner（如 process-global `lasso::ThreadedRodeo`）**——用户数小时键入的中间态标识与注释会导致不可逆内存增长。
4. **严禁对包含 `salsa` 的二进制开启 `panic = "abort"`**——会摧毁协作式查询取消机制。
5. **现阶段不折腾 `unsafe` 指针压缩、第二套批处理 AST、`libdeflater` 或 `sonic-rs`**——先把 `O(|Δ|)` 早停、`Chameleon` 懒解析、无锁按需解压 `.class` 与 `rkyv` 零拷贝 Stub 缓存做到位，等 M4 跑完 Guava/Spring/Kafka 真实 Profile 再按证据做微优化。

---

## 五、按里程碑渐进引入矩阵（严守“绝不提前加依赖”）

| 里程碑 | 引入的高性能基础库 / 机制 | 目标 Crate |
| :--- | :--- | :--- |
| **M0.1–0.2（已完成并同步）** | `memchr`（SIMD `LineIndex`）、自研零依赖 `Arena<T>` + `IdxRange<T>`、根 `[profile.dist]`（保留 `panic = "unwind"`） | `jux_base`、根 `Cargo.toml` |
| **M0.3** | 手写 `[u8; 256]` + `memchr` 词法器；`smol_str`、`rustc-hash`、`rowan` 或 `triomphe::ThinArc` CST（有界 `NodeCache`） | `jux_lexer`、`jux_syntax` |
| **M1A (`v0.1`)** | `bumpalo`（Doc IR Arena）、`ignore`（`WalkParallel`）、`tikv-jemallocator`（Unix）/ `mimalloc`（Windows）、`rayon` | `jux_fmt`、`jux_cli` |
| **M1B (`v0.2`)** | `fs4`（或 1.89+ `File::lock`）、`reflink-copy`、`tokio` + `reqwest(rustls)`（惰性初始化）、`flate2(zlib-rs)` + `tar` | `jux_cache`、`jux_jdk`、`jux_lint` |
| **M2A (`v0.3`)** | `memmap2` + 自研只读 ZIP/ZIP64 Central Directory + 无锁并行 `flate2(zlib-rs)` + 压缩 `jimage` 支持 + `arc-swap`/`papaya` 物理档案缓存、`foldhash`、`indexmap` | `jux_classfile`、`jux_project` |
| **M2B (`v0.4`)** | `rkyv`（`bytecheck` 校验元数据缓存）、`quick-xml`、`pubgrub`、手写大端二进制帧（`jux-javacd`） | `jux_cache`、`jux_maven`、`jux_resolver`、`jux_javacd`、`jux_build` |
| **M3A (`v0.5`)** | `rkyv`（`bytecheck` 校验 `DeclShape` 持久化）、`smallvec` / `thin-vec`（按需用于内部 IR）、`salsa::interned` | `jux_stub`、`jux_db`、`jux_hir`、`jux_types` |
| **M3B (`v0.6–0.9`)** | `lsp-server` + `lsp-types` + `crossbeam-channel` + `notify` + `tikv-jemallocator` `dirty_decay_ms` 调优 | `jux_lsp`、`jux_ide` |
| **M4 (`v1.0`)** | 按真实大仓火焰图与 RSS 压测按需评估：`snmalloc-rs`（feature 对照）、`libdeflater`、`sonic-rs`、PGO / BOLT | `jux_cli`、`jux_lsp`、全工作区 |
