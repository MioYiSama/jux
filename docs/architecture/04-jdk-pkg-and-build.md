# 04. JDK 管理器、包管理器与增量构建引擎

> 对应 Crate：`jux_jdk`、`jux_maven`、`jux_resolver`、`jux_cache`、`jux_javacd`、`jux_build`

本层承担“从零克隆仓库到跑通构建与测试”的全部基础设施编排。它吸收了 `rustup`、`uv`、`cargo`、`vite-plus` 与 Roslyn `VBCSCompiler`/`IIncrementalGenerator` 的工程精华，同时充分利用 Java 产物（自包含 JDK 目录、只读 `.jar`、成熟官方 `javac`）的结构性优势。

---

## 1. JDK 管理器（`jux_jdk`）

### 1.1 稀疏静态元数据索引（告别重型在线 API 延迟）

直接实时查询上游多厂商 API（Foojay Disco / Adoptium / Zulu / Corretto / GraalVM / OpenJDK EA）易受限流与网络抖动影响。`jux_jdk` 采用类 Cargo Sparse Index 的**静态分片索引架构**：

- 编译期内嵌按 `(os, arch)` 分片的基线索引，记录发行商、版本、GA/EA 通道、官方下载地址和 SHA-256。可通过 `JUX_JDK_INDEX_URL` 或全局配置覆写同平台分片；远程索引须使用 HTTPS，支持 `ETag` 缓存，也支持 `file://` 本地索引。旧企业 HTTP 端点应迁移到 HTTPS，或改用可信的本地 `file://` 索引；开发测试仅允许环回 IP 的 HTTP（不接受 `localhost`），其明文重定向须同源，HTTPS 不允许降级到 HTTP，最多跟随十次重定向。只列出上游实际发布且有可核对校验和的归档。
- **区域自适应镜像路由（中国大陆默认 CERNET 加速）**：优先级为 `JUX_JDK_MIRROR` → 全局 `jdk_mirror` → 区域检测 → 官方源。CERNET MirrorZ 使用二进制 302 端点：Temurin 为 `https://mirrors.cernet.edu.cn/Adoptium/<major>/jdk/<arch>/<os>/<file>`，OpenJDK 为 `https://mirrors.cernet.edu.cn/openjdk/<version>/<file>`。镜像缺失、服务端错误或连接中断时回退；**SHA-256 不匹配直接拒绝，不尝试其他来源**。未显式配置镜像且本地信号无法识别中国大陆时，最多用 800 ms 向 `ipapi.co` 查询国家代码，成功结果缓存 24 小时；显式设置 `JUX_JDK_MIRROR=upstream` 可跳过探测。
- 默认只匹配 GA（包括 LTS）；请求 `openjdk-28-ea` 或配置 `preview = true` 才选择 EA。Proxy 只使用已安装或纳管的 JDK，不联网；设置全局 `auto_install = true` 后，`jux jdk path` 才会按需安装缺少的版本。

### 1.2 安全下载、原子安装与目录布局

| 用途 | Linux / macOS（XDG） | Windows |
| --- | --- | --- |
| JDK 安装 | `$XDG_DATA_HOME/jux/jdks/`，默认 `~/.local/share/jux/jdks/` | `%LOCALAPPDATA%\jux\jdks\` |
| Java 代理 | `$XDG_DATA_HOME/jux/bin/`，默认 `~/.local/share/jux/bin/` | `%LOCALAPPDATA%\jux\bin\` |
| 全局配置 | `$XDG_CONFIG_HOME/jux/config.toml`，默认 `~/.config/jux/config.toml` | `%APPDATA%\jux\config.toml` |
| 缓存 | `$XDG_CACHE_HOME/jux/`，默认 `~/.cache/jux/` | `%LOCALAPPDATA%\jux\cache\` |

XDG 变量为空或不是绝对路径时使用默认值。Windows 的 AppData 变量未设置时使用 `%USERPROFILE%\AppData\Local` 或 `%USERPROFILE%\AppData\Roaming`。

显式设置 `JUX_HOME` 可将 `jdks/`、`bin/`、`config.toml` 和 `cache/` 放回同一目录；`JUX_CACHE_DIR`（其次 `JUX_CACHE`）可单独覆盖缓存位置。原 `~/.jux` 不会自动迁移；需继续使用旧安装时，将 `JUX_HOME` 指向该目录。

- **下载与校验流水线**：HTTP 客户端强制使用 `reqwest` + **`rustls`**（零 OpenSSL 链接依赖，仅在网络命令中惰性初始化 Tokio Runtime）；流式分片下载 → 实时计算 SHA-256 摘要（零二次磁盘读取） → 校验不匹配直接删除拒绝 → `flate2`（`zlib-rs`）+ `tar` 解压至 `.tmp-<ulid>`（自动剥离 macOS `.tar.gz` 中的 `Contents/Home` 顶层包装差异） → 写入 `.jux-jdk-meta.json` → 原子 `rename` 到目标目录。
- **并发安全**：对同一目标 JDK 坐标加跨进程建议锁（`fs4` advisory lock；若未来 MSRV 升至 Rust 1.89+ 可直接切换至标准库 `std::fs::File::lock`），确保并发启动的多个 `jux` / IDE 进程不会互相覆盖解压目录。
- **自动发现存量 JDK**：支持 `jux jdk adopt` 或只读探测系统已有 JDK（macOS `/Library/Java/JavaVirtualMachines`、Linux `/usr/lib/jvm`、SDKMAN `~/.sdkman/candidates/java`），但项目默认隔离优先，避免系统升级暗中破坏构建。

---

## 2. 包管理器与依赖求解（`jux_maven` + `jux_resolver`）

### 2.1 Maven Central 与 Gradle Metadata 极速解析（`jux_maven`）

Maven 生态真正的复杂度不在下载 JAR，而在 **`pom.xml` 的继承、插值与 BOM 模型**。`jux_maven` 用纯 Rust（`quick-xml` 零拷贝流式解析 + 激进并发预取）完整实现：

1. **完整 POM 有效模型（Effective POM）求值**：
   - 递归解析 `<parent>` 继承链（并发拉取并缓存每层归一化 POM）；
   - `<dependencyManagement>` 与 `scope=import` BOM 展开；
   - 属性插值（`${project.version}`、`${project.groupId}`、自定义 `<properties>`）；
   - `<relocation>` 坐标重定向处理；
   - `<exclusions>` 精准排除传递依赖（支持通配符 `*`）；
   - 操作系统/架构激活的 `<profile>`（用于 Netty、LWJGL、gRPC 等 Native Classifier 自动匹配）。
2. **Gradle Module Metadata（`.module` JSON）按求解配置受控启用**：
   - 在原生 `jux.toml`（`ResolutionProfile::PubGrub`）模式下，仓库存在 `.module` 文件时优先读取，精确识别 `apiElements`（编译期可见）与 `runtimeElements`（仅运行期可见）变体区分、能力冲突（Capabilities）与多平台原生库变体；
   - 在 `ResolutionProfile::MavenCompat` 兼容模式下，**严格只读 POM、忽略 `.module`**，确保元数据来源、依赖边与 Maven 行为完全一致。
3. **高并发 HTTP/2 管线与离线缓存**：
   - 所有 POM / `.module` 与 `.sha256`/`.sha1` 请求走复用连接池（`reqwest` + `rustls`）的并发异步管线，已解析的不可变 Release POM 归一化后通过 `rkyv`（带 `bytecheck` 校验与版本头）永久存入 `$JUX_CACHE/metadata/` 本地缓存，冷启动零分配快速加载。

### 2.2 双模式依赖求解器（`jux_resolver`）

```mermaid
flowchart LR
    Manifest["jux.toml / pom.xml"] --> Mode{"ResolutionProfile (不仅决定版本算法, 更决定元数据来源与顺序)"}
    Mode -- "默认: pubgrub" --> PG["POM + .module 变体 + PubGrub CDCL + 确定性搜索路径序"]
    Mode -- "迁移兼容: maven-compat" --> MVN["纯 POM (忽略 .module) + Maven Scope/排除 + BFS 最近优先与声明序"]
    PG --> Graph["规范化依赖图 + 有序 CompilationView"]
    MVN --> Graph
    Graph --> Lock["生成 jux.lock (包目录按名排序) + 有序搜索路径视图"]
```

- **PubGrub 模式（默认）**：
  - 使用 Rust `pubgrub` 算法求解统一版本约束与严格兼容性边界，杜绝静默选出不兼容主版本导致的运行期 `NoSuchMethodError`；
  - 冲突发生时利用 CDCL 冲突学习推导树，向用户输出清晰、人类可读的**最短冲突原因链**与修复建议。
- **Maven 兼容模式（`resolver = "maven-compat"`）**：
  - 兼容的不仅是版本冲突算法，而是全链路语义：**纯 POM 元数据来源（忽略 `.module`）+ 精确 Maven Scope 传递与可选依赖规则 + 排除规则 + 广度优先“最近定义优先”与声明序遍历**，产出与 Maven 的 compile/test/runtime 严格一致的有序 Classpath；
  - 遇到无法静态求值的动态 Maven 插件（如自定义代码生成或动态改写源码根目录的插件）时，通过 `ModelCompleteness::Partial` 明确向用户报告缺口，绝不伪装权威模型。

---

## 3. 全局内容寻址缓存、零拷贝 Classpath 与自动模块名保真（`jux_cache`）

Java 的 `.jar` 文件在运行时是严格只读的，因此 `jux` **不需要像 `npm` 或 `pip` 那样拷贝成千上万个文件进每个项目目录**，但必须兼顾 JPMS 自动模块名的文件名契约（见 [00-core-contracts.md](./00-core-contracts.md)）：

```text
$JUX_CACHE/
├── cas/
│   └── sha256/
│       └── 02/
│           └── 024279a8...jar      # 全局唯一只读物理 JAR (写时原子 rename, 权限 0444)
├── metadata/                       # 归一化 POM / .module 二进制缓存 (rkyv + bytecheck 校验)
├── stubs/                          # 持久化源码 DeclShape 索引缓存 (rkyv + bytecheck, 按 spec_channel 隔离)
├── build/                          # 编译产物与增量缓存 (ActionKey -> Output)
└── runtime/
    └── javacd-<sha256>.jar         # 内嵌释放的常驻编译器服务端 JAR
```

- **零拷贝 `@argfile` 装配与自动模块名保真**：
  - 对于 `--class-path`：直接在 `target/jux/compile.args` / `runtime.args` 中按 `CompilationView` 顺序引用 `$JUX_CACHE/cas/sha256/...` 物理路径，0 字节复制且规避 OS `ARG_MAX` 限制；
  - 对于 `--module-path`：若某 JAR 既不含 `module-info.class` 也在 `MANIFEST.MF` 中缺失 `Automatic-Module-Name`，JPMS `ModuleFinder` 会从文件名推导自动模块名。此时 `jux` 在 `target/jux/modulepath/<logical_filename>` 创建指向 CAS 只读文件的**零拷贝硬链接**（失败时依次降级为符号链接 → `reflink-copy` APFS/Btrfs/XFS CoW 克隆 → 受控复制），既不复制多余字节，又保证放入 CAS 前后自动模块名 100% 不变。
- **缓存垃圾回收（`jux cache prune`）**：记录 LRU 访问时间戳，安全回收长期未被引用的旧构建缓存与孤立 JAR。

---

## 4. 增量构建引擎与常驻编译服务（`jux_build` + `jux_javacd`）

### 4.1 务实架构：Rust 编排增量图 + 常驻官方 `javac` 发射字节码

`jux` 不在 Phase 0–3 试图用 Rust 重写整个 Java 字节码发射器，而是将各自优势发挥到极致：
- **Rust (`jux_build` + `jux_classfile`)** 负责：Workspace 模块 DAG 并发调度、毫秒级文件指纹、Public ABI Compile Avoidance、本地/远程 Action 缓存、精准增量裁剪。
- **常驻 JVM 编译器服务 (`jux-javacd`，借鉴 Roslyn `VBCSCompiler`)** 负责：调用目标 JDK 官方 `javax.tools.JavaCompiler` 发射 100% 合规的 `.class` 字节码。

### 4.2 `jux-javacd` 常驻编译服务设计

```mermaid
sequenceDiagram
    participant Build as jux_build (Rust)
    participant Sock as Unix Socket / Named Pipe
    participant Daemon as jux-javacd (Per-JDK Daemon)
    participant Javac as javax.tools.JavaCompiler

    Build->>Sock: 连接 $JUX_CACHE/run/javacd-<jdk_hash>.sock
    alt 守护进程未启动
        Build->>Daemon: 自动后台拉起 (使用目标 JDK, 内嵌无依赖 javacd.jar)
        Daemon-->>Sock: 绑定 Socket 并就绪 (~180ms 一次性)
    end
    Build->>Sock: CompileRequest (源列表, CAS Classpath, 输出目录, Flags, APT 配置)
    Sock->>Daemon: 反序列化请求 (手写大端定长 Length-Prefixed Binary Frame + UTF-8, 零 Java 外部依赖)
    Daemon->>Javac: 复用已 JIT 预热编译器 + 持久化 JAR/jimage ZipFileSystem 缓存
    Javac-->>Daemon: 写入 .class + 结构化 Diagnostic 列表
    Daemon-->>Build: CompileResponse (退出码, 结构化诊断含行列与错误码, 耗时指标)
```

#### 关键工程保障

1. **按 JDK 隔离**：每个 `(jdk_home, jvm_args_hash)` 对应独立守护进程，避免多项目切换 JDK 时版本串台。
2. **元数据与 JIT 跨次复用**：自定义 `ForwardingJavaFileManager`，对 `$JUX_CACHE/cas/` 下的只读 JAR 保持轻量打开句柄与目录索引缓存；第二次及以后的增量编译完全跳过 JVM 启动与 `javac` JIT 预热，小模块编译压至 **30–80ms**。
3. **资源收敛与自动退避**：
   - 空闲超阈值（默认 10 分钟，可配置）自动优雅退出释放内存；
   - 限制堆上限（如 `-Xmx1g`，可配），检测到 OOM 或连接异常时自动重启或无缝回退至一次性直连 `javac` 子进程（支持 `JUX_NO_DAEMON=1` 强制禁用，适配短命 CI 容器）。
4. **结构化诊断回传与坐标系显式转换**：直接监听 `javax.tools.DiagnosticListener`，将 `javac` 的源文件路径、起止 **UTF-16 `char` 代码单元偏移**（`Diagnostic.getStartPosition()` / `getEndPosition()`，而非字节偏移！）、错误代码与消息回传给 Rust 侧，在 `jux_javacd` 接收边界通过 `LineIndex` 显式转换为内部 `Utf8Offset` / `Utf8Range`（遵循 [00-core-contracts.md](./00-core-contracts.md) 契约四），统一由 `jux_diagnostics` 渲染，保证含中文与 Emoji 源码的精准定位。

### 4.3 有序 `ActionKey`、分级 `CachePolicy` 与 Compile Avoidance

每个模块编译动作严格遵循 [00-core-contracts.md](./00-core-contracts.md) 契约二计算 **BLAKE3 `ActionKey`**：

```text
ActionKey(M) = BLAKE3(
    schema_version,
    spec_channel_namespace,
    jdk_version_fingerprint,
    release_target,
    compile_flags_canonical,
    sorted(source_file_path -> source_file_blake3),
    sorted(resource_file_path -> resource_file_blake3),
    ORDERED_LIST(                                           // 严格按 CompilationView 搜索顺序入键, 绝不排序!
        module_output -> PublicAbiFingerprint(dep)          // 含 ConstantValue 编译期常量!
        | external_jar -> (jar_sha256, logical_filename_if_modulepath)
    ),
    ORDERED_LIST(processor_entries_and_declared_inputs)
)
```

- **顺序敏感与常量传播**：交换两个含同名类 JAR 的顺序，或修改上游 `public static final` 常量值，均会导致 `ActionKey` 变化并精准重编，产物与干净 `javac` 一致；仅修改上游方法体实现时，`PublicAbiFingerprint` 保持不变，下游模块跳过调用 `javac`。
- **保守分级缓存策略（`CachePolicy`）**：
  - **纯编译（`-proc:none`）**：允许本地与远程/共享缓存；
  - **已知封闭输入生成器**（如显式枚举 `lombok.config` 链的白名单配置或未来 `jux-gen` 纯值生成器）：输入完备时允许缓存，配置文件变更立即失效；
  - **未知/任意第三方 APT**：ClassLoader 隔离不等于输入封闭，**默认不复用缓存，严禁上传共享/远程缓存**（除非用户在 `jux.toml` 显式声明全部额外输入并承担风险）。

### 4.4 Annotation Processing (APT) 隔离与面向未来的 `jux-gen`

针对 Java 生态最棘手的 APT 与代码生成问题，架构采取清晰的三层治理：

1. **第一层：传统 APT 显式隔离与保守缓存（Phase 2）**
   - 仅当模块在 `[annotation-processors]` 显式声明处理器时才启用 APT（无 APT 时显式传 `-proc:none`）；
   - APT 运行在独立的 Processor ClassLoader 中，生成源码强制输出到受管隔离目录 `target/jux/generated-sources/apt/`，作为明确产物纳入 `ProjectModel`；
   - **默认不缓存无法枚举外部读取文件的未知 APT**，确保修改处理器读取的外部配置时生成物必定更新。
2. **第二层：高频生态框架零 APT 语义内置（Phase 3）**
   - 如 [03-semantic-and-salsa.md](./03-semantic-and-salsa.md) 所述，Lombok 与常见框架在语义/LSP 引擎中原生内置虚拟成员合成，开发编辑期零 `javac` 参与；仅在最终 `jux build` 发射字节码时经 `jux-javacd` 跑 Lombok 处理器产出标准字节码。
3. **第三层：面向未来的增量代码生成协议 `jux-gen`（借鉴 Roslyn `IIncrementalGenerator`）**
   - 长期为新世代 Java 代码生成器提供声明式管道协议：输入严格限制为从 `DeclShape` 提取的**纯值记录**与声明输入，严禁任意磁盘侧读，从而成为真正可安全缓存、可早停的增量代码生成层。

### 4.5 测试运行器与缓存感知任务编排

- **原生测试执行（`jux test`）**：
  - 自动探测 JUnit 5/6（JUnit Platform）、TestNG 与 JUnit 4，通过轻量内嵌测试启动器按模块/类粒度并行执行；
  - **默认不复用历史测试通过结果（防 CI 假绿）**：由于任意测试（尤其是集成测试）可能依赖外部数据库、时钟、环境变量或文件系统状态，`jux test` 默认每次真实执行；仅当测试套件在 `jux.toml` 中显式声明为封闭纯单元测试（`pure = true` 并锁定环境变量白名单）且开启 `--cache` 时，才允许复用结果；
  - 实时流式展示失败堆栈、源码上下文与断言 Diff。
- **Workspace 任务运行器（`jux task`，借鉴 Vite Task）**：
  - 依据 `jux.toml` 中 `[tasks.*]` 的 `depends` / `inputs` / `outputs` 构建跨模块任务 DAG；未声明完整 `inputs`/`outputs` 的任务默认标记为不可缓存，确保结果可信。
