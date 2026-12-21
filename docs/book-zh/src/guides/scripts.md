# 单文件脚本

jux 支持直接运行或检查带有内联依赖元数据的单个 Java 文件，面向 JDK 25 的 **JEP 512 紧凑源文件（Compact Source Files and Instance Main Methods）**，无需创建 `jux.toml`、目录结构或 `pom.xml`。这一设计与 PEP 723 的内联脚本元数据思路类似，但元数据本身就是合法的 Java 行注释，`javac` 可以直接忽略。

## 运行脚本

```sh
jux run Script.java
jux run Script.java arg1 arg2
jux run --offline Script.java
jux run --jdk temurin-25 Script.java
```

- 当 `jux run` 的第一个位置参数是以 `.java` 结尾的文件时，进入脚本模式；其余参数原样传给脚本的 `main`。文件路径按当前目录解析并规范化；脚本的 JDK 选择以脚本所在目录为上下文，运行脚本的 JVM 继承调用 `jux` 时的当前工作目录。
- 脚本模式不允许使用 `--package` 或 `--locked`；可以使用 `--jdk`、`--offline`、`--no-daemon` 等项目执行选项。
- jux 读取脚本的 `/// jux` 头，选择并解析 JDK，求解依赖与 BOM，填充 CAS 缓存，编译并运行脚本。脚本的构建缓存按脚本内容、脚本路径、所选 JDK 与版本摘要隔离；不会在当前目录生成 `jux.toml` 或 `jux.lock`。
- 编译后的运行脚本需要 JDK 25+ 才能使用紧凑源文件与实例 `main` 方法。JDK 选择顺序为：命令行 `--jdk` > 头中的 `java` / `vendor` 组合选择器 > 环境变量 `JUX_JDK` 与常规项目/全局解析；可通过 `jux jdk install <SPEC>` 预先安装。

## `/// jux` 头格式

头必须位于文件开头（允许 UTF-8 BOM）；第一个非空行去除首尾空白后必须**恰好**是 `/// jux`（不能是 `/// jux ...` 这样的其它注释）。之后的每一行去掉行首空白后以 `///` 开头；遇到一行在 `///` 后只有空白（通常是单独的 `///`）时，头结束，后续为 Java 源码。若头一直未遇到结束标记，同样报 `unterminated jux header`。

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
    IO.println(mapper.writeValueAsString(java.util.Map.of("tool", "jux")));
}
```

解析规则：

- 每行去掉行首空白、`///` 前缀与紧随其后的至多一个空格后拼接为 TOML 文本并解析。
- 若在结束标记（内容为空的 `///` 行）之前遇到不是以 `///` 开头的行，报错 `unterminated jux header`，退出码为 2。
- 若文件没有以 `/// jux` 开头，则视为普通 Java 文件，没有脚本头。
- 仓库声明复用 `jux.toml` 的校验规则：`[[repositories]]` 中禁止 `username`、`password`、`token` 等凭据字段，也禁止 URL 中的 userinfo。
- 头内容必须能解析为 TOML；未知字段不会被读取（当前脚本头结构未拒绝未知键）。
- 当前解析器只读取下表中的字段；其它字段不会被读取。

| 字段 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `java` | 字符串 | 无 | JDK 版本或规格选择器，如 `"25"`、`"temurin-25"`。 |
| `vendor` | 字符串 | 无 | JDK 发行商偏好；`any` 表示不限制。 |
| `preview` | 布尔 | `false` | 启用预览特性；要求所选 JDK 主版本与目标 `release` 一致。 |
| `release` | 字符串 | 无 | Java 目标 release；不能超过所选 JDK 的主版本。 |
| `dependencies` | 字符串数组 | `[]` | Maven 依赖坐标，元素必须是完整的 `"group:artifact:version"` 字符串；重复坐标报错。 |
| `boms` | 字符串数组 | `[]` | Maven BOM 坐标，元素必须是完整的 `"group:artifact:version"` 字符串。 |
| `repositories` | 表数组 | `[]` | 额外 Maven 仓库；字段为 `id`、`url`（必填），`releases`、`snapshots`（默认 `true`），禁止凭证。 |
| `args` | 字符串数组 | `[]` | 运行脚本时传给 `java` 的额外 JVM 参数。 |

`preview = true` 时，jux 会以 `--enable-preview` 编译和运行脚本，并要求目标 release 与所选 JDK 主版本一致。`release` 不能高于所选 JDK 的主版本。

## 检查单文件脚本

`jux check Script.java` 同样会解析 `/// jux` 头，并在可能时应用其中的依赖与 JDK 选择：

```sh
jux check Script.java
jux check Script.java --sync
jux check --fix Script.java
```

- 如果脚本头声明了 `dependencies` 或 `boms`，而既没有 `--sync` 也没有 `--classpath`，jux 会在 stderr 提示 `note: partial project model: script dependencies are unavailable without --sync or --classpath`，并以部分模型继续检查；
- 单文件脚本检查默认不执行构建工具；需要解析头中依赖时使用 `--sync`（对单文件脚本会解析 `/// jux` 头中的依赖与 BOM，而不是调用项目构建工具）或显式 `--classpath`；脚本头中的 JDK 选择与 `release` / `preview` 也会应用于检查；
- 与项目检查相同，支持 `--fix`、`--fmt`、`--format`、`--deny-warnings` 等选项，退出码规则一致。

## 典型用途

- 分享可复现的一次性工具脚本：把依赖坐标固定在 `/// jux` 头中，收到文件的人只需 `jux run Script.java`。
- 在 CI 中运行单个维护任务或数据迁移脚本，无需创建完整项目。
- 在提交前用 `jux check Script.java` 做语法、语义与 Lint 检查。

对于多文件程序、测试与发布产物，请使用标准 jux 项目：参见[五分钟快速上手](../getting-started/quickstart.md)与[构建与测试](build-and-test.md)。
