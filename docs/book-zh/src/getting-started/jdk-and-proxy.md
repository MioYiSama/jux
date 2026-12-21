# JDK 管理与代理

jux 内置 JDK 管理器（`jux jdk`），可以下载、校验、安装、切换与接管本地 JDK，并通过 hardlink proxy 让 `java`、`javac` 等命令直接使用项目选定的工具链。

## `jux jdk` 子命令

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

| 子命令 | 行为 |
| :--- | :--- |
| `list` | 列出已安装或已接管的 JDK（输出 `id` 与安装目录）。加 `--available` 列出当前平台可下载的发行版、版本与通道。 |
| `install <SPEC>` | 从索引选择匹配的最新发行版，流式下载并校验 SHA-256，解压后原子发布到数据目录，输出 JDK 主目录路径。 |
| `use <SPEC>` | 设置全局默认 JDK，写入全局 `config.toml`。 |
| `pin <SPEC>` | 把工具链固定到当前目录的 `jux.toml` 的 `[toolchain]` 中。 |
| `path [<SPEC>]` | 解析工具链并输出 `JAVA_HOME` 路径。若全局配置 `auto_install = true` 且版本缺失，会按需安装。 |
| `uninstall <SPEC>` | 删除由 jux 安装的 JDK，或移除对已接管 JDK 的记录（不删除原目录）。 |
| `adopt [<PATH>]` | 接管已有 JDK 而不修改其原始安装。传入路径时接管该 JDK；省略路径时检测系统 JDK：只发现一个时直接接管，发现多个时列出并报错要求传入路径。 |
| `setup-proxies` | 在 jux 数据目录的 `bin/` 下创建 Java 工具代理（见下文），并输出该目录路径。 |

`SPEC` 是工具链选择器，常见形式包括 `21`、`temurin-21`、`25-ea`、`openjdk-25`、`graalvm-21` 等。发行商包括 `temurin`、`corretto`、`zulu`、`graalvm`、`openjdk`；`any` 表示不限制发行商。默认只匹配 GA（含 LTS）版本；显式请求 `-ea` 或清单中设置 `preview = true` 才使用 EA 通道。

受管归档覆盖 macOS、Linux 与 Windows 的 x86_64 / aarch64 平台；具体版本与发行商以 `jux jdk list --available` 为准。标准 Linux 归档不含 musl。

## 工具链解析优先级

多个命令（`build`、`run`、`test`、`check --jdk`、`explain --jdk`、`metadata --jdk`、`lsp --jdk`）与 proxy 共用同一套解析规则。优先级从高到低为：

1. **显式选择器**：命令行的 `--jdk <SPEC>`，或 proxy 模式的 `+<SPEC>` 参数（如 `java +25 -version`）；
2. **环境变量 `JUX_JDK`**；
3. **项目声明**：从当前目录逐级向上查找；在每个目录中先看 `jux.toml` 的 `[toolchain]`（或 `[workspace.toolchain]`），再看该目录的 `.java-version` 与 `.sdkmanrc`（`java=<spec>` 行）。最近目录中命中的声明优先；
4. **全局默认**：`config.toml` 中由 `jux jdk use` 写入的默认工具链。

[compile] 中的 `release` 等设置不会决定下载的 JDK 版本；工具链由上述选择链或 `[toolchain]` 决定。清单的 `[toolchain]` 支持字符串简写（如 `toolchain = "temurin-21"`）或表形式；`java`、`jdk`、`version` 是同一选择器的别名，同一时刻最多指定一个。`preview = true` 会在选择器中追加 `-ea`（若尚未包含），并在编译与运行脚本时启用 `--enable-preview`。

工作区成员可使用 `[toolchain] workspace = true` 继承根清单的 `[workspace.toolchain]`；根未声明工具链时会报错。详见 [`jux.toml` v1 规范](../reference/jux-toml-v1.md)。

## 代理（Hardlink Proxy）

执行：

```sh
jux jdk setup-proxies
```

会在 jux 数据目录的 `bin/` 下为以下工具创建指向当前 `jux` 可执行文件的链接（优先 hardlink，不支持时回退为符号链接或副本）：

```text
java  javac  jar  javadoc  jshell  jdeps  jcmd  jfr
javap jps  jstack jmap  jinfo  jstat  keytool  jlink
jmod  jpackage  serialver  rmiregistry  juxx
```

同时安装的 `juxx` 是 `jux x` 的别名。把该 `bin/` 目录放到 `PATH` 最前面即可接管 Java 命令：

```sh
export PATH="$(jux jdk setup-proxies):$PATH"
```

在 Windows 上把输出的目录加入 `PATH`。代理不会覆盖同名的无关文件；若目标路径已存在且既不是同一个可执行文件也不是相同内容的副本，命令会报错。

### Proxy 解析流程

当以 `java`、`javac` 等名字调用时，jux 在进入 `clap` 参数解析**之前**根据 `argv[0]` 分发：

1. 若首个参数以 `+` 开头（如 `+21`、`+temurin-21`、`+29-ea`），剥离 `+` 作为本次工具链选择器；
2. 否则读取 `JUX_JDK`；
3. 否则按项目声明链（`jux.toml`、`.java-version`、`.sdkmanrc`）查找；
4. 否则使用全局默认。

代理只解析本地已安装或已接管的 JDK，**不会联网安装**；未找到时向 stderr 输出诊断并以状态码 2 退出。找到目标 JDK 后，代理把 `JAVA_HOME` 设置为该 JDK 主目录，并直接运行对应工具：

- 在 macOS/Linux 上通过 `execve` 替换当前进程，不额外驻留进程，信号与退出行为透明；
- 在 Windows 上转发子进程控制台事件与退出码。

因为代理在 `clap` 解析与 trace 初始化之前分发，代理调用本身不会出现在 `JUX_TRACE_CHROME` 轨迹中。

## 下载、镜像与安全

- **SHA-256 强制校验**：下载内容边写盘边计算摘要，与索引记录不一致时**直接拒绝安装**，不会回退到其他镜像。安装先写入临时目录，成功后原子 `rename` 发布；并发安装同一 JDK 由跨进程锁协调，只会发布一份完整目录，失败或中断不会留下可被误认成功的半成品。
- **中国大陆镜像**：对于 GA 的 Temurin 与 OpenJDK，jux 可在检测到中国大陆环境时优先使用 CERNET MirrorZ（`https://mirrors.cernet.edu.cn`）的下载路径。镜像返回 403、404、5xx 或连接失败时回退到官方源；校验和不匹配时拒绝安装。
- **镜像配置**：环境变量 `JUX_JDK_MIRROR` 优先于全局 `config.toml` 中的 `jdk_mirror`：
  - `cernet`：固定使用 CERNET MirrorZ；
  - `upstream` / `off` / `none`：禁用镜像，直接使用上游；
  - 其他非空字符串：视为自定义镜像基础 URL（与 CERNET 相同路径拼接）。
  未显式配置时才进行区域检测。默认仅依据本地 locale/timezone 信号判断，不会发起网络请求；本地信号无法判断时按上游源处理。显式设置 `JUX_JDK_REGION_PROBE=network` 可在本地信号无法判断时联网查询国家代码（结果缓存 24 小时）以启用中国大陆自动镜像，或直接设置 `JUX_JDK_MIRROR=cernet` / `upstream`。
- **稀疏索引覆盖**：`JUX_JDK_INDEX_URL`（优先）或 `config.toml` 中的 `jdk_index_url` 可指定远程稀疏索引地址，便于企业内网分发。
- **自动安装**：全局 `config.toml` 中的 `auto_install = true` 允许需要解析工具链的命令（如 `jux jdk path`、`build`、`test`、`run`）在缺少目标 JDK 时按需安装；`--offline` 调用与代理路径不会联网安装，代理始终只使用本地已安装或已接管的 JDK。

## 接管已有 JDK

如果你已经通过系统包管理器或企业镜像安装了 JDK，不想重复下载：

```sh
jux jdk adopt
# 或明确指定
jux jdk adopt /Library/Java/JavaVirtualMachines/temurin-21.jdk
```

`adopt` 只记录该 JDK 的主目录与版本信息（macOS 会自动归一化 `Contents/Home`），不会修改原安装目录。随后可以像受管 JDK 一样在 `jux.toml`、`--jdk` 或 proxy 中使用它。

## 下一步

- 配置工具链声明：[`jux.toml` v1 规范](../reference/jux-toml-v1.md) 的 `[toolchain]` 与 `[workspace.toolchain]`。
- 查看所有 JDK 相关参数：[CLI 参考](../reference/cli.md)。
