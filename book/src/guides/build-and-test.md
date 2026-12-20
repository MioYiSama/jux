# 构建与测试

jux 的原生构建由 Rust 侧的项目/依赖/调度引擎与常驻的 Java 编译服务 `jux-javacd` 共同完成：Rust 负责模块 DAG、锁定、缓存键、增量扫描与产物清理，`jux-javacd` 调用目标 JDK 的 `javax.tools.JavaCompiler` 生成标准 `.class` 文件。

## 构建：`jux build`

```sh
jux build
jux build --test-targets
jux build --locked --offline
jux build --stats-json
jux build -p com.example:app --jdk temurin-21
```

| 参数 | 说明 |
| :--- | :--- |
| `-p, --package <PACKAGE>` | 选择 Workspace 模块（模块 ID 或唯一包名）。 |
| `--test-targets` | 同时编译测试源码。 |
| `--locked` | 要求使用现有且与清单一致的 `jux.lock`，不修改锁文件。 |
| `--offline` | 不访问网络，不使用无法从本地缓存满足的依赖或 JDK。 |
| `--no-daemon` | 直接启动 `javac` 子进程，不连接常驻 `jux-javacd`。 |
| `--jdk <SPEC_OR_PATH>` | 选择工具链规格或 JDK 主目录。 |
| `--stats-json` | 以 JSON 打印本次构建实际完成的工作统计：`enumerated_paths`、`files_stat_checked`、`files_hashed`、`bytes_read`、`javac_modules_invoked`、`cache_hits`、`abi_avoided_downstream`。 |

默认输出目录固定为：

- 主输出：`target/classes`
- 测试输出：`target/test-classes`
- APT 生成源码：`target/jux/generated-sources/apt/main` 与 `target/jux/generated-sources/apt/test`
- 构建状态与任务缓存状态：`target/jux/...`

源码、资源与测试源码根由 `[sources]` 配置，默认分别为 `src/main/java`、`src/main/resources`、`src/test/java`、`src/test/resources`。

### 锁定与同步

原生项目提交 `jux.lock`。构建前的依赖处理遵循：

- 默认：若 `jux.lock` 存在且 `manifest-hash` 与当前清单一致，则使用锁文件；若不存在或已过期，会重新求解并写入锁文件（`--offline` 时仅使用本地可用信息）。
- `--locked`：**不修改锁文件**；锁文件缺失或过期直接报错。
- `--offline`：不访问网络；如果所需 artifact 不在内容寻址缓存（CAS）中则报错。配合 `--locked` 可在 CI 中验证完全可离线构建。

相关命令：

```sh
jux lock              # 确保 jux.lock 存在且新鲜（过期则重写）并填充 CAS；--check 只校验，--offline 不联网
jux sync              # 按锁文件把所需 artifact 下载/校验到 CAS（锁过期时先重新求解）
jux sync --locked     # 要求锁文件新鲜且不修改它
jux tree --scope compile
jux clean
```

`jux clean` 删除各模块受管的 `target/classes`、`target/test-classes` 与 `target/jux` 目录，并检查受管输出不会包含其它模块根目录或源码输入。`jux pack` 生成的 JAR 不在 `clean` 的删除范围内。

### 常驻编译服务 `jux-javacd`

- 每个目标 JDK 对应一个独立的守护进程；通过带长度前缀的二进制帧协议通信，不依赖 Java 外部库。
- 守护进程在内存中复用编译器与文件管理器元数据，显著降低反复调用 `javac` 的启动成本。
- 编译器诊断在 `jux-javacd` 的边界上把 `javax.tools.Diagnostic` 的 UTF-16 偏移显式转换为 UTF-8 坐标，因此包含中文或 4 字节 Emoji 的源码也能精确渲染。
- 空闲时自动退出；不可用或使用 `--no-daemon` 时回退为直接运行 `javac` 子进程。
- 运行常驻编译服务需要宿主机具备 JDK 17+ 来启动守护进程 JVM。目标字节码与语言级别仍可设置 Java 8–25；当目标 JDK 本身满足宿主条件时优先使用目标 JDK。

### 增量构建与缓存策略

构建器采用保守的缓存与增量策略：

- **Stat-First 扫描**：先比较 `(mtime, size)` 等文件元数据，再对发生变化的输入计算 BLAKE3 摘要。
- **Workspace DAG 调度**：模块间按依赖并发构建；`[dependencies]` / `path` 模块依赖形成无环图。
- **有序 Action Key**：classpath / modulepath / processor path 的顺序、编译器选项、目标版本与输入摘要共同决定缓存键，顺序不同不会命中同一份结果。
- **Public ABI Compile Avoidance**：只修改方法体时，如果公开 ABI 指纹未变（包括 `public static final` 常量值），可跳过下游重新编译；修改常量值会触发下游重编。
- **注解处理器缓存策略**：
  - 未声明处理器时追加 `-proc:none`，按纯编译缓存；
  - 只有 `org.projectlombok:lombok` 时按 Lombok 输入缓存，并自动纳入向上查找到的 `lombok.config`（直到 `config.stopBubbling = true`）；
  - 其它处理器默认**不缓存**；只有显式声明 `cache = "unsafe-allow"` 且提供非空 `extra-inputs` 时才按声明输入缓存；
  - 未知处理器且未声明策略的编译结果不会进入共享缓存，避免错误复用。
- **生成源码纳入输入**：受管生成源码根（APT 输出）显式纳入扫描与摘要，不会因为被 `.gitignore` 忽略而漏算。
- **陈旧产物清理**：删除源码、删除内部类或注解处理器不再生成某个辅助类后，增量构建会删除对应的旧 `.class`，使增量输出与干净构建的文件集合一致；若下游仍引用已删除的类，增量构建会像干净构建一样以编译错误失败。

构建失败时，若 `jux-javacd` 返回了编译诊断，jux 会把模块名与诊断输出到 stderr 并以退出码 `2` 结束。

## 运行：`jux run`

```sh
jux run -- arg1 arg2
jux run --main com.example.App -- --flag value
```

项目模式下，`jux run` 读取当前（或 `-p` 选中的）模块的 `[package].main`，可用 `--main` 覆盖；要求类名合法。构建完成后：

- 若输出目录含 `module-info.class`，按模块方式以 `--module-path ... --module <模块名>/<主类>` 启动；
- 否则以 `-classpath ... <主类>` 启动；
- 若清单启用 `[toolchain].preview = true`，添加 `--enable-preview`；
- `--` 之后的参数原样传给应用。

`jux run` 也支持直接运行单个 `.java` 文件（JEP 512 紧凑源文件与 `/// jux` 头），详见[单文件脚本](scripts.md)。脚本模式不允许使用 `--package` 或 `--locked`。

## 测试：`jux test`

```sh
jux test
jux test --format json
jux test --filter com.example.AppTest
jux test --cache
jux test -p com.example:app
```

`jux test` 编译测试源码（以及依赖的主源码），并通过内嵌的 JUnit Platform 启动器在独立测试 JVM 中执行测试。多个独立模块按有界并发（最多 4 个 JVM）运行。

### 测试缓存

- **默认每次真实执行**，不默认复用缓存结果，避免“假绿”。
- 只有当 `[test] pure = true` 且命令行显式传入 `--cache` 时，才允许复用已通过的纯测试结果；测试失败、中止或未执行任何调用时不会缓存。
- `pure = true` 会把测试 JVM 的环境变量清空，仅保留 `[test].env-allowlist` 中列出的变量（Windows 额外保留 `SystemRoot`、`WINDIR`）；缓存键包含 `[test].jvm-args`、过滤条件、类路径与输出类文件。
- 测试依赖、`jvm-args` 与环境白名单在 [`jux.toml` v1 规范](../reference/jux-toml-v1.md) 的 `[test]` 中配置。

### 筛选与报告

- `--filter <FILTER>`：选择匹配的测试类或测试调用。
- `--format <tty|json>`：默认 TTY 摘要；JSON 输出结构化报告：

```json
{
  "discovered_tests": 12,
  "executed_invocations": 14,
  "passed": 13,
  "failed": 1,
  "skipped": 0,
  "aborted": 0,
  "failures": ["..."]
}
```

（实际字段名以 `jux test --format json` 输出为准，见 [CLI 参考](../reference/cli.md)。）

退出码：全部通过返回 `0`；存在失败测试返回 `1`；编译、配置或工具错误返回 `2`。

启动测试需要本机可用的 JDK 17+（作为测试启动器的宿主 JVM）。目标测试代码可以使用项目声明的较旧或较新语言级别。

## 打包：`jux pack`

```sh
jux pack
jux pack -p com.example:lib --locked --offline
```

`jux pack` 先执行普通构建（不编译测试），然后把 `target/classes` 中的编译产物与资源打成一个**确定性 thin JAR**：

- 输出路径：`target/<name>-<version>.jar`（未设置版本时用 `0.0.0`）；
- 若 `[package].main` 已配置，写入 `Main-Class`，并校验类名格式；
- 所有条目按 UTF-8 名称排序，包含生成的 `META-INF/MANIFEST.MF`，忽略 `target/classes` 中已有的 manifest；
- 使用固定的 DOS 时间戳、固定 Unix 权限与不压缩存储，使相同编译输出得到逐字节相同的 JAR；
- 遇到符号链接会报错，不会跟随打包；
- 先写临时文件再原子替换目标 JAR。

这是 thin JAR：不内嵌依赖、不做 shading/relocation/SPI 合并，也不会生成 `Class-Path`。运行打包结果时请自行提供依赖 classpath / module-path，或继续使用 `jux run` / `jux x`。

## 声明式任务：`jux task`

```toml
[tasks.build]
run = "jux build"

[tasks.verify]
depends = ["build"]
inputs = ["src/**/*.java", "jux.toml"]
outputs = ["target/classes/**"]
run = "jux check --fmt"
cwd = "."
env = { CI = "1" }
```

```sh
jux task --list
jux task build
jux task verify --no-cache
jux task verify -p com.example:app
```

- `depends` 先执行同模块的依赖任务；循环依赖报错。
- `inputs` / `outputs` 为相对模块根目录的文件、目录或 glob；禁止绝对路径与 `..`。输入内容与输出内容纳入任务缓存键。
- 仅当 `inputs` 与 `outputs` 均非空、输出存在，且 `run`、`cwd`、`env`、输入与输出的摘要和 `target/jux/state/task-<hash>.txt` 中记录一致时才跳过执行。`--no-cache` 强制忽略缓存。
- `run` 在 Unix 上通过 `sh -c` 执行，在 Windows 上通过 `cmd /C` 执行；省略 `run` 时只执行前置依赖。
- Workspace 根清单中的任务可从根目录直接执行（同名时优先于模块任务）；多模块下可用 `-p` 选择模块。`--list` 在单模块项目中直接列出名称；在 Workspace 中先列出根清单任务名，再按 `<module-id>:<task>` 列出成员任务。缓存文件为模块根下 `target/jux/state/task-<blake3(任务名)>.txt`，内容为输入摘要与输出摘要。

## Workspace

根清单 `[workspace]` 声明 `members`、`exclude` 与解析器 `resolver`（默认 `pubgrub`，可选 `maven-compat`），共享工具链、依赖与 BOM：

```toml
[workspace]
members = ["modules/*"]
exclude = ["modules/legacy-sandbox"]
resolver = "pubgrub"

[workspace.toolchain]
java = "21"

[workspace.dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"com.example:common" = { path = "modules/common" }
```

- 每个成员目录必须有 `jux.toml` 且声明非空 `[package].name`。
- 成员通过 `[toolchain] workspace = true` 与依赖表中的 `{ workspace = true }` 继承根声明；本地 `path` 依赖只能指向 Workspace 成员，模块依赖图不得成环。
- 整个 Workspace 根目录维护唯一一份 `jux.lock`。
- 所有模块 ID（`group:name`，省略 `group` 时为 `name`）必须唯一。

## CI 示例

```sh
jux fmt --check src
jux check --fmt --deny-warnings
jux sync --locked
jux build --locked --offline --test-targets
jux test --locked --offline --format json
```

需要完整测试与外部导出对照的 CI 环境请准备 JDK 21、Maven，以及 Gradle 9.9.4。参见[性能剖析与 jux explain](profiling-and-explain.md) 了解 `--stats-json` 与追踪方法。
