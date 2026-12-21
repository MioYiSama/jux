# `jux.toml` v1 配置参考（jux 1.1.0）

> 本文档记录 `jux` 1.1.0 中实际解析并生效的 `jux.toml` v1 字段、默认值、校验规则，以及 `/// jux` 单文件脚本头格式。v1 协议自 jux 1.0 起冻结；1.1.0 保持清单字段与版本约束语法兼容，新增内容为兼容的 Lint 规则和行为说明。
> 长期目标态架构蓝图见 [01-cli-and-manifest.md](architecture/01-cli-and-manifest.md)；该蓝图包含尚未实现的配置，实际可用字段以本文档为准。
> 事实来源：`crates/jux_manifest/src/manifest.rs`、`crates/jux_manifest/src/script.rs`、`crates/jux_fmt/src/options.rs`、`crates/jux_lint/src/config.rs`、`crates/jux_cli/src/lint_cmd.rs`。

---

## 1. 解析与严格校验规则

- `jux.toml` 是纯声明式 TOML；`Manifest::from_toml` / `Manifest::load` 先执行**严格键白名单校验**，再反序列化并校验 `toolchain.jux` / `workspace.toolchain.jux` 版本约束。
- 除 `[fmt]` 与 `[lint]`（以及 `[workspace.lint]`）的表内容外，各结构表出现未知键都会报错，例如 `compile.relase: unknown manifest key`、`dependencies["a:b"].exlusions: unknown manifest key`。`fmt` 与 `lint` 必须在顶层为表，`[workspace.lint]` 在 Workspace 根清单中必须是表；其内容分别由格式化器与 Lint 解析器处理（`[lint]` / `[workspace.lint]` 也会拒绝未知键，`[fmt]` 当前忽略未识别的键）。拒绝 `[workspace.fmt]` 时会在原错误后追加 `hint: use top-level [fmt] or .editorconfig`，其他未知键不附加该提示。
- 顶层允许的键仅限：`package`、`workspace`、`toolchain`、`compile`、`sources`、`dependencies`、`provided-dependencies`、`runtime-dependencies`、`test-dependencies`、`boms`、`annotation-processors`、`test`、`tasks`、`repositories`、`fmt`、`lint`。
- 清单被识别为原生项目/Workspace 的条件：存在 `[package]` 表，或存在包含 `members` 键的 `[workspace]` 表。Workspace 根清单可以同时声明 `[package]`，此时根目录本身也是一个模块。
- 除特别说明外，路径字段均相对于声明它的模块根目录；列表字段一旦显式给出，会整体替换默认列表（不会与默认值追加合并）。
- `toolchain` 字段（顶层或 `[workspace]` 内）支持字符串简写（如 `toolchain = "temurin-21"`）或表形式（`[toolchain]` / `[workspace.toolchain]`）；表中 `java`、`jdk`、`version` 是同一选择器的别名，同一时刻最多指定其中一个。

---

## 2. `[package]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `group` | 字符串 | 无 | Maven group 标识；模块 ID 为 `group:name`，省略时为 `name`。 |
| `name` | 字符串 | 无 | 模块名；加载项目或 Workspace 成员时要求非空。 |
| `version` | 字符串 | 无 | 包版本元数据。 |
| `description` | 字符串 | 无 | 人类可读描述。 |
| `license` | 字符串 | 无 | SPDX 许可证表达式。 |
| `main` | 字符串 | 无 | 默认主类；`jux run` 在未传 `--main` 时使用。 |

Workspace 中所有模块 ID（`group:name` 或 `name`）必须唯一，否则加载失败。

---

## 3. `[toolchain]` 与 `[workspace.toolchain]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `java`（别名 `jdk`、`version`） | 字符串 | 无 | JDK 版本/规格选择器，如 `"21"`、`"temurin-21"`、`"29-ea"`；解析时与 `vendor`、`preview` 组合。 |
| `vendor` | 字符串 | 无 | 发行商偏好：`temurin`、`corretto`、`zulu`、`graalvm`、`openjdk`；`any` 表示不限制发行商。 |
| `preview` | 布尔 | `false` | 请求 EA 通道（选择器未含 `-ea` 时追加 `-ea`），并在编译/运行脚本时启用 `--enable-preview`。 |
| `jux` | 字符串 | 无 | 运行当前项目所需的 `jux` 版本约束；在清单解析阶段即校验。 |
| `workspace` | 布尔 | `false` | 仅用于 Workspace 成员：为 `true` 时继承根清单的 `[workspace.toolchain]`；根未声明工具链时报错。 |

`workspace = true` 会用共享工具链整体替换成员自己的 `[toolchain]`。

### 3.1 `toolchain.jux` 版本约束语法

- 可包含逗号分隔的多个子句，全部满足才算通过；每个子句前可带 `>=`、`<=`、`>`、`<`、`=`、`^`、`~`，或省略操作符。
- 版本号只接受 1–3 段十进制数字（如 `1.0`、`1.0.0`），不接受 `x`、预发布后缀或第四段。
- 省略操作符与 `^` 采用 caret 语义：`1.0` 等价于 `>=1.0.0, <2.0.0`；`0.0.3` 等价于 `>=0.0.3, <0.0.4`；`1.2` 等价于 `>=1.2.0, <2.0.0`。
- `~`：指定 1 段时允许到下一个 major（`~1` 为 `>=1.0.0, <2.0.0`），否则允许到下一个 minor（`~1.0.0` 为 `>=1.0.0, <1.1.0`）。
- `=`：3 段精确匹配；2 段匹配同一 major.minor（`=1.0` 匹配 `1.0.x`）；1 段匹配同一 major。
- 当前 `jux` 版本为 `1.1.0`；v1 将 `toolchain.jux` 冻结为**清单解析期版本门禁**：约束不满足或语法非法时返回 `toolchain.jux` / `workspace.toolchain.jux` 诊断；透明代理或自动下载匹配版本的二进制属于 post-1.0 功能。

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

---

## 4. `[compile]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `release` | 字符串 | 无 | 传给 `javac` 的 `--release`。 |
| `source` | 字符串 | 无 | 传给 `javac` 的 `-source`。 |
| `target` | 字符串 | 无 | 传给 `javac` 的 `-target`。 |
| `encoding` | 字符串 | `"UTF-8"` | 源码编码，传给 `javac` 的 `-encoding`。 |
| `parameters` | 布尔 | `false` | 为 `true` 时追加 `-parameters`，保留方法参数名。 |
| `args` | 字符串数组 | `[]` | 追加到 `javac` 命令行的额外参数。 |

不要同时设置 `release` 与 `source`/`target`，否则会同时传给 `javac` 并触发其参数互斥错误。

---

## 5. `[sources]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `main` | 字符串数组 | `["src/main/java"]` | 生产 Java 源码根。 |
| `resources` | 字符串数组 | `["src/main/resources"]` | 生产资源根，复制到主输出目录。 |
| `test` | 字符串数组 | `["src/test/java"]` | 测试 Java 源码根。 |
| `test-resources` | 字符串数组 | `["src/test/resources"]` | 测试资源根。 |

受管输出目录固定为 `target/classes`（主）与 `target/test-classes`（测试）；APT 生成源码目录固定为 `target/jux/generated-sources/apt/main` 与 `target/jux/generated-sources/apt/test`，不可通过 `[sources]` 配置。

所有路径必须是相对路径并使用 `/` 分隔（禁止空字符串、绝对路径、`\` 与 `:`）；解析后必须位于 Workspace 根目录内（独立项目即模块根目录内）。Workspace 成员可使用根目录内的 `../` 共享目录，越界路径会报错并被拒绝。

---

## 6. 依赖表

| 表 | 作用 / 生效范围 |
| :--- | :--- |
| `[dependencies]` | 编译（compile）作用域；进入主编译、主运行、测试编译与测试运行路径。 |
| `[provided-dependencies]` | 提供（provided）作用域；进入主编译与测试编译，不进入运行路径。 |
| `[runtime-dependencies]` | 运行时（runtime）作用域；仅进入主运行与测试运行路径，不参与编译。 |
| `[test-dependencies]` | 测试（test）作用域；仅进入测试编译与测试运行路径。 |
| `[boms]` | 导入 Maven BOM 的依赖管理约束（通常写 BOM 坐标对应的版本字符串）。 |
| `[annotation-processors]` | 注解处理器；解析到隔离的 processor path，不混入编译 classpath。 |
| `[workspace.dependencies]` | Workspace 共享依赖声明；供成员通过 `{ workspace = true }` 继承，同时作为非 `path` 声明的版本管理约束来源。 |
| `[workspace.boms]` | Workspace 共享 BOM 声明；供成员 `[boms]` 通过 `{ workspace = true }` 继承。 |

### 6.1 表项写法

键是 `"group:artifact"` 坐标字符串；值既可以是版本字符串简写，也可以是依赖详情表：

```toml
[dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"io.netty:netty-transport-native-epoll" = { version = "4.1.115.Final", classifier = "linux-x86_64" }
"org.springframework.boot:spring-boot-starter-web" = { version = "3.4.0", exclusions = ["org.springframework.boot:spring-boot-starter-tomcat"] }
```

### 6.2 依赖详情表字段

所有依赖表（含 `[workspace.dependencies]`、`[workspace.boms]`、`[boms]`、`[annotation-processors]`）的详情表使用同一组白名单键：

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `version` | 字符串 | 无 | Maven 版本号/约束；路径依赖或由 BOM/Workspace 管理版本时可省略。 |
| `classifier` | 字符串 | 无 | Maven 制品 classifier，如 `tests`、`linux-x86_64`。 |
| `ext` | 字符串 | 无 | 制品扩展名/类型；对本地 `path` 模块依赖，`ext = "test-jar"` 会选择该模块的测试输出（`<module>#test`）。 |
| `exclusions` | 字符串数组 | `[]` | 排除模式数组，元素格式为 `"group:artifact"`。 |
| `optional` | 布尔 | `false` | 是否为可选依赖。 |
| `workspace` | 布尔 | `false` | 为 `true` 时从 `[workspace.dependencies]`（`[boms]` 中从 `[workspace.boms]`）按相同坐标继承；找不到时报错 `<coord>: workspace dependency not found`。 |
| `path` | 字符串 | 无 | 指向同一 Workspace 中另一成员目录的相对路径；目标必须属于当前 Workspace，且模块依赖图不得成环。 |
| `cache` | 字符串 | 无 | 注解处理器缓存策略提示；当前仅识别 `"unsafe-allow"`（需同时提供非空 `extra-inputs` 才允许缓存）。 |
| `extra-inputs` | 字符串数组 | `[]` | 注解处理器额外声明的输入文件或目录（相对模块根目录或绝对路径），纳入构建缓存键与清理安全检查。 |

`workspace = true` 的继承细节：本地声明可覆盖 `version`、`classifier`、`ext`、`path`、`cache`；`optional` 取逻辑或；`exclusions` 与 `extra-inputs` 追加到继承值之后；共享声明中的 `path` 从相对 Workspace 根转换为相对成员目录；继承完成后 `workspace` 置为 `false`。

### 6.3 `[boms]` 与 `[workspace.boms]`

BOM 表项通常直接写版本字符串：

```toml
[boms]
"org.junit:junit-bom" = "5.11.3"
"org.springframework.boot:spring-boot-dependencies" = "3.4.0"
```

解析时按 BOM 坐标与版本导入其 `dependencyManagement`。BOM 表项同样通过上面的依赖详情白名单校验，但导入时只使用版本字段。

### 6.4 `[annotation-processors]` 与构建缓存策略

```toml
[annotation-processors]
"org.projectlombok:lombok" = "1.18.36"
"com.example:custom-processor" = { version = "1.0.0", cache = "unsafe-allow", extra-inputs = ["config/processor", "src/main/resources/META-INF/services"] }
```

- 处理器被解析到独立的 `-processorpath`；主/测试编译 classpath 不会混入处理器 JAR。
- 未声明任何处理器时，编译为纯编译（追加 `-proc:none`）并按纯策略缓存。
- 若所有处理器均为 `org.projectlombok:lombok`，或每个处理器都声明了 `cache = "unsafe-allow"` 且 `extra-inputs` 非空，则编译按“带声明的输入”缓存；Lombok 会自动把向上查找到的 `lombok.config`（遇到 `config.stopBubbling = true` 停止）纳入输入摘要。
- 其余未知处理器默认不缓存其编译结果，需显式声明缓存策略与全部额外输入。
- `cache` 字段当前只识别 `"unsafe-allow"`；其它值不会启用缓存。

---

## 7. `[[repositories]]`

`repositories` 是表数组（`[[repositories]]`），用于声明额外 Maven 仓库。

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

校验与解析规则：

- **禁止在 `jux.toml` 中写入凭证**：`username`、`password`、`token` 键都会被拒绝；URL 中携带 `user:pass@host` 形式的 userinfo 也会被拒绝（报错 `credentials are not permitted`）。凭证应从环境变量 `JUX_REPO_<ID>_*`、`$JUX_CONFIG_HOME/credentials.toml`（Unix 要求 `0600` 权限）或只读回退的 `~/.m2/settings.xml` 获取。
- 仓库 URL 只允许 `https://`、`file://`，以及指向回环地址（`127.0.0.1` / `::1`）的 `http://`。
- 解析依赖时按“根清单仓库优先、各模块仓库按 id 去重合并”的顺序汇总；未声明任何仓库时自动补充 Maven Central（`id = "central"`，`https://repo.maven.apache.org/maven2`）；`maven-compat` 解析模式下若未声明 `central` 也会补充。

---

## 8. `[workspace]`

`[workspace]` 声明根清单；若要使目录被识别为 Workspace，必须显式包含 `members` 键。

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `members` | 字符串数组 | `[]`（但识别 Workspace 需出现该键） | 成员目录的相对模式；支持 `*`、`?`、`**`。每个模式必须至少匹配一个目录；禁止绝对路径、反斜杠、冒号与 `..`；解析后的真实路径必须位于 Workspace 根内。 |
| `exclude` | 字符串数组 | `[]` | 相对路径模式，命中 `members` 展开结果时排除该成员；支持 `*`、`?`、`**`。 |
| `resolver` | 字符串 | `"pubgrub"` | 依赖解析策略：`"pubgrub"`（约束求解，读取 Gradle 元数据）或 `"maven-compat"`（Maven 最近定义优先调解）。 |
| `toolchain` | 字符串或表 | 无 | 共享工具链；表形式即 `[workspace.toolchain]`，字段同 `[toolchain]`。 |
| `dependencies` | 依赖表 | `{}` | 共享依赖；表形式即 `[workspace.dependencies]`。 |
| `boms` | 依赖表 | `{}` | 共享 BOM；表形式即 `[workspace.boms]`。 |
| `lint` | 表 | 无 | Workspace 共享 Lint 配置；表形式即 `[workspace.lint]`，结构同顶层 `[lint]`（v1 支持，必须为表）。 |

- 每个成员目录需有 `jux.toml` 且声明带非空 `name` 的 `[package]`。
- 成员可通过 `[toolchain] workspace = true`、`[dependencies]` 等表中的 `{ workspace = true }` 继承根声明。
- 依赖图中的 `path` 模块依赖必须指向 Workspace 成员；循环依赖在加载时以 `dependency cycle: a -> b -> a` 形式报错。
- 根清单的 `[workspace]` 仅接受上表键（含 v1 新增的 `lint`）；`[workspace]` 下的其它未知键仍会被清单严格校验拒绝，见第 12 节关于 Lint 配置查找与优先级的说明。

`jux.toml`（根清单）：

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

`modules/app/jux.toml`（成员清单）：

```toml
[package]
group = "com.example"
name = "app"

[toolchain]
workspace = true

[dependencies]
"org.slf4j:slf4j-api" = { workspace = true }
"com.example:common" = { workspace = true }

[provided-dependencies]
"jakarta.annotation:jakarta.annotation-api" = { workspace = true }

[runtime-dependencies]
"org.slf4j:slf4j-simple" = { workspace = true }

[test-dependencies]
"org.junit.jupiter:junit-jupiter" = { workspace = true }

[annotation-processors]
"org.projectlombok:lombok" = { workspace = true }

[boms]
"org.junit:junit-bom" = { workspace = true }

[tasks.test]
run = "jux test"
```

---

## 9. `[test]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `pure` | 布尔 | `false` | 声明测试为纯测试；仅当为 `true` 且显式传入 `jux test --cache` 时才允许复用已通过的结果，同时清空测试 JVM 环境变量。 |
| `env-allowlist` | 字符串数组 | `[]` | 仅 `pure = true` 时生效：允许传入纯测试 JVM 的环境变量名白名单（Windows 额外保留 `SystemRoot`、`WINDIR`）。 |
| `jvm-args` | 字符串数组 | `[]` | 传给测试 JVM 的额外参数，并纳入测试缓存键。 |

`jux test` 默认每次真实执行测试，不默认复用缓存；只有未失败、未中止且至少执行一个调用的纯测试结果会被缓存。

---

## 10. `[tasks.<name>]`

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `depends` | 字符串数组 | `[]` | 需先执行的同模块任务名列表；循环依赖报错。 |
| `inputs` | 字符串数组 | `[]` | 输入文件/目录/glob 模式；相对模块根目录，禁止绝对路径与 `..`；内容纳入任务缓存键。 |
| `outputs` | 字符串数组 | `[]` | 输出文件/目录/glob 模式；限制同 `inputs`。 |
| `run` | 字符串 | 无 | 要执行的 shell 命令（Unix 使用 `sh -c`，Windows 使用 `cmd /C`）；省略时只执行前置依赖，不执行命令。 |
| `cwd` | 字符串 | 模块根目录 | 命令工作目录，相对模块根目录。 |
| `env` | 字符串表 | `{}` | 追加或覆盖任务进程的环境变量。 |

- 任务声明在 `[tasks.<name>]` 表中；`jux task --list` 列出任务，`jux task <name>` 执行任务及其依赖。
- `inputs` / `outputs` 的路径写法会被规范化（`./` 前缀与末尾 `/` 视为等价）；空模式与 `"."` 报错；符号链接不会被跟随或读取。
- 仅当 `inputs` 与 `outputs` 均非空、输出存在且 `run`/`cwd`/`env`/输入内容/输出内容计算出的摘要与 `target/jux/state/task-<hash>.txt` 中记录一致时才跳过执行；`--no-cache` 强制忽略缓存。
- `run` 省略时如果给出 `inputs`/`outputs`，仍可能根据状态文件跳过；未知任务名或依赖缺失报错。
- 根 Workspace 清单中的任务可从 Workspace 根目录执行；多模块下 `--package <id>` 选择模块。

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

---

## 11. `[fmt]`

`[fmt]` 仅支持顶层表（`Manifest` 与其内容解析器均只读取顶层 `fmt`）。当前解析器只读取下列键，未列出的键会被忽略。

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `style` | 字符串 | `"google"` | 风格预设：`"google"`、`"palantir"`、`"standard"`。指定时先整体重置为该预设的默认值，再应用其它显式键。 |
| `line-width` | 非负整数 | 随预设：`100`/`120`/`100` | 最大行宽（显示列）；必须大于 0。 |
| `indent-width` | 非负整数 | 随预设：`2`/`4`/`4` | 每级缩进宽度；必须大于 0。若未显式设置 `continuation-indent-width`，续行缩进会同步设为 `indent-width * 2`（饱和乘法）。 |
| `continuation-indent-width` | 非负整数 | 随预设：`4`/`8`/`8` | 换行续行缩进宽度；必须大于 0，显式设置时优先于由 `indent-width` 推导的值。 |
| `indent-style` | 字符串 | `"spaces"` | 缩进字符：`"spaces"`（空格）或 `"tabs"`（制表符 `\t`）。 |
| `line-ending` | 字符串 | `"auto"` | 行尾风格：`"lf"`（`\n`）、`"crlf"`（`\r\n`）或 `"auto"`（源文件含 `\r\n` 用 CRLF，否则用 LF）。 |
| `import-order` | 字符串数组 | 随预设（见下表） | `import` 分组与排序顺序。元素去除首尾空白后不能为空；`"*"` 为非静态导入兜底组，`"static"` 为静态导入组，`"module"` 为 JEP 511 模块导入组，其余非空字符串视为包前缀（去掉尾部 `.`）。 |

预设默认值：

| `style` | `line-width` | `indent-width` | `continuation-indent-width` | `indent-style` | `line-ending` | 默认 `import-order` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `google` | 100 | 2 | 4 | `spaces` | `auto` | `["static", "*", "module"]` |
| `palantir` | 120 | 4 | 8 | `spaces` | `auto` | `["*", "static", "module"]` |
| `standard` | 100 | 4 | 8 | `spaces` | `auto` | `["java", "javax", "jakarta", "*", "static", "module"]` |

`import-order` 匹配规则：`import static` 归入 `"static"` 组，`import module` 归入 `"module"` 组；非静态导入优先匹配最长的包前缀组（前缀等于包名或后接 `.`），否则归入 `"*"` 组；若配置中缺少对应组，则归入最后一组（`order.len()`）。

配置解析顺序（低到高）：预设默认值 < `.editorconfig` < `jux.toml [fmt]` 显式键。`.editorconfig` 从目标文件所在目录向上收集（遇到 `root = true` 停止），支持的键包括 `indent_style`（`space`/`tab`）、`indent_size` / `tab_width`、`max_line_length`、`end_of_line`（`lf`/`crlf`），匹配 Java 的节名包括 `*`、`*.java`、`**.java`、`*.{...,java,...}`。若祖先 `jux.toml` 指定了 `style`，会先以该预设初始化，再应用 `.editorconfig`，最后应用该 `jux.toml` 的 `[fmt]` 显式键。

```toml
[fmt]
style = "google"
line-width = 100
indent-width = 2
continuation-indent-width = 4
indent-style = "spaces"
line-ending = "auto"
import-order = ["static", "*", "module"]
```

---

## 12. `[lint]`

`[lint]` 为顶层表，字段白名单严格校验，未知键报错。

| 键 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `preset` | 字符串 | `"recommended"` | 初始预设：`"minimal"`、`"recommended"`、`"strict"`（小写）。 |
| `select` | 字符串数组 | `[]` | 在预设基础上额外启用的类别名或规则 ID；未知选择器报错。 |
| `ignore` | 字符串数组 | `[]` | 禁用的类别名或规则 ID；在 `select` 之后生效，未知选择器报错。 |
| `rules` | 表（规则 ID -> 设置） | `{}` | 逐规则显式覆盖，优先级最高；键必须是完整规则 ID（不能写类别名），未知规则报错。 |

- 类别名（可用作 `select`/`ignore` 选择器）：`correctness`、`suspicious`、`style`、`complexity`、`restriction`、`nullness`、`valhalla`。
- 规则设置支持两种等价写法：级别字符串 `"allow"`、`"info"`、`"warn"`、`"error"`；或表 `{ level = "warn", max = 20 }`，其中 `level` 必填，`max` 可选且必须大于 0（`max = 0` 报错 `invalid threshold for lint rule: <id>`）。
- 生效优先级：预设启用 → `select` 启用 → `ignore` 禁用 → `rules` 显式级别（可把规则设为 `"allow"` 关闭，或直接启用预设未包含的规则）。
- `max` 当前由复杂度规则消费，默认阈值为：`complexity/cyclomatic-complexity` 15、`complexity/too-many-parameters` 7、`complexity/deep-nesting` 4、`complexity/method-too-long` 100（行）。
- 预设按 `minimal < recommended < strict` 累积：`minimal` 启用最低预设为 `minimal` 的规则；`recommended`（默认）在其上增加最低预设为 `recommended` 的规则；`strict` 再增加最低预设为 `strict` 的规则，其中包含 `style/unused-local` 与 `style/unused-method`。两条 `restriction/*` 规则不随任何预设启用，需用 `select` 或 `rules` 显式开启。`style/unused-local` 与 `style/unused-method` 默认级别为 `warn`、仅诊断且无自动修复；它们是 Tier 2 语义规则，`jux lint` 不执行，由 `jux check` 与 IDE 共享。

> **配置位置说明（v1）**：顶层 `[lint]` 与 Workspace 根的 `[workspace.lint]` 均为合法且已冻结的配置入口，结构相同；`Manifest` 的严格键校验要求 `[workspace.lint]` 必须是表。`LintConfig::from_toml` 可读取两种写法，同一清单中顶层 `[lint]` 优先于 `[workspace.lint]`。`jux lint` / `jux check` 从被检查文件所在目录向上查找最近的、包含 `[lint]` 或 `[workspace.lint]` 的 `jux.toml`（不含 Lint 表的清单会被跳过）；因此成员清单自己的 `[lint]` 会覆盖祖先根清单的 `[workspace.lint]`。迁移工具复用已有的 `[workspace.lint]`。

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

### 12.1 规则清单（共 56 条）

| 规则 ID | 默认级别 | 最低启用预设 | 说明 |
| :--- | :--- | :--- | :--- |
| `style/unused-import` | `warn` | `recommended` | 未使用的导入（语义规则）。 |
| `style/unused-local` | `warn` | `strict` | 未使用的普通局部变量（语义规则，仅诊断）。 |
| `style/unused-method` | `warn` | `strict` | 未使用的私有/包可见方法（语义规则，仅诊断）。 |
| `nullness/nullable-dereference` | `error` | `recommended` | 解引用可空值。 |
| `nullness/nullable-assignment` | `error` | `recommended` | 可空赋值。 |
| `nullness/redundant-null-check` | `warn` | `strict` | 冗余的空值检查。 |
| `correctness/unclosed-resource` | `warn` | `recommended` | 未关闭的资源。 |
| `correctness/incompatible-collection-arg` | `warn` | `recommended` | 不兼容的集合参数。 |
| `correctness/optional-get-without-is-present` | `warn` | `recommended` | 未检查存在性即访问 `Optional`。 |
| `correctness/ignored-return-value` | `warn` | `recommended` | 忽略返回值。 |
| `correctness/equals-hashcode-mismatch` | `warn` | `recommended` | `equals` 与 `hashCode` 不匹配。 |
| `suspicious/reference-equality` | `warn` | `recommended` | 在值语义类型上使用引用相等。 |
| `valhalla/identity-lock-on-value-class` | `error` | `recommended` | 对值类使用身份锁。 |
| `valhalla/identity-sensitive-value-class` | `error` | `recommended` | 对值类执行身份敏感操作。 |
| `correctness/self-assignment` | `error` | `minimal` | 自赋值。 |
| `correctness/self-comparison` | `error` | `minimal` | 与自身比较。 |
| `correctness/float-nan-comparison` | `error` | `minimal` | 与 `NaN` 比较。 |
| `correctness/return-in-finally` | `error` | `minimal` | 在 `finally` 中 `return`。 |
| `correctness/throw-in-finally` | `error` | `minimal` | 在 `finally` 中 `throw`。 |
| `correctness/jump-in-finally` | `error` | `minimal` | 在 `finally` 中跳转。 |
| `correctness/division-by-zero-literal` | `error` | `minimal` | 字面量除零。 |
| `correctness/string-literal-equality` | `error` | `minimal` | 与字符串字面量做引用相等比较。 |
| `correctness/duplicate-branch-condition` | `error` | `minimal` | 重复的分支条件。 |
| `correctness/impossible-shift-amount` | `error` | `minimal` | 越界/不可能的移位量。 |
| `correctness/instantiating-boxed-primitive` | `error` | `minimal` | 使用装箱原始类型构造器。 |
| `suspicious/empty-catch-block` | `warn` | `recommended` | 空 `catch` 块。 |
| `suspicious/switch-fallthrough` | `warn` | `recommended` | `switch` 贯穿（fallthrough）。 |
| `suspicious/missing-switch-default` | `warn` | `recommended` | `switch` 缺少 `default`。 |
| `suspicious/default-not-last` | `warn` | `recommended` | `default` 不在最后。 |
| `suspicious/missing-control-braces` | `warn` | `recommended` | 控制语句缺少大括号。 |
| `suspicious/confusing-octal-literal` | `warn` | `recommended` | 易混淆的八进制字面量。 |
| `suspicious/lowercase-long-suffix` | `warn` | `recommended` | 小写 `long` 后缀 `l`。 |
| `suspicious/assignment-in-condition` | `warn` | `recommended` | 条件表达式中赋值。 |
| `suspicious/empty-control-body` | `warn` | `recommended` | 空控制体。 |
| `suspicious/equals-without-hashcode` | `warn` | `recommended` | 定义 `equals` 但缺少 `hashCode`。 |
| `suspicious/finalize-declaration` | `warn` | `recommended` | 声明 `finalize`。 |
| `suspicious/double-brace-initialization` | `warn` | `recommended` | 双大括号初始化。 |
| `style/duplicate-import` | `warn` | `recommended` | 重复导入。 |
| `style/java-lang-import` | `warn` | `recommended` | 冗余的 `java.lang` 导入。 |
| `style/same-package-import` | `warn` | `recommended` | 同包导入。 |
| `style/redundant-modifier` | `warn` | `recommended` | 冗余修饰符。 |
| `style/modifier-order` | `warn` | `recommended` | 修饰符顺序。 |
| `style/c-style-array-declarator` | `warn` | `recommended` | C 风格数组声明符。 |
| `style/unnecessary-semicolon` | `warn` | `recommended` | 多余的分号。 |
| `style/explicit-diamond-type-args` | `warn` | `recommended` | 显式菱形类型参数。 |
| `style/redundant-boolean-literal` | `warn` | `recommended` | 冗余布尔字面量。 |
| `style/multiple-variable-declarations` | `warn` | `strict` | 单条语句声明多个变量。 |
| `style/one-top-level-type` | `warn` | `strict` | 单个文件包含多个顶层类型。 |
| `style/type-naming-convention` | `warn` | `strict` | 类型命名规范。 |
| `style/member-and-local-naming-convention` | `warn` | `strict` | 成员与局部命名规范。 |
| `complexity/cyclomatic-complexity` | `warn` | `strict` | 圈复杂度（默认阈值 15）。 |
| `complexity/too-many-parameters` | `warn` | `strict` | 参数数量过多（默认阈值 7）。 |
| `complexity/deep-nesting` | `warn` | `strict` | 嵌套过深（默认阈值 4）。 |
| `complexity/method-too-long` | `warn` | `strict` | 方法过长（默认阈值 100 行）。 |
| `restriction/avoid-star-import` | `warn` | 无（需显式启用） | 通配符导入。 |
| `restriction/no-system-print` | `warn` | 无（需显式启用） | 使用系统输出。 |

**strict 未使用规则的默认级别与边界**：

- `style/unused-local`（`warn`，`strict`，无修复）：只报告普通局部声明名（各 `VarDeclarator`、`for` 初始化与增强 `for` 局部），诊断锚定名字而非整行；排除字段、资源、参数、模式变量与匿名占位符，参数参与遮蔽但不报告。单纯赋值左侧不算读取，复合运算、接收者调用、lambda 捕获与方法引用算读取，成员名不算同名局部的读取。
- `style/unused-method`（`warn`，`strict`，无修复）：私有方法检查整份文件（含嵌套类）；包可见方法仅在完整 Project 视图（`session.view(file).complete`，Detached 为 false）下按 package 检查同包全部已登记源码，包含测试、未选中文件与覆盖源。跳过构造器、无源码体、`public`/`protected`、接口隐式公开、入口 `main`、注解方法、序列化钩子、覆盖/实现及合成方法；继承关系不确定且可能构成覆盖时保守不报。每个视图解析一次调用与 `::` 引用，未解析/歧义引用保守跳过，不拿同名其他类型的已解析调用充数；诊断说明“在当前项目中未发现调用”，并提示反射无法完全判定。
- 两条规则只由 `jux check`（Project 范围）与 IDE 的语义诊断执行，`jux lint` 不执行；不会出现在 `jux check --fix` 的自动修复候选中。

---

## 13. `/// jux` 单文件脚本头

用于紧凑 Java 源文件（`jux run Script.java` 及单文件 `jux check`）的顶部内联元数据，格式为合法 Java 行注释，不影响 `javac` 编译。

### 13.1 语法

- 首个非空行必须恰好是 `/// jux`（允许 BOM；缺少该行表示没有脚本头）。
- 后续每一行必须以 `///` 开头；遇到 `///` 后内容为空白（通常是单独的 `///` 行）即为脚本头结束标记，之后开始 Java 源码。
- 若在出现结束标记前遇到非 `///` 行，报错 `unterminated jux header`。
- 去掉每行的 `///` 前缀与紧随其后的一个可选空格后，拼接为 TOML 文本解析；保存仓库凭证的规则与 `jux.toml` 相同（`repositories` 中禁止凭证）。
- 当前脚本头解析器只读取下表中的字段；未列出的字段不会被读取。

| 字段 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `java` | 字符串 | 无 | JDK 版本/规格选择器。 |
| `vendor` | 字符串 | 无 | JDK 发行商偏好；`any` 表示不限制。 |
| `preview` | 布尔 | `false` | 启用预览特性；要求所选 JDK 的主版本与目标 release 一致。 |
| `release` | 字符串 | 无 | Java 目标 release；不能超过所选 JDK 的主版本。 |
| `dependencies` | 字符串数组 | `[]` | Maven 依赖坐标列表，元素必须是完整的 `"group:artifact:version"` 字符串；重复坐标报错。 |
| `boms` | 字符串数组 | `[]` | Maven BOM 坐标列表，元素必须是完整的 `"group:artifact:version"` 字符串。 |
| `repositories` | 表数组 | `[]` | 额外仓库；字段与校验规则同 `[[repositories]]`（`id`/`url` 必填，`releases`/`snapshots` 默认 `true`，禁止凭证）。 |
| `args` | 字符串数组 | `[]` | 运行脚本时传给 `java` 的额外 JVM 参数。 |

### 13.2 示例

```java
/// jux
/// java = "25"
/// vendor = "temurin"
/// release = "25"
/// preview = false
/// dependencies = [
///   "com.fasterxml.jackson.core:jackson-databind:2.18.2",
///   "org.slf4j:slf4j-simple:2.0.16",
/// ]
/// boms = [
///   "org.junit:junit-bom:5.11.3",
/// ]
/// args = ["-Xmx256m"]
/// [[repositories]]
/// id = "company"
/// url = "https://repo.example.com/maven"
/// releases = true
/// snapshots = false
///

import com.fasterxml.jackson.databind.ObjectMapper;

void main() throws Exception {
    var mapper = new ObjectMapper();
    System.out.println(mapper.writeValueAsString(java.util.Map.of("tool", "jux")));
}
```

---

## 14. 完整示例

以下单模块示例覆盖所有顶层配置表，并通过当前版本清单严格校验：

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
