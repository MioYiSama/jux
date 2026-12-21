# CLI 参考

`clean`、`pack`、`explain` 和 `migrate` 的终端输出将工作目录内的路径显示为相对路径，统一使用 `/`。`explain` 同时显示 Java 修饰符和 JVM 十六进制标志；JSON 输出保留原始路径与数值。

`jux` 是单一可执行文件，共有 **21 个顶层子命令**，另带 `jux jdk` 的 8 个子命令。`jux --help` 列出顶层命令，`jux <command> --help` 查看参数详情；所有子命令都支持 `--version`。

```text
jux build      编译 Workspace 目标
jux test       编译并运行 JUnit 测试
jux run        运行 Java 项目或单文件脚本
jux x          从 Maven 仓库解析并运行应用（别名 juxx）
jux task       运行声明的开发者任务
jux init       创建原生 jux 项目
jux add        向清单添加 Maven 依赖
jux remove     从清单移除 Maven 依赖
jux lock       生成或校验 Workspace 锁文件
jux sync       按锁文件解析依赖并填充缓存
jux tree       显示各模块的依赖树
jux clean      删除受管的构建输出
jux pack       编译并打包为 thin JAR
jux fmt        格式化 Java 源文件（零 JVM、保留注释）
jux lint       单文件语法与规则检查
jux check      项目级语法、语义与 Lint 检查
jux lsp        启动语言服务器
jux migrate    迁移现有工具配置
jux jdk        安装与切换 JDK 工具链
jux metadata   导出项目编译视图
jux explain    解释类或成员的解析来源
```

## 退出码约定

| 退出码 | 含义 |
| :--- | :--- |
| `0` | 成功（或检查命令未发现需要失败的问题）。 |
| `1` | 发现代码问题：`fmt --check` / `fmt --diff` 存在需要重排的文件；`lint` / `check` 存在错误级诊断，或在 `--deny-warnings` 下存在警告；`check --fmt` 存在格式差异（`format/not-formatted` 错误）；`test` 存在失败测试；`explain` 查询的类/成员不可见。 |
| `2` | 用法、清单/配置、I/O、依赖解析、构建/编译、工具调用或追踪初始化/刷新失败；错误信息输出到 stderr。clap 参数解析错误也退出 2。 |

`jux lint` 与 `jux check` 默认只在存在 `error` 级诊断时返回 1；警告需要 `--deny-warnings` 才会导致失败。`jux fmt` 写入模式在配置/I/O 错误时返回 2。`jux run` 与 `jux x` 会转发被运行 Java 进程的退出码；`jux task` 中命令失败按工具错误返回 2。

## 全局环境变量

| 变量 | 作用 |
| :--- | :--- |
| `JUX_HOME` | 使用统一的 jux 根目录（同时派生配置、缓存、JDK 与代理目录）。 |
| `JUX_CACHE_DIR` / `JUX_CACHE` | 覆盖缓存目录；优先于平台默认位置与 `JUX_HOME` 下的 `cache/`，其中 `JUX_CACHE_DIR` 优先于 `JUX_CACHE`。 |
| `JUX_CONFIG_HOME` | 仓库凭据文件 `credentials.toml` 所在目录；未设置时使用平台配置目录。 |
| `JUX_JDK` | 工具链选择器（优先级低于显式 `--jdk` / `+spec`，高于项目声明）。 |
| `JUX_JDK_MIRROR` | JDK 下载镜像：`cernet`、`upstream` / `off` / `none`，或自定义基础 URL。 |
| `JUX_JDK_REGION_PROBE` | 显式设为 `network` 时允许在本地 locale/timezone 无法判断中国区域后联网查询国家代码（缓存 24 小时）；默认关闭，不发生网络探测。 |
| `JUX_JDK_INDEX_URL` | 覆盖 JDK 稀疏索引地址。 |
| `JUX_REPO_<ID>_TOKEN` | 仓库 `<ID>` 的 Bearer/令牌凭据（`<ID>` 转为大写，非字母数字字符替换为 `_`，如 `my-repo` → `JUX_REPO_MY_REPO_TOKEN`）。 |
| `JUX_REPO_<ID>_USERNAME`、`JUX_REPO_<ID>_PASSWORD` | 仓库 `<ID>` 的基本认证凭据（转换规则同上；两者需同时设置）。 |
| `JUX_TRACE_CHROME` | 非空时把 Chrome Trace JSON 写入指定路径（见[性能剖析](../guides/profiling-and-explain.md)）。 |
| `NO_COLOR` | 非空时影响 `explain --color auto` 等彩色输出。 |

仓库凭据也可以存放在 `$JUX_CONFIG_HOME/credentials.toml`（Unix 要求权限 `0600`），或只读回退读取 `~/.m2/settings.xml`。**任何凭据都不得写入 `jux.toml`、脚本头或 `jux.lock`。**

---

## 项目与依赖

### `jux init`

```text
jux init [--name <NAME>] [--group <GROUP>] [--lib | --bin]
```

创建新的原生项目。`--name` 默认取当前目录名，`--group` 默认 `com.example`；`--bin` 为默认，生成 `src/main/java/<group path>/App.java`，`--lib` 生成无主类的库类；两者互斥。生成的 `[package].version` 为 `0.1.0`，`[compile].release` 取检测到的 JDK 17/21/25 LTS，否则为 `21`。两种模板生成后即符合默认格式化布局（2/4 空格），`jux fmt --check` 可直接通过，不会写入格式配置或锁文件。会创建或更新 `.gitignore` 添加 `/target/`，并拒绝覆盖已存在的 `jux.toml` 或源码文件。写入前会用严格清单校验验证生成的 `jux.toml`。

### `jux add`

```text
jux add <COORDINATE> [--dev | --runtime | --provided | --processor | --bom]
        [-p <PACKAGE>] [--offline] [--no-sync]
```

向选中的模块清单添加依赖。`<COORDINATE>` 为 `group:artifact[:version]`。

- 作用域标志互斥；默认写入 `[dependencies]`，`--dev` → `[test-dependencies]`，`--runtime` → `[runtime-dependencies]`，`--provided` → `[provided-dependencies]`，`--processor` → `[annotation-processors]`，`--bom` → `[boms]`。
- `--package` / `-p` 选择模块（模块 ID 或唯一包名）；否则使用包含当前目录的模块。
- 显式版本按原样使用；省略版本时向仓库查询最新稳定版本（过滤 `-SNAPSHOT` 与常见预发布限定符）。`--offline` 下省略版本会报错，要求显式给出。
- 更新已有依赖时保留原有 TOML 装饰与其他字段；保留注释编辑，重新校验清单后原子替换，并默认刷新 `jux.lock`。`--no-sync` 只修改清单。

### `jux remove`

```text
jux remove <COORDINATE> [--dev | --runtime | --provided | --processor | --bom]
           [-p <PACKAGE>] [--no-sync]
```

从对应依赖表移除 `group:artifact`。坐标必须正好两段。保留注释与格式；空表头不会删除。缺少键或表时报错且不写文件；默认刷新锁文件，`--no-sync` 跳过。

### `jux lock`

```text
jux lock [--check] [--offline]
```

生成、刷新或校验 Workspace 根目录的 `jux.lock`。`--check` 只检查现有锁文件存在且 `manifest-hash` 与清单一致，不修改文件也不下载 artifact；`--offline` 不访问网络。非 `--check` 模式下，锁文件缺失或 `manifest-hash` 过期时会重新求解并原子写入，并确保锁定的 artifact 已下载、校验并进入 CAS（`--offline` 只使用本地缓存）。

### `jux sync`

```text
jux sync [--locked] [--offline]
```

按 `jux.lock` 确保锁定的 artifact 已下载并通过 SHA-256 校验、填充内容寻址缓存（CAS）。未指定 `--locked` 时，若锁文件缺失或过期会先重新求解并写回；`--locked` 要求锁文件存在且新鲜，绝不修改锁文件；`--offline` 不访问网络或安装 JDK。该子命令面向原生 `jux.toml` Workspace；Maven/Gradle 项目的编译视图导出通过 `check` / `metadata` / `explain` / `lsp` 的 `--sync` 选项触发。

### `jux tree`

```text
jux tree [-p <PACKAGE>] [--scope <compile|runtime|test-compile|test-runtime|processor>]
```

按模块显示所选作用域内的依赖树。直接依赖列在模块下，传递依赖缩进显示在引入它的依赖下。`(*)` 表示已展开过的子树或循环引用。无依赖时只显示模块名。`--scope` 默认 `compile`；`test-runtime` 的别名是 `test`。要求锁文件存在且新鲜。

### `jux clean`

```text
jux clean
```

删除 Workspace 各模块的受管输出目录：`target/classes`、`target/test-classes` 与 `target/jux`。删除前检查这些目录不包含其它 Workspace 模块或源码输入；不会删除 `jux pack` 生成的 JAR（或每个模块 `target/` 目录顶层的其它 `.jar` 文件）。成功清理后，保留的顶层普通 `.jar` 文件（扩展名按 ASCII 大小写不敏感匹配，不跟随符号链接）会按路径排序去重后写入 stderr：`kept JAR: <path>`；嵌套 JAR 与符号链接 JAR 不列出，缺失的 target 目录跳过，枚举目录出错会带路径失败；没有保留 JAR 时不输出。

### `jux pack`

```text
jux pack [-p <PACKAGE>] [--locked] [--offline] [--no-daemon]
```

编译选中模块（不编译测试）并把 `target/classes` 打包为 `target/<name>-<version>.jar`（未设置版本时为 `0.0.0`）。若 `[package].main` 存在则写入 `Main-Class`。产物是确定性 thin JAR：条目排序、固定时间戳、权限与不压缩存储；遇到符号链接报错；通过临时文件原子替换。支持 `--locked` / `--offline` 与 `--no-daemon`。

---

## 构建与运行

### `jux build`

```text
jux build [-p <PACKAGE>] [--test-targets] [--locked] [--offline]
          [--no-daemon] [--jdk <SPEC_OR_PATH>] [--stats-json]
```

编译选中模块或整个 Workspace。`--test-targets` 同时编译测试源码；`--no-daemon` 绕过 `jux-javacd` 直接运行 `javac`；`--stats-json` 以 JSON 输出构建工作量统计。详见[构建与测试](../guides/build-and-test.md)。

### `jux test`

```text
jux test [-p <PACKAGE>] [--filter <FILTER>] [--cache] [--format <tty|json>]
         [--locked] [--offline] [--no-daemon] [--jdk <SPEC_OR_PATH>]
```

编译并执行 JUnit 测试。默认每次真实执行；`--cache` 仅在 `[test].pure = true` 时复用通过的纯测试结果。`--filter` 选择匹配的测试类或调用；`--format json` 输出结构化报告（`discovered_tests`、`executed_invocations`、`passed`、`failed`、`skipped`、`aborted`、`failures`）。有失败测试返回 1。

### `jux run`

```text
jux run [--main <CLASS>] [-p <PACKAGE>] [--locked] [--offline]
        [--no-daemon] [--jdk <SPEC_OR_PATH>] [--] [ARGS...]
jux run <SCRIPT.java> [ARGS...]
```

运行项目主类或单文件脚本。项目模式要求 `[package].main` 或 `--main`；脚本模式根据第一个参数是否以 `.java` 结尾识别，禁止 `--package` 与 `--locked`。`--` 之后的参数传给应用。详见[单文件脚本](../guides/scripts.md)。

### `jux x`

```text
jux x [--jdk <SPEC>] [--main <CLASS>] [--resolver <pubgrub|maven-compat>]
      [--offline] [--repository <ID=URL>]... <COORDINATE> [ARGS...]
```

在隔离缓存中解析并运行 Maven 应用的运行期传递依赖，不读取或修改当前 Workspace。`<COORDINATE>` 为 `group:artifact[:version]`；`--main` 覆盖 JAR 的 `Main-Class`；`--resolver` 默认 `pubgrub`，`maven-compat` 采用 Maven 纯 POM 与最近定义优先规则；`--repository` 可重复指定替代 Central 的仓库。通过 `jux jdk setup-proxies` 安装的 `juxx` 别名等价于 `jux x`。

### `jux task`

```text
jux task [<NAME>] [--list] [--no-cache] [-p <PACKAGE>]
```

执行 `[tasks.<name>]` 声明的任务。必须给出任务名或 `--list`；`--no-cache` 忽略任务输入/输出缓存强制运行；`--package` 选择模块。对每个因缓存真正跳过的任务，jux 按执行顺序向 stderr 写入一次 `{name}: up-to-date (cached)`（共享依赖不重复报告），不改变任务 stdout；首次运行、输入变化、输出缺失与 `--no-cache` 不输出该提示。详见[构建与测试](../guides/build-and-test.md)。

---

## 代码质量

### `jux fmt`

```text
jux fmt [PATH...] [--check] [--diff] [--stdin-filename <PATH>]
        [--style <google|palantir|standard>] [--line-width <N>]
        [--indent-width <N>] [--config <FILE>] [--threads <N>]
```

格式化 Java 源文件（默认当前目录）。`--check` 与 `--diff` 不写盘且互斥，发现需要重排时返回 1；`--stdin-filename` 从 stdin 读取并按该路径解析配置，不能与位置参数 `PATH` 同时使用；冲突组合以退出码 2 拒绝。TTY 输出与 unified diff 头中，cwd 下的路径显示为相对路径并去掉开头 `./`（不会出现 `a/./...`），cwd 之外的路径保留原样，Windows 路径分量显示为 `/`；实际读写路径不变。`--config` 指定配置文件；`--threads 0` 自动。详见[格式化与 Lint 检查](../guides/formatting-and-linting.md)。

### `jux lint`

```text
jux lint [PATH...] [--fix] [--unsafe-fixes] [--format <tty|json|sarif|checkstyle>]
         [--preset <minimal|recommended|strict>] [--select <LIST>] [--ignore <LIST>]
         [--deny-warnings] [--config <FILE>] [--stdin-filename <PATH>]
         [--color <auto|always|never>] [--threads <N>] [--list-rules]
```

单文件语法与规则检查（Tier 1）。`--fix` 应用安全修复，`--unsafe-fixes`（需配合 `--fix`）允许不安全修复；`--stdin-filename` 搭配 `--fix` 时把修复源码写到 stdout，诊断写到 stderr。TTY 输出下 `--fix` 在诊断之后向 stderr 写入一行 `Applied N fixes; M diagnostics remaining`（`N` 为实际采用且改变源码的修复数，格式化修改不计入；JSON/SARIF/Checkstyle 不包含该行），TTY 源码路径按当前目录规范化展示。`--format sarif` 对 `jux lint` 只列出 Tier 1 语法/单文件规则（`jux check` 则包含两层规则），保留注册顺序，并在没有结果时仍输出规则元数据。`--list-rules` 列出完整 56 条规则目录。strict 的语义规则（`style/unused-local`、`style/unused-method`）不由 `jux lint` 执行，需使用 `jux check` 或 LSP。详见[格式化与 Lint 检查](../guides/formatting-and-linting.md)。

### `jux check`

```text
jux check [PATH...] [--fix] [--unsafe-fixes] [--fmt]
          [--format <tty|json|sarif|checkstyle>] [--preset ...]
          [--select <LIST>] [--ignore <LIST>] [--deny-warnings]
          [--config <FILE>] [--stdin-filename <PATH>] [--color ...] [--threads <N>]
          [--project <FILE>] [--module <ID>] [--jdk <SPEC_OR_PATH>]
          [--release <N> | --source <N> --target <N>]
          [--add-modules <LIST>] [--classpath <ENTRIES>] [--sync]
          [--experimental-channel <PROFILE:BUILD>]
```

项目级语法、语义与 Lint 检查。继承 `jux lint` 的检查与输出参数；`--fmt` 同时检查格式，`--fmt --fix` 在修复后排版。TTY 输出下 `--fix` 同样在诊断后向 stderr 写入一行 `Applied N fixes; M diagnostics remaining`；TTY 源码路径按 `jux fmt` 规则规范化。SARIF 同时包含 Tier 1 与 Tier 2 规则。`--project` 读取显式 `jux-project.json`；`--module` 选择模块；`--release` 使用目标版本标准库视图，`--source` 与 `--target` 必须成对给出并保留本机 JDK 的 API 视图；`--add-modules` 添加平台模块；`--classpath` 使用独立的 detached 类路径；`--sync` 运行构建工具导出模型；`--experimental-channel` 启用实验规范通道。strict 预设增加语义规则 `style/unused-local` 与 `style/unused-method`（不提供自动修复；包可见方法只在完整项目视图检查，不适用于 detached 的 `--classpath`）。partial 提示只针对真实缺口：无依赖且无 `jux.lock` 的原生项目视为完整，测试缺图提示仅当被检查文件实际使用对应模块测试视图时按模块输出一次，stdin `--fix` 抑制两类 partial note；缺失 JDK 与过期/损坏锁文件不会被静默忽略。详见[格式化与 Lint 检查](../guides/formatting-and-linting.md)。

---

## 编辑器与诊断

### `jux lsp`

```text
jux lsp [--stdio] [--listen <ADDR> | --connect <ADDR>]
        [--project <FILE>] [--jdk <SPEC_OR_PATH>] [--auto-sync]
```

启动语言服务器。默认 stdio；`--listen` / `--connect` 用于 TCP 调试（无身份认证，仅可信环境）；`--project` 读取显式模型；`--auto-sync` 在初始化时运行构建工具同步。详见 [LSP 与编辑器](../guides/lsp-and-editors.md)。

### `jux metadata`

```text
jux metadata [PATH] [--project <FILE>] [--format-version <0|1>]
             [--sync] [--jdk <SPEC_OR_PATH>] [--output <FILE>]
```

导出 `jux-project.json`。`--format-version` 默认 `1`（冻结的 v1），`0` 输出兼容旧消费者的 v0 投影（对非原生构建系统会省略 `test_compilation`，并剥离 v1 新增字段）；其它值报错。`--project` 读取已有模型；`--sync` 运行构建工具导出；`--output` 原子写入文件而不是 stdout。输出前会执行模型校验。规范见 [`jux-project.json` v1 规范](jux-project-json-v1.md)。

### `jux explain`

```text
jux explain [OPTIONS] <QUERY> [PATH]
```

解释类或成员（`Class#member`）解析来源、MR-JAR 选择、遮蔽与不可见原因。参数：`--project`、`--module`、`--release`、`--source` + `--target`、`--add-modules`、`--jdk`、`--classpath`、`--sync`、`--format <tty|json>`、`--color <auto|always|never>`。项目视图下，选中模块已有的主输出（`target/classes`）会在 module path 之后、依赖 classpath 之前查找，不会隐式构建或扫描测试输出；未构建的输出会跳过，显式 `--classpath` 走 detached 视图且不注入模块输出。`--release` 下本机 JDK `ct.sym` stub 的标签为 `host JDK ct.sym stub classfile <major>.<minor>`，显示实际 stub 版本。类/成员不可见时返回 1。详见[性能剖析与 jux explain](../guides/profiling-and-explain.md)。

---

## 环境与迁移

### `jux jdk`

```text
jux jdk list [--available]
jux jdk install <SPEC>
jux jdk use <SPEC>
jux jdk pin <SPEC>
jux jdk path [<SPEC>]
jux jdk uninstall <SPEC>
jux jdk adopt [<PATH>]
jux jdk setup-proxies
```

管理工具链、接管本地 JDK 并创建 Java 命令代理。`list` 输出 `id<TAB>home`；`list --available` 输出 `vendor<TAB>version<TAB>channel`；`install`/`path` 输出 JDK 主目录；`setup-proxies` 输出代理 `bin` 目录。详见 [JDK 管理与代理](../getting-started/jdk-and-proxy.md)。

### `jux migrate`

```text
jux migrate --from <checkstyle|maven> [PATH]
            [--editorconfig <PATH>] [--output <FILE>] [--dry-run]
```

转换现有配置：

- `--from checkstyle`：读取 Checkstyle XML（默认 `checkstyle.xml`），可选 `.editorconfig`（默认 XML 同目录）与输出（默认同目录 `jux.toml`），`--dry-run` 打印拟议 TOML；
- `--from maven`：读取 `pom.xml`（可显式给出路径），`--dry-run` 打印各模块拟议清单；单模块项目生成的根 `[workspace]` 保留 `resolver = "maven-compat"` 但省略 `members`，Reactor 项目则按 Maven 模块顺序写入 `members`，已有键与注释保留，重复迁移保持稳定；`--editorconfig` 与 `--output` 不适用于 Maven 迁移；
- 无法迁移的插件、模块或资源目录以 `not migrated: ...` 输出到 stderr。

详见[从 Checkstyle 与 EditorConfig 迁移](../migration/from-checkstyle.md)与[从 Maven 迁移](../migration/from-maven.md)。
