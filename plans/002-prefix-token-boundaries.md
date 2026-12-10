# 002 · 相邻一元运算符不得合并成自增或自减

**状态：TODO　|　优先级：P1　|　工作量：S　|　修复风险：低　|　类别：正确性　|　依赖：无**

## 执行基线

2026-12-10，HEAD `656dff9` **加上未提交的 M1A 工作树**。从仓库根目录执行；单独检出此 SHA 没有完整实现。先运行 `git diff --stat 656dff9..HEAD -- crates/jux_fmt/src/format/expr.rs crates/jux_fmt/tests/formatter_gates.rs`，再对下列已有文件运行 `git hash-object <路径>`。仅比较提交差异不足以发现未跟踪文件漂移：

```text
9966a96969f22ecd769e676680d2b19df6953accfbdda1ef63ba9bb83944c016  crates/jux_fmt/src/format/expr.rs
bd380c9a9fdc0f4d7428068a09d8bb7e9373503fca3b97aa95c78707aa2ab87f  crates/jux_fmt/tests/formatter_gates.rs
```

哈希变化时逐项核对下文代码锚点；其他计划仅追加测试不构成冲突。实现、契约或夹具已变到无法对应时停止并请求重估。**不要**重置用户工作树。使用 Rust 2024 / Cargo workspace（MSRV 1.88），Rust 修改按 rust-best-practices；如确需依赖，仅使用 workspace.dependencies。

## 要解决的问题

Java 按最长 token 切分。`return - -x;` 是两次取负，`return --x;` 是带副作用的自减。语法检查和幂等检查都不能单独辨别这次改义。

## 现状与约定

`format/expr.rs:209–217` 的 `format_prefix_expr` 目前只有：
```rust
for elem in node.children_with_tokens() {
    parts.push(ctx.element(&elem));
}
```
`crates/jux_syntax/src/parser/expr.rs:111–126` 为每个前缀建立 `PrefixExpr`，运算符有独立的 `SyntaxKind`。参照同文件 `format_cast_expr`：只有确实需要分隔时才插入 `ctx.b.space()`，token 及其注释仍交给 `ctx.element`。

## 改动边界

- `crates/jux_fmt/src/format/expr.rs`
- `crates/jux_fmt/tests/formatter_gates.rs`

除此之外只更新 `plans/README.md` 本行状态。不得顺手调整其他模块、预设黄金或路线图来消除失败。保持 `jux fmt` 纯语法、运行时零 JVM、不删除导入。若需隔离分支，以含上述 M1A 内容的基线为起点，建议 `advisor/002-prefix-token-boundaries`；未经授权不提交、不推送、不发 PR。

## 回归场景

新增 `prefix_token_boundary_` 测试。从格式化前后解析出的返回表达式比较有序操作符 kind，而不是仅比较编译成功。覆盖 `- -x`、`+ +x`、`- -1`、`- --x`、`+ ++x`；对照 `--x`、`++x`、`!-x`、`-( -x )` 与 `- /*keep*/ -x`。重复排版后 token 序列及输出稳定。

## 实施步骤

### 1. 先用合法方法包裹上述表达式，写入 formatter_gates.rs；借用现有 parse(…, ParseMode::Full) 与 format_and_verify_idempotent。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates prefix_token_boundary_` → 旧实现至少双负号的 token 序列不等。

### 2. 在 PrefixExpr 的运算符与操作数首 token 之间判断拼接是否改变最长匹配；单个 +/- 后碰到同号起始 token 时保留分隔。按 kind 判断而非仅看源码的首字节（还可能是 Unicode 拼写）。不要拆已有 ++/--，不要全局给前缀表达式加空格，也不要改 parser 优先级。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates` → 新测试和现有 Java 语法/黄金用例通过。

## 完成门禁

- [ ] `cargo check --locked -p jux_fmt --all-targets` → 退出 0。
- [ ] `cargo fmt -p jux_fmt -- --check` → 退出 0。
- [ ] `cargo clippy --locked -p jux_fmt --all-targets --all-features -- -D warnings` → 退出 0。
- [ ] `cargo test --locked -p jux_fmt --test formatter_gates` → 退出 0。
- [ ] 确认测试过滤器命中新增用例；0 tests 不算通过。仅有范围内的改动。通过后把索引本行改为 DONE，并附验证记录；独立评审者维护索引时交给评审者更新。

## 停止条件与维护提示

若原始样例已被 parser 错分，报告输入及原始 token；不要为掩盖上游错误去改词法器。

以后引入合并 token 的排版规则时，测试要保留 token 顺序和边界，而不是只要求能重新解析。
