# 005 · 保持行注释的词法边界，不让注释吞掉后续代码

**状态：TODO　|　优先级：P1　|　工作量：M　|　修复风险：中　|　类别：正确性　|　依赖：无**

## 执行基线

2026-12-10，HEAD `656dff9` **加上未提交的 M1A 工作树**。从仓库根目录执行；单独检出此 SHA 没有完整实现。先运行 `git diff --stat 656dff9..HEAD -- crates/jux_fmt/src/format/decl.rs crates/jux_fmt/src/format/mod.rs crates/jux_fmt/src/printer.rs crates/jux_fmt/src/doc.rs crates/jux_fmt/tests/formatter_gates.rs`，再对下列已有文件运行 `git hash-object <路径>`。仅比较提交差异不足以发现未跟踪文件漂移：

```text
98bfd4089117b18c01901784235e0c9f7522db23b710a2fa8908fba50b31b735  crates/jux_fmt/src/format/decl.rs
c9c020793026bb408a049c333f77d75b7e1f82ff9a60ec22c5230fb41f7dcc76  crates/jux_fmt/src/format/mod.rs
d09e00e02db0ad1c5810c53ac0e6d1f21e49383371ea7e33f666cfde15556c8d  crates/jux_fmt/src/printer.rs
d1f85be0c9480be830771c2578aca83b2f77d861ff8e4ed4a27e2f1d2095acaa  crates/jux_fmt/src/doc.rs
bd380c9a9fdc0f4d7428068a09d8bb7e9373503fca3b97aa95c78707aa2ab87f  crates/jux_fmt/tests/formatter_gates.rs
```

哈希变化时逐项核对下文代码锚点；其他计划仅追加测试不构成冲突。实现、契约或夹具已变到无法对应时停止并请求重估。**不要**重置用户工作树。使用 Rust 2024 / Cargo workspace（MSRV 1.88），Rust 修改按 rust-best-practices；如确需依赖，仅使用 workspace.dependencies。

## 要解决的问题

两条输入注释都被 tracker 标成 formatted，不意味着打印结果中真有两条注释。尤其当排版先收集行尾注释、稍后才打出来时，既可能合并注释，也可能把本应执行的表达式移进行注释。

## 现状与约定

`format/decl.rs:1184–1229` 对修饰符 run 排序，中间用空格；`format/mod.rs:472–489` 把尾随行注释和部分块注释转为 line suffix。`printer.rs:248–255` 遇 Verbatim 会 `stack.push(cmd); flush_line_suffixes(...); continue;`，没有保证行终止。`lib.rs:137–140` 在 `printer::print` 前核对 tracker。沿用 `printer.rs` 内的 `line_suffix_flushes_trailing_comment_before_newline`（Doc 层）和 formatter_gates（Java 层）；不能只在 tracker 里补一个计数。

## 改动边界

- `crates/jux_fmt/src/format/decl.rs`
- `crates/jux_fmt/src/format/mod.rs`
- `crates/jux_fmt/src/printer.rs`
- `crates/jux_fmt/src/doc.rs`
- `crates/jux_fmt/tests/formatter_gates.rs`

除此之外只更新 `plans/README.md` 本行状态。不得顺手调整其他模块、预设黄金或路线图来消除失败。保持 `jux fmt` 纯语法、运行时零 JVM、不删除导入。若需隔离分支，以含上述 M1A 内容的基线为起点，建议 `advisor/005-comment-output-boundaries`；未经授权不提交、不推送、不发 PR。

## 回归场景

在 formatter_gates.rs 新增 `comment_output_boundary_`。① 三行合法字段 `static // storage`、`public // visibility`、`int x;`；对输出重新 parse，遍历所有 token 的 leading/trailing trivia，断言这两条 line comment 分别出现一次、原文本和顺序不变，字段仍存在。② 在非 void 方法中，`return // @formatter:off` 下一行 `(   1   );` 再下一行 `// @formatter:on`；重解析出带表达式的 return，或引用 javac 验证；仅“零语法错误”不够（`return;` 也能被解析）。③ 同行块注释、常规参数尾注、无注释修饰符重排、EOF 与 CRLF 作为对照；两次格式化输出相等。

## 实施步骤

### 1. 增加上述输出端断言；解析器 API 参照 `jux_syntax::parse`、`descendants_with_tokens` 和 comments.rs 的 trivia 收集方式。不要按字符串搜索 `//`，它可能位于字面量中。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates comment_output_boundary_` → 旧实现至少出现合并或吞代码。

### 2. 将带行注释的修饰符边界视为不可跨越的排序边界；需要换行时输出实际的 hard line 而非仅 ExpandParent。不带注释的连续关键词仍规范排序。区分“行尾注释必须在后续源码前结束”与普通块注释：在打印原样节点/显式边界之前若需冲刷未结束的行注释，确保有且仅有一个真实行终止，并恢复缩进；不能在所有 line suffix 后一律补换行。保持已有 break 及 EOF 不重复换行。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates comment_output_boundary_` → 新回归通过且注释仍各属于独立 trivia。

### 3. 用 Doc 单测补齐 flush 后紧接 Verbatim、已有 HardLine、无 pending suffix 三种路径；Java 层继续校验输出词法边界。保留现有输入端记账；不要给 release 的每个文件增加整文件二次解析。

**验证：** `cargo test --locked -p jux_fmt --lib printer && cargo test --locked -p jux_fmt --test formatter_gates` → 打印器和 Java 格式化门禁均通过。

## 完成门禁

- [ ] `cargo check --locked -p jux_fmt --all-targets` → 退出 0。
- [ ] `cargo fmt -p jux_fmt -- --check` → 退出 0。
- [ ] `cargo clippy --locked -p jux_fmt --all-targets --all-features -- -D warnings` → 退出 0。
- [ ] `cargo test --locked -p jux_fmt --test formatter_gates` → 退出 0。
- [ ] `cargo test --locked -p jux_fmt --lib printer` → 退出 0。
- [ ] 确认测试过滤器命中新增用例；0 tests 不算通过。仅有范围内的改动。通过后把索引本行改为 DONE，并附验证记录；独立评审者维护索引时交给评审者更新。

## 停止条件与维护提示

不能用删除注释、合并注释文本、移除原样节点或关掉修饰符全局排序来使测试通过。如果前置修复已改变保护区路径，仍须独立构造 Doc::Verbatim 接 pending 行注释的测试。

核对新引入的 Doc 语义是否同时在 print、fits 及必要的 will_break 分支得到处理。测试核对真实输出的 trivia，避免把两个输入标志都为 true 当作零丢失。
