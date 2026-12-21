# Gradle 互操作

jux 可以在**不替代 Gradle 构建**的前提下消费 Gradle 项目的 Java 编译视图：格式化、Lint、语义检查、`jux explain` 与 `jux lsp` 都能直接用于 Gradle 仓库；需要权威的依赖顺序与模块路径时，使用 `jux metadata --sync`、`jux check --sync`、`jux explain --sync`（或语言服务器的 `jux.syncProject` / `--auto-sync`）运行 Gradle 导出编译模型。注意：`jux sync` 子命令只面向原生 `jux.toml` 项目（按 `jux.lock` 填充缓存），不会为 Gradle 项目启动 Gradle。

## 静态发现与显式同步

默认情况下（不带 `--sync`），jux 对 Gradle 项目做纯静态发现：读取 `build.gradle(.kts)`、`settings.gradle(.kts)` 等文件，推断模块、源码根与部分依赖信息。静态发现**不会执行 Gradle**，因此：

- 外部依赖、动态 source set 或插件贡献的源码根可能不完整；
- 模型会被标记为 `partial`，并在 `gaps` 中说明缺口（例如 `Gradle source-root expression could not be verified`）；
- `jux explain` / `jux lsp` 会显示这些缺口，`jux check` 会提示 `note: partial project model: ...`。

需要权威模型时显式同步：

```sh
jux metadata --sync --output jux-project.json
jux explain com.example.Foo --sync
jux check --sync
jux lsp --auto-sync
```

**信任边界**：同步会启动 Gradle 并执行项目的构建配置脚本（`build.gradle(.kts)` 等属于任意代码）。只应在信任的项目上运行 `jux check --sync`、`jux explain --sync`、`jux metadata --sync` 或语言服务器的 `jux.syncProject` / `--auto-sync`。默认的静态发现与 `jux fmt` / `jux lint` 不执行这些脚本；原生锁文件同步命令 `jux sync` 也不会为 Gradle 项目执行脚本。

## 只读导出机制

`jux check --sync` / `jux metadata --sync` / `jux explain --sync` 对 Gradle 项目的导出流程：

1. 优先使用项目根目录的 `gradlew`（Windows 上为 `gradlew.bat`），否则使用 `PATH` 中的 `gradle`；
2. 使用 jux 内置的临时 init script 运行任务 `juxExportProjectModel`：

   ```text
   gradle --no-daemon --console=plain -q \
     --init-script <temp>/init.gradle \
     juxExportProjectModel -PjuxExportOut=<temp>/model.json
   ```

3. init script 在 `gradle.projectsEvaluated` 阶段**只读取已配置的项目模型**，不触发任何编译或测试任务（导出后不会生成 `build/classes/...` 类文件）；
4. jux 读取导出的 JSON，把各模块的类路径、模块路径、处理器路径、语言级别、源码根与输出目录填入 `ProjectModel`，随后重新执行静态完整性审计（例如动态 `srcDir`、代码生成插件与生成目录的缺口）。

导出内容：

- 模块身份：Gradle project path、名称、根目录；
- 源码与输出：主/测试源码目录、主/测试输出目录；
- 编译参数：`compileJava`（以及在 v1 协议下的 `compileTestJava`）的 `--release`、`sourceCompatibility`/`targetCompatibility`、`compilerArgs`、`--add-modules` 等；v1 协议保留 `--patch-module`、`--add-reads`、`--add-exports`、`--enable-preview`、`-encoding` 等非结构化编译选项到 `compiler_options`；
- 有序搜索路径：`classpath.files` 的编译器顺序、`options.annotationProcessorPath`、模块路径与升级模块路径；
- 项目依赖映射：通过 `ProjectComponentIdentifier.projectPath` 把依赖项目映射到对应 Workspace 模块的 `ModuleOutput`，包括使用普通 `java` 插件、依赖文件尚未构建为 JAR 的情况；
- 生成源码输出目录：`options.generatedSourceOutputDirectory`（即便目录当前不存在也会记录为生成源根）；
- toolchain：`javaCompiler` 的主目录会被登记为模型中的 JDK，并用于选择 `JAVA_HOME`。

在 v1 协议下，导出器同时填充 `test_compilation` 测试视图：测试源根、测试语言级别（含模块化测试自动产生的 `--patch-module` / `--add-reads`）、测试类路径与处理器路径、测试生成根。生产主视图与测试视图隔离，生产视图永远不会看到测试源码或测试作用域依赖。字段级规范见 [`jux-project.json` v1 规范](../reference/jux-project-json-v1.md)。

## 版本基线

- **Gradle 9.9.4** 是完整门禁的验证基线（仓库 CI 固定该版本）。请优先使用项目自身的 Gradle Wrapper 固定版本，或在环境中安装 9.9.4。
- 导出器对 `compileJava` / `compileTestJava` 的较新属性采用安全探测（`try/catch`），属性缺失或读取失败会记录到 `gaps`，而不是静默生成错误模型。
- Gradle 8 未纳入当前验证基线。若你的项目必须使用 Gradle 8，请先在 CI 中验证导出结果，并关注模型是否出现额外缺口。
- 导出需要本机可用的 Java 运行时来启动 Gradle；jux 会按选中的 toolchain 设置 `JAVA_HOME`。

## 部分模型（Partial Model）

Gradle 的构建脚本是图灵完备的，无法保证任意配置都能被可靠导出。jux 的原则是**诚实地报告缺口**，而不是输出看似完整实则残缺的模型：

- `completeness.status` 变为 `"partial"`，并在 `gaps` 中记录每条缺口（`module_id`、`source`、`detail`、`kind`）；
- 常见缺口类型：动态 `srcDir` 表达式无法静态求值、`protobuf` / `openapiGenerator` / `antlr` 等可能生成源码根的插件特性、导出脚本捕获到的属性访问错误、多个 Java 输出目录无法表示为单一 `output_dirs`、未知或未表示的编译器参数；
- 静态发现阶段与导出后的静态审计分开进行：先拒绝无法读取或格式错误的构建描述，再在导出后根据权威模块与源码根重新审计；两次审计不可互换；
- `jux explain` 的 TTY 与 JSON 输出都会展示缺口；`jux lsp` 在状态栏显示模型缺口；
- **`ModelCompleteness::Partial` 会阻止全局重命名**：即使已知文件都已索引，只要模型不完整，`rename` 也会被拒绝，避免漏改生成源码或其他未纳入模型的代码。

查看完整性与缺口：

```sh
jux metadata --sync --format-version 1 | jq '.completeness'
```

## Gradle 迁移（`jux migrate --from gradle`）推迟到 post-1.0

jux 1.0 **不提供** `jux migrate --from gradle`；`jux migrate --from` 目前接受 `checkstyle` 与 `maven` 两种来源。

推迟的原因与规划：

- Gradle DSL 图灵完备，静态解析（正则/Groovy/Kotlin 轻量解析、version catalog 等）无法可靠还原插件应用后的真实依赖、变体、BOM 与 source set，容易产生错误迁移结果；
- 规划中的方案复用现有 `--sync` 的权威导出路径：扩展 `gradle_init.gradle` 输出依赖配置、仓库与插件元数据，由 Rust 侧用 `toml_edit` 生成并合并 `jux.toml`；该方案需要执行 Gradle 配置阶段，因此必须像 `--sync` 一样要求显式 `--from gradle` 的信任确认；
- 在 Gradle 迁移实现前，先稳定 v1 的 `jux-project.json`（特别是 `test_compilation` 测试视图）是前置条件。

在 post-1.0 交付前，推荐的工作方式：

- 继续用 Gradle 构建；用 `jux fmt`、`jux lint`、`jux check`、`jux explain`、`jux lsp` 提升开发与检查体验；
- 需要可复现的原生构建时，用 `jux migrate --from maven` 迁移 Maven 项目，或按 [`jux.toml` v1 规范](../reference/jux-toml-v1.md)手工编写原生清单；
- 自定义构建系统（Bazel/Buck2 等）可以导出 `jux-project.json` 直接接入 jux 的检查与语言服务能力，见 [`jux-project.json` v1 规范](../reference/jux-project-json-v1.md)。

## 限制与注意事项

- `--sync` 模型导出只读取编译视图，不执行 Gradle 的构建、打包、测试或代码生成任务；`jux pack` 只生成 thin JAR，不替代 Gradle 的打包/发布流程。
- 导出期间 Gradle 以 `--no-daemon` 运行，且只运行只读导出任务；导出不会写入 `build/classes`。
- 使用 `jux check --sync` 会先执行导出，再检查源码；如果构建脚本执行失败，命令以退出码 `2` 结束并把 Gradle 错误作为工具错误报告。
- 生成源码根会被记录进 `source_roots`（`kind = "generated"`），即使导出时目录尚不存在；构建前需要由 Gradle 或外部工具生成。
- 对 Gradle 项目，推荐把以下内容加入本地或 CI 流程：

```sh
jux metadata --sync --output jux-project.json
jux check --project jux-project.json --fmt
jux fmt --check src/main/java src/test/java
```

更多说明：

- 架构与协议：[`jux-project.json` v1 规范](../reference/jux-project-json-v1.md)
- 编辑器接入：[LSP 与编辑器](../guides/lsp-and-editors.md)
- 从 Maven 迁移：[从 Maven 迁移](from-maven.md)
