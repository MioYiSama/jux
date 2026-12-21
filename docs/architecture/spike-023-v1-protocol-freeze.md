# Spike 023：v1 协议契约冻结（`jux.toml` / `jux.lock` / `jux-project.json`）与外部构建测试视图对齐

- **状态**：v1.0.0 已冻结并实现（历史设计记录，验证提交 aae6782）
- **日期**：2026-12-20
- **基线**：计划写于 `0282442`；本次在 `5ff3e42` 隔离工作树执行，`git diff --stat 0282442..HEAD -- crates/jux_project/src/model.rs crates/jux_project/src/workspace_layout.rs crates/jux_project/src/maven_export.rs crates/jux_project/src/gradle_export.rs crates/jux_manifest/src/` 为空（计划引用的行号与 live 代码一致）。Live 已包含 Plan 009（`jux-manifest-canonical-v2`，见 `crates/jux_manifest/src/workspace.rs:163-185`）和 Plan 010（严格未知键校验与 `toolchain.jux` 版本门禁，见 `crates/jux_manifest/src/manifest.rs:311-327,366-487,543-585`）。
- **范围**：`docs/architecture/spike-023-v1-protocol-freeze.md`。不修改 `schema_version = 0`、锁文件生产逻辑或 `plans/`。

**当前状态（2026-12-21）**：`0282442`/`5ff3e42` 及下文是冻结前的历史分析基线。当前树已是 `1.0.0`（`Cargo.toml:34`），包含 `SCHEMA_VERSION_V1`（`crates/jux_project/src/model.rs:14`），`jux metadata` 默认输出 v1（`crates/jux_cli/src/metadata_cmd.rs:26`），导出器与工作区布局已输出测试编译视图（`crates/jux_project/src/maven_export.rs`、`crates/jux_project/src/gradle_export.rs:332`、`crates/jux_project/src/workspace_layout.rs:162-171`；门禁见 `crates/jux_project/tests/exporter_gates.rs`、`crates/jux_project/tests/project_v1_gates.rs`、`crates/jux_cli/tests/cli_project.rs:164`）。正文保留为历史分析与设计契约；§6 开放问题仅作后续评审建议，不阻塞 v1。

---

## 1. 执行摘要与 Go/No-Go 标准

### 1.1 冻结前基线（历史，非当前状态）

`v1.0.0` 要求冻结三份公开协议（`docs/ROADMAP.md:302`），冻结前基线（`5ff3e42`）为：

1. **`jux-project.json` 仍是实验性 v0**：`SCHEMA_VERSION_V0 = 0`（`crates/jux_project/src/model.rs:11`），`jux metadata` 只接受 `--format-version 0`（`crates/jux_cli/src/metadata_cmd.rs:26-45`），README 明确说明它不是稳定接口（`README.md:30`）；文档 01 §4.2 的“目标格式 1”与 live 结构存在多处字段漂移。
2. **外部构建测试编译视图缺失**：`workspace_layout::module_layout` 用 `let native = model.build_system == BuildSystemKind::Jux;` 把测试视图隔离限定在原生项目（`crates/jux_project/src/workspace_layout.rs:130-136`）。Maven 导出只运行 `compile`（`crates/jux_project/src/maven_export.rs:26-33`），Gradle 初始化脚本只读取 `compileJava`（`crates/jux_project/src/gradle_init.gradle:16-81`）；两者的 `TestCompilation` 均为 `None`。结果是 Maven/Gradle 的 `src/test/java` 不会被拆成独立的 `#test` 编译视图，既可能缺少测试作用域依赖，也没有模块路径/测试编译参数隔离。
3. **`jux.lock` 的 `manifest_hash` 已是 `jux-manifest-canonical-v2`**，但平台矩阵、来源重放、严格前向兼容和文档示例仍需在 v1 冻结时一次写清（`crates/jux_manifest/src/lockfile.rs:10-28,129-157`；`docs/architecture/01-cli-and-manifest.md:233-274`）。
4. **`jux.toml` 已有严格 allowlist 与 `toolchain.jux` 检查**，但文档 01 §2 与 live 在 `workspace.lint`、`lint.select` 的 `performance` 类别、`compile.args` 白名单承诺、`toolchain.jux` 代理语义等方面尚未对齐（`crates/jux_manifest/src/manifest.rs:366-487`；`docs/architecture/01-cli-and-manifest.md:122-215`）。

### 1.2 v1 冻结的 Go / No-Go 标准

**GO（允许将 `jux-project.json` 的 `schema_version` 从 `0` 提升到 `1`，并宣布三份协议 v1 冻结）必须同时满足：**

| # | 门槛 | 证据位置 / 验证方式 |
|---|---|---|
| G1 | `TestCompilation`（`jux-project.json` 的 `test_compilation`）包含模块路径、升级模块路径、处理器路径、测试语言级别/编译选项与生成根，并明确 `None` vs `Some([])` 语义 | 本文件 §3.1；待实现后 `cargo test --locked -p jux_project -p jux_manifest` |
| G2 | Maven `jux sync` 一次调用同时导出主/测试两套有序路径与测试语言级别，并正确映射测试作用域依赖；Gradle 导出 `compileTestJava` 模型且不执行任何编译任务 | 本文件 §2.2 探针证据；`crates/jux_project/tests/exporter_gates.rs`（真实 Maven/Gradle 门禁） |
| G3 | `workspace_layout::module_layout` 对所有具备测试编译信息的构建系统（Jux/Maven/Gradle/第三方）隔离测试视图，同时保证生产 `main` 视图永远看不到 `Test` 根；测试类路径可用并保留 `main` 不可见的测试依赖 | `crates/jux_project/src/workspace_layout.rs:124-204` + 新增非原生测试视图门禁 |
| G4 | `jux.lock` v1：`manifest_hash` 规范固定为 `jux-manifest-canonical-v2`，明确六平台矩阵与回退规则、来源/凭证重放规则、未知键/未来版本拒绝策略 | 本文件 §3.2；`crates/jux_manifest/src/lockfile.rs:10-157`、`crates/jux_resolver/src/solver.rs:1008-1015,1214-1271,1308-1343` |
| G5 | `jux.toml` v1：`docs/architecture/01-cli-and-manifest.md` 与 `manifest.rs` 的 allowlist 全部对齐；`workspace.lint` 等已实现键的处理有明确结论；`toolchain.jux` 的语法与执行语义冻结 | 本文件 §3.3；`crates/jux_manifest/tests/manifest.rs:423-625` |
| G6 | `jux metadata` 双版本过渡：`--format-version 1` 可用，`--format-version 0` 的弃用/移除窗口明确，v0 输出能被 v0 消费者逐字段解析 | 本文件 §4；`crates/jux_cli/tests/cli_project.rs:154-199` |
| G7 | 维护者对本文件 §6 的开放决策全部给出结论（或接受推荐默认值） | §6 |

**NO-GO（任一出现即不得提升 `schema_version`）：**

- 测试视图仍依赖 `BuildSystemKind::Jux` 判断（`workspace_layout.rs:130`），或非 Jux 模块在缺少 `test_compilation` 时静默把测试源码留在生产源根中。
- Maven/Gradle 导出器在测试编译参数（`--release`、`--add-modules`、`--patch-module`、`--add-reads`、`-processorpath`）或测试作用域依赖上仍丢信息，却把 `completeness.status` 标为 `complete`。
- v1 JSON 的字段名/路径语义未与 `docs/architecture/01-cli-and-manifest.md` §4.2 对齐，或第三方导出器（Bazel/Buck2）没有清晰的必填字段与规范化规则。
- `jux.lock` 的 `manifest-hash` 算法或平台回退在 v1 冻结后仍需变更；或未知键/未来版本行为未定义。

---

## 2. 现状端到端审计

### 2.1 `jux-project.json`（v0）live 结构

Live Rust 结构（`crates/jux_project/src/model.rs`）：

| 结构 | 位置 | 关键字段 |
|---|---|---|
| `ProjectModel` | `model.rs:33-48` | `schema_version`（`SCHEMA_VERSION_V0 = 0`，`model.rs:11`）、`workspace_root`、`build_system`、`completeness`、`jdks: IndexMap<String, JdkDescriptor>`、`modules` |
| `JdkDescriptor` | `model.rs:186-193` | `home: Option<PathBuf>`、`feature: Option<ReleaseTarget>` |
| `ModuleModel` | `model.rs:228-256` | `id`、`name`、`root`、`jdk`、`language_level`、`source_roots`、`output_dirs`、`ordered_classpath`、`ordered_modulepath`、`ordered_upgrade_modulepath`、`ordered_processor_path`、`test_compilation: Option<TestCompilation>` |
| `TestCompilation` | `model.rs:258-265` | **仅有** `generated_roots: Vec<PathBuf>`、`ordered_classpath: Option<Vec<SearchPathEntry>>` |
| `LanguageLevel` | `model.rs:267-281` | `release`、`source`、`target`（均为 `Option<ReleaseTarget>`）、`extra_add_modules`、`boot_classpath: Vec<SearchPathEntry>`；**无 `compiler_options`** |
| `SourceRoot` / `SourceRootKind` | `model.rs:283-302` | `Main` / `Test` / `Generated` |
| `ModuleOutputs` | `model.rs:304-311` | `main`、`test` |
| `SearchPathEntry` | `model.rs:313-345` | `external_jar { jar, logical_filename, sha256?, sources_jar?, scope, coordinates? }`；`module_output { module_id, classes_dir, scope }`；内部 tag 为 `kind` + `snake_case` |
| `DependencyScope` | `model.rs:347-362` | `compile` / `test` / `runtime` / `provided` / `system` |
| `ModelCompleteness` / `ModelGap` / `ModelGapKind` | `model.rs:364-419` | `complete` / `partial`；gap 种类 `external_dependencies`、`unresolved_build_configuration`、`dynamic_sources`、`missing_jdk` |

Live 校验（`ProjectModel::validate`，`model.rs:80-168`）：

- 只接受 `schema_version == 0`（`model.rs:84-90`）；
- JDK `feature` 必须不低于 `ReleaseTarget::MIN_SUPPORTED`（`model.rs:91-100`）；
- `test_compilation.generated_roots` 的每一项必须**原始路径值**出现在 `module.source_roots` 且 `kind == Generated`（`model.rs:102-113`）；
- 只校验 `test_compilation.ordered_classpath` 里的 `ModuleOutput` 引用及其 `classes_dir`（`model.rs:114-144`），不校验 `ordered_modulepath`、`ordered_upgrade_modulepath`、`ordered_processor_path`，也不校验主模块路径里的 `ModuleOutput`；
- 模块的 `language_level` 版本不得低于最低支持版本（`model.rs:152-165`）。

Live 消费入口：

- `jux metadata` 只接受格式版本 0，并直接 `serde_json::to_writer_pretty(&mut &model)` 输出（`crates/jux_cli/src/metadata_cmd.rs:39-59`）；
- `ProjectModel::from_json_str` 读取版本后要求 `schema_version == 0`（`model.rs:55-70`），CLI 测试也断言 `--format-version 1` 与 `schema_version: 1` 被拒绝（`crates/jux_cli/tests/cli_project.rs:189-199`）；
- `jux lsp` 通过 `workspace_layout::compilation_view` + `module_layout` 遍历模块并循环 `for is_test in [false, true]`（`crates/jux_cli/src/lsp_cmd.rs:46-109`），并用 `test_compilation.ordered_classpath` 是否为空判断是否报告 `test graph unavailable` gap（`crates/jux_cli/src/lsp_cmd.rs:121-134`）；
- `jux check` 通过 `module_layout` 取 `layout.test`，若原生项目且存在脚本图，则向 `test.classpath` 追加 `graph.compile` 中外部 JAR（`crates/jux_cli/src/check_cmd.rs:442-474`）。

**与 `docs/architecture/01-cli-and-manifest.md` §4.2 的漂移（必须在 v1 冻结前裁决）：**

| 文档 01 位置 | 文档写法 | Live 实际 | 结论/去向 |
|---|---|---|---|
| `docs/architecture/01-cli-and-manifest.md:304` | 声明“格式 1 为目标态，当前仅支持 0” | 一致（v0） | v1 实施时更新 |
| 文档 `jdks`（`01:316-324`） | 每项含 `home, major, jimage, ct_sym, src_zip` | `JdkDescriptor { home, feature }`（`model.rs:188-193`） | 见决策 D3：v1 只冻结 `home` + `feature`，删除 `jimage/ct_sym/src_zip/major`（可由 `home` 推导） |
| 文档顶层字段（`01:309-316`） | 无 `build_system` | `ProjectModel.build_system` 是必填字段（`model.rs:41`），枚举 `jux/maven/gradle/detached`（`model.rs:171-184`） | v1 文档补齐 `build_system` |
| 文档模块字段（`01:325-356`） | 仅 `id/root/jdk/language_level/source_roots/ordered_classpath/ordered_modulepath/augmentations` | 还有 `name`、`output_dirs`、`ordered_upgrade_modulepath`、`ordered_processor_path`、`test_compilation` | v1 文档补齐；`augmentations` 见下 |
| 文档 `language_level`（`01:330-335`） | `source, target, platform_api, spec_channel` | `release, source, target, extra_add_modules, boot_classpath`（`model.rs:270-281`） | 见 D3：以 live 字段为准并新增 `compiler_options`；`platform_api/spec_channel` 当前是 `CompilationView` 内部派生值（`workspace_layout.rs:47-73`），不进 `jux-project.json` |
| 文档 `source_roots`（`01:337-339`） | 相对路径（`src/main/java`） | live 同时允许绝对/相对（`workspace_layout.rs:146` 用 `workspace_root.join(root.path)`，绝对路径 join 后不变）；原生导出写入绝对路径（`native.rs:46-61`） | 见 D2：v1 规范化为规范化绝对路径；读取端兼容相对路径并按 `workspace_root` 解析 |
| 文档 `ordered_classpath`（`01:341-356`） | 每项示例省略 `sha256`、`kind` 值写 `external_jar` | live `kind` 值为 `external_jar`/`module_output`；`sha256` 为可选字段（`model.rs:317-345`） | v1 文档注明可选字段 |
| 文档模块尾部 `augmentations`（`01:358-361`） | `lombok` / `nullness_default` | 不在 `ProjectModel` 中；`lombok` 是由路径推导的 `CompilationView.lombok`（`workspace_layout.rs:81,110-118`） | 见 D3：不纳入 v1 wire schema；从文档移除或标注为派生 |
| 文档无 `test_compilation` 说明 | 未出现 | live 有 `TestCompilation { generated_roots, ordered_classpath }`（`model.rs:258-265`） | v1 文档需新增 §4.2 测试编译视图 schema |
| 文档无 `#test` 模块 id 说明 | 未出现 | 测试视图 id 固定为 `format!("{}#test", module.id)`（`workspace_layout.rs:166-171`），并校验冲突 | v1 文档需说明保留后缀 `#test` |
| 文档无 `output_dirs` 说明 | 未出现 | `ModuleOutputs { main, test }`（`model.rs:306-311`） | v1 文档需补 |

### 2.2 Maven / Gradle 导出器与 `workspace_layout` 对称性

#### 2.2.1 `workspace_layout::module_layout` 的现有不对称

`crates/jux_project/src/workspace_layout.rs:124-204`：

- 第 130-136 行：`let native = model.build_system == BuildSystemKind::Jux; let has_test = native && (...)`。非原生模块即使 `source_roots` 中存在 `kind == Test` 且 `test_compilation.is_some()`，`has_test` 也为 `false`；测试源根会被当作普通源根留在主视图中（没有 `#test` 视图，没有测试类路径隔离）。
- 第 137-140 行：`generated_test` 在 `test_compilation` 缺失时回退到硬编码的 `target/jux/generated-sources/apt/test`（只适用于原生布局，对 Maven/Gradle 无意义）。
- 第 141-157 行：根据 `has_test`、`Test` 根和 `generated_test` 给根打标签；如果同一路径同时出现主/测试两种角色会报 `ambiguous overlapping main and test source root`。
- 第 158-164 行：只有 `native && test_compilation.ordered_classpath.is_some()` 时把 `main.source_visibility` 设为 `Direct`；因此 Maven/Gradle 当前保持 `Transitive`。
- 第 165-199 行：若 `has_test`，克隆 `main` 生成 `module_id = "{id}#test"`，**清空** `modulepath` 与 `upgrade_modulepath`（174-175），仅用 `test_compilation.ordered_classpath` 填充 `test.classpath`（176-183）；`ordered_processor_path` 保持继承自 `main`（因为克隆后未覆盖）；若图存在则 `source_visibility = Direct`，否则 `dependencies = [module.id]`、`Transitive`、`complete = false`（184-197）。
- 第 198 行：`test.lombok = has_lombok(&test.classpath, &test.processor_path)`。

`compilation_view`（`workspace_layout.rs:39-108`）把 `module.language_level.extra_add_modules` 放入 `CompilationView`（89 行），把 `ordered_classpath/modulepath/upgrade_modulepath/processor_path` 转成路径（74-93 行），但**从未填充 `CompilationView.compiler_options`**（`CompilationView` 定义于 `crates/jux_base/src/view.rs:20-57`，其中第 28 行有 `compiler_options`）。下游语义层已经在读取该字段：`jux_hir` 解析 `--patch-module` / `--add-exports`（`crates/jux_hir/src/bytecode.rs:381-421`），`jux_sema` 读取 `--enable-preview`（`crates/jux_sema/src/checks.rs:212-220`）；但 `--add-reads` 目前没有被 HIR/Sema 处理（全仓仅测试/文档出现，且没有其他消费点）。

**关键结论**：单纯把 `native` 守卫改成 `module.test_compilation.is_some()` 不足以修复 Maven/Gradle：

1. 当前 Maven/Gradle 的 `test_compilation` 是 `None`；直接放开会让它们失去全部测试类路径（`test.complete = false`、`classpath` 为空），且 `main` 不会获得与测试对应的隔离视图；
2. `module_layout` 第 174-175 行会清空测试模块路径，且没有读取测试语言级 `compiler_options`，无法表达 Maven 模块化测试的 `--patch-module` / `--add-reads`；
3. 第 137-140 行的原生 APT 回退路径不应被外部构建复用；外部构建必须显式提供 `generated_roots`；
4. 第 162 行的 `main.source_visibility = Direct` 仍应只在有权威路径图时启用，否则外部构建的静态/未同步视图不能假装完整。

#### 2.2.2 Maven 导出器现状与实测

Live 实现（`crates/jux_project/src/maven_export.rs`）：

- `export`（`maven_export.rs:20-110`）先调用 `load_effective` 获取有效 POM（23 行），再执行：
  `mvn -B -X -fn -Dmaven.compiler.useIncrementalCompilation=false compile`（26-33 行），仅使用 stdout 日志（35-36 行）。
- `configure_maven_module`（`maven_export.rs:180-220`）读取 effective POM 的 `sourceDirectory` / `testSourceDirectory` / `outputDirectory` / `testOutputDirectory` / `build/plugins` 中 `maven-compiler-plugin` 配置（183-215 行）。
- `compiler_views`（`maven_export.rs:255-302`）仅匹配包含 `--- compiler:` **且** `:compile` 的日志行（260-262 行）来取模块 id；因此 `:testCompile`（大小写敏感，不含小写 `:compile`）永远不会成为独立视图；每个 `Classpath:` 段落生成一个 `View`，并解析 `Modulepath:`/`Source roots:`/`Command line options:`（270-299 行）。
- `parse_compiler_options`（`maven_export.rs:304-365`）只识别 `-processorpath`/`--processor-path`/`--processor-module-path`、`--upgrade-module-path`、`-bootclasspath`/`--boot-class-path`、`--add-modules`、`--release`、`-source`/`--source`、`-target`/`--target`（330-344 行），**忽略** `--patch-module`、`--add-reads`、`--add-exports`、`-parameters`、`-encoding` 等。
- 模块主源根被 `view.sources` **全部**替换为 `Main`（80-90 行），因此 `Source roots:` 里的生成源目录会误标为 `Main`；`module.test_compilation` 从未被赋值。
- 路径映射 `map_entry`（`maven_export.rs:367-396`）会把自己模块 `output_dirs.main` 或 `output_dirs.test` 都映射成 `ModuleOutput { module_id: self.id }`，没有区分 `#test` 后缀。

**实测（2026-12-20，隔离临时目录，不改仓库）**：

环境：macOS arm64，Maven 3.10.2，`maven-compiler-plugin:3.13.0`，JDK 25。测试 fixture 分别包含：

- 非模块化项目：`maven.compiler.release=17`、`maven.compiler.testRelease=21`，主类 1 个，测试类 1 个，`test` 作用域依赖 `org.junit.jupiter:junit-jupiter-api:5.11.3`；
- 模块化项目：`src/main/java/module-info.java`（`module demo.main { exports demo; }`），主类 + 测试类，`maven.compiler.release=17`、`maven.compiler.testRelease=21`，插件共享 `compilerArgs=[--add-modules, java.sql]`。

命令：`mvn -B -X -fn -Dmaven.compiler.useIncrementalCompilation=false test-compile`。

观测结果：

1. **一次 JVM 同时运行主/测试两个 mojo**：
   - `[INFO] --- compiler:3.13.0:compile (default-compile) @ probe ---`
   - `[INFO] --- compiler:3.13.0:testCompile (default-testCompile) @ probe ---`
   两个 mojo 都打印 `useIncrementalCompilation = false`、`Classpath:`、`Modulepath:`（模块化时）、`Source roots:`、`Command line options:`。
2. **测试作用域依赖只在 `testCompile` 的类路径出现**：
   - 主 `compile` 的 `[DEBUG] Classpath:` 只有 `target/classes`，javac 命令为 `-classpath target/classes:`；
   - `testCompile` 的 `Classpath:` 包含 `target/test-classes`、`target/classes`、`junit-jupiter-api-5.11.3.jar`、`opentest4j-1.3.0.jar`、`junit-platform-commons-1.11.3.jar`、`apiguardian-api-1.1.2.jar`；`(f) testPath` 也列出同一集合；
   - 两个 mojo 分别以 `[debug release 17]` 和 `[debug release 21]` 编译，证明 `maven.compiler.testRelease=21` 生效（`(f) testRelease = 21`）。
3. **模块化测试的 JPMS 参数由 Maven 自动产生**：
   - `testCompile` 的 `[DEBUG] Classpath:` 为 `target/test-classes`；
   - `[DEBUG] Modulepath:` 为 `target/classes`；
   - `[DEBUG] Command line options:` 为（节选）：
     `... -d .../target/test-classes -classpath .../target/test-classes: --module-path .../target/classes: ... --release 21 -encoding UTF-8 --add-modules java.sql --patch-module demo.main=.../target/classes:.../src/test/java:.../target/generated-test-sources/test-annotations: --add-reads demo.main=ALL-UNNAMED -XDuseUnsharedTable=true`
   - 即测试编译语言级必须携带 `--patch-module`、`--add-reads`、`--add-modules`、`--release`（及 `-encoding` 等）。
4. **生成源根**：两个 mojo 的 `Source roots:` 都包含默认 APT 目录（`target/generated-sources/annotations` 与 `target/generated-test-sources/test-annotations`），且 debug 配置暴露 `(f) generatedTestSourcesDirectory`、`(s) sourceDirectory`、`(s) testSourceDirectory`、`(s) release`、`(f) testRelease` 等字段；这些目录在编译前不一定存在，编译后为空目录也存在。
5. **插件配置局限**：`maven-compiler-plugin:3.13.0` 不识别 `testCompilerArgs`（会给出 unknown parameter 警告）；项目共享的 `<compilerArgs>` 同时作用于 `compile` 与 `testCompile`。因此 v1 必须按 mojo 解析 `Command line options:`，不能假设插件提供独立 `testCompilerArgs` 配置。
6. **成本与副作用（相对 `compile`）**：
   - `test-compile` 生命周期会执行 `generate-test-sources`、`process-test-sources`、`generate-test-resources`、`process-test-resources`、`test-compile`，并真正编译测试源码；真实项目会引入额外编译时间和测试阶段插件副作用；
   - 命令带 `-fn`（fail-never）保证某模块失败后仍继续输出其他模块；但测试源码编译失败时可能没有完整 `testCompile` `Classpath:` 段，需要与主视图失败分别记录 gap，而不是把整个 sync 标为失败或完整；
   - 一个 2 源文件 fixture 总耗时约 0.5 秒（不含首次插件/依赖解析）；真实大型多模块项目需在 exporter 门禁中关注总时长。
   - **DEBUG 日志解析必须改为识别 mojo 类型**：当前 `compiler_views` 只匹配 `:compile`（`maven_export.rs:260-262`）；`test-compile` 会出现 `:compile` 与 `:testCompile` 两种 `--- compiler:` 行，必须按 `(module id, goal: compile|testCompile)` 建索引，不能只按模块 id 取第一个。

#### 2.2.3 Gradle 导出器现状与实测

Live 实现（`crates/jux_project/src/gradle_init.gradle`、`crates/jux_project/src/gradle_export.rs`）：

- `export` 运行 `gradle --no-daemon --console=plain -q --init-script init.gradle juxExportProjectModel -PjuxExportOut=...`（`gradle_export.rs:42-62`）。
- `gradle_init.gradle:7` 注释声明“只配置项目、解析元数据，从不执行编译任务”；现状只检查 `compileJava`（16-17 行）和 `sourceSet = main`（18 行），导出 main 的 `compile` 类路径/模块路径/处理器/参数，以及 `testSources`、`testOutput`（72-81 行）。
- `gradle_export.rs` 的 `GradleModule`（24-40 行）只包含 main 的 `release/source/target/classpath/processor/args` 与 test 的 `sources/output`；`apply_export`（71-170 行）只填充主 `ordered_*`（129-146 行），从不创建 `TestCompilation`。
- `entry`（172-195 行）按 `output`/`test_output` 路径或 `project` id 把 Gradle 项目依赖映射到 workspace 模块。
- `apply_args`（197-265 行）只识别 `--release/-source/--source/-target/--target`、路径选项、`--add-modules`；对 `--patch-module`、`--add-reads`、`--add-exports` 等未知参数**静默忽略**（250 行 `_ => continue`）。此外 `module.language_level.release` 在 `apply_export` 被直接设为 `None`（105 行），依赖 `apply_args` 从 `data.args` 中推导 `--release`。

**实测（Gradle 9.9.4，隔离临时目录，无仓库修改）**：

在临时工程中通过 `gradle.projectsEvaluated` 注册只读探测任务（不触发编译），分别测试单模块、`implementation` 文件依赖、`java-library` 项目依赖、普通 `java` 项目依赖、`compileTestJava` 的 release 设置：

- **API 可用性**：`compileTestJava` 是 `JavaCompile` 实例；`java.sourceSets.getByName('test')` 存在；`testCompileJava.options.release`、`sourceCompatibility`、`targetCompatibility`、`options.compilerArgs`、`options.annotationProcessorPath`、`options.generatedSourceOutputDirectory`、`modularity.inferModulePath`、`javaCompiler` 均可读取。
- **未执行编译**：探测后不存在 `build/classes/java/main/Gate.class` 或任何 `build/classes` 文件；这与现有门禁 `exporter_gates.rs:168-174` 的“export must not compile”一致。
- **测试类路径内容**：`compileTestJava.classpath.files` 包含本模块 main 输出目录、本模块 main 资源目录、外部测试依赖 JAR、项目依赖输出。
  - 被测项目使用 `java-library` 插件时，项目依赖路径为 `lib/build/classes/java/main`（目录）；
  - 使用普通 `java` 插件时，`compileTestJava.classpath.files` 中的项目依赖路径为 `lib/build/libs/lib.jar`（导出时尚未构建，文件不存在），但 Gradle 的 `ProjectComponentIdentifier` / 任务依赖关系可识别它属于 `:lib`；这需要在 v1 导出器中按 project path 映射到 `lib` 模块的 `output_dirs.main`，不能当作不存在的 `ExternalJar`。
  - `compileJava.classpath.files` 本身不包含 `build/generated/sources/annotationProcessor/java/main`；生成源输出目录要通过 `compile.options.generatedSourceOutputDirectory` 读取。
- **生成源输出目录**：`compileTestJava.options.generatedSourceOutputDirectory.getOrNull().asFile.absolutePath` 得到 `<project>/build/generated/sources/annotationProcessor/java/test`（main 对应 `.../main`）；导出时这些目录不存在，且导出不会创建它们。
- **语言级别/参数**：`tasks.compileJava.options.release = 17` 与 `tasks.compileTestJava.options.release = 21` 可分别读到；`compileTestJava.options.compilerArgs` 可读到例如 `['--add-modules', 'java.sql', '--patch-module', '...', '--add-reads', '...']`；`sourceCompatibility/targetCompatibility` 可读到默认值；`javaCompiler` 可读到 toolchain home。
- **Gradle 版本边界**：本机仅安装 Gradle 9.9.4（`~/.local/share/sdkman/candidates/gradle` 只有 `9.9.4`），README 也把完整门禁固定为 Gradle 9.9.4（`README.md:32`；`exporter_gates.rs:7-20` 的 `GRADLE_GATE`）。Gradle 8 未安装、未实测；因此新增 API 应包在现有风格的 `try/catch` 且记录 `errors`（`gradle_init.gradle:54-71`），并在决策 D6 中明确 Gradle 8 的支持承诺。此处不满足“跨版本歧义需实测”的 STOP 条件：现有支持矩阵明确为 9.9.4，若维护者要求 Gradle 8，则需在 CI 增加 8.x 门禁后再实现。

**Gradle 导出 `compileTestJava` 需要在 init script 中新增的字段：**

- `test` source set：`allJava.srcDirs`、`output.classesDirs`、`output.resourcesDir`、`compileClasspathConfigurationName`（当前用 `sourceSet.compileClasspathConfigurationName`，`main` 同理）、`allSource` 等；
- `compileTestJava`：`classpath.files`（按 compiler 顺序）、`options.annotationProcessorPath`、`options.compilerArgs` + `compilerArgumentProviders`、`options.release`（present 才取）、`sourceCompatibility`/`targetCompatibility`、`options.generatedSourceOutputDirectory`、`modularity.inferModulePath`、`javaCompiler` toolchain；
- project 依赖映射：用 `artifactView { lenient(true) }` 的 `ProjectComponentIdentifier.projectPath`（`gradle_init.gradle:24-29` 已有 main 版本）建立 `owners[artifact.file.absolutePath] = projectPath`；对 `ProjectComponentIdentifier` 但文件未构建的项目依赖，导出 project path 而不只是文件路径（否则 test classpath 会出现不存在的 `build/libs/*.jar`）；
- test 的 `modular` 检测：需要看 test 源根与主源根里的 `module-info.java`，以及 `compileTestJava.modularity.inferModulePath`；并收集 `--patch-module` / `--add-reads` 等参数；
- 自身输出过滤：`compileTestJava.classpath` 不应把本模块 `output_dirs.test` 当作依赖；本模块 `output_dirs.main` / 资源目录应映射为 `ModuleOutput`（自模块）或按消费需求过滤，避免自引用/错误 `ExternalJar`。

### 2.3 `jux.lock` v1 审计

Live 结构（`crates/jux_manifest/src/lockfile.rs`）：

- `Lockfile`（`lockfile.rs:9-28`，`#[serde(rename_all = "kebab-case")]`）：
  - `version: u32`（当前 1，`Lockfile::default` 32 行；`parse` 对 `version != 1` 返回 `version: unsupported lockfile version {}`，150-155 行）；
  - `resolver: ResolutionProfile`（`pubgrub` 默认 / `maven-compat`，`manifest.rs:5-9`）；
  - `manifest_hash: String`（serde 名 `manifest-hash`，`lockfile.rs:17-18`）；
  - `package: Vec<LockPackage>`（默认空）；
  - `module: Vec<LockModule>`（默认空）；
  - `platform: BTreeMap<String, Vec<LockModule>>`（默认空，`skip_serializing_if = is_empty`，25-27 行）。
- `LockPackage`（`lockfile.rs:41-63`）：`id, group, artifact, version, source, repository_id?, artifacts[], dependencies[]`。
- `LockArtifact`（`lockfile.rs:64-100`）：`ext, classifier?, logical_filename?, source?, repository_id?, url?, coordinate?, os?, arch?, sha256, size, optional`。
- `LockModule`（`lockfile.rs:108-128`）：`id, compile[], runtime[], test_compile[], test_runtime[], processor[]`（有序字符串引用列表）。
- `Lockfile::target_modules(os, arch)`（`lockfile.rs:130-138`）：若 `platform` 为空返回 `module`；否则取 `platform["{os}-{arch}"]`，找不到时**回退到 `module`**（137 行 `map_or(&self.module, ...)`）。
- 引用语法（`crates/jux_resolver/src/graph.rs:36-75`）：`module:<id>`、`pkg:<id>`、`pkg:<id>:<classifier>`；artifact 选择可用 `@v1:<digest>:<hex-ext>:<hex-filename>` 或旧式 `@<digest>`；`graph.rs:285-327` 匹配 artifact 并校验摘要与 CAS 缓存。
- 平台矩阵（`crates/jux_resolver/src/solver.rs:1008-1015`）：
  `linux-x86_64`、`linux-aarch64`、`macos-x86_64`、`macos-aarch64`、`windows-x86_64`、`windows-aarch64`。
  `resolve_workspace` 以 `linux/x86_64` 为 baseline（`solver.rs:990-1005` 前文），其余五平台分别求解；`merge_targets`（`solver.rs:1214-1271`）仅当某平台的 `[[module]]` 路径与 baseline 不同才写入 `[platform.<os-arch>]`，artifact 若并非全平台共享则按平台拆分为带 `os`/`arch` 的条目（1251-1266 行）。
- Maven POM 平台属性来自 `pom.rs:714-734`：OS 映射 `macos|darwin -> osx`，`windows -> windows`，`linux -> linux`；架构映射 `x86_64|amd64 -> x86_64`，`x86|i686 -> x86_32`，`aarch64|arm64 -> aarch_64`；`os.detected.classifier = "{os}-{arch}"`。因此锁文件 key 的 `macos-aarch64` 与 Maven classifier `osx-aarch_64` 是两套命名，必须在 v1 文档明确映射表。
- `manifest_hash`：
  - 算法标记 `jux-manifest-canonical-v2`（`workspace.rs:166`）；
  - 顶层 feed：`resolver` 名称（`pubgrub`/`maven-compat`，168-175 行）、根 `repositories` 的 `id/url/releases/snapshots`（176、285-293 行）、`workspace.dependencies`（177-179 行）、模块数量和各模块（180-183 行）；
  - 模块 feed（`workspace.rs:315-354`）：相对路径、`id`、`package.group/name/version`、模块 `repositories`、`compile.release`、`compile.target`、六个依赖表（`dependencies`, `provided-dependencies`, `runtime-dependencies`, `test-dependencies`, `annotation-processors`, `boms`），每个依赖 feed `version/classifier/ext/exclusions/optional/workspace/path`（300-313 行）；
  - **不进入 hash**（由测试 `crates/jux_manifest/tests/manifest.rs:267-355` 明确断言）：`package.description/license/main`、`compile.source/encoding/parameters/args`、`toolchain`、`sources`、`test`、`tasks`、`fmt`、`lint`、`workspace.members/exclude` 列表本身（只影响展开后的 modules）等；**进入 hash**（`manifest.rs:358-421`）：依赖顺序/版本/排除、resolver profile、仓库、`compile.release/target`（351-354 行）。
  - 新鲜度门禁：`native.rs:116`、`pkg_cmd.rs:117`、`jux_build/src/lib.rs:1229` 均比较 `lock.manifest_hash == format!("sha256:{}", workspace.manifest_hash())`；不匹配时重新求解/重建（`native_lock.rs` 覆盖）。
- 来源重放与凭证：`ensure_locked_artifacts`（`solver.rs:1273-1343`）对每个 artifact 先解析 `sha256`（1299-1304），命中 CAS 即跳过；来源取 `artifact.source.unwrap_or(package.source)`（1308）；`repository_id` 规则：若 `artifact.source` 有覆盖，则只使用 `artifact.repository_id`，否则先 `artifact.repository_id` 再 `package.repository_id`（1309-1316）；`source` 以 `system:` 开头时直接读本地文件入 CAS（1317-1321）；离线模式（`offline=true`）未命中缓存直接报错（1322-1327）；在线时按 `(source, repository_id)` 复用/建立 `RepositoryClient`（1328-1343）。仓库凭证从 `JUX_REPO_<ID>_TOKEN` / `USERNAME+PASSWORD`、`$JUX_CONFIG_HOME/credentials.toml`（0600）、`~/.m2/settings.xml` 读取（`jux_maven/src/settings.rs:126` 等；文档 01 `219-223`；`RepositoryClient` 认证逻辑在 `jux_maven/src/client.rs:237,251`）。锁文件本身**不保存任何凭证**。
- 前向兼容：`Lockfile::parse`（`lockfile.rs:147-156`）拒绝 `version != 1`（即未来 `version = 2` 会被拒绝，错误文本 `version: unsupported lockfile version 2`）；但当前结构**没有** `#[serde(deny_unknown_fields)]`，未知键会被静默忽略（除 `toml::from_str` 类型/语法错误外）。测试 `lock_artifact_origin_round_trips_and_old_locks_load`（`manifest.rs:129-155`）证明旧式无 `source`/`repository_id` 的锁文件能读入。

**与文档 01 §3.2（`docs/architecture/01-cli-and-manifest.md:238-274`）的漂移：**

| 文档项 | 文档写法 | Live 实际 | v1 处理 |
|---|---|---|---|
| `source` | `"registry+https://repo1.maven.org/maven2"`（252、264 行） | 实际是仓库 URL（或 `system:<path>`）；`repository_id` 单独可选（`lockfile.rs:52-56`） | 文档改成 URL/`system:`，补 `repository_id` |
| artifact 字段 | 只展示 `ext/classifier/sha256/size/optional/os/arch`（253-268 行） | 另有 `logical_filename?`、`source?`、`repository_id?`、`url?`、`coordinate?`（`lockfile.rs:66-100`） | 文档补齐可选字段 |
| `sha256` | 文档值带省略号 | live 期望 lowercase 64 hex（可带 `sha256:` 前缀，解析时剥离，`graph.rs:295-310`；`solver.rs:1299-1304`） | 明确无前缀 canonical 输出；解析兼容前缀 |
| `[[module]]` | 文档完全未展示 | live 有 `[[module]]` 的 `compile/runtime/test_compile/test_runtime/processor` 有序引用（`lockfile.rs:108-128`） | v1 文档必须说明引用语法与排序保证（`graph.rs:36-75`） |
| `[platform.<os-arch>]` | 文档未展示（仅 233 行原则） | live `BTreeMap<String, Vec<LockModule>>`，仅差异平台写入（`solver.rs:1220-1226`） | v1 文档补充表与 fallback 规则 |
| 包/模块排序 | 原则声称 diff 友好（235 行） | `Lockfile::save` 对 package/module 按规范排序但不重排搜索路径（`lockfile.rs:158-190`） | 文档明确排序键（package `(group, artifact, version, id)`，`lockfile.rs:165-170`） |
| 多平台矩阵 | 示例只有 `linux-x86_64`/`linux-aarch_64`/`windows-x86_64`（233、267-268 行） | `TARGETS` 有六项（`solver.rs:1008-1015`），且名称用 `macos-aarch64`、`linux-aarch64` | 文档列出六项与 Maven classifier 映射 |

### 2.4 `jux.toml` v1 审计

Live 解析（`crates/jux_manifest/src/manifest.rs`）：

- `Manifest::from_toml` -> `parse_manifest`（`manifest.rs:311-328`）：先 `validate_document`（314 行），再反序列化，最后检查 `toolchain.jux` 与 `workspace.toolchain.jux`（317-326 行）。
- `validate_document`（`manifest.rs:426-488`）：
  - 根表 allowlist `MANIFEST_KEYS`（366-383 行）：`package, workspace, toolchain, compile, sources, dependencies, provided-dependencies, runtime-dependencies, test-dependencies, boms, annotation-processors, test, tasks, repositories, fmt, lint`；
  - 各子表 allowlist：`PACKAGE_KEYS`（384）、`TOOLCHAIN_KEYS`（385-393）、`COMPILE_KEYS`（394-401）、`SOURCES_KEYS`（402）、`TEST_KEYS`（403）、`TASK_KEYS`（404）、`REPOSITORY_KEYS`（405）、`WORKSPACE_KEYS`（406-413）、`DEPENDENCY_KEYS`（414-424）；
  - `fmt`/`lint` 在根层必须是表（433-440 行），但**内容保持不透明**（不递归校验；由 `jux_fmt`/`jux_lint` 自己解析）；
  - 凭证字段 `username/password/token` 在 `[[repositories]]` 以及 URL userinfo 中被拒绝（336-364 行，测试 `manifest.rs:62-77`）。
- `toolchain.jux`：`check_toolchain_jux`（`manifest.rs:543-553`）调用 `check_jux_version_req`（`manifest.rs:564-585`）；语法提示为 `0.9` 或逗号分隔约束 `>=0.9, <1.0`、`^0.9`、`~0.9.0`、`=0.9.0`（562 行）；不满足返回 `requires jux {req}, but running jux {current}`（583 行）；测试覆盖 workspace 继承与错误格式（`manifest.rs:596-625`）。`toolchain` 支持 `java/jdk/version` 别名与字符串简写（`manifest.rs:61-80`，测试 `manifest.rs:9-61`）。
- Workspace 继承（`workspace.rs:392-435`）：`toolchain.workspace = true` 从根 `[workspace.toolchain]` 拷贝（398-405 行）；各依赖表中的依赖项 `workspace = true` 从对应的 `[workspace.dependencies]`（注意：`provided/runtime/test/annotation-processors` 也复用 `workspace.dependencies`，406-412 行；`boms` 用 `workspace.boms`，412 行）。
- `fmt` 解析（`crates/jux_fmt/src/options.rs:285-342`）：`JuxTomlRoot` 只有 `fmt` 字段（328-330 行），读取 `[fmt]` 的 `style, line-width, indent-width, continuation-indent-width, indent-style, line-ending, import-order`（332-342 行）；**没有 `workspace.fmt`**。
- `lint` 解析（`crates/jux_lint/src/config.rs:66-110`）：`LintConfig::from_toml` 既接受独立 lint 表，也接受完整 `jux.toml` 的 `[lint]` 或 `[workspace.lint]`（73-75 行）；`validate` 会拒绝未知 selector/category 与阈值 0（95-109 行）；`RuleCategory` 实际只有 `correctness/suspicious/style/complexity/restriction/nullness/valhalla`（`crates/jux_lint/src/rule.rs:7-25`），**没有 `performance`**。
- 迁移器（`crates/jux_migrate/src/lib.rs:60-100`）：会保留已有 `[workspace.lint]` 并向其写入规则（76-90 行），验证生成的 TOML 时调用 `jux_fmt::FormatOptions::from_jux_toml_str`（93-94 行）。

**与文档 01 §2（`docs/architecture/01-cli-and-manifest.md:107-215`）的漂移及 v1 裁决建议：**

| 项目 | 文档 | Live | v1 建议 |
|---|---|---|---|
| `[workspace.lint]` | 文档示例展示（211-212 行） | `WORKSPACE_KEYS` 没有 `lint`（`manifest.rs:406-413`），严格 allowlist 会报 `workspace.lint: unknown manifest key`；但 `jux_lint` 与迁移器实际支持 | **提升为 v1 一等键**：把 `lint`（可选；是否同时加 `fmt` 见 D12）加入 `WORKSPACE_KEYS`；否则文档必须删除该示例。推荐提升 `workspace.lint`，并保持 `[lint]` 的优先级/继承规则与 `jux_lint` 现有读取顺序一致 |
| `[lint] select` 示例含 `performance`（174 行） | 文档示例 | `RuleCategory` 无 `performance`，`LintConfig::validate` 会报 `unknown lint rule or category` | 改文档为实际类别（`correctness/suspicious/style/complexity/restriction/nullness/valhalla`）；是否新增 `performance` 类别是 linter 产品决策，不阻塞 v1（建议不新增） |
| `compile.args` “白名单审计，纳入构建缓存键”（130 行） | 文档承诺语义 | Manifest 接受任意字符串；`jux_build` 把 `compile.args` 原样附加到 javac 选项（`crates/jux_build/src/lib.rs:1262`）；`CompilationView.compiler_options` 尚未接入 | v1 文档区分“声明语法（任意字符串，透传）”与“执行层白名单/缓存键策略（post-1.0 或单独实施）”；见 D13 |
| `toolchain.jux` 文档 `">=0.4, <0.5"`（122 行） | 示例版本过旧；§1.2 还描述了按 `toolchain.jux` 代理到匹配版本 jux 二进制 | 当前 crate 版本 0.9.0；live 只在解析时检查当前二进制版本（`manifest.rs:317-326,543-585`）；没有发现按 `toolchain.jux` 自动切换/代理二进制的实现；语法支持见 562 行 | v1 冻结为“解析期版本门禁”；透明代理/自动下载匹配二进制明确为 post-1.0 功能，文档 §1.2 标注现状与目标态差异；更新示例为当前版本（如 `>=0.9, <1.0`） |
| `workspace` 继承语法（215 行写 `{ workspace = true }`） | 未说明子表与依赖表差异 | `toolchain` 继承用 `toolchain = { workspace = true }`（`Toolchain.workspace`，`manifest.rs:61-63` + `workspace.rs:398`）；依赖项继承用 `{ workspace = true }`（`Dependency.workspace`，`manifest.rs:126-127`）；`workspace.members/exclude/resolver` 也已支持 | 文档精确写出两种继承写法与 `workspace.dependencies` 对所有依赖段（含 provided/runtime/test/annotation-processors）的复用规则；冻结 `workspace.boms` |
| 依赖字段 `Dependency`（文档 137-139 行只展示部分） | 文档省略 `workspace/path/cache/extra-inputs/ext/optional` | live `DEPENDENCY_KEYS`（414-424 行）与 `Dependency` 结构定义完整支持 | v1 文档补齐；`cache`/`extra-inputs` 标记为 v1 稳定字段（当前实现已接受） |
| `[[repositories]]`（文档 219 行起） | 文档列 URL 与凭证来源，未列 `releases/snapshots` | live `REPOSITORY_KEYS = id/url/releases/snapshots`（405 行），默认 releases/snapshots 均 true（`manifest.rs:215-226`） | 文档补齐四字段与默认值；凭证拒绝规则已在 live 落地（`manifest.rs:336-364`） |
| `[test]`、`[tasks]` | 文档 182-187 行有 tasks；`[test]` 未在 §2.1 展示 | live `TEST_KEYS = pure/env-allowlist/jvm-args`（403 行）、`TASK_KEYS = depends/inputs/outputs/run/cwd/env`（404 行） | v1 文档补齐两节 |
| `fmt`/`lint` 不透明表（`manifest.rs:433-440`；测试 `manifest.rs:423-516`） | 文档未明确 | Manifest 只检查表类型；未知 `fmt`/`lint` 键不在 manifest 层拒绝，由 `jux_fmt`/`jux_lint` 决定 | v1 文档明确“协议层不透明、工具层各自校验”，避免第三方工具误以为 `jux_project` 会校验 `fmt`/`lint` 内容 |

### 2.5 Gradle 迁移现状

- CLI `jux migrate --from` 的 `Source` 枚举只有 `Checkstyle` 与 `Maven`（`crates/jux_cli/src/migrate_cmd.rs:13-17,42-46`）；`jux_migrate` 模块只有 `checkstyle`、`editorconfig`、`mapping`、`maven`（`crates/jux_migrate/src/lib.rs:1-8`），没有 Gradle 迁移实现；crate 描述也只提 Checkstyle（`crates/jux_migrate/Cargo.toml:2-3`）。
- 但架构文档已把 Gradle/POM/Checkstyle/GJF 迁移列在 `jux_migrate` 名下（`docs/architecture/README.md:66,178`；`05-formatter-linter-lsp.md:144` 提及渐进接管），且 `docs/architecture/01-cli-and-manifest.md:25` 的迁移目标包含 `pom.xml`/Checkstyle/GJF。这是“文档目标态 vs 已实现能力”的差距，不是 v1 协议冻结的阻塞项。
- Gradle 项目模型发现目前是静态启发式 + 可选显式 `sync` 导出模型（`crates/jux_project/src/discover.rs:490-...` 的 `discover_gradle`；`gradle_export::export` 仅在 `jux sync`/`--sync` 时被调用，`crates/jux_project/src/sync.rs:30-39`；`README.md:30`）。

---

## 3. 提议的 v1 Schema 与 Diff

### 3.1 `jux-project.json` v1（含 `TestCompilation` 完整对齐）

> 命名说明：计划文本称之为 `TestCompilationModel`；live Rust 类型为 `TestCompilation`（`crates/jux_project/src/model.rs:260`），wire key 为 `test_compilation`。为避免无必要 Rust API 破坏，**建议保留 Rust 名 `TestCompilation`**，wire 结构按下面扩展。

#### 3.1.1 Rust 结构 diff（提案）

```diff
 // crates/jux_project/src/model.rs
 pub const SCHEMA_VERSION_V0: u32 = 0;
+pub const SCHEMA_VERSION_V1: u32 = 1;

 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
 pub struct TestCompilation {
     /// Generated source roots belonging to the test compilation.
     pub generated_roots: Vec<PathBuf>,
+    /// Test-specific compiler language settings; `None` inherits the module settings.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub language_level: Option<LanguageLevel>,
     /// Ordered test classpath, absent when the lock graph is unavailable.
+    #[serde(default)]
     pub ordered_classpath: Option<Vec<SearchPathEntry>>,
+    /// Ordered test module path; `Some([])` is an authoritative empty path.
+    #[serde(default)]
+    pub ordered_modulepath: Option<Vec<SearchPathEntry>>,
+    /// Ordered test upgrade-module path.
+    #[serde(default)]
+    pub ordered_upgrade_modulepath: Option<Vec<SearchPathEntry>>,
+    /// Ordered test annotation processor path; `None` inherits the module path.
+    #[serde(default)]
+    pub ordered_processor_path: Option<Vec<SearchPathEntry>>,
 }

 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
 #[serde(default)]
 pub struct LanguageLevel {
     pub release: Option<ReleaseTarget>,
     pub source: Option<ReleaseTarget>,
     pub target: Option<ReleaseTarget>,
+    /// Non-structural javac options in original order (e.g. `--patch-module`,
+    /// `--add-reads`, `--add-exports`, `--enable-preview`, `-encoding`).
+    pub compiler_options: Vec<String>,
     pub extra_add_modules: Vec<String>,
     pub boot_classpath: Vec<SearchPathEntry>,
 }
```

- 现有 `LanguageLevel` 有 `#[serde(default)]`（`model.rs:269`），新增字段对旧 JSON 反序列化自动取空 `Vec`。
- 测试 `TestCompilation` 的 `ordered_classpath` 现有写法是普通 `Option`（无 `skip_serializing_if`），v0 输出总会出现 `"ordered_classpath": null`；v1 建议四个路径字段都保持“始终序列化（`null` 或数组）”，字段显隐稳定，便于外部消费者探测。`language_level` 使用 `skip_serializing_if = "Option::is_none"`（缺省表示继承）。
- **版本投影**：因为 `ProjectModel`/`ModuleModel` 结构被 v0 与 v1 共用，`--format-version 0` 输出必须经过专用的 v0 投影 DTO（或序列化适配层），剥掉 v1 新增字段（`test_compilation.language_level`、`ordered_modulepath/ordered_upgrade_modulepath/ordered_processor_path`、`language_level.compiler_options`），保证现有 v0 消费者看到的 shape 不变。见 §4。

#### 3.1.2 字段语义（`None` vs `Some([])` vs `Some([...])`）

| 字段 | `None`（缺省/旧模型） | `Some([])` | `Some(entries)` |
|---|---|---|---|
| `test_compilation.ordered_classpath` | v0 原生未恢复/外部构建不可用：`test.classpath = []`，`complete = false`，`source_visibility = Transitive`（与 `workspace_layout.rs:176-197` 现状一致） | 权威空类路径（通常 `complete` 由模块完整性决定） | 权威有序类路径；导出器须过滤自身 `output_dirs.test`，本模块 `output_dirs.main` 映射为 `module_output`（模块 id 不带 `#test`） |
| `test_compilation.ordered_modulepath` | 旧行为（`workspace_layout.rs:174` 清空）：视为空模块路径 | 权威空模块路径 | 权威有序模块路径（模块化测试；如 Maven `target/classes` + 模块 JAR） |
| `test_compilation.ordered_upgrade_modulepath` | 旧行为（`workspace_layout.rs:175` 清空）：视为空 | 权威空 | 权威有序升级模块路径 |
| `test_compilation.ordered_processor_path` | 继承主模块 `ordered_processor_path`（保持当前 `test = main.clone()` 行为，`workspace_layout.rs:172`） | 权威空处理器路径（测试编译禁用处理器） | 权威有序处理器路径（仅来自 `compileTestJava.options.annotationProcessorPath` / Maven `testCompile` `-processorpath`） |
| `test_compilation.language_level` | 继承模块 `language_level` | 不适用（`Option<LanguageLevel>` 为 `Some` 时对象可能各字段为空，按字段覆盖/继承规则处理，推荐解析为完整有效对象） | 测试编译有效语言级别；`release/source/target` 独立于主模块，`compiler_options` 包含 `--patch-module`/`--add-reads`/`--add-exports`/`--enable-preview` 等；`extra_add_modules`/`boot_classpath` 为测试值 |
| 主模块 `language_level.compiler_options` | 旧模型缺省为空 | 无额外参数 | 主模块原始 compiler 选项；`workspace_layout::compilation_view` 必须把它写入 `CompilationView.compiler_options`（目前 `workspace_layout.rs:82-107` 未填充） |

**语义约定（v1 冻结）：**

1. `generated_roots` 的每一项必须同时出现在 `module.source_roots` 且 `kind == "generated"`（沿用 `model.rs:102-113` 校验）；主模块的生成根本身通过 `source_roots` 的 `kind == "generated"` 表达，不需要额外字段。
2. `module.test_compilation` 存在且模块有 `kind == "test"` 的源根时，测试视图一定生成；没有测试源根且无 `test_compilation` 则无测试视图。
3. 测试视图 `module_id` 固定为 `"{module.id}#test"`（沿用 `workspace_layout.rs:166-171`）；模块 id 不得以 `#test` 结尾（建议加入 v1 校验）。
4. 所有 `SearchPathEntry::ModuleOutput` 的 `module_id` 必须是 `ProjectModel.modules` 中存在的模块（或对测试输出引用显式支持 `#test` 后缀并校验 `output_dirs.test`）；当前只校验测试 `ordered_classpath`（`model.rs:114-144`），v1 扩大到主/测试四个路径列表及 `boot_classpath`。
5. 路径 canonical 形式见 D2：v1 输出绝对、规范化路径；读取端接受相对路径并以 `workspace_root` 解析；`generated_roots` 与 `source_roots` 的匹配按规范化后的路径比较（修复当前原始字符串比较对相对路径的脆弱性）。

#### 3.1.3 v1 JSON 示例（单模块，含 Maven/JPMS 测试视图）

```json
{
  "schema_version": 1,
  "workspace_root": "/abs/repo",
  "build_system": "maven",
  "completeness": { "status": "complete", "gaps": [] },
  "jdks": {
    "default": { "home": "/abs/jdk-25", "feature": 25 }
  },
  "modules": [
    {
      "id": "app",
      "name": "app",
      "root": "/abs/repo/app",
      "jdk": "default",
      "language_level": {
        "release": 17,
        "source": null,
        "target": null,
        "compiler_options": ["--add-modules", "java.sql"],
        "extra_add_modules": ["java.sql"],
        "boot_classpath": []
      },
      "source_roots": [
        { "path": "/abs/repo/app/src/main/java", "kind": "main" },
        { "path": "/abs/repo/app/src/test/java", "kind": "test" },
        { "path": "/abs/repo/app/target/generated-sources/annotations", "kind": "generated" },
        { "path": "/abs/repo/app/target/generated-test-sources/test-annotations", "kind": "generated" }
      ],
      "output_dirs": {
        "main": "/abs/repo/app/target/classes",
        "test": "/abs/repo/app/target/test-classes"
      },
      "ordered_classpath": [
        {
          "kind": "external_jar",
          "jar": "/abs/cache/sha256/ab/....jar",
          "logical_filename": "slf4j-api-2.0.16.jar",
          "sha256": "sha256:...",
          "scope": "compile",
          "coordinates": "org.slf4j:slf4j-api:2.0.16"
        }
      ],
      "ordered_modulepath": [],
      "ordered_upgrade_modulepath": [],
      "ordered_processor_path": [],
      "test_compilation": {
        "generated_roots": ["/abs/repo/app/target/generated-test-sources/test-annotations"],
        "language_level": {
          "release": 21,
          "source": null,
          "target": null,
          "compiler_options": [
            "--add-modules", "java.sql",
            "--patch-module", "demo.main=/abs/repo/app/target/classes:/abs/repo/app/src/test/java:/abs/repo/app/target/generated-test-sources/test-annotations",
            "--add-reads", "demo.main=ALL-UNNAMED",
            "-encoding", "UTF-8"
          ],
          "extra_add_modules": ["java.sql"],
          "boot_classpath": []
        },
        "ordered_classpath": [
          {
            "kind": "external_jar",
            "jar": "/abs/cache/sha256/cd/cd....jar",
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
    }
  ]
}
```

说明：
- 非模块化 Maven/Gradle 测试的 `ordered_modulepath` 为 `[]`，模块化测试的 `ordered_modulepath` 含 `target/classes`/依赖模块；`--patch-module` 的测试源码/输出目录仍记录在 `test_compilation.language_level.compiler_options` 中，供 javac、HIR、Sema 使用。
- **下游实现缺口（必须记录在第 A/B 实施计划中）**：`CompilationView.compiler_options` 已有字段（`crates/jux_base/src/view.rs:28`），但 `workspace_layout::compilation_view` 不填充它（`workspace_layout.rs:82-107`）；`jux_hir` 只解析 `--patch-module`/`--add-exports`（`bytecode.rs:381-421`），`jux_sema` 只读 `--enable-preview`（`checks.rs:212-220`）。v1 模型携带 `--add-reads` / 测试 patch 后，需让 `module_layout` 将测试 `compiler_options` 传入测试 `CompilationView`，并扩展 Sema/HIR 的模块可读性判定（`--add-reads`）与测试 patch 规则；否则模型对齐但 IDE 诊断仍可能误报。
- 对 `SearchPathEntry::ModuleOutput` 的校验也要覆盖 `ordered_modulepath/upgrade/processor`；避免测试路径中的外部 `ModuleOutput` 引用未知模块。
- 主模块 `language_level.compiler_options` 应该在原生/Maven/Gradle 导出中保留：原生 `compile.args`（`jux_build/src/lib.rs:1262` 的 manifest `compile.args` 目前不体现在 `native.rs:88-93` 的 `LanguageLevel` 中——实施时需决定是否复制到模型；推荐把 manifest `compile.args` 映射为 `compiler_options` 以一致表达）。

#### 3.1.4 Maven/Gradle 导出器实现要点（对应 v1）

**Maven（`maven_export.rs`）：**

1. 命令由 `... compile` 改为 `... test-compile`（仍保留 `-B -X -fn -Dmaven.compiler.useIncrementalCompilation=false`，`maven_export.rs:26-33`）；解析器按 `--- compiler:<ver>:<goal> (<execution>) @ <module>` 提取 `(module, goal)`，区分 `compile` 与 `testCompile`（当前 `compiler_views` 255-302 行会漏掉 `testCompile`）。
2. 主视图沿用 `compile` 的 `Classpath/Modulepath/Source roots/Command line options`；测试视图取 `testCompile` 的同名字段；把 `testCompile` 的 `Source roots` 中除 effective `testSourceDirectory` 之外的部分归为 `generated_roots`，并在 `source_roots` 添加 `Generated`；主视图把除 effective `sourceDirectory` 之外的 `Source roots` 归为 `Generated`（不要像当前 80-90 行全部标 `Main`）。`generated-sources/annotations` 与 `generated-test-sources/test-annotations` 在 debug 配置中也有专用字段（`(f) generatedTestSourcesDirectory` 等）。
3. 测试语言级别：从 `testCompile` 的 `Command line options` 提取 `--release`（或 `testRelease` 配置）、`-source/--source`、`-target/--target`、`--add-modules`，其余 `--patch-module`/`--add-reads`/`--add-exports`/`-encoding`/`--enable-preview` 等按出现顺序写入 `test_compilation.language_level.compiler_options`；主 `compile` 同理写入主 `language_level.compiler_options`。结构化的路径参数（`-classpath`/`--module-path`/`--processor-path`/`--upgrade-module-path`）只进入路径字段，不重复进 `compiler_options`（或明确去重规则）。
4. 路径过滤：测试类路径中的 `output_dirs.test` 自身目录需丢弃（`testCompile` 的 `Classpath:` 实际包含 `target/test-classes`，见探针）；`output_dirs.main` 映射为自模块 `ModuleOutput`（`module_id = self.id`，`classes_dir = output_dirs.main`），例如 JPMS 测试 `target/classes` 出现在 `Modulepath` 时成为 `ModuleOutput { module_id: self.id, classes_dir: main, scope: compile }`。`map_entry` 当前（`maven_export.rs:367-396`）会把自身 `test` 输出也映射成模块输出，需在测试上下文过滤。
5. 生成根校验：外部导出产生的所有生成根必须加入 `source_roots` 的 `Generated`，否则 `validate` 失败（`model.rs:102-113`）；默认 APT 目录即使编译前不存在也应记录为生成根（目录路径本身合法）。如果测试源根为空或跳过 `test-compile`，需明确 gap 与 `completeness = partial`。
6. 失败/成本：`test-compile` 启用测试生命周期。主 `compile` 成功而 `testCompile` 失败时，仍保留主视图并记录 `unresolved_build_configuration` gap + 测试视图不可用/partial；不要因为测试阶段失败而丢弃主视图。`-fn` 继续使用。若项目没有测试源码，`testCompile` 可能不打印 `Classpath:`（`maven_export.rs:94-95` 已在主流程处理类似情况），应作为正常空测试视图而非错误（待实现时用 fixture 验证）。

**Gradle（`gradle_init.gradle` + `gradle_export.rs`）：**

1. 保持“只配置/解析，不执行编译任务”（`gradle_init.gradle:7`；`exporter_gates.rs:168-174`）。
2. 在 `gradle.projectsEvaluated` 中，除 `compileJava`/`main` 外读取 `compileTestJava`（`JavaCompile`）与 `java.sourceSets.findByName('test')`：
   - `testSources: testSourceSet.allJava.srcDirs`、`testOutput: testSourceSet.output.classesDirs`（现状已有 74、76 行）、`testResources`（`output.resourcesDir`，用于过滤非类路径资源目录）；
   - `testClasspath`：从 `compileTestJava.classpath.files` 获取 compiler 顺序，同时用 `testSourceSet.compileClasspathConfigurationName`（`testCompileClasspath`）的 `artifactView` 获取 `ProjectComponentIdentifier.projectPath` 所有者映射（照搬 `gradle_init.gradle:21-29`）；对 plain `java` 插件的项目依赖 `build/libs/lib.jar` 按 projectPath 映射到 `lib` 模块的 `output_dirs.main`，不要当作不存在的外部 JAR；
   - `testProcessor`: `compileTestJava.options.annotationProcessorPath`；
   - `testArgs`: `options.compilerArgs` + `compilerArgumentProviders`；
   - `testRelease`: `compileTestJava.options.release`（present 时）；`testSource`/`testTarget`: `compileTestJava.sourceCompatibility/targetCompatibility`；
   - `testGeneratedRoots`: `compileTestJava.options.generatedSourceOutputDirectory.getOrNull()`（已验证 9.9.4 返回 `build/generated/sources/annotationProcessor/java/test`），main 同理；这些目录导出时通常不存在，不要求存在；
   - `testModular` / `testInferModulePath`: 检查 `testSourceSet.allJava.srcDirs` 与主源根中的 `module-info.java`，以及 `compileTestJava.modularity.inferModulePath`；
   - `testErrors`: 每个新探测用 `try/catch` 记录错误，避免旧 Gradle 某属性缺失导致整个导出失败（风格同 `gradle_init.gradle:54-71`）。
3. `gradle_export.rs` 扩展 `GradleModule`/`apply_export`：
   - 构造 `module.test_compilation = Some(TestCompilation { generated_roots, language_level, ordered_* })`；
   - 测试路径条目使用 `test` 输出过滤，main 自身输出映射到模块 `ModuleOutput`，项目依赖映射到目标模块 `output_dirs.main`；
   - 结构化解析 `args` 时，将 `--patch-module`/`--add-reads`/`--add-exports`/`--enable-preview`/`-encoding` 等保留到 `compiler_options`，不要像 `apply_args` 第 250 行那样丢弃；`--add-modules` 同时写入 `extra_add_modules`（并视约定保留于选项）；
   - 不再无条件 `module.language_level.release = None`（105 行）后仅依赖 args；优先使用 `options.release` 与 args 冲突检查（现有 `apply_args` 278-281 行逻辑保留并扩展到测试视图）；
   - 把测试生成根加入 `source_roots`（`Generated`）后重建模块列表（`apply_export` 120-128 行目前清空并只加主/测试源根）。
4. Gradle 版本：以 9.9.4 为门禁基线（`README.md:32`、`exporter_gates.rs` 的 `GRADLE_GATE`）；新属性访问使用安全读取并对缺失报告 gap（决策 D6）。

**第三方构建系统（Bazel/Buck2）v1 约定：**

- 必须提供 `test_compilation`（如存在测试源根），字段语义同上；`generated_roots` 必须与 `source_roots` 的 `Generated` 条目一致；路径 canonical 化按 D2；`ModuleOutput` 必须指向 `modules` 中实际模块的 `output_dirs.main`（或显式 `#test` 输出，如支持）。
- 文档 01 §4.2 的“几十行 Starlark 规则导出”示例需同步更新为 v1 必需字段清单，不能只展示 `ordered_classpath`。

#### 3.1.5 `workspace_layout` v1 行为（测试视图泛化）

修改点（供后续实施计划，不在本 spike 修改）：

```diff
-    let native = model.build_system == BuildSystemKind::Jux;
-    let has_test = native
-        && (module.test_compilation.is_some()
-            || module
-                .source_roots
-                .iter()
-                .any(|root| root.kind == SourceRootKind::Test));
+    let native = model.build_system == BuildSystemKind::Jux;
+    let has_test_sources = module
+        .source_roots
+        .iter()
+        .any(|root| root.kind == SourceRootKind::Test);
+    let has_test = has_test_sources || module.test_compilation.is_some();
```

并调整：

- `generated_test` 回退 `vec![...target/jux/...]`（137-140 行）**只对 `native` 生效**；非原生模块的 generated test roots 只取 `test_compilation.generated_roots`，缺失时为空（避免把原生 APT 路径强加给 Maven/Gradle）。
- 测试视图构建：
  - `test.classpath` / `test.modulepath` / `test.upgrade_modulepath` 从 `test_compilation` 的对应 `Option<Vec>` 投影：`None` 按 §3.1.2 表格处理（classpath `None` → 空 + `complete=false`；modulepath/upgrade `None` → 空；processor `None` → 保留 `main` 克隆继承）；
  - 当 `test_compilation.language_level = Some(level)` 时，用 level 的 `release/source/target/compiler_options/extra_add_modules/boot_classpath` 覆写测试视图的语言设置；`None` 时继承主视图；
  - 保持主 `source_visibility`：只有存在权威路径图时（原生 lock 图或外部 `test_compilation.ordered_classpath.is_some()`）才设 `main.source_visibility = Direct`；静态/未同步外部模块继续 `Transitive` 并 `complete = false`（G3 要求生产 main 永远不包含 Test 根；即使测试类路径缺失，`has_test` 使其仍从 main 根列表分离，测试视图空/不完整）。
  - 当 `has_test` 但 `test_compilation` 完全缺失（旧 v0 外部 JSON/静态 Maven/Gradle 未同步）：测试视图仍需创建（分离根），`complete=false`、`source_visibility=Transitive`、空类路径/模块路径，并在 `check_cmd`/LSP 保留现有 “run jux sync” 提示（`check_cmd.rs:461-473`、`lsp_cmd.rs:121-134`）。不要把未同步的 Maven/Gradle 误判为完整。
- 冲突校验保持 `workspace_layout.rs:147-155`（同一规范化路径不能既有 main 又有 test 角色）。
- `#test` id 冲突校验保持（167-171 行）。
- `compilation_view`（39-108 行）增加 `compiler_options: module.language_level.compiler_options.clone()`；测试视图覆写为测试 level 的选项（或继承）。确保 `CompilationView` 和下游字节码/语义读取一致。
- 不要改变原生行为：`native == true` 且无测试源根/无 `test_compilation` 时仍 `has_test=false`（例如原生模块未配置测试源根时不生成空测试视图；注意 `native.rs:99-102` 当前无条件 `Some(TestCompilation)`，因此原生 N=1 模块实际总会有测试视图，这是现状；改动后 `has_test` 仍为 true，与现状一致）。

### 3.2 `jux.lock` v1 冻结规范

`jux.lock` v1 的 `version = 1` 已存在；本 spike 将它**冻结为不可变格式**，并补齐文档/校验/测试。以下是冻结内容：

#### 3.2.1 规范化 TOML 结构

```toml
version = 1
resolver = "pubgrub"          # "pubgrub" | "maven-compat"
manifest-hash = "sha256:<64 lowercase hex>"  # jux-manifest-canonical-v2

[[package]]
id = "org.slf4j:slf4j-api:2.0.16"
group = "org.slf4j"
artifact = "slf4j-api"
version = "2.0.16"
source = "https://repo.maven.apache.org/maven2"   # 仓库 URL 或 "system:<path>"
# repository_id = "central"                        # 可选：凭证选择
artifacts = [
  { ext = "jar", sha256 = "<64hex>", size = 69412 },
  { ext = "jar", classifier = "sources", optional = true, sha256 = "<64hex>", size = 84102 },
  { ext = "jar", classifier = "osx-aarch_64", os = "macos", arch = "aarch64", sha256 = "<64hex>", size = 40912 },
]
dependencies = ["org.slf4j:slf4j-api:2.0.16"] # 有序直接依赖 id

[[module]]
id = "app"
compile = ["pkg:org.slf4j:slf4j-api@v1:<digest>:<hex-ext>:<hex-filename>"]
runtime = []
test_compile = ["pkg:org.junit.jupiter:junit-jupiter-api@v1:<digest>:<hex-ext>:<hex-filename>"]
test_runtime = []
processor = []

[platform]
# 仅当该平台模块路径与 baseline 不同时存在；值为 LockModule 数组。
"macos-aarch64" = [
  { id = "app", compile = ["pkg:..."], runtime = [], test_compile = [], test_runtime = [], processor = [] },
]
```

> 注：当前 `Lockfile.platform` 类型为 `BTreeMap<String, Vec<LockModule>>`（`lockfile.rs:25-27,131-138`）；`toml` 序列化器可能将数组表写成 `[[platform."macos-aarch64"]]` 或数组形式，两者反序列化等价。文档中的最终示例需用 `toml` 反序列化验证。

**冻结字段清单**：以 `lockfile.rs:9-128` 为唯一来源；文档 01 §3.2 需逐字段补齐并修正 `source` 语义（去掉 `registry+` 前缀示例）、补 `repository_id`、`logical_filename`、`url`、`coordinate`、`[[module]]`、`platform` 和排序规则。

#### 3.2.2 多平台矩阵与回退

- 冻结六平台 key（`solver.rs:1008-1015`）：`linux-x86_64`、`linux-aarch64`、`macos-x86_64`、`macos-aarch64`、`windows-x86_64`、`windows-aarch64`。
- baseline 固定为 `linux-x86_64`（`solver.rs:990-1005` 逻辑）；`[platform.<key>]` 仅保存 `LockModule` 与 baseline 不同的平台；共享 artifact 不写 `os/arch`，仅部分平台可用时按平台拆成带 `os/arch` 的条目（`solver.rs:1251-1266`）。
- Maven classifier 命名映射（`pom.rs:714-725`）需写入文档：
  - 锁 key `macos` ↔ Maven `osx`；`x86_64` ↔ `x86_64`（别名 `amd64`）；`aarch64` ↔ `aarch_64`（别名 `arm64`）；`x86` ↔ `x86_32`（别名 `i686`）。
- **回退行为需决策（D11）**：`target_modules` 当前若 `platform` 非空且缺当前 key，会回退到 baseline `module`（`lockfile.rs:135-137`）。对于“只在某平台有依赖差异”的锁文件，这个回退可以工作；但对于需要明确平台限制的依赖，建议在 v1 冻结前决定：是保留 fallback（并文档化“未知平台使用 baseline，因此 baseline 必须对所有未列出平台有效”），还是对未知平台报错。推荐保留 fallback 保持兼容，并在 solver/校验中确保 baseline 对未列出的目标可解析；新增跨平台测试。
- 建议加入 CI/门禁：对六平台 key 做完整性测试，并验证未知平台 key 的行为（实现计划中补测试）。

#### 3.2.3 `manifest_hash`（`jux-manifest-canonical-v2`）冻结

- **算法标识**：`jux-manifest-canonical-v2`（`workspace.rs:166`），不得在 v1 内更改字符串或 feed 顺序；任何变化必须提升 domain 字符串并同时提升锁文件 `version`（或采用明确的兼容策略）。
- **输入**：根 `repositories`（顺序/字段）、workspace `resolver` profile、`workspace.dependencies`、按顺序的模块及其相对路径、`id`、`package.group/name/version`、模块 `repositories`、`compile.release`、`compile.target`、六个依赖表的完整依赖项字段（见 §2.3）。
- **不输入**：`package.description/license/main`、`compile.source/encoding/parameters/args`、`toolchain`、`sources`、`test`、`tasks`、`fmt`、`lint`、锁文件的 `package.source/repository_id/url` 等（这允许不改变依赖解析结果的重命名/顺序调整不失效；测试 `manifest.rs:267-355` 是冻结依据）。
- **格式**：`manifest-hash = "sha256:<lowercase 64 hex>"`；`workspace.manifest_hash()` 返回 `Sha256Digest` 的 hex，锁文件生成在 `solver.rs:1207` 拼 `sha256:`。解析端比较字符串（`native.rs:116`、`pkg_cmd.rs:117`、`jux_build/src/lib.rs:1229`）。建议在 v1 validate 中验证 `manifest-hash` 形如 `sha256:` + 64 lowercase hex（注意现有测试 `crates/jux_manifest/tests/manifest.rs:81` 若使用 `sha256:abc` 类占位需更新，实施计划中处理）。
- **保鲜行为**：hash 不一致时，`jux sync`/`pkg`/`build` 应重新求解并保存锁文件（`native.rs:110-156`、`pkg_cmd.rs:117`、`jux_build/src/lib.rs:1229`）；offline 模式下不静默使用过期锁（需按现有错误路径报错/提示 `jux sync`）。`native_lock.rs` 测试覆盖 stale hash 行为。

#### 3.2.4 来源重放与凭证

按 `solver.rs:1298-1343` 冻结：
- 每个 artifact 的 `source = artifact.source.unwrap_or(package.source)`；`repository_id` 规则严格按 1309-1316 行（artifact 覆盖 source 时不继承 package.repository_id；否则优先 artifact 再 package）。
- `system:` 本地路径来源允许（1317-1321 行），不联网；普通来源按 `(source, repository_id)` 缓存 `RepositoryClient`；`offline` 且未命中 CAS 报错（1322-1327 行）。
- 凭证不进入锁文件；凭证解析通过 `repository_id` 在运行时完成（`jux_maven` settings/client；文档 01 §2.3 `219-223`）。**注意**：当 `repository_id` 缺失（旧锁或手工锁）时，回退逻辑使用 `"locked"` 作为临时 repository id（solver.rs:1331）；v1 文档需说明旧锁无凭证选择时应如何配置（环境变量/credentials 通过 URL 或迁移锁文件），建议新增 `jux lock --refresh` 写入 `repository_id`。此规则应加入测试（现有 `manifest.rs:129-155` 仅测字段往返）。
- 校验：artifact 下载/恢复时必须验证 `sha256` 与 CAS（`graph.rs:307-327`；`solver.rs:1299-1304`）；SHA-256 允许旧式 `sha256:` 前缀剥离（`solver.rs:1299-1303`、`graph.rs:295-301`），但 canonical 序列化不带前缀。

#### 3.2.5 前向兼容与严格性

- **版本拒绝**：`version = 2`（或任何 `!= 1`）必须在反序列化后立即拒绝，错误 `version: unsupported lockfile version <n>`（现有 `lockfile.rs:147-156`；测试可补充 version=2 用例）。这是唯一向前兼容安全策略：未来语义变化必须 bump `version`。
- **未知键**：建议 v1 增加 `#[serde(deny_unknown_fields)]` 到 `Lockfile`、`LockPackage`、`LockArtifact`、`LockModule`（以及 `ResolutionProfile` 枚举定义处），使得在 `version = 1` 中拼错字段或写入未冻结字段会被拒绝；否则“冻结”没有强制力。旧锁文件字段缺失由 `#[serde(default)]` 兼容（`source/repository_id/classifier/optional` 等已有默认；需检查 `LockPackage.source` 等必填字段旧锁是否总是存在——`manifest.rs:129` 的 old-lock 测试提供旧格式示例）。`toml` 的 `deny_unknown_fields` 与 `#[serde(rename_all = "kebab-case")]` 兼容；实施后运行 `jux_manifest` 测试。
- **缺失/旧字段**：`LockArtifact` 的 `classifier` 没有 `default` 但类型为 `Option`（`lockfile.rs:69-71`），serde 对 `Option` 隐式允许缺失；`optional` 有默认 false。保持人工锁文件的只读兼容；若需要把旧锁升级到 v1，`jux lock --refresh` 重新生成（带 `repository_id`/canonical hash）。

### 3.3 `jux.toml` v1 冻结规范

基于 live `manifest.rs` 的 allowlist（`manifest.rs:366-424`）及 Plan 009/010 的落地行为，提议如下：

#### 3.3.1 置为 v1 正式的键（Promoted to v1）

| 表 | 字段（以 live allowlist 为准） | 依据/备注 |
|---|---|---|
| 根 | `package, workspace, toolchain, compile, sources, dependencies, provided-dependencies, runtime-dependencies, test-dependencies, boms, annotation-processors, test, tasks, repositories, fmt, lint` | `MANIFEST_KEYS`（`manifest.rs:366-383`） |
| `[package]` | `group, name, version, description, license, main` | `PACKAGE_KEYS`（384） |
| `[toolchain]` | `java, jdk, version, vendor, preview, jux, workspace` | `TOOLCHAIN_KEYS`（385-393）；`jdk/version` 为 `java` 别名（推荐保留兼容，canonical 文档写 `java`）；`workspace = true` 继承根（`workspace.rs:398-405`）；`jux` 解析期门禁（`manifest.rs:543-585`） |
| `[compile]` | `release, source, target, encoding, parameters, args` | `COMPILE_KEYS`（394-401）；`args` 语义见 D13 |
| `[sources]` | `main, resources, test, test-resources` | `SOURCES_KEYS`（402） |
| `[dependencies]` 及 `[provided-dependencies]` / `[runtime-dependencies]` / `[test-dependencies]` / `[boms]` / `[annotation-processors]` | 坐标键为 `"group:artifact"`；值：字符串版本或表 `{ version, classifier, ext, exclusions, optional, workspace, path, cache, extra-inputs }` | `DEPENDENCY_KEYS`（414-424）；`validate_dependency_map`（502-519）；继承规则（`workspace.rs:406-435`） |
| `[test]` | `pure, env-allowlist, jvm-args` | `TEST_KEYS`（403）；文档 01 §2.1 需补 |
| `[tasks.<name>]` | `depends, inputs, outputs, run, cwd, env` | `TASK_KEYS`（404）；文档 01 §2.1 `182-187` 已有示例 |
| `[[repositories]]` | `id, url, releases, snapshots`（默认 releases/snapshots=true） | `REPOSITORY_KEYS`（405）；禁止凭证（`manifest.rs:336-364`） |
| `[fmt]` | 由 `jux_fmt` 定义：`style, line-width, indent-width, continuation-indent-width, indent-style, line-ending, import-order`（root-only） | `manifest.rs:433-440` 只校验表类型；`jux_fmt/src/options.rs:328-342`；协议层不透明 |
| `[lint]` | 由 `jux_lint` 定义：`preset, select, ignore, rules`（当前支持） | `manifest.rs:433-440`；`jux_lint/src/config.rs:66-110`；**修正文档：去掉不存在的 `performance` 示例** |
| `[workspace]` | `members, exclude, resolver, toolchain, dependencies, boms` + **建议新增 `lint`**（D12） | `WORKSPACE_KEYS`（406-413）；`jux_lint` 已支持 `workspace.lint`（`config.rs:73-75`）且迁移器会写（`jux_migrate/src/lib.rs:76-90`），仅严格 manifest allowlist 未放行 |

#### 3.3.2 永久删除的文档/示例或推迟到 post-1.0 的能力

- **删除/修正文档中的不实示例**：
  - `docs/architecture/01-cli-and-manifest.md:174` 的 `"performance"` lint 类别（live 不支持，`jux_lint/src/rule.rs:7-25`）；
  - `01:122` 过期的 `jux = ">=0.4, <0.5"` 示例（当前 crate 0.9.0；改为 `>=0.9, <1.0` 或当前版本口径）；
  - `01:215` 的 `{ workspace = true }` 需拆分为 `toolchain = { workspace = true }` 与依赖表的 `{ workspace = true }` 两种；
  - `01:1.2` 中“按 `toolchain.jux` 自动选择/代理匹配二进制”应标为 post-1.0 目标（live 只有解析期版本门禁，`manifest.rs:317-326`）。
- **不进入 v1 的键**（拟明确推迟 post-1.0）：
  - `[workspace.fmt]`：当前 `JuxTomlRoot` 只读 root `[fmt]`（`jux_fmt/src/options.rs:328-330`），文档也未承诺；若未来要做，需要扩展 `jux_fmt` 解析与继承规则（D12 推荐 defer）。
  - 任何 `lint` 新类别（如 `performance`）、`compile.args` 执行期白名单/缓存键细化、Gradle 迁移专用字段（`compileOnly` 若有独立需求，见 §5）以及 `toolchain.jux` 自动代理/下载。
  - 文档里未实现但属于“目标态”的字段（例如 JDK `jimage/ct_sym/src_zip` 不进入 `jux-project.json`；见 D3）。

#### 3.3.3 `jux.toml` v1 的解析/校验工具行为（冻结）

- 未知键：保持 Plan 010 的严格拒绝（`reject_unknown_keys`，`manifest.rs:521-540`；测试 `manifest.rs:517-595`）；`fmt`/`lint` 内容仍由各自工具校验（测试 `manifest.rs:423-516`）。
- 凭证：`repositories[*].username/password/token` 与 URL userinfo 始终拒绝（`manifest.rs:336-364`）；错误中不得回显凭证值。
- `toolchain.jux`：在 `Manifest::from_toml`/`load` 时针对根和 workspace toolchain 都检查（`manifest.rs:317-326,543-553`）；语法按 `JUX_VERSION_SYNTAX`（`manifest.rs:562`）：单版本（`0.9`/`0.9.0`）或逗号分隔的 `>=, <=, >, <, =, ^, ~` 子句；不满足返回明确错误。v1 文档冻结此语义与支持版本范围策略（不支持空格分隔 OR/通配符；若需支持必须在 v1 前确定）。
- 继承：保留 `workspace.dependencies` 对所有依赖段的复用（`workspace.rs:406-412`）、`toolchain.workspace` 仅当根 `[workspace.toolchain]` 存在时成功否则报错（`workspace.rs:398-405`）、缺失 workspace 依赖报错（418-423）；建议补文档与 `jux_manifest` 测试覆盖 `provided/runtime/test/annotation-processors` 从 workspace 继承的语义（现有测试 `manifest.rs:198-256` 应扩展）。

---

## 4. `jux metadata` 双版本过渡方案

### 4.1 阶段表（推荐默认；见决策 D4）

| 阶段 | 发布 | `--format-version` 默认 | 接受输入（`--format-version`） | `jux-project.json` 读取 | 行为 |
|---|---|---|---|---|---|
| Phase 0（当前） | 0.9.x | `0`（`metadata_cmd.rs:26`） | 仅 `0`（最近错误 `unsupported format version 1`，`metadata_cmd.rs:40-45`） | 仅 `schema_version = 0`（`model.rs:55-70`） | 现状；README `30` 声明实验性 |
| Phase 1（v1 实现落地，预发布） | 0.10/1.0-rc | `0`（保持） | `0` 或 `1` | `0` 或 `1` | v1 DTO/校验先合入；`--format-version 1` 显式启用；Maven/Gradle `test_compilation` 导出可在 `--sync` 下先实现；v0 投影确保 `--format-version 0` 输出字节级 shape 兼容（除时间/顺序外的字段一致） |
| Phase 2（1.0.0 冻结） | 1.0.0 | **`1`** | `0` 或 `1` | `0` 或 `1`（按 `schema_version` 分发） | 默认输出 v1；文档与 README 更新；显式 `0` 仍可用但标记 deprecated；`schema_version = 0` 的模型读取仍工作以兼容已提交的 `jux-project.json` 和旧工具 |
| Phase 3（1.x 弃用告警） | 1.1.0+ | `1` | `0` 或 `1` | `0` 或 `1` | 显式 `--format-version 0` 向 **stderr** 打印一次性 deprecation warning（绝不污染 stdout JSON）；推荐在 1.1.0 发布说明中宣告 v0 移除窗口 |
| Phase 4（2.0.0） | 2.0.0 | `1` | 仅 `1` | 仅 `1` | 移除 v0 投影/反序列化；`schema_version = 0` 报明确升级错误 |

> 阶段编号与具体版本号可由维护者调整；冻结的是“先加 opt-in v1 → 1.0 默认切 v1 且继续接受 v0 → 1.x 显式 v0 告警 → 2.0 移除”的顺序。

### 4.2 实现要点

1. **版本常量与分发**：在 `model.rs` 增加 `SCHEMA_VERSION_V1 = 1`；`ProjectModel::from_json_str` 先反序列化 `{schema_version, ...}` 头（复用 `model.rs:56-65` 模式）：
   - `0` -> 用 v0 兼容 DTO/默认字段读入（v1 新增字段取 `None`/空，随后 `validate()` 按 v0 约束，保持 `workspace_layout.rs:130-136` 的 legacy 行为直到 G3 实施完成或按版本区分）；
   - `1` -> 用 v1 DTO 读入并执行 v1 校验（包含新字段与路径规范化规则）；
   - 其他 -> `unsupported schema_version <n> (expected 0 or 1)`。
2. **v0 投影输出**：在 `metadata_cmd` 中根据 `args.format_version` 选择序列化：
   - `1` -> v1 DTO（完整字段）；
   - `0` -> 专用 `V0ProjectModel` 投影（字段与当前 `model.rs` 完全一致；`test_compilation` 仅输出 `generated_roots` + `ordered_classpath`；`language_level` 不输出 `compiler_options`；省略 v1 新增测试字段）。投影不得修改内存模型。
   - 对来自 Maven/Gradle sync 的 v1 模型导出 v0 投影时，`test_compilation` 建议置为 `None`（因为 v0 外部构建从未有测试视图，且 v0 消费者按 `build_system == Jux` 决定是否使用它）；决定与测试记录在 A 计划中。
3. **CLI 参数**：`MetadataArgs.format_version` 从 `default_value_t = SCHEMA_VERSION_V0` 改为阶段配置（Phase 2 起默认 1）；校验改为 `matches!(args.format_version, 0 | 1)`；错误消息在 Phase 1 列出支持版本；`--project` 读取时以模型自身的 `schema_version` 校验，不受 `--format-version` 影响（`metadata_cmd.rs:23-24,46-50`）。`--output` 同样按 `--format-version` 投影（当前直接写 `serde_json::to_writer_pretty`，52-58 行需改）。
4. **弃用提示**：仅在 Phase 3 后显式传 `0` 时写 stderr；`jux_project::ProjectModel::from_json_str` 读取 v0 不应自行打印警告（库 API 无 stdout 依赖），由 CLI 层控制。
5. **测试影响**：
   - `crates/jux_cli/tests/cli_project.rs:154-199`：当前断言 `--format-version 1` 失败与 `schema_version:1` 失败；Phase 1 起需改为分别测试 `0`（旧 shape）、`1`（新 shape）、混合投影/回读；`jux metadata` 默认断言也需按阶段更新；
   - 增加 v0 JSON fixture 读取测试、v1 JSON 读取测试、v0→v1 投影字段剥离测试、`#test` id/路径规范化测试（`jux_project/tests/project_v0_gates.rs` 保持只读或仅在新测试文件加入；本 spike 不改它）。

### 4.3 破坏面估计

- `crates/jux_project/src/model.rs`（版本常量、DTO/validate）、`crates/jux_project/src/workspace_layout.rs`（测试视图逻辑）、`maven_export.rs`/`gradle_export.rs`/`gradle_init.gradle`（导出器）；
- `crates/jux_cli/src/metadata_cmd.rs`、`crates/jux_cli/tests/cli_project.rs`、`jux_project` 各门禁测试、`docs/architecture/01-cli-and-manifest.md` §4.2、`README.md:30`；外部第三方 `jux-project.json` 生成器/消费者需按 v1 文档更新（Phase 2 默认切换时影响最大）。

---

## 5. Gradle 迁移可行性（`jux migrate --from gradle`）

### 5.1 方案对比

| 方案 | 做法 | 优点 | 风险/缺点 | 结论 |
|---|---|---|---|---|
| **A. 静态 Groovy/Kotlin DSL 解析** | 正则/轻量解析 `build.gradle(.kts)`、`settings.gradle(.kts)`、version catalog（`gradle/libs.versions.toml`） | 不执行构建脚本（安全）、毫秒级、离线可用；与现有 `discover_gradle` 静态启发式（`crates/jux_project/src/discover.rs:490+`）风格一致 | Gradle DSL 图灵完备，`plugins {}`、`apply from:`、convention plugins、属性插值、条件依赖、动态版本、多 project 评估、Kotlin DSL lambda 无法可靠静态求值；会大量误报/漏报，无法给出权威版本/classifier/BOM 映射 | 不适合作为迁移的权威来源；最多做“非信任/离线静态预估” |
| **B. 复用 `gradle_init.gradle` 导出模型 + `toml_edit` 生成** | 扩展 `juxExportProjectModel` 输出（评估后）解析插件/仓库/依赖/语言级别/源集；在 Rust 侧用 `jux_project::sync` 的模型与 Gradle API（`gradle_init.gradle` 增加依赖配置/仓库信息导出）生成 `jux.toml`，保留已有文件用 `toml_edit` | 与 `jux sync` 同一权威模型来源；天然处理插件应用后的真实 project/module、配置名字、BOM/platform、toolchain、语言级别；可报告未映射项（类似 Maven 迁移的 `unmapped_plugins`）；复用 `jux_maven`/`jux_project` 能力 | 会执行 Gradle 配置阶段（项目脚本任意代码），存在信任/安全与耗时问题；需用户显式确认（类似 `jux check --sync` 的信任模型 `README.md:28`）；需要扩展导出 JSON schema 与测试（真实 Gradle 9.9.4 门禁） | **推荐方案**（post-1.0 独立计划） |

### 5.2 方案 B 的产物映射（需在迁移计划中冻结的映射表）

| Gradle 源 | `jux.toml` 目标 | 备注 |
|---|---|---|
| `JavaPluginExtension` / toolchain languageVersion | `[toolchain] java/vendor`、`[compile] release` | 已有 `gradle_export` 读取 `compile.javaCompiler`/release（`gradle_init.gradle:69-78`） |
| `implementation` / `api` | `[dependencies]`（`api` 无独立语义；若需要暴露/编译分离，需先决定是否新增 `api-dependencies` 或记录为 unmapped） | 明确写进迁移报告，不静默丢语义 |
| `compileOnly` | `[provided-dependencies]`（语义近似 provided） | 检查是否与 provided 语义一致；差异记录 |
| `runtimeOnly` | `[runtime-dependencies]` | |
| `testImplementation` / `testRuntimeOnly` | `[test-dependencies]` | 测试作用域依赖 |
| `annotationProcessor` | `[annotation-processors]` | 与 Lombok 特殊语义（`jux.toml` 文档 154-155 行） |
| `platform(...)` / BOM | `[boms]` | 需要从 Gradle dependency constraints/platform 信息导出（当前 `gradle_init.gradle` 未导出依赖/仓库信息，需扩展） |
| `repositories { mavenCentral(); maven { url ... } }` | `[[repositories]]` | URL/`releases`/`snapshots`；凭证不得迁移 |
| custom source sets / `sourceSets { main/test { ... } }` | `[sources]` | 仅标准 main/test 能直接映射；自定义 source set 记录为 unmapped |
| 插件（Spring Boot、Shadow、Lombok、protobuf 等） | `unmapped_plugins` 报告 | 不尝试自动等价转换；提示人工决策 |
| version catalog / property / constraints | 解析后的具体版本写入 `jux.toml` | 保留原文件；迁移报告列出无法静态固定的动态版本 |

### 5.3 推荐结论（对应决策 D14）

- **`jux migrate --from gradle` 不属于 v1.0 协议冻结的阻塞项；建议 post-1.0 单独实施**，采用方案 B（`gradle_init.gradle` 权威导出 + Rust `toml_edit` 生成），而不是静态 DSL 解析。
- 前置条件（可在 pre-1.0 完成的部分）：先完成本 spike 的 Gradle `compileTestJava` 导出（G2/G3）并稳定 `jux-project.json` v1，再为迁移导出补充依赖/仓库/插件元数据；CLI 的 `Source` 枚举（`migrate_cmd.rs:13-17`）与 `jux_migrate` 模块（`lib.rs:1-8`）新增 Gradle 分支；新增真实 Gradle 9.9.4 门禁测试（`exporter_gates.rs` 风格）。
- 信任与安全：迁移需要运行 Gradle 配置阶段，应与 `jux sync` 一样要求显式 `--from gradle`/用户确认，默认不运行任意构建脚本；文档中明确说明。
- 风险与工作量：中高（新导出字段、配置名/变体/BOM 解析、插件未映射报告、Gradle 9.9.4/8.x 版本兼容、迁移测试）；但不阻塞 v1 协议冻结。

---

## 6. 开放维护者决策（含推荐默认与影响面）

> 以下每一项均给出推荐默认值；若维护者未另行否决，后续实施计划按推荐默认执行。

### D1：`TestCompilation` 字段形状与 `None`/`Some([])` 语义

- **问题**：是否按 §3.1.1 为 `TestCompilation` 增加 `language_level` 与三条新路径字段？`None` 是否表示“旧模型/继承/不完整”？
- **推荐默认**：采用 §3.1.1 diff；四个路径字段均为 `Option<Vec<SearchPathEntry>>`，`None` 按 §3.1.2 语义（classpath 空+incomplete；modulepath/upgrade 空；processor 继承 main）；`language_level: Option<LanguageLevel>`，`None` 继承模块；`Some([])` 是对权威空值的显式声明。
- **影响面**：中。`crates/jux_project/src/model.rs`、`workspace_layout.rs`、`native.rs`、`maven_export.rs`、`gradle_export.rs`、`gradle_init.gradle`；测试 `jux_project/tests/{project_v0_gates,exporter_gates,native_lock}.rs`、`jux_cli/tests/cli_check_gate.rs`；文档 01 §4.2。全部是内部/新字段，v0 由投影保持兼容。

### D2：路径 canonical 化、生成根匹配与 `#test` 约定

- **问题**：v1 JSON 中路径是否绝对化？`generated_roots` 与 `source_roots` 是否按规范化路径比较？是否禁止模块 id 以 `#test` 结尾？
- **推荐默认**：v1 生成端一律输出规范化绝对路径（Windows 使用平台原生路径或统一 `/`？推荐沿用 `PathBuf` 序列化，文档声明“规范化绝对路径”）；读取端对相对路径按 `workspace_root` 解析后再校验和比较；禁止 `id` 以 `#test` 结尾；测试视图 id 固定 `{id}#test`。保留当前 `workspace_layout.rs:146` 的绝对/相对兼容。
- **影响面**：中。路径校验/生成函数（maven/gradle/native/workspace_layout）、第三方 Bazel/Buck2 导出规则、文档示例；现有 v0 fixtures 如需绝对路径更新（可保持读取兼容）。

### D3：`docs/architecture/01-cli-and-manifest.md` §4.2 目标字段与 live 字段的对齐

- **问题**：文档中的 `jdks.major/jimage/ct_sym/src_zip`、`platform_api/spec_channel`、`augmentations` 是否进入 v1 JSON？
- **推荐默认**：v1 以 live 字段为基（`jdks.home/feature`；`language_level.release/source/target/compiler_options/extra_add_modules/boot_classpath`；模块 `name/output_dirs/ordered_upgrade_modulepath/ordered_processor_path/test_compilation`；顶层 `build_system`）；不加入 `augmentations`（由路径派生，`workspace_layout.rs:81,110-118`）与 JDK 派生路径；`platform_api/spec_channel` 保留为 `CompilationView` 内部派生、不进入 wire JSON。文档相应改写。
- **影响面**：低-中。仅文档/示例与可能的 JSON schema 校验；不改变 live 运行逻辑。

### D4：`jux metadata` 双版本默认切换与弃用时间表

- **问题**：`--format-version 1` 何时成为默认？`0` 何时告警/移除？
- **推荐默认**：按 §4.1：Phase 1 先提供 opt-in `--format-version 1`（默认仍 0）；1.0.0 起默认 `1` 并继续接受 `0`；1.x 对显式 `0` 打印 stderr 弃用告警；2.0.0 移除 v0。v0 输出通过投影 DTO 保持 shape 兼容。
- **影响面**：中。`metadata_cmd.rs`、`model.rs` 序列化层、`cli_project.rs`、README、docs、外部消费者。

### D5：Maven 导出从 `compile` 改为 `test-compile` 的接受度与失败策略

- **问题**：是否接受一次 `test-compile` 生命周期（编译测试源码、运行测试生成阶段插件）带来的耗时/副作用，以换取主+测试两套有序视图？
- **推荐默认**：接受；`maven_export` 使用 `test-compile` 并继续 `-B -X -fn -Dmaven.compiler.useIncrementalCompilation=false`；按 `(module, goal)` 解析；主视图成功、测试编译失败时保留主视图并把测试视图标为 partial/添加 `unresolved_build_configuration` gap；无测试源码产生空测试视图；不提供额外 CLI 开关（若后续需要 `--no-test`，post-1.0 再加）。在 exporter 门禁中记录耗时并在文档说明测试阶段副作用。
- **影响面**：中。`maven_export.rs` 解析/过滤/校验、`exporter_gates.rs`；同步/CI 行为；用户构建时间。

### D6：Gradle 测试视图导出与 Gradle 版本基线

- **问题**：`gradle_init.gradle` 是否扩展读取 `compileTestJava`？支持 Gradle 8 还是仅 9.9.4？
- **推荐默认**：扩展读取 `compileTestJava`/`test` source set（§3.1.4），确保不执行编译任务并保持 `exporter_gates` 的 no-compile 断言；版本基线保持 Gradle 9.9.4（`README.md:32`），新属性用 `try/catch` 记录 `errors`；若维护者要求 Gradle 8，先在 CI 加 8.x 门禁再承诺，不在 v1 隐含承诺。项目依赖用 `ProjectComponentIdentifier.projectPath` 映射到模块 `output_dirs.main`，处理普通 `java` 插件 jar 路径。
- **影响面**：中-高。`gradle_init.gradle`、`gradle_export.rs`、`exporter_gates.rs`、Gradle 支持矩阵文档。

### D7：生成根与完整性（completeness）策略

- **问题**：Gradle 导出时默认 APT 输出目录尚不存在，是否一律写 `generated_roots`？动态 source set 如何标 partial？
- **推荐默认**：导出器统一输出配置的生成根源（Maven debug `Source roots` 中除标准源根外的目录；Gradle `generatedSourceOutputDirectory` 路径），无论目录当前是否存在，并同步写入 `source_roots` 的 `Generated`（满足 `model.rs:102-113`）；不因不存在的生成目录添加 gap。对所有动态/不可求值 source set 继续按现有 `DynamicSources` gap（`gradle_export.rs` / 测试 `exporter_gates.rs:150-166`）标 partial；Maven 的 `config.other_args`/处理器缺失检查（`maven_export.rs:91-93`）按测试/主视图分别报告。
- **影响面**：中。`maven_export.rs`、`gradle_export.rs`、`completeness.rs`、导出器测试（包括 `exporter_gates.rs:145-175` 的 `Complete` 断言）。

### D8：`workspace_layout` 测试隔离泛化与未同步外部模块行为

- **问题**：是否对所有包含 `Test` 源根/`test_compilation` 的模块启用 `#test` 视图？缺少 `test_compilation` 的静态 Maven/Gradle 如何表现？
- **推荐默认**：采用 §3.1.5：`has_test = has_test_sources || module.test_compilation.is_some()`（不再限定 native）；非原生缺少 `test_compilation` 时仍分离测试根，但测试视图 `complete=false`、空路径、`Transitive`，并保留 `check --sync`/LSP 的 “test graph unavailable; run jux sync” 提示（现有位置 `check_cmd.rs:461-473`、`lsp_cmd.rs:121-134`）；原生 APT 生成根回退仅限 native；`main.source_visibility = Direct` 仅在权威路径图存在时启用（原生 lock 图或外部 `ordered_classpath.is_some()`）。确保生产 main 永远看不到 Test 根。
- **影响面**：中。`workspace_layout.rs`、`check_cmd.rs`/`lsp_cmd.rs` 提示、`cli_check_gate.rs`；静态 Maven/Gradle 默认 `jux check` 行为会从“测试源当主源检查”变为“测试视图不完整/提示 sync”，这是修复泄漏但属于可观察行为变化，需写入变更说明。

### D9：`source_visibility` 规则（Direct vs Transitive）

- **问题**：外部构建存在完整 `test_compilation.ordered_classpath` 时，主/测试视图是否都使用 `Direct` 依赖遍历？
- **推荐默认**：是。扩展 `workspace_layout.rs:162-164` 的判定为 `module.test_compilation.ordered_classpath.is_some()`（或 `model.build_system == Jux` 的等效权威性），测试视图按现有 184-197 行在有图时 `Direct`；缺少图的静态外部构建保持 `Transitive`；明确记录“路径列表存在 ⇒ 依赖图显式，允许 Direct”，与 `SourceVisibility` 文档（`jux_base/src/view.rs:7-15`）一致。
- **影响面**：低-中。`workspace_layout.rs`、Sema 模块解析测试（`jux_sema` 门禁）、Maven/Gradle 导出后的 IDE 结果。

### D10：`jux.lock` 严格未知键与 `manifest_hash` v2 冻结

- **问题**：`jux.lock` 是否对未知键严格拒绝？`manifest_hash` 是否修改任何输入？
- **推荐默认**：冻结 `jux-manifest-canonical-v2` 与现有 feed 清单（§3.2.3），v1 内不再变更；对 `Lockfile/LockPackage/LockArtifact/LockModule` 加 `#[serde(deny_unknown_fields)]`；`manifest-hash` 校验 `sha256:`+64 位小写 hex；任何未来变更必须提升 `version`（`version = 2` 被当前解析器拒绝，保持）。更新占位测试哈希（如 `manifest.rs:81` 使用 `sha256:abc` 的测试 fixture）为合法值或仅在使用真实锁的比较处校验。
- **影响面**：低-中。`lockfile.rs`、`jux_manifest`/`jux_resolver`/`jux_project` 测试；手工锁文件若带未知键会报错（属于预期严格化）。

### D11：多平台锁文件的未知平台回退与矩阵

- **问题**：`platform` 非空但当前 `os-arch` 不在映射中时，回退 baseline（当前行为 `lockfile.rs:135-137`）还是报错？
- **推荐默认**：保留 baseline 回退以保证向后兼容，但在 v1 文档中明确说明“baseline 视为所有未列出平台的默认，因此 solver 必须保证 baseline 对未列出平台可解析”；同时冻结六平台矩阵（§3.2.2）与 Maven classifier 映射，增加未知平台/六平台测试；如果未来需要严格平台限制，再通过新字段/version 2 引入。维护者可选择改报错（影响面：`lockfile.rs` + resolver 平台测试 + 跨平台支持文档）。
- **影响面**：低-中。`lockfile.rs::target_modules`、resolver 测试/CI。

### D12：`workspace.lint` / `workspace.fmt` 是否进入 v1 allowlist

- **问题**：文档已有 `[workspace.lint]`，`jux_lint`/迁移器也读取它，但 `WORKSPACE_KEYS`（`manifest.rs:406-413`）未放行；`workspace.fmt` 未被任何 live 代码读取。
- **推荐默认**：v1 将 `lint` 加入 `WORKSPACE_KEYS`（并验证 workspace 继承/合并语义与 `jux_lint` 现有读取顺序一致）；`workspace.fmt` 不加入 v1（在文档标注 defer post-1.0），保持 `[fmt]` root-only（`jux_fmt/src/options.rs:328-330`）；修正文档 `lint.select` 去掉 `performance`。
- **影响面**：低-中。`manifest.rs` allowlist 与测试（`manifest.rs:423-625`）、`jux_lint`/`jux_fmt`、迁移器、文档。

### D13：`toolchain.jux` 语义与 `compile.args` 校验

- **问题**：`toolchain.jux` 是否保持仅作为当前二进制的版本门禁？`compile.args` 的“白名单审计”承诺是否进入 v1？
- **推荐默认**：`toolchain.jux` 冻结为解析期版本门禁（`manifest.rs:543-585`），支持语法按 `JUX_VERSION_SYNTAX`；自动代理/下载匹配版本二进制明确为 post-1.0，文档 §1.2 标注。`compile.args` 在 v1 中定义为“按原顺序透传给 javac 的字符串数组（由执行层负责安全白名单/缓存键策略）”，不承诺 manifest 层白名单；文档 01 `130` 行改为现状描述 + 后续计划。若安全要求必须在 v1 前强制白名单，需单独决策并在 `jux_build`/`jux_javacd` 实施（影响面升高）。
- **影响面**：低（文档/语义冻结）到中（若实施白名单，涉及 `jux_build`、`jux_javacd`、缓存键测试）。

### D14：`jux migrate --from gradle` 的时间点与信任模型

- **问题**：Gradle 迁移是否必须在 v1.0 前交付？是否接受运行 Gradle 配置阶段？
- **推荐默认**：post-1.0 独立计划；采用方案 B（`gradle_init.gradle` 导出 + `toml_edit` 生成），显式 `--from gradle` 时告知会运行 Gradle 配置（信任模型与 `jux sync` 对齐），先完成测试视图导出与 v1 模型冻结，再扩展迁移元数据导出；不采用静态 DSL 解析作为权威来源。影响面：新 `jux_migrate` 模块/CLI 分支/真实 Gradle 门禁/文档；不阻塞 v1。
- **影响面**：中-高（若 pre-1.0 交付）；post-1.0 则不影响 v1 时间线。

---

## 7. 后续实施顺序（建议交给后续执行计划）

> 本 spike 不改生产代码；以下按依赖关系拆成可独立验证的计划。

### Plan A1：`jux-project.json` v1 结构、校验与双版本基础设施（不默认切换）

1. `model.rs`：增加 `SCHEMA_VERSION_V1`、§3.1.1 字段、路径规范化/扩展校验、`#test` id 规则；实现 v0/v1 版本分发与 v0 投影 DTO；保持 v0 读取/输出兼容。
2. `metadata_cmd.rs`：接受 `--format-version 0|1`（可先默认 0），按版本投影输出；更新 `cli_project.rs` 测试（旧断言替换为双版本测试）。
3. 更新 `docs/architecture/01-cli-and-manifest.md` §4.2 与实际一致（含 `build_system`、`test_compilation`、live 字段）。
4. 测试：`cargo test --locked -p jux_project -p jux_manifest`；`cargo test --locked -p jux_cli --test cli_project --test cli_check_gate`。

### Plan A2：外部构建测试编译视图导出与隔离（依赖 A1，目标 G2/G3）

1. `worker`：`workspace_layout.rs` 泛化 `has_test`、测试视图路径/语言字段、`compiler_options` 接线；`native.rs` v1 导出测试字段（保持原生回归）；`completeness`/checks 对齐。
2. Maven：`maven_export.rs` 改用 `test-compile`、goal-aware 解析、测试视图填充、生成根归类、路径自引用过滤、失败分级；扩展 `exporter_gates.rs` 真实 Maven 测试（包括 `maven.compiler.testRelease`、JUnit test-scope 依赖、模块化 `--patch-module/--add-reads`，按条件跳过依赖工具可用性）。
3. Gradle：`gradle_init.gradle` 扩展 `compileTestJava`/`test` source set/project 依赖映射/生成目录/args；`gradle_export.rs` 扩展 DTO/应用逻辑；扩展 `exporter_gates.rs`（无编译断言、测试视图 release/参数/项目依赖）。
4. 下游语义：`compilation_view` 透传 `compiler_options`；Sema/HIR 增加 `--add-reads` 与测试 patch 语义（按 `bytecode.rs:381-421`、`checks.rs:212-220` 扩展）；补 `cli_check_gate.rs` 测试（生产 main 不可见 test 源码/测试依赖，test 视图可见）。
5. 验证：`cargo test --locked -p jux_project`；`cargo test --locked -p jux_cli --test cli_project --test cli_check_gate`；`cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`（真实 Gradle/Maven 门禁需本机工具）。

### Plan B：协议冻结公告与默认切换（依赖 A1/A2 与决策批准）

1. `jux metadata` Phase 2：默认 `--format-version` 切到 1；`README.md:30` 更新（v1 稳定、v0 deprecated）；`docs/ROADMAP.md:302` 标记完成；文档 01 §2/§3.2/§4.2 全量对齐。
2. `jux.lock`：加 `deny_unknown_fields`、`manifest-hash` 格式校验、平台/旧锁/未知键测试；更新文档 §3.2（含 `platform` 合法 TOML 示例与 `manifest_hash` v2 算法说明）。
3. `jux.toml`：按 D12/D13 更新 `WORKSPACE_KEYS`、文档示例、`toolchain.jux` 说明、`compile.args` 说明；补齐剩余字段文档。
4. 验证：计划命令表全部（`cargo test --locked -p jux_project -p jux_manifest`、`cargo test --locked -p jux_cli --test cli_project --test cli_check_gate`、clippy、rustdoc）以及 Windows 构建门禁（`cargo xwin check/build ...`，按仓库 CI 口径）。

### Plan C（post-1.0）：Gradle 迁移

- 按 §5 方案 B 实施，不在 v1 之前阻塞。

---

## 8. 验证记录与参考索引

### 8.1 本 spike 实际执行过的验证（隔离工作树，只读源代码）

1. **Drift check**：`git diff --stat 0282442..HEAD -- crates/jux_project/src/model.rs crates/jux_project/src/workspace_layout.rs crates/jux_project/src/maven_export.rs crates/jux_project/src/gradle_export.rs crates/jux_manifest/src/` → 空输出（exit 0）。`workspace_layout.rs:130-138` 等计划引用与 live 一致。
2. **Maven 探针**（临时目录，未改仓库）：Maven 3.10.2 + `maven-compiler-plugin:3.13.0` + JDK 25；`mvn -B -X -fn -Dmaven.compiler.useIncrementalCompilation=false test-compile`：
   - 观察 `compile` 与 `testCompile` 两个 mojo 同次执行；
   - 主/测试 `Classpath`、`Modulepath`、`Source roots`、`Command line options`、`testRelease`、test-scoped JUnit 类路径、模块化 `--patch-module`/`--add-reads`（细节见 §2.2.2）。
3. **Gradle 探针**（临时目录，未改仓库）：Gradle 9.9.4 + JDK 25；只读 init-script 探测任务：
   - 确认 `compileTestJava` 是 `JavaCompile`，可读 `options.generatedSourceOutputDirectory`、`options.compilerArgs`、`options.release`、`sourceCompatibility/targetCompatibility`、`options.annotationProcessorPath`、`javaCompiler`、`sourceSets.test`、`compileClasspath` 顺序；
   - 确认探测未生成 `build/classes/...class`；
   - 确认普通 `java` 项目依赖在 test compile classpath 以 `build/libs/*.jar` 路径出现但具有 `ProjectComponentIdentifier.projectPath`，`java-library` 以 classes 目录出现（细节见 §2.2.3）。
4. **Gradle 8 说明**：本机无 Gradle 8（仅 9.9.4）；计划 STOP 条件中的“跨 Gradle 8 vs 9.9.4 歧义”通过明确当前支持基线为 9.9.4（`README.md:32`、`exporter_gates.rs`）并列为 D6 处理；未臆测 Gradle 8 API。

### 8.2 Live 代码引用索引

| 主题 | 文件:行 |
|---|---|
| `SCHEMA_VERSION_V0` / `ProjectModel` | `crates/jux_project/src/model.rs:10-48` |
| `ProjectModel::from_json_str` / `validate` | `crates/jux_project/src/model.rs:50-168` |
| `ModuleModel` / `TestCompilation` / `LanguageLevel` / `SearchPathEntry` | `crates/jux_project/src/model.rs:228-362` |
| `workspace_layout::compilation_view` / `module_layout` | `crates/jux_project/src/workspace_layout.rs:35-204` |
| 原生 `test_compilation` 生成与 lock 恢复 | `crates/jux_project/src/native.rs:54-61,99-102,114-156` |
| Maven export 命令/解析/映射 | `crates/jux_project/src/maven_export.rs:20-110,180-220,255-396` |
| Gradle export / init script | `crates/jux_project/src/gradle_export.rs:24-265`；`crates/jux_project/src/gradle_init.gradle:7-84` |
| Gradle/Maven exporter 门禁 | `crates/jux_project/tests/exporter_gates.rs:1-380`（关键 no-compile 断言 168-174） |
| Lockfile 结构/解析/排序 | `crates/jux_manifest/src/lockfile.rs:9-190` |
| Manifest 严格校验/版本门禁 | `crates/jux_manifest/src/manifest.rs:311-328,336-488,543-585` |
| `manifest_hash` canonical v2 | `crates/jux_manifest/src/workspace.rs:163-185,285-354` |
| Workspace 继承 | `crates/jux_manifest/src/workspace.rs:392-435` |
| Resolver 平台矩阵/合并/锁恢复 | `crates/jux_resolver/src/solver.rs:990-1015,1205-1271,1298-1343` |
| 锁引用语法与 CAS 验证 | `crates/jux_resolver/src/graph.rs:36-75,285-330` |
| Maven 平台属性映射 | `crates/jux_maven/src/pom.rs:714-734` |
| `jux metadata` CLI 版本参数 | `crates/jux_cli/src/metadata_cmd.rs:17-59` |
| `jux check` / `jux lsp` 测试视图消费 | `crates/jux_cli/src/check_cmd.rs:442-474`；`crates/jux_cli/src/lsp_cmd.rs:46-134` |
| `CompilationView` / 下游选项消费 | `crates/jux_base/src/view.rs:17-57`；`crates/jux_hir/src/bytecode.rs:381-421`；`crates/jux_sema/src/checks.rs:212-220` |
| `jux_migrate` / CLI migrate | `crates/jux_migrate/src/lib.rs:1-8,60-100`；`crates/jux_cli/src/migrate_cmd.rs:13-46` |
| 文档契约 | `docs/architecture/00-core-contracts.md`（Contract 1）；`docs/architecture/01-cli-and-manifest.md:107-215,227-274,278-369`；`README.md:28-32`；`docs/ROADMAP.md:302` |
