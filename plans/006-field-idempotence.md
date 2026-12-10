# 006 · 连续字段的间距不依赖排版前的物理行数

**状态：TODO　|　优先级：P2　|　工作量：S　|　修复风险：低　|　类别：正确性　|　依赖：无**

## 执行基线

2026-12-10，HEAD `656dff9` **加上未提交的 M1A 工作树**。从仓库根目录执行；单独检出此 SHA 没有完整实现。先运行 `git diff --stat 656dff9..HEAD -- crates/jux_fmt/src/format/decl.rs crates/jux_fmt/src/format/mod.rs crates/jux_fmt/tests/formatter_gates.rs`，再对下列已有文件运行 `git hash-object <路径>`。仅比较提交差异不足以发现未跟踪文件漂移：

```text
98bfd4089117b18c01901784235e0c9f7522db23b710a2fa8908fba50b31b735  crates/jux_fmt/src/format/decl.rs
c9c020793026bb408a049c333f77d75b7e1f82ff9a60ec22c5230fb41f7dcc76  crates/jux_fmt/src/format/mod.rs
bd380c9a9fdc0f4d7428068a09d8bb7e9373503fca3b97aa95c78707aa2ab87f  crates/jux_fmt/tests/formatter_gates.rs
```

哈希变化时逐项核对下文代码锚点；其他计划仅追加测试不构成冲突。实现、契约或夹具已变到无法对应时停止并请求重估。**不要**重置用户工作树。使用 Rust 2024 / Cargo workspace（MSRV 1.88），Rust 修改按 rust-best-practices；如确需依赖，仅使用 workspace.dependencies。

## 要解决的问题

用户执行写回再执行 --check 应得到成功，而不是因为第一遍插入了折行就需要第二次写回。字段、注解元素以及 compact compilation unit 的同类规则都须稳定。

## 现状与约定

`format/decl.rs:531–557` 的条件包含 `!is_multiline_node(prev, src) && !is_multiline_node(curr, src)`。顶层 compact fields 在同文件 78–91 行重复该判断。`format/mod.rs` 的 `is_multiline_node` 扫描输入切片；字段 initializer 在 `decl.rs:943–970` 使用 SoftLineOrSpace，首轮即可将单行变多行。借用 `formatter_gates.rs:16–30` 的 `format_and_verify_idempotent`，它也断言第二遍 `changed == false`。

## 改动边界

- `crates/jux_fmt/src/format/decl.rs`
- `crates/jux_fmt/src/format/mod.rs`
- `crates/jux_fmt/tests/formatter_gates.rs`

除此之外只更新 `plans/README.md` 本行状态。不得顺手调整其他模块、预设黄金或路线图来消除失败。保持 `jux fmt` 纯语法、运行时零 JVM、不删除导入。若需隔离分支，以含上述 M1A 内容的基线为起点，建议 `advisor/006-field-idempotence`；未经授权不提交、不推送、不发 PR。

## 回归场景

增加 `field_spacing_stable_` 测试。两个连续字段没有空行，首个初始化值在窄列宽下必须折行；无修饰符的短字段、多行注解字段、空行分开的字段、带 Javadoc 的后继字段、两个方法之间、compact source 连续字段、注解类型内连续元素均应稳定。断言第一遍确实产生折行且不改变 token，然后断言第二遍不变。

## 实施步骤

### 1. 加入宽/窄行和布局对照。至少一个 fixture 的原字段是单行、第一次结果是多行；不要把输入预先排成期望输出。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates field_spacing_stable_` → 旧实现的第二次输出多出一空行。

### 2. 用稳定的成员类别和文档附着决定默认间距：连续普通字段/注解元素保持紧凑，显式空行与 Javadoc 等既有独立间隔保留；不要根据任一输入 token 区间是否包含换行决定。对 compact 分支采用相同原则。仅当没有调用者时删掉 is_multiline_node 和多余 src 参数。若一个物理空行被分在前后 token 的 trivia，按 CST 边界识别，不要把一个普通换行误判成空行。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates` → 宽窄及三预设下首遍稳定；现有黄金通过。

## 完成门禁

- [ ] `cargo check --locked -p jux_fmt --all-targets` → 退出 0。
- [ ] `cargo fmt -p jux_fmt -- --check` → 退出 0。
- [ ] `cargo clippy --locked -p jux_fmt --all-targets --all-features -- -D warnings` → 退出 0。
- [ ] `cargo test --locked -p jux_fmt --test formatter_gates` → 退出 0。
- [ ] `cargo test --locked -p jux_cli --test cli_fmt` → 退出 0。
- [ ] 确认测试过滤器命中新增用例；0 tests 不算通过。仅有范围内的改动。通过后把索引本行改为 DONE，并附验证记录；独立评审者维护索引时交给评审者更新。

## 停止条件与维护提示

若需要在库或 CLI 内部循环格式化两次才能通过，停止：那是掩盖非幂等，而不是修复间距规则。不要通过整体删除空行或放宽幂等断言解决问题。

新增布局规则时优先依赖稳定语法特征；若依赖输入 trivia，必须对照未排版输入及其首轮输出。
