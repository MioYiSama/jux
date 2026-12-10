# 004 · 含 Unicode 转义候选的 Text Block 按原字节输出

**状态：TODO　|　优先级：P1　|　工作量：S　|　修复风险：低　|　类别：正确性　|　依赖：无**

## 执行基线

2026-12-10，HEAD `656dff9` **加上未提交的 M1A 工作树**。从仓库根目录执行；单独检出此 SHA 没有完整实现。先运行 `git diff --stat 656dff9..HEAD -- crates/jux_fmt/src/text_block.rs crates/jux_fmt/tests/text_block_semantics.rs`，再对下列已有文件运行 `git hash-object <路径>`。仅比较提交差异不足以发现未跟踪文件漂移：

```text
f7c611cafacea08086e0eb5e21030a1b1c217868dd641826d998e254f7644e94  crates/jux_fmt/src/text_block.rs
918281f30794797aab0c0b9fbbbbe457438fae5879d98a00b5861e2f76a4f7f5  crates/jux_fmt/tests/text_block_semantics.rs
```

哈希变化时逐项核对下文代码锚点；其他计划仅追加测试不构成冲突。实现、契约或夹具已变到无法对应时停止并请求重估。**不要**重置用户工作树。使用 Rust 2024 / Cargo workspace（MSRV 1.88），Rust 修改按 rust-best-practices；如确需依赖，仅使用 workspace.dependencies。

## 要解决的问题

Java 先翻译 Unicode 转义，再确定逻辑行和附带缩进；原源码中的一个物理行可以对应两个逻辑行。把这样的字面量整体平移会改变程序使用的字符串，即使格式化前后都编译成功。首发采用保守旁路，不自行实现第二个 Java 前处理器。

## 现状与约定

`text_block.rs:69–75,225–228` 在按物理换行 split 后，只有 `trimmed.starts_with("\\u")` 才跳过重排；131–136 行比较两个 `Option<String>`，`None == None` 不是保真证据。`tests/text_block_semantics.rs:119–156` 的 `compile_and_run_java` 以 `TextBlockOracle.java` 为文件名，在 TempDir 里编译执行，比较 stdout。现有 `extract_text_block_values` 对不能求值的 literal 会 panic，不适合用作本问题的独立 oracle。M1A 要求运行时值逐字符一致，而不是一定改变每个字面量的缩进。

## 改动边界

- `crates/jux_fmt/src/text_block.rs`
- `crates/jux_fmt/tests/text_block_semantics.rs`

除此之外只更新 `plans/README.md` 本行状态。不得顺手调整其他模块、预设黄金或路线图来消除失败。保持 `jux fmt` 纯语法、运行时零 JVM、不删除导入。若需隔离分支，以含上述 M1A 内容的基线为起点，建议 `advisor/004-text-block-unicode`；未经授权不提交、不推送、不发 PR。

## 回归场景

增加单独的 `unicode_escape_text_block_` 测试组，不改变已有七例的计数。有一行物理源码为十二个空格后接 `x\u000a y`，closing delimiter 同样缩进十二个空格；用 Rust raw string 写 Java 源码，不要先把转义解码成 Rust 换行。加 `\uuuu000a`、`\u000d`、在行首和非行首、有反斜线但无 Unicode 候选（含 `\s` 和续行）对照。纯 Rust 层比较危险 literal 的原始 token 字节（含 CRLF）；JDK 层用单独的 TextBlockOracle 打印长度和 UTF-16 单元，逐字节比较格式化前后 stdout；用与原缩进不同的空格、制表符选项。

## 实施步骤

### 1. 在独立测试中先确认新 Java 源本身可编译。不要把新例塞进会无条件 unwrap 内部求值器的旧 helper；本机无 JDK 可跑纯 Rust 测试，但本计划最终验收必须有 JDK 21。

**验证：** `javac -version && java -version && cargo test --locked -p jux_fmt --test text_block_semantics unicode_escape_text_block_` → JDK 21 可用，旧实现至少一个原字节/运行时值断言失败。

### 2. 在 reindent_text_block 入口、任何换行规范化和 trim 之前检查整个 raw 的反斜线 + 小写 u 候选；匹配即原样返回，包括转义反斜线造成的保守误报。删掉被替代的行首检测，更新函数文档；不改变无候选输入及公开求值器的签名，不把 None/None 作为新测试的依据。

**验证：** `cargo test --locked -p jux_fmt --test text_block_semantics` → 既有七例与独立新例全部通过，JVM 比较实际执行。

## 完成门禁

- [ ] `cargo check --locked -p jux_fmt --all-targets` → 退出 0。
- [ ] `cargo fmt -p jux_fmt -- --check` → 退出 0。
- [ ] `cargo clippy --locked -p jux_fmt --all-targets --all-features -- -D warnings` → 退出 0。
- [ ] `javac -version && java -version` → 退出 0。
- [ ] `cargo test --locked -p jux_fmt --test text_block_semantics` → 退出 0。
- [ ] `cargo test --locked -p jux_fmt --lib text_block` → 退出 0。
- [ ] 确认测试过滤器命中新增用例；0 tests 不算通过。仅有范围内的改动。通过后把索引本行改为 DONE，并附验证记录；独立评审者维护索引时交给评审者更新。

## 停止条件与维护提示

若前后输入都无法通过原生 javac，先修正测试夹具，不调整 formatter 来接受非法 Java。不得通过禁用 JVM 测试或把“都求值失败”视为成功过关。

该旁路以极少量可排版性换取严格值保真；未来只有在具备 JLS 原始偏移映射和独立 JVM 测例后才收窄。
