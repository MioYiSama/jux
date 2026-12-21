# 从 Checkstyle 与 EditorConfig 迁移

`jux migrate --from checkstyle` 读取 Checkstyle XML 配置（以及可选的 `.editorconfig`），把可表达的检查与格式规则写入现有或新的 `jux.toml`，并明确报告哪些 Checkstyle 模块由 `jux fmt` 接管、哪些模块无法完整迁移。

## 迁移命令

```sh
jux migrate --from checkstyle --dry-run
jux migrate --from checkstyle
jux migrate --from checkstyle config/checkstyle.xml
jux migrate --from checkstyle config/checkstyle.xml \
  --editorconfig .editorconfig \
  --output jux.toml
```

参数：

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `[PATH]` | `checkstyle.xml` | 输入的 Checkstyle XML 配置文件。 |
| `--editorconfig <PATH>` | XML 同目录下的 `.editorconfig`（若存在） | 作为格式化默认值的 EditorConfig 文件。 |
| `--output <PATH>` | XML 同目录下的 `jux.toml` | 写入或合并的目标 TOML 文件。 |
| `--dry-run` | 关闭 | 把生成的 TOML 输出到 stdout，不修改任何文件。 |

行为细节：

- 已有目标 `jux.toml` 会被保留并合并：迁移只补充缺失的键，**已有设置优先**，注释与格式通过保留式 TOML 编辑保持不变；`--dry-run` 也只打印最终合并结果。
- 生成的规则写入 `[lint.rules]`；如果根清单没有 `[lint]` 但已有 `[workspace.lint]`，规则会写入 `[workspace.lint]`（迁移器识别两种位置）。
- 迁移完成后会验证生成的格式化配置；无效配置会报错并中止。
- stderr 输出两类报告：

  ```text
  handled by jux fmt: <Checkstyle 模块名>
  not migrated: <Checkstyle 模块名或配置路径>
  ```

  这些报告只提示需要人工关注，不影响成功退出（退出码 0）；XML 解析失败或 I/O 错误返回退出码 2。

## 规则与级别映射

所有 Checkstyle `severity` 映射为 jux Lint 级别：

| Checkstyle severity | jux 级别 |
| :--- | :--- |
| `error` | `error` |
| `warning` | `warn` |
| `info` | `info` |
| `ignore` | `allow`（Lint 映射规则写成 `allow`；仅由 `jux fmt` 接管的格式模块不写入） |

子模块未显式声明 `severity` 时继承父模块级别（根默认 `error`）。Checkstyle 模块名去掉末尾的 `Check` 后缀（例如 `EqualsHashCodeCheck` → `EqualsHashCode`）后与 jux 规则的 Checkstyle 别名匹配，写入 `[lint.rules]` 的完整规则 ID。支持阈值的复杂度规则可将 Checkstyle 的 `max` 映射为 `{ level = "...", max = N }`；非复杂度规则带 `max` 等额外属性时会被视为不完整并报告。模块带有无法表达的属性（如 `tokens`、`format`、自定义选项）时，仍会迁移可表达部分，并记录 `not migrated: <模块名>`（`handled by jux fmt` 仍可能同时出现）。未知 severity 或结构不完整的模块也会被报告。

完全无法识别的模块（包括没有 Checkstyle 别名的 `UnusedImports` 等）会报告为 `not migrated`，请人工确认是否需要对应 jux Lint 规则。

## 格式化模块映射

Checkstyle 中偏重排版风格的模块由 `jux fmt` 原生接管：

| Checkstyle 模块 | 映射到 `[fmt]` 或行为 |
| :--- | :--- |
| `LineLength` | `max` → `line-width`（未给出时默认 80）；除 `max` / `severity` 外的属性会导致额外报告 `not migrated` |
| `Indentation` | `basicOffset` → `indent-width`（未给出时默认 4）；`lineWrappingIndentation` → `continuation-indent-width`（未给出时默认 4）。由于其它缩进选项无法完整表达，当前总会同时报告 `not migrated` |
| `FileTabCharacter` | `indent-style = "spaces"`；当前总会同时报告 `not migrated` |
| `WhitespaceAround`、`WhitespaceAfter`、`NoWhitespaceBefore`、`NoWhitespaceAfter`、`LeftCurly`、`RightCurly`、`NewlineAtEndOfFile` | 由 `jux fmt` 的排版规则覆盖，报告 `handled by jux fmt`；若模块带有额外非 `severity` 属性，还会同时报告 `not migrated` |
| `ImportOrder` | 尝试把 `groups` 与 `option`（`top`/`bottom`）映射为 `fmt.import-order`，但排序、分组间距与正则匹配并非完全等价，不报告 `handled`，并报告为未完整迁移 |
| `CustomImportOrder` | 仅尝试从 `customImportOrderRules` 映射 `import-order`，同样报告为未完整迁移 |
| `Checker`、`TreeWalker` | 容器模块（仅允许 `severity` 属性） |

未列出的 Checkstyle 模块若没有匹配的 jux Lint 规则，会被报告为 `not migrated`；有 Checkstyle 别名匹配的规则（如 `EqualsHashCode`、`EmptyCatchBlock`、`RedundantImport`、`SimplifyBooleanExpression`、`AvoidStarImport` 等）按上面的规则映射到 `[lint.rules]`。`UnusedImports` 等语义规则目前没有 Checkstyle 别名，会报告为未迁移。`severity = ignore` 的格式模块不会写入 `[fmt]`；若它没有 Lint 别名，仍可能出现在 `not migrated` 中供人工确认。

## EditorConfig 迁移

`jux migrate --from checkstyle` 会读取 `.editorconfig`（默认位于 XML 同目录，可通过 `--editorconfig` 指定），识别的 Java 节包括 `*`、`*.java`、`**.java` 与包含 `java` 的 `*.{...,java,...}` 列表。支持的键：

| EditorConfig 键 | 映射到 `[fmt]` |
| :--- | :--- |
| `indent_style = space\|tab` | `indent-style = "spaces"\|"tabs"` |
| `indent_size`（或未设置时的 `tab_width`） | `indent-width` |
| `max_line_length` | `line-width` |
| `end_of_line = lf\|crlf` | `line-ending` |

优先级从高到低为：已有 `jux.toml` 中的设置 > Checkstyle 配置 > `.editorconfig`。迁移完成后，在 `jux fmt` 运行时仍会按“预设 < `.editorconfig` < `jux.toml [fmt]`”的规则解析：`.editorconfig` 只提供未在 `jux.toml` 中显式设置的默认值。

## 示例

输入 `checkstyle.xml`：

```xml
<module name="Checker">
  <module name="LineLength">
    <property name="max" value="120"/>
  </module>
  <module name="TreeWalker">
    <module name="EqualsHashCode"/>
    <module name="UnusedImports">
      <property name="severity" value="warning"/>
    </module>
    <module name="CyclomaticComplexity">
      <property name="max" value="20"/>
    </module>
    <module name="JavadocMethod"/>
  </module>
</module>
```

执行：

```sh
jux migrate --from checkstyle --dry-run
```

生成的 TOML 片段（合并到已有 `jux.toml` 的缺失项）：

```toml
[fmt]
line-width = 120

[lint.rules]
"suspicious/equals-without-hashcode" = "error"
"complexity/cyclomatic-complexity" = { level = "error", max = 20 }
```

（`EqualsHashCode` 按别名表映射到 `suspicious/equals-without-hashcode`；`CyclomaticComplexity` 继承默认 `error` 级别并带 `max = 20`；`UnusedImports` 当前没有 Checkstyle 别名，因此未迁移。）

stderr 类似：

```text
handled by jux fmt: LineLength
not migrated: UnusedImports
not migrated: JavadocMethod
```

## 迁移后核查

1. 运行 `jux fmt --check src`，确认排版结果符合团队预期；如需调整，编辑 `jux.toml [fmt]` 或 `.editorconfig`。
2. 运行 `jux lint src` 或 `jux check --fmt`，对比原 Checkstyle 报告；可用 `jux lint --list-rules` 查看完整规则列表与摘要。
3. 若 CI 下游仍消费 Checkstyle XML 或 SARIF，jux 可直接输出：
   ```sh
   jux lint --format checkstyle src > checkstyle-result.xml
   jux lint --format sarif src > jux.sarif
   ```
4. 对 `not migrated` 的模块逐项评估：若需要保留某种检查，可寻找对应 jux Lint 规则，或在 `[lint.rules]` 中显式启用；jux 不具备的检查请继续使用原工具或自定义任务（`[tasks]`）。

完整的 `[fmt]` 与 `[lint]` 字段见 [`jux.toml` v1 规范](../reference/jux-toml-v1.md)；格式化与抑制细节见[格式化与 Lint 检查](../guides/formatting-and-linting.md)。
