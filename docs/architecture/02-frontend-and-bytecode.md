# 02. 共享语法前端与零拷贝二进制索引内核

> 对应 Crate：`jux_lexer`、`jux_syntax`、`jux_stub`、`jux_classfile`

本层是整个 `jux` 工具链的性能地基。它融合了 **Roslyn Full-Fidelity Red-Green CST**、**IntelliJ PSI `StubTree`/`Chameleon` 懒解析**、**Oxc 批处理吞吐工程** 与 **Java 独有的 `.class`/`jimage` 二进制符号红利**，让 Formatter、Linter、构建 ABI 计算与百万行级 LSP 共享一套完全容错、无锁、零 GC 的底层内核。

---

## 1. 词法分析器（`jux_lexer`）

### 1.1 设计原则

- **手写零拷贝流式扫描（`[u8; 256]` 查表 + `memchr`）**：直接操作 `&str`（UTF-8 字节切片），不分配 `String`，仅产出紧凑的 `(SyntaxKind, Utf8Len)` 长度流。优先采用手写状态机 + 首字节查表 + `memchr` SIMD 扫长串/注释（不盲目引入 `logos`），兼顾与生成式词法器同级的吞吐与 `\uXXXX`/Text Blocks/容错截断的精细控制。
- **全量覆盖 Java 8–29 + Valhalla 词法特性**：
  - Unicode 转义预处理（`\uXXXX`）：用 `memchr` 做快路径探测（无 `\u` 出现，占真实源码 99.9%+）下零开销直接切片；检测到 `\u` 时按 JLS §3.3 规范平滑切换至解码光标，同时保留原始字节偏移映射表，确保报错位置与 Formatter 偏移 100% 精准。
  - **上下文关键字（Contextual Keywords）**：Java 从 9 到 29 新增大量上下文关键字（`var`, `yield`, `record`, `sealed`, `non-sealed`, `permits`, `when`, `module`, `open`, `requires`, `exports`, `opens`, `uses`, `provides`, `to`, `with`, `transitive`, `value`）。Lexer 统一产出 `IDENT`（或在 `non-sealed` 场景下按需识别），由 Parser 根据语法位置升级为对应关键字节点，避免在旧版代码中误伤变量名（如命名为 `value` 或 `record` 的字段）。
  - **现代字面量与注释**：Text Blocks（`"""..."""`）、Markdown 文档注释（`/// ...`，JEP 467）、嵌套传统注释边界恢复、未闭合字符串/字符字面量的容错截断（遇到换行立即优雅恢复，不吞噬后续代码）。
  - **Valhalla 空标记 Token**：精确区分类型后缀 `!` / `?` 与逻辑非 `!` / 三元运算符 `?`（词法层统一产出 `BANG` / `QUESTION`，由语法层按上下文消歧，不破坏现有表达式语法）。

### 1.2 Trivia 分类与归属

词法层明确区分有效 Token 与 **Trivia**（空白 `WHITESPACE`、换行 `NEWLINE`、行注释 `LINE_COMMENT`、块注释 `BLOCK_COMMENT`、文档注释 `DOC_COMMENT`）。所有 Trivia 完整进入 CST，保证**全保真可逆（Round-Trip Invariant）**：

```text
forall input: &str,  parse(input).syntax().to_full_string() == input
```

---

## 2. 容错语法解析器与 Red-Green CST（`jux_syntax`）

### 2.1 解析器架构：手写递归下降 + Pratt 表达式解析 + 事件流解耦

借鉴 `rust-analyzer` 与 `ruff_python_parser`，`jux_syntax` 拒绝使用 LALR/ANTLR 等生成式解析器（难以精细控制错误恢复与 Java 复杂二义性），采用纯手写解析器，并采用 **Parser → Event Stream → TreeSink** 解耦架构：

```mermaid
flowchart LR
    Src["UTF-8 Source (&str)"] --> Lex["jux_lexer (Token + Trivia 长度流)"]
    Lex --> Parser["手写容错 Parser (递归下降 + Pratt + 有限前瞻)"]
    Parser --> Events["Event 流 (StartNode / Token / FinishNode / Error)"]
    Events --> SinkRG["RedGreenSink (构建不可变 Rowan CST, 供 LSP/Formatter)"]
    Events --> SinkStub["StubOnlySink (跳过方法体, 直接产出紧凑 StubTree)"]
```

#### Java 语法关键难点与针对性设计

1. **尖括号泛型 vs 比较运算符二义性（`a < b && c > d` vs `Foo<Bar, Baz> x`）**：
   - 采用**有界启发式前瞻（Bounded Speculative Lookahead）**配合记忆化（Memoizing Backtrack Point），防止恶意/极端嵌套泛型退化为指数级回溯（保证最坏时间复杂度 O(N)）。
2. **Lambda 与强制类型转换二义性（`(a, b) -> ...` vs `(Type) expr` vs `(a + b)`）**：
   - 括号开头先做轻量括号扫描探测是否紧跟 `->`，准确切入 Lambda 参数解析，避免反复回滚分配。
3. **Java 25+ 紧凑源文件（Compact Source Files，JEP 512）**：
   - 支持无外层 `class` 包裹的顶层字段与实例 `void main()` 方法，CST 建模为 `COMPACT_COMPILATION_UNIT`，向下游语义层显式暴露隐式未命名类语义。
4. **Java 29 / Project Valhalla 语法一等公民**：
   - 原生解析 `value class`、`value record`、`strict` 修饰符（若预览/正式语法启用）、Null-Restricted 类型语法（`Foo!`, `Foo?`, `String![]!`）、灵活构造器序言（Flexible Constructor Bodies，JEP 513：`super(...)` 之前的语句校验）。
5. **强健错误恢复（Recovery Sets）**：
   - 在编译单元、类成员、语句块、参数列表、注解参数五层边界配置同步恢复集（如 `;`, `}`, `@`, `public/private/protected`, `class/interface/record/enum/value`）。
   - 解析器**永不 Panic、永不死循环**（通过单调前进断言保证每次循环必定消耗 Token 或终止）。

### 2.2 Full-Fidelity Red-Green CST（Roslyn / Rowan 范式）

```mermaid
flowchart TB
    subgraph Red["Red Tree (按需构建视图, 附带父指针 + 绝对偏移 TextRange)"]
        RRoot["SyntaxNode (CompilationUnit @ 0..1024)"]
        RClass["SyntaxNode (ClassDecl @ 32..1020)"]
        RMethod["SyntaxNode (MethodDecl @ 120..480)"]
        RRoot --> RClass
        RClass --> RMethod
    end

    subgraph Green["Green Tree (不可变, 仅存相对长度, Hash-Consed 结构共享)"]
        GRoot["GreenNode (len=1024)"]
        GClass["GreenNode (len=988)"]
        GMethod["GreenNode (len=360)"]
        GToken["GreenToken ('public', len=6, interned)"]
        GRoot --> GClass
        GClass --> GMethod
        GMethod --> GToken
    end

    RRoot -. "Arc 指向" .-> GRoot
    RClass -. "Arc 指向" .-> GClass
    RMethod -. "Arc 指向" .-> GMethod
```

- **Green Tree（共享不可变底座）**：
  - 仅存储 `SyntaxKind`、字节长度与子节点列表；**不含父指针、不含绝对行号/偏移**。
  - 底层在 M0.3 评估 `rowan` 与自研 `triomphe::ThinArc` 实现（`triomphe::Arc` 去掉 `Weak` 计数，每个节点省 8 字节且天然对齐 `jux_base::Utf8Offset`）。
  - **有界 Token 去重（警惕 LSP 内存泄漏）**：常见短 Token（关键字、标点、高频短标识符与常规空白）在有界/局部 `NodeCache` 中驻留去重（Hash-Consing），而大字符串字面量、Text Block 与长注释随 `GreenToken` 生命周期自然释放——**严禁**在长驻 LSP 中使用永不释放的进程级全局字符串 Interner。
- **Red Tree（强类型 AST 视图外壳）**：
  - 围绕无类型 `SyntaxNode` 生成零成本强类型包装器（如 `ast::ClassDecl`、`ast::MethodDecl`、`ast::CallExpr`），通过 `cast(node) -> Option<Self>` 提供安全访问，供 Formatter、Linter 与 HIR 降级使用。
- **Trivia 精确附着规则（面向 Formatter 与重构）**：
  - 遵循 Roslyn 规则：同一行尾部的空白与注释归属前一个 Token 的 `TrailingTrivia`（直至第一个换行符含该换行）；换行之后、下一个 Token 之前的空白、注释与 Javadoc 归属下一个 Token 的 `LeadingTrivia`。确保移动一个方法或字段声明时，其上方的 Javadoc 与行内注释天然随行移动，永不丢失。

### 2.3 Chameleon 延迟解析块与局部增量重解析（汲取 IntelliJ PSI + `rust-analyzer`）

对于一个 5000 行的 Java 类文件，打开或后台扫描时完全没必要一次性把 80 个方法体解析成数十万个表达式节点：

1. **外层快速扫描（Skeleton Pass）**：
   - 解析器遇到方法体 `{ ... }`、构造器体 `{ ... }`、静态/实例初始化块 `{ ... }` 时，在 **Chameleon 模式**下仅执行极速词法括号匹配（正确跳过字符串、字符字面量、Text Block 与注释中的大括号），将整块包裹为单一的 `LAZY_BLOCK` 节点，直接跳过内部表达式解析。
2. **按需展开（On-Demand Inflation）**：
   - 仅当某个功能（当前编辑器视口高亮、光标处补全、方法级 Lint/类型检查、Formatter 格式化该文件）真正请求方法体内部时，才按该 `LAZY_BLOCK` 的原始文本切片调用局部解析器展开其 Green 子树，并通过 Salsa 缓存（按块文本哈希记忆化）。
3. **块级增量重解析（Block Reparse）**：
   - 当用户在编辑器中仅修改某方法体内部且未破坏该块的大括号平衡时，增量重解析只需**重解析当前单个方法体**，并将新的方法体 GreenNode 沿极短的父路径（通常 3–4 层）替换回根 GreenTree——整个文件的重解析耗时控制在 **< 100 微秒**！

### 2.4 单一语法树起步与按实测演进策略

为避免在尚未获得真实负载 Profile 前同时维护两套语法树实现，**首版全线统一采用单一 Rowan 风格 Full-Fidelity Red-Green CST**，仅通过解析模式区分工作量：

| 运行场景 | 解析模式 | 内存策略 | 典型命令 |
| :--- | :--- | :--- | :--- |
| **批处理全仓扫描** | `ParseMode::Full` | 单文件独立解析，使用 Rayon Work-Stealing 并行处理，单文件处理完毕即释放整树 | `jux fmt`、`jux lint` (Tier 1) |
| **增量交互与语义分析** | `ParseMode::Chameleon` | 不可变 GreenTree 结构共享 + `DeclShape`/`DeclSourceMap` 分离 + 按需展开单个方法体 | `jux lsp`、`jux check` (Tier 2) |

> 仅当真实仓库 Profile 明确证实 Red-Green CST 在批处理 CLI 中成为主要瓶颈时，再评估是否通过现有 `TreeSink` 抽象接入批处理专用的紧凑 Arena 后端。

---

## 3. 声明骨架分离（`DeclShape` + `DeclSourceMap`）与 `StubIndex`（`jux_stub`）

借鉴 IntelliJ PSI 的 `StubTree`/`StubIndex` 与 `rust-analyzer` 的 `ItemTree`/`AstIdMap` 分离实践，严格遵循 [00-core-contracts.md](./00-core-contracts.md) 中的契约三，将单文件声明索引拆分为**两个独立不可变数据结构**，彻底杜绝“为了早停忽略偏移量导致跳转错位”的经典陷阱：

### 3.1 `DeclShape`（位置无关语义骨架）vs `DeclSourceMap`（当前版本位置表）

- **`DeclShape`（语义早停输入，严禁包含任何偏移/行号）**：
  - 使用 32-bit 稳定局部索引 `DeclIdx` 存储于连续 `Vec` 中，采用编译器生成的标准 `#[derive(PartialEq, Eq, Hash)]`：
  - **保留**：`package` 声明、`import` / `import static` / `import module` 列表、顶层及嵌套类型声明及其修饰符/泛型参数/超类型引用、字段声明（含编译期常量字面量初值）、方法与构造器签名、声明上的注解及其常量参数；
  - **彻底剥离**：所有方法体、初始化块、Lambda 表达式体、局部变量、注释空白，**以及一切 `Utf8Offset` / `Utf8Range` 位置信息**。
- **`DeclSourceMap`（表现层专用，绝不进入类型检查依赖图）**：
  - 轻量映射表：`DeclIdx -> Utf8Range`（以及节点声明名精确范围），随每次编辑同步更新；
  - 仅在 `Go to Definition`、诊断渲染、Hover 与 `Rename` 生成编辑的最后一跳查询。

### 3.2 分离设计带来的三大架构收益

1. **正确且彻底的 Early Cutoff**：在同一文件第一个方法体内插入 500 行代码后，`DeclShape` 按完整值比较（标准 `Eq`）完全相等，跨文件调用方的 `infer_body` 重算次数 **严格为 0**；同时，用户跳转到第二个方法时查询当前 `DeclSourceMap`，精准落在 +500 行后的新位置。
2. **极低内存与磁盘持久化缓存（`rkyv` + `bytecheck` 校验零拷贝）**：
   - 按 `(file_content_blake3, spec_channel)` 将紧凑二进制 `DeclShape` 缓存到 `$JUX_CACHE/stubs/`；
   - 文件头强制写入 `magic + format_version + target_endian_tag + schema_hash + spec_channel + blake3_payload_digest`，读取时强制执行 **`rkyv::access`（`bytecheck`）校验**（严禁 `access_unchecked`），校验失败或版本不匹配时静默删除并重建；
   - 合并后的大体量只读 Stub Pack 通过原子 `rename` 落盘后以 `memmap2` 零拷贝访问，而单个 `< 64 KB` 零散缓存文件直接 `fs::read` 读入对齐缓冲（避免 `SIGBUS` 与 TLB shootdown 开销）。
3. **全局 `StubIndex` 倒排索引**：基于所有源码 `DeclShape` 与按 `CompilationView` 派生的字节码索引建立无锁倒排映射（不可变快照切换用 `arc-swap`，物理档案句柄缓存用 `papaya`/`arc-swap`，绝不存放依赖 Revision 的语义可变状态）：
   - `ShortNameIndex`: 简单类名 → 全限定名候选列表（Auto-Import 与 `Go to Class`）
   - `FqnIndex`: 全限定名 → 来源定位（`(FileId, DeclIdx)` 或逻辑 `BytecodeEntry`）
   - `SuperTypeIndex`: 父类/接口短名 → 子类候选集合（Type Hierarchy 与重写方法查找）
   - `AnnotationIndex`: 注解名 → 被标注符号集合

---

## 4. 零拷贝二进制字节码与 ABI 引擎（`jux_classfile`）

Java 相比 Python / TypeScript 拥有显著的结构性红利：**所有 JDK 标准库（`lib/modules` 与 `lib/ct.sym`）与第三方依赖（`.jar`）均是结构紧凑、强类型的标准二进制元数据**。`jux_classfile` 纯 Rust 实现，零 JVM 依赖，并严格遵循 **“物理字节共享、逻辑编译视图隔离”** 契约（见 [00-core-contracts.md](./00-core-contracts.md)）。

### 4.1 四类零拷贝容器与逻辑视图架构

```mermaid
flowchart TD
    subgraph Containers["物理只读容器 (共享 mmap, 全局只加载一次)"]
        JImage["JDK lib/modules (jimage 完美哈希表)"]
        CtSym["JDK lib/ct.sym (JEP 247 历史 --release 平台 API 存根)"]
        Jar["JAR / Multi-Release JAR (JEP 238, Central Directory 索引)"]
        Dir["本地编译输出目录 (.class, fs::read 安全读取)"]
    end

    subgraph LogicalView["按 CompilationView 派生的逻辑视图"]
        ViewSel["按 (ReleaseTarget, SpecChannel) 路由: 选择 ct.sym vs jimage 与 MR-JAR 最高 <= release 版本"]
    end

    subgraph Parser["jux_classfile 字节码解析内核"]
        CP["Lazy Constant Pool (按需切片索引, 零字符串预分配)"]
        Header["Class Header + AccessFlags (稳定规范 vs 隔离实验规范解码)"]
        Members["Fields / Methods / Generic Signature / ConstantValue 解析器"]
        Attrs["属性解码: Signature / Annotations / TypeAnnotations / Record / PermittedSubclasses / Module"]
    end

    subgraph Consumers["双下游消费方"]
        Sym["BytecodeClassDef -> 注入 jux_sema 统一符号层"]
        ABI["PublicAbiHasher -> 产出确定性 ABI 指纹 (含 ConstantValue) 驱动 Compile Avoidance"]
    end

    JImage --> ViewSel
    CtSym --> ViewSel
    Jar --> ViewSel
    Dir --> ViewSel
    ViewSel --> Parser
    Parser --> Sym
    Parser --> ABI
```

#### 核心工程细节

1. **JDK 平台 API 双源路由（`jimage` + `ct.sym`，JEP 247）**：
   - 当未指定跨版本 `--release`（或 `release == jdk.major`）时，直接通过只读 `mmap` 读取 `lib/modules`（`jimage` 格式，Magic `0xCAFEDADA`），仅解析目录表即可完成包/类定位，按需读取或通过 `flate2`（`zlib-rs` 纯 Rust SIMD 后端）解压单个 `.class`（同时兼容 `jlink --compress` 产出的压缩 `jimage` 资源）；
   - 当指定 `--release N`（如 JDK 25 上编译 `--release 17` 或 JDK 21 上 `--release 8`）时，自动切换至 `$JDK_HOME/lib/ct.sym`（ZIP 归档，按版本符号编码目录存放历史 JDK 精确公开 API `.sig` 字节码），采用下述无锁 Central Directory 读取器并发访问，确保类型检查与补全看到的平台 API 与 `javac --release N` 100% 一致！
2. **无锁并发 JAR / Multi-Release JAR 读取器（JEP 238，绕开 `zip::ZipArchive` `&mut self` 瓶颈）**：
   - `zip::ZipArchive` 读取需要 `&mut self`（内部 `Seek`），多 Rayon 线程同时从同一大型 JAR（如 `spring-core.jar`、`guava.jar`）解压不同 `.class` 会被迫串行。因此 `jux_classfile` 对只读 `mmap` 的 CAS JAR 与 `ct.sym` **自研只读 ZIP / ZIP64 Central Directory 解析器**，一次建表索引根目录与 `META-INF/versions/<N>/`（检测到 `Multi-Release: true` 时）全部条目偏移；
   - **绝不一次性解压所有 `.class`！** 查询 `(ArchiveId, ReleaseTarget, Fqn)` 时，动态选择 `<= ReleaseTarget` 的最高版本条目，校验 Local File Header 边界后直接对 `&mmap[data_start..data_end]` 使用 **`flate2`（`zlib-rs` 纯 Rust SIMD 后端）完全无锁并行解压**（`zip` Crate 仅用于打包/写入 JAR）。
   - 物理档案映射句柄按只读内容摘要缓存于 `arc-swap` / `papaya` 无锁缓存中，全局仅映射一次。
3. **Mmap 安全封装边界**：
   - 仅对严格不可变的只读文件（CAS 中原子 `rename` 落盘的只读 JAR 与 JDK 安装目录内的 `lib/modules`/`ct.sym`）使用 `mmap`；对可能被并发覆盖的本地编译输出 `.class` 一律采用 `fs::read`，确保 100% 内存安全。

### 4.2 稳定通道（Java 8–25 LTS）与实验预览通道（Valhalla）严格隔离

遵循 Conformance-First 原则，**`jux_classfile` 绝不将尚未定稿的预览字节码位编码冻结为稳定 ABI**：

| 通道 | 覆盖范围 | 解析与降级策略 |
| :--- | :--- | :--- |
| **稳定通道 (`SpecChannel::Stable`)** | Java 8–25 LTS（已定稿 JVMS 规范：`Signature`、`RuntimeVisible/Invisible(Type)Annotations`、`Record`、`PermittedSubclasses`、`NestHost/Members`、`Module`、`MethodParameters`、`ConstantValue`） | 严格按对应定稿 JVMS 版本解码；若遇到高于当前稳定上限的 `major_version` 或未知关键标志位，返回可解释的 `UnsupportedClassVersion` / 降级诊断，**绝不按草案规则静默误读** |
| **实验预览通道 (`SpecChannel::Experimental`)** | Project Valhalla / JDK EA 构建（如 JEP 401 `ACC_IDENTITY`、`ACC_STRICT`、`LoadableDescriptors` JVMS §4.7.32 等） | 仅在显式开启特定 EA Profile 时激活，解码规则绑定具体 `build_id` 并写入独立缓存命名空间；同时 `jux_classfile` 与 `jux_types` 的内部数据结构已原生预留 `ClassFlavor` / `StrictField` / `LoadableDescriptors` 扩展槽，待 JEP 定稿后零重构晋升至稳定通道 |

### 4.3 确定性 Public ABI 指纹（含编译期常量内联）

`jux_classfile` 提供独立的 `AbiFingerprint` 提取器，直接从编译输出 `.class` 字节流中**跳过所有方法体字节码（`Code` 属性）与调试信息**，对以下对外契约字段按规范排序后做 **BLAKE3** 哈希：

- **纳入哈希**：规范通道命名空间、类访问标志、类名、父类与接口、泛型 `Signature`、非 `private` 字段（名称、描述符、签名、注解、以及**必须包含 `ConstantValue` 编译期常量初值**——因为 `javac` 会将 `public static final` 原始类型与 `String` 常量内联进调用方字节码！）、非 `private` 方法与构造器（名称、描述符、签名、`Exceptions`、`AnnotationDefault`、参数与类型注解）、`Record` 组件、`PermittedSubclasses`、`InnerClasses` 公开项、`Module` 导出表（实验通道下额外纳入 `LoadableDescriptors` 与值类标记）。
- **显式忽略**：所有方法 `Code` 字节码、`LineNumberTable`、`LocalVariableTable`、`SourceFile`、私有字段与私有方法（不含嵌套类合成契约项）、Synthetic Lambda 方法体。

**架构收益**：修改核心公共库 `common-core` 某个方法体内部实现时，其 Public ABI 指纹不变，下游依赖模块跳过调用 `javac`；而一旦修改 `public static final` 常量或公开签名，ABI 指纹立即变化，下游模块精准触发重编译，产物与干净构建 100% 一致。
