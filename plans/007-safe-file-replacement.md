# 007 · 只写入显式允许的 Java 文件，失败不截断原件

**状态：TODO　|　优先级：P1　|　工作量：M　|　修复风险：中　|　类别：文件安全　|　依赖：无**

## 执行基线

2026-12-10，HEAD `656dff9` **加上未提交的 M1A 工作树**。从仓库根目录执行；单独检出此 SHA 没有完整实现。先运行 `git diff --stat 656dff9..HEAD -- crates/jux_cli/src/fmt_cmd.rs crates/jux_cli/Cargo.toml crates/jux_cli/tests/cli_fmt.rs`，再对下列已有文件运行 `git hash-object <路径>`。仅比较提交差异不足以发现未跟踪文件漂移：

```text
9ab1ee25fcc0906dd6413cb88c12f88fe557a8a81447f1b746552c2d15abaecd  crates/jux_cli/src/fmt_cmd.rs
7403c12a83377049644b523deab807cbb63519431bc9805f3c2053b715d7aa39  crates/jux_cli/Cargo.toml
0a8d6324e0c868db92ea5af88e37ebf95255a42212357d03cf4af47023700e4c  crates/jux_cli/tests/cli_fmt.rs
```

哈希变化时逐项核对下文代码锚点；其他计划仅追加测试不构成冲突。实现、契约或夹具已变到无法对应时停止并请求重估。**不要**重置用户工作树。使用 Rust 2024 / Cargo workspace（MSRV 1.88），Rust 修改按 rust-best-practices；如确需依赖，仅使用 workspace.dependencies。

## 要解决的问题

默认模式会修改磁盘文件，选择文件和提交新内容是两道独立防线。混合 glob 不能把构建脚本当 Java 覆盖；空间不足等写入错误不能令原件只剩一部分。保证是单文件替换，不承诺整个仓库事务。

## 现状与约定

`fmt_cmd.rs:98–106` 用 `target.is_file()` 收集所有显式文件；197 行只有 walker 检查 `.java`。`process_file:315–323` 直接 `fs::write(path, formatted.output.as_bytes())`。保留 `report_outcomes` 契约：有差异的 check/diff 为 1，I/O/输入错误为 2，成功为 0。`tests/cli_fmt.rs` 已有 TempDir、真实二进制和写前写后字节断言。`tempfile.workspace = true` 已是 CLI 开发依赖并在根 workspace 和 lockfile 中，无须引入新版本。

## 改动边界

- `crates/jux_cli/src/fmt_cmd.rs`
- `crates/jux_cli/Cargo.toml`
- `crates/jux_cli/tests/cli_fmt.rs`

除此之外只更新 `plans/README.md` 本行状态。不得顺手调整其他模块、预设黄金或路线图来消除失败。保持 `jux fmt` 纯语法、运行时零 JVM、不删除导入。若需隔离分支，以含上述 M1A 内容的基线为起点，建议 `advisor/007-safe-file-replacement`；未经授权不提交、不推送、不发 PR。

## 回归场景

在 cli_fmt.rs 加 `safe_target_` 测试：显式单一非 Java 文件；列表首项是待格式化 Java、末项为非 Java（所有原字节不变、退出 2）；目录下混合文件只改 Java；合法直接文件成功替换且第二次 check 为 0；已有 check/diff 不写盘。Unix 加 `PermissionsExt` mode 保留及显式文件 symlink 不改链接/目标的用例。对写入中途失败，不依赖 root、磁盘配额、定时杀进程或 /dev/full：在 fmt_cmd.rs 的私有 helper 单测把写入函数注入，写部分字节后返回 I/O Error，断言原文件完整、临时文件被清理。

## 实施步骤

### 1. 增加 safe_target_ 端到端测试；用 TempDir 和原始字节比较，不依赖本机 umask。

**验证：** `cargo test --locked -p jux_cli --test cli_fmt safe_target_` → 旧 CLI 对显式非 Java 或混合目标不能满足错误码/原字节契约。

### 2. 将 `.java` 大小写规则提取给显式文件与目录项共用。在启动任何 worker 或处理 direct_files 之前验证全部显式路径；非 Java 的显式文件报错，遍历遇到非 Java 仍继续。写回时对最终路径分量是符号链接的显式文件采用拒绝策略（清楚报错，不用 rename 把链接换成普通文件）；虚拟 stdin 路径不纳入此检查。

**验证：** `cargo test --locked -p jux_cli --test cli_fmt safe_target_` → 输入验证覆盖的场景全部通过；原文件保持不变。

### 3. 将 tempfile 从 dev-dependencies 移至 dependencies（仍使用 workspace = true）。已改变的普通 Java 文件：在同一父目录建 NamedTempFile → 写完整内容并检查写/flush 错误 → 恢复原权限位 → 使用支持替换已存在目标的 persist；失败只清理临时文件，绝不先删除原件，也不回退截断覆写。保留只读文件的拒绝语义；不可借目录写权限绕过只读标记。仅成功替换后计入 changes。未变化文件不建临时文件；check/diff 走原只读路径。在私有测试缝注入中途失败。

**验证：** `cargo test --locked -p jux_cli --bin jux && cargo test --locked -p jux_cli --test cli_fmt` → 错误注入、成功替换、原有 CLI 测试均绿；三平台 CI 通过。

## 完成门禁

- [ ] `cargo check --locked -p jux_cli --all-targets` → 退出 0。
- [ ] `cargo fmt -p jux_cli -- --check` → 退出 0。
- [ ] `cargo clippy --locked -p jux_cli --all-targets --all-features -- -D warnings` → 退出 0。
- [ ] `cargo test --locked -p jux_cli --test cli_fmt` → 退出 0。
- [ ] `cargo test --locked -p jux_cli --bin jux` → 退出 0。
- [ ] 确认测试过滤器命中新增用例；0 tests 不算通过。仅有范围内的改动。通过后把索引本行改为 DONE，并附验证记录；独立评审者维护索引时交给评审者更新。

## 停止条件与维护提示

若目标平台不能在保留必要权限的前提下安全替换，不使用先删再写的降级。若项目要求保留硬链接身份、ACL 或扩展属性，普通 rename 并不保证这些属性：先报告平台和要求，再决定显式拒绝或专用策略。不要声称该方案提供断电持久性或防止外部编辑竞争。

路径验证和文件提交必须有各自的失败测试。该计划不更改 ignore 语义，不引入全仓 rollback，也不把只读模式转换成临时写盘。
