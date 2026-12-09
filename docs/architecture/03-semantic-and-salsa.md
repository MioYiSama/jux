# 03. Salsa 增量语义引擎、JLS 29 类型系统与虚拟成员架构

> 对应 Crate：`jux_db`、`jux_hir`、`jux_types`、`jux_augment`、`jux_sema`

本层是 `jux` 实现“毫秒级 IDE 响应 + Single-Pass CI 深度类型检查 + 百万行百 MB 内存”的核心大脑。它融合了 **Salsa 增量查询**、**Roslyn 不可变快照**、**IntelliJ PSI 统一符号与 `LightElement`**、**Kotlin K2 `Analysis API` 解耦边界** 与 **`tsrs` 紧凑句柄与 Conformance-First 工程纪律**。

---

## 1. Salsa 增量查询架构与并发模型（`jux_db`）

### 1.1 彻底消灭全局锁与 Dumb Mode

与 IntelliJ PSI 的“可变树 + 全局 Read/Write Lock”相反，`jux_db` 基于 **Salsa** 构建纯函数式增量计算图：

- **输入层（Salsa Inputs）**：
  - `SourceFile(FileId)`: 文件文本内容（`Arc<str>`）、所属模块 `ModuleId`
  - `CompilationViewInput(ModuleId)`: 严格保序的 `CompilationView`（含 `ReleaseTarget`、`SpecChannel`、`PlatformApiView`（`jimage` 或 `ct.sym`）、有序 `class_path` / `module_path` 与逻辑文件名、Lombok 配置与 `ModelCompleteness`）
  - `PhysicalArchiveInput(ArchiveId)`: 全局共享的只读物理 JAR / `jimage` / `ct.sym` 句柄（物理字节仅加载一次，逻辑类解析按 `ReleaseTarget` 隔离）
- **派生存储与多级早停（Derived Queries & Early Cutoff）**：

```mermaid
flowchart TD
    I1["Input: SourceFile(text)"] --> Q1["parse_skeleton(file) -> GreenNode (Chameleon 跳过方法体)"]
    Q1 --> Q2["file_decl_shape(file) -> DeclShape (无位置信息, derive Eq)"]
    Q1 --> QMap["file_source_map(file) -> DeclSourceMap (DeclIdx -> Utf8Range, 仅表现层消费)"]
    Q2 -- "Early Cutoff 防火墙 #1 (方法体与行号变化不穿透)" --> Q3["module_symbol_index(module) -> ModuleSymbolIndex"]
    Q3 --> Q4["resolve_class_hierarchy(class_id) -> SuperTypes + GenericBounds"]
    Q4 -- "Early Cutoff 防火墙 #2 (非公开签名改动不穿透)" --> Q5["class_members(class_id) -> Declared + Augmented + Inherited"]
    Q1 --> Q6["parse_body(body_id) -> GreenNode (按需解析单个方法体)"]
    Q6 --> Q7["lower_body_hir(body_id) -> BodyHir (稳定局部表达式 ID)"]
    Q7 --> Q8["infer_body(body_id) -> InferenceResult (类型 + 诊断 + 符号解析映射)"]
    Q5 --> Q8
    I2["Input: PhysicalArchive + CompilationView"] --> Q9["bytecode_class_def(archive_id, release, spec_channel, fqn) -> ClassDef"]
    I2 --> Q10["platform_class_def(jdk_id, release, spec_channel, fqn) -> ClassDef (jimage / ct.sym)"]
    Q9 --> Q3
    Q10 --> Q3
    Q9 --> Q5
    Q10 --> Q5
```

- **两道关键 Early Cutoff 防火墙与表现层位置解耦**：
  1. **声明形状与位置彻底分离**：编辑任意方法体或调整注释/缩进时，`file_decl_shape`（完全不含字节偏移）按标准 `derive(Eq)` 比较相等，Salsa 立即终止向上传播，全仓库其余文件的 `infer_body` **重算 0 次**；而跳转与诊断渲染始终按当前 Revision 查询 `file_source_map(file)` 获取精准最新位置，绝不读到过期偏移。
  2. **按需单文件优先 + 全局操作安全边界**：打开大仓库时，Salsa 优先按需计算当前打开文件及其直接引用依赖的 `DeclShape` 与字节码条目，迅速提供局部补全与诊断；全局反向索引在后台预热，**未预热完毕前严禁悄悄执行不完整的全局重命名（Rename）**。
- **抢占式取消（Cooperative Cancellation）**：
  - 每次用户敲击键盘写入新 Revision 时，Salsa 自动向正在执行旧 Snapshot 查询的工作线程发出取消信号；查询检查点抛出 `Cancelled`（非业务错误，仅在线程边界捕获丢弃），确保后台重计算绝不阻塞最新按键响应。

---

## 2. 源码与字节码统一符号抽象（`jux_hir`）

借鉴 IntelliJ PSI 的 `PsiClassImpl` + `ClsClassImpl` 统一抽象，但抛弃面向对象虚函数继承树，采用 **Rust 紧凑枚举 + 32-bit 驻留句柄（Interned IDs）**：

### 2.1 核心符号 ID 体系（安全 `u32` 索引句柄）

所有跨模块、跨循环引用的符号与类型均以安全、可 `Copy` 的 32-bit 索引新类型句柄表示（`#[repr(transparent)] struct FooId(NonZeroU32)`，配合标准 `Vec`/Arena 索引），这是 Rust 中表达循环类型图最符合惯例、最无借用摩擦且天然零 `unsafe` 的方案（不急于在 Profile 之前引入自定义虚拟内存指针压缩）：

| 句柄类型 | 指向实体 | 来源透明性 |
| :--- | :--- | :--- |
| `ClassId` | 类 / 接口 / 枚举 / Record / 注解 / `value class` / 数组 | 底层可来源于 `Source(FileId, StubClassIdx)` 或 `Bytecode(ArchiveId, EntryIdx)` |
| `MethodId` | 方法 / 构造器 / 合成方法（如 Lombok getter 或 Record accessor） | 统一支持 `Source`、`Bytecode`、`Synthetic(AugmentId)` |
| `FieldId` | 字段 / 枚举常量 / Record 组件 / 合成字段（如 `@Slf4j log`） | 统一支持 `Source`、`Bytecode`、`Synthetic(AugmentId)` |
| `TypeParamId` | 类或方法声明的泛型类型参数 | 统一存储声明上下界与方差 |
| `BodyId` | 单个方法体 / 构造器体 / 字段初始化表达式 / 静态块 | 最小增量类型推断粒度 |
| `ExprId` / `PatId` | 方法体 HIR 内部 Arena 索引 | 仅在 `BodyHir` 局部有效，无全局内存驻留 |

### 2.2 统一只读视图与源码定位回溯

类型系统（`jux_types`）只与 `ClassId` / `MethodId` / `FieldId` 以及它们的只读签名结构 `ClassSignature` / `MethodSignature` 交互，**完全不感知符号来自 `.java` 源码、`lib/modules` 字节码、第三方 `.jar` 还是 Lombok 虚拟合成**：

- 当 LSP 执行 `Go to Definition` 时：
  - `Source` 来源 → 通过当前 Revision 的 `file_source_map(file_id)` 将 `DeclIdx` 映射到最新精确 `FileId + Utf8Range`（绝不依赖缓存中的旧偏移）；
  - `Bytecode` 来源 → 优先匹配配套的 `-sources.jar` 或 JDK `src.zip`；若缺失源码包，则由 `jux_classfile` 毫秒级渲染可读的 **Stub Decompiled View**（带签名、泛型、注解与文档注释骨架）；
  - `Synthetic` 来源 → 精准跳转到触发该合成成员的源注解（例如跳转到 `@Data` 或对应字段声明，同时在 Hover 中展示合成签名）。

### 2.3 K2 风格语法与语义彻底解耦（`jux_sema`）

汲取 JetBrains 从 Kotlin K1 迁移到 K2 `Analysis API` 的血泪教训：

- **`jux_syntax` 的 CST 节点严禁持有任何语义引用或 `Db` 指针**。
- 上层消费者（`jux_lint` Tier 2、`jux_ide`、`jux_lsp`）只能通过 `jux_sema::AnalysisSession<'db>` 这一受控门面查询语义：
  - `session.type_of_expr(expr) -> Option<Type>`
  - `session.resolve_call(call_expr) -> Option<MethodId>`
  - `session.resolve_path(name_ref) -> Option<Symbol>`
  - `session.diagnostics(file_id) -> Vec<Diagnostic>`
  - `session.nullability_at(expr) -> Nullness`
- `AnalysisSession` 内部维护 `SourceMap`（`SyntaxNodePtr <-> ExprId` 双向轻量映射），完成从语法节点到 HIR/Type 结果的受控桥接，彻底杜绝旧编译快照泄漏。

---

## 3. JLS 29 + Project Valhalla 类型系统设计（`jux_types`）

Java 的类型系统在 JLS §4 / §5 / §15 / §18 上极其精密，而面向 **Java 29 LTS 与 Project Valhalla**，传统工具最大的痛点在于“旧类型模型未预留值类与空约束”。`jux_types` 从第一天起将它们建模为一等公民。

### 3.1 统一 `Type` 内部表示（Interned Arena）

所有类型均在 `TypeInterner` 中结构去重（Hash-Consed），比较两个类型是否完全相等仅需一次 `u32` 整数比较：

```rust
/// 概念模型（实际存储于紧凑 Interner 中，对外暴露 Copy 的 TypeId）
pub enum TypeKind {
    /// 原始类型: boolean, byte, short, char, int, long, float, double
    Primitive(PrimitiveType),
    /// 引用或值类实例化类型: List<String!>, LocalDate!, Map.Entry<K, V>
    Declared {
        class: ClassId,
        args: TypeArgsId,
        nullness: Nullness,      // 一等空性维度
        flavor: ClassFlavor,     // Identity | Value | AbstractValueCompatible
    },
    /// 数组类型: String![]?
    Array {
        element: TypeId,
        nullness: Nullness,
    },
    /// 泛型类型变量与捕获变量
    TypeVar(TypeParamId, Nullness),
    Captured(CaptureId),
    /// 通配符: ? extends T / ? super T / ?
    Wildcard(WildcardBound),
    /// 交集类型 (泛型多边界与 cast) 与并集类型 (multi-catch)
    Intersection(TypeListId),
    Union(TypeListId),
    /// 空字面量类型、void、以及容错错误恢复类型 (防止错误雪崩)
    Null,
    Void,
    Error,
}
```

### 3.2 四大核心现代 Java 语义支柱

#### 1. Identity vs Value Class（JEP 401）一等建模
- 每个 `ClassDef` 根据源码关键字（`value class` / `value record`）或字节码 `ACC_IDENTITY` 标志精确标记 `ClassFlavor`（`Identity` / `Value` / `AbstractDual` / `Interface`）。
- 语义检查原生支持：
  - 禁止 `value class` 继承非抽象 Identity 类或包含非 `final` 实例字段；
  - 精确识别 `synchronized (val)`、`WeakReference<Val>`、`System.identityHashCode` 等会导致运行期 `IdentityException` 的高危模式，并在编译期/编辑器内直接报红；
  - 正确处理 `==` 在值类上的按状态比较语义与装箱/扁平化提示。

#### 2. 统一空安全格模型（Valhalla Null-Restricted Types + JSpecify）
将语言级 Null-Restricted 语法（`T!` / `T?`）与生态标准 **JSpecify**（`@NullMarked`、`@Nullable`、`@NonNull`、`@NullUnmarked`）以及常见存量注解（JetBrains / Jakarta / Spring `@Nullable`）统一收口到同一套四态空性格（Lattice）：

| 空性状态 | 语义来源 | 解引用/赋值检查行为 |
| :--- | :--- | :--- |
| `NonNull` (`T!`) | Valhalla `!` 语法、`@NonNull`、或 `@NullMarked` 作用域下的无标注类型、原始类型、构造表达式 | 安全解引用；禁止接收 `Nullable` 或 `null` |
| `Nullable` (`T?`) | Valhalla `?` 语法、`@Nullable`、`null` 字面量 | 直接解引用或传入 `NonNull` 参数时触发诊断（结合数据流缩窄后放行） |
| `Unspecified` | 未标注 `@NullMarked` 的传统 Java 源码或旧版第三方 JAR（类似 Kotlin Platform Type） | 不产生噪音误报，在严格模式下可按规则降级提示 |
| `Parametric` | 泛型参数本身未定空性（如 `@NullMarked class Box<T extends @Nullable Object>` 中的 `T`） | 依据实例化实参的空性传播 |

配合**方法内控制流敏感缩窄（Flow-Sensitive Null Narrowing）**：在 `if (x != null)`、`Objects.requireNonNull(x)`、`x instanceof String s`、`switch` 模式匹配分支中自动将 `x` 缩窄为 `NonNull`。

#### 3. 严格字段初始化与灵活构造器序言（JEP 513 + Valhalla Strict Fields）
- 在 `BodyHir` 上构建轻量 CFG（控制流图），执行前向数据流分析（Definite Assignment / Definite Unassignment）：
  - 精准跟踪 `final` 字段与 Valhalla `ACC_STRICT` 字段在 `super(...)` / `this(...)` 调用之前的**序言阶段（Prologue）**赋值状态；
  - 校验禁止在 `super(...)` 之前泄露未初始化的 `this` 引用；
  - 同一份 CFG 直接复用于不可达代码检测、未初始化局部变量检测、资源泄漏分析（`AutoCloseable`）与空指针缩窄。

#### 4. JLS §18 完整约束求解器与方法重载决议
- 实现标准 JLS §18 泛型类型推断管线：
  - **Reduction（归约）**：将实参/形参兼容性、子类型、包含关系归约为基础约束集 `BoundSet`；
  - **Incorporation（合并）**：传递推导上下界并检测矛盾；
  - **Resolution（求解）**：计算最优实例化类型（含润滑 Lub、捕获转换与递归泛型边界保护）；
  - **Poly Expressions 延迟求解**：Lambda 表达式、方法引用（`Foo::bar`）、钻石操作符（`new HashMap<>()`）、三元条件表达式与 `switch` 表达式严格遵循 JLS §15.12.2 的三阶段重载决议（Strict Invocation → Loose Invocation → Variable Arity Invocation）+ 最具体方法选择（Most Specific Method）。
- **容错降级原则（反错误雪崩）**：一旦某个子表达式求值为 `TypeKind::Error`，它在所有赋值、方法调用与泛型约束中充当“静默通配吸收体”，绝不向下游连锁抛出几十条无意义的次生假报错。

---

## 4. 虚拟成员合成与框架语义内置（`jux_augment`）

借鉴 IntelliJ PSI 的 `PsiAugmentProvider` / `LightElement` 与 Astral `ty` 内置框架语义策略，在**不污染不可变 CST**的前提下，以纯函数式 Salsa 查询实现声明级虚拟成员注入：

```mermaid
flowchart LR
    Stub["Source StubTree (不可变)"] --> Base["显式声明成员"]
    Stub --> Providers["SyntheticMemberProviders (纯函数 Salsa 查询)"]
    Providers --> P1["LanguageBuiltinProvider (Record / Enum / Compact Class)"]
    Providers --> P2["LombokProvider (@Data/@Value/@Builder/@Slf4j/lombok.config)"]
    Providers --> P3["FrameworkProvider (Spring Data / JPA / JUnit 元数据)"]
    Base --> Merge["class_members(class_id) 合并视图 (显式声明优先覆盖合成)"]
    P1 --> Merge
    P2 --> Merge
    P3 --> Merge
```

### 4.1 覆盖清单与语义规则

1. **Java 语言内置合成**：
   - `record`：自动合成 `private final` 组件字段、规范构造器（与紧凑构造器合并）、组件访问器、`equals`/`hashCode`/`toString`。
   - `enum`：自动合成 `public static E[] values()`、`public static E valueOf(String)`。
   - JEP 512 紧凑源文件：自动合成隐式 `final` 未命名类外壳及 `java.io.IO` 等默认导入。
2. **Lombok 一等原生支持（仅当模块依赖或配置启用 Lombok 时激活）**：
   - 完整解析目录层级的 `lombok.config`（如 `lombok.accessors.fluent`、`lombok.accessors.chain`、`lombok.fieldNameConstants` 等）；
   - 原生合成：`@Getter` / `@Setter`、`@ToString`、`@EqualsAndHashCode`、`@NoArgsConstructor` / `@RequiredArgsConstructor` / `@AllArgsConstructor`、`@Data`、`@Value`、`@Builder` / `@SuperBuilder`（含嵌套 `FooBuilder` 虚拟类与流式 setter）、`@With`、`@Slf4j` / `@Log4j2` / `@Log`、`@UtilityClass`、`@SneakyThrows`（免受受检异常检查）、`val` / `var`。
   - 遵循 Lombok 覆盖语义：若源码中已手写同名同签名方法，显式声明自动压制对应合成成员。
3. **增量友好性**：所有合成成员都是纯值数据结构（携带源注解位置锚点），仅依赖当前类的 `StubTree` 与 `lombok.config`（极少数跨类特性如 `@SuperBuilder` / `@Delegate` 仅依赖父类 `StubTree`），完全享受 Salsa 记忆化与 Early Cutoff。

---

## 5. Conformance-First 规范一致性保障体系

汲取 `tsrs` 逐项对齐官方测试基线的成功经验，`jux` 设立独立的 `tests/conformance/` 自动化回归框架，并严格区分**稳定基线**与**实验追踪基线**：

1. **稳定黄金基线（CI 强门禁）**：定期同步 OpenJDK `langtools` 仓库（锁定 **JDK 17 / JDK 21 / JDK 25 LTS** 定稿分支与具体 build 标签）的 `test/langtools/tools/javac/` 测试集（解析、泛型推断、Lambda、重载决议、模式匹配、Sealed/Record、`--release` 跨版本校验）。
2. **实验追踪基线（隔离通道，不阻塞稳定发布）**：单独追踪 Project Valhalla EA 构建分支（值类、空约束与严格字段初始化），验证内部 IR 扩展能力，待 JEP 正式定稿后合并进稳定基线。
2. **自动化差异矩阵（Conformance Runner）**：
   - 自动解析 `jtreg` 注释头（`@compile` / `@compile/fail/ref=...` / `--enable-preview` / `--release`），在 `jux_types` 中运行相同测试文件并对比“应通过 / 应报错”以及关键错误位置与诊断类别。
   - 维护持续跟踪的通过率仪表盘（Pass / Expected-Fail / Regression），CI 强制**零 Regression**（任何已有通过用例退化即阻断合并）。
3. **真实世界开源语料回归（Corpus Check）**：
   - 在 CI 夜间构建中对 Spring Framework、Guava、Apache Kafka、Netty、Elasticsearch 等百万行真实 Java 仓库运行 `jux check`，验证无 Panic、零误报与内存/耗时红线。
