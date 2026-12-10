# 003 · 链式调用按原顺序输出接收者、方法及实参

**状态：TODO　|　优先级：P1　|　工作量：S　|　修复风险：中　|　类别：正确性　|　依赖：无**

## 执行基线

2026-12-10，HEAD `656dff9` **加上未提交的 M1A 工作树**。从仓库根目录执行；单独检出此 SHA 没有完整实现。先运行 `git diff --stat 656dff9..HEAD -- crates/jux_fmt/src/format/expr.rs crates/jux_fmt/tests/formatter_gates.rs`，再对下列已有文件运行 `git hash-object <路径>`。仅比较提交差异不足以发现未跟踪文件漂移：

```text
9966a96969f22ecd769e676680d2b19df6953accfbdda1ef63ba9bb83944c016  crates/jux_fmt/src/format/expr.rs
bd380c9a9fdc0f4d7428068a09d8bb7e9373503fca3b97aa95c78707aa2ab87f  crates/jux_fmt/tests/formatter_gates.rs
```

哈希变化时逐项核对下文代码锚点；其他计划仅追加测试不构成冲突。实现、契约或夹具已变到无法对应时停止并请求重估。**不要**重置用户工作树。使用 Rust 2024 / Cargo workspace（MSRV 1.88），Rust 修改按 rust-best-practices；如确需依赖，仅使用 workspace.dependencies。

## 要解决的问题

`factory(a).first(b).last(c)` 不得因换行策略而改变调用次序或参数归属。当前风险来自两个输出缓冲的拼接顺序，不是 parser 对 Java 方法调用的识别。

## 现状与约定

`format/expr.rs:335–405` 先 `segments.reverse()`，随后把首个 DotMember 写入 `head_docs`，却始终将 `ChainSegment::DirectCall(al)` 写入 `chain_docs`；最终 `ctx.b.concat(head_docs)` 先于后半段。`unwind_call_chain` 在 448–472 行把无接收者调用记录为 DirectCall。`crates/jux_syntax/src/parser/expr.rs:337–356` 的字段访问和参数列表是两个后缀节点。沿用现有 `format_arg_list`、`ctx.token`，不要从字符串重建泛型或实参。

## 改动边界

- `crates/jux_fmt/src/format/expr.rs`
- `crates/jux_fmt/tests/formatter_gates.rs`

除此之外只更新 `plans/README.md` 本行状态。不得顺手调整其他模块、预设黄金或路线图来消除失败。保持 `jux fmt` 纯语法、运行时零 JVM、不删除导入。若需隔离分支，以含上述 M1A 内容的基线为起点，建议 `advisor/003-call-chain-order`；未经授权不提交、不推送、不发 PR。

## 回归场景

在 formatter_gates.rs 新增 `call_chain_order_`。以 `return factory(a).first(b).last(c);` 为核心，从 CST 提取该表达式的非 trivia token 文本并比较格式化前后完整序列；输入/输出均有效。再测无参工厂、混合字段与方法、带显式类型实参的链、以有接收者 `items.stream()` 开头的既有黄金、一个带标记注释的参数；宽行/窄行及二次排版。变量名取不同值以看出参数归属。

## 实施步骤

### 1. 添加上述测试，至少一个断言比较顺序而非 contains。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates call_chain_order_` → 旧实现的无接收者工厂样例失败。

### 2. 按词法顺序处理 segment；将开头的 DirectCall 参数及可附着的首个成员保留在同一顺序前缀中，或使用单调的前缀/可折行后缀分界。一旦进入后缀不可回写头部。换行只插入 Doc，不移动 segment。保留单次调用的直排路径、泛型参数与已有链式黄金。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates` → 全部通过；宽窄行只有 trivia 差异。

## 完成门禁

- [ ] `cargo check --locked -p jux_fmt --all-targets` → 退出 0。
- [ ] `cargo fmt -p jux_fmt -- --check` → 退出 0。
- [ ] `cargo clippy --locked -p jux_fmt --all-targets --all-features -- -D warnings` → 退出 0。
- [ ] `cargo test --locked -p jux_fmt --test formatter_gates` → 退出 0。
- [ ] 确认测试过滤器命中新增用例；0 tests 不算通过。仅有范围内的改动。通过后把索引本行改为 DONE，并附验证记录；独立评审者维护索引时交给评审者更新。

## 停止条件与维护提示

若需要为此变更修改 lexer/parser，先报告实际 CST 形状。不得用仅对方法名 factory 生效的特例，也不得把整个调用链改成原样输出。

将来支持新链段时先确定其在序列里的位置，再决定是否能换行；不要通过移动参数来实现视觉对齐。
