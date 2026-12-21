# `jux.lock` v1 规范

`jux.lock` 是确定性的跨平台锁文件，v1 在 jux 1.0 冻结。它同时固定：

- 依赖包版本、artifact 校验和与来源；
- 每个 Workspace 模块在编译、运行、测试与注解处理器角色下的**有序**搜索路径；
- 跨平台（Linux/macOS/Windows × x86_64/aarch64）的模块路径差异与平台专用 artifact；
- 清单规范化哈希，用于判断锁文件是否过期。

应用项目与 Workspace 根目录应提交唯一的 `jux.lock`。

## 顶层结构

```toml
version = 1
resolver = "pubgrub"                         # "pubgrub" | "maven-compat"
manifest-hash = "sha256:<64 lowercase hex>"  # jux-manifest-canonical-v2

[[package]]
...
[[module]]
...
# 仅在平台相关且该平台路径与 baseline 不同时出现：
# [[platform."macos-aarch64"]]
# id = "..."
```

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `version` | 整数 | 必须为 `1`。其它值立即拒绝：`version: unsupported lockfile version <n>`。 |
| `resolver` | 字符串 | 产生该图的解析器：`pubgrub` 或 `maven-compat`。 |
| `manifest-hash` | 字符串 | `sha256:` + 64 位小写十六进制，算法为 `jux-manifest-canonical-v2`（见下文）。格式不符报错 `manifest-hash: expected sha256:<64 lowercase hex>`。 |
| `[[package]]` | 表数组 | 外部包记录。可缺省/为空。 |
| `[[module]]` | 表数组 | 每个 Workspace 模块的搜索路径记录。可缺省/为空。 |
| `[platform.<os-arch>]` | 表 | 仅当某平台的模块路径与 baseline 不同时写入；值为 `LockModule` 数组，TOML 序列化形态为 `[[platform."macos-aarch64"]]`（表数组）。 |

**严格性**：所有层级都启用未知键拒绝（`deny_unknown_fields`）。在 v1 中拼错字段或写入未冻结字段会解析失败；这是冻结契约的一部分。旧锁文件中缺失的可选字段由默认值兼容。

**排序**：保存时 `[[package]]` 按 `(group, artifact, version, id)` 词典序排序，`[[module]]` 与每个平台的模块列表按 `id` 排序；但每个模块内部的所有有序路径列表**绝不重排**。

## `[[package]]`

| 字段 | 类型 | 必填 | 说明 |
| :--- | :--- | :--- | :--- |
| `id` | 字符串 | 是 | 稳定包标识，通常为 `group:artifact:version`。 |
| `group` | 字符串 | 是 | Maven group。 |
| `artifact` | 字符串 | 是 | Maven artifact。 |
| `version` | 字符串 | 是 | 选中的版本。 |
| `source` | 字符串 | 是 | 仓库 URL（如 `https://repo.maven.apache.org/maven2`）或本地来源 `system:<path>`。 |
| `repository_id` | 字符串 | 否 | 用于选择凭证的仓库 ID。 |
| `artifacts` | 表数组 | 否（默认空数组） | 具体下载/校验条目 `LockArtifact`。 |
| `dependencies` | 字符串数组 | 否 | 有序的直接依赖 `id` 列表。 |

### `LockArtifact`

| 字段 | 类型 | 必填 | 说明 |
| :--- | :--- | :--- | :--- |
| `ext` | 字符串 | 是 | 文件扩展名，如 `jar`、`pom`。 |
| `classifier` | 字符串 | 否 | Maven classifier（如 `sources`、`osx-aarch_64`）。 |
| `logical_filename` | 字符串 | 否 | 原始逻辑文件名（当物理文件在 CAS 中路径不同时用于保持自动模块名与工具可见名称）。 |
| `source` | 字符串 | 否 | 覆盖 `[[package]].source` 的仓库 URL 或 `system:<path>`。 |
| `repository_id` | 字符串 | 否 | 该 artifact 来源的凭证仓库 ID。 |
| `url` | 字符串 | 否 | Gradle 变体文件 URL（相对于 `coordinate` 指向的组件）；恢复时若存在 `url`，必须同时有 `coordinate` 与 `logical_filename`。 |
| `coordinate` | 字符串 | 否 | Gradle 变体文件所属的目标坐标（`group:artifact:version`，与包坐标不同时使用）。 |
| `os` | 字符串 | 否 | 平台限制：`linux`、`macos` 或 `windows`。 |
| `arch` | 字符串 | 否 | 平台限制：`x86_64`、`aarch64`（Maven 架构别名见映射表）。 |
| `sha256` | 字符串 | 是 | 64 位小写十六进制 SHA-256。canonical 序列化**不带**前缀；解析端也兼容旧式 `sha256:` 前缀并归一化为无前缀小写十六进制。非法值报错。 |
| `size` | 整数 | 是 | 文件字节数。 |
| `optional` | 布尔 | 否（默认 `false`） | 是否为可选下载文件（例如 `sources`）。 |

序列化时值为 `None` 的可选字段与值为 `false` 的 `optional` 会被省略。

## `[[module]]` 与路径引用语法

`LockModule` 保存某个模块在各作用域下的有序依赖引用：

| 字段 | 说明 |
| :--- | :--- |
| `id` | Workspace 模块 ID。 |
| `compile` | 编译 classpath / modulepath 的有序引用（按角色展开）。 |
| `runtime` | 运行时路径。 |
| `test_compile` | 测试编译路径。 |
| `test_runtime` | 测试运行路径。 |
| `processor` | 注解处理器路径。 |

引用语法（按顺序匹配）：

- `module:<id>`：引用同一 Workspace 中的另一个模块；
- `pkg:<id>`：引用外部包，其中 `<id>` 是完整的 `[[package]].id`（通常为 `group:artifact:version`）；
- `pkg:<id>:<classifier>`：引用带 classifier 的外部 artifact（classifier 追加在完整 package id 之后，中间用 `:` 分隔）；
- artifact 选择后缀（`@` 之后）：
  - 当前冻结格式：`@v1:<digest>:<hex-ext>:<hex-filename>`，其中 `<digest>` 为 64 位小写 SHA-256，`<hex-ext>` 与 `<hex-filename>` 分别为扩展名和逻辑文件名的十六进制编码（小写十六进制）；
  - 旧式兼容：`@<digest>`（64 位小写十六进制摘要，按摘要匹配）。

示例：

```toml
[[module]]
id = "com.example:app"
compile = [
  "pkg:org.slf4j:slf4j-api:2.0.16@v1:<64hex>:<hex-ext>:<hex-filename>",
  "module:com.example:common",
]
runtime = []
test_compile = ["pkg:org.junit.jupiter:junit-jupiter-api:5.11.4@v1:<64hex>:<hex-ext>:<hex-filename>"]
test_runtime = []
processor = []
```

- 引用解析时会按摘要匹配 `[[package]].artifacts` 并校验 CAS 内容；摘要或文件必须存在且一致。
- 列表顺序就是编译器/运行时看到的顺序。`[[module]]` 之间可以按 id 排序，但模块内路径列表顺序不可重排。

## 多平台矩阵与回退

冻结的六个平台 key：

```text
linux-x86_64
linux-aarch64
macos-x86_64
macos-aarch64
windows-x86_64
windows-aarch64
```

- **baseline**：固定为 `linux-x86_64`。求解时先得到 baseline 的模块路径与 artifact。只有当解析过程中发现平台敏感条件（POM 含 `${os.detected.*}`，或存在 OS/架构激活条件的 profile）时才继续对其余五个平台分别求解；完全不敏感时只输出 baseline，所有平台共享同一份 `[[module]]` 与未标记 `os`/`arch` 的 artifact。
- **平台差异**：平台敏感时，其余五个平台各自求解；仅当某平台的 `LockModule` 列表与 baseline 不同才写入 `[platform.<key>]`。
- **artifact 共享**：平台敏感时，如果同一 artifact 在六个平台都可用，则不写 `os`/`arch`；仅部分平台可用时按平台拆分成带 `os`、`arch` 的条目（`os` 使用 `linux` / `macos` / `windows`，`arch` 使用 `x86_64` / `aarch64`）。
- **未知平台回退**：读取端若 `platform` 非空但当前 `os-arch` key 不存在，会回退到 baseline `[[module]]`。因此 baseline 必须对所有未列出的平台有效（v1 冻结此行为以保持兼容）。
- 未写 `platform` 时，所有平台共享唯一一份 `[[module]]`。

### 平台 key 与 Maven 命名映射

六个锁文件平台 key 与 Maven `os.detected.*` 属性的对应关系：

| 锁文件 key | 锁文件 `os` / `arch` | Maven `os.detected.name` | Maven `os.detected.arch` | Maven `os.detected.classifier` |
| :--- | :--- | :--- | :--- | :--- |
| `linux-x86_64` | `linux` / `x86_64` | `linux` | `x86_64` | `linux-x86_64` |
| `linux-aarch64` | `linux` / `aarch64` | `linux` | `aarch_64` | `linux-aarch_64` |
| `macos-x86_64` | `macos` / `x86_64` | `osx` | `x86_64` | `osx-x86_64` |
| `macos-aarch64` | `macos` / `aarch64` | `osx` | `aarch_64` | `osx-aarch_64` |
| `windows-x86_64` | `windows` / `x86_64` | `windows` | `x86_64` | `windows-x86_64` |
| `windows-aarch64` | `windows` / `aarch64` | `windows` | `aarch_64` | `windows-aarch_64` |

补充规则：

- Maven 属性 `os.detected.name` 把 `macos` 归一化为 `osx`；`os.detected.arch` 把 `x86_64`/`amd64` 归一化为 `x86_64`，把 `aarch64`/`arm64` 归一化为 `aarch_64`，把 `x86`/`i686` 归一化为 `x86_32`。OS/架构 profile 的激活条件同时接受 `amd64`/`arm64` 等别名。
- 六平台矩阵之外的 Maven 架构 `x86_32` 不出现在锁文件 `os`/`arch` 或平台 key 中；它只会在 POM 属性插值结果里出现。
- 锁文件 `classifier` 字段保存 Maven 依赖声明的原始 classifier（如带 native 构件的 `osx-aarch_64`）；常见 classifier 命名与上表 `os.detected.classifier` 一致，但并非自动生成，而是来自 POM 或 Gradle 元数据。

## `manifest-hash` 与 `jux-manifest-canonical-v2`

`manifest-hash` 的格式固定为 `sha256:<64 lowercase hex>`，算法标识为 `jux-manifest-canonical-v2`。v1 内不得更改领域字符串或摘要输入顺序；任何变更必须提升锁文件 `version`。

进入摘要的输入：

- 根清单的 `resolver` 名称（`pubgrub` / `maven-compat`）；
- 根清单 `[[repositories]]` 的 `id`、`url`、`releases`、`snapshots`；
- `[workspace.dependencies]` 共享依赖声明；
- 按顺序的模块列表：模块相对路径（`/` 分隔）、模块 ID、`package.group` / `name` / `version`、模块自己的 `repositories`、`compile.release`、`compile.target`；
- 六个依赖表：`dependencies`、`provided-dependencies`、`runtime-dependencies`、`test-dependencies`、`annotation-processors`、`boms`；每个依赖项的 `version`、`classifier`、`ext`、`exclusions`、`optional`、`workspace`、`path`（`workspace = true` 的项先继承为模块上的完整声明再参与摘要）。

**不进入摘要**（改动这些不会使锁文件失效）：

- `package.description`、`package.license`、`package.main`；
- `compile.source`、`compile.encoding`、`compile.parameters`、`compile.args`；
- `toolchain`、`sources`、`test`、`tasks`、`fmt`、`lint`；
- 依赖项上的 `cache` 与 `extra-inputs`；
- `workspace.members` / `workspace.exclude` 的模式列表本身（只通过展开后的模块集合影响摘要）；
- `[workspace.boms]` 表本身（不受直接哈希；只通过被模块以 `workspace = true` 继承并使用到的 BOM 声明进入模块的 `boms` 表从而影响摘要）；
- 锁文件内部的 `package.source`、`repository_id`、`url` 等字段。

保鲜行为：`jux lock` / `sync` / `build` 等命令在读取锁文件时比较 `manifest-hash` 与当前清单计算值；不匹配视为过期锁。非 `--locked` 的解析流程会重新求解并写回新锁；`--locked`、`jux tree` 等要求新鲜锁的命令直接报 `jux.lock is absent or stale; run \`jux lock\``。`--offline` 不会静默使用过期锁。

## 来源重放、校验与凭证

- **artifact 来源**：`artifact.source` 存在时覆盖 `[[package]].source`，否则使用包级 `source`。
- **`repository_id` 选择**：若 artifact 有 `source` 覆盖，则只使用 `artifact.repository_id`；否则先取 `artifact.repository_id`，再回退 `package.repository_id`。两者都缺失时，运行时使用 `locked` 作为临时仓库 ID 查找凭证；推荐重新生成锁文件以写入准确的 `repository_id`。
- **`system:` 来源**：`source` 以 `system:` 开头时直接读取本地路径并纳入 CAS，不联网。
- **校验**：artifact 下载/恢复时校验 SHA-256 与 CAS；校验失败拒绝使用。`optional` 是 artifact 的布尔元数据（序列化时 `false` 省略），例如 optional 依赖对应的构件；`jux sync` 恢复时对当前主机可见的每个 artifact（含 `optional = true`）都会下载并校验，`jux build --offline` 则要求解析实际需要的 artifact 已在缓存中。
- **离线**：`--offline` 下未命中 CAS 的 artifact 直接报错。
- **凭证**：锁文件不保存任何凭证。运行时按 `repository_id` 从 `JUX_REPO_<ID>_TOKEN` / `JUX_REPO_<ID>_USERNAME` + `JUX_REPO_<ID>_PASSWORD`、`$JUX_CONFIG_HOME/credentials.toml`（`0600`）或只读回退的 `~/.m2/settings.xml` 解析。

## 前向兼容策略

- 锁文件 `version` 必须为 `1`；读取到 `version = 2` 或其它值立即拒绝。未来任何不兼容变更必须提升 `version`。
- v1 中所有层级拒绝未知键；不要手工向 v1 锁文件添加字段。
- 旧锁文件（缺少可选字段、或 artifact 摘要带 `sha256:` 前缀）可读入并在保存时归一化。
- 锁文件应由 `jux lock` / `jux sync` 生成，不建议手工编辑；需要刷新时运行 `jux lock`。

## 完整示例

```toml
version = 1
resolver = "maven-compat"
manifest-hash = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

[[package]]
id = "org.slf4j:slf4j-api:2.0.16"
group = "org.slf4j"
artifact = "slf4j-api"
version = "2.0.16"
source = "https://repo.maven.apache.org/maven2"
repository_id = "central"
artifacts = [
  { ext = "jar", sha256 = "0242793aee6dfc6c9e06f6b26e9c4f6a0d2a4f5e0a6a8e7db8c2a1f0e9d8c7b6", size = 69412 },
  { ext = "jar", classifier = "sources", optional = true, sha256 = "8b1e210000000000000000000000000000000000000000000000000000000000", size = 84102 },
]
dependencies = []

[[package]]
id = "io.netty:netty-transport-native-epoll:4.1.115.Final"
group = "io.netty"
artifact = "netty-transport-native-epoll"
version = "4.1.115.Final"
source = "https://repo.maven.apache.org/maven2"
artifacts = [
  { ext = "jar", sha256 = "a12bc90000000000000000000000000000000000000000000000000000000000", size = 148204 },
  { ext = "jar", classifier = "linux-x86_64", os = "linux", arch = "x86_64", sha256 = "77de100000000000000000000000000000000000000000000000000000000000", size = 41288 },
  { ext = "jar", classifier = "osx-aarch_64", os = "macos", arch = "aarch64", sha256 = "31fe900000000000000000000000000000000000000000000000000000000000", size = 40912 },
]
dependencies = [
  "io.netty:netty-common:4.1.115.Final",
  "io.netty:netty-transport:4.1.115.Final",
]

[[module]]
id = "com.example:app"
compile = [
  "pkg:org.slf4j:slf4j-api:2.0.16@v1:0242793aee6dfc6c9e06f6b26e9c4f6a0d2a4f5e0a6a8e7db8c2a1f0e9d8c7b6:6a6172:736c66346a2d6170692d322e302e31362e6a6172",
]
runtime = []
test_compile = []
test_runtime = []
processor = []
```

> 上例中的摘要与十六进制片段仅为格式示意；实际值由 `jux lock` 生成。`platform` 表的值是 `LockModule` 数组，TOML 序列化形态形如 `[[platform."macos-aarch64"]]`（表数组）。
