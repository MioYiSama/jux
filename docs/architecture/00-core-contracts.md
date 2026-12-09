# 00. 核心不变量契约（Core Contracts）

> **为什么单独置顶本篇？**
> 架构中有些决策（Crate 拆分、内存分配器、插件 ABI）可以随真实负载演进；但以下**四份核心契约**一旦写进锁文件、构建缓存或持久化索引，事后纠错代价极高，且出错会导致最危险的失败形态——**工具跑得飞快，却给出错误的编译产物、漏掉的诊断或错位的跳转**。
>
> 在编写任何大规模子系统代码之前，Phase 0 必须先用代码原型（Spike A / Spike B）与自动化测试钉死这四份契约。

---

## 契约一：`CompilationView`（编译器实际看见的世界）

> **核心原则**：磁盘上同一份物理 JDK 或 JAR 字节，在不同编译目标下**不等于**同一份可见 API；物理字节全局共享一次，逻辑可见视图按编译目标显式派生。

```rust
/// 描述一次编译或语义分析中，编译器/类型系统实际看见的完整只读世界。
pub struct CompilationView {
    /// 实际执行的 JDK 安装（用于定位 lib/modules、lib/ct.sym 与 javacd）
    pub jdk: JdkId,
    /// 语言与平台 API 目标版本（对应 javac --release 或 -source/-target）
    pub release: ReleaseTarget,
    /// 规范通道：稳定 JLS/JVMS 版本 vs 显式隔离的实验预览通道
    pub spec_channel: SpecChannel,
    /// 平台 API 视图（对齐 JEP 247，严禁仅凭字节码目标版本号复用！）：
    /// - HistoricalRelease(N) (javac --release N 且 N < jdk.major) -> $JDK_HOME/lib/ct.sym 对应版本存根
    /// - CurrentRelease(N)    (javac --release N 且 N == jdk.major) -> 当前 JDK lib/modules + 限制可观察系统模块
    /// - SourceTargetOnly     (-source N -target N 且未指定 bootclasspath) -> 当前 JDK lib/modules
    /// - ExplicitBootClasspath -> 显式指定的 bootclasspath
    /// 注：支持编译目标为 Java 8–25 LTS；运行 jux-javacd / 构建宿主机最低要求 JDK 17+。
    pub platform_api: PlatformApiView,
    /// 各搜索路径角色分立；每种角色内部严格保序（支持 ExternalJar 与 ModuleOutput 任意交错排布, 严禁拆分后各自排序！）
    pub class_path: Vec<SearchPathEntry>,
    pub module_path: Vec<ModulePathEntry>,
    pub upgrade_module_path: Vec<ModulePathEntry>,
    /// 显式声明的注解处理器路径与缓存策略（与主 class_path 物理隔离）
    pub processor_path: Vec<SearchPathEntry>,
    /// 项目模型完整性声明：遇到无法静态求值的构建插件时显式降级，绝不伪装权威
    pub completeness: ModelCompleteness,
}

pub enum SpecChannel {
    /// 稳定规范（如 Java 8..=25 LTS），绑定确定规范与 OpenJDK 测试语料
    Stable,
    /// 实验通道（如 Valhalla EA），携带具体 EA build 标识与独立缓存命名空间
    Experimental { profile: String, build_id: String },
}

pub struct ModulePathEntry {
    /// 全局 CAS 中的只读物理字节（零拷贝共享）
    pub physical_jar: CasArtifactId,
    /// 逻辑文件名（如 "guava-33.3.0-jre.jar"），供 JPMS Automatic Module Name 推导
    pub logical_filename: String,
    /// 模块名来源：Explicit(module-info) | Manifest(Automatic-Module-Name) | FilenameDerived
    pub module_name_source: ModuleNameSource,
}

pub enum ModelCompleteness {
    Complete,
    Partial { gaps: Vec<ModelGap> },
}
```

### 强制不变量与验收标准

1. **搜索路径严格保序**：`class_path`、`module_path`、`processor_path` 均为有序列表；当两个 JAR 包含同名类（shadowing）时，`[A, B]` 与 `[B, A]` 是截然不同的 `CompilationView`。
2. **平台 API 模式精确区分（JEP 247）**：在 JDK 21 上分别执行 ① `--release 8`（历史版本，读 `ct.sym`，`List.of` 不可见）、② `--release 21`（同当前 JDK 版本，读 `lib/modules` 并限制可观察系统模块，**不得依赖 `ct.sym` 含 21 签名**）、③ 无 bootclasspath 的 `-source 8 -target 8`（读 JDK 21 `lib/modules`，`List.of` 可见），三者必须分别对齐真实 `javac` 行为。
3. **Multi-Release JAR 视图隔离（JEP 238）**：底层 `mmap` 共享同一份物理 JAR，但类查找键为 `(ArchiveId, ReleaseTarget, Fqn)`；当 `MANIFEST.MF` 声明 `Multi-Release: true` 时，解析 `META-INF/versions/<=release/` 中最高版本的条目，确保与 `javac` 选中同一份 `.class`。
4. **Automatic Module Name 保真（JPMS `ModuleFinder`）**：若 `--module-path` 上某 JAR 既无 `module-info.class` 也无 `Automatic-Module-Name` 清单项，传给 `javac`/`java` 前必须通过零拷贝硬链接/符号链接映射为 `logical_filename`（绝不直接将纯哈希文件名 `024279a8...jar` 暴露给 `ModuleFinder`）。
5. **实验规范缓存隔离**：`SpecChannel::Experimental` 必须进入所有字节码解码、Stub 缓存与构建缓存的命名空间前缀，确保未定稿的预览位编码绝不污染稳定通道。

---

## 契约二：`ActionKey` 与 `CachePolicy`（何时可以安全跳过执行）

> **核心原则**：ClassLoader 隔离不等于输入封闭；不能穷举全部输入依赖的动作，**默认不可缓存**，更绝不上传共享/远程缓存。

### 2.1 有序 `ActionKey` 构成

```text
ActionKey(Action) = BLAKE3(
    schema_version,
    spec_channel_namespace,                      // 稳定 vs 实验隔离
    jdk_fingerprint,
    release_target,
    compile_flags_canonical,
    sorted(source_rel_path -> source_blake3),    // 同一源码集内路径唯一
    sorted(resource_rel_path -> resource_blake3),
    ORDERED_LIST(                                // 严禁排序! 严格按 CompilationView 顺序入键
        module_output -> PublicAbiFingerprint(module)
        | external_jar -> (jar_sha256, logical_filename_if_modulepath)
    ),
    ORDERED_LIST(processor_entries_and_declared_inputs)
)
```

> **Java 编译期常量内联特别规则**：`javac` 会将 `public static final` 原始类型与 `String` 常量直接内联到调用方字节码中。因此 `PublicAbiFingerprint` **必须纳入非私有字段的 `ConstantValue` 属性值**；修改公开常量必须导致上游 ABI 变化并触发下游重编。

### 2.2 四级分级缓存策略（`CachePolicy`）

| 动作类型 | 缓存策略 | 允许本地缓存 | 允许共享/远程缓存 | 说明 |
| :--- | :--- | :---: | :---: | :--- |
| **普通无 APT 编译（`-proc:none`）** | `CacheablePure` | 是 | 是 | 输入完全枚举且确定性 |
| **已知封闭输入生成器**（如内置白名单 Lombok + 显式枚举 `lombok.config` 链，或未来 `jux-gen` 纯值生成器） | `CacheableWithDeclaredInputs` | 是 | 是（仅当全部声明输入哈希完整） | 配置文件改动立即失效 |
| **未知/任意第三方 APT** | `UncacheableByDefault` | **否**（除非用户在 `jux.toml` 显式声明 `cache = "unsafe-allow"` 与 `extra-inputs`） | **严禁** | APT 可读取任意配置文件、classpath 资源或环境变量 |
| **测试执行（`jux test`）** | `OptInPureOnly` | **默认否**（仅对显式标记为纯单元测试且环境隔离的套件启用 `--cache`） | 仅纯单元测试 | 防止依赖数据库/时钟/外部状态的集成测试出现“假绿” |

### 强制验收标准（Spike B）

1. **同名类顺序敏感**：交换两个含同名类但不同常量值的 JAR 顺序，缓存必须失效，输出与干净 `javac` 一致。
2. **公开常量内联传播**：修改上游模块 `public static final int VERSION = 1` 为 `2`，下游引用模块必须重新编译并观测到新值。
3. **处理器外部配置敏感**：修改 APT 读取的配置文件（即使 `.java` 源码未动），生成物必须重新生成。
4. **有状态测试不假绿**：依赖外部文件/环境变量的测试在默认模式下不得因上次通过而跳过执行。

---

## 契约三：`DeclShape` 与 `DeclSourceMap`（何时可以不重算，且位置绝不漂移）

> **核心原则**：严禁在一个结构体里混放“用于早停的语义形状”和“随编辑变化的字节位置”，更严禁靠自定义 `PartialEq` 忽略下游仍在读取的位置字段。

```mermaid
flowchart LR
    Src["SourceFile(text)"] --> Skel["parse_skeleton(file) -> GreenNode (Chameleon)"]
    Skel --> Shape["file_decl_shape(file) -> DeclShape (无位置信息, derive Eq/Hash)"]
    Skel --> Map["file_source_map(file) -> DeclSourceMap (DeclIdx -> Utf8Range)"]

    Shape -- "Early Cutoff 防火墙" --> NameRes["名称解析 / 类型检查 / 跨文件 infer_body"]
    Map -. "仅表现层按需查询, 绝不进入语义查询依赖图" .-> UI["Go to Definition / Diagnostics 渲染 / Rename Edits"]
```

### 强制不变量与验收标准（Spike A）

1. **严格类型隔离**：`DeclShape` 内部不得出现 `Utf8Offset`、`Utf8Range`、`LineCol` 或任何文本位置字段；所有成员仅用稳定局部序号 `DeclIdx` 标识。`DeclShape` 使用编译器生成的标准 `#[derive(PartialEq, Eq, Hash)]`。
2. **表现层延迟取位**：所有需要源码位置的路径（跳转目标、错误波浪线、重命名编辑、Hover 锚点）在最后一跳按 `(FileId, DeclIdx)` 查询当前 Revision 的 `file_source_map(file)`，绝不从历史早停缓存里读取旧偏移。
3. **局部就绪与全局改写三重安全边界**：
   - 当仓库全局反向索引尚未预热完毕或项目模型为 `Partial` 时，允许立即响应当前文件的语法高亮、局部补全、Hover 与直接依赖跳转；
   - 执行跨文件全局改写（如全局 `Rename`）必须**同时满足三个前提**：① 相关项目模型完整（`ModelCompleteness::Complete`）；② 当前快照的全局反向索引已就绪；③ 应用编辑时文档版本号精确匹配。任一条件不满足时严禁静默改写。
4. **验收断言**：
   - 在同一文件的第一个方法体中插入 500 行后，跨文件调用方的 `infer_body` 重算 **0 次**，对第二个方法的 `Go to Definition` 落在新的行号（+500 行）；
   - **快照一致性**：旧快照已取得方法 2 的 `DeclIdx` 后文件头插入新声明，旧请求必须使用原快照的 `DeclSourceMap` 或被取消，绝不将旧序号套进新映射；
   - **公开签名失效正例**：修改方法 2 公开签名后，跨文件调用方必须触发重算。

---

## 契约四：多坐标系边界契约（`Utf8Offset` / `Utf16Offset` / `LineCol`）

> **核心原则**：Rust 内部源码、`javax.tools.Diagnostic` 与标准 LSP 各自使用不同的文本位置编码，**严禁跨边界传递裸整数位置**。

| 边界 / 子系统 | 原生位置单位 | `jux_base` 强类型表示 | 转换边界 |
| :--- | :--- | :--- | :--- |
| **`jux_lexer` / `jux_syntax` / `jux_fmt` / `jux_lint` / `jux_sema`** | UTF-8 字节偏移 | `Utf8Offset(u32)` / `Utf8Range` | 内部唯一规范坐标 |
| **`javax.tools.Diagnostic`（`jux-javacd`）** | **UTF-16 `char` 代码单元偏移**（Java `CharSequence` 索引） | `Utf16Offset(u32)` | 在 `jux_javacd` 接收边界通过 `LineIndex` 显式转为 `Utf8Offset` |
| **LSP JSON-RPC（`jux_lsp`）** | `(line, utf16_col)`（默认）或协商后的 `utf-8` | `LspPosition` | 在 `jux_lsp` 收发边界通过 `LineIndex` 显式互转 |
| **终端 TTY 渲染（`jux_diagnostics`）** | Unicode 显示列宽（`unicode-width`） | `DisplayCol(u32)` | 仅渲染下划线时计算，不回写源码范围 |

### 强制验收标准

- 所有诊断、跳转与 CodeFix 测试套件必须包含**非 ASCII 黄金测例**：在报错/修改 Token 之前同一行放置中文字符（UTF-8 占 3 字节、UTF-16 占 1 单元、终端占 2 列）与 4 字节 Emoji（如 `🚀`，UTF-8 占 4 字节、UTF-16 占 2 代理对单元），断言：
  1. `jux-javacd` 回传诊断的终端下划线、`jux lsp` 的编辑器波浪线、`jux check --fix` 的文本替换均精准命中同一个目标 Token，零偏移漂移。
