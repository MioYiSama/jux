# M1A 实施计划：`jux fmt` 发布前修复与验收

**发布判定：待验证，不是已通过。** 2026-12-10 创建。基线是 `656dff9` 加未提交的 M1A 工作树；仅检出该 commit 缺少两个新 crate。每个计划列出自己的文件指纹、代码锚点、回归输入、实施步骤、验收命令与停止条件。编号与审计发现一一对应。

| 计划 | 实施目标 | 优先级 | 工作量 | 发布验收依赖 | 状态 |
|---|---|---|---|---|---|
| [001](001-protected-ranges.md) | 保护区跨越声明边界时，保留每个源码片段且只输出一次 | P1 | M | — | DONE (`94bec19`, `advisor/001-protected-ranges`) |
| [002](002-prefix-token-boundaries.md) | 相邻一元运算符不得合并成自增或自减 | P1 | S | — | DONE (`af442cc`, `advisor/002-prefix-token-boundaries`) |
| [003](003-call-chain-order.md) | 链式调用按原顺序输出接收者、方法及实参 | P1 | S | — | DONE (`4cc8ce1`, `advisor/003-call-chain-order`) |
| [004](004-text-block-unicode.md) | 含 Unicode 转义候选的 Text Block 按原字节输出 | P1 | S | — | DONE (`4b6f9e3`, `advisor/004-text-block-unicode`) |
| [005](005-comment-output-boundaries.md) | 保持行注释的词法边界，不让注释吞掉后续代码 | P1 | M | — | DONE (`b924904`, `advisor/005-comment-output-boundaries`) |
| [006](006-field-idempotence.md) | 连续字段的间距不依赖排版前的物理行数 | P2 | S | — | DONE (`0ffd548`, `advisor/006-field-idempotence`) |
| [007](007-safe-file-replacement.md) | 只写入显式允许的 Java 文件，失败不截断原件 | P1 | M | — | DONE (`ceedc06`, `advisor/007-safe-file-replacement`) |
| [008](008-absolute-config-search.md) | 让相对、绝对及虚拟输入路径发现同一份祖先配置 | P2 | S | — | DONE (`740cb53`, `advisor/008-absolute-config-search`) |
| [009](009-native-corpus-gate.md) | 让三份固定版本语料在格式化之后通过上游原生编译和测试 | P1 | L | 001–008 | IN PROGRESS（Steps 1–2 已并入 `9d695ad`；Step 3 待在 CI Linux runner 实跑三语料原生测试） |

## 执行顺序与并行边界

1. **先处理源码损坏：001–005。** 先用最小反例捕获原行为，再修复。001 和 005 共用保护区/注释代码，建议先合入 001；002 和 003 改同一表达式模块的不同函数，可独立开发。004 不依赖其他修复；真实 JDK 只用于验收，不进入 `jux fmt`。
2. **CLI 写盘保护 007 可同时启动**，不必等待 formatter 修好才防止截断文件。006、008 也没有逻辑前置。多个计划在同一测试文件新增用例，使用各自独有的测试前缀，不覆盖其他计划的断言。
3. **009 的 CI 建设可并行，最终绿灯必须最后取。** 只有在包含 001–008 的整合版本上，三个固定 SHA 的格式化后副本都完成原生编译并实际运行测试，才能判定门禁通过。不要用大量小测代替三路作业，也不要用 native 编译通过代替 002/004 的行为与值断言。

## 验证与交接

索引状态由执行人或指定评审者维护：`TODO` → `IN PROGRESS` → `DONE`；受阻标 `BLOCKED`，同一行写明可操作的原因。若在执行前已由其他变更解决，须凭原计划的回归证据标明，不重复实现。选中计划的具体门禁优先；集成阶段对应的现有 CI 命令是：

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo test --workspace --all-features`
- `cargo doc --workspace --all-features --no-deps`（CI 设置 `RUSTDOCFLAGS=-D warnings`）
- `cargo +1.88.0 check --locked --workspace --all-targets --all-features`（MSRV）

这里记录的是执行者的命令，不是本次审计或计划编写的测试结果。后续计划基线哈希因前置修复而变化时，比对代码锚点和行为契约，不回退已修复的代码。

## 已考虑但不列为修复

- **不默认删除未用导入、不启动 JVM 获取 classpath**：两者都是 M1A 的明确边界，不是缺陷。外部 JDK/Maven/Gradle 仅用于独立验收。
- **不全局关闭 import/修饰符排序或 Text Block 重排**：这会让相关测试变绿，却移除已经承诺的功能；相应计划只在确实不能安全改写的边界保守处理。
- **不把“EOF 的连续独立注释一定会合并”列为发现**：`format_leading_comments_for_eof` 对后续注释有明确换行分支。005 针对的是已核实的尾随行注释队列和 Verbatim 交界。
