# 从 Maven 迁移

`jux migrate --from maven` 把一个 Maven 项目（单模块或 Reactor）转换为原生 jux 清单：在项目根与各模块生成或合并 `jux.toml`，保留已有配置与注释，并报告无法自动转换的 Maven 插件与资源配置。

## 迁移命令

```sh
jux migrate --from maven --dry-run
jux migrate --from maven
```

- 默认读取当前目录下的 `pom.xml`；也可以显式传入路径：`jux migrate --from maven path/to/pom.xml`。
- `--dry-run`：把拟议的所有清单内容打印到 stdout（多文件时以 `# <path>` 分隔），不修改任何文件；stderr 仍会列出无法迁移的项。
- 不带 `--dry-run`：在项目锁协议下写入清单。写入前会检查文件在迁移期间未被修改，并按安全替换/创建语义发布；已有的 `jux.toml` 中已存在的键与注释会被保留（迁移只补全缺失配置，不覆盖用户已有设置）。
- `--editorconfig` 与 `--output` 仅适用于 Checkstyle 迁移；用于 `--from maven` 会报错。
- 无法解析的 POM/属性、重复的 Reactor 坐标、不支持的 scope（如 `system`）、含凭据的仓库 URL 等会报错并中止；无法转换的插件、资源过滤与条件 profile 会以 `not migrated: ...` 输出到 stderr。

## 转换内容

### 项目结构与 Workspace

- 跟随本地相对路径的 `<parent>` 解析有效 POM；根清单总会补全 `[workspace]` 与 `resolver = "maven-compat"`，并跳过非根的 `packaging = pom` 聚合模块。`members` 仅在 Reactor 项目（或成员列表非空）时写入：单模块项目省略该键，不再写 `members = []`；用户已有的键不会被删除。Reactor 成员按 Maven 模块顺序写入，对迁移产物重复执行迁移结果保持稳定。
- 单模块项目在根清单写入 `[package]` 与 `[compile]`；Reactor 根若声明共享的 toolchain、BOM 或依赖管理，会写入 `[workspace.toolchain]`、`[workspace.boms]` 与 `[workspace.dependencies]`。
- 每个可构建模块写入 `[package]`：`group`、`name`（artifactId）、`version`、`description` 与 `license`（来自 `<licenses>` 的第一个名称）。
- Reactor 内的本地模块依赖在版本一致时转换为 `path = "..."` 相对路径。

### 工具链与编译选项

- 若声明了 `maven-toolchains-plugin` 且其 JDK 版本是具体数字（不是范围或复杂匹配表达式），迁移为 `[toolchain]` 的 `java` 与 `vendor`。
- `[compile]` 读取 `maven.compiler.release`、`maven.compiler.source`、`maven.compiler.target`、`project.build.sourceEncoding`，以及 `maven-compiler-plugin` 配置中的 `release`、`source`、`target`、`encoding`、`parameters` 与 `compilerArgs`（按声明顺序原样写入 `args`）。
- `maven-compiler-plugin` 的 `<annotationProcessorPaths>` 会映射到 `[annotation-processors]`。
- 与 `javac` 语义一致：若同时存在 `release` 与 `source`/`target`，在迁移时按 Maven 编译器插件的规则保留 `release`、省略 `source`/`target`（已有的 `[compile]` 用户设置优先）。

### 依赖、BOM 与仓库

- Maven scope 映射：

| Maven scope | jux 清单表 |
| :--- | :--- |
| `compile`（默认） | `[dependencies]` |
| `provided` | `[provided-dependencies]` |
| `runtime` | `[runtime-dependencies]` |
| `test` | `[test-dependencies]` |

  其它 scope（如 `system`）会报错中止。同一模块中相同坐标在同一 scope 出现多次也会报错。

- `org.projectlombok:lombok` 在 compile/provided 作用域下还会自动加入 `[annotation-processors]`。
- 保留 `classifier`、`type`（非 `jar` 时映射为 `ext`）、`optional` 与 `exclusions`（`group:artifact` 字符串）；版本来自依赖声明或 `<dependencyManagement>`。
- `<dependencyManagement>` 中的 BOM `import`（`type = pom`、`scope = import`）映射为 `[boms]` / `[workspace.boms]`；其它受管依赖在 Reactor 根写入 `[workspace.dependencies]` 作为共享约束。
- 读取各模块及父 POM 的 `<repositories>` 生成 `[[repositories]]`（`id`、`url`、`releases`、`snapshots`）；若 URL 中携带凭据会报错中止。POM 中不迁移凭据；jux 在运行时从环境变量 `JUX_REPO_<ID>_*`、`$JUX_CONFIG_HOME/credentials.toml` 或只读回退的 `~/.m2/settings.xml` 获取凭据。

### 源码与资源目录

- `<sourceDirectory>` / `<testSourceDirectory>`（含父 POM 与属性插值）映射为 `[sources].main` / `test`。
- 没有过滤或路径重映射的普通资源目录（`plain_copy`）会写入 `[sources].resources` / `test-resources`；**带 `<filtering>`、`<targetPath>` 或自定义 includes/excludes 的资源目录不会被迁移**，会以 `not migrated: configured resources directory ...` 报告，需要手工处理。

## 无法自动迁移的内容

迁移会向 stderr 报告以下内容，需人工审查：

- **除 `maven-compiler-plugin` 之外的 Maven 插件**：每个插件报告为 `not migrated: group:artifact (pom 路径)`，包括 `maven-toolchains-plugin`（其具体数字 JDK 版本仍会被读取并写入 `[toolchain]`，但插件本身不会迁移）、打包/重打包（如 Spring Boot repackage、Shade、Assembly）、代码生成（protobuf、OpenAPI、ANTLR 等）、资源处理与部署插件；`maven-compiler-plugin` 的 `<executions>` 或未识别配置也会被报告。jux 只替代编译与 JUnit 测试执行，不执行 Maven 生命周期插件。
- **带过滤规则或路径重映射的资源目录**：需要手工判断如何在 jux 中处理或继续由外部工具生成。
- **依赖条件 profile**：受 profile 激活条件影响的依赖选择会报告 `module <coord>: profile <id> in <owner>: host-specific dependency selection; review selections on other targets`。迁移只按当前主机展开有效 POM，其他目标平台或激活条件的依赖选择需要人工检查（jux 的锁文件仍会记录六个平台的解析结果）。
- **`maven-toolchains-plugin` 的表达式/范围**：不是纯数字的版本要求不会写入 `[toolchain]`，请手工设置具体的 `java` 版本或选择器。
- **发布产物形态**：jux 的 `jux pack` 生成确定性 thin JAR，不执行 Maven 的 war/uber-jar/shading 打包流程。

## 使用 MavenCompat 解析器

迁移默认在根清单写入以下配置（单模块项目省略 `members`；Reactor 项目还会按 Maven 模块顺序写入 `members`）：

```toml
[workspace]
resolver = "maven-compat"
```

`maven-compat` 解析模式为对齐 Maven 的依赖调解规则而设计：

- 只读取 POM，**忽略 Gradle `.module` 元数据**；
- 按 Maven 的 scope 与 exclusions 规则展开依赖图；
- 采用广度优先的“最近定义优先”（nearest-definition-first）与声明顺序进行版本调解。

解析器支持 Effective POM 的 `<parent>`、BOM `import`、属性插值、`<relocation>`、`<exclusions>` 与 OS/架构 Profile，并会按当前主机选择依赖。若你更喜欢约束求解语义，可在审查后把 `resolver` 改为 `"pubgrub"`；对从 Maven 迁移的项目建议先用 `maven-compat` 保证行为一致。

`jux x` 运行 Maven 应用时也可选择同一规则：

```sh
jux x --resolver maven-compat group:artifact:version
```

## 迁移后的验证流程

```sh
jux migrate --from maven --dry-run
jux migrate --from maven
# 检查 stderr 的 not migrated 列表与 git diff
jux lock
jux tree --scope runtime
jux build --locked
jux test --locked --format json
```

建议按以下顺序核对：

1. **依赖图**：用 `jux tree --scope compile|runtime|test-compile|test-runtime|processor` 与 Maven 的依赖树对比；跨平台依赖选择在 `jux.lock` 中按六平台矩阵记录，见 [`jux.lock` v1 规范](../reference/jux-lock-v1.md)。
2. **构建与资源**：确认资源目录、生成源码与编译选项。对于代码生成插件，继续使用外部工具生成到 `[sources]` 或 `[sources].main` 中配置的目录，或先把生成物放入源码根。
3. **测试**：`jux test` 使用内嵌 JUnit Platform 启动器而非 Surefire/Failsafe 插件，默认每次真实执行；只有 `[test].pure = true` 且显式 `--cache` 才复用通过结果。请核对发现的测试与调用次数（含参数化与动态测试）是否与原 Maven 构建一致，并检查依赖测试插件特性的场景。
4. **原生项目检查**：`jux check --fmt` 可以直接在迁移后的项目上运行；若仍存在问题，也可以先保留 Maven 构建，仅使用 `jux fmt`、`jux lint` 与 `jux check` 做增量接入。

## 相关链接

- 原生构建与测试：[构建与测试](../guides/build-and-test.md)
- 清单与锁文件规范：[`jux.toml` v1 规范](../reference/jux-toml-v1.md)、[`jux.lock` v1 规范](../reference/jux-lock-v1.md)
- 检查外部构建导出的视图：[Gradle 互操作](gradle-interop.md) 与 [`jux-project.json` v1 规范](../reference/jux-project-json-v1.md)
