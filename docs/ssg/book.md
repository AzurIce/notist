# Book 主题与目录

`builtins.book` 是 `notist-ssg` 内置的书籍型文档主题与目录扩展，通过内容根目录下的 `SUMMARY.md` 声明侧边栏层次、分部标题、面包屑、上下页导航与页面大纲。

## 启用方式

在 `Notist.toml` 中启用 `builtins.book` 主题与同名内置扩展：

```toml
[package]
name = "my-docs"

[site]
title = "我的手册"
content = "docs"
theme = "builtins.book"
directory_urls = true
copy_content_assets = false

[site.extensions.builtins.book]
select = true
```

- `select = true`：仅发布 `SUMMARY.md` 中声明的页面与目录子树，未列入目录的草稿或辅助文件不会进入输出站点；
- `select = false`（默认）：内容目录下符合 `include`/`exclude` 的所有文档都会发布，`SUMMARY.md` 仅驱动侧边栏与上下页导航；
- `SUMMARY.md` 本身由 `notist-core` 解析为声明式结构数据，不求值、不作为独立 HTML 页面发布。

## `SUMMARY.md` 语法

```markdown
#import "notist/ssg/book": Collapsed

# Summary

- [概述](index.md)
- [快速开始](getting-started.md)

# 核心

- [写作指南](core/markdown.md)
- @Collapsed [进阶主题](core/advanced.md)
  - [子章节](core/sub.md)

---

- [未动笔草稿]()
- [自动发现目录](notes/)
```

`SUMMARY.md` 支持以下结构元素：

| 语法 | 效果 |
| :--- | :--- |
| 首个 `# Summary` | 文档标题（不生成侧边栏项） |
| 后续 `# 分部名` | 侧边栏分部标题（Part），用于分隔大型板块 |
| `- [标题](path.md)` | 章节链接，支持无序列表缩进嵌套（不支持有序列表） |
| `---` | 侧边栏水平分隔线 |
| `- [待写]()` | 占位草稿项（显示标签但不可点击） |
| `- 纯文本标签` | 无链接分组节点，可挂接子列表 |
| `- [目录](dir/)` | 自动发现 `dir/` 下全部文档并按自然排序生成子树（目录内 `README.md` / `index.md` 合并为目录节点） |
| `@Collapsed` | 来自内置模块 `notist/ssg/book`，标记带子项的章节在侧边栏中默认折叠 |

## 主题特性

内置 `builtins.book` 主题自带：

- 浅色 / 深色 / 跟随系统主题切换与可拖拽宽度的左侧导航栏；
- 顶部面包屑、底部上一页/下一页链接与右侧「On this page」标题大纲；
- 自动引入代码高亮样式（`assets.highlight`）与页面用到的 Web Component 注册脚本（`assets.components`）。

如需微调样式或页面结构，可在站点 `templates/` 目录中放置同名 `.tera` 文件覆盖默认模板，或在 `[site]` 中通过 `styles` / `scripts` 追加自定义资源。
