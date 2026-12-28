# Notist 手册

Notist 是一个以静态类型内容树 IR 为核心的文档工具链。你用扩展后的 Markdown（`.md`）写正文，用纯声明式的 `.not` 模块定义类型化注解、内容模板和外部原子组件，再按需输出为单页 HTML、静态站点，或通过 `notist eval` 交由独立包 `notist-slides` 等下游工具消费。

## 选择你的路径

- **核心语言与工具链（Core）**：从[快速开始](getting-started.md)入门，了解[Markdown 文档写作](core/markdown.md)、[`.not` 模块入门](core/not.md)、[通用排版（`layout`）](core/layout.md)、[包与组件](core/packages.md)以及 [CLI、单页 HTML 与 LSP](core/cli.md)。
- **静态站点生成（SSG）**：将一组文档、目录和主题编排成完整站点，使用 `notist ssg build` 构建、`notist ssg serve` 热重载预览。见[SSG 概览与 CLI](ssg/README.md)。
- **幻灯片（Slides）**：由独立包 `notist-slides` 提供，基于 `notist eval` 与 `notist-html` 实现实时预览与单文件离线 HTML 导出。

## 参考与内部原理

需要精确语法定义、渲染契约或宿主嵌入接口时，直接查阅参考区：

- [`.not` 语法与类型系统参考](reference/not-syntax.md)
- [`notist-html` 渲染与 Slot ABI](reference/html-mapping.md)
- [包与组件系统规范](reference/packages.md)
- [内部 Content IR](reference/content-ir.md)
- [架构与调用路径](reference/architecture.md)
