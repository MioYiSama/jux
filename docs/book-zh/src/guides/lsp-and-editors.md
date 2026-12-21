# LSP 与编辑器

jux 提供原生的 Java 语言服务器 `jux lsp`，以及 VS Code、Zed、Neovim 的薄适配扩展。语言服务器与 `jux check` 共享同一语义引擎与修复逻辑，诊断集合、规则代码与修复结果保持一致。

## 启动语言服务器

```sh
jux lsp
jux lsp --stdio
jux lsp --listen 127.0.0.1:9257
jux lsp --connect 127.0.0.1:9257
jux lsp --project path/to/jux-project.json
jux lsp --jdk temurin-21
jux lsp --auto-sync
```

| 参数 | 说明 |
| :--- | :--- |
| `--stdio` | 使用标准输入输出（默认）。与 `--listen` / `--connect` 互斥。 |
| `--listen <ADDR>` | 监听 TCP 地址等待客户端连接。 |
| `--connect <ADDR>` | 主动连接某个 TCP 地址上的客户端。 |
| `--project <PATH>` | 读取显式的 `jux-project.json` 项目模型。 |
| `--jdk <SPEC_OR_PATH>` | 选择 JDK 安装或主目录。 |
| `--auto-sync` | 初始化期间运行项目构建工具同步模型。 |

TCP 连接**没有身份认证**，只应在可信环境（如本机调试）使用；日常编辑器集成请使用 stdio。

服务器会自动识别 `jux.toml`、Maven 与 Gradle 项目，也优先读取工作区中的 `jux-project.json`。默认只做静态发现，不执行构建脚本。在信任项目时，可以通过客户端命令 `jux.syncProject` 或启动参数 `--auto-sync` 运行构建工具同步模型——同步会执行项目构建脚本，存在任意代码执行风险。

### 查看第三方依赖源码

对第三方类或方法使用“转到定义”时，jux 优先打开只读的 Java 源码。原生项目可运行 `jux sync` 为已有依赖补下载 `-sources.jar`，再重新加载项目。Maven 和 Gradle 项目则在 `jux.syncProject` 或 `--auto-sync` 时尝试获取源码。静态发现和跳转本身不会联网。

如果仓库没有发布源码、下载失败或找不到对应声明，jux 会显示由字节码生成的声明，不影响编译。

将鼠标悬停在项目或依赖的符号上，可以在签名下方阅读 Markdown 格式的 Javadoc。参数、返回值和异常分组展示，示例代码保留缩进。也支持 `///` 多行 Markdown 文档注释。

### 分级就绪与重载

- 打开文件后先提供语法诊断与文档大纲；
- 随后按需提供类型检查、补全、悬停与跳转；
- 后台完成全局索引后，查找引用才可用；
- 重命名（全局改写）还要求项目模型完整（`ModelCompleteness::Complete`）且该快照的全局反向索引已就绪。

构建文件（如 `jux.toml`、`jux-project.json` 等）变化会触发模型重载。重载失败时会保留未保存的编辑，并暂停全局改写，避免在不完整模型上执行重命名。

## 安全重命名边界

全局 `Rename` / 跨文件重构是最需要谨慎的操作。jux 强制以下前置条件：

1. **相关项目模型完整**：`completeness.status` 必须为 `complete`。即使已知文件 100% 已建索引，只要模型漏掉了生成源码根等（`partial`），全局重命名就会被拦截并说明原因。
2. **全局反向索引就绪**：当前快照尚未完成全局反向索引时拒绝重命名。
3. **服务端返回的编辑与文档版本匹配**：对客户端已打开的文档使用 LSP 版本化标识符；版本不匹配则拒绝应用。
4. **未打开文件的快照校验与确认**：服务端返回针对未打开磁盘文件的编辑时，客户端必须支持修改确认（change annotations / 预览确认）或校验快照摘要。服务端在客户端不支持相应能力时会拒绝编辑未打开的文件。

客户端集成情况：

- **VS Code**：扩展在把编辑交给编辑器应用前，读取未打开文件并与服务端返回的 SHA-256 快照比对；不一致会中止重命名。VS Code 自身的 change-annotation 确认仍会生效。
- **Neovim**：重命名时先校验已打开文档版本，提示服务端的 change annotations；随后在应用前本地计算未打开文件的 SHA-256，并请求服务器 `jux.verifyUnopenedDigests` 再校验一次，任一失败即中止。
- **Zed**：Zed 扩展 API 无法拦截重命名写入，也不支持客户端摘要校验；服务端因此拒绝编辑未打开的文件，除非客户端声明支持 change annotation。若需要客户端快照校验，请使用 VS Code 或 Neovim。

**重要限制**：摘要校验与实际写入不是原子操作。在确认预览期间或服务端返回编辑之后，如果外部进程修改了文件，仍存在文件系统竞态（TOCTOU）。请避免在确认重命名时同时修改相关文件；服务端与客户端会尽力在任何可检测的变更上拒绝静默覆盖，但不会宣称无条件安全。

## VS Code

扩展源码位于 `editors/vscode/`。

安装与开发：

```sh
cd editors/vscode
npm install
npm run compile
```

在 VS Code 中打开该目录，启动 Extension Development Host 即可加载扩展。扩展需要单独安装 `jux`（扩展不内嵌二进制）。工作区必须受信任：扩展声明不支持不受信任的工作区，因为启动工作区语言服务器并同步项目可能执行构建脚本。

- 设置 `jux.server.path` 指定 `jux` 可执行文件；否则按顺序搜索工作区文件夹内的 `.jux/bin`、`PATH`、`~/.jux/bin`。
- 打开 Java 项目后，状态栏显示索引就绪度与模型缺口。
- 命令面板提供 **jux: Sync Project**、**jux: Restart Server**、**jux: Show Output**。
- 重命名前校验未打开文件的服务端 SHA-256 快照，发现磁盘变更会中止；VS Code 的修改确认仍适用。
- 验证发生在编辑器应用编辑之前，验证之后的外部磁盘修改仍属于文件系统竞态。

## Zed

扩展位于 `editors/zed/`。

- 单独安装 `jux`；
- 在 Zed 中执行 **zed: install dev extension** 并选择 `editors/zed/` 目录（或通过扩展仓库发布渠道安装）；扩展自带 Java 语言定义、tree-sitter-java 语法与查询，并注册 `jux` 语言服务器；
- 若之前安装过 Zed 的 **Java** 扩展（`zed-extensions/java`），请卸载它，或在 `settings.json` 中只启用 `jux`，避免重复的 Java 语言定义与 `jdtls`：

```json
{
  "languages": {
    "Java": {
      "language_servers": ["jux"]
    }
  }
}
```

- 扩展在 worktree 的 `PATH` 中寻找 `jux`，也可在设置中配置 `lsp.jux.binary.path`；
- 可按需配置 `lsp.jux.initialization_options` 与 `lsp.jux.settings`。

由于 Zed 扩展 API 不暴露重命名编辑拦截或客户端摘要校验，服务端会拒绝未经客户端能力声明的未打开文件编辑；需要客户端快照校验时请改用 VS Code 或 Neovim。

## Neovim

客户端位于 `editors/neovim/`，要求 Neovim 0.11 或更高版本，`jux` 在 `PATH` 中。

```lua
vim.opt.runtimepath:append("/path/to/jux/editors/neovim")
-- 使用标准配置
vim.lsp.enable("jux")
-- 或覆盖配置
require("jux").setup({})
```

打开 jux、Maven 或 Gradle 项目中的 Java 文件即可启动。提供的命令：

| 命令 | 行为 |
| :--- | :--- |
| `:JuxSync` | 请求服务器重新加载项目（`jux.syncProject`）。 |
| `:JuxInfo` | 查看就绪状态与模型缺口。 |
| `:JuxVerifyDigests {json}` | 校验一个 JSON 对象（文件 URI → SHA-256 摘要），发送前会先在本地检查文件摘要。 |

重命名会提示服务端的 change annotations，在应用前本地读取未打开文件并校验 SHA-256，同时请求服务器校验快照；任一环节失败都会中止。与 VS Code 一样，校验与实际写入之间的外部修改仍属于文件系统竞态。

## 其他 LSP 客户端

在任意 LSP 客户端中把 Java 语言服务器命令设为：

```text
jux lsp --stdio
```

根目录设为工作区目录。客户端应支持：

- LSP 变更注解（change annotations）与服务端返回的 `needsConfirmation` 预览确认；
- 服务器自定义的 `workspace/executeCommand`，用于 `jux.syncProject`、`jux.verifyUnopenedDigests` 等操作。

若客户端不能支持未打开文件的修改确认，服务端会保守拒绝跨文件重命名中涉及未打开文件的编辑；常规诊断、补全、悬停、跳转与已打开文件内的操作不受影响。

## 诊断与修复一致性

语言服务器直接复用 `jux check` / `jux lint` 的诊断、规则配置与 `CodeFix`：编辑器中的 Diagnostic 与 Code Action 对应 CLI 的同一批规则与修复，`jux check` 与 `jux lsp` 在同一项目模型下诊断集合、规则代码、位置与修复应保持一致。配置的抑制与 `[lint]` 规则同样对 LSP 生效。
