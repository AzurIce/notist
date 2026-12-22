# Notist 手册

Notist 是一个以静态类型内容树 IR 为核心的文档工具链。你用扩展后的 Markdown（`.md`）写正文，用纯声明式的 `.not` 模块定义类型化注解、内容模板和外部原子组件，再按需输出为单页 HTML、静态站点或离线幻灯片。

## 选择你的路径

- **核心语言与工具链（Core）**：从[快速开始](getting-started.md)入门，了解[Markdown 文档写作](core/markdown.md)、[`.not` 模块入门](core/not.md)、[通用排版（`layout`）](core/layout.md)、[包与组件](core/packages.md)以及 [CLI、单页 HTML 与 LSP](core/cli.md)。
- **静态站点生成（SSG）**：将一组文档、目录和主题编排成完整站点，使用 `notist ssg build` 构建、`notist ssg serve` 热重载预览。见[SSG 概览与 CLI](ssg/README.md)。
- **幻灯片（Slides）**：在 Markdown 中用顶层分隔线换页，搭配演讲备注、布局主题与字素级 Morph 转场，使用 `notist slide dev` 预览、`notist slide build` 导出单文件离线 HTML。见[Slides 概览与快速体验](slides/README.md)。

## 参考与内部原理

需要精确语法定义、渲染契约或宿主嵌入接口时，直接查阅参考区：

- [`.not` 语法与类型系统参考](reference/not-syntax.md)
- [`notist-html` 渲染与 Slot ABI](reference/html-mapping.md)
- [包与组件系统规范](reference/packages.md)
- [内部 Content IR](reference/content-ir.md)
- [架构与调用路径](reference/architecture.md)
