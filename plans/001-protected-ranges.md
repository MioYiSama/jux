# 001 · 保护区跨越声明边界时，保留每个源码片段且只输出一次

**状态：TODO　|　优先级：P1　|　工作量：M　|　修复风险：中　|　类别：正确性　|　依赖：无**

## 执行基线

2026-12-10，HEAD `656dff9` **加上未提交的 M1A 工作树**。从仓库根目录执行；单独检出此 SHA 没有完整实现。先运行 `git diff --stat 656dff9..HEAD -- crates/jux_fmt/src/format/decl.rs crates/jux_fmt/src/format/mod.rs crates/jux_fmt/tests/formatter_gates.rs`，再对下列已有文件运行 `git hash-object <路径>`。仅比较提交差异不足以发现未跟踪文件漂移：

```text
98bfd4089117b18c01901784235e0c9f7522db23b710a2fa8908fba50b31b735  crates/jux_fmt/src/format/decl.rs
c9c020793026bb408a049c333f77d75b7e1f82ff9a60ec22c5230fb41f7dcc76  crates/jux_fmt/src/format/mod.rs
bd380c9a9fdc0f4d7428068a09d8bb7e9373503fca3b97aa95c78707aa2ab87f  crates/jux_fmt/tests/formatter_gates.rs
```

哈希变化时逐项核对下文代码锚点；其他计划仅追加测试不构成冲突。实现、契约或夹具已变到无法对应时停止并请求重估。**不要**重置用户工作树。使用 Rust 2024 / Cargo workspace（MSRV 1.88），Rust 修改按 rust-best-practices；如确需依赖，仅使用 workspace.dependencies。

## 要解决的问题

格式化器不能把有效 Java 的一部分当作空白删除。当前列表遍历将“保护区于此节点前开始”误当成“整个节点已被输出”。文件写回后，保护区外的初始化器、方法体甚至类的右花括号都可能消失。

## 现状与约定

`format/decl.rs:45–54` 的顶层遍历和 `format/mod.rs:611–618` 的成员/语句遍历都有同一序列：
```rust
parts.push(self.emit_protected_region(first_tok.as_ref(), region));
skip_until = Some(region.range.end());
prev_node = Some(item);
idx += 1;
```
`emit_protected_region` 只复制 `region.range`。`text_range()` 不含外侧 trivia，`full_range()` 包含；不可互换。沿用 `format/mod.rs:309–329` 的分工：输出前置注释，复制原始切片，再通过 tracker 按实际切片范围记账。M1A 的保护对象是从 `off` 注释开始到 `on` 注释结束的原始字节。

## 改动边界

- `crates/jux_fmt/src/format/decl.rs`
- `crates/jux_fmt/src/format/mod.rs`
- `crates/jux_fmt/tests/formatter_gates.rs`

除此之外只更新 `plans/README.md` 本行状态。不得顺手调整其他模块、预设黄金或路线图来消除失败。保持 `jux fmt` 纯语法、运行时零 JVM、不删除导入。若需隔离分支，以含上述 M1A 内容的基线为起点，建议 `advisor/001-protected-ranges`；未经授权不提交、不推送、不发 PR。

## 回归场景

在 formatter_gates.rs 新增 `protected_boundary_` 前缀的表驱动测试，参照 `formatter_off_on_protection_zones_stay_verbatim_and_idempotent`。覆盖 (a) 独立 off 行在字段前、字段写成 `int x =` 后换行、独立 on 行后是 `1;`；(b) off 在顶层 class 前、on 在类内部；(c) 从一个成员前开始、在下一成员内部结束；(d) 跨多个完整同级节点；(e) 未闭合到 EOF。至少一个 fixture 采用 CRLF 和非 ASCII 注释。检查原保护切片出现一次（闭合样例含两个标记）；重解析合法样例无错误且保留字段/方法及值，保护区外的另一个完整兄弟节点确实被格式化；两次输出相等。

## 实施步骤

### 1. 先在上述路径添加回归；不要仅断言标记还在。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates protected_boundary_` → 当前基线至少一个合法样例因缺失后缀失败。

### 2. 把“发射片段 + 返回下个未处理 sibling 下标”抽为共用规则。仅跳过已完整复制的节点；若边界切进节点，保守地把覆盖范围扩到该最小相交兄弟的 token 末端，保留整个原始片段而不是从半个表达式重新排版。跨多个 sibling 的起点、终点均使用同一字节游标；不得重复发射 end 节点的前缀。保留切片外的前导和尾随注释，并避免对延伸到父容器外的片段再输出同一关闭符。顶层/类成员/语句走同一推进规则。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates` → 新旧保护区、错误恢复、注释及黄金用例全部通过。

## 完成门禁

- [ ] `cargo check --locked -p jux_fmt --all-targets` → 退出 0。
- [ ] `cargo fmt -p jux_fmt -- --check` → 退出 0。
- [ ] `cargo clippy --locked -p jux_fmt --all-targets --all-features -- -D warnings` → 退出 0。
- [ ] `cargo test --locked -p jux_fmt --test formatter_gates` → 退出 0。
- [ ] 确认测试过滤器命中新增用例；0 tests 不算通过。仅有范围内的改动。通过后把索引本行改为 DONE，并附验证记录；独立评审者维护索引时交给评审者更新。

## 停止条件与维护提示

若只能通过复制整个文件、删 token 或屏蔽 comment tracker 才能变绿，停止并附最小 Java 源码和 CST 范围。若单一列表无法拥有跨层片段，向最近能完整覆盖它的结构边界提升，不要让子列表和父列表分别发射同一字节。

审查每次推进的下标是否与实际复制范围一致；允许对边界相交节点少做排版，不允许少输出或重复输出。不要改变 formatter 指令的识别语法。
