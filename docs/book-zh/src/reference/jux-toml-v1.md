# `jux.toml` v1 规范

`jux.toml` 是 jux 原生项目的声明式清单（Single Source of Truth），覆盖单项目与多模块 Workspace。v1 规范在 jux 1.0 冻结：解析不执行任意代码、严格拒绝未知键、凭证绝不进入清单。`jux.toml` 只声明配置；所有路径（除特别说明）相对于声明它的模块根目录，列表字段一旦显式给出就整体替换默认列表，不与默认值追加合并。

## 解析与严格校验

- 顶层只允许以下键：

  `package`、`workspace`、`toolchain`、`compile`、`sources`、`dependencies`、`provided-dependencies`、`runtime-dependencies`、`test-dependencies`、`boms`、`annotation-processors`、`test`、`tasks`、`repositories`、`fmt`、`lint`。

- 各结构表（`package`、`toolchain`、`compile`、`sources`、`test`、`tasks.*`、`repositories`、`workspace` 及所有依赖表）执行严格白名单校验；未知键报错 `...: unknown manifest key`。
- `[fmt]` 与 `[lint]` 在顶层必须是表。`[lint]` 的内容由 `jux_lint` 解析并严格拒绝未知键；`[fmt]` 由格式化工具校验，遇到未知键会报错。清单层将二者视为工具自有配置（不递归校验其内容）。拒绝 `[workspace.fmt]` 时会在未知键错误后追加 `hint: use top-level [fmt] or .editorconfig`。
- 项目被静态发现识别为原生项目或 Workspace 的条件：存在 `[package]` 表，或存在包含 `members` 键的 `[workspace]` 表（`has_project_or_workspace_manifest`）；Workspace 根清单可以同时声明 `[package]`（根目录自身也是模块）。
- Workspace 内所有模块 ID（`group:name`，省略 `group` 时为 `name`）必须唯一。
- `repositories` 中拒绝 `username`、`password`、`token` 键及 URL 中的 `user:pass@host` userinfo；错误消息不会回显凭证。

## `[package]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `group` | 字符串 | 无 | Maven group；模块 ID 为 `group:name`，省略时为 `name`。 |
| `name` | 字符串 | 无 | 模块名；加载项目或 Workspace 成员时必须非空。 |
| `version` | 字符串 | 无 | 包版本元数据（`jux pack` 文件名使用，缺省按 `0.0.0`）。 |
| `description` | 字符串 | 无 | 人类可读描述。 |
| `license` | 字符串 | 无 | SPDX 许可证表达式。 |
| `main` | 字符串 | 无 | 默认主类；`jux run` 与 `jux pack` 使用。 |

## `[toolchain]` 与 `[workspace.toolchain]`

`toolchain` 支持字符串简写（如 `toolchain = "temurin-21"`）或表形式：

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `java`（别名 `jdk`、`version`） | 字符串 | 无 | JDK 版本/规格选择器，如 `"21"`、`"temurin-21"`、`"29-ea"`。同一时刻最多指定一个别名。 |
| `vendor` | 字符串 | 无 | 发行商偏好：`temurin`、`corretto`、`zulu`、`graalvm`、`openjdk`；`any` 表示不限制。 |
| `preview` | 布尔 | `false` | 请求 EA 通道（选择器未含 `-ea` 时追加），并在编译与运行脚本时启用 `--enable-preview`。 |
| `jux` | 字符串 | 无 | 运行项目所需的 jux 版本约束；在清单**解析阶段**校验。 |
| `workspace` | 布尔 | `false` | 仅用于 Workspace 成员：为 `true` 时继承根清单的 `[workspace.toolchain]`；根未声明工具链时报错。 |

`workspace = true` 会用共享工具链整体替换成员自己的 `[toolchain]`。

### `toolchain.jux` 版本约束

`toolchain.jux` 与 `workspace.toolchain.jux` 在 `Manifest::from_toml` / `load` 期间针对当前运行的 `jux` 版本检查，v1 **仅作为解析期版本门禁**，不会自动下载或代理到其它 jux 版本（透明代理属于 post-1.0 功能）。

语法：

- 可包含逗号分隔的多个子句，全部满足才通过；每个子句可带 `>=`、`<=`、`>`、`<`、`=`、`^`、`~`，或省略操作符；
- 版本号只接受 1–3 段十进制数字（如 `1.0`、`1.0.0`），不接受通配符 `x`、预发布后缀或第四段；
- 省略操作符与 `^` 采用 caret 语义：`1.0` 等价于 `>=1.0.0, <2.0.0`；`0.0.3` 等价于 `>=0.0.3, <0.0.4`；`1.2` 等价于 `>=1.2.0, <2.0.0`；
- `~`：1 段时允许到下一个 major（`~1` 即 `>=1.0.0, <2.0.0`），否则到下一个 minor（`~1.0.0` 即 `>=1.0.0, <1.1.0`）；
- `=`：3 段精确匹配；2 段匹配同一 major.minor（`=1.0` 匹配 `1.0.x`）；1 段匹配同一 major；
- 约束不满足或语法非法时返回 `toolchain.jux` / `workspace.toolchain.jux` 诊断。

```toml
[toolchain]
java = "21"
vendor = "temurin"
preview = false
jux = ">=1.0, <2.0"

[workspace.toolchain]
jux = "^1.0"
java = "21"
```

## `[compile]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `release` | 字符串 | 无 | 传给 `javac` 的 `--release`。 |
| `source` | 字符串 | 无 | 传给 `javac` 的 `-source`。 |
| `target` | 字符串 | 无 | 传给 `javac` 的 `-target`。 |
| `encoding` | 字符串 | `"UTF-8"` | 源码编码，传给 `-encoding`。 |
| `parameters` | 布尔 | `false` | 为 `true` 时追加 `-parameters`。 |
| `args` | 字符串数组 | `[]` | **按原顺序透传**给 `javac` 的额外参数。 |

- **`compile.args` 语义（v1 冻结）**：清单层接受任意字符串数组并按声明顺序原样附加到编译器命令行；v1 不承诺清单层白名单审计。执行层负责缓存键计算与安全策略；修改 `args` 会进入编译输入。参数中的非结构化选项（如 `--add-modules`、`--patch-module` 等）会按工具层规则处理。
- 不要同时设置 `release` 与 `source`/`target`，否则 `javac` 会因参数互斥报错。

## `[sources]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `main` | 字符串数组 | `["src/main/java"]` | 生产 Java 源码根。 |
| `resources` | 字符串数组 | `["src/main/resources"]` | 生产资源根，复制到主输出目录。 |
| `test` | 字符串数组 | `["src/test/java"]` | 测试 Java 源码根。 |
| `test-resources` | 字符串数组 | `["src/test/resources"]` | 测试资源根。 |

受管输出目录固定为 `target/classes`（主）与 `target/test-classes`（测试）；APT 生成源码目录固定为 `target/jux/generated-sources/apt/main` 与 `target/jux/generated-sources/apt/test`，不能通过 `[sources]` 配置。

所有路径必须是相对路径并使用 `/` 分隔（禁止空字符串、绝对路径、`\` 与 `:`）；解析后必须位于 Workspace 根目录内（独立项目即模块根目录内）。Workspace 成员可使用根目录内的 `../` 共享目录，越界路径会报错并被拒绝。

## 依赖表

| 表 | 作用与生效范围 |
| :--- | :--- |
| `[dependencies]` | compile 作用域；进入主编译、主运行、测试编译与测试运行路径。 |
| `[provided-dependencies]` | provided 作用域；进入主编译与测试编译，不进入运行路径。 |
| `[runtime-dependencies]` | runtime 作用域；仅进入主运行与测试运行路径。 |
| `[test-dependencies]` | test 作用域；仅进入测试编译与测试运行路径。 |
| `[boms]` | 导入 Maven BOM 的依赖管理约束。 |
| `[annotation-processors]` | 注解处理器；解析到隔离的 processor path，不混入编译 classpath。 |
| `[workspace.dependencies]` | Workspace 共享依赖与版本约束来源。 |
| `[workspace.boms]` | Workspace 共享 BOM 声明。 |

### 表项写法与字段

键是 `"group:artifact"` 坐标字符串；值可以是版本字符串简写，也可以是详情表：

```toml
[dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"io.netty:netty-transport-native-epoll" = { version = "4.1.115.Final", classifier = "linux-x86_64" }
"org.springframework.boot:spring-boot-starter-web" = { version = "3.4.0", exclusions = ["org.springframework.boot:spring-boot-starter-tomcat"] }
```

所有依赖表（含 `[workspace.dependencies]`、`[workspace.boms]`、`[boms]`、`[annotation-processors]`）的详情表使用同一组白名单键：

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `version` | 字符串 | 无 | Maven 版本号/约束；路径依赖或由 BOM/Workspace 管理版本时可省略。 |
| `classifier` | 字符串 | 无 | Maven 制品 classifier，如 `tests`、`linux-x86_64`。 |
| `ext` | 字符串 | 无 | 制品扩展名/类型；对本地 `path` 模块依赖，`ext = "test-jar"` 会选择该模块的测试输出（`<module>#test`）。 |
| `exclusions` | 字符串数组 | `[]` | 排除模式数组，元素格式为 `"group:artifact"`。 |
| `optional` | 布尔 | `false` | 是否为可选依赖。 |
| `workspace` | 布尔 | `false` | 为 `true` 时从对应 Workspace 表继承（依赖表从 `[workspace.dependencies]`，`[boms]` 从 `[workspace.boms]`）；找不到时报错 `<coord>: workspace dependency not found`。 |
| `path` | 字符串 | 无 | 指向同一 Workspace 中另一成员目录的相对路径；目标必须属于当前 Workspace，模块依赖图不得成环。 |
| `cache` | 字符串 | 无 | 注解处理器缓存策略提示；当前仅识别 `"unsafe-allow"`（需同时提供非空 `extra-inputs`）。 |
| `extra-inputs` | 字符串数组 | `[]` | 注解处理器额外声明的输入文件或目录（相对模块根目录或绝对路径），纳入构建缓存键与清理安全检查。 |

### Workspace 继承规则

- `toolchain` 继承写作 `[toolchain] workspace = true`（或 `toolchain = { workspace = true }`）。
- 依赖项继承写作 `{ workspace = true }`，例如 `"org.slf4j:slf4j-api" = { workspace = true }`。
- **`[workspace.dependencies]` 被所有依赖段复用**：`[dependencies]`、`[provided-dependencies]`、`[runtime-dependencies]`、`[test-dependencies]` 与 `[annotation-processors]` 中的 `workspace = true` 都从 `[workspace.dependencies]` 按相同坐标查找；`[boms]` 从 `[workspace.boms]` 查找。
- 本地声明可覆盖继承值的 `version`、`classifier`、`ext`、`path`、`cache`；`optional` 取逻辑或；`exclusions` 与 `extra-inputs` 追加到继承值之后；共享声明中的 `path` 从相对 Workspace 根转换为相对成员目录；继承完成后 `workspace` 置为 `false`。
- 依赖图中的 `path` 模块依赖必须指向 Workspace 成员；循环依赖在加载时报错 `dependency cycle: a -> b -> a`。
- `[workspace.dependencies]` 同时作为非 `path` 声明的版本管理约束来源。

### `[annotation-processors]` 与缓存策略

```toml
[annotation-processors]
"org.projectlombok:lombok" = "1.18.36"
"com.example:custom-processor" = {
  version = "1.0.0",
  cache = "unsafe-allow",
  extra-inputs = ["config/processor", "src/main/resources/META-INF/services"],
}
```

- 处理器解析到独立的 `-processorpath`，主/测试编译 classpath 不混入处理器 JAR。
- 未声明任何处理器时，编译追加 `-proc:none` 并按纯编译缓存。
- 若每个处理器要么是 `org.projectlombok:lombok`，要么声明了 `cache = "unsafe-allow"` 且 `extra-inputs` 非空，则按“带声明的输入”缓存；Lombok 会自动把向上查找到的 `lombok.config`（遇到 `config.stopBubbling = true` 停止）纳入输入摘要。
- 其余未知处理器默认不缓存编译结果，也不会把结果上传共享缓存；需要显式声明缓存策略与全部额外输入。
- `cache` 字段当前只识别 `"unsafe-allow"`；其它值不会启用缓存。

## `[[repositories]]`

表数组，用于声明额外 Maven 仓库：

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `id` | 字符串 | 必填 | 仓库标识，用于凭证查找与去重。 |
| `url` | 字符串 | 必填 | 仓库基础 URL。 |
| `releases` | 布尔 | `true` | 是否启用 release 制品。 |
| `snapshots` | 布尔 | `true` | 是否启用 snapshot 制品。 |

```toml
[[repositories]]
id = "company"
url = "https://repo.example.com/maven"
releases = true
snapshots = false
```

- **禁止在 `jux.toml` 中写入凭证**：`username`、`password`、`token` 键与 URL 中的 userinfo 都会被拒绝（错误 `credentials are not permitted`）。凭证从环境变量 `JUX_REPO_<ID>_TOKEN` 或 `JUX_REPO_<ID>_USERNAME` + `JUX_REPO_<ID>_PASSWORD`、`$JUX_CONFIG_HOME/credentials.toml`（Unix 要求 `0600` 权限）或只读回退的 `~/.m2/settings.xml` 获取。
- 仓库 URL 只允许 `https://`、`file://`，以及指向回环地址（`127.0.0.1` / `::1`）的 `http://`。
- 解析依赖时按“根清单仓库优先、各模块仓库按 id 去重合并”的顺序汇总；未声明任何仓库时自动补充 Maven Central（`id = "central"`，`https://repo.maven.apache.org/maven2`）；`maven-compat` 模式下若未声明 `central` 也会补充。

## `[workspace]`

`[workspace]` 声明根清单；构建工具静态发现用 `members` 键判断清单是否为原生 Workspace（根清单同时声明 `[package]` 时除外）。

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `members` | 字符串数组 | `[]`（但识别 Workspace 需出现该键） | 成员目录的相对模式；支持 `*`、`?`、`**`。每个模式必须至少匹配一个目录；禁止绝对路径、反斜杠、冒号与 `..`；解析后的真实路径必须位于 Workspace 根内。 |
| `exclude` | 字符串数组 | `[]` | 相对路径模式，命中 `members` 展开结果时排除该成员；支持 `*`、`?`、`**`。 |
| `resolver` | 字符串 | `"pubgrub"` | 依赖解析策略：`"pubgrub"`（约束求解，读取 Gradle 元数据）或 `"maven-compat"`（纯 POM，Maven 最近定义优先调解）。 |
| `toolchain` | 字符串或表 | 无 | 共享工具链，字段同 `[toolchain]`。 |
| `dependencies` | 依赖表 | `{}` | 共享依赖，对应 `[workspace.dependencies]`。 |
| `boms` | 依赖表 | `{}` | 共享 BOM，对应 `[workspace.boms]`。 |
| `lint` | 表 | 无 | 工作区级 Lint 配置，对应 `[workspace.lint]`。 |

- 每个成员目录需有 `jux.toml` 且声明带非空 `name` 的 `[package]`。
- 成员通过 `workspace = true` 继承工具链、依赖与 BOM。
- **`[workspace.lint]`（v1 支持）**：v1 将 `lint` 纳入 `[workspace]` 白名单，必须是表。Lint 配置查找时，从被检查文件所在目录向上查找**最近的、包含 `[lint]` 或 `[workspace.lint]` 的 `jux.toml`**（没有 lint 表的清单会被跳过，继续向上）；同一清单中顶层 `[lint]` 优先于 `[workspace.lint]`。成员清单声明自己的 `[lint]` 时会先命中，从而覆盖更上层根清单的 `[workspace.lint]`。迁移工具（`jux migrate --from checkstyle`）也会复用已有的 `[workspace.lint]`。
- **`[workspace.fmt]`（post-1.0）**：v1 **不支持** `[workspace.fmt]`，`[fmt]` 仅支持顶层声明；工作区级格式化配置推迟到 post-1.0，清单中的 `[workspace.fmt]` 会被严格校验拒绝。成员可各自声明顶层 `[fmt]`。

```toml
[workspace]
members = ["modules/*"]
exclude = ["modules/legacy-sandbox"]
resolver = "maven-compat"

[workspace.toolchain]
java = "21"
vendor = "temurin"
jux = ">=1.0, <2.0"

[workspace.dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"com.example:common" = { path = "modules/common" }

[workspace.boms]
"org.junit:junit-bom" = "5.11.3"

[workspace.lint]
preset = "strict"
```

成员清单示例：

```toml
[package]
group = "com.example"
name = "app"

[toolchain]
workspace = true

[dependencies]
"org.slf4j:slf4j-api" = { workspace = true }
"com.example:common" = { workspace = true }

[boms]
"org.junit:junit-bom" = { workspace = true }

[tasks.test]
run = "jux test"
```

## `[test]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `pure` | 布尔 | `false` | 声明测试为纯测试；仅当为 `true` 且显式传入 `jux test --cache` 时才允许复用已通过的结果，同时清空测试 JVM 环境变量。 |
| `env-allowlist` | 字符串数组 | `[]` | 仅 `pure = true` 时生效：允许传入纯测试 JVM 的环境变量名白名单（Windows 额外保留 `SystemRoot`、`WINDIR`）。 |
| `jvm-args` | 字符串数组 | `[]` | 传给测试 JVM 的额外参数，并纳入测试缓存键。 |

`jux test` 默认每次真实执行；只有未失败、未中止且至少执行一个调用的纯测试结果会被缓存。

## `[tasks.<name>]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `depends` | 字符串数组 | `[]` | 需先执行的同模块任务名列表；循环依赖报错。 |
| `inputs` | 字符串数组 | `[]` | 输入文件/目录/glob 模式；相对模块根目录，禁止绝对路径与 `..`；内容纳入任务缓存键。 |
| `outputs` | 字符串数组 | `[]` | 输出文件/目录/glob 模式；限制同 `inputs`。 |
| `run` | 字符串 | 无 | 要执行的 shell 命令（Unix 使用 `sh -c`，Windows 使用 `cmd /C`）；省略时只执行前置依赖，不执行命令。 |
| `cwd` | 字符串 | 模块根目录 | 命令工作目录，相对模块根目录。 |
| `env` | 字符串表 | `{}` | 追加或覆盖任务进程的环境变量。 |

- 仅当 `inputs` 与 `outputs` 均非空、输出存在且 `run`/`cwd`/`env`/输入内容/输出内容计算出的摘要与 `target/jux/state/task-<hash>.txt`（`<hash>` 为任务名的 BLAKE3 摘要）记录一致时才跳过执行；`--no-cache` 强制忽略缓存。
- `inputs` / `outputs` 的路径写法会被规范化（`./` 前缀与末尾 `/` 视为等价）；空模式与 `"."` 报错；符号链接不会被跟随或读取。
- 未知任务名或依赖缺失报错；根 Workspace 清单中的任务可从根目录执行；多模块下用 `--package <id>` 选择模块。

```toml
[tasks.build]
run = "jux build"

[tasks.verify]
depends = ["build"]
inputs = ["src/**/*.java", "jux.toml"]
outputs = ["target/classes/**"]
run = "jux check"
cwd = "."
env = { CI = "1" }
```

## `[fmt]`

只支持顶层表（`[workspace.fmt]` 推迟到 post-1.0）。键名使用短横线，例如 `line-width`，不能写成 `line_width`。支持以下键：

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `style` | 字符串 | `"google"` | 风格预设：`"google"`、`"palantir"`、`"standard"`。指定时先整体重置为该预设默认值，再应用其它显式键。 |
| `line-width` | 非负整数 | 预设值：`100`/`120`/`100` | 最大行宽（显示列）；必须大于 0。 |
| `indent-width` | 非负整数 | 预设值：`2`/`4`/`4` | 每级缩进宽度；必须大于 0。未显式设置 `continuation-indent-width` 时，续行缩进同步为 `indent-width * 2`。 |
| `continuation-indent-width` | 非负整数 | 预设值：`4`/`8`/`8` | 续行缩进宽度；必须大于 0，显式设置时优先于由 `indent-width` 推导的值。 |
| `indent-style` | 字符串 | `"spaces"` | 缩进字符：`"spaces"` 或 `"tabs"`。 |
| `line-ending` | 字符串 | `"auto"` | 行尾：`"lf"`、`"crlf"` 或 `"auto"`（源文件含 CRLF 用 CRLF，否则 LF）。 |
| `import-order` | 字符串数组 | 见预设 | Import 分组与排序顺序；元素去空白后不能为空；`"*"` 为非静态兜底组，`"static"` 为静态导入组，`"module"` 为 JEP 511 模块导入组，其余视为包前缀（去掉尾部 `.`）。 |

预设默认值：

| `style` | `line-width` | `indent-width` | `continuation-indent-width` | `indent-style` | `line-ending` | 默认 `import-order` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `google` | 100 | 2 | 4 | `spaces` | `auto` | `["static", "*", "module"]` |
| `palantir` | 120 | 4 | 8 | `spaces` | `auto` | `["*", "static", "module"]` |
| `standard` | 100 | 4 | 8 | `spaces` | `auto` | `["java", "javax", "jakarta", "*", "static", "module"]` |

`import-order` 匹配：`import static` 归入 `"static"` 组，`import module` 归入 `"module"` 组；非静态导入优先匹配最长包前缀组（前缀等于包名或后接 `.`），否则归入 `"*"` 组；若配置缺少对应组，则归入最后一组。

配置优先级（低到高）：预设默认值 < `.editorconfig` < 最近 `jux.toml` 的 `[fmt]` 显式键 < 命令行 `--style` / `--line-width` / `--indent-width`。若最近的 `jux.toml` 指定了 `style`，会先以该预设初始化，再按从远到近应用 `.editorconfig`，最后应用该 `jux.toml` 的 `[fmt]` 显式键。使用 `--config <FILE>` 时只读取该文件的 `[fmt]`，不再发现 `.editorconfig` 或 `jux.toml`。

## `[lint]`

`[lint]` 为顶层表，未知键报错。`[workspace.lint]` 使用相同结构（v1 支持）。

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `preset` | 字符串 | `"recommended"` | 初始预设：`"minimal"`、`"recommended"`、`"strict"`（小写）。 |
| `select` | 字符串数组 | `[]` | 在预设基础上额外启用的类别名或规则 ID；未知选择器报错。 |
| `ignore` | 字符串数组 | `[]` | 禁用的类别名或规则 ID；在 `select` 之后生效；未知选择器报错。 |
| `rules` | 表（规则 ID → 设置） | `{}` | 逐规则显式覆盖，优先级最高；键必须是完整规则 ID（不能写类别名），未知规则报错。 |

- **类别名**（可用作 `select` / `ignore` 选择器）：`correctness`、`suspicious`、`style`、`complexity`、`restriction`、`nullness`、`valhalla`。**没有 `performance` 类别**；写入 `performance` 会被判为未知选择器。
- 规则设置支持两种等价写法：级别字符串 `"allow"`、`"info"`、`"warn"`、`"error"`；或表 `{ level = "warn", max = 20 }`，其中 `level` 必填，`max` 可选且必须大于 0（`max = 0` 报错 `invalid threshold for lint rule: <id>`）。
- 生效优先级：预设启用 → `select` 启用 → `ignore` 禁用 → `rules` 显式级别（可设为 `"allow"` 关闭，或直接启用预设未包含的规则）。
- 预设按 `minimal < recommended < strict` 累积。`max` 当前由复杂度规则消费，默认阈值为：`complexity/cyclomatic-complexity` 15、`complexity/too-many-parameters` 7、`complexity/deep-nesting` 4、`complexity/method-too-long` 100（行）。两条 `restriction/*` 规则（`restriction/avoid-star-import`、`restriction/no-system-print`）不随任何预设启用，需用 `select` 或 `rules` 显式开启。
- `strict` 还会启用两条仅诊断的 Tier 2 规则 `style/unused-local` 与 `style/unused-method`（默认级别 `warn`，不提供自动修复）。`jux lint` 不执行语义规则，由 `jux check` 与 `jux lsp` 执行。`style/unused-local` 报告未使用的普通局部声明（排除字段、资源、参数、模式变量与匿名占位符；单纯赋值左侧不算读取，复合运算、接收者调用、lambda 捕获与方法引用算读取，成员名不计入）。`style/unused-method` 对私有方法检查整份文件（含嵌套类），对包可见方法仅在完整项目视图下按同包检查（包含测试、未选中文件与覆盖源，不含 detached 的 `--classpath` 或仅局部文件分析），跳过构造器、无源码体、`public`/`protected`、接口隐式公开、`main`、注解、序列化钩子、覆盖/实现与合成方法，也保守跳过继承关系不确定且可能构成覆盖的方法；反射无法完全判定。
- 完整规则清单可通过 `jux lint --list-rules` 查看，共 56 条（语法与语义 Tier 1/Tier 2 规则）。配置查找优先使用 `--config`；否则从目标文件向上查找最近的含 `[lint]` 或 `[workspace.lint]` 的 `jux.toml`；CLI 的 `--preset` / `--select` / `--ignore` 会覆盖配置对应字段。

```toml
[lint]
preset = "recommended"
select = ["nullness", "restriction/avoid-star-import"]
ignore = ["suspicious/lowercase-long-suffix"]

[lint.rules]
"nullness/nullable-dereference" = "error"
"nullness/nullable-assignment" = "error"
"style/unused-import" = "warn"
"complexity/cyclomatic-complexity" = { level = "warn", max = 20 }
```

## 完整示例

```toml
[package]
group = "com.example"
name = "demo"
version = "0.1.0"
description = "示例项目"
license = "Apache-2.0"
main = "com.example.App"

[toolchain]
java = "21"
vendor = "temurin"
preview = false
jux = ">=1.0, <2.0"

[compile]
release = "21"
encoding = "UTF-8"
parameters = true
args = ["-Xlint:all"]

[sources]
main = ["src/main/java"]
resources = ["src/main/resources"]
test = ["src/test/java"]
test-resources = ["src/test/resources"]

[[repositories]]
id = "central"
url = "https://repo.maven.apache.org/maven2"
releases = true
snapshots = false

[dependencies]
"com.google.guava:guava" = "33.3.0-jre"
"org.slf4j:slf4j-api" = { version = "2.0.16", optional = false }

[provided-dependencies]
"jakarta.annotation:jakarta.annotation-api" = "2.1.1"

[runtime-dependencies]
"ch.qos.logback:logback-classic" = "1.5.12"

[test-dependencies]
"org.junit.jupiter:junit-jupiter" = "5.11.3"

[boms]
"org.junit:junit-bom" = "5.11.3"

[annotation-processors]
"org.projectlombok:lombok" = "1.18.36"
"com.example:custom-processor" = { version = "1.0.0", cache = "unsafe-allow", extra-inputs = ["config/processor"] }

[test]
pure = true
env-allowlist = ["HOME", "PATH"]
jvm-args = ["-Xmx512m"]

[tasks.build]
run = "jux build"

[tasks.verify]
depends = ["build"]
inputs = ["src/**/*.java", "jux.toml"]
outputs = ["target/classes/**"]
run = "jux check"
cwd = "."
env = { CI = "1" }

[fmt]
style = "google"
line-width = 100
indent-width = 2
continuation-indent-width = 4
indent-style = "spaces"
line-ending = "auto"
import-order = ["static", "*", "module"]

[lint]
preset = "recommended"
select = ["nullness"]
ignore = ["suspicious/lowercase-long-suffix"]

[lint.rules]
"nullness/nullable-dereference" = "error"
"complexity/cyclomatic-complexity" = { level = "warn", max = 20 }
```

## v1 冻结的边界

- **已纳入 v1**：上面列出的全部键，包括 `[workspace.lint]`、完整依赖字段（`workspace` / `path` / `cache` / `extra-inputs` 等）、`[[repositories]]` 的 `releases` / `snapshots`、`[test]` 与 `[tasks]`。
- **明确不在 v1**：`[workspace.fmt]`（post-1.0）、`performance` Lint 类别、`compile.args` 的清单层白名单、`toolchain.jux` 自动代理/下载匹配二进制（post-1.0）。
- 未来任何破坏兼容的语义变化必须通过新的协议版本引入，而不是向 v1 追加未记录字段。
