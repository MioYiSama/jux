# `jux-project.json` v1 规范

`jux-project.json` 是 jux 的 Build-to-IDE 编译视图协议，v1 在 jux 1.0 冻结。`jux check`、`jux explain`、`jux lsp` 与 `jux metadata` 共同消费该模型；第三方构建系统（如 Bazel / Buck2）也可以直接导出同一格式，让 jux 的检查与语言服务接入自定义构建。

## 版本与导出

- `schema_version = 1` 是冻结格式；jux 1.0 的 `jux metadata` 默认输出 v1。
- 读取端同时兼容 `schema_version = 0`（旧实验格式），按版本执行对应校验。
- `jux metadata --format-version 0` 输出 **v0 投影**，供尚未升级的消费者过渡：
  - 字段形状与旧 v0 一致：`test_compilation` 只保留 `generated_roots` 与 `ordered_classpath`（且仅对 `build_system = "jux"` 的原生项目输出；Maven/Gradle 等模型投影为省略 `test_compilation`）；`language_level` 去除 `compiler_options`；移除 `test_compilation.language_level` 以及测试视图的 `ordered_modulepath`、`ordered_upgrade_modulepath`、`ordered_processor_path`（模块主视图的四类 `ordered_*` 字段保留）。
  - 投影不修改内存模型；`--format-version` 不接受 `0`、`1` 之外的值。
  - 弃用窗口：1.x 中 v0 继续可读/可投影；计划在 2.0 移除 v0 支持。
- 输出前会执行严格模型校验；`--output <FILE>` 原子写入文件，否则写到 stdout。

## 顶层结构

```json
{
  "schema_version": 1,
  "workspace_root": "/abs/repo",
  "build_system": "jux",
  "completeness": { "status": "complete", "gaps": [] },
  "jdks": {
    "default": { "home": "/abs/jdk-25", "feature": 25 }
  },
  "modules": []
}
```

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `schema_version` | 整数 | 固定为 `1`（读取兼容 `0`）。其它值报 `unsupported schema_version <n> (expected 0 or 1)`。 |
| `workspace_root` | 路径字符串 | 工作区根目录（v1 导出为规范化绝对路径）。 |
| `build_system` | 字符串枚举 | `jux`、`maven`、`gradle`、`detached`。表示模型来源。 |
| `completeness` | 对象 | `{ "status": "complete" \| "partial", "gaps": [...] }`。 |
| `jdks` | 对象映射 | 命名 JDK 描述符：`{ "home": 路径 \| null, "feature": 整数 \| null }`。不包含 `jimage` / `ct_sym` / `src_zip` 等派生路径。 |
| `modules` | 数组 | 编译模块列表，见下文。 |

### `completeness`

- `status`：`complete` 或 `partial`。任何已知缺口都会使状态为 `partial`。
- `gaps`：缺口数组，每项：

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `kind` | 字符串 | `external_dependencies`（依赖路径需构建系统导出）、`unresolved_build_configuration`（构建表达式/父配置无法求值）、`dynamic_sources`（生成或动态配置的源码可能缺失）、`missing_jdk`（没有可用 JDK）。 |
| `module_id` | 字符串 \| null | 受影响的模块 ID（若可知）。 |
| `source` | 路径字符串 \| null | 构建文件或其他缺口来源。 |
| `detail` | 字符串 | 可操作的说明。 |

**诚实原则**：静态发现或外部导出只要存在已知遗漏就必须标记 `partial` 并列出原因，而不是输出看似权威的残缺模型。`CompletenessStatus::Partial` 会阻止 `jux lsp` 的全局重命名；`jux check` 会向 stderr 输出 `note: partial project model: ...`；`jux explain` 会显示 `Partial project model:` 列表。

导出器两次审计规则（v1 冻结的 Maven/Gradle 行为要求）：启动构建工具前先做静态发现与审计，拒绝无法读取或格式错误的构建描述（例如含无效 UTF-8 的次级构建文件）；成功导出后再根据权威模块与源码根重新审计，区分已解决与仍存在的缺口（包括生成源码）。两次检查不可互换。

## 模块 `modules[]`

```json
{
  "id": "app",
  "name": "app",
  "root": "/abs/repo/app",
  "jdk": "default",
  "language_level": {
    "release": 21,
    "source": null,
    "target": null,
    "compiler_options": ["--enable-preview"],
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
  "test_compilation": { "...": "..." }
}
```

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `id` | 字符串 | 稳定模块标识；**不得以保留后缀 `#test` 结尾**。 |
| `name` | 字符串 | 显示名称。 |
| `root` | 路径字符串 | 模块根目录（v1 导出为绝对路径）。 |
| `jdk` | 字符串 | 必须是 `jdks` 中的键。 |
| `language_level` | 对象 | 主编译语言级别，见下文。 |
| `source_roots` | 数组 | 源根列表：`{ "path": 路径, "kind": "main" \| "test" \| "generated" }`。 |
| `output_dirs` | 对象 | `{ "main": 路径, "test": 路径 }`。 |
| `ordered_classpath` | 数组 | 有序 classpath 条目 `SearchPathEntry`。 |
| `ordered_modulepath` | 数组 | 有序 modulepath 条目。 |
| `ordered_upgrade_modulepath` | 数组 | 有序 upgrade-module-path 条目。 |
| `ordered_processor_path` | 数组 | 有序注解处理器路径条目。 |
| `test_compilation` | 对象 \| 省略 | 测试编译视图；`null`/省略表示不存在或由旧模型提供。 |

v1 不包含 `augmentations`（Lombok/空安全默认等由路径派生）与 `platform_api` / `spec_channel`（语义层内部派生值）；不要向 v1 JSON 添加这些字段。v1 校验对 `ModuleOutput` 的检查覆盖主视图与测试视图的全部有序路径及 `boot_classpath`。

### `language_level`

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `release` | 整数 \| null | `--release` 目标（Java feature 号，≥7；稳定支持 8–25，更高版本走实验通道）。 |
| `source` | 整数 \| null | `-source` 级别。 |
| `target` | 整数 \| null | `-target` 级别。 |
| `compiler_options` | 字符串数组 | 非结构化 `javac` 选项，**保持原始顺序**（如 `--patch-module`、`--add-reads`、`--add-exports`、`--enable-preview`、`-encoding`）。结构化的路径参数（classpath/modulepath/processor path/upgrade module path）与 `--add-modules` 不重复写入此列表。原生项目由 `toolchain.preview`（`--enable-preview`）与 `compile.args` 按序组成。 |
| `extra_add_modules` | 字符串数组 | 额外解析的平台系统模块（如 `java.sql`）。 |
| `boot_classpath` | 数组 | 显式 boot classpath 的 `SearchPathEntry` 有序列表。 |

`language_level` 的版本号低于最低支持版本（Java 7）或 `jdks[*].feature` 低于该版本会导致校验失败。

### `source_roots` 与路径规范化

- v1 导出端**一律输出规范化绝对路径**（对已存在前缀做规范化，保留尚未存在的尾部组件）。读取端兼容相对路径，并按 `workspace_root` 解析后参与校验与比较。
- 同一路径不能同时具有主源码与测试源码角色，否则报 `ambiguous overlapping main and test source root`。
- 生成源码根（包括测试生成根）必须出现在 `source_roots` 中且 `kind = "generated"`；测试编译的 `generated_roots` 与主模块 `source_roots` 按**规范化路径**比较。配置的生成目录即使尚不存在也可记录为生成根。
- 主视图永远不能看到测试源码根或测试依赖；测试视图通过 `test_compilation` 表达。

### `SearchPathEntry`

路径条目使用 `kind` 标签联合：

```json
{
  "kind": "external_jar",
  "jar": "/abs/cache/cas/sha256/ab/....jar",
  "logical_filename": "slf4j-api-2.0.16.jar",
  "sha256": "64 lowercase hex",
  "sources_jar": "/abs/cache/cas/sha256/cd/....jar",
  "scope": "compile",
  "coordinates": "org.slf4j:slf4j-api:2.0.16"
}
```

```json
{
  "kind": "module_output",
  "module_id": "com.example:common",
  "classes_dir": "/abs/repo/modules/common/target/classes",
  "scope": "compile"
}
```

| 变体 | 字段 | 说明 |
| :--- | :--- | :--- |
| `external_jar` | `jar`（必填） | 物理归档路径。 |
| | `logical_filename`（必填） | 原始文件名（即使物理文件位于 CAS 也保持逻辑名，确保自动模块名/工具可见名称不变）。 |
| | `sha256`（可选） | 64 位小写十六进制 SHA-256（`Sha256Digest` 序列化不带前缀）。 |
| | `sources_jar`（可选） | 源码归档路径。 |
| | `scope`（必填） | 依赖作用域。 |
| | `coordinates`（可选） | 构建系统坐标字符串。 |
| `module_output` | `module_id`（必填） | 引用的 Workspace 模块 ID；**可为带 `#test` 后缀的测试输出**（见校验规则）。保留值 `standalone` 表示没有 Workspace 模块归属的类目录（不是真实模块 ID，导出器需同时记录完整性缺口）。 |
| | `classes_dir`（必填） | 类文件目录。 |
| | `scope`（必填） | 依赖作用域。 |

`scope` 取值：`compile`（默认）、`test`、`runtime`、`provided`、`system`。

四类搜索路径角色严格分立：`ordered_upgrade_modulepath`、`boot_classpath`、`ordered_modulepath`、`ordered_classpath` 分别对应升级模块路径、平台/显式 boot classpath、模块路径与类路径。每种角色内部是有序数组，`external_jar` 与 `module_output` 可以任意交错；顺序就是编译器顺序，任何导出器都不得排序或合并。

#### `ModuleOutput` 校验

- 所有 `ModuleOutput.module_id` 必须引用 `modules` 中存在的模块（带 `#test` 后缀时引用对应基础模块的测试输出），唯一例外是保留值 `standalone`：它表示没有 Workspace 模块归属的类目录（例如手动添加的类路径目录或散落的 `directory.jar`），不是真实模块 ID。导出器使用 `standalone` 时必须同时在 `completeness.gaps` 中记录缺口；独立的 `--classpath` 查询也使用它。`standalone` 必须精确匹配，`standalone#test` 仍按未知模块拒绝。
- 若 `module_id` 以 `#test` 结尾，`classes_dir` 必须等于目标模块的 `output_dirs.test`；否则必须等于目标模块的 `output_dirs.main`。v1 在校验时比较规范化路径。`standalone` 不参与模块查找与 `output_dirs` 目录校验。
- 校验覆盖主模块与测试视图的 `ordered_classpath`、`ordered_modulepath`、`ordered_upgrade_modulepath`、`ordered_processor_path` 以及 `boot_classpath`；除保留值 `standalone` 外，任意未知模块或目录不匹配都会导致整个模型校验失败。
- 测试 `ordered_classpath` 不应把本模块自己的 `output_dirs.test` 当作依赖；引用本模块主输出时使用不带后缀的基础模块 ID（`module_id = 本模块 id`，`classes_dir = output_dirs.main`）。
- Workspace 模块 ID 不得以 `#test` 结尾；测试视图模块 ID 固定为 `{module.id}#test`。

### 测试编译视图 `test_compilation`

```json
{
  "generated_roots": ["/abs/repo/app/target/generated-test-sources/test-annotations"],
  "language_level": {
    "release": 21,
    "source": null,
    "target": null,
    "compiler_options": [
      "--add-modules", "java.sql",
      "--patch-module", "demo.main=/abs/repo/app/target/classes:/abs/repo/app/src/test/java",
      "--add-reads", "demo.main=ALL-UNNAMED",
      "-encoding", "UTF-8"
    ],
    "extra_add_modules": ["java.sql"],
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
      "module_id": "app",
      "classes_dir": "/abs/repo/app/target/classes",
      "scope": "compile"
    }
  ],
  "ordered_upgrade_modulepath": [],
  "ordered_processor_path": []
}
```

字段：

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `generated_roots` | 数组 | 测试编译的生成源码根；每一项必须出现在模块 `source_roots` 且 `kind = "generated"`（按规范化路径比较）。 |
| `language_level` | 对象 \| 省略 | 测试专用语言级别。`null`/省略表示继承模块 `language_level`；`Some` 时给出测试的有效设置（`release` / `source` / `target` 独立于主模块，`compiler_options` 可包含 `--patch-module`、`--add-reads`、`--add-exports`、`--enable-preview`、`-encoding` 等，`extra_add_modules` 与 `boot_classpath` 为测试值）。 |
| `ordered_classpath` | 数组 \| `null` | 测试类路径；`None`/`null` 表示测试依赖图不可用。 |
| `ordered_modulepath` | 数组 \| `null` | 测试模块路径；`Some([])` 是权威的空路径。 |
| `ordered_upgrade_modulepath` | 数组 \| `null` | 测试升级模块路径；`Some([])` 是权威的空路径。 |
| `ordered_processor_path` | 数组 \| `null` | 测试注解处理器路径；`None`/`null` 表示继承主模块的 `ordered_processor_path`。 |

#### `None` 与 `Some([])` 语义（v1 冻结）

`null`（旧模型或缺少图信息）与空数组（权威的空路径）语义不同，导出器必须明确区分：

| 字段 | `null` / 缺失 | `[]`（权威空） | 非空数组 |
| :--- | :--- | :--- | :--- |
| `ordered_classpath` | 测试类路径不可用：测试视图 `classpath = []`、`complete = false`、`source_visibility = transitive`，`jux check` / LSP 提示运行同步；非原生模型不应静默当作完整。 | 权威的空类路径（是否 `complete` 取决于模型完整性）。 | 权威的有序测试类路径；必须过滤自身 `output_dirs.test`，本模块主输出映射为基础模块 ID 的 `module_output`。 |
| `ordered_modulepath` | 旧行为：视为空模块路径（测试视图清空 modulepath）。 | 权威空模块路径。 | 权威有序测试模块路径（如模块化 Maven/Gradle 测试的 `target/classes` 与依赖模块）。 |
| `ordered_upgrade_modulepath` | 旧行为：视为空。 | 权威空升级模块路径。 | 权威有序升级模块路径。 |
| `ordered_processor_path` | 继承主模块 `ordered_processor_path`。 | 权威空处理器路径（测试编译禁用处理器）。 | 权威有序测试处理器路径。 |
| `language_level` | 继承模块语言级别。 | 不适用（字段为对象或 `null`）。 | 覆盖测试视图的有效语言级别。 |

语义约定：

- `test_compilation` 存在或模块包含 `kind = "test"` 的源码根时，测试视图一定生成，ID 固定为 `{module.id}#test`；主视图不得包含测试根。
- 生产 `main` 视图只有在 `test_compilation.ordered_classpath` 非 `null` 时才使用 `source_visibility = direct`；未同步的外部静态模型保持 `transitive` 且不完整。测试视图在 `ordered_classpath` 为 `null` 时固定 `source_visibility = transitive`、`complete = false`。
- Maven 导出器使用 `test-compile`（一次执行同时获取 `compile` 与 `testCompile` 两个 goal 的 `Classpath` / `Modulepath` / `Source roots` / `Command line options`），映射测试作用域依赖与模块化 `--patch-module` / `--add-reads` / `--add-modules`；主编译成功而测试编译失败时保留主视图并标记部分模型；没有测试源码时生成权威空测试视图。Gradle 导出器读取 `compileTestJava` 与 `test` source set 并映射项目依赖，而不执行任何编译任务。

## 路径规范化与平台

- 导出端输出规范化绝对路径：已存在前缀解析真实路径，不存在的尾部保留；Windows 使用平台原生路径分隔符。读取端对相对路径按 `workspace_root` 连接后再规范化与校验。
- `jdks[*].home`、`workspace_root`、`root`、`source_roots[*].path`、`output_dirs`、`jar`、`sources_jar`、`classes_dir`、`classes_dir` 与 `test_compilation.generated_roots` 都使用这一规则。
- JDK 描述符只需要 `home` 与 `feature`；`feature` 必须 ≥ 7（`ReleaseTarget::MIN_SUPPORTED`，稳定通道为 8–25）。`jimage` / `ct.sym` / `src.zip` 等路径由使用方从 `home` 推导。
- `source`/`target`/`release` 使用 Java feature 号（如 `21`），不是 `"1.8"` 字符串。

## 第三方导出器指南（Bazel / Buck2 等）

自定义构建系统可以通过编写几十行规则生成 `jux-project.json` 接入 jux。请遵循：

1. **放置位置或显式传入**：把 `jux-project.json` 放在工作区根目录可被自动发现（发现顺序优先于 `jux.toml` / `pom.xml` / Gradle 构建文件）；也可以始终用 `--project <PATH>` 传给 `check` / `explain` / `lsp` / `metadata`，避免误读。
2. **填写完整顶层结构**：`schema_version: 1`、规范化绝对 `workspace_root`、`build_system`、`completeness`、`jdks`、非空 `modules`。`build_system` 只有 `jux`、`maven`、`gradle`、`detached` 四个合法值；无对应原生构建时使用 `detached`，不要发明新枚举值。`modules[*].jdk` 必须引用 `jdks` 中的键，`jdks` 条目至少提供 `home` 或 `feature`。
3. **完整描述每个模块**：`id`、`name`、`root`、`jdk`、`language_level`、`source_roots`、`output_dirs`、四类 `ordered_*` 路径。`id` 唯一且不得以 `#test` 结尾。
4. **所有路径输出规范化绝对路径**：包括源码根、输出目录、生成根、JAR、类目录与源码归档；不要让读取端猜测相对路径。
5. **测试视图**：存在测试源码时提供 `test_compilation`：
   - 把测试源码根以 `kind = "test"` 放进 `source_roots`，测试生成目录以 `kind = "generated"` 放进 `source_roots` 并列入 `generated_roots`；
   - 明确区分 `null` 与 `[]`：无法确定路径时用 `null`（同时设置 `completeness.status = "partial"` 与缺口），确定为空时用 `[]`；
   - 测试视图的 `language_level` 按需覆盖 `release/source/target`、`compiler_options`、`extra_add_modules` 与 `boot_classpath`；
   - `ordered_classpath` 不包含自身测试输出；引用本模块主输出与其它模块主输出使用基础模块 ID；引用测试输出使用 `{id}#test` 并令 `classes_dir = output_dirs.test`。
6. **保持顺序**：`ordered_classpath`、`ordered_modulepath`、`ordered_upgrade_modulepath`、`ordered_processor_path` 以及 `boot_classpath` 必须按实际编译器顺序输出；角色之间不可混用。同一角色内 `external_jar` 与 `module_output` 可以交错。
7. **`SearchPathEntry` 细节**：
   - `external_jar` 必填 `jar`、`logical_filename`、`scope`；`sha256` 使用 64 位小写十六进制（不带 `sha256:` 前缀）；可选 `sources_jar`、`coordinates`；
   - `module_output` 必填 `module_id`、`classes_dir`、`scope`；除保留值 `standalone` 外，`classes_dir` 必须与目标模块对应的 `output_dirs.main`/`output_dirs.test` 一致（规范化后比较）。
8. **完整性诚实**：只要存在动态源码、未建模依赖、缺失生成根或无法求值的配置，必须设 `completeness.status = "partial"` 并在 `gaps` 中给出 `kind`、`module_id`、`source`、`detail`。不要输出没有缺口的 `complete` 来掩盖未知。
9. **校验方式**：jux 在读取模型时（`lsp --project`、`check --project`、`explain --project`、`metadata --project`）调用 `ProjectModel::validate()`；也可以通过 `jux metadata --project jux-project.json --format-version 1` 验证并重新输出。校验会检查 `schema_version`、模块 `#test` 后缀保留、JDK 引用与 feature 下限、语言级别下限、生成根一致性、`ModuleOutput` 的模块引用与目录匹配（保留值 `standalone` 除外）。

## v0 投影与迁移

- `jux metadata --format-version 0` 输出纯兼容形状：只对原生 `jux` 项目保留 `test_compilation` 的 `generated_roots` 与 `ordered_classpath`；对 Maven/Gradle 等非原生模型投影时省略 `test_compilation`（因为 v0 消费者按 `build_system == "jux"` 决定是否使用测试视图）。`language_level.compiler_options` 不出现在 v0 中。
- 读取端接受 `schema_version = 0` 或 `1`；v0 校验仅覆盖旧字段（例如只校验测试 `ordered_classpath` 中的 `ModuleOutput`）。v1 校验扩展至所有有序路径与 `boot_classpath`。
- 新代码应直接消费 v1；规划中的弃用路径为：1.x 继续接受 v0，2.0 移除 v0。
