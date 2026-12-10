# 008 · 让相对、绝对及虚拟输入路径发现同一份祖先配置

**状态：TODO　|　优先级：P2　|　工作量：S　|　修复风险：低　|　类别：正确性　|　依赖：无**

## 执行基线

2026-12-10，HEAD `656dff9` **加上未提交的 M1A 工作树**。从仓库根目录执行；单独检出此 SHA 没有完整实现。先运行 `git diff --stat 656dff9..HEAD -- crates/jux_fmt/src/options.rs crates/jux_fmt/tests/formatter_gates.rs crates/jux_cli/tests/cli_fmt.rs`，再对下列已有文件运行 `git hash-object <路径>`。仅比较提交差异不足以发现未跟踪文件漂移：

```text
9852c23a362b6a66645e2f3a9a30139c8cd81acd8b0b45677ae9e10df7111489  crates/jux_fmt/src/options.rs
bd380c9a9fdc0f4d7428068a09d8bb7e9373503fca3b97aa95c78707aa2ab87f  crates/jux_fmt/tests/formatter_gates.rs
0a8d6324e0c868db92ea5af88e37ebf95255a42212357d03cf4af47023700e4c  crates/jux_cli/tests/cli_fmt.rs
```

哈希变化时逐项核对下文代码锚点；其他计划仅追加测试不构成冲突。实现、契约或夹具已变到无法对应时停止并请求重估。**不要**重置用户工作树。使用 Rust 2024 / Cargo workspace（MSRV 1.88），Rust 修改按 rust-best-practices；如确需依赖，仅使用 workspace.dependencies。

## 要解决的问题

在多模块仓库中，终端常在子模块内运行，而编辑器常传绝对路径。相同文件必须继承相同的祖先配置；虚拟 stdin 文件不要求已经在磁盘上存在。

## 现状与约定

`options.rs:260–265` 直接对 target_path 求 parent；`find_nearest_file:381–390` 及 `collect_editorconfig_chain:510–531` 都只沿 `current.parent()` 遍历，因此相对路径不会向上越过当前目录。`fmt_cmd.rs:415–426` 最终调用 `FormatOptions::resolve_for_path(file_path)`。沿用原来的优先级：preset 默认值 < `.editorconfig` < 最近 `jux.toml [fmt]` 的显式项；`root = true` 只截断 EditorConfig 搜索。错误仍使用 `ConfigError::Io { path, source }`。

## 改动边界

- `crates/jux_fmt/src/options.rs`
- `crates/jux_fmt/tests/formatter_gates.rs`
- `crates/jux_cli/tests/cli_fmt.rs`

除此之外只更新 `plans/README.md` 本行状态。不得顺手调整其他模块、预设黄金或路线图来消除失败。保持 `jux fmt` 纯语法、运行时零 JVM、不删除导入。若需隔离分支，以含上述 M1A 内容的基线为起点，建议 `advisor/008-absolute-config-search`；未经授权不提交、不推送、不发 PR。

## 回归场景

在 cli_fmt.rs 加 `relative_config_` 测试：TempDir/repo 根放 `.editorconfig` 与 `jux.toml`，下建 module/src，在子进程 `.current_dir(module)` 下分别用相对路径和绝对路径访问同一输入；对比输出字节且断言根配置实际生效（例如 CRLF + 四空格）。覆盖直接文件、目录 `.`、尚不存在的 `--stdin-filename src/New.java`、最近 `jux.toml` 胜过外层，以及内层 EditorConfig 的 root 截断外层配置。每个子场景使用互不污染的 TempDir 或 stdin/check；不要修改并行测试进程 cwd。

## 实施步骤

### 1. 加入子进程回归；保留现有 formatter_gates 的显式配置优先级测试。

**验证：** `cargo test --locked -p jux_cli --test cli_fmt relative_config_` → 旧实现从模块相对路径找不到项目根配置。

### 2. 只在公共解析入口规范搜索起点：将相对目标锚定到进程 cwd（使用支持不存在尾部的绝对路径 API，不用 canonicalize），绝对输入不重新解析；获取 cwd/路径失败映射 ConfigError::Io。然后照常判断目录/文件并对绝对起点运行两条现有搜索链。无需让 CLI 的展示路径变成绝对路径，不改配置合并与缓存策略。

**验证：** `cargo test --locked -p jux_cli --test cli_fmt relative_config_` → 四种输入形态及配置覆盖/截断场景通过。

### 3. 检查旧解析用例与三平台路径回归。

**验证：** `cargo test --locked -p jux_fmt --test formatter_gates config_resolution && cargo test --locked -p jux_cli --test cli_fmt` → 原有优先级、虚拟路径及写回契约全部通过。

## 完成门禁

- [ ] `cargo check --locked -p jux_fmt -p jux_cli --all-targets` → 退出 0。
- [ ] `cargo fmt -p jux_fmt -p jux_cli -- --check` → 退出 0。
- [ ] `cargo clippy --locked -p jux_fmt -p jux_cli --all-targets --all-features -- -D warnings` → 退出 0。
- [ ] `cargo test --locked -p jux_fmt --test formatter_gates config_resolution` → 退出 0。
- [ ] `cargo test --locked -p jux_cli --test cli_fmt` → 退出 0。
- [ ] 确认测试过滤器命中新增用例；0 tests 不算通过。仅有范围内的改动。通过后把索引本行改为 DONE，并附验证记录；独立评审者维护索引时交给评审者更新。

## 停止条件与维护提示

若要让测试通过必须创建虚拟源文件、改 cwd 全局状态或扫描 repo 以外的新目录树，停止。只允许沿输入的祖先链查找，不扩展 EditorConfig glob 支持。

Windows 盘符/UNC 情况交给标准 Path API，避免拼接路径字符串。归一化只用于发现配置，不改变 diff/诊断中的用户路径。
