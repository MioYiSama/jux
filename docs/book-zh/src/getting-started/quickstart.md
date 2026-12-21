# 五分钟快速上手

本页用五分钟走完一个原生 jux 项目的完整流程：创建项目、格式化、Lint、语义检查、添加依赖、构建、测试、运行、打包、任务与编译视图导出。

开始前请确保已安装 `jux`（见[安装 jux](install.md)）。若本机没有 JDK，可以先安装一个由 jux 管理的 JDK：

```sh
jux jdk install temurin-21
jux jdk use temurin-21
```

## 1. 创建项目

```sh
mkdir hello
cd hello
jux init --name hello --group com.example
```

`jux init` 会创建：

- `jux.toml`：包清单与编译选项；
- `src/main/java/com/example/App.java`：默认生成的可执行入口；
- `.gitignore`：包含 `/target/`。

生成的 `jux.toml` 类似：

```toml
[package]
group = "com.example"
name = "hello"
version = "0.1.0"
main = "com.example.App"

[compile]
release = "21"
```

`--lib` 生成不含 `main` 方法的库项目；`--name` 与 `--group` 可省略，分别默认取当前目录名与 `com.example`。若本机检测到 JDK 17 / 21 / 25，`[compile].release` 会跟随该 LTS 主版本，否则回退为 `"21"`。

## 2. 格式化、Lint 与检查

```sh
jux fmt --check src
jux fmt src
jux lint src
jux check --fmt
```

- `jux fmt --check` 只检查格式，不修改文件；需要调整时返回 1。`jux fmt` 写入格式化结果。
- `jux lint` 进行语法与单文件规则检查（默认预设 `recommended`）。`jux lint --fix` 应用安全修复，`--unsafe-fixes` 允许可能改变行为的修复。
- `jux check --fmt` 在项目上下文中执行类型、空安全与资源检查，并检查格式。修复与排版可以合并执行：

```sh
jux check --fmt --fix
```

`jux check` 省略路径时检查项目源码根（默认 `src/main/java`）；指定 `src/test/java` 等路径时会按项目模型选择对应测试视图。检查错误、格式不符或 `--deny-warnings` 下的警告返回 1；配置和工具错误返回 2。

## 3. 添加依赖与锁定

编辑清单的最简单方式是 `jux add`：

```sh
jux add org.slf4j:slf4j-api:2.0.16
jux add org.junit.jupiter:junit-jupiter:5.11.3 --dev
```

`--dev` 写入 `[test-dependencies]`；其他作用域选项包括 `--runtime`、`--provided`、`--processor` 与 `--bom`。不带版本号时会向仓库查询最新稳定版本；`--offline` 时要求显式版本。`jux add` 默认会刷新锁文件，`--no-sync` 可只改清单。

直接管理锁文件与依赖缓存：

```sh
jux lock                 # 求解并确保 jux.lock 与依赖缓存（过期时重写）
jux lock --check         # 只检查锁文件是否存在且与清单一致
jux sync                 # 按锁文件填充 CAS 缓存（锁过期时先重新求解）
jux sync --locked        # 要求使用现有且新鲜的锁文件，不修改它
jux sync --offline       # 不访问网络
jux tree --scope runtime # 查看有序的运行时依赖路径
```

把 `jux.lock` 提交到版本控制。`jux build --locked --offline` 会只使用本地锁文件与缓存。

## 4. 构建、测试与运行

```sh
jux build
jux build --stats-json
jux test
jux test --format json
jux run -- arg1 arg2
```

- `jux build` 通过常驻编译服务 `jux-javacd` 编译主源码；`--test-targets` 同时编译测试源码。`--no-daemon` 改为直接调用 `javac` 子进程。
- `jux test` 编译并运行 JUnit 测试，默认每次都会真实执行；只有 `[test].pure = true` 且显式传入 `jux test --cache` 时才复用已通过的结果。`--filter` 可按测试类或测试调用筛选。
- `jux run` 读取 `[package].main`；可用 `--main com.example.App` 覆盖。`--` 之后的参数传给应用。

写一个测试（例如 `src/test/java/com/example/AppTest.java`），并确保测试依赖包含 JUnit 5，例如：

```toml
[test-dependencies]
"org.junit.jupiter:junit-jupiter" = "5.11.3"
```

之后运行 `jux test`。

## 5. 打包

```sh
jux pack
```

`jux pack` 编译选中的包并把 `target/classes`（含复制的资源）打包为 `target/<name>-<version>.jar`。若 `[package].main` 已配置，JAR 的 `MANIFEST.MF` 会写入 `Main-Class`。这是**确定性 thin JAR**：不包含依赖、条目排序与时间戳固定；需要运行时依赖时请配合 classpath 或模块路径使用。工作区中用 `-p <package>` 选择模块。

## 6. 声明式任务

在 `jux.toml` 中声明任务：

```toml
[tasks.verify]
depends = ["build"]
inputs = ["src/**/*.java", "jux.toml"]
outputs = ["target/classes/**"]
run = "jux check --fmt"

[tasks.build]
run = "jux build"
```

```sh
jux task --list
jux task verify
jux task verify --no-cache
```

任务可声明 `depends`、`inputs`、`outputs`、`run`、`cwd` 与 `env`。仅当 `inputs` 与 `outputs` 均非空、输出存在且输入/输出的内容摘要与上次记录一致时才会跳过执行；`--no-cache` 强制重新执行。`run` 在 Unix 上通过 `sh -c`、Windows 上通过 `cmd /C` 执行。

## 7. 临时运行 Maven 应用

`jux x` 可以在隔离缓存中解析并运行 Maven 应用及其运行期传递依赖，不修改当前项目：

```sh
jux x group:artifact:version arg1 arg2
jux x --resolver maven-compat group:artifact:version arg1
```

`--jdk`、`--main`、`--offline` 与可重复的 `--repository ID=URL` 可用于控制 JDK、入口类、离线模式与仓库。执行过 `jux jdk setup-proxies` 后，还可以直接使用别名 `juxx`。采用 `--resolver maven-compat` 时，版本调解遵循 Maven 的纯 POM、最近定义优先与声明序规则（详见 [从 Maven 迁移](../migration/from-maven.md)）。

## 8. 导出编译视图

`jux metadata` 输出 `jux-project.json`，供编辑器或外部工具消费：

```sh
jux metadata > jux-project.json
jux metadata --format-version 0 > jux-project-v0.json
```

jux 1.0 默认输出 `schema_version = 1`；`--format-version 0` 通过投影保持旧的 v0 形状，供尚未升级的消费者过渡使用。字段规范见 [`jux-project.json` v1 规范](../reference/jux-project-json-v1.md)。

对于 Maven 或 Gradle 项目，静态发现默认不运行构建工具；使用 `--sync` 才会执行构建提取权威编译视图：

```sh
jux metadata --sync --output jux-project.json
```

仅在你信任项目构建脚本时使用 `--sync`。

## 9. 单文件脚本

不需要项目目录，也可以直接运行带 `/// jux` 依赖头的 Java 紧凑源文件（JEP 512，需 JDK 25+）：

```sh
jux run Script.java hello
```

文件内容示例与完整规则见[单文件脚本](../guides/scripts.md)。

## 下一步

- 连接编辑器：[LSP 与编辑器](../guides/lsp-and-editors.md)。
- 深入格式化、Lint 与检查：[格式化与 Lint 检查](../guides/formatting-and-linting.md)。
- 减少 CI 与本地检查时间：[构建与测试](../guides/build-and-test.md)。
- 把现有 Maven 项目迁移过来：[从 Maven 迁移](../migration/from-maven.md)。
