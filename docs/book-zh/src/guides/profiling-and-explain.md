# 性能剖析与 jux explain

本页介绍如何观察 jux 的运行耗时与构建工作量，以及如何用 `jux explain` 查清一个类或成员最终来自哪条搜索路径。

## 轨迹剖析：`JUX_TRACE_CHROME`

jux 内置零第三方依赖的 Chrome Trace Event 记录器，由环境变量 `JUX_TRACE_CHROME` 控制：

```sh
JUX_TRACE_CHROME=/tmp/jux-trace.json jux check
JUX_TRACE_CHROME=/tmp/jux-build.json jux build
```

- 设置 `JUX_TRACE_CHROME` 为一个非空文件路径即开启记录；未设置或为空字符串时禁用。
- 输出为 `{"traceEvents":[...]}` JSON，每个 span 是完整事件（`"ph":"X"`），包含 `name`、`cat`、`ts`、`dur`（微秒）、`pid`、`tid`。
- 可以直接在 [Perfetto](https://ui.perfetto.dev/) 或 `chrome://tracing` 中打开生成的 JSON；退出时 jux 会写入结束括号并刷新文件。
- 追踪在 `argv[0]` 代理分发与 `clap` 参数解析**之后**初始化，因此代理调用本身与命令行解析阶段不会产生事件。
- 初始化追踪文件失败会输出错误并以退出码 `2` 结束；退出时刷新失败会输出警告并以退出码 `2` 结束。
- 关闭追踪时，每个 span 只做一次原子读，不分配内存、不获取锁，对热路径影响极小。

当前覆盖的 span（按类别）：

- `cli`：名为 `cli` 的顶层粗粒度 span，以及 `fmt`、`lint`、`check`、`build`、`lsp` 子命令各自的 span；
- `parse`：`parse`（带字节数详情）、`parse_into_sink`、`parse_block`；
- `salsa_query`：`parse_skeleton`、`file_decl_shape`、`expanded_file`、`check_file`（带文件详情）、`infer_body`；
- `build`：`scan_inputs`、`abi_fingerprint` 与带模块详情的 `build_module`；
- `resolve`：带工作区详情的 `resolve_workspace` 与 `ensure_locked_artifacts`；
- `stub`：带文件详情的 `extract` 与 `load_stub_pack`；
- `classfile_index`：`decode_class`、`jar_open`、`jimage_open`、`ct_sym_open`；
- `javacd`：`compile_request`；
- `lsp`：`index_warmup`、`publish_diagnostics` 与带请求方法详情的 `lsp_request`。

记录器还支持计数器事件（`"ph":"C"`），类别 `workload` 下记录 `parse_skeleton`、`decl_shape`、`source_map`、`lower_body`、`infer_body` 等查询计数与语言服务器的 `pending_requests`，类别 `memory` 下由语言服务器每秒采样 `rss_bytes`。可以用 `jq` 快速汇总：

```sh
jq -r '.traceEvents[] | "\(.name)\t\(.dur / 1000) ms"' /tmp/jux-trace.json | sort -k2 -nr
```

### Perfetto 查看步骤

1. 运行命令生成 trace 文件，例如 `JUX_TRACE_CHROME=/tmp/jux.json jux check`；
2. 打开 <https://ui.perfetto.dev/>，点击 **Open trace file**，选择 `/tmp/jux.json`；
3. 在时间轴上查看 `cli` 与子命令 span 的耗时；同一时间轴上的多个 `tid` 表示不同工作线程。

### 构建统计与基准测试

- `jux build --stats-json` 以 JSON 打印本次构建实际完成的工作量（`BuildWorkloadStats`），字段为 `enumerated_paths`（`u64`，枚举的目录项）、`files_stat_checked`（检查元数据的文件数）、`files_hashed`（计算内容摘要的文件数）、`bytes_read`（为指纹读取的字节数）、`javac_modules_invoked`（实际调用的编译任务数）、`cache_hits`（复用的编译结果）与 `abi_avoided_downstream`（因 ABI 指纹未变而跳过的下游编译），适合在 CI 或本地比较增量效果。
- 仓库为纯 Rust 关键路径提供 `divan` 基准目标（需要 Rust 工具链；`classfile_bench` 需要 `JAVA_HOME` 指向 JDK 21 或 25）：

```sh
cargo bench -p jux_syntax --bench syntax_bench
cargo bench -p jux_fmt --bench fmt_bench
cargo bench -p jux_classfile --bench classfile_bench
cargo bench -p jux_sema --bench sema_bench
cargo bench -p jux_lint --bench lint_bench
cargo bench -p jux_stub --bench stub_bench
cargo bench -p jux_ide --bench ide_bench
```

- 性能验证应使用 release 构建（`cargo build --release` 或发布用的 `--profile dist`）。jux 当前不提供额外的公开内存剖析开关，可用操作系统自带采样工具或外部剖分器对 release 二进制采样。

## 类来源解释：`jux explain`

`jux explain` 在不启动 JVM、不修改项目的前提下，回答以下问题：

- 类 `com.foo.Bar`（或成员 `#member`）实际从哪条搜索路径条目加载？
- 如果来自 Multi-Release JAR（JEP 238），选中的是哪一层？
- 是否有更靠前的定义遮蔽了后面的定义？
- 为什么它在当前 `--release` / 平台 API 视图下不可见？

### 基本用法

```sh
jux explain java.lang.String
jux explain 'com.example.App#main'
jux explain org.slf4j.Logger
jux explain java.sql.Connection --release 17 --add-modules java.sql
jux explain --format json com.example.Foo
```

参数：

```text
jux explain [OPTIONS] <QUERY> [PATH]
```

| 参数 | 说明 |
| :--- | :--- |
| `<QUERY>` | 完全限定类名，可选后接 `#成员`（如 `com.example.App#main`）。 |
| `[PATH]` | 用于发现项目的文件或目录，默认 `.`。 |
| `--project <PATH>` | 读取显式的 `jux-project.json`；与 `--sync` 冲突。 |
| `--module <ID>` | 选择编译模块；与 `--classpath` 冲突。 |
| `--release <N>` | 按 Java API release 解析（与 `--source` / `--target` 冲突）。 |
| `--source <N>`、`--target <N>` | 覆盖源码级别与字节码目标（两者需同时给出），保留本机 JDK 的平台 API 视图。 |
| `--add-modules <LIST>` | 增加命名的系统模块（逗号分隔）。 |
| `--jdk <SPEC_OR_PATH>` | 选择已安装 JDK 或主目录。 |
| `--classpath <ENTRIES>` | 使用独立的宿主路径列表（Unix 用 `:`、Windows 用 `;` 分隔），不读取项目模型；与 `--project`、`--module`、`--sync` 冲突。 |
| `--sync` | 运行项目构建工具导出编译视图（仅信任项目时使用）。 |
| `--format <tty\|json>` | 人类可读输出或结构化 JSON。 |
| `--color <auto\|always\|never>` | TTY 着色策略（`NO_COLOR` 也会影响 auto）。 |

### 输出内容

TTY 输出按以下结构组织：

- 标题行：查询、模块 ID 与目标 Java 版本（`target Java N`）；
- `Platform:`：当前平台 API 模式（或 `no JDK selected`）；
- `Found:`：选中的来源（搜索角色与路径/位置）以及 classfile 主次版本、访问标志、`Signature`、成员描述符/标志/签名/常量值；若类存在但查询的成员缺失，则标记 `Class:` 并说明成员不可见原因。当选中项是从本机 JDK `ct.sym` 归档读取的平台类时，classfile 标签显示为 `host JDK ct.sym stub classfile <major>.<minor>`；其中是宿主机 stub 的实际版本，目标 release 与 `Platform: --release N (ct.sym)` 保持不变，非 stub 的 classfile 仍使用普通 `classfile` 标签。JSON 结构不变；
- `Not visible:`：不可见原因（例如被 `--release` 排除、MR-JAR 最低层高于目标 release、JAR 缺少 `Multi-Release: true`、平台 API 不可见或找不到等）；
- `Shadowed:`：后续被遮挡的候选定义（排在选中项之后的同路径定义不会覆盖winner）；
- `Partial project model:`：模型缺口列表，提示结果可能不完整。

`--format json` 输出对应的结构化对象，包含 `query`、`module`、`target_release`、`platform_mode`、`winner`、`shadowed`、`invisibility` 与 `completeness` 等字段。

### 搜索顺序与 MR-JAR 选择

解析按编译器的搜索路径角色从高到低检查：

1. `upgrade-module-path`；
2. 平台 API / `boot-classpath`（取决于 `--release` 或 `--source/--target` 的平台 API 模式）；
3. `module-path`；
4. 选中模块自己已编译的主输出（`target/classes`，compile 作用域）：仅非 detached 项目视图且该目录存在时加入，排在依赖 classpath 条目之前；若相同解析目录已在 classpath 中则跳过；
5. `class-path`（依赖条目）。

同一搜索路径角色内部严格保持有序，目录与 JAR 可以交错。对于 Multi-Release JAR，目标 release 决定选中哪一层（JEP 238）；若查询的同名类在更高层才出现而目标 release 较低，会报告不可见及原因。`--source/--target` 与 `--release` 对平台 API 的视图不同：`--release N` 使用目标版本的标准库视图；`--source` / `--target` 保留本机 JDK 的 API 视图，`effect` 体现在 `Platform:` 行与不可见原因中。

项目视图下，`jux explain` 只检查选中模块已有的主输出目录，不会隐式构建项目，也不扫描测试输出。`--module` 使用该模块自己的输出；未构建的主输出会被跳过（若没有其他来源提供该类或成员仍退出 1），显式 `--classpath` 走 detached 视图，不会注入模块输出。因此当模块自己的类获胜时，classpath 依赖中的同名定义会出现在 `Shadowed:` 下，JSON 的 `winner.origin` 也指向同一个模块输出目录。

当 `--release N` 选择本机 JDK 的历史签名归档（`Platform: --release N (ct.sym)`）时，检查的是该归档中的 stub，因此 `Found:` 行会带上实际宿主机 stub 版本与 `host JDK ct.sym stub classfile` 标签；例如 JDK 25 的 `ct.sym` 在 `--release 17` 下仍报告 `69.0`。

### 退出码

- `0`：类/成员可见（`invisibility` 为空）；
- `1`：类或成员不可见（存在 `invisibility` 原因）；
- `2`：查询格式错误、模型无效、读取归档失败等错误。

### 示例

```sh
$ jux explain java.lang.String
java.lang.String — module app, target Java 21
Platform: --release 21 (host jimage)     # 宿主 JDK 为 21 时；若是更新的宿主 JDK 则显示 --release 21 (ct.sym)
Found: java.base (/path/to/jdk/lib/modules)
  java/lang/String — classfile 65.0, public final (flags 0x0031)
  #equals (Ljava/lang/Object;)Z — public (flags 0x0001)
  ...
```

```sh
$ jux explain java.sql.Connection --release 17 --add-modules java.sql
java.sql.Connection — module app, target Java 17
Platform: --release 17 (ct.sym)
Found: java.sql (/path/to/jdk/lib/ct.sym)
  java/sql/Connection — host JDK ct.sym stub classfile 69.0, public abstract (flags 0x0601)
  ...
```

```sh
$ jux explain org.slf4j.Logger --format json | jq .winner.origin
```

如果模型是静态发现的 Maven/Gradle 项目，输出会列出 `Partial project model` 缺口；使用 `--sync` 或显式 `--project` 获取完整有序视图后再解释。刚初始化的无依赖原生项目即使没有 `jux.lock` 也视为完整项目，不会报告锁文件缺口；缺失 JDK、损坏锁文件与真实模型缺口仍会显示。`jux explain` 与 `jux check` / `jux lsp` 共享相同的 `CompilationView` 与类路径顺序，因此解释结果与检查行为一致。

## 排查工作流建议

1. 先确认模型是否完整：`jux metadata --sync --output jux-project.json`，或使用 `jux explain --format json` 查看 `completeness.gaps`；
2. 用 `jux explain` 定位类来源、遮蔽与 MR-JAR 层；
3. 用 `JUX_TRACE_CHROME` 查看命令级耗时，用 `jux build --stats-json` 对比增量构建工作量；
4. 对纯 Rust 热路径使用仓库内 `divan` 基准进行回归比较。
