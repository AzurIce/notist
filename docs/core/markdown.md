# Markdown 文档写作

`.md`（或 `.markdown`）文件是 Notist 的写作入口。它兼容 CommonMark 与 GFM，并扩展了模块导入、声明式内容调用、类型化注解、数学公式、WikiLink、块分组与源码注释。

## 兼容的标准 Markdown 与 GFM

标题（`#`–`######`）、段落、有序/无序列表、引用块（`>`）、分隔线（`---`）、围栏代码块、GFM 表格（含对齐）、粗体、斜体、删除线、行内代码、链接与图片均可照常使用。

## 扩展语法速览

| 语法 | 写法示例 | 说明 |
| :--- | :--- | :--- |
| **模块导入** | `#import "layout" as layout` | 支持相对路径、依赖包名与内置子模块，行尾分号可选 |
| **文档级注解** | `@!Page { title: "手册" }` | 写在文档顶层，挂载在文档根 `BlockKind::Document` 上 |
| **元素级注解** | `@layout.Columns { widths: "1fr 2fr" }` | 写在块前或行内元素前，支持多条叠加与同类型重复 |
| **匿名属性糖** | `@{ id: "intro", class: "hero" }` | 等价于 `@Data { ... }`，仅白名单键会投影到 HTML |
| **内容函数调用** | `#ui.card("标题")[ 正文 ]` | 尾随 `[...]` 绑定默认内容槽；行内/块级由首尾空白区分 |
| **匿名内容分组** | `#[ ... ]` | 把多段内容包成一个块组，便于统一挂载 `@...` 注解 |
| **数学公式** | `$E = mc^2$` 与 `$$ ... $$` | 降糖为内置 `notist.math` 调用，可用 `[[extensions]]` 替换渲染器 |
| **WikiLink** | `[[target\|显示文本]]` | 由 `check`、LSP 和 SSG 统一解析站内文档与标题锚点 |
| **源码注释** | `%% 仅作者可见 %%` | 支持行内与多行块级；不进入 Content IR，不触发求值或检查 |

> 正文中若需字面输出 `@`、`@!` 或 `%%`，使用反斜杠转义：`\@Alice`、`\@!{ ... }`、`\%%`。邮箱（`foo@bar.com`）与常规散文中的 `@Alice` 会自动保持纯文本。

## 文档与逻辑分离的声明式约束

为了保证文档对人类和 Agent 都清晰可读，`.md` 中的 `#` 调用与 `@` 注解保持纯声明式：

- 只允许调用返回内容类型（`Inline` 或 `Block`）的函数；
- 参数和注解字段只允许字面量（含 `p"..."` 路径）、列表 `(...)`、POD 结构体 / `Data` 构造、字段读取、模块常量以及嵌套的内容函数调用；
- 算术、条件（`if`）、循环（`for`）、局部变量（`let`）和资源读取（`read_json` / `read_text`）全部写在 `.not` 模块中，再从 `.md` 导入调用。

## 文档级 `@!` 与元素级 `@` 注解

```markdown
#import "notist/ssg": Page
#import "notist/exp/agents": Human, Note

@!Page { title: "写作指南", description: "Notist Markdown 扩展语法" }
@!Human
@!Note("人工维护章节")

@{ id: "overview", class: "lead" }
# 概览

正文中可以为行内元素挂载注解：@{ class: "key" }**关键词**。
```

- **类型化注解优先**：优先导入具体 `struct`（如 `notist/ssg` 的 `Page`、`layout` 的 `Columns`、`notist/exp/agents` 的 `Human` / `Readonly` / `Note`，或独立包 `notist-slides` 提供的 `Scene`），可享受完整静态类型检查与 LSP 补全。
- **匿名 `@{ ... }` 白名单**：`notist-html` 只会将匿名 `Data::Dict` 中值为 `String` 的 `id`、`class`、`aria-*`、`data-*` 投影到 DOM（禁止覆盖 `data-notist-*`）；类型化结构体字段永远不会泄漏成 HTML 属性。
- **首尾空白规则**：`[inline]` 首尾无空白解析为 `Inline`；`[ block ]` 首尾有空格或换行解析为 `Block`。

完整词法与类型检查规则参见[`.not` 语法与类型系统参考](../reference/not-syntax.md)。
