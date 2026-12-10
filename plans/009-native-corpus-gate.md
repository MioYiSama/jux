# 009 · 让三份固定版本语料在格式化之后通过上游原生编译和测试

**状态：TODO　|　优先级：P1　|　工作量：L　|　修复风险：中　|　类别：验收门禁　|　依赖：001, 002, 003, 004, 005, 006, 007, 008**

## 执行基线

2026-12-10，HEAD `656dff9` **加上未提交的 M1A 工作树**。从仓库根目录执行；单独检出此 SHA 没有完整实现。先运行 `git diff --stat 656dff9..HEAD -- .github/workflows/ci.yml crates/jux_fmt/tests/corpus_idempotency.rs .github/scripts/m1a-native-gate.sh`，再对下列已有文件运行 `git hash-object <路径>`。仅比较提交差异不足以发现未跟踪文件漂移：

```text
29d3af6305682ba2ab947c9674e1b6db8b415e2e2cbd6e3b73cce3243fd9a6cd  .github/workflows/ci.yml
a25d9f10ccd48a5157f01efaf3f91f3e4efe3fadaf292b6a02c61665600b5f18  crates/jux_fmt/tests/corpus_idempotency.rs
```

哈希变化时逐项核对下文代码锚点；其他计划仅追加测试不构成冲突。实现、契约或夹具已变到无法对应时停止并请求重估。**不要**重置用户工作树。使用 Rust 2024 / Cargo workspace（MSRV 1.88），Rust 修改按 rust-best-practices；如确需依赖，仅使用 workspace.dependencies。

## 要解决的问题

路线图 docs/ROADMAP.md:127 要求 Guava、Spring、Kafka 100% 幂等、零注释丢失、错误区原样保留，并在至少三个真实项目格式化后运行原生编译测试。把一个错误程序稳定地打印两次不能证明兼容性。此计划只改变验收，不把 Maven、Gradle 或 JVM 放进产品运行时。门禁建设可提前；判定发布通过须等待前置修复。

## 现状与约定

`.github/workflows/ci.yml:57–98` 已有 Ubuntu 三路矩阵、固定 SHA、独立 `.corpus/input` checkout 和预期 Java 文件数。`corpus_idempotency.rs:13–23,50–65` 用 `entries.flatten()` 忽略目录项错误，`let Ok(src) = fs::read_to_string(file) else { continue; };` 跳过读失败，比较 `first.output == second.output` 但不写盘。沿用 `format_source_checked` 与 pinned checkout；不要让默认 cargo test 开始写外部语料。

| 项目 | 固定 SHA | 文件数 | 上游构建依据与验收命令（在项目副本根运行） |
|---|---|---:|---|
| Guava v33.4.8 | `f06690fa3e874f65515e8fd338a74d636e2c792f` | 3267 | 按[固定版 CI](https://github.com/google/guava/blob/f06690fa3e874f65515e8fd338a74d636e2c792f/.github/workflows/ci.yml) 配 Temurin 21 和 24，24 运行 Maven，测试 toolchain 为 21。用根 `pom.xml`：`./mvnw -B -Dtoolchain.skip install -U -DskipTests=true -f pom.xml`，再执行 **不可跳过** 的 `./mvnw -B '-P!standard-with-extra-repos' -Dtoolchain.skip verify -U -Dmaven.javadoc.skip=true -Dsurefire.toolchain.version=21 -f pom.xml`。第一条只准备 reactor，不能作为测试结果。 |
| Spring Framework v6.2.8 | `502b31a7f2b9710571bf973249ccb90c413982d0` | 8884 | `./gradlew --no-daemon --no-build-cache test`。固定版 [JavaConventions](https://github.com/spring-projects/spring-framework/blob/502b31a7f2b9710571bf973249ccb90c413982d0/buildSrc/src/main/java/org/springframework/build/JavaConventions.java) 约束 BellSoft 17；提供其多版本子模块实际需要的附加 toolchain，保留上游 Gradle wrapper。 |
| Kafka 4.0.0 | `985bc99521dd22bbf620591b8db8613c54f596b2` | 5177 | 选择上游支持的 JDK 17；在新 checkout 执行 `./gradlew --no-daemon --no-build-cache test`，见[固定版 README](https://github.com/apache/kafka/blob/985bc99521dd22bbf620591b8db8613c54f596b2/README.md)。不替换成单个 clients 测试。 |

三个命令组是**待验证**的验收配置，不是已有绿灯。依赖下载、JDK、内存和测试服务按上游固定版本设置；上游基线若失败，不能把环境失败归咎于 formatter。

## 改动边界

- `.github/workflows/ci.yml`
- `crates/jux_fmt/tests/corpus_idempotency.rs`
- `.github/scripts/m1a-native-gate.sh`

除此之外只更新 `plans/README.md` 本行状态。不得顺手调整其他模块、预设黄金或路线图来消除失败。保持 `jux fmt` 纯语法、运行时零 JVM、不删除导入。若需隔离分支，以含上述 M1A 内容的基线为起点，建议 `advisor/009-native-corpus-gate`；未经授权不提交、不推送、不发 PR。

## 回归场景

在 corpus_idempotency.rs 给文件收集/检查逻辑加 `corpus_input_` 测试：TempDir 内的正常 Java 被计入；损坏 UTF-8 的 .java 返回含路径的失败；未找到的根目录报错。另用最小 Java 夹具比较输出重解析后的注释个数/种类和 ERROR 子树字节，确保即使输出幂等也不能把两个行注释合并为一个；若有多条同文注释必须保留重复次数。真实项目验证不复用微型夹具。

## 实施步骤

### 1. 使收集和读取完整传播带路径的错误，不用 flatten/continue 抵消失败；把“成功检查的数量”等于期望数作为断言。保留原 checked + 双遍相等，增加独立的输出端注释校验（按 kind 计数，并对允许重排及排版的注释做窄化比较，勿拿格式化后的 Javadoc 外观要求字节一致）；比较 ERROR 原始内部 token/切片，不因兄弟节点已格式化而比较绝对偏移。遇解析结构分歧报告文件及最小差异，不扩大豁免。

**验证：** `cargo test --locked -p jux_fmt --test corpus_idempotency corpus_input_` → 新增正反例均命中并通过；未安装 JDK 也可跑这些 Rust 用例。

### 2. 新增 Bash 脚本负责隔离写回和分派三个固定构建，不接受任意外部 shell 命令。CI 先在 workspace 执行 cargo build --locked -p jux_cli --bin jux，保留原始语料两个 ignored 只读门禁。然后给脚本传入项目名、绝对 checkout、绝对 jux、预期 SHA 和文件数；脚本校验输入 checkout 的 SHA 并从它新建干净的一次性副本到 RUNNER_TEMP，不在用户 checkout 或原始语料内写入。先枚举未构建的副本中与语料门禁相同的 Java 文件，生成 NUL 分隔清单并核对预期总数；以相同清单分批传显式路径给 jux fmt 写回及 jux fmt --check，保留失败码（bash -euo pipefail），不因 ignore 或命令行长度遗漏文件。禁止跟随到副本外的链接。记录格式化前后被处理数与变更文件数；只许 .java 变动、不许删除、新增或改动构建脚本。最后在这个已经格式化的副本中运行上表 native 命令。任务级 permissions: contents: read，两次 checkout 均不持久化凭据；不给上游脚本 token/发布权限、不给自托管 runner，不上传源码。

**验证：** `bash -n .github/scripts/m1a-native-gate.sh && cargo build --locked -p jux_cli --bin jux` → 脚本语法正确，生成 jux 二进制；脚本只在 CI 的临时目录写回。

### 3. 完整资格验证在隔离的 CI 或获准的一次性 Linux runner 执行。首次资格验证在相同 SHA 的干净未格式化副本上确认上表命令可用；再对格式化后的新副本运行，不能复用 build/、target/ 或测试结果缓存。普通 CI 可以只跑后者，基线失败诊断沿用前者。每行收集退出码与原生测试报告，仅汇总计数/失败测试名；测试结果文件不能为空，并且至少有一个实际执行而非跳过的测试。CI 任一路失败即整个门禁失败。

**验证：** `bash .github/scripts/m1a-native-gate.sh "$PROJECT" "$JUX_CORPUS_DIR" "$JUX_BIN" "$PINNED_SHA" "$JUX_EXPECTED_FILES"` → 三个矩阵项各自返回 0；日志分别列出固定 SHA、文件数、二次 check 0、native 成功及非零执行测试数。

## 完成门禁

- [ ] `cargo check --locked -p jux_fmt -p jux_cli --all-targets` → 退出 0。
- [ ] `cargo fmt -p jux_fmt -p jux_cli -- --check` → 退出 0。
- [ ] `cargo clippy --locked -p jux_fmt -p jux_cli --all-targets --all-features -- -D warnings` → 退出 0。
- [ ] `cargo test --locked -p jux_fmt --test corpus_idempotency corpus_input_` → 退出 0。
- [ ] `bash -n .github/scripts/m1a-native-gate.sh` → 退出 0。
- [ ] `cargo build --locked -p jux_cli --bin jux` → 退出 0。
- [ ] 确认测试过滤器命中新增用例；0 tests 不算通过。仅有范围内的改动。通过后把索引本行改为 DONE，并附验证记录；独立评审者维护索引时交给评审者更新。

## 停止条件与维护提示

若固定语料有真实非 UTF-8 文件、文件数和清单不同、上游测试需要服务/特定 toolchain 或基础设施不可用，记录项目/SHA/路径或失败任务，标 BLOCKED。先区分未格式化基线是否成功；不得无声跳过文件、降低文件数、关闭测试、用 continue-on-error 或换小项目获得绿灯。若是 formatter 输出缺陷，回传最小差异，不在 CI 做替换修补。

矩阵升级须一起复核 SHA、文件总数、JDK/vendor、wrapper 和测试报告目录。CI 维护者应区分“幂等”“注释/错误保留”“编译通过”“测试执行通过”四个信号；仅工作流语法通过不代表 M1A 已通过。预期三个全仓 native job 成本较高，不复制到每个操作系统的 Rust 单测 job。
