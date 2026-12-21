# 格式化与 Lint 检查

jux 提供三层逐级增强的代码质量工具，全部内置于同一个二进制中：

| 命令 | 输入 | 是否需要项目模型 / JDK | 作用 |
| :--- | :--- | :--- | :--- |
| `jux fmt` | Java 源文件 | 否 | 纯语法格式化，保留注释与未解析区域，不改变 Text Block 的运行时字符串值 |
| `jux lint` | Java 源文件 | 否 | Tier 1 语法与单文件规则检查，支持抑制与安全修复 |
| `jux check` | 项目或文件 | 是（静态模型或 `jux-project.json`） | 在项目类路径上进行类型、空安全、资源检查，叠加 Tier 2 语义 Lint，并可融合格式检查与修复 |

## 格式化：`jux fmt`

### 基本用法

```sh
jux fmt                    # 格式化当前目录下的 Java 文件
jux fmt src/main/java      # 格式化指定文件或目录
jux fmt --check src         # 只检查格式，需要调整时退出 1，不写盘
jux fmt --diff src          # 输出 unified diff，需要调整时退出 1，不写盘
jux fmt --stdin-filename src/Foo.java < src/Foo.java
```

默认遍历会尊重 `.gitignore` 与 `.juxignore`。格式化是零 JVM、无项目模型依赖的纯语法过程，因此可以在任意 Maven/Gradle 仓库甚至没有构建配置的目录中直接运行。

常用参数：

| 参数 | 说明 |
| :--- | :--- |
| `--check` | 仅检查格式；若有文件需要重排，退出码为 1。 |
| `--diff` | 仅输出 unified diff；若有差异，退出码为 1。 |
| `--stdin-filename <PATH>` | 从 stdin 读取源码，并以 `<PATH>` 解析配置与文件名。写入模式下把格式化结果写到 stdout；配合 `--check` / `--diff` 时仍以退出码 1 表示需要调整。 |
| `--style <google\|palantir\|standard>` | 临时覆盖风格预设。 |
| `--line-width <N>` | 临时覆盖最大行宽。 |
| `--indent-width <N>` | 临时覆盖块缩进宽度。 |
| `--config <PATH>` | 从指定的 `jux.toml` 读取格式化配置。 |
| `--threads <N>` | 并行工作线程数；`0` 表示自动。 |

退出码：`0` 表示完成（或 `--check` / `--diff` 下无需修改）；`1` 表示检查发现需要重排；配置或 I/O 等工具错误返回 `2`。

面向终端的 TTY 输出与 unified diff 头会按命令当前工作目录规范化展示路径：cwd 下的文件显示为相对路径（隐式遍历、显式 `./src/Foo.java` 以及 cwd 下的绝对路径都显示为 `src/Foo.java`），去掉开头的 `./`，cwd 之外的路径保留原前缀或 `..`，Windows 路径分量统一显示为 `/`。因此补丁头是 `a/src/...` 与 `b/src/...`，不会出现 `a/./...`。外部绝对路径 `/tmp/Ec.java` 在补丁头中显示为 `a/tmp/Ec.java` 和 `b/tmp/Ec.java`。这只影响展示：文件身份、读写路径、stdin 虚拟文件名与机器可读格式均保持不变。

### 风格预设与配置

预设不保证与同名外部格式化工具逐字节一致。多行调用通常把 `);` 放在最后一个参数之后；行尾注释等需要换行的情况除外。连续的加法表达式共用一级续行缩进。

内置预设：

| 风格 | `line-width` | `indent-width` | `continuation-indent-width` | `indent-style` | `line-ending` | 默认 `import-order` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `google`（默认） | 100 | 2 | 4 | `spaces` | `auto` | `["static", "*", "module"]` |
| `palantir` | 120 | 4 | 8 | `spaces` | `auto` | `["*", "static", "module"]` |
| `standard` | 100 | 4 | 8 | `spaces` | `auto` | `["java", "javax", "jakarta", "*", "static", "module"]` |

`[fmt]` 只支持顶层表（`[workspace.fmt]` 不在 v1 中，推迟到 post-1.0）。可配置键：

```toml
[fmt]
style = "google"
line-width = 100
indent-width = 2
continuation-indent-width = 4
indent-style = "spaces"       # "spaces" | "tabs"
line-ending = "auto"          # "lf" | "crlf" | "auto"
import-order = ["static", "*", "module"]
```

- `style` 指定时先整体重置为该预设，再应用其它显式键。
- `line-width`、`indent-width`、`continuation-indent-width` 必须大于 0。只设置 `indent-width` 而未设置 `continuation-indent-width` 时，续行缩进同步为 `indent-width * 2`。
- `indent-style` 为 `spaces` 或 `tabs`；`line-ending` 为 `lf`、`crlf` 或 `auto`（源文件含 CRLF 时用 CRLF，否则 LF）。
- `import-order` 元素中，`static` 表示静态导入组，`module` 表示 JEP 511 模块导入组，`*` 是非静态导入的兜底组，其余视为包前缀（忽略尾部 `.`）。匹配时优先选择最长包前缀组；若配置缺少对应组，则归入最后一组。`jux fmt` 只做纯语法层面的 Import 分组与排序，**不会默认删除未使用的导入**——证明导入确实无用属于语义分析，由 `jux check --fix` 的语义规则负责。

格式化配置的优先级（由低到高）为：

1. 默认预设（`google`）；若目标文件最近的 `jux.toml` 指定了 `style`，先整体重置为该预设；
2. `.editorconfig`（从最远祖先到最近目录依次应用；遇到 `root = true` 停止向上收集）；
3. 最近的 `jux.toml` 中 `[fmt]` 的显式键（覆盖 `.editorconfig`）；
4. 命令行 `--style`、`--line-width`、`--indent-width` 等显式参数。

使用 `--config <PATH>` 时，只从指定文件读取 `[fmt]` 配置（不再发现 `.editorconfig` 与 `jux.toml`），命令行参数仍可覆盖其中的显式键。

`.editorconfig` 支持 Java 相关节名 `*`、`*.java`、`**.java` 以及包含 `java` 的 `*.{...}` 列表，识别的键为 `indent_style`（`space` / `tab`）、`indent_size` / `tab_width`、`max_line_length`、`end_of_line`（`lf` / `crlf`）。

### 保真与保护区

- 格式化器基于完整保留 trivia 的语法树，不会丢失注释；注释位置会随相邻语法结构一起排版。
- `// @formatter:off` 与 `// @formatter:on` 之间的字节原样保留；未闭合的 `@formatter:off` 会保护到文件末尾。
- 语法错误区域（解析器的 `ERROR` 节点）原样保留，不做重写。
- Text Block 的缩进调整保持其运行期字符串值不变（严格保留闭合分隔符的空白剥离基准、行尾 `\s` 与 `\` 续行语义）。
- 语法错误、I/O 错误或无效配置会返回退出码 2。

## 单文件 Lint：`jux lint`

### 基本用法

```sh
jux lint src
jux lint --format json A.java
jux lint --fix src
jux lint --fix --unsafe-fixes src
jux lint --list-rules
```

`jux lint` 默认检查当前目录下的 Java 文件，不启动 JVM，也不运行构建工具。常用参数：

| 参数 | 说明 |
| :--- | :--- |
| `--fix` | 应用安全（`Safe`）修复，然后报告剩余诊断。 |
| `--unsafe-fixes` | 与 `--fix` 一起使用，额外应用可能改变程序行为的修复。 |
| `--format <tty\|json\|sarif\|checkstyle>` | 输出格式；`checkstyle` 输出 Checkstyle XML，`sarif` 输出 SARIF 2.1.0。 |
| `--preset <minimal\|recommended\|strict>` | 覆盖当前预设。 |
| `--select <LIST>` | 逗号分隔的规则 ID 或类别名，追加启用；提供时替换配置文件中的 `select` 列表。 |
| `--ignore <LIST>` | 逗号分隔的规则 ID 或类别名，禁用（优先于 `select`，并移除对应显式规则覆盖）；提供时替换配置文件中的 `ignore` 列表。 |
| `--deny-warnings` | 存在警告时也返回退出码 1。 |
| `--config <PATH>` | 使用指定的 TOML 配置，不再查找 `jux.toml`。 |
| `--stdin-filename <PATH>` | 把 stdin 当作该文件检查；配合 `--fix` 时把修复后的源码写到 stdout，诊断写到 stderr。 |
| `--color <auto\|always\|never>` | TTY 着色策略。 |
| `--threads <N>` | 并行工作线程数；`0` 表示自动。 |
| `--list-rules` | 列出所有规则 ID 与摘要后退出。 |

退出码：`0` 表示没有错误级诊断（除非 `--deny-warnings`）；存在错误级诊断，或在 `--deny-warnings` 下存在警告时返回 `1`；配置、参数或工具错误返回 `2`。

### 规则、预设与配置

规则分为 7 个类别，**不存在 `performance` 类别**：

`correctness`、`suspicious`、`style`、`complexity`、`restriction`、`nullness`、`valhalla`。

预设按 `minimal < recommended < strict` 累积启用规则：

- `minimal`：仅启用最低预设为 `minimal` 的确定性正确性规则（如自赋值、`finally` 中 `return`、字面量除零等）；
- `recommended`（默认）：在 `minimal` 基础上增加高信噪比规则，包括语法风格、`suspicious/*`，以及需要语义信息的高价值规则（`nullness/*`、`correctness/unclosed-resource`、`style/unused-import` 等）；
- `strict`：再增加命名规范、复杂度限制（圈复杂度、参数数量、嵌套深度、方法长度）以及两条语义未使用代码规则 `style/unused-local` 与 `style/unused-method`（默认均为 `warn`，只诊断不提供修复）；
- 两条 `restriction/*` 规则（`restriction/avoid-star-import`、`restriction/no-system-print`）不随任何预设启用，必须通过 `select` 或 `rules` 显式开启。

两条 strict 未使用代码规则属于语义（Tier 2）规则：`jux lint` 只做语法/单文件检查，不执行它们；`jux check` 与 `jux lsp` 共用同一实现。`--list-rules` 会列出完整规则目录（含这两条）。

`--format sarif` 输出 SARIF 2.1.0。`jux lint` 的 SARIF 规则清单与结果只包含 Tier 1 语法/单文件规则；`jux check` 同时包含 Tier 1 与 Tier 2 规则。`runs[0].tool.driver.rules` 按全局注册顺序列出规则元数据，结果的 `ruleId` 引用对应规则，即使没有任何结果也保留该规则清单。`--list-rules` 行为不变。

`[lint]` 配置（也支持工作区根清单中的 `[workspace.lint]`）：

```toml
[lint]
preset = "recommended"
select = ["nullness", "restriction/avoid-star-import"]
ignore = ["suspicious/lowercase-long-suffix"]

[lint.rules]
"nullness/nullable-dereference" = "error"
"style/unused-import" = "warn"
"complexity/cyclomatic-complexity" = { level = "warn", max = 20 }
```

- `preset` 取 `minimal`、`recommended` 或 `strict`。
- `select` / `ignore` 接受类别名或完整规则 ID；未知选择器报错并导致退出码 2。
- `rules` 的键必须是完整规则 ID，级别为 `allow`、`info`、`warn`、`error`，或带 `level` 与 `max` 的表；`max` 必须大于 0，目前由复杂度规则消费。
- 生效顺序：预设启用 → `select` 启用 → `ignore` 禁用 → `rules` 显式覆盖（优先级最高，可将规则设为 `allow` 关闭或直接启用预设未包含的规则）。
- 配置文件查找：未指定 `--config` 时，从被检查文件所在目录向上查找**最近的、包含 `[lint]` 或 `[workspace.lint]` 的 `jux.toml`**（没有 lint 表的清单会被跳过，继续向上）；同一文件中顶层 `[lint]` 优先于 `[workspace.lint]`。成员清单声明自己的 `[lint]` 时会先命中，从而覆盖更上层根清单的 `[workspace.lint]`。见 [`jux.toml` v1 规范](../reference/jux-toml-v1.md)。
- 命令行 `--preset`、`--select`、`--ignore` 会覆盖配置文件中的对应字段；`--select` / `--ignore` 与配置文件中的列表是替换关系，而不是合并。

### 抑制诊断

可以用注释或注解抑制诊断，语法规则与语义规则（`jux check`）共用同一套机制：

```java
// jux-ignore
int x = 1; // 整行全部规则被抑制

// jux-ignore: suspicious/lowercase-long-suffix
long n = 12l;

// jux-ignore: suspicious/lowercase-long-suffix, style/unused-import -- 原因
// 单独一行注释时作用于下一行代码

// jux-ignore-start: style
// 区域开始
// jux-ignore-end
```

- 指令写在行注释中（`//`；`///` 前缀在解析时被剥除）。`jux-ignore` 后可接 `: 名称列表`；列表以逗号分隔，可用 `--` 开始一段说明文字。省略名称表示抑制全部规则（等价于 `all`）。
- `jux-ignore` 所在行如果在该注释之前已有代码，作用于该行；否则作用于下一行有代码的行。
- `jux-ignore-start` 与 `jux-ignore-end` 之间整段区域被抑制；名称匹配规则与单行相同；未闭合的区域持续到文件末尾。
- 名称可以匹配：规则代码（如 `suspicious/lowercase-long-suffix`）、带 `jux:` 前缀的代码、`all`、规则的 `javac` lint 别名，以及 Checkstyle 别名（或 `checkstyle:` 前缀的别名）。
- 也支持 `@SuppressWarnings` / `@java.lang.SuppressWarnings` 注解：作用于注解所修饰的声明或变量（类、接口、枚举、record、注解类型、方法、构造器、字段、局部变量、参数、record 组件等）。名称匹配同上，因此可以写规则代码、`jux:` 前缀的代码、`javac` 别名或 `all`。

### 自动修复

带 `CodeFix` 的诊断附带适用性（`Safe` / `Unsafe` / `DisplayOnly`）。`--fix` 只应用互不重叠的安全修复，最多迭代 10 轮（并拒绝任何会新增语法或语义错误的修订），然后在修复后的源码上报告剩余诊断；`--unsafe-fixes` 才包含可能改变行为的修复。修复后的诊断位置会映射到更新后的源码。`jux lsp` 复用同一批修复作为编辑器 Code Action，因此编辑器中的一键修复与 CI 中的 `--fix` 结果一致。

在 TTY 输出下使用 `--fix` 时，诊断之后会向 stderr 写入一行汇总：`Applied N fixes; M diagnostics remaining`。`N` 是实际采用且改变了源码的修复数量（无变化时显示 `0`；一个修复包含多处编辑只计一次，试探/回滚的候选修复以及 `--fmt` 的格式修改不计入）；`M` 是最终报告中的诊断数。JSON、SARIF 与 Checkstyle 输出永不包含该文本；`--stdin-filename` 下 stdout 仍只有修复后的源码，诊断与汇总写到 stderr。

TTY 诊断的源码路径使用与 `jux fmt` 相同的当前目录规范化方式（如 `src/Foo.java`）；JSON、SARIF、Checkstyle 与 stdin 虚拟文件名保持机器协议中的原路径。

## 项目检查：`jux check`

`jux check` 在语法与单文件 Lint 之上叠加语义分析：它根据项目源码和类路径检查类型、空值流与资源使用，并运行 Tier 2 规则（如空安全、未使用导入等）。省略路径时检查项目源码根；指定测试源码路径时会切换到对应的测试编译视图。

```sh
jux check                       # 检查项目源码根
jux check src/test/java         # 按测试编译视图检查测试
jux check --fmt                 # 同时检查格式
jux check --fix                 # 写入安全修复
jux check --fmt --fix           # 修复后排版
jux check --deny-warnings
jux check --format sarif > jux.sarif
```

常用参数：

- 继承 `jux lint` 的 `--fix`、`--unsafe-fixes`、`--format`、`--preset`、`--select`、`--ignore`、`--deny-warnings`、`--config`、`--stdin-filename`、`--color`、`--threads`；
- `--fmt`：同时检查格式（产生 `format/not-formatted` 错误诊断）；与 `--fix` 一起使用时先应用修复，再对修复后的结果排版；
- `--project <PATH>`：读取显式的 `jux-project.json` 而不是自动发现；与 `--sync` 冲突；
- `--module <ID>`：只检查指定编译模块；与 `--classpath` 冲突；
- `--jdk <SPEC_OR_PATH>`：选择 JDK 安装或主目录；
- `--release <N>`：使用指定版本的标准库 API 视图（与 `--source` / `--target` 冲突）；
- `--source <N>`、`--target <N>`：分别覆盖源码级别与字节码目标，保留本机 JDK 的平台 API 视图（两者需同时给出）；
- `--add-modules <LIST>`：添加命名的平台模块（逗号分隔）；
- `--classpath <ENTRIES>`：使用独立的宿主路径列表（按平台路径列表语法，Unix 用 `:`、Windows 用 `;` 分隔），不读取项目模型；与 `--project`、`--module`、`--sync` 冲突；
- `--sync`：运行项目构建工具导出编译视图（Maven/Gradle）；仅用于信任的项目；
- `--experimental-channel <PROFILE:BUILD>`：启用实验性规范通道。

### Strict 未使用代码检查

`strict` 预设启用两条仅诊断的语义规则（默认级别 `warn`）：

- `style/unused-local` 报告未使用的普通局部声明名（各变量声明符、`for` 初始化变量与增强 `for` 变量），诊断锚定名字而非整行。字段、资源、参数、模式变量与匿名占位符不在报告范围内；参数会参与遮蔽但自身不报告。单纯赋值左侧不算读取，复合运算、接收者调用、lambda 捕获与方法引用算读取；成员名不算对同名局部的读取。
- `style/unused-method` 报告在当前项目中未发现调用的私有与包可见方法。私有方法在整份文件（含嵌套类）范围内检查；包可见方法仅在完整项目视图下检查（`jux check` 的项目范围，不适用于 detached 的 `--classpath` 视图或仅局部的编辑器分析），覆盖同包所有已登记源码（含测试、未选中文件与覆盖源）。跳过构造器、无源码体的方法、`public`/`protected` 方法、接口隐式公开方法、`main` 入口、注解方法、序列化钩子、覆盖/实现方法及合成方法；继承关系不确定且可能构成覆盖的方法也会保守跳过。每个视图对项目调用与 `::` 方法引用解析一次；未解析或存在歧义的引用不能作为已调用证据，解析到无关类型同名方法的调用也不计入。诊断会说明“在当前项目中未发现调用”，并提示反射无法完全判定。

两条规则都不提供自动修复（局部变量初始化可能有副作用，方法也可能被反射调用），`jux lint` 不会执行它们。`jux check` 与 `jux lsp` 共用同一检查，编辑器在全局索引就绪后可获得项目级结果。

### 模型、外部依赖与 `--sync`

默认情况下 `jux check` **不运行构建工具**：

- 对于原生项目，读取 `jux.toml`、`jux.lock` 与本地依赖缓存。没有 `jux.lock` 且所有依赖表（compile/provided/runtime/test、BOM 与注解处理器）均为空的原生项目（例如 `jux init` 刚生成的项目）视为已知空依赖图：不输出 partial note，测试编译视图仍包含模块主输出。已有锁文件即使所有依赖表均为空也仍会校验；过期/损坏的锁文件、无法访问的锁路径与缺失 JDK 不会被静默当作完整项目。
- 对于 Maven/Gradle 项目，使用静态发现模型；外部依赖或动态生成源码可能不完整，stderr 会输出 `note: partial project model: ...`，部分符号无法验证；
- 可用 `--classpath` 手动提供搜索路径，或在信任项目构建脚本时运行 `jux check --sync`（调用 Maven/Gradle 导出编译视图）。显式 `--classpath` 是 detached 视图，不会仅因 detached 就报告 partial，只有真实模型缺口才产生 note；缺口没有具体详情时输出 `compilation information is incomplete`。
- 测试视图提示（`note: partial test compilation for <module>: test graph unavailable; run jux sync`）只针对实际被选中文件或 stdin 使用到测试视图的模块输出，每个模块按模型顺序仅输出一次。只检查主源码以及空的或不存在的测试目录不会触发该提示。存在依赖但缺少锁文件时，只检查主源码仅报告项目级 partial note；检查测试 Java 文件时才追加对应模块的测试视图提示。
- 无依赖的 `/// jux` 脚本无需 `--sync` 或 `--classpath`，两类 note 都不会输出；声明了依赖或 BOM、尚未同步且未显式提供 `--classpath` 的脚本仍会输出脚本依赖提示，且优先于通用缺口提示。

`--release` 选择目标版本的标准库视图（按 JEP 247 区分历史 `ct.sym`、同版本 `lib/modules` 与当前 JDK 映像）；`--source` 与 `--target` 则保持本机 JDK 的 API 视图。未指定 JDK 且无可用平台视图时，平台 API 相关诊断可能缺失或呈现为部分模型。

### 修复、格式与 stdin

- `--fix` 写入安全修复（含具备语义证明的未使用 Import 清理）；`--unsafe-fixes` 额外允许不安全修复；
- `--fmt --fix` 在修复后执行排版；单用 `--fmt` 只检查格式；
- TTY 输出下使用 `--fix` 时，诊断之后同样向 stderr 写入一行 `Applied N fixes; M diagnostics remaining`。`N` 只统计实际采用且改变源码的修复（格式修改不计入；无变化时为 `0`），`M` 为最终诊断数。JSON、SARIF 与 Checkstyle 不包含该汇总；
- `--stdin-filename <PATH> --fix` 把修复后的源码写到 stdout，诊断写到 stderr，并抑制项目 partial-model 与测试缺图两类 note；
- TTY 诊断路径使用与 `jux fmt` 相同的当前目录规范化方式；结构化格式与 stdin 虚拟文件名不变；
- 文件写回采用保留原内容的检查替换，避免覆盖检查期间被外部修改的文件。

退出码与 `jux lint` 相同：诊断错误（或 `--deny-warnings` 下的警告、`--fmt` 下的格式差异）返回 1；清单、配置、模型或工具错误返回 2。

## CI 推荐配置

```sh
jux fmt --check src
jux check --fmt --deny-warnings
```

若项目依赖外部仓库，先执行 `jux sync --locked`，再在离线环境 `jux build --locked --offline`、`jux test --locked --offline`。Checkstyle 规则迁移见[从 Checkstyle 与 EditorConfig 迁移](../migration/from-checkstyle.md)，规则与配置的完整字段见 [`jux.toml` v1 规范](../reference/jux-toml-v1.md)。
